//! The steps, in their order (`docs/privileged-helper.md` sections 9.3
//! and 9.4), over [`Sys`], the calls a test cannot make.

use std::os::unix::fs::MetadataExt;

use super::argv::{self, Call, GIT_DIR, GNUPGHOME, HOME, LOGDEST, PKGDEST, RECIPE_DIR, SRCDEST};
use super::argv::{FETCH_DIR, SRCPKGDEST, WORK_DIR};
use super::export;
use super::gitpin::{self, PinError};
use super::netcheck;
use super::plan::{
    BuildPlan, BuildSource, EvaluatePlan, FetchItem, FetchPlan, PlanFile, PrepPlan, StagePlan,
    PLAN_MAX,
};
use super::tree::Tree;
use super::userns::{self, UNTRUSTED_BINDS};
use super::{StageError, PLAN};
use crate::helper::aur::net::netlink::{Dump, NetnsCookie};
use crate::ident::GitRef;

/// The reviewed recipe, bound read-only.
pub const RECIPE: &str = "/hyprnux/recipe";
/// The node's sources as root checked them, bound read-only.
pub const SRC: &str = "/hyprnux/src";
/// The most tags one bundle carries.
pub const TAGS_MAX: usize = 8192;

/// A call's end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// It exited 0.
    pub ok: bool,
    /// Its output, when captured.
    pub stdout: Vec<u8>,
}

/// What only the container can do.
pub trait Sys {
    /// `/proc/self/uid_map`.
    fn uid_map(&mut self) -> Result<String, StageError>;
    /// The cookie of the stage's network namespace, and its links,
    /// addresses and routes.
    fn network(&mut self) -> Result<(NetnsCookie, Dump), StageError>;
    /// Runs `call` to its end. `Err` when it could not start, or wrote
    /// more than its capture's cap.
    fn run(&mut self, call: &Call) -> Result<Ran, StageError>;
    /// Gives `path` to the build account.
    fn chown_build(&mut self, path: &str) -> Result<(), StageError>;
    /// Kills every other process of the container and checks none is
    /// left.
    fn kill_others(&mut self) -> Result<(), StageError>;
    /// Bind-mounts `path` on itself: a mount of its own, which a later
    /// read-only remount of its parent leaves writable.
    fn bind_self(&mut self, path: &str) -> Result<(), StageError>;
    /// `MS_REMOUNT | MS_BIND | MS_RDONLY` on the mount at `path`.
    fn remount_ro(&mut self, path: &str) -> Result<(), StageError>;
    /// `MS_REMOUNT | MS_BIND | MS_NOSUID | MS_NODEV | MS_NOEXEC` on the
    /// mount at `path`, which stays writable.
    fn remount_noexec(&mut self, path: &str) -> Result<(), StageError>;
}

/// `SRCDEST`'s mode: root's, sticky, so the build account adds its
/// mirrors and makepkg finds it writable, but never moves or removes
/// root's tarballs.
pub const SRCDEST_MODE: u32 = 0o1777;
/// A tarball's mode in `SRCDEST`: root's copy, read-only to the build
/// account.
pub const SRCDEST_FILE_MODE: u32 = 0o644;

/// Runs the step the plan names.
pub fn run<S: Sys>(sys: &mut S, tree: &Tree) -> Result<(), StageError> {
    let plan = StagePlan::parse(&tree.read_capped(PLAN, PLAN_MAX)?)?;
    let uid_map = sys.uid_map()?;
    if matches!(plan, StagePlan::Init | StagePlan::Prep(_)) {
        userns::check_signed(&uid_map)?;
        if let Some(bind) = UNTRUSTED_BINDS.iter().find(|bind| tree.exists(bind)) {
            return Err(StageError::UntrustedBind((*bind).to_string()));
        }
    } else {
        userns::check_contained(&uid_map)?;
    }
    match plan {
        StagePlan::Init => init(sys, tree),
        StagePlan::Prep(prep) => self::prep(sys, &prep),
        StagePlan::Fetch(fetch) => self::fetch(sys, tree, &fetch),
        StagePlan::Evaluate(evaluate) => self::evaluate(sys, tree, &evaluate),
        StagePlan::Build(build) => self::build(sys, tree, &build),
    }
}

/// Runs `call`; a failure is `failed`.
fn must<S: Sys>(sys: &mut S, call: &Call, failed: StageError) -> Result<Ran, StageError> {
    let ran = sys.run(call)?;
    if ran.ok {
        Ok(ran)
    } else {
        Err(failed)
    }
}

fn step_failed(call: &Call) -> StageError {
    StageError::StepFailed(call.argv()[..2.min(call.argv().len())].join(" "))
}

fn must_step<S: Sys>(sys: &mut S, call: &Call) -> Result<Ran, StageError> {
    must(sys, call, step_failed(call))
}

/// Folders of the build account's.
fn build_dirs<S: Sys>(sys: &mut S, tree: &Tree, dirs: &[(&str, u32)]) -> Result<(), StageError> {
    for &(dir, mode) in dirs {
        tree.mkdir(dir, mode)?;
        sys.chown_build(dir)?;
    }
    Ok(())
}

fn init<S: Sys>(sys: &mut S, tree: &Tree) -> Result<(), StageError> {
    tree.ensure_dir("/etc/sysusers.d", 0o755)?;
    tree.write_new(
        argv::SYSUSERS_FILE,
        argv::sysusers_fragment().as_bytes(),
        0o644,
    )?;
    for call in [
        argv::pacman_key_init(),
        argv::pacman_key_populate(),
        argv::sysusers(),
    ] {
        must_step(sys, &call)?;
    }
    Ok(())
}

fn prep<S: Sys>(sys: &mut S, prep: &PrepPlan) -> Result<(), StageError> {
    // A node with no repository dependency still gets its tree, which
    // `Build(n)` reuses; pacman never gets an empty target list.
    if prep.packages.is_empty() {
        return Ok(());
    }
    must_step(sys, &argv::pacman_sync(&prep.packages)).map(drop)
}

fn fetch<S: Sys>(sys: &mut S, tree: &Tree, plan: &FetchPlan) -> Result<(), StageError> {
    build_dirs(
        sys,
        tree,
        &[(HOME, 0o700), (FETCH_DIR, 0o700), (GIT_DIR, 0o700)],
    )?;
    export::make(tree)?;
    for item in &plan.sources {
        match &item.git {
            None => {
                must(
                    sys,
                    &argv::curl(item.index, &item.url),
                    StageError::FetchFailed(item.index),
                )?;
            }
            Some(fragment) => fetch_git(sys, tree, item, fragment)?,
        }
    }
    // Nothing of the build account's runs while root copies.
    sys.kill_others()?;
    for item in &plan.sources {
        let i = item.index;
        if item.git.is_none() {
            let file = format!("{FETCH_DIR}/file-{i}");
            if !tree.exists(&file) {
                return Err(StageError::FetchFailed(i));
            }
            export::copy_in(tree, &file, &format!("file-{i}"))?;
        } else {
            let bundle = format!("{FETCH_DIR}/bundle-{i}");
            if !tree.exists(&bundle) {
                return Err(StageError::GitFetchFailed(i));
            }
            export::copy_in(tree, &bundle, &format!("bundle-{i}"))?;
        }
    }
    Ok(())
}

/// One `-git` source: the bare repository, the fetch, the commit and its
/// tree, the merged tags, the bundle; the object names straight to the
/// export.
fn fetch_git<S: Sys>(
    sys: &mut S,
    files: &Tree,
    item: &FetchItem,
    fragment: &GitRef,
) -> Result<(), StageError> {
    let i = item.index;
    let failed = || StageError::GitFetchFailed(i);
    must(sys, &argv::git_init_fetch_repo(i), failed())?;
    must(sys, &argv::git_fetch(i, &item.url, fragment), failed())?;
    let commit = must(
        sys,
        &argv::git_fetch_rev_parse(i, &format!("{}^{{commit}}", argv::FETCHED)),
        failed(),
    )?;
    let commit = gitpin::object(&commit.stdout).map_err(|_| failed())?;
    if let GitRef::Commit(pinned) = fragment {
        if *pinned != commit {
            return Err(failed());
        }
    }
    let tree = must(
        sys,
        &argv::git_fetch_rev_parse(i, &format!("{}^{{tree}}", commit.to_hex())),
        failed(),
    )?;
    let tree = gitpin::object(&tree.stdout).map_err(|_| failed())?;
    if !commit.same_format(&tree) {
        return Err(failed());
    }
    let listing = must(sys, &argv::git_merged_tags(i, &commit), failed())?;
    let listing = String::from_utf8(listing.stdout).map_err(|_| failed())?;
    // A tag whose name is not a plain ref name stays out of the bundle.
    let tags: Vec<String> = listing.lines().filter_map(argv::tag_ref).collect();
    if tags.len() > TAGS_MAX {
        return Err(failed());
    }
    must(sys, &argv::git_bundle(i, &tags), failed())?;
    export::write(files, &format!("commit-{i}"), commit.to_hex().as_bytes())?;
    export::write(files, &format!("tree-{i}"), tree.to_hex().as_bytes())
}

/// The folders makepkg uses, the build account's.
const MAKEPKG_DIRS: [(&str, u32); 7] = [
    (HOME, 0o700),
    (WORK_DIR, 0o700),
    (PKGDEST, 0o700),
    (SRCPKGDEST, 0o700),
    (LOGDEST, 0o700),
    (GNUPGHOME, 0o700),
    (RECIPE_DIR, 0o755),
];

/// The reviewed recipe: exactly the plan's files, each its sum, copied
/// to [`RECIPE_DIR`] (root 0644).
fn copy_recipe(tree: &Tree, files: &[PlanFile]) -> Result<(), StageError> {
    let mut want: Vec<String> = files.iter().map(|f| f.name.as_str().to_string()).collect();
    want.sort();
    if tree.names(RECIPE)? != want {
        return Err(StageError::RecipeChanged(RECIPE.to_string()));
    }
    for file in files {
        let name = file.name.as_str();
        let (_, sum) = tree.copy(
            &format!("{RECIPE}/{name}"),
            &format!("{RECIPE_DIR}/{name}"),
            0o644,
        )?;
        if sum != file.sha256 {
            return Err(StageError::RecipeChanged(name.to_string()));
        }
    }
    Ok(())
}

/// MUST h, before anything else of a recipe-code step.
fn check_network<S: Sys>(sys: &mut S, rule: &super::plan::NetRule) -> Result<(), StageError> {
    let (cookie, dump) = sys.network()?;
    Ok(netcheck::check(rule, cookie, &dump)?)
}

fn evaluate<S: Sys>(sys: &mut S, tree: &Tree, plan: &EvaluatePlan) -> Result<(), StageError> {
    check_network(sys, &plan.network)?;
    export::make(tree)?;
    build_dirs(sys, tree, &MAKEPKG_DIRS)?;
    // makepkg checks `SRCDEST` is the build account's to write even for
    // `--printsrcinfo`; nothing fills it here.
    build_dirs(sys, tree, &[(SRCDEST, 0o755)])?;
    copy_recipe(tree, &plan.recipe)?;
    let ran = must_step(sys, &argv::makepkg_printsrcinfo())?;
    sys.kill_others()?;
    export::write(tree, "srcinfo", &ran.stdout)
}

fn build<S: Sys>(sys: &mut S, tree: &Tree, plan: &BuildPlan) -> Result<(), StageError> {
    // 1. The network rule, the export, the AUR dependencies (their
    //    scriptlets as container root, in the user namespace).
    check_network(sys, &plan.network)?;
    export::make(tree)?;
    if !plan.aur_deps.is_empty() {
        must_step(sys, &argv::pacman_aur_deps(&plan.aur_deps))?;
    }
    // 2. No process of theirs outlives them.
    sys.kill_others()?;
    // 3. The rules, then `SRCDEST`.
    let git = plan
        .sources
        .iter()
        .any(|source| matches!(source, BuildSource::Git { .. }));
    if git {
        tree.write_new("/etc/gitconfig", argv::BUILD_GITCONFIG.as_bytes(), 0o644)?;
    }
    tree.ensure_dir("/etc/makepkg.conf.d", 0o755)?;
    tree.write_new(argv::NODOWNLOAD_CONF, argv::NODOWNLOAD.as_bytes(), 0o644)?;
    tree.write_new(argv::NODEBUG_CONF, argv::NODEBUG.as_bytes(), 0o644)?;
    build_dirs(sys, tree, &MAKEPKG_DIRS)?;
    make_srcdest(sys, tree, &plan.sources)?;
    // 4. Read-only: `/`; the export stays a writable mount of its own.
    sys.bind_self(export::EXPORT)?;
    sys.remount_ro("/")?;
    mount_srcdest(sys, &plan.sources)?;
    // 5. The recipe, the pins, every source present.
    copy_recipe(tree, &plan.recipe)?;
    for source in &plan.sources {
        if let BuildSource::Git { .. } = source {
            check_pin(sys, source)?;
        }
    }
    check_present(tree, &plan.sources)?;
    // 6. makepkg, as the build account.
    must_step(sys, &argv::makepkg_build(plan.jobs, plan.ignore_arch))?;
    // 7. Nothing of the build account's runs while root exports.
    sys.kill_others()?;
    export::packages(tree, PKGDEST).map(drop)
}

/// `SRCDEST`: root's sticky folder, then each source in it.
fn make_srcdest<S: Sys>(
    sys: &mut S,
    tree: &Tree,
    sources: &[BuildSource],
) -> Result<(), StageError> {
    tree.mkdir(SRCDEST, SRCDEST_MODE)?;
    for source in sources {
        fill_srcdest(sys, tree, source)?;
    }
    Ok(())
}

/// After `/` is read-only: `SRCDEST` a writable mount of its own with no
/// exec, setuid or device, and each mirror a read-only mount in it.
fn mount_srcdest<S: Sys>(sys: &mut S, sources: &[BuildSource]) -> Result<(), StageError> {
    sys.bind_self(SRCDEST)?;
    sys.remount_noexec(SRCDEST)?;
    for source in sources {
        if let BuildSource::Git { dir, .. } = source {
            let mirror = argv::mirror(dir.as_str());
            sys.bind_self(&mirror)?;
            sys.remount_ro(&mirror)?;
        }
    }
    Ok(())
}

/// A tarball copied from root's copy (a regular root 0644 file, never a
/// link: `/hyprnux/src` is another mount, so no hard link), its sum
/// checked on the way; a `-git` source made into its mirror from the
/// checked bundle.
fn fill_srcdest<S: Sys>(sys: &mut S, tree: &Tree, source: &BuildSource) -> Result<(), StageError> {
    match source {
        BuildSource::File { name, sha256 } => {
            let copy = format!("{SRC}/{}", name.as_str());
            let (_, sum) = tree.copy(
                &copy,
                &format!("{SRCDEST}/{}", name.as_str()),
                SRCDEST_FILE_MODE,
            )?;
            if sum != *sha256 {
                return Err(StageError::SourceChanged(copy));
            }
            Ok(())
        }
        BuildSource::Git {
            index,
            dir,
            url,
            fragment,
            bundle_sha256,
            ..
        } => {
            if tree.sha256(&argv::bundle(*index))? != *bundle_sha256 {
                return Err(PinError::Bundle.into());
            }
            let dir = dir.as_str();
            let branch = argv::mirror_branch(fragment);
            for call in [
                argv::git_init_mirror(dir),
                argv::git_fetch_bundle(dir, *index, &branch),
                argv::git_set_head(dir, &branch),
                argv::git_set_origin(dir, url),
            ] {
                must(sys, &call, PinError::Mirror.into())?;
            }
            Ok(())
        }
    }
}

/// MUST a, on the read-only mirror.
fn check_pin<S: Sys>(sys: &mut S, source: &BuildSource) -> Result<(), StageError> {
    let BuildSource::Git {
        dir,
        fragment,
        commit,
        tree,
        ..
    } = source
    else {
        return Ok(());
    };
    let dir = dir.as_str();
    let branch = argv::mirror_branch(fragment);
    let text = |ran: Ran| String::from_utf8(ran.stdout).map_err(|_| PinError::Answer);
    let refs = must(sys, &argv::git_mirror_refs(dir), PinError::Mirror.into())?;
    gitpin::check_refs(&text(refs)?, &branch)?;
    let unmerged = must(
        sys,
        &argv::git_mirror_unmerged(dir, &commit.id()),
        PinError::Mirror.into(),
    )?;
    gitpin::check_unmerged(&text(unmerged)?)?;
    let head = must(sys, &argv::git_mirror_head(dir), PinError::Head.into())?;
    gitpin::check_head(&text(head)?, &branch)?;
    let spec = format!("{}^{{commit}}", argv::checkout_spec(fragment));
    let got = must(
        sys,
        &argv::git_mirror_rev_parse(dir, &spec),
        PinError::Commit.into(),
    )?;
    if gitpin::object(&got.stdout)? != commit.id() {
        return Err(PinError::Commit.into());
    }
    let spec = format!("{}^{{tree}}", commit.id().to_hex());
    let got = must(
        sys,
        &argv::git_mirror_rev_parse(dir, &spec),
        PinError::Tree.into(),
    )?;
    if gitpin::object(&got.stdout)? != tree.id() {
        return Err(PinError::Tree.into());
    }
    Ok(())
}

/// MUST i: every declared source is in `SRCDEST` before makepkg starts,
/// as root left it, nothing followed: `SRCDEST` root's [`SRCDEST_MODE`]
/// folder, each tarball a regular file of root's of
/// [`SRCDEST_FILE_MODE`], each mirror a folder.
fn check_present(tree: &Tree, sources: &[BuildSource]) -> Result<(), StageError> {
    let root = rustix::process::geteuid().as_raw();
    let ours =
        |meta: &std::fs::Metadata, mode: u32| meta.uid() == root && meta.mode() & 0o7777 == mode;
    let srcdest = std::fs::symlink_metadata(tree.path(SRCDEST)).ok();
    if !srcdest.is_some_and(|meta| meta.is_dir() && ours(&meta, SRCDEST_MODE)) {
        return Err(StageError::Layout(SRCDEST.to_string()));
    }
    for source in sources {
        let at = format!("{SRCDEST}/{}", source.srcdest_name());
        let found = std::fs::symlink_metadata(tree.path(&at)).ok();
        let fine = match source {
            BuildSource::File { .. } => found
                .is_some_and(|meta| meta.file_type().is_file() && ours(&meta, SRCDEST_FILE_MODE)),
            BuildSource::Git { .. } => found.is_some_and(|meta| meta.is_dir()),
        };
        if !fine {
            return Err(StageError::MissingSource(at));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
