//! One transaction, from its run folder to the confirmation
//! (`docs/privileged-helper.md` section 7, steps 2 to 6).
//!
//! `install` and `sysupgrade`:
//!
//! 1. The run folder: the ended ones are cleaned, a new `<id>/` is made and
//!    locked (`LOCK_SH`, held until the helper ends). `accepted`, then
//!    `cancellable`.
//! 2. The download step (`-Syuw`, stdin closed), watched by [`run_step`].
//! 3. The helper's own databases, read through the run folder's `db/sync/`
//!    descriptor: each target a package of a repository with `Install`
//!    ([`HelperDbs::check_targets`]); then the transcript
//!    ([`KeyringStep::after_download`]). A missing key, the first time in
//!    the transaction, is the keyring pre-step ([`keyring::prestep`]), then
//!    steps 2 and 3 again; the second is `keyring_fallback`.
//! 4. The root plan (`-Sup`, stdin closed), each line held to the helper's
//!    databases at the same version; each replacement of the transcript in
//!    the plan, its old package installed.
//! 5. The protected list and the locks on that plan, the local database
//!    read with its fingerprint, the `outcome` sealed once
//!    ([`HashedOutcome::seal`]), and its plan held to the download's
//!    `Packages (N)` list ([`GuardPlan::of`]): the plan that is hashed is
//!    the one the download resolved.
//! 6. `outcome`, then at most [`CONFIRM_WAIT`](super::download::CONFIRM_WAIT)
//!    for `confirm`, its hash compared once. Then the protected list and
//!    the locks again on the hashed plan, and the local database's
//!    fingerprint again.
//! 7. The point of no return: `cancellable` false, phase `committing`, and
//!    the commit in the transient unit ([`run_unit`]), its plan the
//!    `outcome` line as it was hashed and that fingerprint. The commit
//!    runner ([`super::commit`]) checks it all again under pacman's lock,
//!    runs the commit and writes the result file; the helper relays its
//!    output, waits for the runner to let go of `<id>/` ([`end_unit`]),
//!    then answers what the file says. No file (the runner ended without
//!    one) is `incomplete`, with what the local database shows.
//!
//! `remove` runs the removal plan (`-Rsp`, or `-Rp` for the targets alone,
//! as the request's `remove_mode` says; stdin closed) in place of steps 2
//! to 4, against the system's databases, with no network.
//!
//! **No answer to a plan-time question.** Every run here has stdin closed
//! (`/dev/null`). The download step answers its own questions under
//! `--noconfirm` and its transcript is read for each one (a provider menu, a
//! conflict, a key import refuses). Print mode answers its questions itself
//! and prints none, so a line of a plan that reads like a prompt is a run
//! this reader does not know: it refuses (`question`), and nothing ever
//! answers it for us.
//!
//! From step 7 on nothing is cancellable and a lost app only stops the
//! relay: the unit runs to its end.

use std::io::Write;
use std::os::fd::AsFd;

use hyprnux_policy::Locks;

use super::download::{mutation, run_step, unexpected, wait_for_answer, End, Transcript, Wire};
use super::follow::{end_unit, run_unit, Phases};
use super::keyring;
use super::local::LocalDb;
use super::outcome::{HashedOutcome, OutcomeHead};
use super::protected::{self, ProtectedList, ResolvedPlan, Unusable};
use super::protocol::{
    self, Accepted, Cancellable, ClientMessage, CommitResult, Detail, HelperMessage, Outcome,
    Phase, PlanRemoval, Reason, Refusal, RefusalCode, ResultStatus,
};
use super::request::{ValidRequest, ValidTargets};
use super::root::HelperRoot;
use super::run_dir::{new_id, RunBase, RunDir};
use super::targets::HelperDbs;
use super::third_party::ThirdParty;
use super::unit::{CommitPlan, PlanFile};
use super::{check_locks, Family};
use crate::backend::pacman::argv::{Argv, RootRemove, RootSync, RootTarget, Stage};
use crate::backend::pacman::conf::read_repo_order;
use crate::backend::pacman::keyring::{KeyringDecision, KeyringStep};
use crate::backend::pacman::questions::{
    parse_removal_plan, parse_root_plan, DownloadOutcome, GuardPlan, Refusal as PlanRefusal,
};
use crate::hex::hex;
use crate::ident::TransactionId;
use crate::process::{Exec, MutationStdin};

/// What a transaction runs with.
pub struct Context<'a> {
    pub family: Family,
    pub valid: &'a ValidRequest,
    pub root: &'a HelperRoot,
    pub exec: &'a Exec,
    /// The protected list read at the start, for the checks before
    /// `confirm`; the one after it is read again.
    pub protected: &'a ProtectedList,
}

/// Runs the transaction and answers its end: the run folder is removed
/// first (after a unit, only once its runner let go of it), then
/// `result`, `refused` or `cancelled` is sent. Gives the exit.
pub fn run<F: AsFd, W: Write>(ctx: &Context<'_>, wire: &mut Wire<'_, F, W>) -> super::exit::Exit {
    let run = match open_run(ctx.root) {
        Ok(run) => run,
        Err(end) => return answer(ctx.family, wire, end),
    };
    let end = match ctx.valid.targets() {
        ValidTargets::Remove(..) => remove(ctx, &run, wire),
        ValidTargets::None | ValidTargets::Install(_) => sync(ctx, &run, wire),
    };
    if let Err(why) = run.remove() {
        eprintln!("{}: removing the run folder: {why}", ctx.family.program());
    }
    answer(ctx.family, wire, end)
}

/// Cleans the ended run folders and makes this transaction's.
fn open_run(root: &HelperRoot) -> Result<RunDir, End> {
    let refused = |why: super::run_dir::RunDirError| match why.refusal() {
        Some(refusal) => End::Refused(refusal),
        None => End::Internal(format!("the run folder: {why}")),
    };
    let base = RunBase::open(root).map_err(refused)?;
    if let Err(why) = base.clean_ended() {
        // A folder left over takes room, nothing more: the new one is
        // checked on its own.
        eprintln!("hyprnux-store-helper: cleaning the ended run folders: {why}");
    }
    let id = new_id().map_err(refused)?;
    base.create(&id).map_err(refused)
}

/// Answers `end` and gives its exit.
fn answer<F: AsFd, W: Write>(
    family: Family,
    wire: &mut Wire<'_, F, W>,
    end: End,
) -> super::exit::Exit {
    use super::exit::Exit;
    match end {
        End::Refused(refusal) => {
            let code = refusal.code;
            let _ = protocol::send(wire.out, &HelperMessage::Refused(refusal));
            Exit::for_refusal(code)
        }
        End::Cancelled => {
            let _ = protocol::send(wire.out, &HelperMessage::Cancelled(protocol::NoFields {}));
            Exit::Cancelled
        }
        End::Result(result) => {
            let status = result.status;
            let _ = protocol::send(wire.out, &HelperMessage::Result(result));
            match status {
                ResultStatus::Done => Exit::Done,
                ResultStatus::DoneWithProblems => Exit::DoneWithProblems,
                ResultStatus::Incomplete => Exit::Incomplete,
            }
        }
        End::Internal(why) => {
            eprintln!("{}: {why}", family.program());
            Exit::Internal
        }
    }
}

/// `install` and `sysupgrade`, as the module says.
fn sync<F: AsFd, W: Write>(ctx: &Context<'_>, run: &RunDir, wire: &mut Wire<'_, F, W>) -> End {
    match sync_checked(ctx, run, wire) {
        Ok(end) | Err(end) => end,
    }
}

fn sync_checked<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    run: &RunDir,
    wire: &mut Wire<'_, F, W>,
) -> Result<End, End> {
    let id = run.id().clone();
    start(wire, &id)?;
    let targets = match ctx.valid.targets() {
        ValidTargets::Install(targets) => targets.clone(),
        ValidTargets::None | ValidTargets::Remove(..) => Vec::new(),
    };
    let order = read_repo_order(ctx.exec)
        .map_err(|why| End::Internal(format!("the repository order: {why:?}")))?;
    let sync = RootSync::new(targets.clone());

    // The download step, the helper's own databases, then the transcript:
    // a missing key, the first time, is the keyring pre-step, then the
    // download step again.
    let mut keyring = KeyringStep::new(id.clone());
    let (download, dbs, replacements) = loop {
        wire.phase(Phase::Syncing)?;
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
        let dbs = HelperDbs::read(&order, run.sync(), ctx.root.owner());
        if let Ok(dbs) = &dbs {
            dbs.check_targets(&targets, &order)
                .map_err(|why| End::Refused(why.refusal(&targets)))?;
        }
        match keyring.after_download(&download.stdout, &download.stderr, download.exit) {
            KeyringDecision::NotNeeded(DownloadOutcome::Clear { replacements, .. }) => {
                break (download, dbs, replacements)
            }
            KeyringDecision::NotNeeded(DownloadOutcome::Refused(refusal)) => {
                return Err(plan_refusal(refusal, Some(ctx.protected)))
            }
            KeyringDecision::Fallback(fallback) => {
                return Err(keyring::fall_back(ctx.family.program(), &fallback))
            }
            KeyringDecision::Eligible(eligible) => keyring::prestep(ctx, run, wire, eligible)?,
        }
    };
    let dbs = dbs.map_err(|why| {
        eprintln!("{}: the helper's databases: {why}", ctx.family.program());
        End::refused(RefusalCode::UnsafeInstall, Reason::SyncDatabase)
    })?;

    // The root plan, held to the databases and the transcript.
    wire.phase(Phase::Checking)?;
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
    let lines = parse_root_plan(&plan_run.stdout, &plan_run.stderr, plan_run.exit)
        .map_err(|refusal| plan_refusal(refusal, Some(ctx.protected)))?;
    let mut download_bytes = 0u64;
    for line in &lines {
        match dbs.package(&line.package) {
            Some((version, size)) if version == line.version => {
                download_bytes = download_bytes.saturating_add(size.unwrap_or(0));
            }
            _ => return Err(changed()),
        }
    }
    let local = read_local(ctx)?;
    for replacement in &replacements {
        let in_plan = lines.iter().any(|line| line.package == replacement.new);
        if !in_plan || local.version(&replacement.old).is_none() {
            return Err(changed());
        }
    }

    // The protected list and the locks on that plan.
    let resolved = ResolvedPlan {
        lines: lines.iter().map(|line| line.package.clone()).collect(),
        replacements: replacements
            .iter()
            .map(|r| protected::Replacement {
                old: r.old.clone(),
                new: r.new.clone(),
            })
            .collect(),
        ..ResolvedPlan::default()
    };
    check_plan(
        ctx.family,
        ctx.valid,
        ctx.protected,
        super::policy::read_system(),
        &resolved,
    )
    .map_err(End::Refused)?;

    // Third-party repositories: marked, and held to signed packages.
    let third_party = ThirdParty::read(ctx.root).map_err(End::Refused)?;
    third_party.check_signed(lines.iter().map(|line| line.package.repo()), &order)?;

    // The outcome, sealed once, and held to what the download listed.
    let head = OutcomeHead {
        id: id.clone(),
        verb: ctx.family.verb().to_string(),
        targets: targets.iter().map(RootTarget::to_arg).collect(),
        commit_argv: vec![argv_strings(&sync.commit_step(&id))],
    };
    let outcome = Outcome::from_plan(
        head,
        &lines,
        &replacements,
        &local,
        &third_party,
        download_bytes,
    );
    let hashed = HashedOutcome::seal(outcome);
    if !download_listed(&hashed, &download) {
        return Err(changed());
    }
    confirm(ctx, run, wire, &hashed, &local)
}

/// Whether the download step's transcript listed exactly the hashed plan:
/// its `Packages (N)` list, up to the download question, equal to it
/// ([`GuardPlan::of`]), or no list at all for a plan with nothing in it.
pub fn download_listed(hashed: &HashedOutcome, download: &Transcript) -> bool {
    let listed = before_download_question(&download.stdout);
    let outcome = hashed.outcome();
    if outcome.plan.is_empty() && outcome.removals.is_empty() {
        return !has_list(listed);
    }
    GuardPlan::of(hashed).is_listed_in(listed)
}

/// stdout up to the line of pacman's download question, which comes right
/// after the list and its totals.
fn before_download_question(stdout: &[u8]) -> &[u8] {
    let mut at = 0;
    for line in stdout.split_inclusive(|&byte| byte == b'\n') {
        if line.starts_with(b":: Proceed with download?") {
            return &stdout[..at];
        }
        at += line.len();
    }
    stdout
}

fn has_list(stdout: &[u8]) -> bool {
    stdout
        .split(|&byte| byte == b'\n')
        .any(|line| line.starts_with(b"Packages (") || line.starts_with(b"Package ("))
}

/// `remove`, as the module says.
fn remove<F: AsFd, W: Write>(ctx: &Context<'_>, run: &RunDir, wire: &mut Wire<'_, F, W>) -> End {
    match remove_checked(ctx, run, wire) {
        Ok(end) | Err(end) => end,
    }
}

fn remove_checked<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    run: &RunDir,
    wire: &mut Wire<'_, F, W>,
) -> Result<End, End> {
    let id = run.id().clone();
    start(wire, &id)?;
    let ValidTargets::Remove(names, mode) = ctx.valid.targets() else {
        return Err(End::Internal("a removal without names".to_string()));
    };
    let remove = RootRemove::new(names.clone(), *mode);
    wire.phase(Phase::Checking)?;
    let plan_run = run_step(
        ctx.exec,
        &mutation(
            remove.plan_stage(),
            remove.plan_step(&id),
            &id,
            MutationStdin::Null,
        )?,
        wire,
    )?;
    let removed = parse_removal_plan(&plan_run.stdout, &plan_run.stderr, plan_run.exit)
        .map_err(|refusal| plan_refusal(refusal, Some(ctx.protected)))?;
    let local = read_local(ctx)?;
    let mut removals = Vec::new();
    for name in &removed {
        let Some(version) = local.version(name) else {
            return Err(changed());
        };
        removals.push(PlanRemoval {
            name: name.clone(),
            version: version.to_string(),
        });
    }
    if names.iter().any(|name| !removed.contains(name)) {
        return Err(changed());
    }
    let resolved = ResolvedPlan {
        removed_targets: names.clone(),
        removals: removed,
        ..ResolvedPlan::default()
    };
    check_plan(
        ctx.family,
        ctx.valid,
        ctx.protected,
        super::policy::read_system(),
        &resolved,
    )
    .map_err(End::Refused)?;
    let hashed = HashedOutcome::seal(Outcome {
        id: id.clone(),
        verb: ctx.family.verb().to_string(),
        targets: names.iter().map(ToString::to_string).collect(),
        plan: Vec::new(),
        replacements: Vec::new(),
        removals,
        download_bytes: 0,
        commit_argv: vec![argv_strings(&remove.commit_step(&id))],
    });
    confirm(ctx, run, wire, &hashed, &local)
}

/// `accepted` and `cancellable`.
fn start<F: AsFd, W: Write>(wire: &mut Wire<'_, F, W>, id: &TransactionId) -> Result<(), End> {
    wire.send(&HelperMessage::Accepted(Accepted { id: id.clone() }))?;
    wire.send(&HelperMessage::Cancellable(Cancellable { value: true }))
}

/// An argv as the protocol carries it, each part as text.
pub fn argv_strings(argv: &Argv) -> Vec<String> {
    argv.as_slice()
        .iter()
        .map(|part| part.to_string_lossy().into_owned())
        .collect()
}

fn read_local(ctx: &Context<'_>) -> Result<LocalDb, End> {
    LocalDb::read(ctx.root).map_err(|why| {
        eprintln!("{}: the local database: {why}", ctx.family.program());
        End::refused(RefusalCode::UnsafeInstall, Reason::LocalDatabase)
    })
}

fn changed() -> End {
    End::code(RefusalCode::Changed)
}

/// `outcome`, the wait for `confirm`, the checks after it and the commit.
fn confirm<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    run: &RunDir,
    wire: &mut Wire<'_, F, W>,
    hashed: &HashedOutcome,
    local: &LocalDb,
) -> Result<End, End> {
    hashed.send(wire.out).map_err(|_| End::Cancelled)?;
    match wait_for_answer(wire)? {
        ClientMessage::Confirm(answer) => {
            // Compared once: a wrong hash has no second try.
            if !hashed.is_confirmed_by(&answer.hash) {
                return Err(End::code(RefusalCode::Hash));
            }
        }
        _ => return Err(unexpected()),
    }
    // Everything is checked again on what was hashed, read again.
    recheck(
        ctx.family,
        ctx.valid,
        hashed,
        ProtectedList::load(ctx.root),
        super::policy::read_system(),
    )
    .map_err(End::Refused)?;
    if read_local(ctx)?.fingerprint() != local.fingerprint() {
        return Err(changed());
    }

    // The point of no return. From here a failed send stops only the
    // relay: the commit goes on.
    let _ = wire.send(&HelperMessage::Cancellable(Cancellable { value: false }));
    let _ = wire.phase(Phase::Committing);
    let line = String::from_utf8(hashed.line().to_vec())
        .map_err(|_| End::Internal("an outcome that is not text".to_string()))?;
    let plan = PlanFile::Commit(CommitPlan {
        outcome: line,
        local: hex(&local.fingerprint()),
    });
    let unit = run_unit(ctx.exec, run, wire, &plan, Phases::Commit);
    // Waits for the runner, whatever `systemd-run` did. The result file is
    // beside `<id>/`: read even when the folder was not this run's anymore.
    let _ = end_unit(ctx.family.program(), run, |_| ());
    let status = unit?;
    Ok(read_result(run).unwrap_or_else(|why| {
        eprintln!(
            "{}: the commit unit ended {status:?} without a result: {why}",
            ctx.family.program()
        );
        End::Result(incomplete(ctx.root, local))
    }))
}

/// What the runner wrote in the result file: a `result`, or a `refused` it
/// found before pacman ran.
fn read_result(run: &RunDir) -> Result<End, String> {
    let bytes = run
        .read_result()
        .map_err(|why| why.to_string())?
        .ok_or_else(|| "no result file".to_string())?;
    match protocol::parse::<HelperMessage>(&bytes) {
        Ok(HelperMessage::Result(result)) => Ok(End::Result(result)),
        Ok(HelperMessage::Refused(refusal)) => Ok(End::Refused(refusal)),
        Ok(_) => Err("a result file of another kind".to_string()),
        Err(why) => Err(format!("an unreadable result file: {why:?}")),
    }
}

/// `incomplete`, with what the local database shows changed since
/// `before` (nothing, when it cannot be read).
pub fn incomplete(root: &HelperRoot, before: &LocalDb) -> CommitResult {
    let changed = LocalDb::read(root)
        .map(|after| before.changed_in(&after))
        .unwrap_or_default();
    let store_updated = changed.iter().any(|name| name.as_str() == STORE_PACKAGE);
    CommitResult {
        status: ResultStatus::Incomplete,
        changed,
        pacnew: Vec::new(),
        hook_failures: Vec::new(),
        store_updated,
    }
}

/// The store's own package: a result that changed it offers a restart.
pub const STORE_PACKAGE: &str = "hyprnux-store";

/// The protected list and the locks, read again after `confirm`, on the
/// hashed plan ([`HashedOutcome::resolved_plan`]).
pub fn recheck(
    family: Family,
    valid: &ValidRequest,
    hashed: &HashedOutcome,
    protected: Result<ProtectedList, Unusable>,
    locks: Result<Option<Locks>, hyprnux_policy::Error>,
) -> Result<(), Refusal> {
    let list = protected.map_err(|why| {
        eprintln!("{}: the protected list: {why}", family.program());
        why.refusal()
    })?;
    check_plan(family, valid, &list, locks, &hashed.resolved_plan(valid))
}

/// The protected list's verdict and the locks on a resolved plan, its
/// lines with their repositories: the one check made before the outcome
/// and again after `confirm`.
pub fn check_plan(
    family: Family,
    valid: &ValidRequest,
    list: &ProtectedList,
    locks: Result<Option<Locks>, hyprnux_policy::Error>,
    resolved: &ResolvedPlan,
) -> Result<(), Refusal> {
    protected::verdict(list, resolved).map_err(|found| found.refusal())?;
    check_locks(family, valid, locks, &resolved.lines).map(|_| ())
}

/// A refused plan or download as the protocol answers it. A conflict
/// that would remove a protected package is `protected` first; without a
/// usable `list` it is a `question`, never a pass.
pub fn plan_refusal(refusal: PlanRefusal, list: Option<&ProtectedList>) -> End {
    let question = || End::code(RefusalCode::Question);
    match refusal {
        PlanRefusal::Conflict { b, .. } => {
            let plan = ResolvedPlan {
                conflicts: vec![b.name],
                ..ResolvedPlan::default()
            };
            match list.map(|list| protected::verdict(list, &plan)) {
                Some(Err(found)) => End::Refused(found.refusal()),
                Some(Ok(())) | None => question(),
            }
        }
        PlanRefusal::Providers { .. }
        | PlanRefusal::Unresolvable { .. }
        | PlanRefusal::Corrupted { .. }
        | PlanRefusal::Ignored { .. }
        | PlanRefusal::UnknownQuestion { .. } => question(),
        PlanRefusal::Unreadable(_) => End::refused(RefusalCode::Question, Reason::Unreadable),
        PlanRefusal::KeyImport { .. } => End::code(RefusalCode::Key),
        PlanRefusal::NotFound { .. } => End::refused(RefusalCode::Request, Reason::UnknownTarget),
        PlanRefusal::Needed { breaks } => End::Refused(Refusal {
            code: RefusalCode::Request,
            detail: Detail {
                reason: Some(Reason::Needed),
                name: breaks.into_iter().next().map(|broken| broken.removing),
                ..Detail::default()
            },
        }),
        PlanRefusal::UnknownRepo { .. } => {
            End::refused(RefusalCode::Request, Reason::UnknownRepository)
        }
        PlanRefusal::Failed { .. } => End::code(RefusalCode::Failed),
    }
}

#[cfg(test)]
mod tests;
