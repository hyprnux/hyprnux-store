//! The guard every [`Argv`] passes: pacman's option table, an
//! argv read the way pacman's getopt reads it, the refresh rule shared by
//! every stage ([`check_sync_guard`]), and each stage's closed allow-list
//! with its path and operand rules ([`check_argv`]).

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;

use super::aurbuild::{BASE_DB, BASE_PACKAGES, BASE_TREE, DEPS_OPERANDS_MAX, HELPER_BASE_DB_DIR};
#[cfg(doc)]
use super::{
    Argv, BaseSync, BuiltInstall, CheckerPlan, DepsResolve, HelperBaseDb, HelperCacheDir,
    HelperDbPath, KeyringUpdate, PackageRemove, PlanQuery, RemovePreviewQuery, RootRemove,
    RootSync, SyncInstall,
};
use super::{
    ARCH_KEYRING, BUILT_DIR, CHECKER_BUILT_DIR, CHECKER_DB_DIR, DOWNLOAD_ASK_ARG, HELPER_CACHE_DIR,
    HELPER_DB_DIR, HELPER_RUN_DIR, PLAN_PRINT_FORMAT, REMOVE_PLAN_PRINT_FORMAT,
    ROOT_PLAN_PRINT_FORMAT,
};
#[cfg(doc)]
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::ident::{PackageFileName, PackageName, RepoPkg, TransactionId};

/// Why [`check_sync_guard`] or [`check_argv`] refuses an argv. Options are
/// named by their full spelling (`--overwrite`, `-d`), whatever bundle
/// carried them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardError {
    /// A sync refresh (`-y`, `--refresh`) without the upgrade (`-u`,
    /// `--sysupgrade`): a partial upgrade.
    PartialUpgrade,
    /// An option pacman does not have, an ambiguous abbreviation, or a value
    /// given to an option that takes none. Not read, so not trusted.
    UnknownOption(OsString),
    /// A long option spelled short (`--noconf`, `--overw=x`): pacman would
    /// read it as the one option it is a prefix of, `meant` (`--noconfirm`),
    /// but only the full name is read, so what passes does not hang on which
    /// prefixes pacman's table leaves unambiguous.
    Abbreviated { given: OsString, meant: String },
    /// An option that needs a value came last.
    MissingValue(OsString),
    /// A pacman option the stage does not allow.
    NotAllowed(Stage, String),
    /// An allowed option given twice (pacman keeps the last value, or
    /// counts the letter: `-yy` forces a refresh).
    Repeated(Stage, String),
    /// An option of the stage that is absent: a stage is its options, all
    /// of them (a download step without `-w` would install).
    MissingOption(Stage, String),
    /// An allowed option with another value than the stage's.
    WrongValue(Stage, String, OsString),
    /// An operand before `--`: getopt would take it as a target.
    StrayOperand(OsString),
    /// An operand after `--` that is not the stage's kind
    /// ([`Stage::operands`]): empty, starting with `-` (pacman reads its
    /// targets from stdin when one is `-`), not a `[repo/]name`, not the
    /// one fixed target, or not a file of the transaction's cache.
    BadOperand(OsString),
    /// The stage takes exactly one operand, or for the AUR's files one to
    /// [`BUILT_OPERANDS_MAX`], and got this many.
    OperandCount(Stage, usize),
    /// The same file twice in one AUR `-U` or checker plan.
    RepeatedOperand(OsString),
    /// A path of the root helper's transaction folder that names another
    /// transaction than the argv's first one, or, for [`check_argv_for`],
    /// than the helper's own: every helper path of one argv names the same
    /// `<id>`.
    ForeignTransaction(Stage, OsString),
    /// [`check_argv_for`] on a stage that does not run as root.
    NotRoot(Stage),
    /// An option that moves pacman's root (`--root`, `-r`, `--sysroot`)
    /// outside the base stages, or with another value than the base tree:
    /// refused whatever the stage's allow-list says.
    MovedRoot(Stage, String),
}

impl std::fmt::Display for GuardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PartialUpgrade => {
                f.write_str("a sync refresh without the upgrade (partial upgrade)")
            }
            Self::UnknownOption(option) => write!(f, "unknown option {option:?}"),
            Self::Abbreviated { given, meant } => {
                write!(
                    f,
                    "{given:?} abbreviates {meant}: only the full name is read"
                )
            }
            Self::MissingValue(option) => write!(f, "{option:?} has no value"),
            Self::NotAllowed(stage, option) => write!(f, "{option} is not allowed in {stage:?}"),
            Self::Repeated(stage, option) => write!(f, "{option} is repeated in {stage:?}"),
            Self::MissingOption(stage, option) => write!(f, "{stage:?} needs {option}"),
            Self::WrongValue(stage, option, value) => {
                write!(f, "{option} {value:?} is not the value of {stage:?}")
            }
            Self::StrayOperand(operand) => write!(f, "operand {operand:?} before \"--\""),
            Self::BadOperand(operand) => {
                write!(f, "operand {operand:?} is not what the stage takes")
            }
            Self::OperandCount(stage, count) => {
                write!(f, "{stage:?} does not take {count} operands")
            }
            Self::RepeatedOperand(operand) => write!(f, "operand {operand:?} is repeated"),
            Self::ForeignTransaction(stage, path) => {
                write!(f, "{path:?} names another transaction in {stage:?}")
            }
            Self::NotRoot(stage) => write!(f, "{stage:?} does not run as root"),
            Self::MovedRoot(stage, option) => {
                write!(f, "{option} moves pacman's root in {stage:?}")
            }
        }
    }
}

/// What each [`Argv`] is for: one per builder, each with its closed
/// allow-list ([`Stage::allowed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// [`SyncInstall::argv`]: the command shown to a person and copied.
    Shown,
    /// [`PlanQuery::argv`]: the user-run print-mode plan on the private copy.
    Plan,
    /// [`SyncInstall::download_step`] and [`RootSync::download_step`], as
    /// root.
    Download,
    /// [`SyncInstall::commit_step`] and [`RootSync::commit_step`], as root.
    Commit,
    /// [`KeyringUpdate::download_step`], as root.
    KeyringDownload,
    /// [`KeyringUpdate::install_step`], as root.
    KeyringInstall,
    /// [`RootSync::plan_step`]: the resolved plan, in print mode on the
    /// helper's own databases, as root.
    RootPlan,
    /// [`RootRemove::plan_step`]: the removal's plan, in print mode, as
    /// root.
    RemovePlan,
    /// [`RootRemove::commit_step`] and [`PackageRemove::commit_step`], as
    /// root.
    RemoveCommit,
    /// [`RemovePreviewQuery::argv`]: the user-run print-mode plan of a
    /// removal on the private copy, for the review.
    RemovePreview,
    /// [`RemovePlan`](Self::RemovePlan) for the targets alone
    /// ([`RemoveMode::TargetsOnly`](crate::helper::protocol::RemoveMode)):
    /// `-Rp`.
    RemoveTargetsPlan,
    /// [`RemoveCommit`](Self::RemoveCommit) for the targets alone: `-R`.
    RemoveTargetsCommit,
    /// [`RemovePreview`](Self::RemovePreview) for the targets alone: `-Rp`.
    RemoveTargetsPreview,
    /// [`BuiltInstall::deps_download_step`]: the AUR install's signed
    /// repository packages, as root (section 9.7).
    BuiltDepsDownload,
    /// [`BuiltInstall::install_step`]: the AUR install's `-U` of the build's
    /// own files, as root (section 9.7).
    BuiltInstall,
    /// [`CheckerPlan::argv`]: the checker's `-Up` plan, as
    /// `hyprnux-aurbuild` on read-only binds; never run by the helper.
    CheckerPlan,
    /// [`BuiltInstall::plan_step`]: the `-U`'s plan in print mode on the
    /// helper's own databases, as root (`install_local`).
    BuiltPlan,
    /// [`BaseSync::plan_step`]: the base tree's plan, in print mode on its
    /// own databases, as root (section 9.3).
    BasePlan,
    /// [`BaseSync::download_step`]: the base tree's packages into the
    /// build's cache, as root.
    BaseDownload,
    /// [`BaseSync::commit_step`]: the base tree brought to the plan, as
    /// root, under the commit guard.
    BaseCommit,
    /// [`DepsResolve::plan_step`]: the repository dependencies' plan against
    /// the base tree's packages, as root (section 9.6).
    DepsPlan,
    /// [`DepsResolve::download_step`]: those dependencies into the build's
    /// cache, as root.
    DepsDownload,
}

/// The most files one AUR `-U` or checker plan names: the request's own
/// bound (`aur::protocol::BUILT_FILES_MAX`, held equal by a test).
pub const BUILT_OPERANDS_MAX: usize = 8;

/// The spellings that move pacman's root: `--root` (`-r`) and `--sysroot`.
/// Only the base stages take one, `--root` exactly [`BASE_TREE`]
/// ([`refuse_moved_root`]).
const MOVES_ROOT: [Spelling; 3] = [
    Spelling::Long("root"),
    Spelling::Short(b'r'),
    Spelling::Long("sysroot"),
];

/// An option as pacman's getopt reads it: a short letter or a full long name.
/// The two spellings are distinct here on purpose. A short letter means
/// different things under different operations (`-d` is `--nodeps` for
/// `-S`, `--deps` for `-Q`), and a stage allows the spelling its builder
/// emits, nothing that merely means the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Spelling {
    Short(u8),
    Long(&'static str),
}

impl std::fmt::Display for Spelling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Short(letter) => write!(f, "-{}", *letter as char),
            Self::Long(name) => write!(f, "--{name}"),
        }
    }
}

/// The value an allowed option must have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Value {
    /// A flag: no value.
    None,
    /// An absolute path, for the user-run stages that take a folder (the
    /// plans' [`RuntimeDbCopy`], under `$XDG_RUNTIME_DIR`). Which path is
    /// the typed builder's to decide; this only keeps the value from being
    /// relative or read as an option. No root stage takes one.
    AbsolutePath,
    /// Exactly `/run/hyprnux-store/<id>/<folder>` ([`HelperDbPath`],
    /// [`HelperCacheDir`]), for an `<id>` that parses as a
    /// [`TransactionId`] and is the same in every helper path of the argv.
    HelperPath(HelperFolder),
    /// Exactly this text.
    Exact(&'static str),
}

/// A folder of a root transaction, `/run/hyprnux-store/<id>/<folder>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HelperFolder {
    /// `db`, the `--dbpath` of the root download steps.
    Db,
    /// `cache`, the `--cachedir` of the keyring download, and the folder of
    /// the keyring install's file.
    Cache,
    /// `basedb` ([`HelperBaseDb`]), the `--dbpath` of the dependency stages.
    BaseDb,
}

impl HelperFolder {
    fn name(self) -> &'static str {
        match self {
            Self::Db => HELPER_DB_DIR,
            Self::Cache => HELPER_CACHE_DIR,
            Self::BaseDb => HELPER_BASE_DB_DIR,
        }
    }
}

/// What a stage takes after `--`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operands {
    /// Any number of `[repo/]name`: a [`RepoPkg`] or a [`PackageName`],
    /// with pacman's name grammar (so never `://`, never a path).
    Targets,
    /// Exactly one operand, `core/archlinux-keyring` ([`ARCH_KEYRING`]).
    ArchKeyring,
    /// Exactly one operand,
    /// `/run/hyprnux-store/<id>/cache/<PackageFileName>`: a plain file name
    /// in the transaction's own cache, for the argv's `<id>`.
    HelperCacheFile,
    /// Any number of [`PackageName`]s: no repository, so never a `/`.
    Names,
    /// At least one `repo/name` ([`RepoPkg`], the repository always
    /// named): the AUR install's repository packages.
    RepoPkgs,
    /// One to [`BUILT_OPERANDS_MAX`] distinct
    /// `/var/cache/hyprnux-store/built/<id>/<PackageFileName>`, for the
    /// argv's own `<id>`.
    BuiltFiles,
    /// One to [`BUILT_OPERANDS_MAX`] distinct
    /// `/hyprnux/built/<PackageFileName>`: the checker's bind.
    CheckerFiles,
    /// Exactly [`BASE_PACKAGES`], in order: the base stages.
    BasePackages,
    /// One to [`DEPS_OPERANDS_MAX`] [`PackageName`]s: the dependency
    /// stages.
    DepNames,
}

/// One entry of a stage's allow-list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Allowed {
    pub(super) spelling: Spelling,
    pub(super) value: Value,
}

const fn short(letter: u8) -> Allowed {
    Allowed {
        spelling: Spelling::Short(letter),
        value: Value::None,
    }
}

const fn long(name: &'static str) -> Allowed {
    long_with(name, Value::None)
}

const fn long_with(name: &'static str, value: Value) -> Allowed {
    Allowed {
        spelling: Spelling::Long(name),
        value,
    }
}

impl Stage {
    pub const ALL: [Stage; 22] = [
        Stage::Shown,
        Stage::Plan,
        Stage::Download,
        Stage::Commit,
        Stage::KeyringDownload,
        Stage::KeyringInstall,
        Stage::RootPlan,
        Stage::RemovePlan,
        Stage::RemoveCommit,
        Stage::RemovePreview,
        Stage::RemoveTargetsPlan,
        Stage::RemoveTargetsCommit,
        Stage::RemoveTargetsPreview,
        Stage::BuiltDepsDownload,
        Stage::BuiltInstall,
        Stage::CheckerPlan,
        Stage::BuiltPlan,
        Stage::BasePlan,
        Stage::BaseDownload,
        Stage::BaseCommit,
        Stage::DepsPlan,
        Stage::DepsDownload,
    ];

    /// Whether the stage runs as root (through the helper). The others run
    /// as the user, or are only shown.
    pub fn runs_as_root(self) -> bool {
        matches!(
            self,
            Self::Download
                | Self::Commit
                | Self::KeyringDownload
                | Self::KeyringInstall
                | Self::RootPlan
                | Self::RemovePlan
                | Self::RemoveCommit
                | Self::RemoveTargetsPlan
                | Self::RemoveTargetsCommit
                | Self::BuiltDepsDownload
                | Self::BuiltInstall
                | Self::BuiltPlan
                | Self::BasePlan
                | Self::BaseDownload
                | Self::BaseCommit
                | Self::DepsPlan
                | Self::DepsDownload
        )
    }

    /// Whether the stage works on the base tree: the only stages that may
    /// move pacman's root, and only to [`BASE_TREE`].
    pub fn moves_root(self) -> bool {
        matches!(self, Self::BasePlan | Self::BaseDownload | Self::BaseCommit)
    }

    /// Whether the stage changes the system: it runs as root and is neither
    /// a download (`-w`) nor a print (`-p`). Derived from the allow-list,
    /// so a new root stage counts unless it is one of those. Such a stage
    /// never takes `--noconfirm` or `--ask` (a test holds it): pacman's
    /// questions go to the commit guard.
    pub fn changes_system(self) -> bool {
        let has = |letter| {
            self.allowed()
                .iter()
                .any(|entry| entry.spelling == Spelling::Short(letter))
        };
        self.runs_as_root() && !has(b'w') && !has(b'p')
    }

    /// What the stage takes after `--`.
    pub fn operands(self) -> Operands {
        match self {
            Self::Shown | Self::Plan | Self::Download | Self::Commit | Self::RootPlan => {
                Operands::Targets
            }
            Self::KeyringDownload => Operands::ArchKeyring,
            Self::KeyringInstall => Operands::HelperCacheFile,
            Self::RemovePlan
            | Self::RemoveCommit
            | Self::RemovePreview
            | Self::RemoveTargetsPlan
            | Self::RemoveTargetsCommit
            | Self::RemoveTargetsPreview => Operands::Names,
            Self::BuiltDepsDownload => Operands::RepoPkgs,
            Self::BuiltInstall | Self::BuiltPlan => Operands::BuiltFiles,
            Self::CheckerPlan => Operands::CheckerFiles,
            Self::BasePlan | Self::BaseDownload | Self::BaseCommit => Operands::BasePackages,
            Self::DepsPlan | Self::DepsDownload => Operands::DepNames,
        }
    }

    /// The stage's options, exactly: each must appear once, nothing else
    /// may. In the order its builder emits them.
    pub(super) fn allowed(self) -> &'static [Allowed] {
        const SHOWN: &[Allowed] = &[short(b'S'), short(b'y'), short(b'u'), long("needed")];
        const PLAN: &[Allowed] = &[
            long_with("dbpath", Value::AbsolutePath),
            long_with("logfile", Value::Exact("/dev/null")),
            short(b'S'),
            short(b'u'),
            short(b'p'),
            long("needed"),
            long_with("print-format", Value::Exact(PLAN_PRINT_FORMAT)),
        ];
        const DOWNLOAD: &[Allowed] = &[
            long_with("dbpath", Value::HelperPath(HelperFolder::Db)),
            short(b'S'),
            short(b'y'),
            short(b'u'),
            short(b'w'),
            long("needed"),
            long("noconfirm"),
            long_with("ask", Value::Exact(DOWNLOAD_ASK_ARG)),
        ];
        const COMMIT: &[Allowed] = &[
            long("noprogressbar"),
            short(b'S'),
            short(b'u'),
            long("needed"),
        ];
        const KEYRING_DOWNLOAD: &[Allowed] = &[
            long_with("dbpath", Value::HelperPath(HelperFolder::Db)),
            long_with("cachedir", Value::HelperPath(HelperFolder::Cache)),
            short(b'S'),
            short(b'w'),
            long("noconfirm"),
            long_with("ask", Value::Exact(DOWNLOAD_ASK_ARG)),
        ];
        const KEYRING_INSTALL: &[Allowed] = &[long("noprogressbar"), short(b'U')];
        const ROOT_PLAN: &[Allowed] = &[
            long_with("dbpath", Value::HelperPath(HelperFolder::Db)),
            long_with("logfile", Value::Exact("/dev/null")),
            short(b'S'),
            short(b'u'),
            short(b'p'),
            long("needed"),
            long_with("print-format", Value::Exact(ROOT_PLAN_PRINT_FORMAT)),
        ];
        const REMOVE_PLAN: &[Allowed] = &[
            long_with("logfile", Value::Exact("/dev/null")),
            short(b'R'),
            short(b's'),
            short(b'p'),
            long_with("print-format", Value::Exact(REMOVE_PLAN_PRINT_FORMAT)),
        ];
        const REMOVE_COMMIT: &[Allowed] = &[long("noprogressbar"), short(b'R'), short(b's')];
        const REMOVE_PREVIEW: &[Allowed] = &[
            long_with("dbpath", Value::AbsolutePath),
            long_with("logfile", Value::Exact("/dev/null")),
            short(b'R'),
            short(b's'),
            short(b'p'),
            long_with("print-format", Value::Exact(REMOVE_PLAN_PRINT_FORMAT)),
        ];
        // The same three, without `-s`: the targets alone.
        const REMOVE_TARGETS_PLAN: &[Allowed] = &[
            long_with("logfile", Value::Exact("/dev/null")),
            short(b'R'),
            short(b'p'),
            long_with("print-format", Value::Exact(REMOVE_PLAN_PRINT_FORMAT)),
        ];
        const REMOVE_TARGETS_COMMIT: &[Allowed] = &[long("noprogressbar"), short(b'R')];
        const REMOVE_TARGETS_PREVIEW: &[Allowed] = &[
            long_with("dbpath", Value::AbsolutePath),
            long_with("logfile", Value::Exact("/dev/null")),
            short(b'R'),
            short(b'p'),
            long_with("print-format", Value::Exact(REMOVE_PLAN_PRINT_FORMAT)),
        ];
        const BUILT_DEPS_DOWNLOAD: &[Allowed] = &[
            long_with("dbpath", Value::HelperPath(HelperFolder::Db)),
            short(b'S'),
            short(b'w'),
            long("needed"),
            long("noconfirm"),
            long_with("ask", Value::Exact(DOWNLOAD_ASK_ARG)),
        ];
        const BUILT_INSTALL: &[Allowed] = &[long("noprogressbar"), short(b'U')];
        const CHECKER_PLAN: &[Allowed] = &[
            long_with("dbpath", Value::Exact(CHECKER_DB_DIR)),
            long_with("logfile", Value::Exact("/dev/null")),
            short(b'U'),
            short(b'p'),
            long_with("print-format", Value::Exact(ROOT_PLAN_PRINT_FORMAT)),
        ];
        const BUILT_PLAN: &[Allowed] = &[
            long_with("dbpath", Value::HelperPath(HelperFolder::Db)),
            long_with("logfile", Value::Exact("/dev/null")),
            short(b'U'),
            short(b'p'),
            long_with("print-format", Value::Exact(ROOT_PLAN_PRINT_FORMAT)),
        ];
        const BASE_PLAN: &[Allowed] = &[
            long_with("root", Value::Exact(BASE_TREE)),
            long_with("dbpath", Value::Exact(BASE_DB)),
            long_with("cachedir", Value::HelperPath(HelperFolder::Cache)),
            long_with("logfile", Value::Exact("/dev/null")),
            short(b'S'),
            short(b'u'),
            short(b'p'),
            long("needed"),
            long_with("print-format", Value::Exact(ROOT_PLAN_PRINT_FORMAT)),
        ];
        const BASE_DOWNLOAD: &[Allowed] = &[
            long_with("root", Value::Exact(BASE_TREE)),
            long_with("dbpath", Value::Exact(BASE_DB)),
            long_with("cachedir", Value::HelperPath(HelperFolder::Cache)),
            short(b'S'),
            short(b'u'),
            short(b'w'),
            long("needed"),
            long("noconfirm"),
            long_with("ask", Value::Exact(DOWNLOAD_ASK_ARG)),
        ];
        const BASE_COMMIT: &[Allowed] = &[
            long_with("root", Value::Exact(BASE_TREE)),
            long_with("dbpath", Value::Exact(BASE_DB)),
            long_with("cachedir", Value::HelperPath(HelperFolder::Cache)),
            long("noprogressbar"),
            short(b'S'),
            short(b'u'),
            long("needed"),
        ];
        const DEPS_PLAN: &[Allowed] = &[
            long_with("dbpath", Value::HelperPath(HelperFolder::BaseDb)),
            long_with("cachedir", Value::HelperPath(HelperFolder::Cache)),
            long_with("logfile", Value::Exact("/dev/null")),
            short(b'S'),
            short(b'p'),
            long("needed"),
            long_with("print-format", Value::Exact(PLAN_PRINT_FORMAT)),
        ];
        const DEPS_DOWNLOAD: &[Allowed] = &[
            long_with("dbpath", Value::HelperPath(HelperFolder::BaseDb)),
            long_with("cachedir", Value::HelperPath(HelperFolder::Cache)),
            short(b'S'),
            short(b'w'),
            long("needed"),
            long("noconfirm"),
            long_with("ask", Value::Exact(DOWNLOAD_ASK_ARG)),
        ];
        match self {
            Self::Shown => SHOWN,
            Self::Plan => PLAN,
            Self::Download => DOWNLOAD,
            Self::Commit => COMMIT,
            Self::KeyringDownload => KEYRING_DOWNLOAD,
            Self::KeyringInstall => KEYRING_INSTALL,
            Self::RootPlan => ROOT_PLAN,
            Self::RemovePlan => REMOVE_PLAN,
            Self::RemoveCommit => REMOVE_COMMIT,
            Self::RemovePreview => REMOVE_PREVIEW,
            Self::RemoveTargetsPlan => REMOVE_TARGETS_PLAN,
            Self::RemoveTargetsCommit => REMOVE_TARGETS_COMMIT,
            Self::RemoveTargetsPreview => REMOVE_TARGETS_PREVIEW,
            Self::BuiltDepsDownload => BUILT_DEPS_DOWNLOAD,
            Self::BuiltInstall => BUILT_INSTALL,
            Self::CheckerPlan => CHECKER_PLAN,
            Self::BuiltPlan => BUILT_PLAN,
            Self::BasePlan => BASE_PLAN,
            Self::BaseDownload => BASE_DOWNLOAD,
            Self::BaseCommit => BASE_COMMIT,
            Self::DepsPlan => DEPS_PLAN,
            Self::DepsDownload => DEPS_DOWNLOAD,
        }
    }
}

/// Whether an option takes a value, in pacman's getopt table.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Takes {
    No,
    /// The next argument, or what follows `=`.
    Value,
    /// Only what follows `=`.
    Optional,
}

/// pacman 7.1's long options (`src/pacman/pacman.c`, `parseargs`).
pub(super) const LONG_OPTIONS: &[(&str, Takes)] = &[
    ("database", Takes::No),
    ("files", Takes::No),
    ("query", Takes::No),
    ("remove", Takes::No),
    ("sync", Takes::No),
    ("deptest", Takes::No),
    ("upgrade", Takes::No),
    ("version", Takes::No),
    ("help", Takes::No),
    ("dbpath", Takes::Value),
    ("cascade", Takes::No),
    ("changelog", Takes::No),
    ("clean", Takes::No),
    ("nodeps", Takes::No),
    ("deps", Takes::No),
    ("explicit", Takes::No),
    ("groups", Takes::No),
    ("info", Takes::No),
    ("check", Takes::No),
    ("list", Takes::No),
    ("foreign", Takes::No),
    ("native", Takes::No),
    ("nosave", Takes::No),
    ("owns", Takes::No),
    ("file", Takes::No),
    ("print", Takes::No),
    ("quiet", Takes::No),
    ("root", Takes::Value),
    ("sysroot", Takes::Value),
    ("recursive", Takes::No),
    ("search", Takes::No),
    ("regex", Takes::No),
    ("machinereadable", Takes::No),
    ("unrequired", Takes::No),
    ("upgrades", Takes::No),
    ("sysupgrade", Takes::No),
    ("unneeded", Takes::No),
    ("verbose", Takes::No),
    ("downloadonly", Takes::No),
    ("refresh", Takes::No),
    ("noconfirm", Takes::No),
    ("confirm", Takes::No),
    ("config", Takes::Value),
    ("ignore", Takes::Value),
    ("assume-installed", Takes::Value),
    ("debug", Takes::Optional),
    ("force", Takes::No),
    ("overwrite", Takes::Value),
    ("noprogressbar", Takes::No),
    ("noscriptlet", Takes::No),
    ("ask", Takes::Value),
    ("cachedir", Takes::Value),
    ("hookdir", Takes::Value),
    ("asdeps", Takes::No),
    ("logfile", Takes::Value),
    ("ignoregroup", Takes::Value),
    ("needed", Takes::No),
    ("asexplicit", Takes::No),
    ("arch", Takes::Value),
    ("print-format", Takes::Value),
    ("gpgdir", Takes::Value),
    ("dbonly", Takes::No),
    ("color", Takes::Value),
    ("disable-download-timeout", Takes::No),
    ("disable-sandbox", Takes::No),
    ("disable-sandbox-filesystem", Takes::No),
    ("disable-sandbox-syscalls", Takes::No),
];

/// pacman's short options that take no value (`DFQRSTUVb:cdefghiklmnopqr:
/// stuvwxy` without `b` and `r`), and the two that take one.
pub(super) const SHORT_FLAGS: &[u8] = b"DFQRSTUVcdefghiklmnopqstuvwxy";
pub(super) const SHORT_VALUES: &[u8] = b"br";

/// The long option named exactly `name`. getopt_long also takes a prefix
/// of a single option for that option; the guard does not (see
/// [`abbreviation_of`]).
pub(super) fn long_option(name: &[u8]) -> Option<(&'static str, Takes)> {
    LONG_OPTIONS
        .iter()
        .find(|(full, _)| full.as_bytes() == name)
        .copied()
}

/// The one long option `name` is a proper prefix of, which getopt_long
/// would read it as. Only to name it in the refusal: `None` when `name` is
/// empty, a full name, or a prefix of several options or of none.
fn abbreviation_of(name: &[u8]) -> Option<&'static str> {
    if name.is_empty() {
        return None;
    }
    let mut candidates = LONG_OPTIONS
        .iter()
        .map(|(full, _)| *full)
        .filter(|full| full.len() > name.len() && full.as_bytes().starts_with(name));
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

/// One option of an argv as getopt_long reads it, with its value when it
/// takes one.
pub(super) struct ReadOption<'a> {
    pub(super) spelling: Spelling,
    pub(super) value: Option<&'a [u8]>,
}

/// An argv read the way pacman reads it.
pub(super) struct Reading<'a> {
    pub(super) options: Vec<ReadOption<'a>>,
    /// Arguments before the first `--` that are neither an option nor an
    /// option's value: getopt permutes them to the end, as targets.
    stray: Vec<&'a OsString>,
    /// Everything after the first `--`: targets, never options.
    operands: &'a [OsString],
}

/// Reads `parts` the way getopt_long does with pacman's option table: the
/// value of an option that takes one is the rest of its argument or the
/// next argument, whatever it looks like (so `-Syr/usr` is `-Sy` with a
/// root, and `--config -u` hands `-u` to `--config`, as `--dbpath --` hands
/// it the `--`), a short cluster ends at a letter that takes a value, and
/// options end at the first `--`. A long option is read only by its full
/// name, with or without `=value`: an abbreviation pacman would accept is
/// refused ([`GuardError::Abbreviated`]), and so is an option the table does
/// not have, so nothing can slip past the checks by using a spelling they do
/// not know.
pub(super) fn read_argv(parts: &[OsString]) -> Result<Reading<'_>, GuardError> {
    let mut reading = Reading {
        options: Vec::new(),
        stray: Vec::new(),
        operands: &[],
    };
    // `parts[0]` is the program, not an option.
    let mut at = 1;
    while let Some(part) = parts.get(at) {
        at += 1;
        let bytes = part.as_bytes();
        if bytes == b"--" {
            reading.operands = &parts[at..];
            break;
        }
        // The next argument, as the value of the option `part` ends with.
        let mut next_value = || {
            let value = parts
                .get(at)
                .ok_or_else(|| GuardError::MissingValue(part.clone()))?;
            at += 1;
            Ok(value.as_bytes())
        };
        if let Some(long) = bytes.strip_prefix(b"--") {
            let (name, inline) = match long.iter().position(|&b| b == b'=') {
                Some(eq) => (&long[..eq], Some(&long[eq + 1..])),
                None => (long, None),
            };
            let Some((full, takes)) = long_option(name) else {
                return Err(match abbreviation_of(name) {
                    Some(meant) => GuardError::Abbreviated {
                        given: part.clone(),
                        meant: format!("--{meant}"),
                    },
                    None => GuardError::UnknownOption(part.clone()),
                });
            };
            let value = match (takes, inline) {
                (Takes::No, Some(_)) => return Err(GuardError::UnknownOption(part.clone())),
                (Takes::Value, None) => Some(next_value()?),
                (_, inline) => inline,
            };
            reading.options.push(ReadOption {
                spelling: Spelling::Long(full),
                value,
            });
        } else if let Some(cluster) = bytes.strip_prefix(b"-").filter(|c| !c.is_empty()) {
            for (i, &letter) in cluster.iter().enumerate() {
                if SHORT_VALUES.contains(&letter) {
                    // The rest of the cluster is the value, else the next
                    // argument is.
                    let value = match &cluster[i + 1..] {
                        [] => next_value()?,
                        rest => rest,
                    };
                    reading.options.push(ReadOption {
                        spelling: Spelling::Short(letter),
                        value: Some(value),
                    });
                    break;
                }
                if !SHORT_FLAGS.contains(&letter) {
                    return Err(GuardError::UnknownOption(part.clone()));
                }
                reading.options.push(ReadOption {
                    spelling: Spelling::Short(letter),
                    value: None,
                });
            }
        } else {
            // A lone `-` lands here too: getopt takes it as an operand.
            reading.stray.push(part);
        }
    }
    Ok(reading)
}

/// Refuses an argv that asks pacman to refresh the sync databases (`-y`,
/// `--refresh`) without also asking for the system upgrade (`-u`,
/// `--sysupgrade`), and one it cannot read ([`read_argv`]). Only `-F` (file
/// databases) may refresh alone; every other operation counts.
///
/// The rule every stage shares, whatever its allow-list: [`check_argv`]
/// applies it first.
pub fn check_sync_guard(parts: &[OsString]) -> Result<(), GuardError> {
    refuse_partial_upgrade(&read_argv(parts)?)
}

fn refuse_partial_upgrade(reading: &Reading<'_>) -> Result<(), GuardError> {
    let has = |letter: u8, name: &'static str| {
        reading.options.iter().any(|option| {
            option.spelling == Spelling::Short(letter) || option.spelling == Spelling::Long(name)
        })
    };
    let (files, sync) = (has(b'F', "files"), has(b'S', "sync"));
    let (refresh, upgrade) = (has(b'y', "refresh"), has(b'u', "sysupgrade"));
    let file_refresh_only = files && !sync;
    if refresh && !upgrade && !file_refresh_only {
        return Err(GuardError::PartialUpgrade);
    }
    Ok(())
}

/// Refuses an option that moves pacman's root (`--root`, `-r`,
/// `--sysroot`) unless `stage` is a base stage and the option is `--root`
/// with exactly [`BASE_TREE`]. [`check_argv`] applies it after the
/// allow-list, which already refuses these elsewhere: this keeps the one
/// exception to the base stages even if an allow-list were ever widened.
pub(super) fn refuse_moved_root(stage: Stage, reading: &Reading<'_>) -> Result<(), GuardError> {
    for option in &reading.options {
        if !MOVES_ROOT.contains(&option.spelling) {
            continue;
        }
        let the_base = stage.moves_root()
            && option.spelling == Spelling::Long("root")
            && option.value == Some(BASE_TREE.as_bytes());
        if !the_base {
            return Err(GuardError::MovedRoot(stage, option.spelling.to_string()));
        }
    }
    Ok(())
}

/// The `<id>` of `/run/hyprnux-store/<id>/<folder>`, if `path` is exactly
/// that for a valid [`TransactionId`]. Any other spelling (another prefix, a
/// relative path, `..`, `.`, a doubled or trailing `/`, an empty or invalid
/// id, another folder) is `None`: the id's own grammar has no `.` and no
/// `/`, and the rest is compared as literal text.
fn helper_path_id(path: &[u8], folder: HelperFolder) -> Option<&[u8]> {
    let rest = path
        .strip_prefix(HELPER_RUN_DIR.as_bytes())?
        .strip_prefix(b"/")?;
    let slash = rest.iter().position(|&b| b == b'/')?;
    let (id, tail) = rest.split_at(slash);
    (&tail[1..] == folder.name().as_bytes()).then_some(())?;
    std::str::from_utf8(id)
        .ok()?
        .parse::<TransactionId>()
        .ok()?;
    Some(id)
}

/// The `<id>` of `/run/hyprnux-store/<id>/cache/<file>`, if `path` is
/// exactly that for a valid [`TransactionId`] and a [`PackageFileName`] (a
/// plain name: no `/`, so no `..` and no other folder).
fn helper_cache_file_id(path: &[u8]) -> Option<&[u8]> {
    let slash = path.iter().rposition(|&b| b == b'/')?;
    let (folder, file) = (&path[..slash], &path[slash + 1..]);
    std::str::from_utf8(file)
        .ok()?
        .parse::<PackageFileName>()
        .ok()?;
    helper_path_id(folder, HelperFolder::Cache)
}

/// Whether `operand` is a `[repo/]name` target: a [`RepoPkg`] when it has a
/// `/` (the first one splits, and a name cannot hold a second), else a
/// [`PackageName`]. Neither grammar has `:`, so no URL (`https://`,
/// `file://`) and no path can pass.
fn is_target(operand: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(operand) else {
        return false;
    };
    if text.contains('/') {
        text.parse::<RepoPkg>().is_ok()
    } else {
        text.parse::<PackageName>().is_ok()
    }
}

/// The `<id>` of `/var/cache/hyprnux-store/built/<id>/<file>`, if `path`
/// is exactly that for a valid [`TransactionId`] and a [`PackageFileName`].
fn built_file_id(path: &[u8]) -> Option<&[u8]> {
    let rest = path
        .strip_prefix(BUILT_DIR.as_bytes())?
        .strip_prefix(b"/")?;
    let slash = rest.iter().position(|&b| b == b'/')?;
    let (id, file) = (&rest[..slash], &rest[slash + 1..]);
    std::str::from_utf8(id)
        .ok()?
        .parse::<TransactionId>()
        .ok()?;
    std::str::from_utf8(file)
        .ok()?
        .parse::<PackageFileName>()
        .ok()?;
    Some(id)
}

/// Whether `operand` is exactly `/hyprnux/built/<PackageFileName>`.
fn is_checker_file(operand: &[u8]) -> bool {
    operand
        .strip_prefix(CHECKER_BUILT_DIR.as_bytes())
        .and_then(|rest| rest.strip_prefix(b"/"))
        .and_then(|file| std::str::from_utf8(file).ok())
        .is_some_and(|file| file.parse::<PackageFileName>().is_ok())
}

/// Whether `operand` is a `repo/name`, its repository named.
fn is_repo_pkg(operand: &[u8]) -> bool {
    std::str::from_utf8(operand).is_ok_and(|text| text.parse::<RepoPkg>().is_ok())
}

/// Whether `operand` is a [`PackageName`]: no repository, no `/`.
fn is_name(operand: &[u8]) -> bool {
    std::str::from_utf8(operand).is_ok_and(|text| text.parse::<PackageName>().is_ok())
}

/// Every helper path of an argv names one transaction: the first one read
/// sets the id, any other must repeat it.
#[derive(Default)]
struct OneTransaction<'a> {
    id: Option<&'a [u8]>,
}

impl<'a> OneTransaction<'a> {
    fn check(&mut self, stage: Stage, id: &'a [u8], path: &[u8]) -> Result<(), GuardError> {
        match self.id {
            Some(first) if first != id => Err(GuardError::ForeignTransaction(
                stage,
                OsStr::from_bytes(path).to_owned(),
            )),
            _ => {
                self.id = Some(id);
                Ok(())
            }
        }
    }
}

/// Refuses an argv that is not exactly what `stage` allows: the refresh
/// rule of [`check_sync_guard`], then [`Stage::allowed`] as a closed list,
/// then [`Stage::operands`].
///
/// - every option read is one of the stage's spellings, an option pacman
///   would accept included; a forbidden one inside a bundle (`-Syuwd`) is
///   read and refused the same, and an abbreviated long option (`--overw=…`,
///   `--noconf`) is refused unread, allowed or not;
/// - each of the stage's options appears exactly once, with its value: a
///   fixed text, an absolute path (the user-run plans only), or a helper
///   path, exactly `/run/hyprnux-store/<id>/db` or `…/<id>/cache`;
/// - every helper path of the argv, the keyring install's file included,
///   names the same `<id>`;
/// - nothing before `--` is an operand, and no operand after it is empty
///   or starts with `-`. pacman itself takes `-foo` after `--` as a target
///   named `-foo`, and a target `-` as "read the targets from stdin",
///   which is the commit guard's pipe. Typed targets never start with `-`;
/// - every operand is of the stage's kind: `[repo/]name` targets, the one
///   keyring target, or one file of the transaction's cache.
pub fn check_argv(stage: Stage, parts: &[OsString]) -> Result<(), GuardError> {
    check_stage(stage, parts, OneTransaction::default())
}

/// [`check_argv`] for an argv of the root helper's own: `stage` must run
/// as root, and every helper path of the argv names exactly `own`, the
/// helper's transaction, rather than merely one id.
pub fn check_argv_for(
    stage: Stage,
    parts: &[OsString],
    own: &TransactionId,
) -> Result<(), GuardError> {
    if !stage.runs_as_root() {
        return Err(GuardError::NotRoot(stage));
    }
    check_stage(
        stage,
        parts,
        OneTransaction {
            id: Some(own.as_str().as_bytes()),
        },
    )
}

fn check_stage<'a>(
    stage: Stage,
    parts: &'a [OsString],
    mut transaction: OneTransaction<'a>,
) -> Result<(), GuardError> {
    let reading = read_argv(parts)?;
    refuse_partial_upgrade(&reading)?;
    let allowed = stage.allowed();
    let mut seen = vec![false; allowed.len()];
    for option in &reading.options {
        let name = || option.spelling.to_string();
        let at = allowed
            .iter()
            .position(|entry| entry.spelling == option.spelling)
            .ok_or_else(|| GuardError::NotAllowed(stage, name()))?;
        if std::mem::replace(&mut seen[at], true) {
            return Err(GuardError::Repeated(stage, name()));
        }
        let wrong = || {
            let value = OsStr::from_bytes(option.value.unwrap_or_default()).to_owned();
            GuardError::WrongValue(stage, name(), value)
        };
        match (allowed[at].value, option.value) {
            (Value::None, None) => {}
            (Value::AbsolutePath, Some(value)) if value.starts_with(b"/") => {}
            (Value::Exact(want), Some(value)) if value == want.as_bytes() => {}
            (Value::HelperPath(folder), Some(value)) => {
                let id = helper_path_id(value, folder).ok_or_else(wrong)?;
                transaction.check(stage, id, value)?;
            }
            _ => return Err(wrong()),
        }
    }
    refuse_moved_root(stage, &reading)?;
    if let Some(at) = seen.iter().position(|seen| !seen) {
        return Err(GuardError::MissingOption(
            stage,
            allowed[at].spelling.to_string(),
        ));
    }
    if let Some(stray) = reading.stray.first() {
        return Err(GuardError::StrayOperand((*stray).clone()));
    }
    if let Some(bad) = reading
        .operands
        .iter()
        .find(|operand| operand.as_bytes().first().is_none_or(|&b| b == b'-'))
    {
        return Err(GuardError::BadOperand(bad.clone()));
    }
    let operands = reading.operands;
    let bad = |operand: &OsString| GuardError::BadOperand(operand.clone());
    match stage.operands() {
        Operands::Targets => {
            if let Some(operand) = operands.iter().find(|o| !is_target(o.as_bytes())) {
                return Err(bad(operand));
            }
        }
        Operands::Names => {
            if let Some(operand) = operands.iter().find(|o| !is_name(o.as_bytes())) {
                return Err(bad(operand));
            }
        }
        Operands::RepoPkgs => {
            if operands.is_empty() {
                return Err(GuardError::OperandCount(stage, 0));
            }
            if let Some(operand) = operands.iter().find(|o| !is_repo_pkg(o.as_bytes())) {
                return Err(bad(operand));
            }
        }
        Operands::BuiltFiles | Operands::CheckerFiles => {
            if !(1..=BUILT_OPERANDS_MAX).contains(&operands.len()) {
                return Err(GuardError::OperandCount(stage, operands.len()));
            }
            for (at, operand) in operands.iter().enumerate() {
                let bytes = operand.as_bytes();
                if stage.operands() == Operands::BuiltFiles {
                    let id = built_file_id(bytes).ok_or_else(|| bad(operand))?;
                    transaction.check(stage, id, bytes)?;
                } else if !is_checker_file(bytes) {
                    return Err(bad(operand));
                }
                if operands[..at].contains(operand) {
                    return Err(GuardError::RepeatedOperand(operand.clone()));
                }
            }
        }
        Operands::BasePackages => {
            let base = BASE_PACKAGES.map(|package| package.repo_pkg().to_string());
            if operands.len() != base.len() {
                return Err(GuardError::OperandCount(stage, operands.len()));
            }
            if let Some((operand, _)) = operands
                .iter()
                .zip(&base)
                .find(|(operand, want)| operand.as_bytes() != want.as_bytes())
            {
                return Err(bad(operand));
            }
        }
        Operands::DepNames => {
            if !(1..=DEPS_OPERANDS_MAX).contains(&operands.len()) {
                return Err(GuardError::OperandCount(stage, operands.len()));
            }
            if let Some(operand) = operands.iter().find(|o| !is_name(o.as_bytes())) {
                return Err(bad(operand));
            }
        }
        Operands::ArchKeyring | Operands::HelperCacheFile => {
            let [operand] = operands else {
                return Err(GuardError::OperandCount(stage, operands.len()));
            };
            let bytes = operand.as_bytes();
            if stage.operands() == Operands::ArchKeyring {
                if bytes != ARCH_KEYRING.repo_pkg().to_string().as_bytes() {
                    return Err(bad(operand));
                }
            } else {
                let id = helper_cache_file_id(bytes).ok_or_else(|| bad(operand))?;
                transaction.check(stage, id, bytes)?;
            }
        }
    }
    Ok(())
}
