//! B11, the build (contract R8): per node, `Prep(n)` then `Build(n)`
//! through [`RealHost::run_step`], the packages copied into the output
//! folder and checked by the checker's `package` mode, then the output
//! folder's `build.json` for `install_aur`. On success each node is pushed
//! on [`Steps::built`](super::shared::Steps::built).
//!
//! - `Prep(n)` installs the node's repository dependencies from the run
//!   cache into its own tree (none: the tree alone, which `Build(n)`
//!   reuses).
//! - `Build(n)` gets the reviewed recipe files, the sources root copied at
//!   B6 (each tarball by its sha256, each git source by its bundle, commit
//!   and tree), the packages of every AUR dependency below it, the
//!   machine's job count and, when the person chose it, `--ignorearch`.
//! - Each exported package is checked by the checker's `package` mode
//!   and by [`checker::check_answer`], the same check `install_aur` makes
//!   (a name the node builds, its base and version, an installable
//!   architecture, no protected name, a reviewed install script). A
//!   `-debug` package the recipe asked for itself is left out.
//! - [`RealHost::record_step`] writes `build.json`, then holds the output
//!   folder to what `install_aur` accepts, with `install_aur`'s own check
//!   ([`output::check`]).

use std::collections::BTreeSet;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::fs::{Mode, OFlags};

use super::fetch::{folder, SRC_DIR};
use super::shared::{Announced, AnnouncedKind, BuiltNode};
use super::{RealHost, PROGRAM};
use crate::helper::aur::build::container::{self, BuildNetwork, SignedStep};
use crate::helper::aur::build::export::{Collected, Fetched};
use crate::helper::aur::build::netsign;
use crate::helper::aur::build::runner::{Export, StepRun};
use crate::helper::aur::build::Stop;
use crate::helper::aur::checker;
use crate::helper::aur::install::aur_refusal;
use crate::helper::aur::net::token::{NetworkCut, OptinNetns};
use crate::helper::aur::output;
use crate::helper::aur::protocol::{
    AurReason, AurRefusalCode, Bounded, BuiltPackage, NodeIndex, OUTPUT_MAX_BYTES,
};
use crate::helper::aur::record::{
    BuildRecord, RecordNode, RecordPackage, RecordRecipeFile, RECORD_FILE,
};
use crate::helper::aur::request::{BuildNode, BuiltFile};
use crate::helper::aur::stage::plan::{
    BuildPlan, BuildSource, HttpsUrl, NetRule, PlanFile, PrepPlan, StagePlan, AUR_DEPS_MAX,
};
use crate::helper::protected::ProtectedList;
use crate::ident::PackageFileName;

fn internal(what: &str, why: impl std::fmt::Display) -> Stop {
    Stop::Internal(format!("{what}: {why}"))
}

/// The build's export is not what a build exports: `build_failed`,
/// `export`.
fn export_refused() -> Stop {
    Stop::refused(AurRefusalCode::BuildFailed, Some(AurReason::Export))
}

impl<F: AsFd, W: Write> RealHost<'_, F, W> {
    /// B11's `Prep(n)`.
    pub(super) fn prep_step(&mut self, _cut: &NetworkCut, node: NodeIndex) -> Result<(), Stop> {
        let packages = self
            .steps
            .resolved
            .as_ref()
            .and_then(|resolved| resolved.nodes.get(node.get()))
            .ok_or_else(|| Stop::Internal("Prep before B9 resolved its node".into()))?
            .prep
            .clone();
        let run = StepRun {
            argv: container::signed(&self.id, SignedStep::Prep(node), self.limits),
            plan: StagePlan::Prep(PrepPlan { packages }),
            export: Export::Nothing,
        };
        match self.run_step(run)? {
            None => Ok(()),
            Some(_) => Err(Stop::Internal("Prep exported something".into())),
        }
    }

    /// B11's `Build(n)`.
    pub(super) fn build_step(
        &mut self,
        cut: &NetworkCut,
        node: NodeIndex,
        optin: Option<&OptinNetns>,
    ) -> Result<(), Stop> {
        let at = node.get();
        let nodes = self.nodes;
        let request = nodes
            .get(at)
            .ok_or_else(|| Stop::Internal("a node past the request".into()))?;
        if request.network != optin.is_some() {
            return Err(Stop::Internal(
                "the opt-in namespace does not match the node's tick".into(),
            ));
        }
        let evaluated = self
            .steps
            .evaluated
            .get(&at)
            .ok_or_else(|| Stop::Internal("Build before B8 evaluated its node".into()))?
            .srcinfo
            .clone();
        let announced = self
            .steps
            .announced
            .get(&at)
            .ok_or_else(|| Stop::Internal("Build before B5 announced its node".into()))?;
        let sources = build_sources(announced, self.steps.fetched.get(&at).map(|f| &f.sources))?;
        let aur_deps = self.aur_dep_files(node)?;
        let plan = StagePlan::Build(BuildPlan {
            recipe: request
                .files
                .iter()
                .map(|file| PlanFile {
                    name: file.name.clone(),
                    sha256: file.sha256,
                })
                .collect(),
            network: NetRule {
                fetch_cookie: cut.dead_cookie(),
                optin_cookie: optin.map(OptinNetns::cookie),
            },
            sources,
            aur_deps: aur_deps.clone(),
            jobs: self.limits.jobs(),
            ignore_arch: request.ignore_arch,
        });
        let network = optin.map_or(BuildNetwork::Offline, BuildNetwork::Optin);
        let argv = container::build(cut, node, self.limits, network, !aur_deps.is_empty())
            .map_err(|why| internal("the build's argv", why))?;
        // `Build(n)` binds `src/<n>`, fetched or not.
        drop(self.src_dir(node)?);
        let dest = self
            .folders_made()?
            .built()
            .dir()
            .try_clone_to_owned()
            .map_err(|why| internal("the output folder", why))?;
        let mut budget = OUTPUT_MAX_BYTES.saturating_sub(self.output_bytes());
        // Offline, a step that failed with a network sign in its output is
        // `network_suspected` (9.5).
        let mut signs = netsign::Signs::default();
        let run = StepRun {
            argv,
            plan,
            export: Export::Build {
                dest: dest.as_fd(),
                budget: &mut budget,
            },
        };
        let ended = self.run_step_watched(run, optin.is_none().then_some(&mut signs));
        let collected = signs.judge(ended)?;
        let Some(Collected::Build(exported)) = collected else {
            return Err(Stop::Internal("Build collected no packages".into()));
        };

        let list = ProtectedList::load(self.root).map_err(|why| {
            eprintln!("{PROGRAM}: the protected list: {why}");
            Stop::Refused(Box::new(aur_refusal(why.refusal())))
        })?;
        let checked = record_node(request, &evaluated, Vec::new())?;
        let mut packages: Vec<BuiltPackage> = Vec::with_capacity(exported.len());
        for file in exported {
            let answer = self.checks.package(node, dest.as_fd(), &file.file)?;
            if is_extra_debug(&answer.pkgname, &evaluated) {
                rustix::fs::unlinkat(&dest, file.file.as_str(), rustix::fs::AtFlags::empty())
                    .map_err(|why| internal("a -debug package", why))?;
                continue;
            }
            let package = RecordPackage {
                file: file.file.clone(),
                name: answer.pkgname.clone(),
                sha256: file.sha256,
                size: file.size,
                install: evaluated.install_of(&answer.pkgname).cloned(),
            };
            let summary =
                checker::check_answer(&answer, &checked, &package, &list).map_err(Stop::Refused)?;
            if packages.iter().any(|built| built.name == answer.pkgname) {
                return Err(Stop::check(AurReason::Checker));
            }
            packages.push(BuiltPackage {
                node,
                name: answer.pkgname,
                version: answer.pkgver,
                file: file.file,
                sha256: file.sha256,
                size: file.size,
                summary,
            });
        }
        if packages.is_empty() {
            return Err(export_refused());
        }
        self.steps.built.push(BuiltNode { node, packages });
        Ok(())
    }

    /// B12's start, before `built` is sent: the output folder's
    /// `build.json` (a closed `BuildRecord`), and the folder checked to hold
    /// exactly it and the packages of [`Steps::built`](super::shared::Steps::built),
    /// each root-owned, 0644, one link.
    pub(super) fn record_step(&mut self) -> Result<(), Stop> {
        let mut records = Vec::with_capacity(self.nodes.len());
        for (at, request) in self.nodes.iter().enumerate() {
            let evaluated = &self
                .steps
                .evaluated
                .get(&at)
                .ok_or_else(|| Stop::Internal("a node never evaluated".into()))?
                .srcinfo;
            let built = self
                .steps
                .built
                .iter()
                .find(|built| built.node.get() == at)
                .ok_or_else(|| Stop::Internal("a node never built".into()))?;
            let packages = built
                .packages
                .iter()
                .map(|package| RecordPackage {
                    file: package.file.clone(),
                    name: package.name.clone(),
                    sha256: package.sha256,
                    size: package.size,
                    install: evaluated.install_of(&package.name).cloned(),
                })
                .collect();
            records.push(record_node(request, evaluated, packages)?);
        }
        let now = now();
        let record = BuildRecord {
            uid: self.caller,
            time: now,
            nodes: Bounded::new(records).map_err(|why| internal("the record's nodes", why))?,
        };
        let bytes = serde_json::to_vec(&record).map_err(|why| internal("the record", why))?;
        // What install_aur reads back, or nothing is written.
        BuildRecord::parse(&bytes).map_err(|why| internal("the record", why))?;
        let dir = self.folders_made()?.built().dir();
        write_record(dir, &bytes)?;

        // The postcondition, by install_aur's own check of every file.
        let files: Vec<BuiltFile> = record
            .nodes
            .as_slice()
            .iter()
            .flat_map(|node| node.packages.as_slice())
            .map(|package| BuiltFile {
                name: package.file.clone(),
                sha256: package.sha256,
            })
            .collect();
        output::check(self.root, self.id.transaction(), &files, self.caller, now)
            .map(drop)
            .map_err(|refusal| {
                internal(
                    "the output folder install_aur reads",
                    format!("{refusal:?}"),
                )
            })
    }

    /// `src/<n>` in the work folder, made when B6 did not (a node with no
    /// remote source): `Build(n)` binds it, fetched or not.
    fn src_dir(&self, node: NodeIndex) -> Result<OwnedFd, Stop> {
        let folders = self.folders_made()?;
        let owner = self.root.owner();
        let work = folders.work();
        let src_here = work.path().join(SRC_DIR);
        let src = folder(work.dir(), SRC_DIR, &src_here, owner, false)?;
        let name = node.get().to_string();
        folder(src.as_fd(), &name, &src_here.join(&name), owner, false)
    }

    /// What the nodes built so far put in the output folder.
    fn output_bytes(&self) -> u64 {
        self.steps
            .built
            .iter()
            .flat_map(|built| &built.packages)
            .map(|package| package.size)
            .fold(0, u64::saturating_add)
    }

    /// The packages of every AUR dependency below `node`, by node index:
    /// a dependency's own AUR dependencies must be installed with it.
    fn aur_dep_files(&self, node: NodeIndex) -> Result<Vec<PackageFileName>, Stop> {
        let mut below = BTreeSet::new();
        let mut next: Vec<NodeIndex> = self.nodes[node.get()].aur_deps.clone();
        while let Some(dep) = next.pop() {
            if below.insert(dep.get()) {
                let deps = &self
                    .nodes
                    .get(dep.get())
                    .ok_or_else(|| Stop::Internal("a dependency past the nodes".into()))?
                    .aur_deps;
                next.extend(deps.iter().copied());
            }
        }
        let mut files = Vec::new();
        for dep in below {
            let built = self
                .steps
                .built
                .iter()
                .find(|built| built.node.get() == dep)
                .ok_or_else(|| Stop::Internal("an AUR dependency not built yet".into()))?;
            files.extend(built.packages.iter().map(|package| package.file.clone()));
        }
        // Every other node with its most exports fits; more is not what
        // the builds below exported.
        if files.len() > AUR_DEPS_MAX {
            return Err(export_refused());
        }
        Ok(files)
    }
}

/// `Build(n)`'s sources: each remote source B5 announced, as B6 copied it.
fn build_sources(
    announced: &Announced,
    fetched: Option<&Vec<Fetched>>,
) -> Result<Vec<BuildSource>, Stop> {
    let missing = || Stop::Internal("a source B6 did not fetch".into());
    let mut sources = Vec::new();
    for source in announced.remote() {
        let copied = fetched
            .into_iter()
            .flatten()
            .find(|copied| match copied {
                Fetched::File { index, .. } | Fetched::Git { index, .. } => *index == source.index,
            })
            .ok_or_else(missing)?;
        let index = u32::try_from(source.index).map_err(|why| internal("a source index", why))?;
        sources.push(match (&source.kind, copied) {
            (AnnouncedKind::File { name, .. }, Fetched::File { sha256, .. }) => BuildSource::File {
                name: name.clone(),
                sha256: *sha256,
            },
            (
                AnnouncedKind::Git {
                    name,
                    url,
                    fragment,
                },
                Fetched::Git {
                    bundle_sha256,
                    commit,
                    tree,
                    ..
                },
            ) => BuildSource::Git {
                index,
                dir: name.clone(),
                url: HttpsUrl::try_from(String::from(url.clone()))
                    .map_err(|_| internal("a git url", "not https"))?,
                fragment: fragment.clone(),
                commit: (*commit).into(),
                tree: (*tree).into(),
                bundle_sha256: *bundle_sha256,
            },
            _ => return Err(Stop::Internal("a source fetched as another kind".into())),
        });
    }
    Ok(sources)
}

/// A `-debug` package of a name the node does not build: what makepkg's
/// `debug` option makes when the recipe asks for it.
fn is_extra_debug(name: &crate::ident::PackageName, evaluated: &Announced) -> bool {
    name.as_str().ends_with("-debug") && !evaluated.pkgnames.contains(name)
}

/// A node of `build.json`: the request's base, tick and reviewed files,
/// the evaluated version and names, and `packages`.
fn record_node(
    request: &BuildNode,
    evaluated: &Announced,
    packages: Vec<RecordPackage>,
) -> Result<RecordNode, Stop> {
    Ok(RecordNode {
        base: request.base.clone(),
        version: evaluated.version.clone(),
        pkgnames: Bounded::new(evaluated.pkgnames.clone())
            .map_err(|why| internal("pkgnames", why))?,
        network: request.network,
        recipe: Bounded::new(
            request
                .files
                .iter()
                .map(|file| RecordRecipeFile {
                    name: file.name.clone(),
                    sha256: file.sha256,
                })
                .collect(),
        )
        .map_err(|why| internal("the recipe files", why))?,
        packages: Bounded::new(packages).map_err(|why| internal("the packages", why))?,
    })
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// `build.json` in the output folder: new, root's, 0644.
fn write_record(dir: BorrowedFd<'_>, bytes: &[u8]) -> Result<(), Stop> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(dir, RECORD_FILE, flags, Mode::from_raw_mode(0o644))
        .map_err(|why| internal("build.json", why))?;
    rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o644))
        .map_err(|why| internal("build.json", why))?;
    let mut file = std::fs::File::from(fd);
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|why| internal("build.json", why))
}

#[cfg(test)]
mod tests;
