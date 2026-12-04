//! The root helper (`docs/privileged-helper.md`): one program per polkit
//! action, and the commit runner the transient unit starts
//! ([`commit`]), all built from `src/bin/hyprnux-store-helper.rs`, which
//! takes its [`Entry`] from the binary's name at build time. Nothing here
//! depends on the UI, the bus or the network: the programs are built
//! without them.
//!
//! The helper lives for one transaction:
//!
//! 1. [`env::check`]: no argument, the debug-only test variable check, the
//!    caller's uid.
//! 2. Its `hello`, then the app's `hello` and `request`, within one
//!    [`START_WAIT`] deadline ([`serve`]).
//! 3. The request's fields ([`request::check`]): the scope first, then the
//!    verb, the targets and their repositories.
//! 4. Its own data: the protected list ([`load_protected`]), read by
//!    descriptor and held to root's ownership, or every verb is refused.
//! 5. The protected list on what the request names ([`protected::verdict`]:
//!    a protected package to remove, a protected one asked from another
//!    repository), and the administrator's locks, read again
//!    ([`admit_locks`]): an unusable file, a value the app assumed that a
//!    lock contradicts, or the verb's source locked off refuses the verb.
//!    No plan is resolved yet: the helper's databases are fetched by the
//!    download step itself.
//! 6. The transaction ([`transaction::run`]): the run folder, the download
//!    step (with the keyring pre-step, [`keyring::prestep`], when it stopped
//!    on a missing key) or the removal plan, the resolved plan checked
//!    again, `outcome` and `confirm`, everything checked once more after
//!    it, then the commit in the transient unit ([`follow`], [`unit`]) and
//!    its `result`.
//!
//! `unlock` stops after step 5: nothing is run yet.
//!
//! The two AUR entry points (`build`, `install-aur`) speak their own
//! protocol, `aur.1`, over the same framing ([`aur`]); nothing of the steps
//! above runs for them.

pub mod aur;
pub mod commit;
pub mod download;
pub mod env;
pub mod exit;
pub mod follow;
pub mod keyring;
pub mod keyring_repair;
pub mod local;
pub mod outcome;
pub mod policy;
pub mod protected;
pub mod protocol;
pub mod request;
pub mod root;
pub mod run_dir;
pub mod signals;
pub mod targets;
pub mod third_party;
pub mod transaction;
pub mod unit;

use std::io::Write;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use crate::ident::RepoPkg;
use crate::process::Exec;
use crate::seam::{real_decision, RealDecision};
use exit::Exit;
use protected::ProtectedList;
use protocol::{
    ClientMessage, Detail, HelperHello, HelperMessage, LineError, LineReader, NoFields, Reason,
    Refusal, RefusalCode, Request, PROTOCOL_MAJOR,
};
use root::HelperRoot;

/// How long the helper waits for the app's `hello` and `request`, both
/// together.
pub const START_WAIT: Duration = Duration::from_secs(30);

/// Which entry point runs: one per polkit action. Each binary has its own
/// as a constant, fixed when it is built ([`Family::from_bin_name`]); the
/// program name it was started under is never read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Update,
    Install,
    Remove,
    /// `unlock` (`docs/privileged-helper.md` section 4): not implemented, so
    /// no binary is built for it and no package ships one.
    Maintain,
    /// Builds AUR recipes (`docs/privileged-helper.md` section 9.2).
    Build,
    /// Installs what [`Family::Build`] built (section 9.7).
    InstallAur,
}

/// The protocol an entry point speaks: each speaks one, and a line of the
/// other is a protocol refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// Section 6's messages, major [`protocol::PROTOCOL_MAJOR`].
    One,
    /// The AUR entry points' messages ([`aur::protocol`]), the same
    /// framing.
    Aur1,
}

impl Family {
    pub const ALL: [Family; 6] = [
        Self::Update,
        Self::Install,
        Self::Remove,
        Self::Maintain,
        Self::Build,
        Self::InstallAur,
    ];

    /// The entry points of protocol 1.
    pub const PROTOCOL_1: [Family; 4] = [Self::Update, Self::Install, Self::Remove, Self::Maintain];

    /// The AUR entry points, of protocol `aur.1`.
    pub const AUR: [Family; 2] = [Self::Build, Self::InstallAur];

    /// The installed program's name.
    pub const fn program(self) -> &'static str {
        match self {
            Self::Update => "hyprnux-store-helper-update",
            Self::Install => "hyprnux-store-helper-install",
            Self::Remove => "hyprnux-store-helper-remove",
            Self::Maintain => "hyprnux-store-helper-maintain",
            Self::Build => "hyprnux-store-helper-build",
            Self::InstallAur => "hyprnux-store-helper-install-aur",
        }
    }

    /// The protocol this entry point speaks.
    pub const fn protocol(self) -> Protocol {
        match self {
            Self::Update | Self::Install | Self::Remove | Self::Maintain => Protocol::One,
            Self::Build | Self::InstallAur => Protocol::Aur1,
        }
    }

    /// The family a binary of this name is, at build time: the entry
    /// point passes `env!("CARGO_BIN_NAME")`, so a `[[bin]]` name that is
    /// not one of [`Family::program`] fails the build.
    pub const fn from_bin_name(name: &str) -> Family {
        let mut i = 0;
        while i < Self::ALL.len() {
            if bytes_eq(Self::ALL[i].program().as_bytes(), name.as_bytes()) {
                return Self::ALL[i];
            }
            i += 1;
        }
        panic!("not a root helper entry point")
    }

    /// The one verb this entry point accepts.
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Update => "sysupgrade",
            Self::Install => "install",
            Self::Remove => "remove",
            Self::Maintain => "unlock",
            Self::Build => "build",
            Self::InstallAur => "install_aur",
        }
    }
}

/// Which program a binary is: a helper entry point, or the commit runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Helper(Family),
    Commit,
}

impl Entry {
    /// The program a binary of this name is, at build time: the commit
    /// runner's name ([`commit::PROGRAM`]) or a family's, else the build
    /// fails.
    pub const fn from_bin_name(name: &str) -> Entry {
        if bytes_eq(commit::PROGRAM.as_bytes(), name.as_bytes()) {
            Entry::Commit
        } else {
            Entry::Helper(Family::from_bin_name(name))
        }
    }

    /// Runs the program.
    #[cfg_attr(test, allow(dead_code))]
    pub fn main(self) -> ! {
        match self {
            Self::Helper(family) => main(family),
            Self::Commit => commit::main(),
        }
    }
}

/// `a == b`, usable at build time.
const fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// An entry point's `main`.
// The entry points' alone: the tests run `serve` and `env::check`.
#[cfg_attr(test, allow(dead_code))]
pub fn main(family: Family) -> ! {
    if family.protocol() == Protocol::Aur1 {
        aur::main(family)
    }
    // First: what the helper makes (its run folder's files, the download
    // step's) gets at most 0644/0755 whatever umask pkexec passed on.
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let args = std::env::args_os().count();
    let euid = rustix::process::geteuid().as_raw();
    let caller = match env::check(args, euid, &env::ProcessEnv) {
        Ok(caller) => caller,
        Err(why) => {
            eprintln!("{}: {why}", family.program());
            why.exit().exit()
        }
    };
    // Always before any other thread is spawned: one started earlier keeps CANCELLING unblocked.
    let mut signals = match signals::Signals::block() {
        Ok(signals) => signals,
        Err(why) => {
            eprintln!("{}: blocking the signals: {why}", family.program());
            Exit::Internal.exit()
        }
    };
    let deadline = Instant::now() + START_WAIT;
    let mut lines = LineReader::new(std::io::stdin());
    let mut out = std::io::stdout().lock();
    match serve(&mut lines, &mut out, deadline) {
        Served::Request(request) => {
            let seams = match seams(euid) {
                Ok(seams) => seams,
                Err(exit) => exit.exit(),
            };
            let valid = match check_request(family, &request, &seams.exec, &mut out) {
                Ok(valid) => valid,
                Err(exit) => exit.exit(),
            };
            let protected = match load_protected(family, &seams.root, &mut out) {
                Ok(list) => list,
                Err(exit) => exit.exit(),
            };
            // What the request names, before anything runs: no plan is
            // resolved yet.
            let named = named_plan(&valid);
            if let Err(found) = protected::verdict(&protected, &named) {
                let refusal = found.refusal();
                refuse(&mut out, refusal.code, refusal.detail).exit()
            }
            if let Err(exit) = admit_locks(
                family,
                &valid,
                policy::read_system(),
                &named.lines,
                &mut out,
            ) {
                exit.exit()
            }
            let _ = caller;
            // `unlock` is not implemented (`docs/privileged-helper.md` section 4):
            // not shipped, no binary is built for this family.
            if family == Family::Maintain {
                eprintln!("{}: not yet", family.program());
                Exit::Internal.exit()
            }
            let context = transaction::Context {
                family,
                valid: &valid,
                root: &seams.root,
                exec: &seams.exec,
                protected: &protected,
            };
            let mut wire = download::Wire {
                lines: &mut lines,
                out: &mut out,
                signals: &mut signals,
            };
            transaction::run(&context, &mut wire).exit()
        }
        Served::Ended(exit) => exit.exit(),
    }
}

/// Where the helper's files are and how it starts programs.
#[cfg_attr(test, allow(dead_code))]
struct Seams {
    root: HelperRoot,
    exec: Exec,
}

/// The system and the real runner in a release build only. A debug build
/// gets the sandbox and its program stand-ins when `HYPRNUX_STORE_ROOT` is
/// set ([`HelperRoot::sandbox`], [`Exec::stand_in`]), and otherwise the
/// system with the refusing runner, so it runs nothing as root; a test never
/// gets here.
#[cfg_attr(test, allow(dead_code))]
fn seams(euid: u32) -> Result<Seams, Exit> {
    match real_decision(cfg!(test), cfg!(debug_assertions)) {
        RealDecision::Real => Ok(Seams {
            root: HelperRoot::system(),
            exec: Exec::real(),
        }),
        RealDecision::Refuse => {
            #[cfg(debug_assertions)]
            if let Some(base) = env::sandbox_root(&env::ProcessEnv) {
                let root = HelperRoot::sandbox(&base, euid).map_err(|why| {
                    eprintln!("hyprnux-store-helper: {why}");
                    why.exit()
                })?;
                let exec = Exec::stand_in(root.base());
                return Ok(Seams { root, exec });
            }
            let _ = euid;
            Ok(Seams {
                root: HelperRoot::system(),
                exec: Exec::Refuse,
            })
        }
        RealDecision::Panic => panic!("a test asked for the helper's process runner"),
    }
}

/// Checks the request for this entry point ([`request::check`]). A refused
/// request is answered on `out` and gives its exit; a repository list that
/// cannot be read answers nothing and is an internal failure.
pub fn check_request<W: Write>(
    family: Family,
    request: &Request,
    exec: &Exec,
    out: &mut W,
) -> Result<request::ValidRequest, Exit> {
    match request::check(family, request, exec) {
        Ok(valid) => Ok(valid),
        Err(request::CheckError::Invalid(why)) => {
            let refusal = why.refusal();
            Err(refuse(out, refusal.code, refusal.detail))
        }
        Err(error @ request::CheckError::RepoList(_)) => {
            eprintln!("{}: {error}", family.program());
            Err(Exit::Internal)
        }
    }
}

/// Reads the protected list under `root` ([`ProtectedList::load`]). A list
/// that cannot be used refuses the transaction, whatever its verb:
/// `unsafe_install`, exit 10.
pub fn load_protected<W: Write>(
    family: Family,
    root: &HelperRoot,
    out: &mut W,
) -> Result<ProtectedList, Exit> {
    ProtectedList::load(root).map_err(|why| {
        eprintln!("{}: the protected list: {why}", family.program());
        let refusal = why.refusal();
        refuse(out, refusal.code, refusal.detail)
    })
}

/// What a request names, as a plan: the packages `remove` asks for, and the
/// `repo/name` targets of `install`. The protected list and the locks are
/// applied to it before anything runs, and to the resolved plan later.
pub fn named_plan(valid: &request::ValidRequest) -> protected::ResolvedPlan {
    match valid.targets() {
        request::ValidTargets::Remove(names, _) => protected::ResolvedPlan {
            removed_targets: names.clone(),
            ..protected::ResolvedPlan::default()
        },
        request::ValidTargets::Install(targets) => protected::ResolvedPlan {
            lines: targets
                .iter()
                .filter_map(|target| match target {
                    crate::backend::pacman::argv::RootTarget::Repo(pkg) => Some(pkg.clone()),
                    crate::backend::pacman::argv::RootTarget::Name(_) => None,
                })
                .collect(),
            ..protected::ResolvedPlan::default()
        },
        request::ValidTargets::None => protected::ResolvedPlan::default(),
    }
}

/// [`admit_locks`] without the answer: the refusal, for a caller that
/// answers later (after removing its run folder).
pub fn check_locks(
    family: Family,
    valid: &request::ValidRequest,
    read: Result<Option<hyprnux_policy::Locks>, hyprnux_policy::Error>,
    plan: &[RepoPkg],
) -> Result<Option<hyprnux_policy::Locks>, Refusal> {
    let locks = read.map_err(|why| {
        eprintln!("{}: the locks: {why}", family.program());
        policy::unusable_refusal()
    })?;
    policy::check_assumed(valid.assumed(), locks.as_ref())
        .and_then(|()| policy::policy(family, valid.scope(), plan, locks.as_ref()))
        .map_err(|why| why.refusal())?;
    Ok(locks)
}

/// Applies the locks `read` gave ([`policy::read_system`]) to the request
/// and to `plan`, each package with its repository. Lock files that cannot
/// be used refuse (`locks_unusable`), as does a value the app assumed that a
/// lock contradicts or the verb's source locked off (`policy`): exit 4
/// either way.
pub fn admit_locks<W: Write>(
    family: Family,
    valid: &request::ValidRequest,
    read: Result<Option<hyprnux_policy::Locks>, hyprnux_policy::Error>,
    plan: &[RepoPkg],
    out: &mut W,
) -> Result<Option<hyprnux_policy::Locks>, Exit> {
    check_locks(family, valid, read, plan)
        .map_err(|refusal| refuse(out, refusal.code, refusal.detail))
}

/// How the start of the protocol went.
#[derive(Debug, PartialEq, Eq)]
pub enum Served {
    /// The handshake passed and a request came.
    Request(Request),
    /// The helper answered and stops with this exit.
    Ended(Exit),
}

/// The handshake and the request, within one deadline: the helper's
/// `hello`, the app's `hello`, then its `request`. Every way out but a
/// request writes its last line (`refused` or `cancelled`) before it
/// returns.
pub fn serve<F: AsFd, W: Write>(
    lines: &mut LineReader<F>,
    out: &mut W,
    deadline: Instant,
) -> Served {
    if protocol::send(out, &HelperMessage::Hello(HelperHello::current())).is_err() {
        // Nobody reads: the app is gone, nothing was done.
        return Served::Ended(Exit::Cancelled);
    }

    // The app's hello: anything else, or another major, is a protocol
    // refusal.
    let line = match lines.next_line(deadline) {
        Ok(line) => line,
        Err(error) => return Served::Ended(answer_lost_line(out, error, RefusalCode::Protocol)),
    };
    match protocol::parse::<ClientMessage>(&line) {
        Ok(ClientMessage::Hello(hello)) if hello.protocol == PROTOCOL_MAJOR => {}
        Ok(ClientMessage::Hello(hello)) => {
            return Served::Ended(refuse(
                out,
                RefusalCode::Protocol,
                Detail {
                    helper_protocol: Some(PROTOCOL_MAJOR),
                    app_protocol: Some(hello.protocol),
                    reason: None,
                    ..Detail::default()
                },
            ))
        }
        Ok(_) => return Served::Ended(refuse_protocol(out, Reason::UnexpectedMessage)),
        Err(_) => return Served::Ended(refuse_protocol(out, Reason::BadMessage)),
    }

    // The request, or a cancel.
    let line = match lines.next_line(deadline) {
        Ok(line) => line,
        Err(error) => return Served::Ended(answer_lost_line(out, error, RefusalCode::Request)),
    };
    match protocol::parse::<ClientMessage>(&line) {
        Ok(ClientMessage::Request(request)) => Served::Request(request),
        Ok(ClientMessage::Cancel(_)) => Served::Ended(cancelled(out)),
        Ok(_) => Served::Ended(refuse_reason(
            out,
            RefusalCode::Request,
            Reason::UnexpectedMessage,
        )),
        Err(_) => Served::Ended(refuse_reason(out, RefusalCode::Request, Reason::BadMessage)),
    }
}

/// No line came: the app went away, said nothing in time, or broke a
/// bound. `code` is the refusal for a line that broke a bound.
fn answer_lost_line<W: Write>(out: &mut W, error: LineError, code: RefusalCode) -> Exit {
    match error {
        LineError::Eof => cancelled(out),
        LineError::Timeout => refuse(out, RefusalCode::Timeout, Detail::default()),
        LineError::TooLong => refuse_reason(out, code, Reason::LineTooLong),
        LineError::TooMany => refuse_reason(out, code, Reason::TooManyLines),
        LineError::Io(_) => Exit::Internal,
    }
}

fn refuse_protocol<W: Write>(out: &mut W, reason: Reason) -> Exit {
    refuse(
        out,
        RefusalCode::Protocol,
        Detail {
            helper_protocol: Some(PROTOCOL_MAJOR),
            app_protocol: None,
            reason: Some(reason),
            ..Detail::default()
        },
    )
}

fn refuse_reason<W: Write>(out: &mut W, code: RefusalCode, reason: Reason) -> Exit {
    refuse(
        out,
        code,
        Detail {
            reason: Some(reason),
            ..Detail::default()
        },
    )
}

/// Sends `refused` and gives its exit. A failed write changes nothing: the
/// exit says the same.
fn refuse<W: Write>(out: &mut W, code: RefusalCode, detail: Detail) -> Exit {
    let _ = protocol::send(out, &HelperMessage::Refused(Refusal { code, detail }));
    Exit::for_refusal(code)
}

fn cancelled<W: Write>(out: &mut W) -> Exit {
    let _ = protocol::send(out, &HelperMessage::Cancelled(NoFields {}));
    Exit::Cancelled
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helper::protocol::RemoveMode;
    use protocol::{Assumed, ClientHello, HashAnswer, LINES_MAX, LINE_MAX};
    use std::os::unix::net::UnixStream;

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    /// Runs `serve` on what the app wrote (its end then closed when
    /// `close`), and gives the outcome and the helper's lines.
    fn serve_on(app: &[u8], close: bool, deadline: Instant) -> (Served, Vec<HelperMessage>) {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(app).unwrap();
        if close {
            theirs.shutdown(std::net::Shutdown::Write).unwrap();
        }
        let mut lines = LineReader::new(ours);
        let mut out = Vec::new();
        let served = serve(&mut lines, &mut out, deadline);
        drop(theirs);
        let sent = out
            .split(|&byte| byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| protocol::parse::<HelperMessage>(line).unwrap())
            .collect();
        (served, sent)
    }

    fn line(message: &ClientMessage) -> Vec<u8> {
        protocol::to_line(message)
    }

    fn hello(major: u32) -> Vec<u8> {
        line(&ClientMessage::Hello(ClientHello { protocol: major }))
    }

    fn request() -> Request {
        Request {
            verb: "install".into(),
            scope: "system".into(),
            targets: vec!["extra/vlc".into()],
            assumed: Assumed {
                pacman_enabled: Some(true),
            },
            remove_mode: RemoveMode::default(),
        }
    }

    fn refused(code: RefusalCode, detail: Detail) -> HelperMessage {
        HelperMessage::Refused(Refusal { code, detail })
    }

    fn because(reason: Reason) -> Detail {
        Detail {
            reason: Some(reason),
            ..Detail::default()
        }
    }

    fn helper_hello() -> HelperMessage {
        HelperMessage::Hello(HelperHello::current())
    }

    #[test]
    fn the_start_wait_is_thirty_seconds() {
        assert_eq!(START_WAIT, Duration::from_secs(30));
    }

    #[test]
    fn each_family_has_its_program_and_its_one_verb() {
        let names: Vec<_> = Family::ALL
            .iter()
            .map(|f| (f.program(), f.verb()))
            .collect();
        assert_eq!(
            names,
            [
                ("hyprnux-store-helper-update", "sysupgrade"),
                ("hyprnux-store-helper-install", "install"),
                ("hyprnux-store-helper-remove", "remove"),
                ("hyprnux-store-helper-maintain", "unlock"),
                ("hyprnux-store-helper-build", "build"),
                ("hyprnux-store-helper-install-aur", "install_aur"),
            ]
        );
        assert_eq!(Family::PROTOCOL_1, Family::ALL[..4]);
        assert_eq!(Family::AUR, Family::ALL[4..]);
        for family in Family::ALL {
            let aur = Family::AUR.contains(&family);
            assert_eq!(Family::PROTOCOL_1.contains(&family), !aur, "{family:?}");
            let expected = if aur { Protocol::Aur1 } else { Protocol::One };
            assert_eq!(family.protocol(), expected, "{family:?}");
        }
    }

    #[test]
    fn each_binary_name_is_its_family() {
        for family in Family::ALL {
            assert_eq!(Family::from_bin_name(family.program()), family);
        }
    }

    #[test]
    #[should_panic(expected = "not a root helper entry point")]
    fn another_binary_name_is_no_family() {
        Family::from_bin_name("hyprnux-store-helper-instal");
    }

    /// The entry points are one file, which takes its family from the
    /// binary's name at build time and never reads its arguments or its
    /// program name. `maintain` has no binary until its `unlock` verb is
    /// written (`docs/privileged-helper.md` section 4).
    #[test]
    fn the_entry_points_are_one_file() {
        let shim = include_str!("../bin/hyprnux-store-helper.rs");
        let constant =
            r#"const ENTRY: helper::Entry = helper::Entry::from_bin_name(env!("CARGO_BIN_NAME"));"#;
        assert_eq!(shim.matches(constant).count(), 1);
        assert!(!shim.contains("args"));
        assert!(!shim.contains("std::env"));
        let manifest = include_str!("../../Cargo.toml");
        for family in Family::ALL {
            let entry = format!(
                "[[bin]]\nname = \"{}\"\npath = \"src/bin/hyprnux-store-helper.rs\"\n",
                family.program()
            );
            let built = usize::from(family != Family::Maintain);
            assert_eq!(manifest.matches(&entry).count(), built, "{family:?}");
        }
        assert!(!manifest.contains(Family::Maintain.program()));
        let runner = format!(
            "[[bin]]\nname = \"{}\"\npath = \"src/bin/hyprnux-store-helper.rs\"\n",
            commit::PROGRAM
        );
        assert_eq!(manifest.matches(&runner).count(), 1);
        let built = Family::ALL
            .iter()
            .filter(|f| **f != Family::Maintain)
            .count();
        // Each helper `[[bin]]` names the shim twice (its name and its
        // path), the commit runner's once (its path).
        assert_eq!(
            manifest.matches("hyprnux-store-helper").count(),
            2 * built + 1,
            "a helper binary that is not a family or the runner"
        );
        assert_eq!(Entry::from_bin_name(commit::PROGRAM), Entry::Commit);
        assert_eq!(
            Entry::from_bin_name("hyprnux-store-helper-remove"),
            Entry::Helper(Family::Remove)
        );
        assert_eq!(
            unit::RUNNER.rsplit('/').next(),
            Some(commit::PROGRAM),
            "the unit starts the runner by its installed name"
        );
    }

    #[test]
    fn a_hello_and_a_request_pass_the_start() {
        let mut app = hello(PROTOCOL_MAJOR);
        app.extend(line(&ClientMessage::Request(request())));
        let (served, sent) = serve_on(&app, false, soon());
        assert_eq!(served, Served::Request(request()));
        assert_eq!(sent, [helper_hello()]);
    }

    /// The app runs a newer protocol than the helper, or an older one:
    /// either way a protocol refusal naming both majors, exit 3.
    #[test]
    fn a_major_off_by_one_either_way_is_a_protocol_refusal() {
        for major in [PROTOCOL_MAJOR + 1, PROTOCOL_MAJOR - 1, u32::MAX] {
            let mut app = hello(major);
            app.extend(line(&ClientMessage::Request(request())));
            let (served, sent) = serve_on(&app, false, soon());
            assert_eq!(served, Served::Ended(Exit::Protocol), "{major}");
            assert_eq!(Exit::Protocol.code(), 3);
            assert_eq!(
                sent,
                [
                    helper_hello(),
                    refused(
                        RefusalCode::Protocol,
                        Detail {
                            helper_protocol: Some(PROTOCOL_MAJOR),
                            app_protocol: Some(major),
                            reason: None,
                            ..Detail::default()
                        }
                    )
                ],
                "{major}"
            );
        }
    }

    /// A first line that is not a valid `hello`: an unknown field or type,
    /// another message, or not JSON.
    #[test]
    fn a_first_line_that_is_not_a_hello_is_a_protocol_refusal() {
        for (first, reason) in [
            (
                &br#"{"t":"hello","protocol":1,"helper":"x"}"#[..],
                Reason::BadMessage,
            ),
            (br#"{"t":"hello","protocol":"1"}"#, Reason::BadMessage),
            (br#"{"t":"hi","protocol":1}"#, Reason::BadMessage),
            (br#"not json"#, Reason::BadMessage),
            (
                br#"{"t":"request","verb":"install","scope":"system","targets":[],"assumed":{}}"#,
                Reason::UnexpectedMessage,
            ),
            (br#"{"t":"cancel"}"#, Reason::UnexpectedMessage),
        ] {
            let mut app = first.to_vec();
            app.push(b'\n');
            let (served, sent) = serve_on(&app, false, soon());
            assert_eq!(served, Served::Ended(Exit::Protocol));
            assert_eq!(
                sent,
                [
                    helper_hello(),
                    refused(
                        RefusalCode::Protocol,
                        Detail {
                            helper_protocol: Some(PROTOCOL_MAJOR),
                            app_protocol: None,
                            reason: Some(reason),
                            ..Detail::default()
                        }
                    )
                ],
                "{}",
                String::from_utf8_lossy(first)
            );
        }
    }

    #[test]
    fn a_request_with_an_unknown_field_or_type_is_refused() {
        for second in [
            &br#"{"t":"request","verb":"install","scope":"system","targets":["vlc"],"assumed":{},"argv":["-Sy"]}"#[..],
            br#"{"t":"request","verb":"install","scope":"system","targets":["vlc"],"assumed":{"sources.aur.enabled":true}}"#,
            br#"{"t":"request","verb":"install","scope":"system","targets":"vlc","assumed":{}}"#,
            br#"{"t":"exec","argv":["/bin/sh"]}"#,
        ] {
            let mut app = hello(PROTOCOL_MAJOR);
            app.extend_from_slice(second);
            app.push(b'\n');
            let (served, sent) = serve_on(&app, false, soon());
            assert_eq!(served, Served::Ended(Exit::Request));
            assert_eq!(
                sent,
                [
                    helper_hello(),
                    refused(RefusalCode::Request, because(Reason::BadMessage))
                ]
            );
        }
        // A message of the protocol, out of its place.
        for second in [
            ClientMessage::Hello(ClientHello::current()),
            ClientMessage::Confirm(HashAnswer { hash: "00".into() }),
            ClientMessage::KeyringConsent(HashAnswer { hash: "00".into() }),
        ] {
            let mut app = hello(PROTOCOL_MAJOR);
            app.extend(line(&second));
            let (served, sent) = serve_on(&app, false, soon());
            assert_eq!(served, Served::Ended(Exit::Request));
            assert_eq!(
                sent,
                [
                    helper_hello(),
                    refused(RefusalCode::Request, because(Reason::UnexpectedMessage))
                ]
            );
        }
    }

    #[test]
    fn an_overlong_line_is_refused() {
        let mut long = vec![b' '; LINE_MAX + 1];
        long.push(b'\n');
        let (served, sent) = serve_on(&long, false, soon());
        assert_eq!(served, Served::Ended(Exit::Protocol));
        assert_eq!(
            sent,
            [
                helper_hello(),
                refused(RefusalCode::Protocol, because(Reason::LineTooLong))
            ]
        );

        let mut app = hello(PROTOCOL_MAJOR);
        app.extend(long);
        let (served, sent) = serve_on(&app, false, soon());
        assert_eq!(served, Served::Ended(Exit::Request));
        assert_eq!(
            sent,
            [
                helper_hello(),
                refused(RefusalCode::Request, because(Reason::LineTooLong))
            ]
        );
    }

    /// A request padded with whitespace to the bound itself still passes.
    #[test]
    fn a_request_of_the_maximum_length_passes() {
        let mut second = protocol::to_line(&ClientMessage::Request(request()));
        second.pop();
        second.resize(LINE_MAX, b' ');
        second.push(b'\n');
        let mut app = hello(PROTOCOL_MAJOR);
        app.extend(second);
        let (served, _) = serve_on(&app, false, soon());
        assert_eq!(served, Served::Request(request()));
    }

    #[test]
    fn the_seventeenth_line_is_never_read() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let mut lines = LineReader::new(ours);
        let mut app = Vec::new();
        for _ in 0..LINES_MAX {
            app.extend(hello(PROTOCOL_MAJOR));
        }
        app.extend(line(&ClientMessage::Request(request())));
        theirs.write_all(&app).unwrap();
        for _ in 0..LINES_MAX - 1 {
            lines.next_line(soon()).unwrap();
        }
        // Line 16 is the hello; line 17 would be the request.
        let mut out = Vec::new();
        assert_eq!(
            serve(&mut lines, &mut out, soon()),
            Served::Ended(Exit::Request)
        );
        let sent: Vec<HelperMessage> = out
            .split(|&b| b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| protocol::parse(l).unwrap())
            .collect();
        assert_eq!(
            sent,
            [
                helper_hello(),
                refused(RefusalCode::Request, because(Reason::TooManyLines))
            ]
        );
    }

    #[test]
    fn a_cancel_or_eof_before_the_request_is_cancelled() {
        let mut app = hello(PROTOCOL_MAJOR);
        app.extend(line(&ClientMessage::Cancel(NoFields {})));
        let (served, sent) = serve_on(&app, false, soon());
        assert_eq!(served, Served::Ended(Exit::Cancelled));
        assert_eq!(
            sent,
            [helper_hello(), HelperMessage::Cancelled(NoFields {})]
        );

        for app in [Vec::new(), hello(PROTOCOL_MAJOR), b"{\"t\":\"hel".to_vec()] {
            let (served, sent) = serve_on(&app, true, soon());
            assert_eq!(served, Served::Ended(Exit::Cancelled));
            assert_eq!(Exit::Cancelled.code(), 8);
            assert_eq!(
                sent,
                [helper_hello(), HelperMessage::Cancelled(NoFields {})]
            );
        }
    }

    /// One deadline for the hello and the request: a hello in time does not
    /// buy the request more time.
    #[test]
    fn silence_until_the_deadline_is_a_timeout() {
        let deadline = Instant::now() + Duration::from_millis(80);
        let (served, sent) = serve_on(&hello(PROTOCOL_MAJOR), false, deadline);
        assert!(Instant::now() >= deadline);
        assert!(Instant::now() < deadline + Duration::from_secs(2));
        assert_eq!(served, Served::Ended(Exit::Cancelled));
        assert_eq!(
            sent,
            [
                helper_hello(),
                refused(RefusalCode::Timeout, Detail::default())
            ]
        );

        let (served, sent) = serve_on(b"", false, Instant::now());
        assert_eq!(served, Served::Ended(Exit::Cancelled));
        assert_eq!(
            sent,
            [
                helper_hello(),
                refused(RefusalCode::Timeout, Detail::default())
            ]
        );
    }

    /// A refused request is answered with its code and its fixed detail,
    /// and exits 2; a list that cannot be read answers nothing.
    #[test]
    fn a_refused_request_is_answered_and_exits_2() {
        use crate::process::{ExitKind, FixtureAnswer, FixtureExec};
        let exec = FixtureExec::new()
            .answering(
                request::REPO_LIST,
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: b"core\nextra\n".to_vec(),
                    stderr: Vec::new(),
                },
            )
            .into_exec();
        let ask = |scope: &str, targets: &[&str]| Request {
            verb: "install".into(),
            scope: scope.into(),
            targets: targets.iter().map(|t| t.to_string()).collect(),
            assumed: Assumed::default(),
            remove_mode: RemoveMode::default(),
        };
        let answer = |request: &Request, exec: &Exec| {
            let mut out = Vec::new();
            let got = check_request(Family::Install, request, exec, &mut out);
            (
                got.map(|valid| valid.family()),
                String::from_utf8(out).unwrap(),
            )
        };
        assert_eq!(
            answer(&ask("user", &["vlc"]), &exec),
            (
                Err(Exit::Request),
                "{\"t\":\"refused\",\"code\":\"scope\",\"detail\":{}}\n".to_string()
            )
        );
        assert_eq!(
            answer(&ask("system", &["extra/vlc", "vlc"]), &exec),
            (
                Err(Exit::Request),
                concat!(
                    "{\"t\":\"refused\",\"code\":\"request\",\"detail\":",
                    "{\"reason\":\"duplicate\",\"target\":1,\"name\":\"vlc\"}}\n"
                )
                .to_string()
            )
        );
        assert_eq!(
            answer(&ask("system", &["-Syu"]), &exec),
            (
                Err(Exit::Request),
                concat!(
                    "{\"t\":\"refused\",\"code\":\"request\",\"detail\":",
                    "{\"reason\":\"bad_target\",\"target\":0}}\n"
                )
                .to_string()
            )
        );
        assert_eq!(
            answer(&ask("system", &["nowhere/vlc"]), &exec),
            (
                Err(Exit::Request),
                concat!(
                    "{\"t\":\"refused\",\"code\":\"request\",\"detail\":",
                    "{\"reason\":\"unknown_repository\",\"target\":0,\"repo\":\"nowhere\"}}\n"
                )
                .to_string()
            )
        );
        assert_eq!(
            answer(&ask("system", &["extra/vlc"]), &Exec::Refuse),
            (Err(Exit::Internal), String::new())
        );
        assert_eq!(
            answer(&ask("system", &["extra/vlc", "gimp"]), &exec),
            (Ok(Family::Install), String::new())
        );
    }

    /// No usable list, whatever the verb: `unsafe_install`, exit 10.
    #[test]
    fn a_missing_protected_list_refuses_every_verb() {
        let scratch = crate::test_support::Scratch::new("helper-no-list");
        let euid = rustix::process::geteuid().as_raw();
        let root = HelperRoot::sandbox(scratch.path(), euid).unwrap();
        for family in Family::ALL {
            let mut out = Vec::new();
            let got = load_protected(family, &root, &mut out).map(|_| ());
            assert_eq!(got, Err(Exit::UnsafeInstall), "{family:?}");
            assert_eq!(Exit::UnsafeInstall.code(), 10);
            assert_eq!(
                String::from_utf8(out).unwrap(),
                "{\"t\":\"refused\",\"code\":\"unsafe_install\",\"detail\":\
                 {\"reason\":\"protected_list\"}}\n"
            );
        }
    }

    /// A checked request of `family` that relied on `pacman_enabled`.
    fn valid(family: Family, pacman_enabled: Option<bool>) -> request::ValidRequest {
        let targets = match family {
            Family::Install | Family::Remove => vec!["vlc".to_string()],
            Family::Update | Family::Maintain | Family::Build | Family::InstallAur => Vec::new(),
        };
        let request = Request {
            verb: family.verb().into(),
            scope: "system".into(),
            targets,
            assumed: Assumed { pacman_enabled },
            remove_mode: RemoveMode::default(),
        };
        request::check(family, &request, &Exec::Refuse).unwrap()
    }

    fn pacman_lock(enabled: bool) -> Option<hyprnux_policy::Locks> {
        Some(hyprnux_policy::Locks {
            source: "/etc/hyprnux/store-locks.json".into(),
            values: [(
                policy::PACMAN_ENABLED.to_string(),
                serde_json::Value::Bool(enabled),
            )]
            .into(),
        })
    }

    /// Runs [`admit_locks`] with no plan; gives its outcome and its line.
    fn admit(
        family: Family,
        pacman_enabled: Option<bool>,
        read: Result<Option<hyprnux_policy::Locks>, hyprnux_policy::Error>,
    ) -> (Result<(), Exit>, String) {
        let mut out = Vec::new();
        let got = admit_locks(family, &valid(family, pacman_enabled), read, &[], &mut out);
        (got.map(|_| ()), String::from_utf8(out).unwrap())
    }

    /// An `/etc` lock file that cannot be used refuses every verb, though a
    /// valid `/usr/lib` file is there.
    #[test]
    fn unusable_locks_refuse_every_verb() {
        let fixture = crate::config::fixture::Fixture::new("helper-locks-unusable");
        fixture.write_lock(
            crate::config::fixture::Lock::Etc,
            r#"{"sources":{"pacman":{"mirror":true}}}"#,
        );
        fixture.write_lock(
            crate::config::fixture::Lock::UsrLib,
            r#"{"sources":{"pacman":{"enabled":true}}}"#,
        );
        let base = fixture.root().base();
        let owner = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(base).unwrap());
        let trust = hyprnux_policy::Trust::for_tests(owner, base);
        for family in Family::PROTOCOL_1 {
            let read = policy::read(&fixture.root().store_lock_files(), &trust);
            assert_eq!(
                admit(family, Some(true), read),
                (
                    Err(Exit::Policy),
                    "{\"t\":\"refused\",\"code\":\"locks_unusable\",\"detail\":{}}\n".into()
                ),
                "{family:?}"
            );
        }
        assert_eq!(Exit::Policy.code(), 4);
    }

    #[test]
    fn a_contradicted_assumption_refuses_with_policy() {
        for family in Family::PROTOCOL_1 {
            assert_eq!(
                admit(family, Some(false), Ok(pacman_lock(true))),
                (
                    Err(Exit::Policy),
                    "{\"t\":\"refused\",\"code\":\"policy\",\"detail\":\
                     {\"reason\":\"contradiction\",\"key\":\"sources.pacman.enabled\"}}\n"
                        .into()
                ),
                "{family:?}"
            );
        }
    }

    #[test]
    fn a_source_locked_off_refuses_whatever_the_app_assumed() {
        for family in Family::PROTOCOL_1 {
            for assumed in [None, Some(false)] {
                assert_eq!(
                    admit(family, assumed, Ok(pacman_lock(false))),
                    (
                        Err(Exit::Policy),
                        "{\"t\":\"refused\",\"code\":\"policy\",\"detail\":\
                         {\"reason\":\"source_off\",\"key\":\"sources.pacman.enabled\"}}\n"
                            .into()
                    ),
                    "{family:?} {assumed:?}"
                );
            }
        }
    }

    #[test]
    fn locks_that_agree_or_are_absent_admit_the_verb() {
        for family in Family::PROTOCOL_1 {
            for (assumed, locks) in [
                (Some(true), pacman_lock(true)),
                (None, pacman_lock(true)),
                (Some(true), None),
                (Some(false), None),
            ] {
                assert_eq!(
                    admit(family, assumed, Ok(locks)),
                    (Ok(()), String::new()),
                    "{family:?} {assumed:?}"
                );
            }
        }
    }

    /// The app is gone before the helper's hello: nothing else is tried.
    #[test]
    fn an_app_that_reads_nothing_is_cancelled() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let (ours, _theirs) = UnixStream::pair().unwrap();
        let mut lines = LineReader::new(ours);
        assert_eq!(
            serve(&mut lines, &mut Closed, soon()),
            Served::Ended(Exit::Cancelled)
        );
    }
}
