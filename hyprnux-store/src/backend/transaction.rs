//! A plan, as the value a person reviews and the planner executes.
//!
//! A backend only plans: it returns a [`Transaction`] and changes nothing.
//! Its [`steps`](Transaction::steps) are typed commands, never a shell
//! string: each [`StepCommand`] variant wraps one of the typed argv builders,
//! so the program, the argv and whether root runs it all follow from the
//! value. Advanced shows the command from that same value.

use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use sha2::{Digest, Sha256};

use super::pacman::argv::PACMAN;
use super::pacman::helper_run::HelperRun;
use super::stamp::FileStamp;
use crate::ident::{PackageName, RepoName, SourceId};

/// The state a plan was computed from: a sha256 over a backend's inputs, in
/// order, each file by its path and its [`FileStamp`] (identity, size,
/// modification and change times). A database replaced by rename or
/// rewritten in place changes it, even with the same size and modification
/// time. Equal fingerprints mean the plan saw the same files; the planner
/// refuses to run a plan whose fingerprint is no longer the backend's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DbFingerprint([u8; 32]);

/// One input a fingerprint covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FingerprintInput {
    /// A file, as it is on disk.
    File { path: PathBuf, stamp: FileStamp },
    /// Bytes the backend hashes itself: a small input's contents, or a state
    /// held in memory.
    Contents(Vec<u8>),
}

impl FingerprintInput {
    /// The file at `path`, stamped now (see [`FileStamp::open`]).
    pub fn file(path: PathBuf) -> io::Result<Self> {
        let stamp = FileStamp::open(&path)?;
        Ok(Self::File { path, stamp })
    }
}

impl DbFingerprint {
    /// The hash of `inputs`, in their order (a backend lists them in a fixed
    /// order). Each input is tagged with its kind and each variable part is
    /// length-prefixed, so no two lists hash alike by moving bytes between
    /// fields.
    pub fn of<'a>(inputs: impl IntoIterator<Item = &'a FingerprintInput>) -> Self {
        let mut hash = Sha256::new();
        for input in inputs {
            match input {
                FingerprintInput::File { path, stamp } => {
                    let path = path.as_os_str().as_bytes();
                    hash.update([0]);
                    hash.update((path.len() as u64).to_le_bytes());
                    hash.update(path);
                    hash.update(stamp.to_bytes());
                }
                FingerprintInput::Contents(bytes) => {
                    hash.update([1]);
                    hash.update((bytes.len() as u64).to_le_bytes());
                    hash.update(bytes);
                }
            }
        }
        Self(hash.finalize().into())
    }

    /// The first 8 bytes in lowercase hex: enough to tell two states apart
    /// in a report, and nothing of the inputs can be read back from it.
    pub fn short_hex(&self) -> String {
        crate::hex::hex(&self.0[..8])
    }

    /// All 32 bytes in lowercase hex: the plan's state as the journal keeps
    /// it, to compare with another record of the same state.
    pub fn to_hex(self) -> String {
        crate::hex::hex(&self.0)
    }
}

/// What a plan does, for review. Built by a backend's planning call.
///
/// Read-only outside `crate::backend`: only a backend makes one, and no
/// field can change after it did, so the plan [`confirm`](crate::planner::confirm)
/// checks and runs is the plan the person reviewed, changes and steps alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    source: SourceId,
    fingerprint: DbFingerprint,
    changes: Vec<PackageChange>,
    replacements: Vec<Replacement>,
    warnings: Vec<Warning>,
    steps: Vec<Step>,
    /// How much more (or, below zero, less) the disk holds once it ran,
    /// when the source knows every size: display only, so
    /// [`same_plan`](Self::same_plan) leaves it out.
    installed_delta: Option<i64>,
}

impl Transaction {
    /// `fingerprint` is the one taken before the plan read its inputs (see
    /// [`Backend::fingerprint`](super::traits::Backend::fingerprint)).
    pub(in crate::backend) fn new(
        source: SourceId,
        fingerprint: DbFingerprint,
        changes: Vec<PackageChange>,
        replacements: Vec<Replacement>,
        warnings: Vec<Warning>,
        steps: Vec<Step>,
    ) -> Self {
        Self {
            source,
            fingerprint,
            changes,
            replacements,
            warnings,
            steps,
            installed_delta: None,
        }
    }

    /// `plans` run one after the other, as one plan of `source` whose
    /// `fingerprint` was taken before any of them read its inputs. Each
    /// plan's sizes are dropped: none is said unless every one is known.
    #[cfg(feature = "net")]
    pub(in crate::backend) fn joined(
        source: SourceId,
        fingerprint: DbFingerprint,
        plans: Vec<Transaction>,
    ) -> Self {
        let mut joined = Self::new(
            source,
            fingerprint,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        for plan in plans {
            joined.changes.extend(plan.changes);
            joined.replacements.extend(plan.replacements);
            joined.warnings.extend(plan.warnings);
            joined.steps.extend(plan.steps);
        }
        joined
    }

    /// The plan with its [`installed_delta`](Self::installed_delta).
    pub(in crate::backend) fn with_installed_delta(mut self, delta: Option<i64>) -> Self {
        self.installed_delta = delta;
        self
    }

    /// How much more the disk holds once the plan ran (less, below zero),
    /// when the source said every size.
    pub fn installed_delta(&self) -> Option<i64> {
        self.installed_delta
    }

    pub fn source(&self) -> SourceId {
        self.source
    }

    /// The state the plan came from; see [`DbFingerprint`].
    pub fn fingerprint(&self) -> DbFingerprint {
        self.fingerprint
    }

    /// Every package added, upgraded or removed.
    pub fn changes(&self) -> &[PackageChange] {
        &self.changes
    }

    /// A package that takes another's place (pacman's `replaces`).
    pub fn replacements(&self) -> &[Replacement] {
        &self.replacements
    }

    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// What runs, in order. A plan with no step has nothing to do.
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Whether running it would change nothing (everything up to date).
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Whether `other` is the plan this one is: what a queued click may
    /// run without a second review. The comparison is strict: the same
    /// source and the same changes, replacements and warnings, in any order
    /// (a backend need not list them alike twice), and the same steps in the
    /// same order, each with the same commands, the lines of
    /// [`details`](Step::details) included. Only the fingerprint is left
    /// out: a plan read again after another action changed the databases
    /// has another one, and that is the point. So is the installed delta,
    /// which the changes and the databases give.
    pub fn same_plan(&self, other: &Self) -> bool {
        self.source == other.source
            && same_items(&self.changes, &other.changes)
            && same_items(&self.replacements, &other.replacements)
            && same_items(&self.warnings, &other.warnings)
            && self.steps.len() == other.steps.len()
            && self
                .steps
                .iter()
                .zip(&other.steps)
                .all(|(a, b)| a == b && a.details() == b.details())
    }

    /// Bytes still to download, when every change knows its size. Sizes
    /// come from untrusted databases: a total past `u64` is unknown, never
    /// wrapped.
    pub fn download_bytes(&self) -> Option<u64> {
        self.changes.iter().try_fold(0u64, |total, change| {
            total.checked_add(change.download_bytes?)
        })
    }
}

/// Whether two lists hold the same items the same number of times, in any
/// order. Quadratic, for a plan's few hundred changes at most.
fn same_items<T: PartialEq>(a: &[T], b: &[T]) -> bool {
    let mut unmatched: Vec<&T> = b.iter().collect();
    a.len() == b.len()
        && a.iter().all(|item| {
            unmatched
                .iter()
                .position(|other| *other == item)
                .map(|at| unmatched.swap_remove(at))
                .is_some()
        })
}

/// One package in a [`Transaction`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageChange {
    pub name: PackageName,
    pub action: ChangeAction,
    /// The dependency this package was picked to provide, when the manager
    /// chose a provider (`pipewire-jack` for `jack`).
    pub provides_for: Option<PackageName>,
    /// `None` when the source does not say.
    pub download_bytes: Option<u64>,
    pub installed_bytes: Option<u64>,
    /// The repository the package comes from, when the source has
    /// repositories and its plan said which (pacman's `%r`): what the root
    /// helper's `outcome` is compared with.
    pub origin: Option<RepoName>,
}

/// What happens to a package; versions are the source's strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeAction {
    Add { version: String },
    Upgrade { from: String, to: String },
    Remove { version: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    pub old: PackageName,
    pub new: PackageName,
}

/// Something the review must show before the click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// The change takes effect after a restart (a kernel, `systemd`).
    RestartNeeded,
    /// An app asks for more access than before (Flatpak permissions).
    NewPermissions(PackageName),
    /// A package the system needs is touched; the root helper checks it
    /// again.
    ProtectedPackage(PackageName),
}

/// Who runs a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Privilege {
    /// The user, as the store itself.
    User,
    /// Root, through the helper.
    Root,
}

/// One command of a [`Transaction`]. Only a backend builds one, so outside
/// `crate::backend` a step exists only inside a plan, and only
/// [`execute`](crate::planner::execute) with a confirmed plan hands one to a
/// runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    command: StepCommand,
}

/// The typed commands a step can be. A new kind of step is a new variant
/// around a typed builder, never a string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepCommand {
    /// One run of the root helper for a pacman install or upgrade, or a
    /// removal: shown as the `-Syu` (or `-Rs`) a person could copy, and run
    /// as the helper's commands, which [`Step::details`] lists (for an
    /// install the keyring pre-step's two when it was planned, the download
    /// step, the commit; for a removal its `-Rsp` and its commit), with the
    /// `outcome` the helper must announce for it.
    PacmanHelper(HelperRun),
    /// The in-memory backend's step (debug and test builds only).
    #[cfg(any(test, debug_assertions))]
    Sim(super::sim::SimStep),
    /// One Flatpak run as the person ([`FlatpakStep`]): no helper, no
    /// password. An install is shown as the one command a person could type,
    /// and runs as two ([`Step::details`]: the download, then the
    /// deployment).
    #[cfg(feature = "net")]
    Flatpak(FlatpakStep),
}

/// A Flatpak run of a plan, with what its review shows of the app's
/// permissions. Built by the Flatpak backend only ([`flatpak_step`]).
#[cfg(feature = "net")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatpakStep {
    pub(in crate::backend) run: crate::flatpak_argv::FlatpakArgv,
    /// The permissions of the commit the run is pinned to, when it installs
    /// or updates an app.
    pub(in crate::backend) permissions: Option<super::flatpak::PermissionSummary>,
    /// The update asks for more than the installed app had.
    pub(in crate::backend) permissions_added: bool,
}

#[cfg(feature = "net")]
impl FlatpakStep {
    /// The run, held to its shape again when it starts.
    pub fn run(&self) -> &crate::flatpak_argv::FlatpakArgv {
        &self.run
    }

    pub fn permissions(&self) -> Option<&super::flatpak::PermissionSummary> {
        self.permissions.as_ref()
    }

    pub fn permissions_added(&self) -> bool {
        self.permissions_added
    }

    /// Each command that runs for it, in order. An install is two runs, the
    /// download alone and the deployment alone, in its own installation
    /// (the command a person could type for it, [`Step::display_for_reading`],
    /// is never one run: Flatpak takes no commit to install). Any other run
    /// is one command.
    fn details(&self) -> Vec<String> {
        match self.run.install_runs() {
            Some(runs) => runs.iter().map(|run| run.argv().join(" ")).collect(),
            None => vec![self.run.argv().join(" ")],
        }
    }
}

#[cfg(all(test, feature = "net"))]
impl FlatpakStep {
    /// A step of `run` outside a plan, for a runner's tests.
    pub(crate) fn for_runner_tests(run: crate::flatpak_argv::FlatpakArgv) -> Self {
        Self {
            run,
            permissions: None,
            permissions_added: false,
        }
    }
}

/// A plan of one Flatpak install, with the permissions its step shows, for
/// a review's tests: a step as the person, and no password.
#[cfg(all(test, feature = "net"))]
pub(crate) fn flatpak_plan_for_tests(
    permissions: Option<super::flatpak::PermissionSummary>,
    added: bool,
) -> Transaction {
    let step = flatpak_step(FlatpakStep {
        run: crate::flatpak_argv::FlatpakArgv::Install {
            origin: "flathub".parse().expect("a remote name"),
            reference: "app/org.mozilla.firefox/x86_64/stable"
                .parse()
                .expect("a Flatpak ref"),
            commit: "a".repeat(64).parse().expect("a commit"),
        },
        permissions,
        permissions_added: added,
    });
    Transaction::new(
        SourceId::Flatpak,
        DbFingerprint::of(&Vec::<FingerprintInput>::new()),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![step],
    )
}

/// The same plan with its install for everyone: the system
/// installation's run, from the system's Flathub.
#[cfg(all(test, feature = "net"))]
pub(crate) fn flatpak_everyone_plan_for_tests(
    permissions: Option<super::flatpak::PermissionSummary>,
) -> Transaction {
    let step = flatpak_step(FlatpakStep {
        run: crate::flatpak_argv::FlatpakArgv::Install {
            origin: "flathub".parse().expect("a remote name"),
            reference: "app/org.mozilla.firefox/x86_64/stable"
                .parse()
                .expect("a Flatpak ref"),
            commit: "a".repeat(64).parse().expect("a commit"),
        }
        .in_scope(crate::ident::FlatpakInstallation::System)
        .expect("an install has a run for everyone"),
        permissions,
        permissions_added: false,
    });
    Transaction::new(
        SourceId::Flatpak,
        DbFingerprint::of(&Vec::<FingerprintInput>::new()),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![step],
    )
}

/// A plan of the removal of Firefox in `installation`: the
/// person's, or the system's for everyone. For the tests of an action that
/// is retried.
#[cfg(all(test, feature = "net"))]
pub(crate) fn flatpak_removal_plan_for_tests(
    installation: crate::ident::FlatpakInstallation,
) -> Transaction {
    let step = flatpak_step(FlatpakStep {
        run: crate::flatpak_argv::FlatpakArgv::Uninstall {
            reference: "app/org.mozilla.firefox/x86_64/stable"
                .parse()
                .expect("a Flatpak ref"),
        }
        .in_scope(installation)
        .expect("a removal has a run in either installation"),
        permissions: None,
        permissions_added: false,
    });
    Transaction::new(
        SourceId::Flatpak,
        DbFingerprint::of(&Vec::<FingerprintInput>::new()),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![step],
    )
}

/// The step of a Flatpak run: the only way to one.
#[cfg(feature = "net")]
pub(in crate::backend) fn flatpak_step(step: FlatpakStep) -> Step {
    Step::new(StepCommand::Flatpak(step))
}

impl Step {
    pub(in crate::backend) fn new(command: StepCommand) -> Self {
        Self { command }
    }

    /// A step of `command` outside a plan, for a runner's tests.
    #[cfg(test)]
    pub(crate) fn for_runner_tests(command: StepCommand) -> Self {
        Self::new(command)
    }

    pub fn command(&self) -> &StepCommand {
        &self.command
    }

    /// The Flatpak run it is, if it is one.
    #[cfg(feature = "net")]
    pub fn flatpak(&self) -> Option<&FlatpakStep> {
        match &self.command {
            StepCommand::Flatpak(step) => Some(step),
            _ => None,
        }
    }

    /// The root helper run it is, if it is one. A release build has no other
    /// kind of step, so this always answers there; the match names every
    /// variant, and a new one must say what it is here.
    pub fn helper_run(&self) -> Option<&HelperRun> {
        match &self.command {
            StepCommand::PacmanHelper(run) => Some(run),
            #[cfg(any(test, debug_assertions))]
            StepCommand::Sim(_) => None,
            #[cfg(feature = "net")]
            StepCommand::Flatpak(_) => None,
        }
    }

    /// Who runs it: a property of the command, never set beside it.
    pub fn privilege(&self) -> Privilege {
        match &self.command {
            StepCommand::PacmanHelper(_) => Privilege::Root,
            #[cfg(any(test, debug_assertions))]
            StepCommand::Sim(step) => step.privilege,
            #[cfg(feature = "net")]
            StepCommand::Flatpak(_) => Privilege::User,
        }
    }

    /// The absolute path of the program it runs (every command of a helper
    /// run is pacman; a Flatpak install or update starts `systemd-inhibit`,
    /// which starts Flatpak).
    pub fn program(&self) -> &'static str {
        match &self.command {
            StepCommand::PacmanHelper(_) => PACMAN,
            #[cfg(any(test, debug_assertions))]
            StepCommand::Sim(_) => super::sim::SIM_PROGRAM,
            #[cfg(feature = "net")]
            StepCommand::Flatpak(step) => step.run.program().path(),
        }
    }

    /// The command as Advanced shows it and a person could copy it. A
    /// Flatpak install is the exception to "what runs": Flatpak takes no
    /// commit to install, so this line is never started and
    /// [`details`](Self::details) holds the two runs that are.
    pub fn display_for_reading(&self) -> String {
        match &self.command {
            StepCommand::PacmanHelper(run) => run.argv().display_for_reading(),
            #[cfg(any(test, debug_assertions))]
            StepCommand::Sim(step) => step.display_for_reading(),
            #[cfg(feature = "net")]
            StepCommand::Flatpak(step) => step.run.argv().join(" "),
        }
    }

    /// Each command that runs for it, in order, from the argv the runner
    /// gets: what Details lists under [`display_for_reading`](Self::display_for_reading).
    /// A plan's download step names the helper's folder with a word for the
    /// id it has not picked yet ([`HelperStep::display_for_reading`](super::pacman::helper_run::HelperStep::display_for_reading)).
    pub fn details(&self) -> Vec<String> {
        match &self.command {
            StepCommand::PacmanHelper(run) => run
                .steps()
                .iter()
                .map(|step| step.display_for_reading())
                .collect(),
            #[cfg(any(test, debug_assertions))]
            StepCommand::Sim(step) => vec![step.display_for_reading()],
            #[cfg(feature = "net")]
            StepCommand::Flatpak(step) => step.details(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    use super::*;
    use crate::backend::pacman::argv::SyncInstall;
    use crate::backend::pacman::index::InstallTarget;
    use crate::helper::third_party::ThirdParty;
    use crate::test_support::keyring;
    use crate::test_support::{rewrite_in_place, write_with_time, Scratch};

    fn contents(bytes: &[u8]) -> FingerprintInput {
        FingerprintInput::Contents(bytes.to_vec())
    }

    fn of_file(path: &Path) -> DbFingerprint {
        DbFingerprint::of(&[FingerprintInput::file(path.to_path_buf()).unwrap()])
    }

    #[test]
    fn a_fingerprint_reads_as_its_first_eight_bytes_in_hex() {
        let mut bytes = [0u8; 32];
        bytes[..8].copy_from_slice(&[0x00, 0x01, 0x0a, 0xff, 0x10, 0x20, 0xab, 0xcd]);
        bytes[8] = 0xee;
        assert_eq!(DbFingerprint(bytes).short_hex(), "00010aff1020abcd");
    }

    #[test]
    fn a_fingerprint_changes_with_any_input() {
        let base = [contents(b"core"), contents(b"extra")];
        let same = DbFingerprint::of(&base);
        assert_eq!(same, DbFingerprint::of(&base.clone()));
        for changed in [
            [contents(b"core"), contents(b"extrb")],
            [contents(b"extra"), contents(b"core")],
            // Bytes moved from one input to the next.
            [contents(b"cor"), contents(b"eextra")],
        ] {
            assert_ne!(DbFingerprint::of(&changed), same);
        }
        assert_ne!(DbFingerprint::of(&base[..1]), same);

        let scratch = Scratch::new("fingerprint-paths");
        let path = scratch.path().join("core.db");
        fs::write(&path, b"core").unwrap();
        let file = FingerprintInput::file(path.clone()).unwrap();
        let FingerprintInput::File { stamp, .. } = file.clone() else {
            unreachable!()
        };
        // The same stamp under another path, and a file against bytes.
        let moved = FingerprintInput::File {
            path: scratch.path().join("core.dc"),
            stamp,
        };
        assert_ne!(
            DbFingerprint::of(&[moved]),
            DbFingerprint::of(std::slice::from_ref(&file))
        );
        assert_ne!(
            DbFingerprint::of(&[file]),
            DbFingerprint::of(&[contents(b"core")])
        );
        assert!(FingerprintInput::file(scratch.path().join("missing.db")).is_err());
    }

    /// A refresh lands by rename: a new inode, with the mirror's time and,
    /// here, the same size.
    #[test]
    fn a_file_replaced_with_the_same_size_and_time_changes_the_fingerprint() {
        let scratch = Scratch::new("fingerprint-rename");
        let path = scratch.path().join("core.db");
        write_with_time(&path, b"old databas", 1_790_000_000, 5);
        let before = of_file(&path);
        let old = fs::metadata(&path).unwrap();
        let next = scratch.path().join("core.db.part");
        write_with_time(&next, b"new databas", 1_790_000_000, 5);
        fs::rename(&next, &path).unwrap();
        let new = fs::metadata(&path).unwrap();
        assert_ne!(new.ino(), old.ino());
        assert_eq!(new.len(), old.len());
        assert_eq!(new.modified().unwrap(), old.modified().unwrap());
        assert_ne!(of_file(&path), before);
    }

    /// Same inode, same size, same time: only the change time tells.
    #[test]
    fn a_file_rewritten_in_place_with_its_old_time_changes_the_fingerprint() {
        let scratch = Scratch::new("fingerprint-ctime");
        let path = scratch.path().join("core.db");
        write_with_time(&path, b"old databas", 1_790_000_000, 5);
        let before = of_file(&path);
        let old = fs::metadata(&path).unwrap();
        rewrite_in_place(&path, b"new databas", 1_790_000_000, 5);
        let new = fs::metadata(&path).unwrap();
        assert_eq!(new.ino(), old.ino());
        assert_eq!(new.len(), old.len());
        assert_eq!(new.modified().unwrap(), old.modified().unwrap());
        assert_ne!(of_file(&path), before);
    }

    fn helper_step(run: HelperRun) -> Step {
        Step::new(StepCommand::PacmanHelper(run))
    }

    /// The plan of `install`, with no change.
    fn planned(install: SyncInstall) -> HelperRun {
        HelperRun::new(install, &[], &ThirdParty::default()).unwrap()
    }

    fn vlc() -> SyncInstall {
        SyncInstall::new(vec![InstallTarget::pinned_for_test(
            "extra/vlc".parse().unwrap(),
        )])
    }

    #[test]
    fn a_pacman_step_runs_as_root_and_lists_each_helper_command_in_order() {
        let step = helper_step(planned(vlc()));
        assert_eq!(step.privilege(), Privilege::Root);
        assert_eq!(step.program(), "/usr/bin/pacman");
        assert_eq!(
            step.display_for_reading(),
            "/usr/bin/pacman -Syu --needed -- extra/vlc"
        );
        assert_eq!(
            step.details(),
            [
                "/usr/bin/pacman --dbpath '/run/hyprnux-store/<id>/db' \
                 -Syuw --needed --noconfirm --ask 64 -- extra/vlc",
                "/usr/bin/pacman --noprogressbar -Su --needed -- extra/vlc",
            ]
        );
        // Once the helper accepted it, its folder.
        assert_eq!(
            helper_step(planned(vlc()).accepted(keyring::id())).details()[0],
            "/usr/bin/pacman --dbpath /run/hyprnux-store/00112233445566778899aabbccddeeff/db \
             -Syuw --needed --noconfirm --ask 64 -- extra/vlc"
        );
    }

    #[test]
    fn the_keyring_pre_step_is_listed_first_only_when_planned() {
        let run = planned(vlc())
            .accepted(keyring::id())
            .with_keyring(keyring::planned())
            .unwrap();
        let step = helper_step(run.clone());
        assert_eq!(
            step.details(),
            [
                "/usr/bin/pacman --dbpath /run/hyprnux-store/00112233445566778899aabbccddeeff/db \
                 --cachedir /run/hyprnux-store/00112233445566778899aabbccddeeff/cache \
                 -Sw --noconfirm --ask 64 -- core/archlinux-keyring",
                "/usr/bin/pacman --noprogressbar -U -- \
                 /run/hyprnux-store/00112233445566778899aabbccddeeff/cache/\
                 archlinux-keyring-20260909-1-any.pkg.tar.zst",
                "/usr/bin/pacman --dbpath /run/hyprnux-store/00112233445566778899aabbccddeeff/db \
                 -Syuw --needed --noconfirm --ask 64 -- extra/vlc",
                "/usr/bin/pacman --noprogressbar -Su --needed -- extra/vlc",
            ]
        );
        // The main command is the same with or without the pre-step.
        assert_eq!(
            step.display_for_reading(),
            helper_step(planned(vlc())).display_for_reading()
        );
        // Each line is the runner's argv, and runs the step's program.
        for (line, command) in step.details().iter().zip(run.steps()) {
            let argv = command.argv().unwrap();
            assert_eq!(*line, argv.display_for_reading());
            assert_eq!(argv.program(), step.program());
        }
    }

    #[test]
    fn the_download_size_is_known_only_when_every_change_knows_it() {
        let change = |bytes| PackageChange {
            name: "vlc".parse().unwrap(),
            action: ChangeAction::Add {
                version: "3.0.21-8".into(),
            },
            provides_for: None,
            download_bytes: bytes,
            installed_bytes: None,
            origin: None,
        };
        let plan = |changes| {
            Transaction::new(
                SourceId::Pacman,
                DbFingerprint::of(&[]),
                changes,
                vec![],
                vec![],
                vec![],
            )
        };
        let known = plan(vec![change(Some(3)), change(Some(4))]);
        assert!(known.is_empty());
        assert_eq!(known.download_bytes(), Some(7));
        assert_eq!(
            plan(vec![change(Some(3)), change(None)]).download_bytes(),
            None
        );
        assert_eq!(plan(vec![]).download_bytes(), Some(0));
    }

    #[test]
    fn a_plan_reads_back_what_its_backend_put_in() {
        let replacement = Replacement {
            old: "jack2".parse().unwrap(),
            new: "pipewire-jack".parse().unwrap(),
        };
        let step = helper_step(planned(SyncInstall::new(vec![
            InstallTarget::pinned_for_test("extra/pipewire-jack".parse().unwrap()),
        ])));
        let fingerprint = DbFingerprint::of(&[contents(b"extra")]);
        let plan = Transaction::new(
            SourceId::Pacman,
            fingerprint,
            vec![],
            vec![replacement.clone()],
            vec![Warning::RestartNeeded],
            vec![step.clone()],
        );
        assert_eq!(plan.source(), SourceId::Pacman);
        assert_eq!(plan.fingerprint(), fingerprint);
        assert_eq!(plan.replacements(), &[replacement]);
        assert_eq!(plan.warnings(), &[Warning::RestartNeeded]);
        assert_eq!(plan.steps(), &[step]);
        assert!(!plan.is_empty());
    }

    fn change(name: &str, action: ChangeAction) -> PackageChange {
        PackageChange {
            name: name.parse().unwrap(),
            action,
            provides_for: None,
            download_bytes: Some(10),
            installed_bytes: Some(20),
            origin: Some("extra".parse().unwrap()),
        }
    }

    fn vlc_step() -> Step {
        helper_step(planned(vlc()))
    }

    fn gimp_step() -> Step {
        helper_step(planned(SyncInstall::new(vec![
            InstallTarget::pinned_for_test("extra/gimp".parse().unwrap()),
        ])))
    }

    /// A plan with something in every field.
    fn reviewed() -> Transaction {
        Transaction::new(
            SourceId::Pacman,
            DbFingerprint::of(&[contents(b"extra")]),
            vec![
                change(
                    "vlc",
                    ChangeAction::Add {
                        version: "3.0.21-8".into(),
                    },
                ),
                change(
                    "gimp",
                    ChangeAction::Upgrade {
                        from: "3.0.4-1".into(),
                        to: "3.0.4-2".into(),
                    },
                ),
            ],
            vec![Replacement {
                old: "jack2".parse().unwrap(),
                new: "pipewire-jack".parse().unwrap(),
            }],
            vec![
                Warning::RestartNeeded,
                Warning::ProtectedPackage("linux".parse().unwrap()),
            ],
            vec![vlc_step(), gimp_step()],
        )
    }

    #[test]
    fn the_same_plan_is_the_same_plan_whatever_its_fingerprint_or_the_order_of_its_lists() {
        let base = reviewed();
        assert!(base.same_plan(&base.clone()));
        let other_state = Transaction {
            fingerprint: DbFingerprint::of(&[contents(b"extra, a day later")]),
            ..reviewed()
        };
        assert_ne!(other_state.fingerprint(), base.fingerprint());
        assert!(base.same_plan(&other_state));
        assert!(other_state.same_plan(&base));
        let reordered = Transaction {
            changes: base.changes.iter().rev().cloned().collect(),
            warnings: base.warnings.iter().rev().cloned().collect(),
            ..reviewed()
        };
        assert_ne!(reordered.changes, base.changes);
        assert!(base.same_plan(&reordered));
        assert!(reordered.same_plan(&base));
        // The installed delta is display only, from the changes.
        let sized = reviewed().with_installed_delta(Some(-4096));
        assert_eq!(sized.installed_delta(), Some(-4096));
        assert!(base.same_plan(&sized));
    }

    /// Each field alone, changed: no plan with it is the reviewed one. The
    /// comparison is strict, so a change a person would not see (a size)
    /// counts too.
    #[test]
    fn a_plan_that_differs_in_any_field_is_not_the_same_plan() {
        let base = reviewed();
        let keyring_step = helper_step(
            planned(vlc())
                .accepted(keyring::id())
                .with_keyring(keyring::planned())
                .unwrap(),
        );
        // Same line in Advanced, other commands in Details.
        assert_eq!(
            keyring_step.display_for_reading(),
            vlc_step().display_for_reading()
        );
        assert_ne!(keyring_step.details(), vlc_step().details());

        let add = |name: &str| {
            change(
                name,
                ChangeAction::Add {
                    version: "1-1".into(),
                },
            )
        };
        let variants: Vec<(&str, Transaction)> = vec![
            (
                "source",
                Transaction {
                    source: SourceId::Flatpak,
                    ..reviewed()
                },
            ),
            (
                "a change added",
                Transaction {
                    changes: [base.changes.clone(), vec![add("babl")]].concat(),
                    ..reviewed()
                },
            ),
            (
                "a change removed",
                Transaction {
                    changes: base.changes[..1].to_vec(),
                    ..reviewed()
                },
            ),
            (
                "a change replaced",
                Transaction {
                    changes: vec![base.changes[0].clone(), add("babl")],
                    ..reviewed()
                },
            ),
            (
                "a change repeated for another",
                Transaction {
                    changes: vec![base.changes[0].clone(), base.changes[0].clone()],
                    ..reviewed()
                },
            ),
            (
                "a version",
                Transaction {
                    changes: vec![
                        change(
                            "vlc",
                            ChangeAction::Add {
                                version: "3.0.21-9".into(),
                            },
                        ),
                        base.changes[1].clone(),
                    ],
                    ..reviewed()
                },
            ),
            (
                "an action",
                Transaction {
                    changes: vec![
                        change(
                            "vlc",
                            ChangeAction::Remove {
                                version: "3.0.21-8".into(),
                            },
                        ),
                        base.changes[1].clone(),
                    ],
                    ..reviewed()
                },
            ),
            (
                "a download size",
                Transaction {
                    changes: vec![
                        PackageChange {
                            download_bytes: Some(11),
                            ..base.changes[0].clone()
                        },
                        base.changes[1].clone(),
                    ],
                    ..reviewed()
                },
            ),
            (
                "an installed size",
                Transaction {
                    changes: vec![
                        PackageChange {
                            installed_bytes: None,
                            ..base.changes[0].clone()
                        },
                        base.changes[1].clone(),
                    ],
                    ..reviewed()
                },
            ),
            (
                "a provider",
                Transaction {
                    changes: vec![
                        PackageChange {
                            provides_for: Some("jack".parse().unwrap()),
                            ..base.changes[0].clone()
                        },
                        base.changes[1].clone(),
                    ],
                    ..reviewed()
                },
            ),
            (
                "an origin",
                Transaction {
                    changes: vec![
                        PackageChange {
                            origin: Some("community".parse().unwrap()),
                            ..base.changes[0].clone()
                        },
                        base.changes[1].clone(),
                    ],
                    ..reviewed()
                },
            ),
            (
                "a replacement removed",
                Transaction {
                    replacements: vec![],
                    ..reviewed()
                },
            ),
            (
                "a replacement changed",
                Transaction {
                    replacements: vec![Replacement {
                        old: "jack2".parse().unwrap(),
                        new: "jack-example".parse().unwrap(),
                    }],
                    ..reviewed()
                },
            ),
            (
                "a warning removed",
                Transaction {
                    warnings: base.warnings[..1].to_vec(),
                    ..reviewed()
                },
            ),
            (
                "a warning added",
                Transaction {
                    warnings: [
                        base.warnings.clone(),
                        vec![Warning::NewPermissions("vlc".parse().unwrap())],
                    ]
                    .concat(),
                    ..reviewed()
                },
            ),
            (
                "a warning changed",
                Transaction {
                    warnings: vec![
                        Warning::RestartNeeded,
                        Warning::ProtectedPackage("systemd".parse().unwrap()),
                    ],
                    ..reviewed()
                },
            ),
            (
                "a step removed",
                Transaction {
                    steps: vec![vlc_step()],
                    ..reviewed()
                },
            ),
            (
                "a step added",
                Transaction {
                    steps: vec![vlc_step(), gimp_step(), vlc_step()],
                    ..reviewed()
                },
            ),
            (
                "the steps in another order",
                Transaction {
                    steps: vec![gimp_step(), vlc_step()],
                    ..reviewed()
                },
            ),
            (
                "a step's target",
                Transaction {
                    steps: vec![vlc_step(), vlc_step()],
                    ..reviewed()
                },
            ),
            (
                "a step's details",
                Transaction {
                    steps: vec![keyring_step, gimp_step()],
                    ..reviewed()
                },
            ),
        ];
        for (what, plan) in &variants {
            assert!(!base.same_plan(plan), "{what}");
            assert!(!plan.same_plan(&base), "{what}, the other way");
        }
    }

    /// The `outcome` a helper step expects is part of the reviewed plan: the
    /// same commands expecting another plan line are another plan, though
    /// Advanced shows them alike.
    #[test]
    fn expected_outcome_is_part_of_same_plan() {
        let run = |line: PackageChange| {
            helper_step(HelperRun::new(vlc(), &[line], &ThirdParty::default()).unwrap())
        };
        let plan = |step: Step| {
            Transaction::new(
                SourceId::Pacman,
                DbFingerprint::of(&[contents(b"extra")]),
                vec![],
                vec![],
                vec![],
                vec![step],
            )
        };
        let vlc_line = || {
            change(
                "vlc",
                ChangeAction::Add {
                    version: "3.0.21-8".into(),
                },
            )
        };
        let base = plan(run(vlc_line()));
        assert!(base.same_plan(&plan(run(vlc_line()))));
        for (what, line) in [
            (
                "a version",
                change(
                    "vlc",
                    ChangeAction::Add {
                        version: "3.0.21-9".into(),
                    },
                ),
            ),
            (
                "an action",
                change(
                    "vlc",
                    ChangeAction::Upgrade {
                        from: "3.0.21-7".into(),
                        to: "3.0.21-8".into(),
                    },
                ),
            ),
            (
                "a repository",
                PackageChange {
                    origin: Some("community".parse().unwrap()),
                    ..vlc_line()
                },
            ),
        ] {
            let other = plan(run(line));
            assert_eq!(
                other.steps()[0].details(),
                base.steps()[0].details(),
                "{what}"
            );
            assert_eq!(
                other.steps()[0].display_for_reading(),
                base.steps()[0].display_for_reading(),
                "{what}"
            );
            assert!(!base.same_plan(&other), "{what}");
            assert!(!other.same_plan(&base), "{what}, the other way");
        }
    }

    #[test]
    fn a_download_total_past_u64_is_unknown_not_wrapped() {
        let change = |bytes| PackageChange {
            name: "vlc".parse().unwrap(),
            action: ChangeAction::Add {
                version: "1".into(),
            },
            provides_for: None,
            download_bytes: Some(bytes),
            installed_bytes: None,
            origin: None,
        };
        let plan = Transaction::new(
            SourceId::Pacman,
            DbFingerprint::of(&[]),
            vec![change(u64::MAX), change(1)],
            vec![],
            vec![],
            vec![],
        );
        assert_eq!(plan.download_bytes(), None);
    }

    /// A Flatpak install is shown as the one command a person could type
    /// and runs as two: Advanced lists the download alone and the
    /// deployment alone, each as the argv the runner starts.
    #[cfg(feature = "net")]
    #[test]
    fn a_flatpak_install_lists_the_download_and_the_deployment() {
        use crate::flatpak_argv::FlatpakArgv;
        let plan = flatpak_plan_for_tests(None, false);
        let step = &plan.steps()[0];
        let FlatpakArgv::Install {
            origin, reference, ..
        } = step.flatpak().unwrap().run().clone()
        else {
            panic!("an install");
        };
        let pull = FlatpakArgv::InstallPull {
            origin: origin.clone(),
            reference: reference.clone(),
        };
        let deploy = FlatpakArgv::InstallDeploy { origin, reference };
        let lines = step.details();
        assert_eq!(
            lines,
            [pull.argv().join(" "), deploy.argv().join(" ")],
            "the two runs, in order"
        );
        assert!(lines[0].contains("--no-deploy") && !lines[0].contains("--no-pull"));
        assert!(lines[1].contains("--no-pull") && !lines[1].contains("--no-deploy"));
        // The line a person could type is not one of the two.
        assert!(!lines.contains(&step.display_for_reading()));
    }

    /// Any other Flatpak run is its one command.
    #[cfg(feature = "net")]
    #[test]
    fn another_flatpak_step_lists_its_one_command() {
        use crate::flatpak_argv::FlatpakArgv;
        let run = FlatpakArgv::Uninstall {
            reference: "app/org.mozilla.firefox/x86_64/stable"
                .parse()
                .expect("a Flatpak ref"),
        };
        let step = flatpak_step(FlatpakStep::for_runner_tests(run));
        assert_eq!(step.details(), [step.display_for_reading()]);
    }

    /// An install for everyone lists its two runs in the system
    /// installation, never the person's. Fails while the two runs are
    /// built in the person's installation whatever the install's.
    #[cfg(feature = "net")]
    #[test]
    fn an_install_for_everyone_lists_its_two_system_runs() {
        use crate::flatpak_argv::FlatpakArgv;
        use crate::ident::FlatpakInstallation;
        let install = FlatpakArgv::Install {
            origin: "flathub".parse().expect("a remote name"),
            reference: "app/org.mozilla.firefox/x86_64/stable"
                .parse()
                .expect("a Flatpak ref"),
            commit: "a".repeat(64).parse().expect("a commit"),
        }
        .in_scope(FlatpakInstallation::System)
        .expect("an install has a system run");
        let step = flatpak_step(FlatpakStep::for_runner_tests(install));
        let lines = step.details();
        assert_eq!(lines.len(), 2);
        for line in &lines {
            assert!(line.contains(" install --system "), "{line}");
            assert!(!line.contains("--user"), "{line}");
        }
        assert!(lines[0].contains("--no-deploy") && lines[1].contains("--no-pull"));
    }
}
