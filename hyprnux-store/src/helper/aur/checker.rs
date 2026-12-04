//! Root's side of the checker (`docs/privileged-helper.md` section 9.7):
//! its unit's argv ([`CheckerUnit`]), its runs ([`run_srcinfo`],
//! [`run_package`], [`run_plan`]), and root's own checks on what it answered
//! ([`check_answer`]).
//!
//! The checker (`src/aurcheck/`) runs as `hyprnux-aurbuild` in a unit with
//! no network, no capability and a read-only file system, through
//! `systemd-run --pipe`: root never parses a built package itself. What it
//! prints is closed JSON, read here again value by value
//! ([`read_answer`]); a non-zero exit, a timeout, a stdout past its bound
//! or an answer that does not read refuses (`build_check`, `checker`), and
//! the checker's own sandbox exit refuses as `checker_sandbox`. A run that
//! ended without an answer gets one closed line on the helper's stderr (the
//! journal), and its stderr goes, cut and stripped, to one root file and
//! nowhere else ([`diagnosis`]).
//! After every run that started, its service is stopped and checked gone
//! ([`settle`]); one still there is `Internal`.
//! The checker can lie only about advisory checks: what the install removes,
//! replaces or conflicts with is pacman's own resolution at the commit,
//! under the guard.

use std::os::fd::OwnedFd;
use std::time::Duration;

use super::protocol::{AurDetail, AurReason, AurRefusal, AurRefusalCode, PackageSummary};
use super::record::{RecordNode, RecordPackage};
use crate::aurcheck::answer::{
    read_answer, read_srcinfo_answer, PackageAnswer, SrcinfoAnswer, ANSWER_MAX_BYTES, SANDBOX_EXIT,
};
use crate::helper::protected::ProtectedList;
use crate::helper::protocol::Route;
use crate::ident::{PackageFileName, PackageName, TransactionId};
use crate::process::{Exec, ExecError, ExitKind, Limits, Output, Program};

pub mod diagnosis;
pub use diagnosis::{RunFor, Subject};

/// The unit name's prefix: `hyprnux-store-check-<id>-<k>`.
pub const UNIT_PREFIX: &str = "hyprnux-store-check-";
/// The checker, as installed by `hyprnux-store-aurbuild`.
pub const CHECKER: &str = "/usr/lib/hyprnux-store/hyprnux-store-aurbuild-check";

/// The bounds of one checker run: one 120 s limit, the unit's own
/// `RuntimeMaxSec=120`, which systemd enforces; past it the client is
/// killed and nothing it printed is kept (a refusal, `build_check`,
/// `checker`). Its answer's bound on stdout.
pub const CHECKER_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(120),
    stdout_max: ANSWER_MAX_BYTES,
    stderr_max: 64 * 1024,
};

/// The most checker runs of one transaction: one per file, and the plan.
pub const CHECKER_RUNS_MAX: u32 = 64;

/// The checker's mode, its one argument: the same words as
/// `aurcheck::Mode` (a test holds them equal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckerMode {
    Srcinfo,
    Package,
    Plan,
}

impl CheckerMode {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Srcinfo => "srcinfo",
            Self::Package => "package",
            Self::Plan => "plan",
        }
    }
}

/// The sandbox properties of every checker unit, in their order
/// (section 9.7), each after a `-p`. `User=` and `Group=` name
/// [`crate::helper::aur::account::ACCOUNT`] (a test holds them equal).
const PROPERTIES: &[&str] = &[
    "User=hyprnux-aurbuild",
    "Group=hyprnux-aurbuild",
    "NoNewPrivileges=yes",
    "CapabilityBoundingSet=",
    "PrivateNetwork=yes",
    // Empty, never `none`. systemd.exec(5)'s "empty resets the list" is the
    // unit-file parser's: over `systemd-run -p` (D-Bus) an empty value is an
    // empty allow-list that denies every family, and `none` gets `EINVAL`
    // (a unit file would have to say `none`). Re-verified on systemd 261.3:
    // AF_UNIX, INET, INET6, NETLINK, PACKET, VSOCK and ALG all fail with
    // errno 97. Should the two ever diverge, the checker's own socket check
    // (`aurcheck::sandbox_in_place`, exit 7) is the floor.
    "RestrictAddressFamilies=",
    "PrivateTmp=yes",
    "PrivateDevices=yes",
    "PrivateIPC=yes",
    "PrivateUsers=yes",
    "ProtectSystem=strict",
    "ProtectHome=yes",
    "ProtectProc=invisible",
    "ProcSubset=pid",
    "ProtectKernelTunables=yes",
    "ProtectKernelModules=yes",
    "ProtectKernelLogs=yes",
    "ProtectControlGroups=yes",
    "ProtectClock=yes",
    "ProtectHostname=yes",
    "RestrictNamespaces=yes",
    "LockPersonality=yes",
    "MemoryDenyWriteExecute=yes",
    "RestrictRealtime=yes",
    "RestrictSUIDSGID=yes",
    "SystemCallArchitectures=native",
    "SystemCallFilter=@system-service",
    "MemoryMax=1G",
    "TasksMax=16",
    "RuntimeMaxSec=120",
    "TemporaryFileSystem=/var/cache/hyprnux-store:ro",
    "TemporaryFileSystem=/run/hyprnux-store:ro",
];

/// One checker unit: `systemd-run --pipe … <CHECKER> <mode>` for the
/// transaction `id`'s run `k`. Only [`CheckerUnit::new`] builds one, and the
/// runner holds its argv to the same builder again
/// ([`check_checker_argv`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckerUnit {
    id: TransactionId,
    k: u32,
    mode: CheckerMode,
    args: Vec<String>,
}

/// Not a checker unit this transaction may start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a checker unit of this transaction")]
pub struct NotTheChecker;

impl CheckerUnit {
    /// The unit of run `k` (below [`CHECKER_RUNS_MAX`]) in `mode`. `plan`
    /// gets the two read-only binds of section 9.7: the transaction's
    /// databases and the build's output folder, both under the same id.
    pub fn new(id: &TransactionId, k: u32, mode: CheckerMode) -> Result<Self, NotTheChecker> {
        if k >= CHECKER_RUNS_MAX {
            return Err(NotTheChecker);
        }
        let mut args: Vec<String> = vec![
            "--pipe".into(),
            "--wait".into(),
            "--collect".into(),
            "--quiet".into(),
            "--service-type=exec".into(),
            format!("--unit={UNIT_PREFIX}{id}-{k}"),
        ];
        for property in PROPERTIES {
            args.push("-p".into());
            args.push((*property).to_string());
        }
        if mode == CheckerMode::Plan {
            args.push("-p".into());
            args.push(format!(
                "BindReadOnlyPaths=/run/hyprnux-store/{id}/db:/hyprnux/db"
            ));
            args.push("-p".into());
            args.push(format!(
                "BindReadOnlyPaths=/var/cache/hyprnux-store/built/{id}:/hyprnux/built"
            ));
        }
        args.push(CHECKER.into());
        args.push(mode.word().into());
        Ok(Self {
            id: id.clone(),
            k,
            mode,
            args,
        })
    }

    /// The arguments after the program.
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The whole argv, `systemd-run` first.
    pub fn argv(&self) -> Vec<String> {
        std::iter::once(Program::SystemdRun.path().to_string())
            .chain(self.args.iter().cloned())
            .collect()
    }

    /// The service `systemd-run` makes of it:
    /// `hyprnux-store-check-<id>-<k>.service`.
    pub fn service(&self) -> String {
        format!("{UNIT_PREFIX}{}-{}.service", self.id, self.k)
    }
}

/// How a checker run fails: a refusal (`build_check`, `checker`), or its
/// unit still there once it ended, a bug (`Internal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckerError {
    Refused(Box<AurRefusal>),
    Internal(String),
}

impl From<Box<AurRefusal>> for CheckerError {
    fn from(refusal: Box<AurRefusal>) -> Self {
        Self::Refused(refusal)
    }
}

/// Whether `unit`'s argv is exactly what [`CheckerUnit::new`] builds for its
/// own id, run and mode: what the runner checks before it starts one.
pub fn check_checker_argv(unit: &CheckerUnit) -> Result<(), NotTheChecker> {
    let again = CheckerUnit::new(&unit.id, unit.k, unit.mode)?;
    if again.argv() == unit.argv() {
        Ok(())
    } else {
        Err(NotTheChecker)
    }
}

/// `build_check` with `reason`.
pub fn build_check(reason: AurReason) -> Box<AurRefusal> {
    Box::new(AurRefusal {
        code: AurRefusalCode::BuildCheck,
        detail: AurDetail {
            reason: Some(reason),
            ..AurDetail::default()
        },
    })
}

/// `build_check`, `checker`: the checker failed, timed out, or answered
/// what does not read.
pub fn checker_failed(program: &str, why: &dyn std::fmt::Display) -> Box<AurRefusal> {
    eprintln!("{program}: the checker: {why}");
    build_check(AurReason::Checker)
}

/// A run that ended without an answer: the closed summary on the helper's
/// stderr (the journal), the run's stderr kept for diagnosis only
/// ([`diagnosis::keep`], which never changes the refusal), then the
/// refusal: `checker_sandbox` for the checker's sandbox exit, else
/// `checker`. Neither the line nor the refusal holds any of its stderr.
fn no_answer(
    program: &str,
    run: &RunFor<'_>,
    unit: &CheckerUnit,
    output: &Output,
    why: &NoAnswer,
) -> Box<AurRefusal> {
    let ended = why.to_string();
    eprintln!("{program}: the checker: {}: {ended}", unit.service());
    let header = diagnosis::header(run, unit, &ended, now());
    let kept = diagnosis::contents(&header, &output.stderr, output.stderr_truncated);
    if let Err(not) = diagnosis::keep(run.root, &kept) {
        eprintln!("{program}: the checker's stderr was not kept: {not}");
    }
    build_check(why.reason())
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Runs the checker's `package` mode on `file` (its descriptor, read from
/// its start), and reads its answer. Its unit is named by `id` and `k`:
/// the install's `run.build`, or a checker id of the build's own.
pub fn run_package(
    exec: &Exec,
    run: &RunFor<'_>,
    id: &TransactionId,
    k: u32,
    file: OwnedFd,
    program: &str,
) -> Result<PackageAnswer, CheckerError> {
    let unit = CheckerUnit::new(id, k, CheckerMode::Package)
        .map_err(|why| checker_failed(program, &why))?;
    let output = run_unit(exec, &unit, file, program, CHECKER_LIMITS)?;
    Ok(answer_of(&output).map_err(|why| no_answer(program, run, &unit, &output, &why))?)
}

/// Runs the checker's `srcinfo` mode on `bytes` (a `.SRCINFO`, handed
/// over as an anonymous file), and reads its answer; its unit as
/// [`run_package`]'s.
pub fn run_srcinfo(
    exec: &Exec,
    run: &RunFor<'_>,
    id: &TransactionId,
    k: u32,
    bytes: &[u8],
    program: &str,
) -> Result<SrcinfoAnswer, CheckerError> {
    let unit = CheckerUnit::new(id, k, CheckerMode::Srcinfo)
        .map_err(|why| checker_failed(program, &why))?;
    let input = memfd_with(bytes).map_err(|why| checker_failed(program, &why))?;
    let output = run_unit(exec, &unit, input, program, CHECKER_LIMITS)?;
    Ok(srcinfo_answer_of(&output).map_err(|why| no_answer(program, run, &unit, &output, &why))?)
}

/// The answer of a `srcinfo` run: exit 0 and one closed JSON line.
pub fn srcinfo_answer_of(output: &Output) -> Result<SrcinfoAnswer, NoAnswer> {
    if !output.status.is_success() {
        return Err(NoAnswer::Failed(output.status));
    }
    read_srcinfo_answer(&output.stdout).ok_or(NoAnswer::Unreadable)
}

/// Why an output is not an answer. Its text is the closed summary the
/// journal gets: with `--wait`, systemd-run ends with the unit's own exit
/// code, 255 for a unit killed by a signal, and 1 for its own failures
/// (the unit refused or never started, its time ran out). The checker never
/// ends 1 or 255: its exits are 2 to 7 ([`SANDBOX_EXIT`] its sandbox's),
/// and systemd's own for a unit it could not set up are 200 and above.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoAnswer {
    Failed(crate::process::ExitKind),
    Unreadable,
}

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(ExitKind::Code(1)) => write!(f, "systemd-run refused the unit (rc 1)"),
            Self::Failed(ExitKind::Code(255)) => {
                write!(f, "the checker was killed by a signal (rc 255)")
            }
            Self::Failed(ExitKind::Code(code @ 2..=7)) => {
                write!(f, "the checker ended with code {code}")
            }
            Self::Failed(ExitKind::Code(code)) => write!(f, "the unit ended with rc {code}"),
            Self::Failed(ExitKind::Signal(signal)) => {
                write!(f, "systemd-run killed by signal {signal}")
            }
            Self::Unreadable => write!(f, "its answer does not read"),
        }
    }
}

impl std::error::Error for NoAnswer {}

impl NoAnswer {
    /// The refusal's reason: `checker_sandbox` for the checker's sandbox
    /// exit, `checker` for anything else.
    pub fn reason(&self) -> AurReason {
        match self {
            Self::Failed(ExitKind::Code(SANDBOX_EXIT)) => AurReason::CheckerSandbox,
            _ => AurReason::Checker,
        }
    }
}

/// The answer of a `package` run: exit 0 and one closed JSON line.
pub fn answer_of(output: &Output) -> Result<PackageAnswer, NoAnswer> {
    if !output.status.is_success() {
        return Err(NoAnswer::Failed(output.status));
    }
    read_answer(&output.stdout).ok_or(NoAnswer::Unreadable)
}

/// The JSON the checker's `plan` mode reads on stdin: the install's files,
/// in its order.
pub fn plan_input(files: &[PackageFileName]) -> Vec<u8> {
    #[derive(serde::Serialize)]
    struct Input<'a> {
        files: &'a [PackageFileName],
    }
    serde_json::to_vec(&Input { files }).expect("file names serialize")
}

/// Runs the checker's `plan` mode on `files`: pacman's `-Up` print, as
/// `hyprnux-aurbuild`, on read-only binds. Its output is pacman's, read by
/// the caller with the guard's plan reader; a failure to run is `checker`,
/// and the checker's sandbox exit (before pacman, which never ends with
/// it) `checker_sandbox`.
pub fn run_plan(
    exec: &Exec,
    run: &RunFor<'_>,
    id: &TransactionId,
    k: u32,
    files: &[PackageFileName],
    program: &str,
) -> Result<Output, CheckerError> {
    let unit =
        CheckerUnit::new(id, k, CheckerMode::Plan).map_err(|why| checker_failed(program, &why))?;
    let input = memfd_with(&plan_input(files)).map_err(|why| checker_failed(program, &why))?;
    let output = run_unit(exec, &unit, input, program, CHECKER_LIMITS)?;
    let why = NoAnswer::Failed(output.status);
    if why.reason() == AurReason::CheckerSandbox {
        return Err(no_answer(program, run, &unit, &output, &why).into());
    }
    Ok(output)
}

/// Runs `unit` within `limits` ([`CHECKER_LIMITS`] but in a test), then,
/// once it started, stops what is left of its service and makes sure it is
/// gone, whatever the run's end: a normal one, a failure or a timeout.
fn run_unit(
    exec: &Exec,
    unit: &CheckerUnit,
    input: OwnedFd,
    program: &str,
    limits: Limits,
) -> Result<Output, CheckerError> {
    let ran = exec.run_checker(unit, input, limits);
    let started = !matches!(
        ran,
        Err(ExecError::Refused(_) | ExecError::Missing(_) | ExecError::Spawn(_))
    );
    if started {
        settle(exec, unit)?;
    }
    Ok(ran.map_err(|why| checker_failed(program, &why))?)
}

/// `systemctl stop` then `is-active` on a checker run's service: a stop
/// that ends 0, or 5 (not loaded: `--collect` already removed it), then
/// `inactive` or `failed`, pass; anything else, or a `systemctl` that does
/// not run, is `Internal`.
pub fn settle(exec: &Exec, unit: &CheckerUnit) -> Result<(), CheckerError> {
    let service = unit.service();
    let failed = |why: String| CheckerError::Internal(format!("{service}: {why}"));
    let stopped = exec
        .stop_checker(unit)
        .map_err(|why| failed(format!("systemctl stop: {why}")))?;
    if !matches!(stopped.status, ExitKind::Code(0 | 5)) {
        return Err(failed(format!("systemctl stop ended {:?}", stopped.status)));
    }
    let state = exec
        .checker_state(unit)
        .map_err(|why| failed(format!("systemctl is-active: {why}")))?;
    match state.stdout.trim_ascii() {
        b"inactive" | b"failed" => Ok(()),
        other => Err(failed(format!("still {}", String::from_utf8_lossy(other)))),
    }
}

/// A sealed-off anonymous file holding `bytes`, read from its start.
fn memfd_with(bytes: &[u8]) -> Result<OwnedFd, ExecError> {
    use rustix::fs::{memfd_create, MemfdFlags};
    let io = |errno: rustix::io::Errno| ExecError::Io(std::io::Error::from(errno).kind());
    let fd = memfd_create("hyprnux-store-checker-input", MemfdFlags::CLOEXEC).map_err(io)?;
    let mut written = 0;
    while written < bytes.len() {
        written += rustix::io::write(&fd, &bytes[written..]).map_err(io)?;
    }
    Ok(fd)
}

/// Root's own checks on the checker's answer for one file (section 9.7),
/// the record's node and package for that file, and the protected list.
/// Gives the summary the outcome binds.
///
/// - `pkgname` is the record's name for the file and one of the node's
///   pkgnames; a `-debug` package is never installed. `pkgbase` is the
///   node's base and `pkgver` the record's version: otherwise `checker`.
/// - `arch` is `x86_64` or `any` (`architecture`).
/// - No `pkgname`, `provides`, `conflicts` or `replaces` names a protected
///   package (`protected`, exit 5): `pkgname` and `provides` by the route
///   `other_repository` (the package would stand where the protected one
///   is), `conflicts` by `conflict`, `replaces` by `replacement`.
/// - The `.INSTALL`'s sha256, if there is one, is the sha256 of the
///   reviewed recipe file the `.SRCINFO`'s `install` names for this
///   package, and of no other file (`install_script_unreviewed`): the
///   review labelled that file as what runs as root. The checker already
///   refused an `.INSTALL` that is not text.
pub fn check_answer(
    answer: &PackageAnswer,
    node: &RecordNode,
    package: &RecordPackage,
    list: &ProtectedList,
) -> Result<PackageSummary, Box<AurRefusal>> {
    let mismatch = || build_check(AurReason::Checker);
    if answer.pkgname != package.name
        || !node.pkgnames.as_slice().contains(&answer.pkgname)
        || answer.pkgname.as_str().ends_with("-debug")
    {
        return Err(mismatch());
    }
    if answer.pkgbase != node.base || answer.pkgver != node.version {
        return Err(mismatch());
    }
    if !answer.arch.is_installable() {
        return Err(build_check(AurReason::Architecture));
    }
    protected_in(answer, list)?;
    if let Some(sum) = &answer.install_script {
        let named = package.install.as_ref().and_then(|name| {
            node.recipe
                .as_slice()
                .iter()
                .find(|file| &file.name == name)
        });
        if named.is_none_or(|file| file.sha256 != *sum) {
            return Err(build_check(AurReason::InstallScriptUnreviewed));
        }
    }
    Ok(PackageSummary {
        install_script: answer.install_script,
        setid_entries: answer.setid_entries,
        outside_usr: answer.outside_usr,
        systemd_units: answer.systemd_units,
        pacman_hooks: answer.pacman_hooks,
        entries: answer.entries,
    })
}

/// The `.PKGINFO` routes of the protected list (section 9.7): `pkgname`
/// and `provides` by `other_repository` (the package would stand where the
/// protected one is), `conflicts` by `conflict`, `replaces` by
/// `replacement`. Run on the checker's answer before the `outcome`, and
/// again with the list read again after `confirm`.
pub fn protected_in(answer: &PackageAnswer, list: &ProtectedList) -> Result<(), Box<AurRefusal>> {
    let protected = |name: &PackageName, route: Route| {
        Box::new(AurRefusal {
            code: AurRefusalCode::Protected,
            detail: AurDetail {
                name: Some(name.clone()),
                route: Some(route),
                ..AurDetail::default()
            },
        })
    };
    if list.is_protected(&answer.pkgname) {
        return Err(protected(&answer.pkgname, Route::OtherRepository));
    }
    let routes = [
        (&answer.provides, Route::OtherRepository),
        (&answer.conflicts, Route::Conflict),
        (&answer.replaces, Route::Replacement),
    ];
    for (relations, route) in routes {
        for relation in relations.as_slice() {
            if let Some(name) = relation.name.as_package_name() {
                if list.is_protected(&name) {
                    return Err(protected(&name, route));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
