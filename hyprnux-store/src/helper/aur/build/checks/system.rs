//! The system's checker runs: `systemd-run --pipe` as the build account
//! ([`crate::helper::aur::checker`]), and root's reading of a `srcinfo`
//! answer as an [`Announced`] (section 9.4), every source rule applied.
//!
//! The rules that need only the answer are here, so B5 and B8 apply the
//! same ones; those that need the request (its base, `ignore_arch`, its
//! files, the build-wide git cap, the protected list) are B5's
//! (`verb/announce.rs`).

use std::collections::BTreeSet;
use std::os::fd::BorrowedFd;

use super::Checks;
use crate::aurcheck::answer::{PackageAnswer, SourceAnswer, SrcinfoAnswer, UnsupportedSource};
use crate::helper::aur::build::step::BuildId;
use crate::helper::aur::build::verb::shared::{Announced, AnnouncedKind, AnnouncedSource};
use crate::helper::aur::build::Stop;
use crate::helper::aur::checker::{self, RunFor, Subject, CHECKER_RUNS_MAX};
use crate::helper::aur::protocol::{
    AurDetail, AurReason, AurRefusal, AurRefusalCode, Fetcher, NodeIndex,
};
use crate::helper::root::HelperRoot;
use crate::ident::{PackageFileName, TransactionId};
use crate::process::Exec;

const PROGRAM: &str = "hyprnux-store-helper-build";

/// The most remote sources of one node (section 9.4).
pub const REMOTE_SOURCES_MAX: usize = 32;

/// The checks of one build. Each run is a unit of its own,
/// `hyprnux-store-check-<id>-<k>`: the id is this build's checker id, a
/// new one every [`CHECKER_RUNS_MAX`] runs. A run without an answer keeps
/// its stderr under `root`, named by `build` ([`checker::diagnosis`]).
pub struct SystemChecks<'a> {
    exec: &'a Exec,
    root: &'a HelperRoot,
    build: BuildId,
    id: Option<TransactionId>,
    k: u32,
}

impl<'a> SystemChecks<'a> {
    pub fn new(exec: &'a Exec, root: &'a HelperRoot, build: BuildId) -> Self {
        Self {
            exec,
            root,
            build,
            id: None,
            k: 0,
        }
    }

    fn run_for(&self, node: NodeIndex) -> RunFor<'_> {
        RunFor {
            root: self.root,
            build: self.build.transaction(),
            subject: Subject::Node(node.get()),
        }
    }

    /// The next run's id and number.
    fn next_run(&mut self) -> Result<(TransactionId, u32), Stop> {
        if self.k >= CHECKER_RUNS_MAX {
            self.id = None;
        }
        let id = match &self.id {
            Some(id) => id.clone(),
            None => {
                let id = crate::helper::run_dir::new_id()
                    .map_err(|why| Stop::Internal(format!("no checker id: {why}")))?;
                self.k = 0;
                self.id = Some(id.clone());
                id
            }
        };
        let k = self.k;
        self.k += 1;
        Ok((id, k))
    }
}

impl Checks for SystemChecks<'_> {
    fn srcinfo(&mut self, node: NodeIndex, bytes: &[u8]) -> Result<Announced, Stop> {
        let (id, k) = self.next_run()?;
        let answer = checker::run_srcinfo(self.exec, &self.run_for(node), &id, k, bytes, PROGRAM)
            .map_err(stop)?;
        announced_of(answer)
    }

    fn package(
        &mut self,
        node: NodeIndex,
        built: BorrowedFd<'_>,
        file: &PackageFileName,
    ) -> Result<PackageAnswer, Stop> {
        use rustix::fs::{openat, Mode, OFlags};
        let fd = openat(
            built,
            file.as_str(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
        )
        .map_err(|why| Stop::Internal(format!("opening {file}: {why}")))?;
        let (id, k) = self.next_run()?;
        checker::run_package(self.exec, &self.run_for(node), &id, k, fd, PROGRAM).map_err(stop)
    }
}

/// A checker run's failure as the build's: its refusal, or `Internal`.
fn stop(error: checker::CheckerError) -> Stop {
    match error {
        checker::CheckerError::Refused(refusal) => Stop::Refused(refusal),
        checker::CheckerError::Internal(why) => Stop::Internal(why),
    }
}

/// `build_check` with `reason`, at source `index` when there is one.
fn refused(reason: AurReason, index: Option<usize>) -> Stop {
    Stop::Refused(Box::new(AurRefusal {
        code: AurRefusalCode::BuildCheck,
        detail: AurDetail {
            reason: Some(reason),
            source: index.and_then(|index| u32::try_from(index).ok()),
            ..AurDetail::default()
        },
    }))
}

/// A `srcinfo` answer as root uses it, the source rules of section 9.4
/// applied in source order:
///
/// - `validpgpkeys` set: `signed_source`, whatever the sources;
/// - a scheme other than `https` or `git+https`, a location that is not
///   public, no usable file name: `unsupported_source`; a fragment or
///   query the store does not take: `git_fragment`; `?signed`:
///   `signed_source`;
/// - two sources saved under one name: `unsupported_source` at the
///   second (makepkg would keep one);
/// - more than [`REMOTE_SOURCES_MAX`] remote sources: `too_many_sources`;
/// - an install script for a package the recipe does not make, or two
///   for one package: `checker`.
///
/// A download with no sum that pins its content is kept with `sum: None`:
/// root pins it at B6 and `build_plan` says so.
pub fn announced_of(answer: SrcinfoAnswer) -> Result<Announced, Stop> {
    if answer.validpgpkeys {
        return Err(refused(AurReason::SignedSource, None));
    }
    let mut sources = Vec::with_capacity(answer.sources.as_slice().len());
    let mut names = BTreeSet::new();
    for (index, source) in answer.sources.as_slice().iter().enumerate() {
        let at = Some(index);
        let kind = match source.clone() {
            SourceAnswer::Local { name } => AnnouncedKind::Local {
                name: name.as_recipe_file(),
            },
            SourceAnswer::Https { name, url, sum } => AnnouncedKind::File { name, url, sum },
            SourceAnswer::Git { signed: true, .. } => {
                return Err(refused(AurReason::SignedSource, at))
            }
            SourceAnswer::Git {
                name,
                url,
                fragment,
                signed: false,
            } => AnnouncedKind::Git {
                name,
                url,
                fragment,
            },
            SourceAnswer::Unsupported {
                why: UnsupportedSource::Fragment,
            } => return Err(refused(AurReason::GitFragment, at)),
            SourceAnswer::Unsupported {
                why:
                    UnsupportedSource::Scheme | UnsupportedSource::Url | UnsupportedSource::FileName,
            } => return Err(refused(AurReason::UnsupportedSource, at)),
        };
        let name = match &kind {
            AnnouncedKind::Local { name } => name.as_str().to_string(),
            AnnouncedKind::File { name, .. } | AnnouncedKind::Git { name, .. } => {
                name.as_str().to_string()
            }
        };
        if !names.insert(name) {
            return Err(refused(AurReason::UnsupportedSource, at));
        }
        sources.push(AnnouncedSource { index, kind });
    }
    let announced = Announced {
        base: answer.pkgbase,
        version: answer.version,
        pkgnames: answer.pkgnames.as_slice().to_vec(),
        sources,
        fetchers: fetchers(answer.needs.as_slice()),
        needs: answer.needs.as_slice().to_vec(),
        builds_here: answer
            .arch
            .as_slice()
            .iter()
            .any(|arch| arch.is_installable()),
        installs: answer.installs.as_slice().to_vec(),
    };
    // A package the recipe does not make, or one named twice: not what
    // the checker reads.
    let mut named = BTreeSet::new();
    if announced.installs.iter().any(|install| {
        !announced.pkgnames.contains(&install.pkgname) || !named.insert(&install.pkgname)
    }) {
        return Err(refused(AurReason::Checker, None));
    }
    if announced.remote().count() > REMOTE_SOURCES_MAX {
        return Err(refused(AurReason::TooManySources, None));
    }
    Ok(announced)
}

/// The toolchains with a fetcher of their own that `needs` names, each
/// once, in [`Fetcher::ALL`]'s order (MUST d).
fn fetchers(needs: &[crate::aurcheck::answer::Relation]) -> Vec<Fetcher> {
    Fetcher::ALL
        .into_iter()
        .filter(|fetcher| {
            needs
                .iter()
                .any(|need| need.name.as_str() == fetcher_package(*fetcher))
        })
        .collect()
}

/// The package that brings `fetcher`.
fn fetcher_package(fetcher: Fetcher) -> &'static str {
    match fetcher {
        Fetcher::Cargo => "cargo",
        Fetcher::Rust => "rust",
        Fetcher::Rustup => "rustup",
        Fetcher::Go => "go",
        Fetcher::Nodejs => "nodejs",
        Fetcher::Npm => "npm",
        Fetcher::Yarn => "yarn",
        Fetcher::Pnpm => "pnpm",
        Fetcher::Bun => "bun",
    }
}

#[cfg(test)]
mod tests;
