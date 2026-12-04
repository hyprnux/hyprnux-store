//! `install_local` (`docs/privileged-helper.md` section 9bis): one package
//! the person built under their own account, its bytes on stdin, installed
//! with one `pacman -U` of root's own copy in the commit unit. The
//! `install-aur` entry point's second verb; root never builds and never
//! reads the person's files.
//!
//! Once the request passed its checks and the locks ([`super::admit`]),
//! for the header's `id`, `name`, `version`, `sha256`, `size` and
//! `has_install` ([`LocalHeader`]):
//!
//! 1. The journal entry of the attempt ([`super::journal`]): none sent,
//!    nothing done (`unsafe_install`, `journal`).
//! 2. The run folder `/run/hyprnux-store/<id>/` (a name the helper could
//!    have drawn, new), `accepted`, `cancellable`.
//! 3. The copy folder `/var/cache/hyprnux-store/built/<id>/` (root 0700,
//!    new) and in it [`LOCAL_PACKAGE_FILE`] (root 0600, `O_CREAT | O_EXCL |
//!    O_NOFOLLOW`): exactly `size` bytes from stdin written to it, hashed
//!    as they are written ([`receive`]). Short: `changed`, `package_short`;
//!    no byte for [`BYTE_WAIT`]: `timeout`; a signal cancels. The sha256 is
//!    compared before anything reads the copy: `changed`,
//!    `package_checksum`.
//! 4. The copy read in-process ([`check_package`], the checker's own
//!    reader, bounded) and held to the header ([`check_copy`]): a package
//!    root does not read is `unsafe_install`, `package_unreadable`; another
//!    `pkgname` or `pkgver` is `changed`, `package_mismatch`; an `.INSTALL`
//!    the header did not announce, or none where it did, is `changed`,
//!    `install_script_mismatch`; an `arch` other than `x86_64` or `any` is
//!    `unsafe_install`, `architecture`; a protected `pkgname`, or
//!    `provides`, `conflicts`, `replaces` naming one, is `protected`.
//! 5. As `install_aur` from here: `pacman-conf` (`LocalFileSigLevel` must
//!    not require a signature), the download step and the root plan with
//!    no target (the system up to date), the `-U`'s own plan in print mode
//!    on the helper's databases ([`BuiltInstall::plan_step`]), the
//!    repository packages it needs downloaded, `outcome` sealed once, one
//!    `confirm`, the protected list, the locks and the local database
//!    read again, then the commit unit with the `built_install` plan file,
//!    whose runner rebuilds the `-U` of the copy and runs it under the
//!    guard.
//! 6. The copy folder and the run folder are removed however it ended,
//!    then the journal entry of the end.
//!
//! No error message quotes a byte of the package: refusals carry fixed
//! words, the log the request's own typed values.
//!
//! [`check_package`]: crate::aurcheck::package::check_package

use std::fs::File;
use std::io::{BufReader, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};
use sha2::{Digest, Sha256};

use super::build::folders::{self, Made};
use super::checker::protected_in;
use super::install::{
    answer, build_check, changed, clear, open_run, phase, read_local, read_result, refusal, send,
    wait_for_confirm, AurEnd, Context, Start,
};
use super::journal;
use super::outcome::HashedAurOutcome;
use super::protocol::{
    AurHelperMessage, AurOutcome, AurPhase, AurPlanLine, AurReason, AurRefusalCode, Bounded,
    BuiltPlanPackage, PackageSummary, LOCAL_PACKAGE_FILE, LOCAL_VERB,
};
use super::request::LocalHeader;
use crate::aurcheck::answer::PackageAnswer;
use crate::aurcheck::package::{check_package, Limits};
use crate::backend::pacman::argv::{BuiltInstall, RootSync, Stage};
use crate::backend::pacman::conf::{RepoOrder, PACMAN_CONF_DUMP};
use crate::backend::pacman::questions::{parse_built_plan, parse_root_plan};
use crate::helper::download::{mutation, run_step, End, Wire};
use crate::helper::exit::Exit;
use crate::helper::follow::{end_unit, run_unit, Phases};
use crate::helper::local::LocalDb;
use crate::helper::protected::{self, ProtectedList, ResolvedPlan};
use crate::helper::protocol::{
    self, Accepted, Action, Cancellable, LineError, LineReader, PlanPackage, RawRead, ResultStatus,
};
use crate::helper::run_dir::RunDir;
use crate::helper::targets::HelperDbs;
use crate::helper::third_party::ThirdParty;
use crate::helper::transaction::{argv_strings, incomplete, plan_refusal};
use crate::helper::unit::{CommitPlan, PlanFile};
use crate::helper::{seams, Family};
use crate::hex::hex;
use crate::ident::{PackageFileName, RepoPkg, Sha256Hex};
use crate::process::MutationStdin;

/// How long root waits for the next byte of the package.
pub const BYTE_WAIT: Duration = Duration::from_secs(60);

/// The most bytes one read takes.
const CHUNK: usize = 64 << 10;

/// The copy's mode: root's alone.
const COPY_MODE: u32 = 0o600;

fn program() -> &'static str {
    Family::InstallAur.program()
}

/// The entry point's `install_local`: its seams, the protected list, then
/// [`run`].
// The entry point's alone: the tests run `run`.
#[cfg_attr(test, allow(dead_code))]
pub fn entry<F: AsFd, W: Write>(start: Start<'_, '_, F, W>, header: &LocalHeader) -> Exit {
    let seams = match seams(start.euid) {
        Ok(seams) => seams,
        Err(exit) => return exit,
    };
    let protected = match ProtectedList::load(&seams.root) {
        Ok(list) => list,
        Err(why) => {
            eprintln!("{}: the protected list: {why}", program());
            let refusal = super::install::aur_refusal(why.refusal());
            let exit = Exit::for_aur_refusal(refusal.code);
            let _ = protocol::send(start.out, &AurHelperMessage::Refused(refusal));
            return exit;
        }
    };
    let ctx = Context {
        root: &seams.root,
        exec: &seams.exec,
        protected: &protected,
        request: start.request,
        caller: start.caller,
        read_locks: &crate::helper::policy::read_system,
        now: 0,
    };
    let mut wire = Wire {
        lines: start.lines,
        out: start.out,
        signals: start.signals,
    };
    run(&ctx, header, &mut wire, BYTE_WAIT)
}

/// Runs the install of the package `header` announces, and answers its
/// end. `wait` is how long a byte of the package may take ([`BYTE_WAIT`]).
/// Gives the exit.
pub fn run<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    header: &LocalHeader,
    wire: &mut Wire<'_, F, W>,
    wait: Duration,
) -> Exit {
    if let Err(why) = log(ctx, header, "attempt", journal::NOTICE) {
        eprintln!("{}: the journal: {why}", program());
        return answer(
            wire,
            refusal(AurRefusalCode::UnsafeInstall, Some(AurReason::Journal)),
        );
    }
    let end = match open_run(ctx.root, &header.id) {
        Ok(run) => {
            let end = match install(ctx, &run, header, wire, wait) {
                Ok(end) | Err(end) => end,
            };
            if let Err(why) = run.remove() {
                eprintln!("{}: removing the run folder: {why}", program());
            }
            end
        }
        Err(end) => end,
    };
    let (word, priority) = end_word(&end);
    if let Err(why) = log(ctx, header, &word, priority) {
        eprintln!("{}: the journal: {why}", program());
    }
    answer(wire, end)
}

/// One journal entry of this install: the caller's uid and the request's
/// typed values, and `outcome`.
fn log(
    ctx: &Context<'_>,
    header: &LocalHeader,
    outcome: &str,
    priority: &str,
) -> Result<(), journal::JournalError> {
    let uid = ctx.caller.to_string();
    let sha256 = header.sha256.to_hex();
    let message = format!(
        "install_local {} {} sha256 {sha256} for uid {uid}: {outcome}",
        header.name, header.version
    );
    journal::send(
        ctx.root,
        &[
            ("MESSAGE", &message),
            ("PRIORITY", priority),
            ("SYSLOG_IDENTIFIER", program()),
            ("HYPRNUX_STORE_VERB", LOCAL_VERB),
            ("HYPRNUX_STORE_UID", &uid),
            ("HYPRNUX_STORE_NAME", header.name.as_str()),
            ("HYPRNUX_STORE_VERSION", header.version.as_str()),
            ("HYPRNUX_STORE_SHA256", &sha256),
            ("HYPRNUX_STORE_OUTCOME", outcome),
        ],
    )
}

/// The end's word for the log, and its priority.
fn end_word(end: &AurEnd) -> (String, &'static str) {
    match end {
        AurEnd::Result(result) => {
            let word = match result.status {
                ResultStatus::Done => "done",
                ResultStatus::DoneWithProblems => "done_with_problems",
                ResultStatus::Incomplete => "incomplete",
            };
            let priority = if result.status == ResultStatus::Done {
                journal::NOTICE
            } else {
                journal::WARNING
            };
            (word.to_string(), priority)
        }
        AurEnd::Refused(refusal) => (
            format!("refused {}", refusal.code.as_str()),
            journal::WARNING,
        ),
        AurEnd::Cancelled => ("cancelled".to_string(), journal::NOTICE),
        AurEnd::Internal(_) => ("failed".to_string(), journal::WARNING),
    }
}

fn install<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    run: &RunDir,
    header: &LocalHeader,
    wire: &mut Wire<'_, F, W>,
    wait: Duration,
) -> Result<AurEnd, AurEnd> {
    send(
        wire,
        &AurHelperMessage::Accepted(Accepted {
            id: run.id().clone(),
        }),
    )?;
    send(
        wire,
        &AurHelperMessage::Cancellable(Cancellable { value: true }),
    )?;
    let copy =
        folders::local_copy(ctx.root, run.id().as_str()).map_err(|why| match why.refusal() {
            Some(refusal) => AurEnd::from(refusal),
            None => AurEnd::Internal(format!("the copy folder: {why}")),
        })?;
    let end = with_copy(ctx, run, header, wire, wait, &copy);
    if let Err(why) = copy.remove() {
        eprintln!("{}: removing the copy folder: {why}", program());
    }
    end
}

fn with_copy<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    run: &RunDir,
    header: &LocalHeader,
    wire: &mut Wire<'_, F, W>,
    wait: Duration,
    copy: &Made,
) -> Result<AurEnd, AurEnd> {
    let id = run.id().clone();

    // 3. The bytes, into root's copy, hashed as they are written.
    phase(wire, AurPhase::Preparing)?;
    let mut file = create_copy(copy.dir())?;
    let watch = Some(wire.signals.fd());
    let sha256 = receive(wire.lines, watch, header.size, &mut file, wait)?;
    check_sha(&sha256, header)?;

    // 4. The copy, read by root and held to the header.
    phase(wire, AurPhase::Checking)?;
    let answer = read_copy(&mut file)?;
    let summary = check_copy(&answer, header, ctx.protected)?;

    // 5. pacman's configuration, then the system up to date.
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
    if super::install::local_file_sig_required(&dump.stdout) {
        return Err(build_check(AurReason::LocalSignatureRequired));
    }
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
    let local = read_local(ctx.root)?;

    // The `-U`'s plan, printed: the copy at its version, and the
    // repository packages of the helper's databases it needs.
    let file_name: PackageFileName = LOCAL_PACKAGE_FILE
        .parse()
        .map_err(|_| AurEnd::Internal("the copy's name".into()))?;
    let names = vec![file_name];
    let planned = BuiltInstall::new(names.clone(), Vec::new());
    let plan_out = run_step(
        ctx.exec,
        &mutation(
            Stage::BuiltPlan,
            planned.plan_step(&id),
            &id,
            MutationStdin::Null,
        )?,
        wire,
    )?;
    let lines = parse_built_plan(&plan_out.stdout, &plan_out.stderr, plan_out.exit)
        .map_err(|refusal| AurEnd::from(plan_refusal(refusal, Some(ctx.protected))))?;
    let third_party =
        ThirdParty::read(ctx.root).map_err(|refusal| AurEnd::from(End::Refused(refusal)))?;
    let built = BuiltPlanPackage {
        name: answer.pkgname.clone(),
        version: answer.pkgver.clone(),
        action: if local.version(&answer.pkgname).is_some() {
            Action::Upgrade
        } else {
            Action::Install
        },
        file: names[0].clone(),
        summary,
    };
    let mut plan = Vec::with_capacity(lines.len());
    let mut deps = Vec::new();
    let mut download_bytes = 0u64;
    let mut seen = false;
    for line in &lines {
        match &line.repo {
            None => {
                if seen || line.name != built.name || line.version != built.version.as_str() {
                    return Err(changed());
                }
                seen = true;
                plan.push(AurPlanLine::Built(built.clone()));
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
    if !seen {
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

    // The repository packages the plan needs, signed, into the cache.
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

    // The outcome, the confirmation, and the checks again.
    let outcome = AurOutcome {
        id: id.clone(),
        verb: LOCAL_VERB.to_string(),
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
    recheck(ctx, &hashed, &answer)?;
    if read_local(ctx.root)?.fingerprint() != local.fingerprint() {
        return Err(changed());
    }

    commit(ctx, run, wire, &hashed, &local)
}

/// The copy, new in `dir`: root 0600, never through a link, read and
/// written through the one descriptor.
fn create_copy(dir: BorrowedFd<'_>) -> Result<File, AurEnd> {
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let internal = |errno: rustix::io::Errno| AurEnd::Internal(format!("the copy: {errno}"));
    let fd = rustix::fs::openat(
        dir,
        LOCAL_PACKAGE_FILE,
        flags,
        Mode::from_raw_mode(COPY_MODE),
    )
    .map_err(internal)?;
    rustix::fs::fchmod(&fd, Mode::from_raw_mode(COPY_MODE)).map_err(internal)?;
    Ok(File::from(fd))
}

/// Exactly `size` bytes from `lines` into `file`, hashed as they are
/// written: their sha256. `watch` is the signals' descriptor; `wait` how
/// long a byte may take. A byte past `size` is the next line's.
pub fn receive<F: AsFd>(
    lines: &mut LineReader<F>,
    watch: Option<BorrowedFd<'_>>,
    size: u64,
    file: &mut File,
    wait: Duration,
) -> Result<Sha256Hex, AurEnd> {
    let mut hash = Sha256::new();
    let mut written: u64 = 0;
    while written < size {
        let want = usize::try_from(size - written)
            .unwrap_or(usize::MAX)
            .min(CHUNK);
        let bytes = match lines.next_bytes(want, Instant::now() + wait, watch) {
            Ok(RawRead::Bytes(bytes)) if !bytes.is_empty() && bytes.len() <= want => bytes,
            Ok(RawRead::Bytes(_)) => return Err(AurEnd::Internal("a read not asked for".into())),
            Ok(RawRead::Watched) => return Err(AurEnd::Cancelled),
            Err(LineError::Eof) => {
                return Err(refusal(
                    AurRefusalCode::Changed,
                    Some(AurReason::PackageShort),
                ))
            }
            Err(LineError::Timeout) => return Err(refusal(AurRefusalCode::Timeout, None)),
            Err(why) => return Err(AurEnd::Internal(format!("the package bytes: {why:?}"))),
        };
        file.write_all(&bytes)
            .map_err(|why| AurEnd::Internal(format!("writing the copy: {why}")))?;
        hash.update(&bytes);
        written += bytes.len() as u64;
    }
    file.flush()
        .map_err(|why| AurEnd::Internal(format!("writing the copy: {why}")))?;
    Ok(Sha256Hex::from_bytes(hash.finalize().into()))
}

/// The copy read from its start by the checker's own reader, in this
/// process. A package it refuses is `unsafe_install`,
/// `package_unreadable`; only its fixed word goes to the log.
pub fn read_copy(file: &mut File) -> Result<PackageAnswer, AurEnd> {
    file.seek(SeekFrom::Start(0))
        .map_err(|why| AurEnd::Internal(format!("the copy: {why}")))?;
    check_package(BufReader::new(file), Limits::default()).map_err(|why| {
        eprintln!("{}: the package: {why}", program());
        refusal(
            AurRefusalCode::UnsafeInstall,
            Some(AurReason::PackageUnreadable),
        )
    })
}

/// The copy's sha256, computed as it was written, held to the one the
/// person was shown, before anything reads the copy: `changed`,
/// `package_checksum` otherwise.
pub fn check_sha(sha256: &Sha256Hex, header: &LocalHeader) -> Result<(), AurEnd> {
    if *sha256 != header.sha256 {
        return Err(refusal(
            AurRefusalCode::Changed,
            Some(AurReason::PackageChecksum),
        ));
    }
    Ok(())
}

/// The copy's `.PKGINFO` and `.INSTALL` held to what the person was shown
/// (the header, which root does not trust): the same `pkgname` and
/// `pkgver`, an `.INSTALL` exactly when the header says so, an installable
/// `arch`, and nothing protected ([`protected_in`]). Gives the summary the
/// outcome binds.
pub fn check_copy(
    answer: &PackageAnswer,
    header: &LocalHeader,
    list: &ProtectedList,
) -> Result<PackageSummary, AurEnd> {
    if answer.pkgname != header.name || answer.pkgver != header.version {
        return Err(refusal(
            AurRefusalCode::Changed,
            Some(AurReason::PackageMismatch),
        ));
    }
    if answer.install_script.is_some() != header.has_install {
        return Err(refusal(
            AurRefusalCode::Changed,
            Some(AurReason::InstallScriptMismatch),
        ));
    }
    if !answer.arch.is_installable() {
        return Err(refusal(
            AurRefusalCode::UnsafeInstall,
            Some(AurReason::Architecture),
        ));
    }
    protected_in(answer, list)?;
    Ok(PackageSummary {
        install_script: answer.install_script,
        setid_entries: answer.setid_entries,
        outside_usr: answer.outside_usr,
        systemd_units: answer.systemd_units,
        pacman_hooks: answer.pacman_hooks,
        entries: answer.entries,
    })
}

/// After `confirm`: the protected list read again, on the hashed plan's
/// repository lines and on the copy's answer, and the locks read again on
/// the request.
fn recheck(
    ctx: &Context<'_>,
    hashed: &HashedAurOutcome,
    answer: &PackageAnswer,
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
    protected_in(answer, &list)?;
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
/// relay.
fn commit<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    run: &RunDir,
    wire: &mut Wire<'_, F, W>,
    hashed: &HashedAurOutcome,
    local: &LocalDb,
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
    Ok(read_result(run).unwrap_or_else(|why| {
        eprintln!(
            "{}: the commit unit ended {status:?} without a result: {why}",
            program()
        );
        AurEnd::Result(incomplete(ctx.root, local))
    }))
}

#[cfg(test)]
mod tests;
