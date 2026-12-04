//! The pacman command lines the store builds, as typed values.
//!
//! An [`Argv`] cannot be made from a string: its constructor is private to
//! this module, and the only code here that calls it is the builders below
//! ([`SyncInstall`] with its two root steps, [`PlanQuery`],
//! [`PackageRemove`] with its two and [`RemovePreviewQuery`],
//! [`KeyringUpdate`]'s two, and the root helper's own [`RootSync`] and
//! [`RootRemove`], and the AUR build's [`BaseSync`] and [`DepsResolve`],
//! which pass [`check_argv_for`] with the helper's transaction id). Every
//! operand is placed after `--`: an [`InstallTarget`]
//! (`repo/name`, or a plain name), a [`RootTarget`] or [`PackageName`] the
//! helper parsed again itself, or a [`PackageFileName`]; every other argument is a literal
//! in this file, the private copy's path, or one of the root helper's
//! `/run/hyprnux-store/<id>/{db,cache}` built from a validated
//! [`TransactionId`].
//!
//! **A sync without the upgrade is inexpressible.** pacman's `-y` refreshes
//! the system's sync databases; followed by an install of one package it
//! leaves the machine in a state pacman calls a partial upgrade. The only
//! refresh the builders emit is the `-Syu` family: the command shown to a
//! person (`-Syu`) and the root helper's download step (`-Syuw`). The commit
//! is `-Su` with no refresh at all, run on databases the helper installed
//! itself, and the print only plan is `-Sup` against the private copy; neither
//! refreshes anything. The single private constructor also refuses, with a
//! panic, any argv in which a refresh is not paired with the upgrade or that
//! it cannot read ([`check_sync_guard`], which parses with pacman's own
//! option table), so even a future builder bug cannot reach a process.
//!
//! **Each stage has a closed allow-list.** The constructor takes the
//! [`Stage`] an argv is for, and [`check_argv`] holds it to exactly that
//! stage's options ([`Stage::allowed`]): each one once, fixed values as
//! written here, the root helper's paths exactly
//! `/run/hyprnux-store/<id>/{db,cache}` with one id per argv, then `--` and
//! the stage's kind of operand ([`Stage::operands`]). Anything else is
//! refused, an option pacman accepts included: there is no list of
//! forbidden options to keep up to date.
//!
//! **No stage that changes the system answers pacman's questions itself.**
//! Only the print plan and the two download steps take `--noconfirm` and
//! `--ask`. The commit and the keyring install take neither: pacman asks on
//! stdin, which is the commit guard's pipe
//! ([`CommitGuard`](super::questions::CommitGuard)), and writes its
//! questions to stderr.

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[cfg(doc)]
use super::dbcopy::RuntimeDbCopy;
// By its full path: the root helper's entry points compile this module
// at their crate root, with the index's `InstallTarget` alone under this
// path.
use crate::backend::pacman::index::InstallTarget;
use crate::ident::{PackageFileName, PackageName, RepoPkg, TransactionId};

/// The program every argv here starts with: an absolute path, never a
/// `PATH` lookup (design, section 3).
pub const PACMAN: &str = "/usr/bin/pacman";

/// The print format of a plan: `repo/name version size`, one line per
/// package. In sync mode `%s` is the download size, 0 when the file is
/// already in the cache (`pkg_get_size` in pacman 7.1's `src/pacman/util.c`).
pub const PLAN_PRINT_FORMAT: &str = "%r/%n %v %s";

/// The print format of the root helper's own plan ([`RootSync::plan_step`]):
/// `repo/name version`, one line per package.
pub const ROOT_PLAN_PRINT_FORMAT: &str = "%r/%n %v";

/// The print format of a removal's plan ([`RootRemove::plan_step`]): one
/// name per line.
pub const REMOVE_PLAN_PRINT_FORMAT: &str = "%n";

/// The value of every `--ask` the builders emit, and the only one the
/// allow-list accepts: the key-import bit alone, `1 << 6`. Only the two
/// download steps carry it.
///
/// `--ask` turns `--noconfirm` on by itself (`src/pacman/pacman.c:1287-1290`,
/// "noask is meant to be non-interactive"), and pacman's question callback
/// then inverts the default answer of every question whose bit is set
/// (`src/pacman/callback.c:552-557`). The key import's default is yes, so
/// `--ask 64` makes it **no**: the key is not added to the system's key ring
/// and the run fails (recorded: `real/import-key-ask64.w-private.*`). No
/// other bit is set, so every other question keeps the answer
/// [`parse_download`](super::questions::parse_download) reads.
///
/// The stages that change the system have no `--ask` (it would make them
/// non-interactive again): the commit guard answers their questions, and
/// answers a key import no.
const DOWNLOAD_ASK_ARG: &str = "64";

/// `ALPM_QUESTION_IMPORT_KEY = (1 << 6)`, the bit of libalpm's question type
/// for "should a key be imported?" (`lib/libalpm/alpm.h:989`, pacman 7.1).
#[cfg(test)]
const ALPM_QUESTION_IMPORT_KEY: u32 = 1 << 6;

/// The bits [`DOWNLOAD_ASK_ARG`] spells, which a test holds equal to it.
#[cfg(test)]
const DOWNLOAD_ASK: u32 = ALPM_QUESTION_IMPORT_KEY;

/// A package that must come from one repository, as two literals. The
/// keyring is the first; the helper's hard-coded protected list is made of
/// the same values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedPackage {
    pub repo: &'static str,
    pub name: &'static str,
}

impl PinnedPackage {
    /// As a validated `repo/name`. The literals are checked by a test, so
    /// this cannot fail on a constant of this crate.
    pub fn repo_pkg(&self) -> RepoPkg {
        format!("{}/{}", self.repo, self.name)
            .parse()
            .expect("a pinned package is a valid repo/name")
    }
}

/// The only package the pre-step installs, and where from: Arch's `core`,
/// whatever repositories an edition lists before it (see
/// [`KeyringUpdate`]).
pub const ARCH_KEYRING: PinnedPackage = PinnedPackage {
    repo: "core",
    name: "archlinux-keyring",
};

/// A program and its arguments, element 0 being the program. No shell is
/// ever involved: it is passed to the process seam as is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argv(Vec<OsString>);

impl Argv {
    /// The only constructor, private on purpose: `parts` must be exactly
    /// what `stage` allows ([`check_argv`]).
    fn new(stage: Stage, parts: Vec<OsString>) -> Self {
        if let Err(why) = check_argv(stage, &parts) {
            panic!("a pacman argv was refused ({why}): {parts:?}");
        }
        Self(parts)
    }

    /// The constructor of the root helper's own argvs: [`check_argv_for`],
    /// so a root stage only, and every helper path names `own`.
    fn new_root(stage: Stage, parts: Vec<OsString>, own: &TransactionId) -> Self {
        if let Err(why) = check_argv_for(stage, &parts, own) {
            panic!("a root pacman argv was refused ({why}): {parts:?}");
        }
        Self(parts)
    }

    /// The program, `argv[0]`.
    pub fn program(&self) -> &OsStr {
        &self.0[0]
    }

    /// The arguments after the program.
    pub fn args(&self) -> &[OsString] {
        &self.0[1..]
    }

    /// The whole vector, program first.
    pub fn as_slice(&self) -> &[OsString] {
        &self.0
    }

    /// The argv as one line for a person to read. See [`display_for_reading`].
    pub fn display_for_reading(&self) -> String {
        display_for_reading(self)
    }
}
mod aurbuild;
mod guard;
#[cfg(test)]
mod tests;

pub use aurbuild::{
    BaseSync, DepsResolve, HelperBaseDb, BASE_DB, BASE_PACKAGES, BASE_TREE, DEPS_OPERANDS_MAX,
};
pub use guard::{
    check_argv, check_argv_for, check_sync_guard, GuardError, Operands, Stage, BUILT_OPERANDS_MAX,
};

/// The root:root-private runtime folder every transaction folder lives in.
pub const HELPER_RUN_DIR: &str = "/run/hyprnux-store";

/// The name of a transaction's database folder, `<id>/db`.
const HELPER_DB_DIR: &str = "db";

/// What stands for the root helper's transaction id in the commands of a
/// plan, which is reviewed before the helper picks its id (it does when it
/// accepts the request): `/run/hyprnux-store/<id>/db`. Text to read only,
/// never part of an [`Argv`]: the guard refuses it as a helper path.
pub const PLANNED_ID: &str = "<id>";

/// The name of a transaction's package cache, `<id>/cache`.
const HELPER_CACHE_DIR: &str = "cache";

/// The `--dbpath` of the download step: exactly
/// `/run/hyprnux-store/<id>/db` for a validated [`TransactionId`], and
/// nothing else.
///
/// There is deliberately no constructor from a path. The folder is created
/// by the root helper itself (that code is not in this crate yet), because a
/// root `pacman -Syuw` on a folder the user owns would follow links planted
/// there. It is root-owned and 0711, checked with `fstat`, as are `<id>/`
/// above it and `db/sync/` below: search only, for pacman's download user
/// (`DownloadUser`, `alpm` on a stock Arch), to whom pacman hands a
/// `download-XXXXXX` folder inside and who opens it by absolute path, which
/// 0700 would refuse. That user can neither list nor write these folders.
/// So it can never be built from a [`RuntimeDbCopy`] (the user's display copy under `$XDG_RUNTIME_DIR`),
/// from a `Path` the app sends, or from any other string: the id is parsed
/// and the rest is a literal here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperDbPath(OsString);

impl HelperDbPath {
    pub fn new(id: &TransactionId) -> Self {
        Self(OsString::from(format!(
            "{HELPER_RUN_DIR}/{id}/{HELPER_DB_DIR}"
        )))
    }

    pub fn as_os_str(&self) -> &OsStr {
        &self.0
    }
}

/// The `--cachedir` of the keyring pre-step: exactly
/// `/run/hyprnux-store/<id>/cache` for a validated [`TransactionId`], like
/// [`HelperDbPath`] and for the same reasons. Never the system's
/// `/var/cache/pacman/pkg` nor a `CacheDir` of `pacman.conf`: a
/// `--cachedir` on the command line replaces those, so the file the helper
/// checks and installs is one only root could have put there. Created by
/// the helper with the same mode as [`HelperDbPath`] (root, 0711) for the
/// same download user; pacman gives each finished file back to root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperCacheDir(OsString);

impl HelperCacheDir {
    pub fn new(id: &TransactionId) -> Self {
        Self(OsString::from(format!(
            "{HELPER_RUN_DIR}/{id}/{HELPER_CACHE_DIR}"
        )))
    }

    pub fn as_os_str(&self) -> &OsStr {
        &self.0
    }

    /// `<cache>/<file>`: the only path the install step names.
    pub fn file(&self, file: &PackageFileName) -> OsString {
        let mut path = self.0.clone();
        path.push("/");
        path.push(file.as_str());
        path
    }
}

/// The keyring pre-step's two root commands, for one transaction (design,
/// section 2a). Both name only that transaction's folders, never a path from
/// the app: the id is the only input.
///
/// - [`download_step`](Self::download_step): `pacman --dbpath <db>
///   --cachedir <cache> -Sw --noconfirm --ask 64 -- core/archlinux-keyring`.
///   `-Sw` has no `y`: it refreshes nothing and resolves against the
///   databases the download step of the update already fetched into `<db>`.
///   The download is verified as any `-S` is, and a key import is answered
///   no ([`DOWNLOAD_ASK_ARG`]).
/// - [`install_step`](Self::install_step): `pacman --noprogressbar -U --
///   <cache>/<file>`, after the helper checked that file and wrote its
///   `.sig` beside it, so `-U` verifies the signature. It changes the
///   system, so it answers nothing itself: no `--noconfirm`, no `--ask`.
///   `-U` loads the file and may ask to import a key of the `.sig` the
///   keyring lacks; its questions reach the commit guard, which answers that
///   one no (and closes stdin), so no key is imported whatever the `.sig`
///   says, and answers yes only to the installation of exactly this one
///   package at the planned version.
///
/// Neither imports a key: no `pacman-key`, no `--populate`; the package's own
/// install script populates the keyring.
///
/// **The one target not taken from the index.** `core/archlinux-keyring` is
/// qualified by hand on purpose: the keyring's trust root is Arch's, so it
/// must come from Arch's `core` whatever repositories an edition lists before
/// it, and the helper's protected list names the same literal
/// ([`ARCH_KEYRING`]). Every other target is an [`InstallTarget`], which only
/// the index qualifies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyringUpdate {
    db: HelperDbPath,
    cache: HelperCacheDir,
}

impl KeyringUpdate {
    pub fn new(id: &TransactionId) -> Self {
        Self {
            db: HelperDbPath::new(id),
            cache: HelperCacheDir::new(id),
        }
    }

    pub fn cache_dir(&self) -> &HelperCacheDir {
        &self.cache
    }

    pub fn download_step(&self) -> Argv {
        Argv::new(
            Stage::KeyringDownload,
            vec![
                OsString::from(PACMAN),
                OsString::from("--dbpath"),
                self.db.as_os_str().to_owned(),
                OsString::from("--cachedir"),
                self.cache.as_os_str().to_owned(),
                OsString::from("-Sw"),
                OsString::from("--noconfirm"),
                OsString::from("--ask"),
                OsString::from(DOWNLOAD_ASK_ARG),
                OsString::from("--"),
                OsString::from(ARCH_KEYRING.repo_pkg().to_string()),
            ],
        )
    }

    pub fn install_step(&self, file: &PackageFileName) -> Argv {
        Argv::new(
            Stage::KeyringInstall,
            vec![
                OsString::from(PACMAN),
                OsString::from("--noprogressbar"),
                OsString::from("-U"),
                OsString::from("--"),
                self.cache.file(file),
            ],
        )
    }
}

/// Installs packages: always a full system upgrade. The system is updated
/// along with the app, never refreshed alone.
///
/// [`argv`](Self::argv) renders `pacman -Syu --needed -- <repo/name...>`
/// (with no target, the plain system update `pacman -Syu --needed`): the
/// self-contained command for a human, who has no validated databases of the
/// helper's to start from, shown in Advanced. It is **not** what runs as
/// root. That is [`download_step`](Self::download_step) (`-Syuw` into the
/// helper's own databases) then [`commit_step`](Self::commit_step) (`-Su`, no
/// refresh: the helper first installs the databases the download step
/// fetched and checked, as root and under the lock, into
/// `/var/lib/pacman/sync`). The commit is still a full system upgrade, never
/// a partial one, and it executes the plan that was hashed and confirmed.
/// Both are built here so the refresh guard covers them and a test holds
/// them to the same targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncInstall {
    targets: Vec<InstallTarget>,
}

impl SyncInstall {
    pub fn new(targets: Vec<InstallTarget>) -> Self {
        Self { targets }
    }

    /// The system update: the same commands with no target, the root
    /// helper's `sysupgrade` (its [`RootSync`] with none).
    pub fn system_update() -> Self {
        Self::new(Vec::new())
    }

    pub fn targets(&self) -> &[InstallTarget] {
        &self.targets
    }

    /// The command to show and to copy: no helper flags, the system's own
    /// databases, and the refresh a person running it by hand needs
    /// (`-Syu`; the helper's commit is `-Su` on validated databases).
    pub fn argv(&self) -> Argv {
        let mut parts = vec![
            OsString::from(PACMAN),
            OsString::from("-Syu"),
            OsString::from("--needed"),
        ];
        push_operands(&mut parts, self.targets.iter().map(InstallTarget::to_arg));
        Argv::new(Stage::Shown, parts)
    }

    /// The download step of the root helper: the sync and the download of the `-Syu`,
    /// into the helper's own databases and the real package cache. Installs
    /// nothing (`-w`) and answers every question itself (`--noconfirm`),
    /// except that it answers **no** to importing a key (`--ask 64`, see
    /// [`DOWNLOAD_ASK_ARG`]): a key import into the system's key ring is never
    /// the store's to accept. That is why [`parse_download`](super::questions::parse_download) reads
    /// what it printed.
    pub fn download_step(&self, dbpath: &HelperDbPath) -> Argv {
        let mut parts = download_parts(DbPath::Real(dbpath));
        push_operands(&mut parts, self.targets.iter().map(InstallTarget::to_arg));
        Argv::new(Stage::Download, parts)
    }

    /// The [`download_step`](Self::download_step) of a plan, as a person
    /// reads it before the helper picked its id: the line it will run, with
    /// [`PLANNED_ID`] in place of the id. Text only: no [`Argv`] is made.
    pub fn download_step_for_reading(&self) -> String {
        let mut parts = download_parts(DbPath::Planned);
        push_operands(&mut parts, self.targets.iter().map(InstallTarget::to_arg));
        line_for_reading(&parts)
    }

    /// The commit, run by the commit runner: `-Su` with **no refresh**, the
    /// second half of the same upgrade. Before it, the root helper has
    /// installed its own download-step databases into `/var/lib/pacman/sync`
    /// (atomic rename, under the lock, never from the user's copy), so
    /// pacman resolves the very plan that was hashed and confirmed and finds
    /// its packages already in the cache. Still a full system upgrade, so
    /// not a partial one ([`parse_commit`](super::questions::parse_commit)
    /// reads its output).
    ///
    /// No `--noconfirm` and no `--ask`: pacman asks its questions on stderr
    /// and reads the answers from stdin, the commit guard's pipe
    /// ([`CommitGuard`](super::questions::CommitGuard)), which says yes only
    /// to the installation of the confirmed plan and to its confirmed
    /// replacements.
    pub fn commit_step(&self) -> Argv {
        let mut parts = commit_parts();
        push_operands(&mut parts, self.targets.iter().map(InstallTarget::to_arg));
        Argv::new(Stage::Commit, parts)
    }
}

/// The `--dbpath` of a download step: the helper's folder of a known id,
/// or, in a plan read before the helper picked its id, the folder with
/// [`PLANNED_ID`] in its place. Only [`download_step_for_reading`](SyncInstall::download_step_for_reading)
/// names `Planned`, and it makes text, never an [`Argv`]: no path of the
/// placeholder can reach a command that runs.
#[derive(Debug, Clone, Copy)]
enum DbPath<'a> {
    Real(&'a HelperDbPath),
    Planned,
}

impl DbPath<'_> {
    fn to_os_string(self) -> OsString {
        match self {
            Self::Real(path) => path.as_os_str().to_owned(),
            Self::Planned => {
                OsString::from(format!("{HELPER_RUN_DIR}/{PLANNED_ID}/{HELPER_DB_DIR}"))
            }
        }
    }
}

/// The download step's options, the same for an install the app planned
/// ([`SyncInstall`]) and one the helper rebuilt ([`RootSync`]).
fn download_parts(dbpath: DbPath<'_>) -> Vec<OsString> {
    vec![
        OsString::from(PACMAN),
        OsString::from("--dbpath"),
        dbpath.to_os_string(),
        OsString::from("-Syuw"),
        OsString::from("--needed"),
        OsString::from("--noconfirm"),
        OsString::from("--ask"),
        OsString::from(DOWNLOAD_ASK_ARG),
    ]
}

/// The commit's options, shared the same way.
fn commit_parts() -> Vec<OsString> {
    vec![
        OsString::from(PACMAN),
        OsString::from("--noprogressbar"),
        OsString::from("-Su"),
        OsString::from("--needed"),
    ]
}

/// One target of a request the root helper checked itself: `repo/name` or
/// a name, each parsed again by [`crate::ident`] from the request's text.
/// Unlike an [`InstallTarget`], a `repo/name` here is not proven to be the
/// first repository that lists the package: the helper checked that the
/// repository is one of `pacman-conf --repo-list`, and pacman installs from
/// the repository the person picked.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RootTarget {
    Repo(RepoPkg),
    Name(PackageName),
}

impl RootTarget {
    /// The package's name, with or without its repository: what makes two
    /// targets the same package.
    pub fn name(&self) -> &PackageName {
        match self {
            Self::Repo(pkg) => pkg.name(),
            Self::Name(name) => name,
        }
    }

    /// The operand as pacman reads it, always placed after `--`.
    pub fn to_arg(&self) -> String {
        match self {
            Self::Repo(pkg) => pkg.to_string(),
            Self::Name(name) => name.to_string(),
        }
    }
}

/// An install or a system update as the root helper runs it, rebuilt from
/// its own checked targets (none for the system update). Every argv names
/// the helper's own transaction and passes [`check_argv_for`] with its id.
///
/// - [`plan_step`](Self::plan_step): `pacman --dbpath <db> --logfile
///   /dev/null -Sup --needed --print-format '%r/%n %v' -- <targets>`, the
///   resolved plan in print mode against the helper's own databases.
/// - [`download_step`](Self::download_step) and
///   [`commit_step`](Self::commit_step): exactly [`SyncInstall`]'s, on these
///   targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootSync {
    targets: Vec<RootTarget>,
}

impl RootSync {
    pub fn new(targets: Vec<RootTarget>) -> Self {
        Self { targets }
    }

    fn operands(&self) -> impl Iterator<Item = String> + '_ {
        self.targets.iter().map(RootTarget::to_arg)
    }

    pub fn plan_step(&self, own: &TransactionId) -> Argv {
        let mut parts = vec![
            OsString::from(PACMAN),
            OsString::from("--dbpath"),
            HelperDbPath::new(own).as_os_str().to_owned(),
            OsString::from("--logfile"),
            OsString::from("/dev/null"),
            OsString::from("-Sup"),
            OsString::from("--needed"),
            OsString::from("--print-format"),
            OsString::from(ROOT_PLAN_PRINT_FORMAT),
        ];
        push_operands(&mut parts, self.operands());
        Argv::new_root(Stage::RootPlan, parts, own)
    }

    pub fn download_step(&self, own: &TransactionId) -> Argv {
        let dbpath = HelperDbPath::new(own);
        let mut parts = download_parts(DbPath::Real(&dbpath));
        push_operands(&mut parts, self.operands());
        Argv::new_root(Stage::Download, parts, own)
    }

    pub fn commit_step(&self, own: &TransactionId) -> Argv {
        let mut parts = commit_parts();
        push_operands(&mut parts, self.operands());
        Argv::new_root(Stage::Commit, parts, own)
    }
}

/// What a removal takes with its targets: a closed set, never an argv. The
/// root helper's `request` carries it as `remove_mode`
/// ([`Request`](crate::helper::protocol::Request)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoveMode {
    /// `-Rs`: the dependencies nothing else needs go too. Every ordinary
    /// removal.
    #[default]
    WithOrphans,
    /// `-R`: the targets alone. Only a change of version asks for it: what
    /// the app pulled in stays for the version that replaces it.
    TargetsOnly,
}

impl RemoveMode {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A removal as the root helper runs it, on names it checked itself, in
/// the request's [`RemoveMode`].
///
/// - [`plan_step`](Self::plan_step): `pacman --logfile /dev/null -Rsp
///   --print-format %n -- <names>` (`-Rp` for the targets alone), every
///   package the removal takes, in print mode (nothing is locked or
///   changed).
/// - [`commit_step`](Self::commit_step): `pacman --noprogressbar -Rs --
///   <names>` (`-R` for the targets alone). It changes the system, so it
///   answers nothing itself: its questions go to the commit guard.
///
/// `-s` removes the dependencies nothing else needs, the way the plan
/// showed them; never `-c` (`--cascade`, which removes what needs the
/// targets) and never `-d` (which skips the dependency checks), in either
/// mode: a target another package needs is refused by pacman.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootRemove {
    names: Vec<PackageName>,
    mode: RemoveMode,
}

impl RootRemove {
    pub fn new(names: Vec<PackageName>, mode: RemoveMode) -> Self {
        Self { names, mode }
    }

    pub fn plan_stage(&self) -> Stage {
        remove_plan_stage(self.mode)
    }

    pub fn commit_stage(&self) -> Stage {
        remove_commit_stage(self.mode)
    }

    pub fn plan_step(&self, own: &TransactionId) -> Argv {
        Argv::new_root(
            self.plan_stage(),
            remove_plan_parts(&self.names, self.mode),
            own,
        )
    }

    pub fn commit_step(&self, own: &TransactionId) -> Argv {
        Argv::new_root(
            self.commit_stage(),
            remove_commit_parts(&self.names, self.mode),
            own,
        )
    }
}

fn remove_plan_stage(mode: RemoveMode) -> Stage {
    match mode {
        RemoveMode::WithOrphans => Stage::RemovePlan,
        RemoveMode::TargetsOnly => Stage::RemoveTargetsPlan,
    }
}

fn remove_commit_stage(mode: RemoveMode) -> Stage {
    match mode {
        RemoveMode::WithOrphans => Stage::RemoveCommit,
        RemoveMode::TargetsOnly => Stage::RemoveTargetsCommit,
    }
}

fn remove_preview_stage(mode: RemoveMode) -> Stage {
    match mode {
        RemoveMode::WithOrphans => Stage::RemovePreview,
        RemoveMode::TargetsOnly => Stage::RemoveTargetsPreview,
    }
}

/// The removal's operation: `-Rs`, or `-R` for the targets alone.
fn remove_operation(mode: RemoveMode, print: bool) -> OsString {
    OsString::from(match (mode, print) {
        (RemoveMode::WithOrphans, true) => "-Rsp",
        (RemoveMode::WithOrphans, false) => "-Rs",
        (RemoveMode::TargetsOnly, true) => "-Rp",
        (RemoveMode::TargetsOnly, false) => "-R",
    })
}

/// `pacman --logfile /dev/null -Rsp --print-format %n -- <names>`, or
/// `-Rp` for the targets alone.
fn remove_plan_parts(names: &[PackageName], mode: RemoveMode) -> Vec<OsString> {
    let mut parts = vec![
        OsString::from(PACMAN),
        OsString::from("--logfile"),
        OsString::from("/dev/null"),
        remove_operation(mode, true),
        OsString::from("--print-format"),
        OsString::from(REMOVE_PLAN_PRINT_FORMAT),
    ];
    push_operands(&mut parts, names.iter().map(PackageName::to_string));
    parts
}

/// `pacman --noprogressbar -Rs -- <names>`, or `-R` for the targets alone.
fn remove_commit_parts(names: &[PackageName], mode: RemoveMode) -> Vec<OsString> {
    let mut parts = vec![
        OsString::from(PACMAN),
        OsString::from("--noprogressbar"),
        remove_operation(mode, false),
    ];
    push_operands(&mut parts, names.iter().map(PackageName::to_string));
    parts
}

/// A removal as the app plans and shows it: the names the request carries,
/// its mode, and the root helper's two commands for them, built by the
/// same part builders as [`RootRemove`]'s, so the `outcome` the app expects
/// names the very commit the helper runs. The plan's command has no id:
/// the helper's has none either (a removal uses no folder of its
/// transaction).
///
/// [`RemoveMode::WithOrphans`], `-Rs`, for every ordinary removal: the
/// dependencies nothing else needs go with the targets, the ones pacman
/// installed as dependencies only (an explicitly installed package stays,
/// needed or not). [`RemoveMode::TargetsOnly`], `-R`, for a change of
/// version alone: what the app pulled in stays, for the version that
/// replaces it. Never `-c` (`--cascade`), `-d` (`--nodeps`) or `-ss`
/// (which would also take the explicitly installed dependencies).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRemove {
    names: Vec<PackageName>,
    mode: RemoveMode,
}

impl PackageRemove {
    pub fn new(names: Vec<PackageName>, mode: RemoveMode) -> Self {
        Self { names, mode }
    }

    pub fn names(&self) -> &[PackageName] {
        &self.names
    }

    pub fn mode(&self) -> RemoveMode {
        self.mode
    }

    /// The helper's print-mode plan of the removal, as root.
    pub fn plan_step(&self) -> Argv {
        Argv::new(
            remove_plan_stage(self.mode),
            remove_plan_parts(&self.names, self.mode),
        )
    }

    /// The helper's commit, its questions to the commit guard.
    pub fn commit_step(&self) -> Argv {
        Argv::new(
            remove_commit_stage(self.mode),
            remove_commit_parts(&self.names, self.mode),
        )
    }

    /// The user-run print-mode plan of this removal on the private copy:
    /// its stage.
    pub fn preview_stage(&self) -> Stage {
        remove_preview_stage(self.mode)
    }
}

/// The user-run print-mode plan of a [`PackageRemove`], against the private
/// copy, whose `local` is the system's own (read in place, never written).
///
/// Renders `pacman --dbpath <copy> --logfile /dev/null -Rsp --print-format
/// %n -- <names>`: one name per line, the targets and the dependencies
/// `-s` takes with them; `-Rp`, the targets alone, for
/// [`RemoveMode::TargetsOnly`].
///
/// Without root and without the lock: pacman's `needs_root()` is false
/// for a removal in print mode, and `-p` sets the no-lock flag (pacman
/// 7.1, `src/pacman/util.c` `needs_root`, `src/pacman/pacman.c`). Only
/// [`RuntimeDbCopy::remove_query`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovePreviewQuery {
    dbpath: OsString,
    names: Vec<PackageName>,
    mode: RemoveMode,
}

impl RemovePreviewQuery {
    /// For [`RuntimeDbCopy::remove_query`] alone, which passes its own path.
    pub(super) fn new(dbpath: &Path, remove: &PackageRemove) -> Self {
        Self {
            dbpath: dbpath.as_os_str().to_owned(),
            names: remove.names.clone(),
            mode: remove.mode,
        }
    }

    pub fn argv(&self) -> Argv {
        let mut parts = vec![
            OsString::from(PACMAN),
            OsString::from("--dbpath"),
            self.dbpath.clone(),
            OsString::from("--logfile"),
            OsString::from("/dev/null"),
            remove_operation(self.mode, true),
            OsString::from("--print-format"),
            OsString::from(REMOVE_PLAN_PRINT_FORMAT),
        ];
        push_operands(&mut parts, self.names.iter().map(PackageName::to_string));
        Argv::new(remove_preview_stage(self.mode), parts)
    }
}

/// The user-run print-mode plan of a [`SyncInstall`], against the private
/// copy of the sync databases.
///
/// Renders `pacman --dbpath <copy> --logfile /dev/null -Sup --needed
/// --print-format '%r/%n %v %s' -- <repo/name...>`.
///
/// Without root: pacman's `needs_root()` is true for a sync only when it
/// refreshes (`-y`), cleans, or is not a print, search, info or list run;
/// `-p` sets the no-lock flag as well (pacman 7.1, `src/pacman/util.c`
/// `needs_root`, `src/pacman/pacman.c` "set up the print operations"). The
/// absence of `-y` is what keeps it unprivileged, and it cannot be added
/// here. Only [`RuntimeDbCopy::plan_query`] makes one, so a plan can never
/// be pointed at the system's own databases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanQuery {
    dbpath: OsString,
    targets: Vec<InstallTarget>,
}

impl PlanQuery {
    /// For [`RuntimeDbCopy::plan_query`] alone, which passes its own path.
    pub(super) fn new(dbpath: &Path, targets: Vec<InstallTarget>) -> Self {
        Self {
            dbpath: dbpath.as_os_str().to_owned(),
            targets,
        }
    }

    pub fn targets(&self) -> &[InstallTarget] {
        &self.targets
    }

    pub fn argv(&self) -> Argv {
        let mut parts = vec![
            OsString::from(PACMAN),
            OsString::from("--dbpath"),
            self.dbpath.clone(),
            OsString::from("--logfile"),
            OsString::from("/dev/null"),
            OsString::from("-Sup"),
            OsString::from("--needed"),
            OsString::from("--print-format"),
            OsString::from(PLAN_PRINT_FORMAT),
        ];
        push_operands(&mut parts, self.targets.iter().map(InstallTarget::to_arg));
        Argv::new(Stage::Plan, parts)
    }
}

/// The folder every AUR build's output folder lives in (section 9.3):
/// `built/<id>/`, root files 0644 in a 0755 folder, inside `built/` 0700.
pub const BUILT_DIR: &str = "/var/cache/hyprnux-store/built";

/// Where the checker's `plan` mode sees the transaction's databases: a
/// read-only bind of `/run/hyprnux-store/<id>/db` (section 9.7).
pub const CHECKER_DB_DIR: &str = "/hyprnux/db";

/// Where the checker's `plan` mode sees the output folder: a read-only
/// bind of `built/<id>/` (section 9.7).
pub const CHECKER_BUILT_DIR: &str = "/hyprnux/built";

/// `built/<id>/<file>`: one package file of a build's output folder, the
/// only operand the AUR install's `-U` takes. There is no constructor from
/// a path: the id is parsed, the name is a [`PackageFileName`] (a plain
/// name, so never `/` or `..`), and the rest is a literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltFilePath(OsString);

impl BuiltFilePath {
    pub fn new(id: &TransactionId, file: &PackageFileName) -> Self {
        Self(OsString::from(format!("{BUILT_DIR}/{id}/{file}")))
    }

    pub fn as_os_str(&self) -> &OsStr {
        &self.0
    }
}

/// The AUR install's two root commands, on the build's own id (section
/// 9.7), which is also the install's transaction id: the `-U` names only
/// files of `built/<own>/`.
///
/// - [`deps_download_step`](Self::deps_download_step): `pacman --dbpath
///   <db> -Sw --needed --noconfirm --ask 64 -- <repo/name>…`, the signed
///   repository packages the checker's plan needs, on the helper's own
///   databases. No `y` and no `u`: it refreshes and upgrades nothing.
/// - [`install_step`](Self::install_step): `pacman --noprogressbar -U --
///   <BuiltFile>…`. It changes the system, so it answers nothing itself: its
///   questions go to the commit guard.
/// - [`plan_step`](Self::plan_step): `pacman --dbpath <db> --logfile
///   /dev/null -Up --print-format '%r/%n %v' -- <BuiltFile>…`, the `-U`'s
///   plan in print mode on the helper's own databases, as root: the plan of
///   a package the person built under their own account, which root has
///   copied and read first (`install_local`; section 9bis).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltInstall {
    files: Vec<PackageFileName>,
    deps: Vec<RepoPkg>,
}

impl BuiltInstall {
    /// `files` are the request's, in its order; `deps` the repository
    /// lines of the checked plan.
    pub fn new(files: Vec<PackageFileName>, deps: Vec<RepoPkg>) -> Self {
        Self { files, deps }
    }

    pub fn files(&self) -> &[PackageFileName] {
        &self.files
    }

    /// The download of the plan's repository packages. `None` when the plan
    /// has none: the stage takes at least one.
    pub fn deps_download_step(&self, own: &TransactionId) -> Option<Argv> {
        if self.deps.is_empty() {
            return None;
        }
        let mut parts = vec![
            OsString::from(PACMAN),
            OsString::from("--dbpath"),
            HelperDbPath::new(own).as_os_str().to_owned(),
            OsString::from("-Sw"),
            OsString::from("--needed"),
            OsString::from("--noconfirm"),
            OsString::from("--ask"),
            OsString::from(DOWNLOAD_ASK_ARG),
        ];
        push_operands(&mut parts, self.deps.iter().map(RepoPkg::to_string));
        Some(Argv::new_root(Stage::BuiltDepsDownload, parts, own))
    }

    /// The commit: every file of the request in one `-U`.
    pub fn install_step(&self, own: &TransactionId) -> Argv {
        let mut parts = vec![
            OsString::from(PACMAN),
            OsString::from("--noprogressbar"),
            OsString::from("-U"),
        ];
        parts.push(OsString::from("--"));
        parts.extend(
            self.files
                .iter()
                .map(|file| BuiltFilePath::new(own, file).as_os_str().to_owned()),
        );
        Argv::new_root(Stage::BuiltInstall, parts, own)
    }

    /// The `-U`'s plan, printed, on the helper's own databases.
    pub fn plan_step(&self, own: &TransactionId) -> Argv {
        let mut parts = vec![
            OsString::from(PACMAN),
            OsString::from("--dbpath"),
            HelperDbPath::new(own).as_os_str().to_owned(),
            OsString::from("--logfile"),
            OsString::from("/dev/null"),
            OsString::from("-Up"),
            OsString::from("--print-format"),
            OsString::from(ROOT_PLAN_PRINT_FORMAT),
        ];
        parts.push(OsString::from("--"));
        parts.extend(
            self.files
                .iter()
                .map(|file| BuiltFilePath::new(own, file).as_os_str().to_owned()),
        );
        Argv::new_root(Stage::BuiltPlan, parts, own)
    }
}

/// The checker's `plan` mode (section 9.7): `pacman --dbpath /hyprnux/db
/// --logfile /dev/null -Up --print-format '%r/%n %v' -- /hyprnux/built/<file>…`,
/// run by the checker as `hyprnux-aurbuild` inside its unit, on read-only
/// binds. Not a root stage, and never run by the helper itself; frozen by
/// the same allow-list as the root stages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckerPlan {
    files: Vec<PackageFileName>,
}

impl CheckerPlan {
    pub fn new(files: Vec<PackageFileName>) -> Self {
        Self { files }
    }

    pub fn argv(&self) -> Argv {
        let mut parts = vec![
            OsString::from(PACMAN),
            OsString::from("--dbpath"),
            OsString::from(CHECKER_DB_DIR),
            OsString::from("--logfile"),
            OsString::from("/dev/null"),
            OsString::from("-Up"),
            OsString::from("--print-format"),
            OsString::from(ROOT_PLAN_PRINT_FORMAT),
        ];
        parts.push(OsString::from("--"));
        parts.extend(
            self.files
                .iter()
                .map(|file| OsString::from(format!("{CHECKER_BUILT_DIR}/{file}"))),
        );
        Argv::new(Stage::CheckerPlan, parts)
    }
}

/// `--` then each operand, or nothing when there is none. The operands are
/// typed values' text: targets (`repo/name`, or the name alone) or names.
fn push_operands(parts: &mut Vec<OsString>, operands: impl Iterator<Item = String>) {
    let mut operands = operands.peekable();
    if operands.peek().is_none() {
        return;
    }
    parts.push(OsString::from("--"));
    parts.extend(operands.map(OsString::from));
}

/// An argv as one line of text for the Advanced view, each argument quoted
/// the way a POSIX shell would need so that copying it into a terminal does
/// what the store does.
///
/// Pure formatting: **never fed to a shell**; the process seam takes the
/// vector.
pub fn display_for_reading(argv: &Argv) -> String {
    line_for_reading(argv.as_slice())
}

/// [`display_for_reading`] of a program and its arguments.
fn line_for_reading(parts: &[OsString]) -> String {
    let mut line = String::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            line.push(' ');
        }
        line.push_str(&quote_for_reading(part));
    }
    line
}

/// One argument, quoted if a shell would need it: bare when it only holds
/// `[A-Za-z0-9_@%+=:,./-]`, else in single quotes (`'` as `'\''`), else, if
/// it holds control or invisible formatting characters or bytes that are not
/// UTF-8, in `$'...'` with `\xNN` (and `\uNNNN`) escapes.
pub fn quote_for_reading(arg: &OsStr) -> String {
    let bytes = arg.as_bytes();
    let is_bare = |b: &u8| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'_' | b'@' | b'%' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-'
            )
    };
    if bytes.is_empty() {
        return "''".to_string();
    }
    if bytes.iter().all(is_bare) {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.chars().any(needs_escape) => {
            format!("'{}'", text.replace('\'', "'\\''"))
        }
        Ok(text) => {
            let mut out = String::from("$'");
            for c in text.chars() {
                push_c_escaped(&mut out, c);
            }
            out.push('\'');
            out
        }
        Err(_) => {
            let mut out = String::from("$'");
            for &b in bytes {
                if b.is_ascii() {
                    push_c_escaped(&mut out, b as char);
                } else {
                    let _ = write!(out, "\\x{b:02x}");
                }
            }
            out.push('\'');
            out
        }
    }
}

/// Characters a person cannot see or that reorder the text around them:
/// the control characters and the format characters (zero-width, line and
/// paragraph separators, direction marks and overrides, the byte order
/// mark). All inside the Basic Multilingual Plane.
fn needs_escape(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{61c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}'
                | '\u{feff}'
        )
}

/// One character inside `$'...'`.
fn push_c_escaped(out: &mut String, c: char) {
    match c {
        '\\' => out.push_str("\\\\"),
        '\'' => out.push_str("\\'"),
        '\n' => out.push_str("\\n"),
        '\t' => out.push_str("\\t"),
        '\r' => out.push_str("\\r"),
        c if c.is_ascii_control() => {
            let _ = write!(out, "\\x{:02x}", c as u32);
        }
        // The other control characters and the invisible ones that reorder
        // or hide text: by code point (`\xNN` would be a byte).
        c if needs_escape(c) => {
            let _ = write!(out, "\\u{:04x}", c as u32);
        }
        c => out.push(c),
    }
}
