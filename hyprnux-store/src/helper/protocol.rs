//! The root helper's protocol: JSON Lines on its stdin and stdout
//! (`docs/privileged-helper.md` section 6).
//!
//! - Each message is one JSON object on one line, with a `t` field naming its
//!   type. Every message type is a closed struct: an unknown field, a
//!   missing one or a value of another JSON type refuses the line.
//! - The app writes at most [`LINES_MAX`] lines in a transaction, each at
//!   most [`LINE_MAX`] bytes before its newline. [`LineReader`] holds both
//!   bounds: it never buffers more than one line and its newline.
//! - Each side's first line is `hello`, and the major [`PROTOCOL_MAJOR`] must
//!   be strictly equal on both sides.
//! - A refusal carries a [`RefusalCode`] from a closed set and a [`Detail`]
//!   of fixed words and numbers only, never the app's raw text.
//!
//! Both halves live here: the helper reads [`ClientMessage`] and writes
//! [`HelperMessage`]; the app (`planner::helper_client`) does the reverse
//! with the same types.

use std::io::{self, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::time::Instant;

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

pub use crate::backend::pacman::argv::RemoveMode;
use crate::backend::pacman::keyring::repair::KeyringName;
use crate::config::schema::known_key;
use crate::ident::{PackageName, RepoName, RepoPkg, TransactionId};

/// The protocol's major version. Both sides' `hello` must carry exactly
/// this one: a helper replaced by an update under an open store answers
/// `refused protocol`, and the app asks for a restart.
pub const PROTOCOL_MAJOR: u32 = 2;

/// The longest line the app may send, in bytes, its newline not counted.
pub const LINE_MAX: usize = 64 * 1024;

/// The most lines the helper reads from the app in one transaction.
pub const LINES_MAX: usize = 16;

/// A message with no field but its type, such as `{"t":"cancel"}`. Any
/// other field refuses it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoFields {}

/// The app's `hello`: its major.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientHello {
    pub protocol: u32,
}

impl ClientHello {
    pub fn current() -> Self {
        Self {
            protocol: PROTOCOL_MAJOR,
        }
    }
}

/// The lockable settings the app's decision relied on, with the values it
/// had. A closed set of keys: any other refuses the request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assumed {
    #[serde(
        rename = "sources.pacman.enabled",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub pacman_enabled: Option<bool>,
}

/// The app's `request`, as it arrives: every field is present and of its
/// JSON type, and nothing else is there. What the fields say is checked by
/// the helper afterwards, the scope first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub verb: String,
    pub scope: String,
    pub targets: Vec<String>,
    pub assumed: Assumed,
    /// `remove` only: what goes with the targets. Absent is
    /// [`RemoveMode::WithOrphans`], which is never written, so an ordinary
    /// request carries no such field; any other verb that names it is
    /// refused (`request`, [`Reason::RemoveMode`]).
    #[serde(default, skip_serializing_if = "RemoveMode::is_default")]
    pub remove_mode: RemoveMode,
}

/// `confirm` and `keyring_consent`: the sha256 of the line they answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HashAnswer {
    pub hash: String,
}

/// A line from the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello(ClientHello),
    Request(Request),
    KeyringConsent(HashAnswer),
    Confirm(HashAnswer),
    Cancel(NoFields),
}

/// The helper's `hello`: its major and its package version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperHello {
    pub protocol: u32,
    pub helper: String,
}

impl HelperHello {
    pub fn current() -> Self {
        Self {
            protocol: PROTOCOL_MAJOR,
            helper: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// Why the helper refused: a closed set. The app maps each one to its own
/// words; nothing the helper read is echoed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalCode {
    Protocol,
    Request,
    Scope,
    Policy,
    LocksUnusable,
    Protected,
    Locked,
    Question,
    Key,
    KeyringFallback,
    /// The keyring install was confirmed and did not finish, and the local
    /// database shows the offered keyring installed: the system's keys
    /// changed, the update did not run.
    KeyringChanged,
    /// The keyring install was confirmed and did not finish, and the local
    /// database cannot say whether the keyring changed: unreadable, or the
    /// keyring at neither the old nor the offered version, or absent.
    KeyringUncertain,
    /// The keyring repair's checks of the key packages' files failed:
    /// pacman's own check of them, a file's type, owner or size, a line
    /// off its shape, a list over its bound, or a trusted key that is not
    /// a primary key of its `.gpg`. Nothing was changed.
    KeyringFiles,
    Hash,
    Timeout,
    UnsafeInstall,
    Changed,
    BuildCheck,
    /// A step the helper ran failed with nothing above to say why (no
    /// network, a mirror that answers an error, a database pacman cannot
    /// read).
    Failed,
}

impl RefusalCode {
    pub const ALL: [RefusalCode; 19] = [
        Self::Protocol,
        Self::Request,
        Self::Scope,
        Self::Policy,
        Self::LocksUnusable,
        Self::Protected,
        Self::Locked,
        Self::Question,
        Self::Key,
        Self::KeyringFallback,
        Self::KeyringChanged,
        Self::KeyringUncertain,
        Self::KeyringFiles,
        Self::Hash,
        Self::Timeout,
        Self::UnsafeInstall,
        Self::Changed,
        Self::BuildCheck,
        Self::Failed,
    ];
}

/// Which rule a line or a request broke, as a fixed word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Not a message of this protocol: not JSON, an unknown type, an unknown
    /// or missing field, or a value of another JSON type.
    BadMessage,
    /// A message of the protocol, but not the one expected at this point.
    UnexpectedMessage,
    /// A line longer than [`LINE_MAX`].
    LineTooLong,
    /// More lines than [`LINES_MAX`].
    TooManyLines,
    /// Not the one verb of this entry point.
    WrongVerb,
    /// Targets where the verb takes none, none where it needs some, or more
    /// than it takes.
    TargetCount,
    /// A target that is not a name, or a `repo/name`, of the verb's kind.
    BadTarget,
    /// The same package twice, with or without a repository.
    Duplicate,
    /// A repository that is not in `pacman-conf --repo-list`.
    UnknownRepository,
    /// A `remove_mode` on a verb other than `remove`.
    RemoveMode,
    /// `unsafe_install`: the protected list is missing, not root's, a link,
    /// writable by others, too large or not its format.
    ProtectedList,
    /// `policy`: a value the app assumed, which a lock fixes otherwise.
    Contradiction,
    /// `policy`: the verb's source is locked off.
    SourceOff,
    /// `unsafe_install`: `/run`, `/run/hyprnux-store` or the run folder is
    /// a link, not root's, writable by others, of another mode, or already
    /// there.
    RunFolder,
    /// `request`: a target that is a group in the helper's databases, not
    /// a package.
    Group,
    /// `request`: a target no database of the helper's lists (or pacman
    /// did not find).
    UnknownTarget,
    /// `request`: a target whose repository's `Usage` lacks `Install`.
    NotForInstall,
    /// `request`: a removal target another installed package still needs
    /// (`name` is the first such target). pacman refused the plan; nothing
    /// was removed.
    Needed,
    /// `question`: pacman's output could not be read safely (too long, a
    /// control character, not the lines expected).
    Unreadable,
    /// `unsafe_install`: a database of the helper's own `db/sync/`, or its
    /// signature, is missing, a link, not root's, writable by others, too
    /// large or not a database.
    SyncDatabase,
    /// `unsafe_install`: pacman's local database folder, or an entry of it,
    /// is a link, not root's, writable by others, or not what an entry is.
    LocalDatabase,
    /// `unsafe_install`: `/etc/pacman.d/hyprnux-repos.d`, or a file in it,
    /// is a link, not root's, writable by others, too large or cannot be
    /// read, or a file declares `[options]` or a header that is not a
    /// repository's name.
    ThirdPartyRepositories,
    /// `unsafe_install`: the plan takes a package from a third-party
    /// repository (`repo`) whose `SigLevel` does not require signed
    /// packages, or says `TrustAll`.
    UnsignedRepository,
}

/// A lockable key of the store's compiled table, such as
/// `sources.pacman.enabled`. Any other text refuses the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct LockKey(&'static str);

impl LockKey {
    /// The table's key spelled `key`, if there is one.
    pub fn new(key: &str) -> Option<Self> {
        known_key(key).map(Self)
    }

    pub fn as_str(&self) -> &'static str {
        self.0
    }
}

impl<'de> Deserialize<'de> for LockKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::new(&text).ok_or_else(|| serde::de::Error::custom("not a lockable key"))
    }
}

/// `protected`: how the plan would reach a protected package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// A removal the request asks for.
    Direct,
    /// Removed with what the request asks for (the `-Rsp` or `-Rp` list).
    Dependency,
    /// Replaced by another package.
    Replacement,
    /// Removed by a conflict.
    Conflict,
    /// Updated or installed from a repository outside its group.
    OtherRepository,
}

/// What a refusal says beyond its code: fixed words, numbers, and names
/// parsed by [`crate::ident`]; never the app's raw text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Detail {
    /// `protocol`: the helper's major.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_protocol: Option<u32>,
    /// `protocol`: the app's major, when its `hello` could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_protocol: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    /// `request`: the index of the target refused, from 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<u32>,
    /// `request`: the package named twice; `protected`: the protected
    /// package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<PackageName>,
    /// `request`: the repository that is not configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<RepoName>,
    /// `protected`: how the plan reaches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<Route>,
    /// `policy`: the lock key that refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<LockKey>,
}

/// `refused`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    pub code: RefusalCode,
    pub detail: Detail,
}

/// `accepted`: the transaction's id, once its run folder is made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accepted {
    pub id: TransactionId,
}

/// What the helper is doing, for the progress the app shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Syncing,
    Downloading,
    Checking,
    Committing,
    Finishing,
}

/// `phase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhaseMessage {
    pub phase: Phase,
}

/// Which of pacman's streams a relayed line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineStream {
    Stdout,
    Stderr,
}

/// `line`: one line of pacman's output, cleaned and bounded
/// ([`Relay`](crate::process::Relay)), shown in Advanced only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayedLine {
    pub stream: LineStream,
    pub text: String,
}

/// `cancellable`: whether `cancel` still stops the transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cancellable {
    pub value: bool,
}

/// What a plan line does to the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Not installed yet.
    Install,
    /// Installed, at another version.
    Upgrade,
}

/// One line of the resolved plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanPackage {
    pub repo: RepoName,
    pub name: PackageName,
    /// `[epoch:]pkgver-pkgrel`, as pacman resolved it.
    pub version: String,
    pub action: Action,
    /// The repository again when it is a third-party one (it has a file
    /// in `/etc/pacman.d/hyprnux-repos.d/`), `null` otherwise.
    pub third_party: Option<RepoName>,
}

/// A package the plan replaces with another (`Replace old with repo/new`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanReplacement {
    pub old: PackageName,
    pub new: RepoPkg,
}

/// An installed package the transaction removes: the removal list of
/// `remove`, the packages a replacement takes away otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRemoval {
    pub name: PackageName,
    /// The installed version, `[epoch:]pkgver-pkgrel`.
    pub version: String,
}

/// `outcome`: what the transaction will do, which `confirm` answers with
/// the sha256 of this line's exact bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    pub id: TransactionId,
    pub verb: String,
    /// The request's targets, as the helper parsed them.
    pub targets: Vec<String>,
    pub plan: Vec<PlanPackage>,
    pub replacements: Vec<PlanReplacement>,
    pub removals: Vec<PlanRemoval>,
    /// The `%CSIZE%` of every plan line, from the helper's own databases.
    pub download_bytes: u64,
    /// The commands the commit runs, each program first.
    pub commit_argv: Vec<Vec<String>>,
}

/// The key pacman asked to import, as its question showed it (cleaned).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferedKey {
    pub id: String,
    pub uid: Option<String>,
}

/// The keyring version the pre-step installs, and its `%SHA256SUM%`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferedPackage {
    pub version: String,
    pub sha256: String,
}

/// `keyring_offer`: the keyring pre-step, which `keyring_consent` answers
/// with the sha256 of this line's exact bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyringOffer {
    pub id: TransactionId,
    pub key: OfferedKey,
    /// The keyring download, then its install, each program first.
    pub commands: Vec<Vec<String>>,
    pub package: OfferedPackage,
}

/// The sha256 of a key package's three files, as root read them: what the
/// repair reloads the keys from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferedKeyFiles {
    pub gpg: String,
    pub trusted: String,
    pub revoked: String,
}

/// One installed key package of a `keyring_repair_offer`: its version,
/// from the local database, its files' checksums and the primary keys its
/// `-trusted` file lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferedKeyring {
    pub name: KeyringName,
    pub package: String,
    pub version: String,
    pub files: OfferedKeyFiles,
    pub trusted: Vec<String>,
}

/// `keyring_repair_offer`: the keyring is current but a key is still
/// missing, so the system's keys are reloaded from the installed key
/// packages. `keyring_consent` answers it with the sha256 of this line's
/// exact bytes, as it answers `keyring_offer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyringRepairOffer {
    pub id: TransactionId,
    pub key: OfferedKey,
    pub keyrings: Vec<OfferedKeyring>,
    /// The one populate, program first.
    pub commands: Vec<Vec<String>>,
}

/// How the commit ended (`result`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultStatus {
    /// The confirmed change was made.
    Done,
    /// Made, but a hook or an install script reported a failure.
    DoneWithProblems,
    /// The commit started and did not finish as confirmed: `changed` says
    /// what the local database shows now.
    Incomplete,
}

/// The longest `.pacnew` path a `result` carries, in bytes.
pub const PACNEW_PATH_MAX: usize = 4096;

/// A file pacman left beside a modified configuration file: an absolute
/// path of plain parts, in a closed set of characters, ending in
/// `.pacnew`. Anything else is not carried (the relayed lines show it).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct PacnewPath(String);

impl PacnewPath {
    pub fn new(path: &str) -> Option<Self> {
        let plain = |part: &str| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._+-@:,=~".contains(&b))
        };
        let ok = path.len() <= PACNEW_PATH_MAX
            && path.ends_with(".pacnew")
            && path
                .strip_prefix('/')
                .is_some_and(|rest| rest.split('/').all(plain));
        ok.then(|| Self(path.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for PacnewPath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::new(&text).ok_or_else(|| serde::de::Error::custom("not a .pacnew path"))
    }
}

/// `result`: what the commit came to, as the commit runner wrote it in
/// `/run/hyprnux-store/<id>.json`. Fixed words and parsed names only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitResult {
    pub status: ResultStatus,
    /// The packages whose installed version changed, appeared or went,
    /// by the local database read before and after; sorted.
    pub changed: Vec<PackageName>,
    pub pacnew: Vec<PacnewPath>,
    /// The numbers (`(n/m)`) of the hooks that failed.
    pub hook_failures: Vec<u32>,
    /// `hyprnux-store` itself is in `changed`: the app offers a restart.
    pub store_updated: bool,
}

/// A line from the helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum HelperMessage {
    Hello(HelperHello),
    Accepted(Accepted),
    Phase(PhaseMessage),
    Line(RelayedLine),
    Cancellable(Cancellable),
    KeyringOffer(KeyringOffer),
    KeyringRepairOffer(KeyringRepairOffer),
    Outcome(Outcome),
    Result(CommitResult),
    Refused(Refusal),
    Cancelled(NoFields),
}

/// Parses one line (its newline already taken off) as a message of `T`.
/// Strict: one JSON value, nothing after it but JSON whitespace.
pub fn parse<'a, T: Deserialize<'a>>(line: &'a [u8]) -> Result<T, serde_json::Error> {
    serde_json::from_slice(line)
}

/// One message as its line, newline included.
pub fn to_line<T: Serialize>(message: &T) -> Vec<u8> {
    let mut line = serde_json::to_vec(message).expect("a protocol message always serializes");
    line.push(b'\n');
    line
}

/// Writes one message as its line and flushes it.
pub fn send<W: Write, T: Serialize>(out: &mut W, message: &T) -> io::Result<()> {
    out.write_all(&to_line(message))?;
    out.flush()
}

/// What [`LineReader::next_line_or`] waited for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Waited {
    /// A line from the app, without its newline.
    Line(Vec<u8>),
    /// The other descriptor became readable first (a signal's pipe).
    Watched,
}

/// What [`LineReader::next_bytes`] waited for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawRead {
    /// At least one byte, at most the number asked for.
    Bytes(Vec<u8>),
    /// The other descriptor became readable first (a signal's pipe).
    Watched,
}

/// Why [`LineReader::next_line`] gave no line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineError {
    /// The app closed its end, a partial line included.
    Eof,
    /// The deadline passed first.
    Timeout,
    /// More than [`LINE_MAX`] bytes before a newline: nothing more is read.
    TooLong,
    /// [`LINES_MAX`] lines were already given: nothing more is read.
    TooMany,
    Io(io::ErrorKind),
}

/// The app's lines, read from a descriptor with both bounds of the
/// protocol. It buffers at most one line and its newline, and reads no
/// more once a bound is crossed.
///
/// **How it waits.** [`next_line`](Self::next_line) takes one deadline. Each
/// wait is a `poll` on the descriptor whose timeout is the time left to that
/// deadline, so the reader wakes only for bytes, end of file or the deadline
/// itself: there is no periodic wake-up and no sleep.
/// [`next_line_or`](Self::next_line_or) polls one more descriptor in the
/// same call. While a pacman run is watched instead, the run's own `poll`
/// watches [`fd`](Self::fd) and the reader takes what is there with
/// [`read_ready`](Self::read_ready); [`pending`](Self::pending) gives a line
/// already buffered first, which no `poll` would report.
pub struct LineReader<F> {
    fd: F,
    buf: Vec<u8>,
    given: usize,
    eof: bool,
}

impl<F: AsFd> LineReader<F> {
    pub fn new(fd: F) -> Self {
        Self {
            fd,
            buf: Vec::new(),
            given: 0,
            eof: false,
        }
    }

    /// The descriptor the lines come from, for another `poll` to watch.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// The next line, without its newline, waiting at most until
    /// `deadline`.
    pub fn next_line(&mut self, deadline: Instant) -> Result<Vec<u8>, LineError> {
        loop {
            if let Some(line) = self.take_line()? {
                return Ok(line);
            }
            if self.wait(deadline, None)? {
                self.fill()?;
            }
        }
    }

    /// The next line, or [`Waited::Watched`] as soon as `watch` is readable,
    /// waiting at most until `deadline`. A line already buffered comes
    /// first.
    pub fn next_line_or(
        &mut self,
        deadline: Instant,
        watch: BorrowedFd<'_>,
    ) -> Result<Waited, LineError> {
        loop {
            if let Some(line) = self.take_line()? {
                return Ok(Waited::Line(line));
            }
            if self.wait(deadline, Some(watch))? {
                self.fill()?;
            } else {
                return Ok(Waited::Watched);
            }
        }
    }

    /// A line already buffered, if there is one; never reads.
    pub fn pending(&mut self) -> Result<Option<Vec<u8>>, LineError> {
        self.take_line()
    }

    /// After a `poll` said [`fd`](Self::fd) is readable: one read, then the
    /// line it completed, if any. End of file is [`LineError::Eof`].
    pub fn read_ready(&mut self) -> Result<Option<Vec<u8>>, LineError> {
        if let Some(line) = self.take_line()? {
            return Ok(Some(line));
        }
        self.fill()?;
        self.take_line()
    }

    /// Raw bytes after a line (the `build` verb's recipe bytes, section
    /// 9.2): at most `max` of them, those the reader already holds first,
    /// else one read once the descriptor is readable, waiting at most until
    /// `deadline`; [`Waited::Watched`] as soon as `watch` is readable
    /// instead. End of file is [`LineError::Eof`], the deadline
    /// [`LineError::Timeout`]. Never more than `max` bytes are taken, so the
    /// bytes that follow stay for the next call or line; a line counts
    /// nothing here.
    pub fn next_bytes(
        &mut self,
        max: usize,
        deadline: Instant,
        watch: Option<BorrowedFd<'_>>,
    ) -> Result<RawRead, LineError> {
        if max == 0 {
            return Ok(RawRead::Bytes(Vec::new()));
        }
        loop {
            if !self.buf.is_empty() {
                let take = self.buf.len().min(max);
                return Ok(RawRead::Bytes(self.buf.drain(..take).collect()));
            }
            if self.eof {
                return Err(LineError::Eof);
            }
            if !self.wait(deadline, watch)? {
                return Ok(RawRead::Watched);
            }
            let mut chunk = vec![0u8; max.min(8192)];
            match rustix::io::read(&self.fd, &mut chunk) {
                Ok(0) => self.eof = true,
                Ok(n) => {
                    chunk.truncate(n);
                    return Ok(RawRead::Bytes(chunk));
                }
                Err(Errno::AGAIN | Errno::INTR) => {}
                Err(errno) => return Err(LineError::Io(io::Error::from(errno).kind())),
            }
        }
    }

    /// The first buffered line, within both bounds; `None` when none is
    /// complete yet.
    fn take_line(&mut self) -> Result<Option<Vec<u8>>, LineError> {
        if self.given >= LINES_MAX {
            return Err(LineError::TooMany);
        }
        if let Some(end) = self.buf.iter().position(|&byte| byte == b'\n') {
            if end > LINE_MAX {
                return Err(LineError::TooLong);
            }
            let mut line: Vec<u8> = self.buf.drain(..=end).collect();
            line.pop();
            self.given += 1;
            return Ok(Some(line));
        }
        if self.buf.len() > LINE_MAX {
            return Err(LineError::TooLong);
        }
        if self.eof {
            return Err(LineError::Eof);
        }
        Ok(None)
    }

    /// Waits for the descriptor (`true`) or `watch` (`false`) to be
    /// readable, at most until `deadline`; the descriptor wins a tie only
    /// when `watch` is quiet, so a signal is never hidden by a chatty app.
    fn wait(&self, deadline: Instant, watch: Option<BorrowedFd<'_>>) -> Result<bool, LineError> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(LineError::Timeout);
            }
            let left = deadline - now;
            let timeout = Timespec {
                tv_sec: left.as_secs() as _,
                tv_nsec: left.subsec_nanos() as _,
            };
            let mut fds = vec![PollFd::new(&self.fd, PollFlags::IN)];
            if let Some(watch) = watch {
                fds.push(PollFd::from_borrowed_fd(watch, PollFlags::IN));
            }
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) => return Err(LineError::Timeout),
                Ok(_) => {
                    if fds.get(1).is_some_and(|fd| !fd.revents().is_empty()) {
                        return Ok(false);
                    }
                    return Ok(true);
                }
                // A signal: the time left is computed again from the same
                // deadline.
                Err(Errno::INTR) => {}
                Err(errno) => return Err(LineError::Io(io::Error::from(errno).kind())),
            }
        }
    }

    /// Reads what is there, never past one line and its newline.
    fn fill(&mut self) -> Result<(), LineError> {
        let room = (LINE_MAX + 1).saturating_sub(self.buf.len());
        let mut chunk = vec![0u8; room.min(8192)];
        match rustix::io::read(&self.fd, &mut chunk) {
            Ok(0) => self.eof = true,
            Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
            Err(Errno::AGAIN | Errno::INTR) => {}
            Err(errno) => return Err(LineError::Io(io::Error::from(errno).kind())),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    /// A reader over one end of a socket pair, the other end holding
    /// `bytes`, then closed when `close` is set.
    fn reader(bytes: &[u8], close: bool) -> (LineReader<UnixStream>, UnixStream) {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(bytes).unwrap();
        if close {
            theirs.shutdown(std::net::Shutdown::Write).unwrap();
        }
        (LineReader::new(ours), theirs)
    }

    #[test]
    fn raw_bytes_after_a_line_come_from_the_buffer_first_and_never_past_max() {
        let (mut lines, mut theirs) = reader(b"line\nabcdef", false);
        assert_eq!(lines.next_line(soon()).unwrap(), b"line");
        assert_eq!(
            lines.next_bytes(4, soon(), None).unwrap(),
            RawRead::Bytes(b"abcd".to_vec())
        );
        assert_eq!(
            lines.next_bytes(4, soon(), None).unwrap(),
            RawRead::Bytes(b"ef".to_vec())
        );
        theirs.write_all(b"gh\nnext\n").unwrap();
        assert_eq!(
            lines.next_bytes(3, soon(), None).unwrap(),
            RawRead::Bytes(b"gh\n".to_vec())
        );
        assert_eq!(lines.next_line(soon()).unwrap(), b"next");
        assert_eq!(
            lines.next_bytes(0, soon(), None).unwrap(),
            RawRead::Bytes(Vec::new())
        );
    }

    #[test]
    fn raw_bytes_end_on_eof_on_the_deadline_or_on_the_watched_descriptor() {
        let (mut lines, _theirs) = reader(b"", true);
        assert_eq!(lines.next_bytes(8, soon(), None), Err(LineError::Eof));
        let (mut lines, _theirs) = reader(b"", false);
        let deadline = Instant::now() + Duration::from_millis(50);
        assert_eq!(lines.next_bytes(8, deadline, None), Err(LineError::Timeout));
        let (mut lines, _theirs) = reader(b"", false);
        let (watch, mut signal) = UnixStream::pair().unwrap();
        signal.write_all(b"x").unwrap();
        assert_eq!(
            lines.next_bytes(8, soon(), Some(watch.as_fd())),
            Ok(RawRead::Watched)
        );
    }

    #[test]
    fn the_bounds_are_the_documented_ones() {
        assert_eq!(PROTOCOL_MAJOR, 2);
        assert_eq!(LINE_MAX, 65536);
        assert_eq!(LINES_MAX, 16);
    }

    #[test]
    fn every_message_type_reads_back_as_written() {
        let client = [
            ClientMessage::Hello(ClientHello::current()),
            ClientMessage::Request(Request {
                verb: "install".into(),
                scope: "system".into(),
                targets: vec!["extra/vlc".into()],
                assumed: Assumed {
                    pacman_enabled: Some(true),
                },
                remove_mode: RemoveMode::default(),
            }),
            ClientMessage::KeyringConsent(HashAnswer { hash: "ab".into() }),
            ClientMessage::Confirm(HashAnswer { hash: "cd".into() }),
            ClientMessage::Cancel(NoFields {}),
        ];
        for message in client {
            let line = to_line(&message);
            assert_eq!(line.last(), Some(&b'\n'));
            assert_eq!(line.iter().filter(|&&b| b == b'\n').count(), 1);
            let back: ClientMessage = parse(&line[..line.len() - 1]).unwrap();
            assert_eq!(back, message);
        }
        let helper = [
            HelperMessage::Hello(HelperHello::current()),
            HelperMessage::Refused(Refusal {
                code: RefusalCode::Protocol,
                detail: Detail {
                    helper_protocol: Some(1),
                    app_protocol: Some(2),
                    reason: None,
                    ..Detail::default()
                },
            }),
            HelperMessage::Cancelled(NoFields {}),
            HelperMessage::Accepted(Accepted {
                id: "0123456789abcdef".parse().unwrap(),
            }),
            HelperMessage::Phase(PhaseMessage {
                phase: Phase::Downloading,
            }),
            HelperMessage::Line(RelayedLine {
                stream: LineStream::Stderr,
                text: "warning: x".into(),
            }),
            HelperMessage::Cancellable(Cancellable { value: true }),
            HelperMessage::KeyringOffer(KeyringOffer {
                id: "0123456789abcdef".parse().unwrap(),
                key: OfferedKey {
                    id: "C06086337C50773E".into(),
                    uid: None,
                },
                commands: vec![vec!["/usr/bin/pacman".into()]],
                package: OfferedPackage {
                    version: "20260909-1".into(),
                    sha256: "00".into(),
                },
            }),
            HelperMessage::KeyringRepairOffer(repair_offer()),
            HelperMessage::Outcome(Outcome {
                id: "0123456789abcdef".parse().unwrap(),
                verb: "install".into(),
                targets: vec!["tree".into()],
                plan: vec![PlanPackage {
                    repo: "extra".parse().unwrap(),
                    name: "tree".parse().unwrap(),
                    version: "2.3.2-1".into(),
                    action: Action::Upgrade,
                    third_party: Some("extra".parse().unwrap()),
                }],
                replacements: vec![PlanReplacement {
                    old: "man".parse().unwrap(),
                    new: "core/man-db".parse().unwrap(),
                }],
                removals: vec![PlanRemoval {
                    name: "man".parse().unwrap(),
                    version: "1.6-1".into(),
                }],
                download_bytes: 7,
                commit_argv: vec![vec!["/usr/bin/pacman".into()]],
            }),
            HelperMessage::Result(CommitResult {
                status: ResultStatus::DoneWithProblems,
                changed: vec!["tree".parse().unwrap()],
                pacnew: vec![PacnewPath::new("/etc/pacman.conf.pacnew").unwrap()],
                hook_failures: vec![3],
                store_updated: false,
            }),
        ];
        for message in helper {
            let line = to_line(&message);
            let back: HelperMessage = parse(&line[..line.len() - 1]).unwrap();
            assert_eq!(back, message);
        }
    }

    fn repair_offer() -> KeyringRepairOffer {
        KeyringRepairOffer {
            id: "0123456789abcdef".parse().unwrap(),
            key: OfferedKey {
                id: "3DA59F85B9821E2C".into(),
                uid: Some("Hyprnux <keys@hyprnux.org>".into()),
            },
            keyrings: vec![OfferedKeyring {
                name: KeyringName::Hyprnux,
                package: "hyprnux-keyring".into(),
                version: "20260101-1".into(),
                files: OfferedKeyFiles {
                    gpg: "aa".into(),
                    trusted: "bb".into(),
                    revoked: "cc".into(),
                },
                trusted: vec!["BF3FA18AE63F226028A83A2E3DA59F85B9821E2C".into()],
            }],
            commands: vec![vec!["/usr/bin/pacman-key".into(), "--populate".into()]],
        }
    }

    /// `keyring_repair_offer` is spelled as documented and closed: an
    /// unknown field, at the top or inside, or a key package outside the
    /// two refuses it.
    #[test]
    fn the_repair_offer_is_closed() {
        let line =
            String::from_utf8(to_line(&HelperMessage::KeyringRepairOffer(repair_offer()))).unwrap();
        assert_eq!(
            line,
            "{\"t\":\"keyring_repair_offer\",\"id\":\"0123456789abcdef\",\
             \"key\":{\"id\":\"3DA59F85B9821E2C\",\"uid\":\"Hyprnux <keys@hyprnux.org>\"},\
             \"keyrings\":[{\"name\":\"hyprnux\",\"package\":\"hyprnux-keyring\",\
             \"version\":\"20260101-1\",\"files\":{\"gpg\":\"aa\",\"trusted\":\"bb\",\
             \"revoked\":\"cc\"},\"trusted\":[\"BF3FA18AE63F226028A83A2E3DA59F85B9821E2C\"]}],\
             \"commands\":[[\"/usr/bin/pacman-key\",\"--populate\"]]}\n"
        );
        let body = &line[..line.len() - 1];
        for (from, to) in [
            ("\"commands\"", "\"x\":1,\"commands\""),
            ("\"revoked\":\"cc\"", "\"revoked\":\"cc\",\"x\":1"),
            ("\"trusted\":[", "\"x\":1,\"trusted\":["),
            ("\"name\":\"hyprnux\"", "\"name\":\"other\""),
            ("\"name\":\"hyprnux\"", "\"name\":\"Hyprnux\""),
        ] {
            let bad = body.replacen(from, to, 1);
            assert_ne!(bad, body);
            assert!(parse::<HelperMessage>(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(parse::<HelperMessage>(body.as_bytes()).is_ok());
    }

    #[test]
    fn the_wire_spellings_are_the_documented_ones() {
        assert_eq!(
            to_line(&ClientMessage::Hello(ClientHello::current())),
            b"{\"t\":\"hello\",\"protocol\":2}\n"
        );
        assert_eq!(
            to_line(&ClientMessage::Cancel(NoFields {})),
            b"{\"t\":\"cancel\"}\n"
        );
        let request: ClientMessage = parse(
            br#"{"t":"request","verb":"install","scope":"system","targets":["extra/vlc"],"assumed":{"sources.pacman.enabled":true}}"#,
        )
        .unwrap();
        assert!(matches!(request, ClientMessage::Request(_)));
        let hello =
            String::from_utf8(to_line(&HelperMessage::Hello(HelperHello::current()))).unwrap();
        assert_eq!(
            hello,
            format!(
                "{{\"t\":\"hello\",\"protocol\":2,\"helper\":\"{}\"}}\n",
                env!("CARGO_PKG_VERSION")
            )
        );
        assert_eq!(
            to_line(&HelperMessage::Refused(Refusal {
                code: RefusalCode::Request,
                detail: Detail {
                    reason: Some(Reason::LineTooLong),
                    ..Detail::default()
                },
            })),
            b"{\"t\":\"refused\",\"code\":\"request\",\"detail\":{\"reason\":\"line_too_long\"}}\n"
        );
        let spelled = |message: &HelperMessage| String::from_utf8(to_line(message)).unwrap();
        assert_eq!(
            spelled(&HelperMessage::Accepted(Accepted {
                id: "0123456789abcdef".parse().unwrap()
            })),
            "{\"t\":\"accepted\",\"id\":\"0123456789abcdef\"}\n"
        );
        for (phase, word) in [
            (Phase::Syncing, "syncing"),
            (Phase::Downloading, "downloading"),
            (Phase::Checking, "checking"),
            (Phase::Committing, "committing"),
            (Phase::Finishing, "finishing"),
        ] {
            assert_eq!(
                spelled(&HelperMessage::Phase(PhaseMessage { phase })),
                format!("{{\"t\":\"phase\",\"phase\":\"{word}\"}}\n")
            );
        }
        assert_eq!(
            spelled(&HelperMessage::Line(RelayedLine {
                stream: LineStream::Stdout,
                text: "a".into()
            })),
            "{\"t\":\"line\",\"stream\":\"stdout\",\"text\":\"a\"}\n"
        );
        assert_eq!(
            spelled(&HelperMessage::Cancellable(Cancellable { value: false })),
            "{\"t\":\"cancellable\",\"value\":false}\n"
        );
        let outcome = HelperMessage::Outcome(Outcome {
            id: "0123456789abcdef".parse().unwrap(),
            verb: "remove".into(),
            targets: vec!["tree".into()],
            plan: vec![PlanPackage {
                repo: "extra".parse().unwrap(),
                name: "vlc".parse().unwrap(),
                version: "3.0-1".into(),
                action: Action::Install,
                third_party: None,
            }],
            replacements: Vec::new(),
            removals: vec![PlanRemoval {
                name: "tree".parse().unwrap(),
                version: "2.3.2-1".into(),
            }],
            download_bytes: 0,
            commit_argv: vec![vec!["/usr/bin/pacman".into(), "-Rs".into()]],
        });
        assert_eq!(
            spelled(&outcome),
            "{\"t\":\"outcome\",\"id\":\"0123456789abcdef\",\"verb\":\"remove\",\
             \"targets\":[\"tree\"],\"plan\":[{\"repo\":\"extra\",\"name\":\"vlc\",\
             \"version\":\"3.0-1\",\"action\":\"install\",\"third_party\":null}],\
             \"replacements\":[],\
             \"removals\":[{\"name\":\"tree\",\"version\":\"2.3.2-1\"}],\
             \"download_bytes\":0,\"commit_argv\":[[\"/usr/bin/pacman\",\"-Rs\"]]}\n"
        );
        for (status, word) in [
            (ResultStatus::Done, "done"),
            (ResultStatus::DoneWithProblems, "done_with_problems"),
            (ResultStatus::Incomplete, "incomplete"),
        ] {
            assert_eq!(
                spelled(&HelperMessage::Result(CommitResult {
                    status,
                    changed: vec!["tree".parse().unwrap()],
                    pacnew: Vec::new(),
                    hook_failures: vec![2],
                    store_updated: true,
                })),
                format!(
                    "{{\"t\":\"result\",\"status\":\"{word}\",\"changed\":[\"tree\"],\
                     \"pacnew\":[],\"hook_failures\":[2],\"store_updated\":true}}\n"
                )
            );
        }
    }

    /// A `.pacnew` path is absolute, of plain parts in the closed set, and
    /// ends in `.pacnew`; a line carrying anything else is refused.
    #[test]
    fn a_pacnew_path_is_plain_and_absolute() {
        for good in ["/etc/pacman.conf.pacnew", "/etc/ssh/sshd_config.pacnew"] {
            assert_eq!(PacnewPath::new(good).unwrap().as_str(), good);
        }
        let long = format!("/{}.pacnew", "a".repeat(PACNEW_PATH_MAX));
        for bad in [
            "etc/x.pacnew",
            "/etc/x.pacsave",
            "/etc/../x.pacnew",
            "/etc/./x.pacnew",
            "/etc//x.pacnew",
            "/etc/a b.pacnew",
            "/etc/x\n.pacnew",
            "/etc/é.pacnew",
            long.as_str(),
        ] {
            assert_eq!(PacnewPath::new(bad), None, "{bad}");
        }
        assert!(parse::<HelperMessage>(
            br#"{"t":"result","status":"done","changed":[],"pacnew":["/etc/../x.pacnew"],"hook_failures":[],"store_updated":false}"#
        )
        .is_err());
        assert!(parse::<HelperMessage>(
            br#"{"t":"result","status":"done","changed":[],"pacnew":[],"hook_failures":[],"store_updated":false,"x":1}"#
        )
        .is_err());
    }

    /// The closed set of refusal codes, spelled as the design lists them.
    #[test]
    fn the_refusal_codes_are_the_closed_set() {
        let spelled: Vec<String> = RefusalCode::ALL
            .iter()
            .map(|code| {
                serde_json::to_value(code)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            spelled,
            [
                "protocol",
                "request",
                "scope",
                "policy",
                "locks_unusable",
                "protected",
                "locked",
                "question",
                "key",
                "keyring_fallback",
                "keyring_changed",
                "keyring_uncertain",
                "keyring_files",
                "hash",
                "timeout",
                "unsafe_install",
                "changed",
                "build_check",
                "failed",
            ]
        );
        for code in RefusalCode::ALL {
            let text = serde_json::to_string(&code).unwrap();
            assert_eq!(serde_json::from_str::<RefusalCode>(&text).unwrap(), code);
        }
        assert!(serde_json::from_str::<RefusalCode>("\"other\"").is_err());
    }

    /// An unknown field, at the top or inside, a missing one, a value of
    /// another JSON type, an unknown message type, and anything that is not
    /// exactly one JSON object refuse the line.
    #[test]
    fn a_line_off_the_protocol_is_refused() {
        let refused: &[&[u8]] = &[
            br#"{"t":"hello","protocol":1,"extra":true}"#,
            br#"{"t":"hello","protocol":"1"}"#,
            br#"{"t":"hello","protocol":1.0}"#,
            br#"{"t":"hello","protocol":-1}"#,
            br#"{"t":"hello","protocol":4294967296}"#,
            br#"{"t":"hello"}"#,
            br#"{"protocol":1}"#,
            br#"{"t":"Hello","protocol":1}"#,
            br#"{"t":"goodbye"}"#,
            br#"{"t":1}"#,
            br#"{"t":"cancel","now":true}"#,
            br#"{"t":"confirm","hash":"ab","again":1}"#,
            br#"{"t":"confirm","hash":7}"#,
            br#"{"t":"request","verb":"install","scope":"system","targets":["a"],"assumed":{},"x":1}"#,
            br#"{"t":"request","verb":"install","scope":"system","targets":["a"],"assumed":{"sources.aur.enabled":true}}"#,
            br#"{"t":"request","verb":"install","scope":"system","targets":"a","assumed":{}}"#,
            br#"{"t":"request","verb":"install","scope":"system","targets":[1],"assumed":{}}"#,
            br#"{"t":"request","verb":"install","scope":"system","targets":[],"assumed":{"sources.pacman.enabled":"yes"}}"#,
            br#"{"t":"request","verb":"install","scope":"system","targets":[]}"#,
            br#"{"t":"request","verb":["install"],"scope":"system","targets":[],"assumed":{}}"#,
            br#"{"t":"hello","protocol":1,"protocol":1}"#,
            br#"{"t":"hello","protocol":1} {"t":"cancel"}"#,
            br#"[{"t":"hello","protocol":1}]"#,
            br#""hello""#,
            b"",
            b"{\"t\":\"hello\",\"protocol\":1}\0",
            b"\xff",
        ];
        for line in refused {
            assert!(
                parse::<ClientMessage>(line).is_err(),
                "{}",
                String::from_utf8_lossy(line)
            );
        }
        assert!(parse::<HelperMessage>(br#"{"t":"cancelled","why":"x"}"#).is_err());
        assert!(parse::<HelperMessage>(
            br#"{"t":"refused","code":"request","detail":{"text":"raw"}}"#
        )
        .is_err());
    }

    #[test]
    fn lines_come_one_at_a_time_without_their_newline() {
        let (mut lines, _theirs) = reader(b"one\ntwo\n\nthree", true);
        assert_eq!(lines.next_line(soon()).unwrap(), b"one");
        assert_eq!(lines.next_line(soon()).unwrap(), b"two");
        assert_eq!(lines.next_line(soon()).unwrap(), b"");
        // A partial line at the end is no line.
        assert_eq!(lines.next_line(soon()), Err(LineError::Eof));
    }

    #[test]
    fn a_line_of_the_maximum_length_passes_and_one_byte_more_is_refused() {
        let mut exact = vec![b'a'; LINE_MAX];
        exact.push(b'\n');
        let (mut lines, _theirs) = reader(&exact, true);
        assert_eq!(lines.next_line(soon()).unwrap().len(), LINE_MAX);

        let mut long = vec![b'a'; LINE_MAX + 1];
        long.push(b'\n');
        let (mut lines, _theirs) = reader(&long, true);
        assert_eq!(lines.next_line(soon()), Err(LineError::TooLong));
    }

    /// A line with no end is refused once it is too long, without waiting
    /// for more and without buffering past one line.
    #[test]
    fn an_endless_line_is_refused_without_waiting_for_its_end() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let writer = std::thread::spawn(move || {
            // More than a line, never a newline, never closed until read.
            let _ = theirs.write_all(&vec![b'a'; 3 * LINE_MAX]);
            theirs
        });
        let mut lines = LineReader::new(ours);
        assert_eq!(lines.next_line(soon()), Err(LineError::TooLong));
        assert!(lines.buf.len() <= LINE_MAX + 1);
        drop(lines);
        drop(writer.join().unwrap());
    }

    #[test]
    fn the_seventeenth_line_is_refused_unread() {
        let many: Vec<u8> = (0..LINES_MAX + 1)
            .flat_map(|i| format!("{i}\n").into_bytes())
            .collect();
        let (mut lines, _theirs) = reader(&many, true);
        for i in 0..LINES_MAX {
            assert_eq!(lines.next_line(soon()).unwrap(), i.to_string().as_bytes());
        }
        assert_eq!(lines.next_line(soon()), Err(LineError::TooMany));
        assert_eq!(lines.next_line(soon()), Err(LineError::TooMany));
    }

    #[test]
    fn nothing_before_the_deadline_is_a_timeout() {
        let (mut lines, _theirs) = reader(b"no newline yet", false);
        let start = Instant::now();
        assert_eq!(
            lines.next_line(start + Duration::from_millis(50)),
            Err(LineError::Timeout)
        );
        assert!(start.elapsed() >= Duration::from_millis(50));
        // A deadline already gone does not wait at all.
        assert_eq!(
            lines.next_line(Instant::now() - Duration::from_millis(1)),
            Err(LineError::Timeout)
        );
    }

    /// While a line is awaited, the watched descriptor wins as soon as it is
    /// readable, and a line already buffered comes before it.
    #[test]
    fn the_watched_descriptor_ends_the_wait_for_a_line() {
        let (mut lines, mut theirs) = reader(b"", false);
        let (watch, mut poke) = UnixStream::pair().unwrap();
        poke.write_all(b"x").unwrap();
        assert_eq!(
            lines.next_line_or(soon(), watch.as_fd()),
            Ok(Waited::Watched)
        );
        theirs.write_all(b"{\"t\":\"cancel\"}\n{\"t\":").unwrap();
        // Both are readable: the watched one is reported first.
        assert_eq!(
            lines.next_line_or(soon(), watch.as_fd()),
            Ok(Waited::Watched)
        );
        let (quiet, _keep) = UnixStream::pair().unwrap();
        assert_eq!(
            lines.next_line_or(soon(), quiet.as_fd()),
            Ok(Waited::Line(b"{\"t\":\"cancel\"}".to_vec()))
        );
        // The half line stays buffered; nothing more comes before the
        // deadline.
        assert_eq!(
            lines.next_line_or(Instant::now() + Duration::from_millis(20), quiet.as_fd()),
            Err(LineError::Timeout)
        );
        theirs.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(
            lines.next_line_or(soon(), quiet.as_fd()),
            Err(LineError::Eof)
        );
    }

    /// `read_ready` reads once and gives the line it completed; `pending`
    /// never reads.
    #[test]
    fn a_ready_read_gives_the_line_it_completed() {
        let (mut lines, mut theirs) = reader(b"{\"t\":", false);
        assert_eq!(lines.pending(), Ok(None));
        assert_eq!(lines.read_ready(), Ok(None));
        theirs.write_all(b"\"cancel\"}\nnext\n").unwrap();
        assert_eq!(lines.read_ready(), Ok(Some(b"{\"t\":\"cancel\"}".to_vec())));
        assert_eq!(lines.pending(), Ok(Some(b"next".to_vec())));
        assert_eq!(lines.pending(), Ok(None));
        drop(theirs);
        assert_eq!(lines.read_ready(), Err(LineError::Eof));
    }

    /// Bytes that arrive in pieces make one line, within one deadline.
    #[test]
    fn a_line_written_in_pieces_is_one_line() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let writer = std::thread::spawn(move || {
            for piece in [&b"{\"t\":"[..], b"\"cancel\"", b"}\n"] {
                theirs.write_all(piece).unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
            theirs
        });
        let mut lines = LineReader::new(ours);
        let line = lines.next_line(soon()).unwrap();
        assert_eq!(
            parse::<ClientMessage>(&line).unwrap(),
            ClientMessage::Cancel(NoFields {})
        );
        drop(writer.join().unwrap());
    }
}
