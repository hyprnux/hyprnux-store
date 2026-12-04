//! `install_aur` (`docs/privileged-helper.md` section 9.7): what the build
//! verb built, installed with one `pacman -U` in the commit unit.
//!
//! Once the request passed its checks and the locks ([`super::admit`]),
//! for the build `id`, which is also this transaction's id:
//!
//! 1. The run folder `/run/hyprnux-store/<id>/` (the build's own is gone by
//!    now), `accepted`, `cancellable`.
//! 2. `pacman-conf`: its repository order, and `LocalFileSigLevel` must not
//!    require a signature ([`local_file_sig_required`]): `build_check`,
//!    `local_signature_required`. The store makes no signing key.
//! 3. Protocol 1's download step and root plan with no target, on the
//!    helper's own databases. A plan that is not empty, or a replacement,
//!    refuses: `build_check`, `system_outdated`.
//! 4. The output folder, by descriptor ([`super::output::check`]): owner,
//!    mode, link count, the name set, the record's uid and age, each file's
//!    size and its sha256 computed against the request's and the record's.
//! 5. The checker's `package` mode on each file, run `k` for file `k`, and
//!    root's checks on each answer ([`check_answer`]).
//! 6. The checker's `plan` mode, run `n`: every requested file's package
//!    once, at its node's version, with no repository; every other line a
//!    package of the helper's databases at the same version. The
//!    protected list on its repository lines.
//! 7. The built deps download (`-Sw --needed`) of those repository lines,
//!    its transcript clear.
//! 8. `outcome` sealed once ([`HashedAurOutcome`]), then at most
//!    [`CONFIRM_WAIT`] for `confirm`, its hash compared once. Then the
//!    protected list read again on the hashed plan and on every answer,
//!    the locks read again ([`super::admit`]), the local database's
//!    fingerprint again.
//! 9. `cancellable` false, phase `committing`, the commit unit with the
//!    `built_install` plan file ([`PlanFile::BuiltInstall`]); the runner
//!    rebuilds the `-U` and runs it under the guard
//!    ([`GuardPlan::of_aur`]).
//! 10. After a `result`, the output folder is removed. A refusal keeps it
//!     until it expires.
//!
//! No step falls back to another, and nothing here parses a package: the
//! checker does, without root.
//!
//! [`GuardPlan::of_aur`]: crate::backend::pacman::questions::GuardPlan::of_aur
//! [`CONFIRM_WAIT`]: crate::helper::download::CONFIRM_WAIT

use std::io::Write;
use std::os::fd::AsFd;
use std::time::Instant;

use hyprnux_policy::Locks;

use super::checker::{
    check_answer, protected_in, run_package, run_plan, CheckerError, RunFor, Subject,
};
use super::outcome::HashedAurOutcome;
use super::output::{self, Output as BuiltOutput};
use super::protocol::{
    AurClientMessage, AurDetail, AurHelperMessage, AurOutcome, AurPhase, AurPhaseMessage,
    AurPlanLine, AurReason, AurRefusal, AurRefusalCode, AurRequest, Bounded, BuiltPlanPackage,
};
use super::request::BuiltFile;
use crate::aurcheck::answer::PackageAnswer;
use crate::backend::pacman::argv::{BuiltInstall, RootSync, Stage};
use crate::backend::pacman::conf::{local_file_sig_check, RepoOrder, SigCheck, PACMAN_CONF_DUMP};
use crate::backend::pacman::questions::{
    parse_built_plan, parse_download, parse_root_plan, DownloadOutcome, Exit as RunExit,
};
use crate::helper::download::{lost_line, mutation, run_step, End, Transcript, Wire, CONFIRM_WAIT};
use crate::helper::exit::Exit;
use crate::helper::follow::{end_unit, run_unit, Phases};
use crate::helper::local::LocalDb;
use crate::helper::protected::{self, ProtectedList, ResolvedPlan};
use crate::helper::protocol::LineReader;
use crate::helper::protocol::{
    self, Accepted, Action, Cancellable, CommitResult, Detail, HelperMessage, PlanPackage, Refusal,
    ResultStatus, Waited,
};
use crate::helper::root::HelperRoot;
use crate::helper::run_dir::{is_run_name, RunBase, RunDir};
use crate::helper::signals::Signals;
use crate::helper::targets::HelperDbs;
use crate::helper::third_party::ThirdParty;
use crate::helper::transaction::{argv_strings, incomplete, plan_refusal};
use crate::helper::unit::{CommitPlan, PlanFile};
use crate::helper::{seams, Family};
use crate::hex::hex;
use crate::ident::{PackageFileName, RepoPkg, TransactionId};
use crate::process::{Exec, ExitKind, MutationStdin};

/// The entry point's program name, for its logs.
fn program() -> &'static str {
    Family::InstallAur.program()
}

/// How `install_aur` ends: protocol 1's [`End`], with `aur.1`'s refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AurEnd {
    Refused(Box<AurRefusal>),
    Cancelled,
    Result(CommitResult),
    Internal(String),
}

impl From<End> for AurEnd {
    fn from(end: End) -> Self {
        match end {
            End::Refused(refusal) => Self::Refused(Box::new(aur_refusal(refusal))),
            End::Cancelled => Self::Cancelled,
            End::Result(result) => Self::Result(result),
            End::Internal(why) => Self::Internal(why),
        }
    }
}

impl From<AurRefusal> for AurEnd {
    fn from(refusal: AurRefusal) -> Self {
        Self::Refused(Box::new(refusal))
    }
}

impl From<Box<AurRefusal>> for AurEnd {
    fn from(refusal: Box<AurRefusal>) -> Self {
        Self::Refused(refusal)
    }
}

impl From<CheckerError> for AurEnd {
    fn from(error: CheckerError) -> Self {
        match error {
            CheckerError::Refused(refusal) => Self::Refused(refusal),
            CheckerError::Internal(why) => Self::Internal(why),
        }
    }
}

/// A protocol 1 refusal, from the steps `install_aur` shares with
/// `install`, as `aur.1` says it: the code of the same word
/// ([`AurRefusalCode::shared`]); the reason, the lock key, the name and
/// the route when `aur.1` has the same word; nothing else (a target index
/// or a repository is protocol 1's alone).
pub fn aur_refusal(refusal: Refusal) -> AurRefusal {
    let code = AurRefusalCode::ALL
        .into_iter()
        .find(|code| code.shared() == Some(refusal.code))
        .unwrap_or(AurRefusalCode::Failed);
    let Detail {
        reason,
        name,
        route,
        key,
        ..
    } = refusal.detail;
    AurDetail {
        reason: reason.and_then(|reason| same_word(&reason)),
        key: key.and_then(|key| same_word(&key)),
        name,
        route,
        ..AurDetail::default()
    }
    .with(code)
}

/// `value` as `aur.1`'s type of the same word, if it has it.
fn same_word<T: serde::Serialize, U: serde::de::DeserializeOwned>(value: &T) -> Option<U> {
    serde_json::from_value(serde_json::to_value(value).ok()?).ok()
}

trait WithCode {
    fn with(self, code: AurRefusalCode) -> AurRefusal;
}

impl WithCode for AurDetail {
    fn with(self, code: AurRefusalCode) -> AurRefusal {
        AurRefusal { code, detail: self }
    }
}

pub(super) fn refusal(code: AurRefusalCode, reason: Option<AurReason>) -> AurEnd {
    AurEnd::from(AurRefusal {
        code,
        detail: AurDetail {
            reason,
            ..AurDetail::default()
        },
    })
}

pub(super) fn build_check(reason: AurReason) -> AurEnd {
    refusal(AurRefusalCode::BuildCheck, Some(reason))
}

pub(super) fn changed() -> AurEnd {
    refusal(AurRefusalCode::Changed, None)
}

/// What an install runs with.
pub struct Context<'a> {
    pub root: &'a HelperRoot,
    pub exec: &'a Exec,
    /// The protected list read at the start; the one after `confirm` is
    /// read again.
    pub protected: &'a ProtectedList,
    /// The request as it came, for the locks read again after `confirm`.
    pub request: &'a AurRequest,
    /// The person who asked (`PKEXEC_UID`): the output folder must be
    /// theirs.
    pub caller: u32,
    pub read_locks: &'a dyn Fn() -> Result<Option<Locks>, hyprnux_policy::Error>,
    /// Now, in seconds since the epoch, for the output folder's age.
    pub now: u64,
}

/// What `install_aur`'s `main` hands over once the request was admitted.
pub struct Start<'a, 'b, F: AsFd, W: Write> {
    pub lines: &'a mut LineReader<F>,
    pub out: &'a mut W,
    pub signals: &'b mut Signals,
    pub caller: u32,
    pub euid: u32,
    pub request: &'a AurRequest,
}

/// The entry point's install: its seams ([`seams`]), the protected list,
/// then [`run`]. A protected list that cannot be used refuses as protocol 1
/// refuses it, in `aur.1`'s words.
// Not reachable in this build: the entry point refuses `install_aur`
// (`super::unavailable`). The tests run `run`.
#[allow(dead_code)]
pub fn entry<F: AsFd, W: Write>(
    start: Start<'_, '_, F, W>,
    build: &TransactionId,
    files: &[BuiltFile],
) -> Exit {
    let seams = match seams(start.euid) {
        Ok(seams) => seams,
        Err(exit) => return exit,
    };
    let protected = match ProtectedList::load(&seams.root) {
        Ok(list) => list,
        Err(why) => {
            eprintln!("{}: the protected list: {why}", program());
            let refusal = aur_refusal(why.refusal());
            let exit = Exit::for_aur_refusal(refusal.code);
            let _ = protocol::send(start.out, &AurHelperMessage::Refused(refusal));
            return exit;
        }
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let ctx = Context {
        root: &seams.root,
        exec: &seams.exec,
        protected: &protected,
        request: start.request,
        caller: start.caller,
        read_locks: &crate::helper::policy::read_system,
        now,
    };
    let mut wire = Wire {
        lines: start.lines,
        out: start.out,
        signals: start.signals,
    };
    run(&ctx, build, files, &mut wire)
}

/// Runs the install of `files` from build `build`, and answers its end:
/// the run folder is removed first (after a unit, only once its runner let
/// go of it). Gives the exit.
pub fn run<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    build: &TransactionId,
    files: &[BuiltFile],
    wire: &mut Wire<'_, F, W>,
) -> Exit {
    // What a helper killed outright left of a build, unless a build runs
    // now: this verb may be the only one to come before the next boot.
    // Before `open_run`, whose cleaning of the ended run folders would
    // remove the records and holders the sweep goes by.
    for said in
        super::build::sweep::sweep_idle(ctx.exec, ctx.root, super::build::sweep::system_unmount)
    {
        eprintln!("{}: sweep: {said}", program());
    }
    let end = match open_run(ctx.root, build) {
        Ok(run) => {
            let end = match install(ctx, &run, files, wire) {
                Ok(end) | Err(end) => end,
            };
            if let Err(why) = run.remove() {
                eprintln!("{}: removing the run folder: {why}", program());
            }
            end
        }
        Err(end) => end,
    };
    answer(wire, end)
}

/// Cleans the ended run folders and makes this one's, under the build's id.
/// That id names the run folder and is the commit runner's one argument: a
/// name the helper may have drawn (32 lowercase hex digits, never the
/// recorded fixtures' id), else `request`, `bad_build_id`.
pub(super) fn open_run(root: &HelperRoot, id: &TransactionId) -> Result<RunDir, AurEnd> {
    if !is_run_name(id.as_str().as_bytes()) {
        return Err(refusal(
            AurRefusalCode::Request,
            Some(AurReason::BadBuildId),
        ));
    }
    let refused = |why: crate::helper::run_dir::RunDirError| match why.refusal() {
        Some(refusal) => AurEnd::from(End::Refused(refusal)),
        None => AurEnd::Internal(format!("the run folder: {why}")),
    };
    let base = RunBase::open(root).map_err(refused)?;
    if let Err(why) = base.clean_ended() {
        eprintln!("{}: cleaning the ended run folders: {why}", program());
    }
    base.create(id).map_err(refused)
}

/// Answers `end` and gives its exit.
pub(super) fn answer<F: AsFd, W: Write>(wire: &mut Wire<'_, F, W>, end: AurEnd) -> Exit {
    match end {
        AurEnd::Refused(refusal) => {
            let exit = Exit::for_aur_refusal(refusal.code);
            let _ = protocol::send(wire.out, &AurHelperMessage::Refused(*refusal));
            exit
        }
        AurEnd::Cancelled => {
            let _ = protocol::send(
                wire.out,
                &AurHelperMessage::Cancelled(protocol::NoFields {}),
            );
            Exit::Cancelled
        }
        AurEnd::Result(result) => {
            let status = result.status;
            let _ = protocol::send(wire.out, &AurHelperMessage::Result(result));
            match status {
                ResultStatus::Done => Exit::Done,
                ResultStatus::DoneWithProblems => Exit::DoneWithProblems,
                ResultStatus::Incomplete => Exit::Incomplete,
            }
        }
        AurEnd::Internal(why) => {
            eprintln!("{}: {why}", program());
            Exit::Internal
        }
    }
}

pub(super) fn send<F: AsFd, W: Write>(
    wire: &mut Wire<'_, F, W>,
    message: &AurHelperMessage,
) -> Result<(), AurEnd> {
    protocol::send(wire.out, message).map_err(|_| AurEnd::Cancelled)
}

pub(super) fn phase<F: AsFd, W: Write>(
    wire: &mut Wire<'_, F, W>,
    phase: AurPhase,
) -> Result<(), AurEnd> {
    send(
        wire,
        &AurHelperMessage::Phase(AurPhaseMessage { phase, node: None }),
    )
}

/// Whether `pacman-conf`'s dump says a file given to `pacman -U` needs a
/// signature: anything but `LocalFileSigLevel`'s package check read as
/// `Optional` or `Never` ([`local_file_sig_check`]), no line and a token
/// that is not libalpm's included. The store makes no signing key, so a
/// required signature refuses.
pub fn local_file_sig_required(dump: &[u8]) -> bool {
    !matches!(
        local_file_sig_check(dump),
        Some(SigCheck::Optional | SigCheck::Never)
    )
}

pub(super) fn transcript_exit(status: ExitKind) -> RunExit {
    match status {
        ExitKind::Code(code) => RunExit::Code(code),
        ExitKind::Signal(_) => RunExit::Signal,
    }
}

/// One checked package of the install.
struct Checked {
    file: PackageFileName,
    answer: PackageAnswer,
    package: BuiltPlanPackage,
}

fn install<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    run: &RunDir,
    files: &[BuiltFile],
    wire: &mut Wire<'_, F, W>,
) -> Result<AurEnd, AurEnd> {
    let id = run.id().clone();
    send(
        wire,
        &AurHelperMessage::Accepted(Accepted { id: id.clone() }),
    )?;
    send(
        wire,
        &AurHelperMessage::Cancellable(Cancellable { value: true }),
    )?;

    // The account the checker runs as (9.3), before anything runs as it.
    if let Err(why) = super::account::check(ctx.root) {
        eprintln!(
            "{}: the account {}: {why}",
            program(),
            super::account::ACCOUNT
        );
        return Err(refusal(
            AurRefusalCode::UnsafeInstall,
            Some(AurReason::BuildAccount),
        ));
    }

    // 2. pacman's configuration.
    let dump = ctx
        .exec
        .run(&PACMAN_CONF_DUMP)
        .map_err(|why| AurEnd::Internal(format!("pacman-conf: {why}")))?;
    if !dump.status.is_success() {
        return Err(AurEnd::Internal(format!(
            "pacman-conf ended {:?}",
            dump.status
        )));
    }
    let order = RepoOrder::parse(&dump.stdout)
        .map_err(|why| AurEnd::Internal(format!("the repository order: {why:?}")))?;
    if local_file_sig_required(&dump.stdout) {
        return Err(build_check(AurReason::LocalSignatureRequired));
    }

    // 3. The system must be up to date.
    phase(wire, AurPhase::Syncing)?;
    let sync = RootSync::new(Vec::new());
    let download = run_step(
        ctx.exec,
        &mutation(
            Stage::Download,
            sync.download_step(&id),
            &id,
            MutationStdin::Null,
        )?,
        wire,
    )?;
    let replacements = clear(&download, ctx.protected)?;
    let dbs = HelperDbs::read(&order, run.sync(), ctx.root.owner()).map_err(|why| {
        eprintln!("{}: the helper's databases: {why}", program());
        refusal(AurRefusalCode::UnsafeInstall, None)
    })?;
    phase(wire, AurPhase::Checking)?;
    let plan_run = run_step(
        ctx.exec,
        &mutation(
            Stage::RootPlan,
            sync.plan_step(&id),
            &id,
            MutationStdin::Null,
        )?,
        wire,
    )?;
    let pending = parse_root_plan(&plan_run.stdout, &plan_run.stderr, plan_run.exit)
        .map_err(|refusal| AurEnd::from(plan_refusal(refusal, Some(ctx.protected))))?;
    if !pending.is_empty() || replacements {
        return Err(build_check(AurReason::SystemOutdated));
    }

    // 4. The output folder.
    let built = output::check(ctx.root, &id, files, ctx.caller, ctx.now)?;
    let local = read_local(ctx.root)?;

    // 5. Each file through the checker, and root's checks on its answer.
    let mut checked = Vec::with_capacity(built.files.len());
    for (k, file) in built.files.iter().enumerate() {
        let fd = file
            .fd
            .try_clone()
            .map_err(|why| AurEnd::Internal(format!("a built file: {why}")))?;
        let k = u32::try_from(k).map_err(|_| AurEnd::Internal("too many files".into()))?;
        let checked_for = RunFor {
            root: ctx.root,
            build: &id,
            subject: Subject::File(&file.name),
        };
        let answer = run_package(ctx.exec, &checked_for, &id, k, fd, program())?;
        let Some((node, package)) = built.record.package(&file.name) else {
            return Err(changed());
        };
        let summary = check_answer(&answer, node, package, ctx.protected)?;
        let action = if local.version(&answer.pkgname).is_some() {
            Action::Upgrade
        } else {
            Action::Install
        };
        checked.push(Checked {
            file: file.name.clone(),
            package: BuiltPlanPackage {
                name: answer.pkgname.clone(),
                version: node.version.clone(),
                action,
                file: file.name.clone(),
                summary,
            },
            answer,
        });
    }

    // 6. pacman's plan, from the checker.
    let names: Vec<PackageFileName> = checked.iter().map(|c| c.file.clone()).collect();
    let n = u32::try_from(checked.len()).map_err(|_| AurEnd::Internal("too many files".into()))?;
    let checked_for = RunFor {
        root: ctx.root,
        build: &id,
        subject: Subject::Plan,
    };
    let plan_out = run_plan(ctx.exec, &checked_for, &id, n, &names, program())?;
    let lines = parse_built_plan(
        &plan_out.stdout,
        &plan_out.stderr,
        transcript_exit(plan_out.status),
    )
    .map_err(|refusal| AurEnd::from(plan_refusal(refusal, Some(ctx.protected))))?;
    let third_party =
        ThirdParty::read(ctx.root).map_err(|refusal| AurEnd::from(End::Refused(refusal)))?;
    let mut plan = Vec::with_capacity(lines.len());
    let mut deps = Vec::new();
    let mut download_bytes = 0u64;
    let mut seen = vec![false; checked.len()];
    for line in &lines {
        match &line.repo {
            None => {
                let at = checked
                    .iter()
                    .position(|c| c.package.name == line.name)
                    .ok_or_else(changed)?;
                if seen[at] || checked[at].package.version.as_str() != line.version {
                    return Err(changed());
                }
                seen[at] = true;
                plan.push(AurPlanLine::Built(checked[at].package.clone()));
            }
            Some(repo) => {
                let package = RepoPkg::new(repo.clone(), line.name.clone());
                match dbs.package(&package) {
                    Some((version, size)) if version == line.version => {
                        download_bytes = download_bytes.saturating_add(size.unwrap_or(0));
                    }
                    _ => return Err(changed()),
                }
                plan.push(AurPlanLine::Repo(PlanPackage {
                    repo: repo.clone(),
                    name: line.name.clone(),
                    version: line.version.clone(),
                    action: if local.version(&line.name).is_some() {
                        Action::Upgrade
                    } else {
                        Action::Install
                    },
                    third_party: third_party.of(repo),
                }));
                deps.push(package);
            }
        }
    }
    if seen.iter().any(|seen| !seen) {
        return Err(changed());
    }
    protected::verdict(
        ctx.protected,
        &ResolvedPlan {
            lines: deps.clone(),
            ..ResolvedPlan::default()
        },
    )
    .map_err(|found| AurEnd::from(End::Refused(found.refusal())))?;
    third_party
        .check_signed(deps.iter().map(RepoPkg::repo), &order)
        .map_err(AurEnd::from)?;

    // 7. The repository packages the plan needs, signed, into the cache.
    let install = BuiltInstall::new(names.clone(), deps);
    if let Some(argv) = install.deps_download_step(&id) {
        phase(wire, AurPhase::Downloading)?;
        let fetched = run_step(
            ctx.exec,
            &mutation(Stage::BuiltDepsDownload, argv, &id, MutationStdin::Null)?,
            wire,
        )?;
        if clear(&fetched, ctx.protected)? {
            return Err(changed());
        }
    }

    // 8. The outcome, the confirmation, and the checks again.
    let outcome = AurOutcome {
        id: id.clone(),
        verb: Family::InstallAur.verb().to_string(),
        files: Bounded::new(names).map_err(|_| AurEnd::Internal("the file count".into()))?,
        plan,
        replacements: Vec::new(),
        removals: Vec::new(),
        download_bytes,
        commit_argv: vec![argv_strings(&install.install_step(&id))],
    };
    let hashed = HashedAurOutcome::seal(outcome);
    hashed.send(wire.out).map_err(|_| AurEnd::Cancelled)?;
    let hash = wait_for_confirm(wire)?;
    // Compared once: a wrong hash has no second try.
    if !hashed.is_confirmed_by(&hash) {
        return Err(refusal(AurRefusalCode::Hash, None));
    }
    recheck(ctx, &hashed, &checked)?;
    if read_local(ctx.root)?.fingerprint() != local.fingerprint() {
        return Err(changed());
    }

    // 9. The point of no return.
    commit(ctx, run, wire, &hashed, &local, built)
}

/// The download transcript, clear: `Ok(true)` when it shows a
/// replacement, a refusal as protocol 1 answers it.
pub(super) fn clear(download: &Transcript, list: &ProtectedList) -> Result<bool, AurEnd> {
    match parse_download(&download.stdout, &download.stderr, download.exit) {
        DownloadOutcome::Clear { replacements, .. } => Ok(!replacements.is_empty()),
        DownloadOutcome::Refused(refusal) => Err(AurEnd::from(plan_refusal(refusal, Some(list)))),
    }
}

pub(super) fn read_local(root: &HelperRoot) -> Result<LocalDb, AurEnd> {
    LocalDb::read(root).map_err(|why| {
        eprintln!("{}: the local database: {why}", program());
        refusal(AurRefusalCode::UnsafeInstall, None)
    })
}

/// The one wait for `confirm`: bounded by [`CONFIRM_WAIT`], on stdin and
/// the signals' pipe. A signal, `cancel` or end of file cancels; an
/// unreadable line or any other message refuses.
pub(super) fn wait_for_confirm<F: AsFd, W: Write>(
    wire: &mut Wire<'_, F, W>,
) -> Result<String, AurEnd> {
    let deadline = Instant::now() + CONFIRM_WAIT;
    match wire.lines.next_line_or(deadline, wire.signals.fd()) {
        Ok(Waited::Watched) => {
            wire.signals.take();
            Err(AurEnd::Cancelled)
        }
        Ok(Waited::Line(line)) => match protocol::parse::<AurClientMessage>(&line) {
            Ok(AurClientMessage::Cancel(_)) => Err(AurEnd::Cancelled),
            Ok(AurClientMessage::Confirm(answer)) => Ok(answer.hash),
            Ok(_) => Err(refusal(
                AurRefusalCode::Request,
                Some(AurReason::UnexpectedMessage),
            )),
            Err(_) => Err(refusal(
                AurRefusalCode::Request,
                Some(AurReason::BadMessage),
            )),
        },
        Err(error) => Err(AurEnd::from(lost_line(error))),
    }
}

/// After `confirm`: the protected list read again, on the hashed plan's
/// repository lines and on every checker answer, and the locks read again
/// on the request.
fn recheck(
    ctx: &Context<'_>,
    hashed: &HashedAurOutcome,
    checked: &[Checked],
) -> Result<(), AurEnd> {
    let list = ProtectedList::load(ctx.root).map_err(|why| {
        eprintln!("{}: the protected list: {why}", program());
        AurEnd::from(End::Refused(why.refusal()))
    })?;
    protected::verdict(
        &list,
        &ResolvedPlan {
            lines: hashed.repo_lines(),
            ..ResolvedPlan::default()
        },
    )
    .map_err(|found| AurEnd::from(End::Refused(found.refusal())))?;
    for checked in checked {
        protected_in(&checked.answer, &list)?;
    }
    let body = super::request::check_entry(Family::InstallAur, ctx.request)
        .map_err(|why| AurEnd::from(why.refusal()))?;
    super::admit(
        Family::InstallAur,
        &ctx.request.assumed,
        body,
        (ctx.read_locks)(),
    )
    .map_err(AurEnd::Refused)
}

/// The commit, past the point of no return: a failed send stops only the
/// relay. After a `result` the output folder is removed.
fn commit<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    run: &RunDir,
    wire: &mut Wire<'_, F, W>,
    hashed: &HashedAurOutcome,
    local: &LocalDb,
    built: BuiltOutput,
) -> Result<AurEnd, AurEnd> {
    let _ = send(
        wire,
        &AurHelperMessage::Cancellable(Cancellable { value: false }),
    );
    let _ = phase(wire, AurPhase::Committing);
    let line = String::from_utf8(hashed.line().to_vec())
        .map_err(|_| AurEnd::Internal("an outcome that is not text".to_string()))?;
    let plan = PlanFile::BuiltInstall(CommitPlan {
        outcome: line,
        local: hex(&local.fingerprint()),
    });
    let unit = run_unit(ctx.exec, run, wire, &plan, Phases::Commit);
    let _ = end_unit(program(), run, |_| ());
    let status = unit.map_err(AurEnd::from)?;
    let end = read_result(run).unwrap_or_else(|why| {
        eprintln!(
            "{}: the commit unit ended {status:?} without a result: {why}",
            program()
        );
        AurEnd::Result(incomplete(ctx.root, local))
    });
    if matches!(end, AurEnd::Result(_)) {
        if let Err(errno) = built.remove() {
            eprintln!("{}: removing the output folder: error {errno}", program());
        }
    }
    Ok(end)
}

/// What the runner wrote in the result file: a `result`, or a `refused` it
/// found before pacman ran (protocol 1's line, said as `aur.1` says it).
pub(super) fn read_result(run: &RunDir) -> Result<AurEnd, String> {
    let bytes = run
        .read_result()
        .map_err(|why| why.to_string())?
        .ok_or_else(|| "no result file".to_string())?;
    match protocol::parse::<HelperMessage>(&bytes) {
        Ok(HelperMessage::Result(result)) => Ok(AurEnd::Result(result)),
        Ok(HelperMessage::Refused(refusal)) => Ok(AurEnd::from(aur_refusal(refusal))),
        Ok(_) => Err("a result file of another kind".to_string()),
        Err(why) => Err(format!("an unreadable result file: {why:?}")),
    }
}

#[cfg(test)]
mod tests;
