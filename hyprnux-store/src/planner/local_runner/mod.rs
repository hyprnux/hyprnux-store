//! The runner of an AUR install built under the person's own account.
//!
//! One action, on the root lane, in this order (`docs/architecture.md`,
//! AUR):
//!
//! 1. **The repository packages** every build needs (`depends`,
//!    `makedepends` and `base-devel` of all the recipes) go through the
//!    ordinary `install` of the pacman runner: planned now, asked once
//!    ([`LocalProgress::ConfirmDeps`]; the plan says it also updates the
//!    system, as that verb does), then run with its own password prompt.
//!    Nothing is asked when they are all there.
//! 2. **Each recipe, dependencies first**: `makepkg` as the user in
//!    `~/.cache/hyprnux-store/aur/build/<base>/`, its packages written to
//!    `aur/pkg/<run>/<node>/` ([`Exec::makepkg`]: fixed argv, no `-s`, no
//!    shell, no root). What it made is opened without following a link,
//!    hashed and read ([`built::read`]); the person is asked
//!    ([`LocalProgress::ConfirmPackage`]: name, version, fingerprint, the
//!    root-scripts line, both commands) **before** any authentication; and
//!    only then the open file is handed to the installer, which streams it
//!    to the root helper. A recipe's AUR dependency is installed before the
//!    next one is built.
//! 3. **A change of version** ([`LocalJob::replacing`]) removes the app's
//!    installed packages inside this same action, once the requested
//!    recipe is built, read and its packages confirmed, never before. The
//!    run first checks, reading only: the packages to remove are not what
//!    was built and each is in a built package's `provides` or `conflicts`
//!    (by name, whatever version), nothing built is protected (its name, `provides`,
//!    `conflicts`, `replaces`: what root would refuse after the removal),
//!    and the system is up to date (`install_local` refuses otherwise).
//!    Then it plans the removal (pacman's `-Rs` plan, which also says the
//!    packages are installed), asks ([`LocalProgress::ConfirmRemove`]),
//!    runs it as any removal (the pacman runner, its own password), and
//!    installs the packages already confirmed, from the files already open,
//!    with no other question. A no, or no answer, removes nothing. A
//!    Cancel after the removal is honoured before the install starts (or by
//!    the install's own window): the app then stays removed, and the end
//!    says so ([`LocalProgress::Removed`] came before it).
//!
//! The question about a package is never skipped: the setting that quiets
//! the warning before a download has no say here. A missing signing key is
//! a refusal of its own ([`HelperFailure::KeyNeeded`]): the build never
//! skips the signature check.
//!
//! The runner reports the shared reports (lines, password, point of no
//! return) and [`LocalProgress`]; it answers to the same [`Answers`] as the
//! sandboxed AUR runner, so the window gives its answers one way.

use std::path::PathBuf;
use std::sync::Arc;

use rustix::event::{poll, PollFd, PollFlags};

use super::action::{Intent, RemoveMode};
use super::aur_runner::answers::{Answers, Reply};
use super::aur_runner::local::LocalInstall;
use super::aur_runner::AskId;
use super::engine::{new_action_id, plan_again, run_action, Ended};
use super::job::JobContext;
use super::pacman_runner::{BuildStop, HelperFailure};
use super::{Progress, StepEnd, StepRunner, StoreError};
use crate::aur::local::built::{self, BuiltPackage, BuiltRefusal};
use crate::aur::local::dirs::BuildDirs;
use crate::aur::local::input::LocalInput;
use crate::aur::local::install::LocalInstaller;
use crate::backend::traits::Backend;
use crate::backend::traits::UpdateScope;
use crate::backend::transaction::{ChangeAction, Transaction};
use crate::backend::types::BackendError;
use crate::cache_dir::CacheDir;
use crate::helper::aur::checker::protected_in;
use crate::helper::protected::ProtectedList;
use crate::ident::{AurBase, CommitId, PackageName, PackageVersion, Sha256Hex};
use crate::process::{Exec, MakepkgEnd, MakepkgRun};

/// The protected list the store ships, as the removal's plan reads it: the
/// helper reads its installed copy again, as root.
const SHIPPED_PROTECTED: &[u8] = include_bytes!("../../../data/helper/protected-packages.json");

/// What the review's build press hands over: every recipe to build, in
/// the order to build them, the repository packages they need, and, for a
/// change of version, the installed packages of the app it replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalJob {
    input: LocalInput,
    replaces: Vec<PackageName>,
}

impl LocalJob {
    pub fn new(input: LocalInput) -> Self {
        Self {
            input,
            replaces: Vec::new(),
        }
    }

    /// The install of `input` in place of `replaces`, the installed
    /// packages of the app it changes: removed in the same action, after
    /// the requested recipe is built and confirmed (module docs). An empty
    /// `replaces` is [`Self::new`]'s plain install.
    pub fn replacing(input: LocalInput, replaces: Vec<PackageName>) -> Self {
        Self { input, replaces }
    }

    /// What the run removes before its install: nothing for a plain one.
    pub fn replaces(&self) -> &[PackageName] {
        &self.replaces
    }

    /// The packages the action installs for the person: the requested
    /// recipe's.
    pub fn packages(&self) -> &[PackageName] {
        &self.input.requested().install
    }
}

/// Where the run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalPhase {
    /// The repository packages the builds need.
    Deps,
    /// Recipe `node` of `of` is being built.
    Building { node: usize, of: usize },
    /// What recipe `node` of `of` made is being installed.
    Installing { node: usize, of: usize },
    /// A change of version: the app's packages are being removed.
    Removing,
}

/// What a local run reports beside the shared reports (the password, the
/// lines, `Cancellable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalProgress {
    Phase(LocalPhase),
    /// The repository packages to install first: the run waits for an
    /// answer to `ask`.
    ConfirmDeps {
        ask: AskId,
        deps: Box<DepsAsk>,
    },
    /// What was built, before any password: the run waits for an answer to
    /// `ask`.
    ConfirmPackage {
        ask: AskId,
        package: Box<PackageAsk>,
    },
    /// A change of version: the removal of the app's packages, once what
    /// replaces them is built and confirmed. The run waits for an answer to
    /// `ask`.
    ConfirmRemove {
        ask: AskId,
        remove: Box<RemoveAsk>,
    },
    /// The removal ended well: the app is not installed until the install
    /// that follows ends well.
    Removed,
}

/// The repository packages a run installs first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepsAsk {
    /// The packages added, in the plan's order.
    pub added: Vec<PackageName>,
    /// The packages it updates: the verb that installs also brings the
    /// system up to date.
    pub updated: usize,
    /// Bytes to download, when every package says its size.
    pub download_bytes: Option<u64>,
    /// Each step's command, for Details.
    pub commands: Vec<String>,
}

impl DepsAsk {
    fn of(plan: &Transaction) -> Self {
        let mut added = Vec::new();
        let mut updated = 0;
        for change in plan.changes() {
            match change.action {
                ChangeAction::Add { .. } => added.push(change.name.clone()),
                ChangeAction::Upgrade { .. } => updated += 1,
                ChangeAction::Remove { .. } => {}
            }
        }
        Self {
            added,
            updated,
            download_bytes: plan.download_bytes(),
            commands: plan
                .steps()
                .iter()
                .map(|step| step.display_for_reading())
                .collect(),
        }
    }
}

/// The removal of a change of version, as pacman planned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveAsk {
    /// The app's packages asked to go.
    pub targets: Vec<PackageName>,
    /// Everything the plan removes, in its order: the targets, and what
    /// pacman removes with them.
    pub removed: Vec<PackageName>,
    /// Each step's command, for Details.
    pub commands: Vec<String>,
}

impl RemoveAsk {
    fn of(targets: &[PackageName], plan: &Transaction) -> Self {
        Self {
            targets: targets.to_vec(),
            removed: plan
                .changes()
                .iter()
                .filter(|change| matches!(change.action, ChangeAction::Remove { .. }))
                .map(|change| change.name.clone())
                .collect(),
            commands: plan
                .steps()
                .iter()
                .map(|step| step.display_for_reading())
                .collect(),
        }
    }
}

/// One built package, as the person is shown it before the password: the
/// very values the helper is then asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageAsk {
    pub name: PackageName,
    pub version: PackageVersion,
    /// The fingerprint of the file that will be sent.
    pub sha256: Sha256Hex,
    pub size: u64,
    /// It has an install script, which root runs.
    pub has_install: bool,
    pub base: AurBase,
    /// The commit of the snapshot its recipe was read from, when the
    /// snapshot said. Data only: shown nowhere, sent nowhere, noted in the
    /// store's list of installs.
    pub commit: Option<CommitId>,
    /// Which recipe of the run, and how many there are.
    pub node: usize,
    pub of: usize,
    /// What built it, exactly as it was run, for Details.
    pub makepkg: String,
    /// What installs it, exactly as root runs it, for Details.
    pub install: String,
}

/// Builds and installs a recipe and what it needs, through `installer`.
pub struct LocalRunner {
    /// Starts `makepkg`: the real runner, or a test's stand-in.
    exec: Arc<Exec>,
    /// Plans the repository packages again, at the head of the queue.
    backend: Arc<dyn Backend>,
    /// Runs those packages' install.
    steps: Arc<dyn StepRunner>,
    /// Installs each built package as root.
    installer: Arc<dyn LocalInstaller>,
    cache: CacheDir,
    /// The account's home, for the build's `HOME`.
    home: PathBuf,
}

impl LocalRunner {
    pub fn new(
        exec: Arc<Exec>,
        backend: Arc<dyn Backend>,
        steps: Arc<dyn StepRunner>,
        installer: Arc<dyn LocalInstaller>,
        cache: CacheDir,
        home: PathBuf,
    ) -> Self {
        Self {
            exec,
            backend,
            steps,
            installer,
            cache,
            home,
        }
    }

    /// The whole run, on the action's thread.
    pub fn run(
        &self,
        job: &LocalJob,
        answers: &Answers,
        context: &JobContext,
    ) -> Result<Ended, StoreError> {
        let dirs = BuildDirs::open(&self.cache, &self.home).map_err(refused)?;
        let run = run_name()?;
        let mut ends = Vec::new();
        let result = self.run_in(job, &dirs, &run, answers, context, &mut ends);
        // Whatever ended it, what was built here is not kept.
        for node in job.input.nodes() {
            dirs.remove_build(&node.base);
        }
        dirs.remove_run(&run);
        result?;
        Ok(Ended {
            problems: ends.iter().any(|end| end.problems.is_some()),
            steps: ends,
        })
    }

    fn run_in(
        &self,
        job: &LocalJob,
        dirs: &BuildDirs,
        run: &str,
        answers: &Answers,
        context: &JobContext,
        ends: &mut Vec<StepEnd>,
    ) -> Result<(), StoreError> {
        let input = &job.input;
        let mut asks = Asks::default();
        self.repository_packages(input, answers, context, &mut asks, ends)?;
        let of = input.nodes().len();
        for (index, node) in input.nodes().iter().enumerate() {
            context.check_cancel()?;
            context.progress(local(LocalProgress::Phase(LocalPhase::Building {
                node: index,
                of,
            })))?;
            let build = dirs
                .build_folder(&node.base, &node.files)
                .map_err(|why| refused_after(&why, ends))?;
            let packages = dirs
                .pkg_folder(run, index)
                .map_err(|why| refused_after(&why, ends))?;
            let makepkg = MakepkgRun::new(&build.path, &packages.path, dirs.home())
                .map_err(|why| refused_after(&why, ends))?;
            let output = self
                .exec
                .makepkg(&makepkg, context.cancel_fd(), &mut |line| {
                    // A report the recorder refused stops nothing here: the
                    // next one, or the check below, says so.
                    let _ = context.progress(Progress::Line(line.to_string()));
                })
                // A deadline or a missing `makepkg` is a build that did not
                // end: part of the run may already be installed.
                .map_err(|_| stopped(HelperFailure::BuildFailed, ends))?;
            match output.end {
                MakepkgEnd::Cancelled => return Err(StoreError::Cancelled),
                MakepkgEnd::Exited(kind) if kind.is_success() => {}
                MakepkgEnd::Exited(_) => return Err(build_failed(&output.tail, ends)),
            }
            context.check_cancel()?;
            let uid = rustix::process::geteuid().as_raw();
            let made = built::read(&packages.fd, uid, node).map_err(|why| {
                let _ = context.progress(Progress::Line(why.to_string()));
                unreadable(&why, ends)
            })?;
            let shown = makepkg.shown();
            if index + 1 == of && !job.replaces().is_empty() {
                self.replace(
                    job.replaces(),
                    made,
                    (index, of),
                    &shown,
                    answers,
                    context,
                    &mut asks,
                    ends,
                )?;
            } else {
                for package in made {
                    context.check_cancel()?;
                    let install =
                        self.confirm(&package, (index, of), &shown, answers, context, &mut asks)?;
                    self.install(&install, &package, (index, of), context, ends)?;
                }
            }
            dirs.remove_build(&node.base);
        }
        Ok(())
    }

    /// Asks the person about `package`, built as `makepkg` says, before any
    /// authentication: what they confirm is what is sent, and nothing is
    /// asked of root before they do. Gives the install it confirmed.
    fn confirm(
        &self,
        package: &BuiltPackage,
        (node, of): (usize, usize),
        makepkg: &str,
        answers: &Answers,
        context: &JobContext,
        asks: &mut Asks,
    ) -> Result<LocalInstall, StoreError> {
        let install = LocalInstall::new(
            package.name.clone(),
            package.version.clone(),
            package.sha256,
            package.size,
            package.has_install,
        )?;
        let shown = PackageAsk {
            name: package.name.clone(),
            version: package.version.clone(),
            sha256: package.sha256,
            size: package.size,
            has_install: package.has_install,
            base: package.base.clone(),
            commit: package.commit,
            node,
            of,
            makepkg: makepkg.to_string(),
            install: install.shown_command_line(),
        };
        self.ask(answers, context, asks.next(), |ask| {
            LocalProgress::ConfirmPackage {
                ask,
                package: Box::new(shown),
            }
        })?;
        Ok(install)
    }

    /// Streams the open file of `package`, confirmed as `install`, to root.
    fn install(
        &self,
        install: &LocalInstall,
        package: &BuiltPackage,
        (node, of): (usize, usize),
        context: &JobContext,
        ends: &mut Vec<StepEnd>,
    ) -> Result<(), StoreError> {
        context.progress(local(LocalProgress::Phase(LocalPhase::Installing {
            node,
            of,
        })))?;
        let file = package.stream().map_err(|why| {
            StoreError::Refused(format!("the built package cannot be read again: {why}"))
        })?;
        ends.push(self.installer.install(install, file, context)?);
        released(context)
    }

    /// A change of version, on the requested recipe's `made` packages: the
    /// read-only checks, every package confirmed, the removal planned,
    /// asked and run, then the confirmed packages installed from their open
    /// files with no other question (module docs).
    #[allow(clippy::too_many_arguments)]
    fn replace(
        &self,
        replaces: &[PackageName],
        made: Vec<BuiltPackage>,
        at: (usize, usize),
        makepkg: &str,
        answers: &Answers,
        context: &JobContext,
        asks: &mut Asks,
        ends: &mut Vec<StepEnd>,
    ) -> Result<(), StoreError> {
        check_replaces(replaces, &made).map_err(|why| refused_after(&why, ends))?;
        check_protected(&made, ends)?;
        let mut confirmed = Vec::with_capacity(made.len());
        for package in made {
            context.check_cancel()?;
            let install = self.confirm(&package, at, makepkg, answers, context, asks)?;
            confirmed.push((install, package));
        }
        context.check_cancel()?;
        self.system_up_to_date(context, ends)?;
        // The app alone: what it pulled in stays, and the built packages
        // may need it.
        let intent = Intent::Remove(replaces.to_vec(), RemoveMode::TargetsOnly);
        let plan = plan_again(&intent, &self.backend, context.cancel_token())
            .map_err(planning_cancelled)?;
        if plan.is_empty() {
            return Err(refused_after(&"the removal plans nothing", ends));
        }
        self.ask(answers, context, asks.next(), |ask| {
            LocalProgress::ConfirmRemove {
                ask,
                remove: Box::new(RemoveAsk::of(replaces, &plan)),
            }
        })?;
        context.progress(local(LocalProgress::Phase(LocalPhase::Removing)))?;
        match run_action(&intent, plan, &self.backend, self.steps.as_ref(), context) {
            Ok(ended) => ends.extend(ended.steps),
            Err(StoreError::PlanChanged(_)) => return Err(StoreError::StalePlan),
            Err(other) => return Err(other),
        }
        // From here the app is not installed: the window says so if what
        // follows does not end well.
        context.progress(local(LocalProgress::Removed))?;
        released(context)?;
        for (install, package) in &confirmed {
            context.check_cancel()?;
            self.install(install, package, at, context, ends)?;
        }
        Ok(())
    }

    /// Refuses, before the removal, what `install_local` refuses on a
    /// system that is not up to date: reading only, the update's plan.
    fn system_up_to_date(&self, context: &JobContext, ends: &[StepEnd]) -> Result<(), StoreError> {
        let pending = plan_again(
            &Intent::Update(UpdateScope::All),
            &self.backend,
            context.cancel_token(),
        )
        .map_err(planning_cancelled)?;
        if pending.is_empty() {
            Ok(())
        } else {
            Err(stopped(
                HelperFailure::BuildStopped(BuildStop::SystemOutdated),
                ends,
            ))
        }
    }

    /// The repository packages the builds need: planned now, asked, run.
    fn repository_packages(
        &self,
        input: &LocalInput,
        answers: &Answers,
        context: &JobContext,
        asks: &mut Asks,
        ends: &mut Vec<StepEnd>,
    ) -> Result<(), StoreError> {
        context.progress(local(LocalProgress::Phase(LocalPhase::Deps)))?;
        let intent = Intent::Install(input.repo_deps().to_vec());
        let plan = plan_again(&intent, &self.backend, context.cancel_token())
            .map_err(planning_cancelled)?;
        if plan.is_empty() {
            return Ok(());
        }
        self.ask(answers, context, asks.next(), |ask| {
            LocalProgress::ConfirmDeps {
                ask,
                deps: Box::new(DepsAsk::of(&plan)),
            }
        })?;
        match run_action(&intent, plan, &self.backend, self.steps.as_ref(), context) {
            Ok(ended) => {
                ends.extend(ended.steps);
                released(context)
            }
            // No review is waiting for another plan here: the run is over
            // and the person starts it again.
            Err(StoreError::PlanChanged(_)) => Err(StoreError::StalePlan),
            Err(other) => Err(other),
        }
    }

    /// Reports `question` and waits for its answer: only a yes goes on.
    fn ask(
        &self,
        answers: &Answers,
        context: &JobContext,
        ask: AskId,
        question: impl FnOnce(AskId) -> LocalProgress,
    ) -> Result<(), StoreError> {
        // Opened before it is reported, so an answer that comes at once is
        // taken.
        answers.open(ask);
        if let Err(error) = context.progress(local(question(ask))) {
            answers.close();
            return Err(error);
        }
        let reply = wait_for(answers, context);
        answers.close();
        match reply? {
            Reply::Confirm => Ok(()),
            Reply::Cancel | Reply::Cancelled => Err(StoreError::Cancelled),
        }
    }
}

/// A plan stopped by the action's cancel is the action cancelled.
fn planning_cancelled(error: StoreError) -> StoreError {
    match error {
        StoreError::Backend(BackendError::Cancelled) => StoreError::Cancelled,
        other => other,
    }
}

/// The packages a change of version removes, against what was built: each
/// once, none of them a package the run installs (it would remove what it
/// then installs), and each one a built package stands for: named, without
/// its version, in the `provides` or `conflicts` of at least one of them.
/// Where they come from (the app's installed packages, never what the
/// package itself declares) is the window's; that each is installed now is
/// pacman's plan's.
fn check_replaces(replaces: &[PackageName], made: &[BuiltPackage]) -> Result<(), String> {
    for (at, name) in replaces.iter().enumerate() {
        if replaces[..at].contains(name) {
            return Err(format!("{name} is asked to be removed twice"));
        }
        if made.iter().any(|package| package.name == *name) {
            return Err(format!("{name} is what the build made"));
        }
        if !made.iter().any(|package| stands_for(package, name)) {
            return Err(format!(
                "nothing the build made provides or conflicts with {name}"
            ));
        }
    }
    Ok(())
}

/// Whether `package`'s `provides` or `conflicts` name `name`, whatever
/// version they say.
fn stands_for(package: &BuiltPackage, name: &PackageName) -> bool {
    let pkginfo = package.pkginfo();
    pkginfo
        .provides
        .as_slice()
        .iter()
        .chain(pkginfo.conflicts.as_slice())
        .any(|relation| relation.name.as_str() == name.as_str())
}

/// Refuses a built package the protected list covers by its name, its
/// `provides`, `conflicts` or `replaces` ([`protected_in`], the helper's
/// own rule): root would refuse its install once the app is removed.
fn check_protected(made: &[BuiltPackage], ends: &[StepEnd]) -> Result<(), StoreError> {
    let list = ProtectedList::parse(SHIPPED_PROTECTED)
        .map_err(|why| refused_after(&format!("the protected list cannot be read: {why}"), ends))?;
    for package in made {
        protected_in(package.pkginfo(), &list)
            .map_err(|_| stopped(HelperFailure::Protected, ends))?;
    }
    Ok(())
}

/// Says the point of no return a step crossed is behind: the run goes on
/// with long work (a build) that Cancel can stop again. Each root step of
/// this run is one of its own, so the last one's crossing never holds the
/// builds after it.
fn released(context: &JobContext) -> Result<(), StoreError> {
    context.progress(Progress::Cancellable(true))
}

/// The question numbers of one run.
#[derive(Debug, Default)]
struct Asks(u32);

impl Asks {
    fn next(&mut self) -> AskId {
        let ask = AskId(self.0);
        self.0 += 1;
        ask
    }
}

fn local(progress: LocalProgress) -> Progress {
    Progress::Local(progress)
}

/// Waits for the open question's answer or for the action's cancel, with no
/// timeout: nothing is running meanwhile, and the person decides when.
fn wait_for(answers: &Answers, context: &JobContext) -> Result<Reply, StoreError> {
    loop {
        if let Some(reply) = answers.take() {
            return Ok(reply);
        }
        context.check_cancel()?;
        let mut fds = vec![PollFd::from_borrowed_fd(answers.wake(), PollFlags::IN)];
        if let Some(cancel) = context.cancel_fd() {
            fds.push(PollFd::from_borrowed_fd(cancel, PollFlags::IN));
        }
        match poll(&mut fds, None) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(errno) => return Err(StoreError::Thread(errno.into())),
        }
    }
}

/// A failed `makepkg`: a signing key the person does not have is its own
/// refusal (the signature check is never skipped).
fn build_failed(tail: &str, ends: &[StepEnd]) -> StoreError {
    stopped(
        if MISSING_KEY.iter().any(|text| tail.contains(text)) {
            HelperFailure::KeyNeeded
        } else {
            HelperFailure::BuildFailed
        },
        ends,
    )
}

/// What `makepkg` says (with `LC_ALL=C`) of a signature it cannot check.
const MISSING_KEY: [&str; 2] = ["unknown public key", "PGP signatures could not be verified"];

/// What a build's files that cannot be taken say: nothing of it was
/// installed.
fn unreadable(why: &BuiltRefusal, ends: &[StepEnd]) -> StoreError {
    stopped(
        match why {
            BuiltRefusal::Folder(_)
            | BuiltRefusal::Unreadable { .. }
            | BuiltRefusal::Missing(_) => HelperFailure::BuildFailed,
            _ => HelperFailure::BuildStopped(BuildStop::Unsafe),
        },
        ends,
    )
}

/// `failure`, or "part of it was done" once a step already changed the
/// system (the repository items): the end never says nothing was changed.
fn stopped(failure: HelperFailure, ends: &[StepEnd]) -> StoreError {
    StoreError::Helper(if ends.is_empty() {
        failure
    } else {
        HelperFailure::Incomplete
    })
}

/// A folder or file of the build that cannot be made, before any step.
fn refused(why: crate::aur::local::LocalError) -> StoreError {
    StoreError::Refused(why.to_string())
}

/// `why` as a refusal, or "part of it was done" once a step already
/// changed the system.
fn refused_after(why: &dyn std::fmt::Display, ends: &[StepEnd]) -> StoreError {
    if ends.is_empty() {
        StoreError::Refused(why.to_string())
    } else {
        stopped(HelperFailure::BuildFailed, ends)
    }
}

/// A name for this run's folder: random, so two runs never share one.
fn run_name() -> Result<String, StoreError> {
    Ok(new_action_id()?.as_str().to_string())
}

#[cfg(test)]
mod tests;
