//! The request's fields, checked as root (`docs/privileged-helper.md`
//! sections 2 and 4). What the app parsed counts for nothing: every field is
//! read again here, in this order, and the first rule broken refuses the
//! whole request.
//!
//! 1. The scope is `system`. Anything else is refused (`scope`, exit 2)
//!    before any other check.
//! 2. The verb is the one of this entry point's [`Family`], a family of
//!    protocol 1: an AUR entry point takes no protocol 1 request at all.
//!    Only `remove` takes a `remove_mode` other than the default.
//! 3. The targets' count: none for `sysupgrade` and `unlock`, 1 to
//!    [`TARGETS_MAX`] for `install` and `remove`.
//! 4. Each target parsed by [`crate::ident`]: `repo/name` or a name for
//!    `install`, a name for `remove`. So never an option, a `-`, a path or a
//!    URL.
//! 5. No package twice, judged by its name whatever the repository:
//!    `extra/vlc` with `vlc`, or `extra/vlc` with `core/vlc`.
//! 6. Each repository named is one of `pacman-conf --repo-list`, which the
//!    helper reads itself, through the process seam, only when a target
//!    names one.
//!
//! The argvs are then built by the typed builders only
//! ([`ValidRequest::root_commands`]), each held to its stage and to the
//! helper's own transaction id.

use std::collections::HashSet;
use std::time::Duration;

use super::protocol::{Assumed, Detail, Reason, Refusal, RefusalCode, RemoveMode, Request};
use super::{Family, Protocol};
use crate::backend::pacman::argv::{Argv, RootRemove, RootSync, RootTarget, Stage};
use crate::ident::{PackageName, RepoName, RepoPkg, TransactionId, REPO_NAME_MAX};
use crate::process::{Call, CallClass, Exec, ExecError, ExitKind, Limits, Program};

/// The scope every request must name: the helper only ever acts on the
/// system.
pub const SYSTEM_SCOPE: &str = "system";

/// The scope of a checked request: [`SYSTEM_SCOPE`], the only one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    System,
}

/// The most targets an install or a removal takes.
pub const TARGETS_MAX: usize = 64;

/// The most repositories the list may name (the index reads as many).
pub const REPOS_MAX: usize = 64;

/// `pacman-conf --repo-list`: the repositories of `pacman.conf`, one name
/// per line.
pub const REPO_LIST: Call = Call {
    program: Program::PacmanConf,
    args: &["--repo-list"],
    class: CallClass::LocalRead,
    limits: Limits {
        timeout: Duration::from_secs(5),
        stdout_max: REPOS_MAX * (REPO_NAME_MAX + 1),
        stderr_max: 4096,
    },
};

/// Which rule a request broke. Each is a `refused` line: `scope` for the
/// first, `request` for the others, both exit 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    Scope,
    Verb,
    RemoveMode,
    TargetCount,
    BadTarget { index: usize },
    Duplicate { index: usize, name: PackageName },
    UnknownRepository { index: usize, repo: RepoName },
}

impl Invalid {
    pub fn refusal(&self) -> Refusal {
        let target = |index: usize| u32::try_from(index).ok();
        let (code, detail) = match self {
            Self::Scope => (RefusalCode::Scope, Detail::default()),
            Self::Verb => (RefusalCode::Request, because(Reason::WrongVerb)),
            Self::RemoveMode => (RefusalCode::Request, because(Reason::RemoveMode)),
            Self::TargetCount => (RefusalCode::Request, because(Reason::TargetCount)),
            Self::BadTarget { index } => (
                RefusalCode::Request,
                Detail {
                    target: target(*index),
                    ..because(Reason::BadTarget)
                },
            ),
            Self::Duplicate { index, name } => (
                RefusalCode::Request,
                Detail {
                    target: target(*index),
                    name: Some(name.clone()),
                    ..because(Reason::Duplicate)
                },
            ),
            Self::UnknownRepository { index, repo } => (
                RefusalCode::Request,
                Detail {
                    target: target(*index),
                    repo: Some(repo.clone()),
                    ..because(Reason::UnknownRepository)
                },
            ),
        };
        Refusal { code, detail }
    }
}

fn because(reason: Reason) -> Detail {
    Detail {
        reason: Some(reason),
        ..Detail::default()
    }
}

/// Why the request could not be checked or was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckError {
    #[error("the request is refused: {0:?}")]
    Invalid(Invalid),
    /// The helper could not read its own list: it refuses nothing it cannot
    /// prove, and runs nothing either.
    #[error("the repository list could not be read: {0}")]
    RepoList(RepoListError),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RepoListError {
    #[error("{0}")]
    Exec(ExecError),
    #[error("pacman-conf ended with {0:?}")]
    Status(ExitKind),
    #[error("its output is not a list of repository names")]
    Malformed,
}

/// The targets of a checked request, by verb.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidTargets {
    /// `sysupgrade` and `unlock`.
    None,
    Install(Vec<RootTarget>),
    /// The names, and what goes with them.
    Remove(Vec<PackageName>, RemoveMode),
}

/// A request that passed every check of this module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidRequest {
    family: Family,
    scope: Scope,
    targets: ValidTargets,
    /// What the app relied on, compared with the locks afterwards.
    assumed: Assumed,
}

impl ValidRequest {
    pub fn family(&self) -> Family {
        self.family
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    pub fn targets(&self) -> &ValidTargets {
        &self.targets
    }

    pub fn assumed(&self) -> &Assumed {
        &self.assumed
    }

    /// The root commands of this request, in the order they run, built by
    /// the typed builders only and each held to its stage and to `own`, the
    /// helper's transaction ([`check_argv_for`](crate::backend::pacman::argv::check_argv_for)).
    /// `unlock` runs no pacman.
    pub fn root_commands(&self, own: &TransactionId) -> Vec<(Stage, Argv)> {
        let sync = |targets: Vec<RootTarget>| {
            let sync = RootSync::new(targets);
            vec![
                (Stage::Download, sync.download_step(own)),
                (Stage::RootPlan, sync.plan_step(own)),
                (Stage::Commit, sync.commit_step(own)),
            ]
        };
        match (&self.family, &self.targets) {
            (Family::Update, _) => sync(Vec::new()),
            (Family::Install, ValidTargets::Install(targets)) => sync(targets.clone()),
            (Family::Remove, ValidTargets::Remove(names, mode)) => {
                let remove = RootRemove::new(names.clone(), *mode);
                vec![
                    (remove.plan_stage(), remove.plan_step(own)),
                    (remove.commit_stage(), remove.commit_step(own)),
                ]
            }
            (Family::Maintain | Family::Build | Family::InstallAur, _)
            | (Family::Install | Family::Remove, _) => Vec::new(),
        }
    }
}

/// Checks `request` for this entry point's `family`, in the module's order.
/// `exec` runs `pacman-conf --repo-list`, and only when a target names a
/// repository.
pub fn check(family: Family, request: &Request, exec: &Exec) -> Result<ValidRequest, CheckError> {
    let invalid = |why| Err(CheckError::Invalid(why));
    if request.scope != SYSTEM_SCOPE {
        return invalid(Invalid::Scope);
    }
    if family.protocol() != Protocol::One || request.verb != family.verb() {
        return invalid(Invalid::Verb);
    }
    if family != Family::Remove && !request.remove_mode.is_default() {
        return invalid(Invalid::RemoveMode);
    }
    let count = request.targets.len();
    let takes_targets = matches!(family, Family::Install | Family::Remove);
    let count_ok = if takes_targets {
        (1..=TARGETS_MAX).contains(&count)
    } else {
        count == 0
    };
    if !count_ok {
        return invalid(Invalid::TargetCount);
    }
    let targets = match family {
        Family::Update | Family::Maintain => {
            return Ok(ValidRequest {
                family,
                scope: Scope::System,
                targets: ValidTargets::None,
                assumed: request.assumed,
            })
        }
        Family::Install => parse_targets(&request.targets, true),
        Family::Remove => parse_targets(&request.targets, false),
        // Refused with the verb above: never a protocol 1 request.
        Family::Build | Family::InstallAur => return invalid(Invalid::Verb),
    }
    .map_err(CheckError::Invalid)?;
    if let Some((index, target)) = first_duplicate(&targets) {
        return invalid(Invalid::Duplicate {
            index,
            name: target.name().clone(),
        });
    }
    if targets.iter().any(|t| matches!(t, RootTarget::Repo(_))) {
        let repos = read_repo_list(exec).map_err(CheckError::RepoList)?;
        for (index, target) in targets.iter().enumerate() {
            if let RootTarget::Repo(pkg) = target {
                if !repos.contains(pkg.repo()) {
                    return invalid(Invalid::UnknownRepository {
                        index,
                        repo: pkg.repo().clone(),
                    });
                }
            }
        }
    }
    let targets = match family {
        Family::Install => ValidTargets::Install(targets),
        _ => ValidTargets::Remove(
            targets
                .into_iter()
                .map(|target| target.name().clone())
                .collect(),
            request.remove_mode,
        ),
    };
    Ok(ValidRequest {
        family,
        scope: Scope::System,
        targets,
        assumed: request.assumed,
    })
}

/// Each target parsed again: `repo/name` (split at the first `/`, so a
/// second one is refused) only when `qualified` is allowed, else a name.
fn parse_targets(texts: &[String], qualified: bool) -> Result<Vec<RootTarget>, Invalid> {
    texts
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let parsed = if text.contains('/') {
                qualified
                    .then(|| text.parse::<RepoPkg>().ok().map(RootTarget::Repo))
                    .flatten()
            } else {
                text.parse::<PackageName>().ok().map(RootTarget::Name)
            };
            parsed.ok_or(Invalid::BadTarget { index })
        })
        .collect()
}

/// The first target whose package an earlier target already names.
fn first_duplicate(targets: &[RootTarget]) -> Option<(usize, &RootTarget)> {
    let mut seen = HashSet::new();
    targets
        .iter()
        .enumerate()
        .find(|(_, target)| !seen.insert(target.name()))
}

/// The repositories of `pacman.conf`, read by the helper itself.
pub fn read_repo_list(exec: &Exec) -> Result<Vec<RepoName>, RepoListError> {
    let output = exec.run(&REPO_LIST).map_err(RepoListError::Exec)?;
    if !output.status.is_success() {
        return Err(RepoListError::Status(output.status));
    }
    parse_repo_list(&output.stdout).ok_or(RepoListError::Malformed)
}

/// One repository name per line, each ended by a newline, none twice, at
/// most [`REPOS_MAX`]. Anything else is not trusted.
fn parse_repo_list(stdout: &[u8]) -> Option<Vec<RepoName>> {
    let text = std::str::from_utf8(stdout).ok()?;
    if text.is_empty() {
        return Some(Vec::new());
    }
    let body = text.strip_suffix('\n')?;
    let mut repos: Vec<RepoName> = Vec::new();
    for line in body.split('\n') {
        let repo: RepoName = line.parse().ok()?;
        if repos.contains(&repo) || repos.len() == REPOS_MAX {
            return None;
        }
        repos.push(repo);
    }
    Some(repos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::pacman::argv::{check_argv_for, GuardError};
    use crate::helper::protocol::ClientMessage;
    use crate::process::{FixtureAnswer, FixtureExec};
    use std::sync::Arc;

    /// A runner whose only answer is `pacman-conf --repo-list` printing
    /// `stdout`, and a handle that counts its runs.
    fn repo_list(stdout: &str) -> (Exec, Arc<FixtureExec>) {
        let fixture = FixtureExec::new()
            .answering(
                REPO_LIST,
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: stdout.as_bytes().to_vec(),
                    stderr: Vec::new(),
                },
            )
            .into_shared();
        (Exec::Fixture(Arc::clone(&fixture)), fixture)
    }

    fn arch() -> (Exec, Arc<FixtureExec>) {
        repo_list("core\nextra\nmultilib\n")
    }

    fn request(verb: &str, scope: &str, targets: &[&str]) -> Request {
        Request {
            verb: verb.to_string(),
            scope: scope.to_string(),
            targets: targets.iter().map(|t| t.to_string()).collect(),
            assumed: Default::default(),
            remove_mode: RemoveMode::default(),
        }
    }

    fn install(targets: &[&str]) -> Request {
        request("install", "system", targets)
    }

    fn invalid(family: Family, request: &Request) -> Invalid {
        let (exec, _) = arch();
        match check(family, request, &exec) {
            Err(CheckError::Invalid(why)) => why,
            other => panic!("{request:?}: {other:?}"),
        }
    }

    fn many(count: usize) -> Vec<String> {
        (0..count).map(|i| format!("pkg{i}")).collect()
    }

    /// A request that breaks every rule at once is refused for its scope,
    /// and nothing is read, not even the repository list.
    #[test]
    fn the_scope_is_checked_before_anything_else() {
        let worst: Vec<String> = ["nowhere/vlc", "extra/vlc", "vlc", "-Syu", "repo/a/b"]
            .iter()
            .map(|t| t.to_string())
            .chain(many(64))
            .collect();
        let worst: Vec<&str> = worst.iter().map(String::as_str).collect();
        for scope in [
            "user", "System", "SYSTEM", "", " system", "system ", "system\0", "both",
        ] {
            for family in Family::ALL {
                for verb in ["install", "deps", "remove", "sysupgrade"] {
                    let (exec, fixture) = arch();
                    let got = check(family, &request(verb, scope, &worst), &exec);
                    assert_eq!(got, Err(CheckError::Invalid(Invalid::Scope)), "{scope:?}");
                    assert_eq!(fixture.runs(), 0);
                }
            }
        }
        let refusal = Invalid::Scope.refusal();
        assert_eq!(refusal.code, RefusalCode::Scope);
        assert_eq!(
            super::super::exit::Exit::for_refusal(refusal.code).code(),
            2
        );
    }

    #[test]
    fn each_entry_point_takes_its_own_verb_only() {
        for family in Family::ALL {
            for verb in [
                "sysupgrade",
                "install",
                "remove",
                "unlock",
                "deps",
                "built",
                "build",
                "install_aur",
                "install-aur",
                "Install",
                "install ",
                "",
                "-Syu",
            ] {
                let targets: &[&str] = match verb {
                    "install" | "remove" => &["vlc"],
                    _ => &[],
                };
                let got = check(family, &request(verb, "system", targets), &arch().0);
                // An AUR entry point takes no protocol 1 request, not even
                // of its own verb.
                if verb == family.verb() && family.protocol() == Protocol::One {
                    assert!(got.is_ok(), "{family:?} {verb:?}: {got:?}");
                } else {
                    assert_eq!(
                        got,
                        Err(CheckError::Invalid(Invalid::Verb)),
                        "{family:?} {verb:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn each_verb_takes_its_number_of_targets() {
        for (family, verb) in [(Family::Update, "sysupgrade"), (Family::Maintain, "unlock")] {
            assert!(check(family, &request(verb, "system", &[]), &arch().0).is_ok());
            assert_eq!(
                invalid(family, &request(verb, "system", &["vlc"])),
                Invalid::TargetCount
            );
        }
        for (family, verb) in [(Family::Install, "install"), (Family::Remove, "remove")] {
            for count in [0, TARGETS_MAX + 1, 1000] {
                let targets = many(count);
                let targets: Vec<&str> = targets.iter().map(String::as_str).collect();
                assert_eq!(
                    invalid(family, &request(verb, "system", &targets)),
                    Invalid::TargetCount,
                    "{verb} {count}"
                );
            }
            for count in [1, TARGETS_MAX] {
                let targets = many(count);
                let targets: Vec<&str> = targets.iter().map(String::as_str).collect();
                assert!(
                    check(family, &request(verb, "system", &targets), &arch().0).is_ok(),
                    "{verb} {count}"
                );
            }
        }
        assert_eq!(TARGETS_MAX, 64);
    }

    /// What no target can be, whatever the app sent: an option, a lone
    /// `-`, a path, a URL, a second `/`, or any name `ident` refuses.
    const HOSTILE: &[&str] = &[
        "",
        "-",
        "--",
        "-Syu",
        "-d",
        "--overwrite=/*",
        "--dbpath=/tmp",
        "repo/a/b",
        "extra/a/",
        "https://evil.example/x-1-1-x86_64.pkg.tar.zst",
        "file:///var/cache/pacman/pkg/x-1-1-x86_64.pkg.tar.zst",
        "/var/cache/pacman/pkg/x-1-1-x86_64.pkg.tar.zst",
        "./x",
        "../x",
        "extra/../x",
        "/x",
        "x/",
        "core/",
        "local/vlc",
        "options/vlc",
        ".hidden",
        "a b",
        "vlc\n",
        "vlc;id",
        "$(id)",
        "`id`",
        "vlc\0",
        "vlc*",
        "\u{e9}",
        "extra/-vlc",
        "-extra/vlc",
    ];

    #[test]
    fn hostile_targets_are_refused_by_index() {
        let long = "a".repeat(256);
        for hostile in HOSTILE.iter().copied().chain([long.as_str()]) {
            for (family, verb) in [(Family::Install, "install"), (Family::Remove, "remove")] {
                let got = invalid(family, &request(verb, "system", &["vlc", "gimp", hostile]));
                assert_eq!(got, Invalid::BadTarget { index: 2 }, "{verb} {hostile:?}");
            }
        }
        // A removal names packages, never a repository.
        assert_eq!(
            invalid(
                Family::Remove,
                &request("remove", "system", &["vlc", "extra/gimp"])
            ),
            Invalid::BadTarget { index: 1 }
        );
        let refusal = Invalid::BadTarget { index: 2 }.refusal();
        assert_eq!(refusal.code, RefusalCode::Request);
        assert_eq!(refusal.detail.target, Some(2));
        assert_eq!(refusal.detail.reason, Some(Reason::BadTarget));
        assert_eq!(refusal.detail.name, None);
    }

    /// The same package twice, whatever the repository, refuses the whole
    /// request before the repository list is read.
    #[test]
    fn a_duplicate_by_name_refuses_the_whole_request() {
        for targets in [
            &["extra/vlc", "vlc"][..],
            &["vlc", "extra/vlc"],
            &["extra/vlc", "core/vlc"],
            &["extra/vlc", "extra/vlc"],
            &["vlc", "vlc"],
        ] {
            let (exec, fixture) = arch();
            let mut with_others = vec!["gimp"];
            with_others.extend_from_slice(targets);
            let got = check(Family::Install, &install(&with_others), &exec);
            assert_eq!(
                got,
                Err(CheckError::Invalid(Invalid::Duplicate {
                    index: 2,
                    name: "vlc".parse().unwrap(),
                })),
                "{targets:?}"
            );
            assert_eq!(fixture.runs(), 0, "{targets:?}");
        }
        assert_eq!(
            invalid(
                Family::Remove,
                &request("remove", "system", &["vlc", "gimp", "vlc"])
            ),
            Invalid::Duplicate {
                index: 2,
                name: "vlc".parse().unwrap()
            }
        );
        // Names that only look alike are not the same package.
        assert!(check(
            Family::Install,
            &install(&["vlc", "Vlc", "vlc-git"]),
            &arch().0
        )
        .is_ok());
        let refusal = Invalid::Duplicate {
            index: 1,
            name: "vlc".parse().unwrap(),
        }
        .refusal();
        assert_eq!(
            refusal.detail.name.as_ref().map(PackageName::as_str),
            Some("vlc")
        );
        assert_eq!(refusal.detail.reason, Some(Reason::Duplicate));
    }

    #[test]
    fn a_repository_must_be_in_the_repo_list() {
        let (exec, fixture) = arch();
        let got = check(
            Family::Install,
            &install(&["core/glibc", "nowhere/vlc"]),
            &exec,
        );
        assert_eq!(
            got,
            Err(CheckError::Invalid(Invalid::UnknownRepository {
                index: 1,
                repo: "nowhere".parse().unwrap(),
            }))
        );
        assert_eq!(fixture.runs(), 1);
        // Repository names are compared exactly.
        for repo in ["Core", "core-testing", "extr", "testing"] {
            let target = format!("{repo}/vlc");
            assert!(
                matches!(
                    invalid(Family::Install, &install(&[&target])),
                    Invalid::UnknownRepository { index: 0, .. }
                ),
                "{repo}"
            );
        }
        let (exec, _) = arch();
        let valid = check(
            Family::Install,
            &install(&["core/glibc", "extra/vlc", "gimp"]),
            &exec,
        )
        .unwrap();
        assert_eq!(
            valid.targets(),
            &ValidTargets::Install(vec![
                RootTarget::Repo("core/glibc".parse().unwrap()),
                RootTarget::Repo("extra/vlc".parse().unwrap()),
                RootTarget::Name("gimp".parse().unwrap()),
            ])
        );
        // An empty list knows no repository.
        let (exec, _) = repo_list("");
        assert!(matches!(
            check(Family::Install, &install(&["core/glibc"]), &exec),
            Err(CheckError::Invalid(Invalid::UnknownRepository { .. }))
        ));
    }

    /// The list is read only when a target names a repository.
    #[test]
    fn the_repo_list_is_read_only_for_a_qualified_target() {
        for (family, request, runs) in [
            (Family::Install, install(&["vlc", "gimp"]), 0),
            (Family::Install, install(&["vlc", "extra/gimp"]), 1),
            (Family::Remove, request("remove", "system", &["vlc"]), 0),
            (Family::Update, request("sysupgrade", "system", &[]), 0),
            (Family::Maintain, request("unlock", "system", &[]), 0),
        ] {
            let (exec, fixture) = arch();
            assert!(check(family, &request, &exec).is_ok(), "{request:?}");
            assert_eq!(fixture.runs(), runs, "{request:?}");
        }
    }

    /// A list the helper cannot read refuses nothing and allows nothing:
    /// the request stops there, and the seam never falls back to a real
    /// `pacman-conf`.
    #[test]
    fn an_unreadable_repo_list_stops_the_request() {
        let request = install(&["extra/vlc"]);
        let unanswered = FixtureExec::new().into_exec();
        assert!(matches!(
            check(Family::Install, &request, &unanswered),
            Err(CheckError::RepoList(RepoListError::Exec(
                ExecError::Refused(_)
            )))
        ));
        assert!(matches!(
            check(Family::Install, &request, &Exec::Refuse),
            Err(CheckError::RepoList(RepoListError::Exec(
                ExecError::Refused(_)
            )))
        ));
        let failing = FixtureExec::new()
            .answering(
                REPO_LIST,
                FixtureAnswer::Output {
                    status: ExitKind::Code(1),
                    stdout: b"core\n".to_vec(),
                    stderr: Vec::new(),
                },
            )
            .into_exec();
        assert_eq!(
            check(Family::Install, &request, &failing),
            Err(CheckError::RepoList(RepoListError::Status(ExitKind::Code(
                1
            ))))
        );
        let (garbled, _) = repo_list("core\n\nextra\n");
        assert_eq!(
            check(Family::Install, &request, &garbled),
            Err(CheckError::RepoList(RepoListError::Malformed))
        );
    }

    #[test]
    fn the_repo_list_is_parsed_strictly() {
        let names =
            |list: &[&str]| -> Vec<RepoName> { list.iter().map(|n| n.parse().unwrap()).collect() };
        assert_eq!(parse_repo_list(b""), Some(Vec::new()));
        assert_eq!(parse_repo_list(b"core\n"), Some(names(&["core"])));
        assert_eq!(
            parse_repo_list(b"hyprnux-core\ncore\nextra\n"),
            Some(names(&["hyprnux-core", "core", "extra"]))
        );
        let max: String = (0..REPOS_MAX).map(|i| format!("r{i}\n")).collect();
        assert_eq!(
            parse_repo_list(max.as_bytes()).map(|l| l.len()),
            Some(REPOS_MAX)
        );
        let over: String = (0..=REPOS_MAX).map(|i| format!("r{i}\n")).collect();
        for bad in [
            &b"core"[..],
            b"\n",
            b"core\n\n",
            b"core\n\nextra\n",
            b"core\ncore\n",
            b"core \n",
            b"core\r\n",
            b"local\n",
            b"options\n",
            b"-core\n",
            b"core/extra\n",
            b"\xff\n",
            over.as_bytes(),
        ] {
            assert_eq!(
                parse_repo_list(bad),
                None,
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        assert_eq!(REPO_LIST.program, Program::PacmanConf);
        assert_eq!(REPO_LIST.args, ["--repo-list"]);
        assert_eq!(REPO_LIST.class, CallClass::LocalRead);
    }

    /// The commands of a checked request come from the builders alone and
    /// name the helper's own transaction.
    #[test]
    fn a_checked_request_builds_its_root_commands_for_its_own_id() {
        let own: TransactionId = "00112233445566778899aabbccddeeff".parse().unwrap();
        let other: TransactionId = "ffeeddccbbaa99887766554433221100".parse().unwrap();
        let cases = [
            (
                Family::Install,
                install(&["extra/vlc", "gimp"]),
                vec![Stage::Download, Stage::RootPlan, Stage::Commit],
            ),
            (
                Family::Update,
                request("sysupgrade", "system", &[]),
                vec![Stage::Download, Stage::RootPlan, Stage::Commit],
            ),
            (
                Family::Remove,
                request("remove", "system", &["vlc", "gimp"]),
                vec![Stage::RemovePlan, Stage::RemoveCommit],
            ),
            (
                Family::Remove,
                Request {
                    remove_mode: RemoveMode::TargetsOnly,
                    ..request("remove", "system", &["vlc", "gimp"])
                },
                vec![Stage::RemoveTargetsPlan, Stage::RemoveTargetsCommit],
            ),
            (Family::Maintain, request("unlock", "system", &[]), vec![]),
        ];
        for (family, request, stages) in cases {
            let valid = check(family, &request, &arch().0).unwrap();
            assert_eq!(valid.family(), family);
            let commands = valid.root_commands(&own);
            assert_eq!(
                commands.iter().map(|(stage, _)| *stage).collect::<Vec<_>>(),
                stages
            );
            for (stage, argv) in &commands {
                assert_eq!(check_argv_for(*stage, argv.as_slice(), &own), Ok(()));
                let args: Vec<&str> = argv.args().iter().map(|a| a.to_str().unwrap()).collect();
                let operands: Vec<&str> = match args.iter().position(|a| *a == "--") {
                    Some(at) => args[at + 1..].to_vec(),
                    None => Vec::new(),
                };
                let expected: Vec<&str> = request.targets.iter().map(String::as_str).collect();
                assert_eq!(operands, expected, "{stage:?}");
                if args.iter().any(|a| a.contains("/run/hyprnux-store/")) {
                    assert!(matches!(
                        check_argv_for(*stage, argv.as_slice(), &other),
                        Err(GuardError::ForeignTransaction(..))
                    ));
                }
            }
        }
    }

    /// `remove_mode` is a closed set read by its name, absent for every
    /// ordinary removal; the targets alone give exactly `-Rp` then `-R`.
    #[test]
    fn a_removal_takes_its_mode_by_name_and_nothing_else() {
        let line = |mode: &str| {
            format!(
                "{{\"t\":\"request\",\"verb\":\"remove\",\"scope\":\"system\",\
                 \"targets\":[\"vlc\"],\"assumed\":{{}}{mode}}}"
            )
        };
        let read = |mode: &str| match super::super::protocol::parse::<ClientMessage>(
            line(mode).as_bytes(),
        ) {
            Ok(ClientMessage::Request(request)) => Ok(request.remove_mode),
            Ok(other) => panic!("{other:?}"),
            Err(_) => Err(()),
        };
        assert_eq!(read(""), Ok(RemoveMode::WithOrphans));
        assert_eq!(
            read(",\"remove_mode\":\"with_orphans\""),
            Ok(RemoveMode::WithOrphans)
        );
        assert_eq!(
            read(",\"remove_mode\":\"targets_only\""),
            Ok(RemoveMode::TargetsOnly)
        );
        // Never an option, a flag or another spelling: the line is refused.
        for bad in [
            "\"cascade\"",
            "\"nodeps\"",
            "\"recursive\"",
            "\"unneeded\"",
            "\"-Rdd\"",
            "\"-Rc\"",
            "\"-Rn\"",
            "\"-Ru\"",
            "\"TargetsOnly\"",
            "\"targets-only\"",
            "\"\"",
            "null",
            "1",
            "[\"targets_only\"]",
            "{\"targets_only\":true}",
        ] {
            assert_eq!(read(&format!(",\"remove_mode\":{bad}")), Err(()), "{bad}");
        }
        // The app writes it only when it is not the default.
        let written = |mode| {
            String::from_utf8(super::super::protocol::to_line(&ClientMessage::Request(
                Request {
                    remove_mode: mode,
                    ..request("remove", "system", &["vlc"])
                },
            )))
            .unwrap()
        };
        assert!(!written(RemoveMode::WithOrphans).contains("remove_mode"));
        assert!(written(RemoveMode::TargetsOnly).contains(",\"remove_mode\":\"targets_only\"}"));

        let own: TransactionId = "00112233445566778899aabbccddeeff".parse().unwrap();
        let commands = |mode| {
            let valid = check(
                Family::Remove,
                &Request {
                    remove_mode: mode,
                    ..request("remove", "system", &["vlc", "gimp"])
                },
                &arch().0,
            )
            .unwrap();
            assert_eq!(
                valid.targets(),
                &ValidTargets::Remove(vec!["vlc".parse().unwrap(), "gimp".parse().unwrap()], mode)
            );
            valid
                .root_commands(&own)
                .into_iter()
                .map(|(_, argv)| {
                    argv.as_slice()
                        .iter()
                        .map(|part| part.to_str().unwrap().to_string())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            commands(RemoveMode::TargetsOnly),
            [
                vec![
                    "/usr/bin/pacman",
                    "--logfile",
                    "/dev/null",
                    "-Rp",
                    "--print-format",
                    "%n",
                    "--",
                    "vlc",
                    "gimp"
                ],
                vec![
                    "/usr/bin/pacman",
                    "--noprogressbar",
                    "-R",
                    "--",
                    "vlc",
                    "gimp"
                ],
            ]
        );
        assert_eq!(
            commands(RemoveMode::WithOrphans),
            [
                vec![
                    "/usr/bin/pacman",
                    "--logfile",
                    "/dev/null",
                    "-Rsp",
                    "--print-format",
                    "%n",
                    "--",
                    "vlc",
                    "gimp"
                ],
                vec![
                    "/usr/bin/pacman",
                    "--noprogressbar",
                    "-Rs",
                    "--",
                    "vlc",
                    "gimp"
                ],
            ]
        );
    }

    /// Only `remove` takes a mode: on any other verb the request is
    /// refused, before its targets are read.
    #[test]
    fn a_mode_on_another_verb_is_refused() {
        for (family, verb, targets) in [
            (Family::Install, "install", &["extra/vlc"][..]),
            (Family::Update, "sysupgrade", &[]),
            (Family::Maintain, "unlock", &[]),
        ] {
            let (exec, fixture) = arch();
            let got = check(
                family,
                &Request {
                    remove_mode: RemoveMode::TargetsOnly,
                    ..request(verb, "system", targets)
                },
                &exec,
            );
            assert_eq!(got, Err(CheckError::Invalid(Invalid::RemoveMode)), "{verb}");
            assert_eq!(fixture.runs(), 0);
        }
        let refusal = Invalid::RemoveMode.refusal();
        assert_eq!(refusal.code, RefusalCode::Request);
        assert_eq!(refusal.detail.reason, Some(Reason::RemoveMode));
    }
}
