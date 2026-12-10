//! Command-line flags, parsed by hand like the other Hyprnux apps: both
//! `--flag value` and `--flag=value`, and any flag this app doesn't know is
//! an error (exit code 2), never a window.
//!
//! A page may be asked for too: `--search <text>`, and links
//! (`hyprnux-store://app/<id>`, `hyprnux-store://updates`,
//! `appstream:<id>`, a `.flatpakref` as a `file://` URI or a plain path),
//! read by `link.rs`'s one parser. As with
//! another launch's `Open`, the last request on the line is the page shown;
//! a link that does not parse refuses the whole line.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use hyprnux_i18n::locale::parse_tag;

use crate::catalog::listing::Filters;
use crate::ident::{AppId, PackageName};
use crate::link::{self, LinkError, OpenRequest};
use crate::ui::format::Day;
use crate::ui::history::QaPage;
use crate::ui::level::Level;
use crate::ui::refine::Open;
#[cfg(all(debug_assertions, feature = "net"))]
use crate::ui::welcome;
#[cfg(debug_assertions)]
use crate::ui::{activity, cards, categories, discover, installed, nav, review, search, sources};

/// An A/B axis a `--variant <axis>=<value>` may pick: the values it accepts.
/// Axes exist only while a design choice is open; they are listed in
/// [`AXES`] and removed once the choice is made. Debug builds only, like the
/// flag.
#[cfg(debug_assertions)]
pub struct Axis {
    pub name: &'static str,
    pub values: &'static [&'static str],
}

/// The open A/B axes; the first value of each is its default.
#[cfg(debug_assertions)]
pub const AXES: &[Axis] = &[
    Axis {
        name: "sidebar",
        values: nav::Layout::VARIANTS,
    },
    Axis {
        name: "results",
        values: search::Layout::VARIANTS,
    },
    Axis {
        name: "pill",
        values: cards::Pill::VARIANTS,
    },
    Axis {
        name: "discover",
        values: discover::Layout::VARIANTS,
    },
    Axis {
        name: "cards",
        values: categories::Cards::VARIANTS,
    },
    Axis {
        name: "pick",
        values: cards::Mark::VARIANTS,
    },
    Axis {
        name: "review",
        values: review::Layout::VARIANTS,
    },
    Axis {
        name: "recent",
        values: installed::Recent::VARIANTS,
    },
    Axis {
        name: "activity",
        values: activity::Mode::VARIANTS,
    },
    Axis {
        name: "activity_badge",
        values: activity::BadgeStyle::VARIANTS,
    },
    Axis {
        name: "sources",
        values: sources::Placement::VARIANTS,
    },
    // The Flathub card exists only with the network seam.
    #[cfg(feature = "net")]
    Axis {
        name: "flathub-offer",
        values: welcome::Offer::VARIANTS,
    },
];

/// The `--variant` picks of one run: axis name to chosen value. An axis not
/// picked is absent and keeps its default; a release build, which has no
/// `--variant`, never has one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Variants(BTreeMap<String, String>);

impl Variants {
    /// The value picked for `axis`, if any.
    pub fn get(&self, axis: &str) -> Option<&str> {
        self.0.get(axis).map(String::as_str)
    }
}

/// `--theme`: the QA override of the desktop's dark/light choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeOverride {
    Dark,
    Light,
}

impl ThemeOverride {
    pub fn is_dark(self) -> bool {
        self == Self::Dark
    }
}

/// `--qa-flathub` (debug builds only): where Flathub is drawn as being,
/// whatever the system and the person have, so each card and Sources line
/// can be captured. For display only: nothing is read, added or kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(debug_assertions), expect(dead_code))] // only a debug build parses it
pub enum QaFlathub {
    /// Nowhere: the card shows.
    None,
    /// The system's only: the card's system variant shows.
    System,
    /// The person's: no card.
    User,
    /// The person's and the system's: no card.
    Both,
    /// Nowhere, and the card was declined: no card.
    Declined,
    /// A remote named `flathub` that is not Flathub: no card.
    Foreign,
    /// No Flatpak at all: the card that turns it on, no
    /// Flatpak source.
    Absent,
}

/// What the command line asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// `--theme dark|light`: renders this run in that scheme whatever the
    /// desktop says.
    pub theme: Option<ThemeOverride>,
    /// `--lang <tag>`: the interface language, instead of the desktop's.
    pub lang: Option<String>,
    /// `--qa-no-window-tags`: this run never dispatches to the compositor
    /// (no dark/light tag, no glass preset), whatever the session.
    pub qa_no_window_tags: bool,
    /// Every `--variant <axis>=<value>` (debug builds only: empty in a
    /// release build).
    pub variants: Variants,
    /// `--qa-appstream-dir <dir>` (debug builds only): the AppStream folder
    /// read instead of the system's. Absolute, without `..`.
    pub qa_appstream_dir: Option<PathBuf>,
    /// `--qa-page <route>` (debug builds only: always `None` in a release
    /// build): the screen the window opens on (and, for a search, its text).
    pub qa_page: Option<QaPage>,
    /// `--qa-open sort|filters` (debug builds only): the category page or
    /// search opens with that tool's menu or window already open.
    pub qa_open: Open,
    /// `--qa-filters free` or `picks` (debug builds only): the page the
    /// window opens on (a category or a search) starts with these filters
    /// on. `picks` is refused without a `--qa-editorial-dir` to pick from.
    pub qa_filters: Option<Filters>,
    /// `--qa-level basic|advanced` (debug builds only): the disclosure
    /// level, fixed: Settings' `showAdvanced` is then neither read nor
    /// followed (`settings_level`).
    pub qa_level: Option<Level>,
    /// `--qa-flathub none|system|user|both|declined|foreign|absent` (debug
    /// builds only): where Flathub is drawn as being ([`QaFlathub`]).
    pub qa_flathub: Option<QaFlathub>,
    /// `--qa-siglevel required|unknown` (debug builds only): the app page's
    /// safety line is drawn as if pacman's `SigLevel` were this, whatever
    /// it is. For display only: nothing is read or written. `true` is
    /// `required`.
    pub qa_siglevel: Option<bool>,
    /// `--qa-date YYYY-MM-DD` (debug builds only): Discover's overline
    /// shows this day instead of today, so a capture is the same on every
    /// run.
    pub qa_date: Option<Day>,
    /// `--qa-open-review <app id>` (debug builds only): the window opens on
    /// that app's page and, once the catalog is built, its install review
    /// opens, or its removal's when the app is installed (the plan is made,
    /// nothing is confirmed).
    pub qa_open_review: Option<AppId>,
    /// `--qa-sim <fixture.json>` (debug builds only; the field itself is
    /// not in a release build): every action the window starts is the
    /// fixture's script, planned by a sim (`runners::sim_script`). A fixture
    /// that cannot be used stops the run before the window. Absolute,
    /// without `..`.
    #[cfg(debug_assertions)]
    pub qa_sim: Option<PathBuf>,
    /// `--qa-confirm-review` (debug builds only; the field itself is not in
    /// a release build): the review `--qa-open-review` opens is confirmed
    /// by the window once its plan is made, as a press of « Installer »
    /// would, so a bench reaches the screens after it with no input. Taken
    /// only with `--qa-open-review` and `--qa-sim`.
    #[cfg(debug_assertions)]
    pub qa_confirm_review: bool,
    /// `--qa-queue all|store|community` (debug builds only; the field
    /// itself is not in a release build): once the Updates screen's list is
    /// read, the window starts that queue as « Tout mettre à jour » (the
    /// system and the store's apps, or the store's apps alone) or the
    /// community group's button would, and confirms the system's review it opens, so
    /// a bench reaches the queue under way with no input. Taken only with
    /// `--qa-sim`.
    #[cfg(debug_assertions)]
    pub qa_queue: Option<crate::ui::updates::queue::Scope>,
    /// `--qa-editorial-dir <dir>` (debug builds only): the editorial file
    /// read is this folder's `editorial.json` alone, never the system's,
    /// with every check of the system one. Absolute, without `..`.
    pub qa_editorial_dir: Option<PathBuf>,
    /// `--search <text>` or a link: the page asked for, the last one on the
    /// line. Opened in the store already running if there is one, else in
    /// this window once it shows.
    pub open: Option<OpenRequest>,
}

/// The outcome of a well-formed command line.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Open the window with these options.
    Run(Options),
    /// `--help`/`-h`: print [`help_text`] and exit 0.
    Help,
    /// `--check-locales`: check the translation catalogs and exit, with no
    /// window.
    CheckLocales,
    /// `--check-sources`: detect the package managers as the app does,
    /// print the report as JSON and exit, with no window. Its `aur` line is
    /// `"aur": "installed"` or `"aur": "not-installed"` (the AUR install's
    /// entry point, read as the window's AUR gate reads it), and
    /// `aurMissing` its installed path when it is missing.
    CheckSources,
    /// `--check-catalog`: build the catalog as the app does, print its
    /// counts as JSON and exit, with no window. `--lang`,
    /// `--qa-appstream-dir` and `--qa-editorial-dir` apply.
    CheckCatalog(Options),
    /// `--check-updates`: the scheduled update check (unless `updates.mode`
    /// is `off`): the private copy of the sync databases prepared, then
    /// refreshed from the mirrors in a release build with the network built
    /// in unless offline or on a metered link, the list written to the
    /// state folder's `updates.json`, the report printed as JSON, with no
    /// window. Refused as root. With `--await-open` (`await_open`), the
    /// notification carries « Open » and the process waits for it after
    /// the report, bounded; without it, no action and no wait.
    CheckUpdates { await_open: bool },
    /// `--apply-schedule`: the settings' update schedule written as the
    /// updates timer's drop-in in the user's config folder, systemd told
    /// when it changed, the report printed as JSON, with no window. Refused
    /// as root.
    ApplySchedule,
    /// `--auto-update`: with `updates.mode = install-apps`, the person's
    /// own Flatpak apps updated by themselves when nothing holds them back
    /// (`src/autoupdate/install.rs`), the report printed as JSON, with no
    /// window. Refused as root; without the `net` feature it does nothing.
    AutoUpdate,
    /// `--install-headless <name> --json-lines`.
    InstallHeadless(PackageName),
    /// `--plan <name> --json`.
    Plan(PackageName),
    /// `--activation-service`: one cycle of the user service that answers
    /// the pages of the activation entries (`src/activation/service.rs`),
    /// with no window and never as root. With `--settle` (`settle`) it only
    /// recovers the state a dead service left, and exits.
    ActivationService { settle: bool },
}

/// Why a command line was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum CliError {
    /// An argument that is not valid UTF-8 (shown lossily).
    NotUnicode(String),
    UnknownFlag(String),
    MissingValue(&'static str),
    BadTheme(String),
    BadLang(String),
    /// A `--variant` that is not `<axis>=<value>` of an open axis (debug
    /// builds only, like the flag).
    #[cfg(debug_assertions)]
    BadVariant(String),
    /// A `--qa-page` value that is not a route (debug builds only, like the
    /// flag).
    #[cfg(debug_assertions)]
    BadQaPage(String),
    /// A `--qa-open`, `--qa-filters`, `--qa-level`, `--qa-flathub`,
    /// `--qa-siglevel` or `--qa-date` value that is not one it takes (debug
    /// builds only, like the flags).
    #[cfg(debug_assertions)]
    BadQa(&'static str, &'static str, String),
    /// `--qa-filters picks` with no `--qa-editorial-dir`: nothing would be
    /// kept (debug builds only, like the flags).
    #[cfg(debug_assertions)]
    QaPicksFilterWithoutEditorial,
    /// A `--qa-appstream-dir` or `--qa-editorial-dir` (the flag) that is not
    /// absolute or holds `..` (debug builds only, like the flags).
    #[cfg(debug_assertions)]
    BadQaDir(&'static str, String),
    /// A `--qa-sim` fixture that is not an absolute path or holds `..`
    /// (debug builds only, like the flag).
    #[cfg(debug_assertions)]
    BadQaFile(&'static str, String),
    /// `--qa-confirm-review` without both `--qa-open-review` and `--qa-sim`
    /// (debug builds only, like the flag).
    #[cfg(debug_assertions)]
    QaConfirmReviewAlone,
    /// `--qa-queue` without `--qa-sim` (debug builds only, like the flag).
    #[cfg(debug_assertions)]
    QaQueueWithoutSim,
    /// Two `--check-*` flags: each is a run of its own.
    TwoChecks,
    /// An argument that is not a link the store opens. In a release build
    /// the message leaves the text out (a link is the person's).
    BadLink(String, LinkError),
    /// A page asked for with a `--check-*` run, which opens no window.
    LinkWithCheck,
    /// `--await-open` without `--check-updates`, or with another check.
    AwaitOpenAlone,
    /// A headless line that is not exactly a mode, its name and its JSON
    /// flag.
    HeadlessUsage,
    /// A headless name pacman would not take.
    BadPackageName,
    /// The activation service's line is exactly `--activation-service`,
    /// with `--settle` after it or not.
    ActivationUsage,
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotUnicode(arg) => write!(f, "argument '{arg}' is not valid UTF-8"),
            Self::UnknownFlag(flag) => write!(f, "unknown option '{flag}'"),
            Self::MissingValue(flag) => write!(f, "{flag} needs a value"),
            Self::BadTheme(value) => write!(f, "--theme expects dark or light, got '{value}'"),
            Self::BadLang(value) => write!(f, "--lang expects a language tag, got '{value}'"),
            #[cfg(debug_assertions)]
            Self::BadVariant(why) => write!(f, "--variant {why}"),
            #[cfg(debug_assertions)]
            Self::BadQaPage(value) => write!(
                f,
                "--qa-page expects discover, category:<id>, updates, installed, \
                 system, activity, sources, search:<text> or app:<app id>, got '{value}'"
            ),
            #[cfg(debug_assertions)]
            Self::BadQa(flag, expects, value) => {
                write!(f, "{flag} expects {expects}, got '{value}'")
            }
            #[cfg(debug_assertions)]
            Self::QaPicksFilterWithoutEditorial => write!(
                f,
                "--qa-filters picks needs --qa-editorial-dir: no app is picked"
            ),
            #[cfg(debug_assertions)]
            Self::BadQaDir(flag, value) => write!(
                f,
                "{flag} expects an absolute folder without '..', got '{value}'"
            ),
            #[cfg(debug_assertions)]
            Self::BadQaFile(flag, value) => write!(
                f,
                "{flag} expects an absolute file path without '..', got '{value}'"
            ),
            #[cfg(debug_assertions)]
            Self::QaQueueWithoutSim => write!(
                f,
                "{FLAG_QA_QUEUE} needs {FLAG_QA_SIM}: it only starts a simulated queue"
            ),
            #[cfg(debug_assertions)]
            Self::QaConfirmReviewAlone => write!(
                f,
                "{FLAG_QA_CONFIRM_REVIEW} needs both {FLAG_QA_OPEN_REVIEW} and {FLAG_QA_SIM}: \
                 it only confirms a simulated review"
            ),
            Self::TwoChecks => write!(
                f,
                "{FLAG_CHECK_LOCALES}, {FLAG_CHECK_SOURCES}, {FLAG_CHECK_CATALOG}, \
                 {FLAG_CHECK_UPDATES}, {FLAG_APPLY_SCHEDULE} and {FLAG_AUTO_UPDATE} are \
                 separate runs"
            ),
            Self::BadLink(value, why) => write!(
                f,
                "'{}' is not a link the store opens ({why}); it takes \
                 hyprnux-store://app/<id>, hyprnux-store://updates, appstream:<id> \
                 or a .flatpakref",
                link::shown(value)
            ),
            Self::LinkWithCheck => write!(
                f,
                "{FLAG_SEARCH} and links open a page; a --check-* run opens no window"
            ),
            Self::AwaitOpenAlone => {
                write!(f, "{FLAG_AWAIT_OPEN} goes with {FLAG_CHECK_UPDATES} alone")
            }
            Self::HeadlessUsage => write!(
                f,
                "a headless run is exactly {FLAG_INSTALL_HEADLESS} <name> {FLAG_JSON_LINES} \
                 or {FLAG_PLAN} <name> {FLAG_JSON}, nothing else on the line"
            ),
            // The name is not echoed: it came from another program.
            Self::BadPackageName => write!(f, "the package name is not one pacman takes"),
            Self::ActivationUsage => write!(
                f,
                "the service line is exactly {FLAG_ACTIVATION_SERVICE}, or \
                 {FLAG_ACTIVATION_SERVICE} {FLAG_SETTLE}, nothing else on the line"
            ),
        }
    }
}

/// Every flag the parser accepts. `--help`'s text and the tests are held to
/// this list; the parser matches on the same constants.
const FLAG_THEME: &str = "--theme";
const FLAG_LANG: &str = "--lang";
const FLAG_SEARCH: &str = "--search";
const FLAG_CHECK_LOCALES: &str = "--check-locales";
const FLAG_CHECK_SOURCES: &str = "--check-sources";
const FLAG_CHECK_CATALOG: &str = "--check-catalog";
const FLAG_CHECK_UPDATES: &str = "--check-updates";
const FLAG_AWAIT_OPEN: &str = "--await-open";
const FLAG_APPLY_SCHEDULE: &str = "--apply-schedule";
const FLAG_AUTO_UPDATE: &str = "--auto-update";
/// Debug builds only: a release binary does not hold the string
/// (`scripts/check-release-no-sim.sh` proves it).
#[cfg(debug_assertions)]
const FLAG_QA_APPSTREAM_DIR: &str = "--qa-appstream-dir";
#[cfg(debug_assertions)]
const FLAG_QA_OPEN: &str = "--qa-open";
#[cfg(debug_assertions)]
const FLAG_QA_FILTERS: &str = "--qa-filters";
#[cfg(debug_assertions)]
const FLAG_QA_LEVEL: &str = "--qa-level";
#[cfg(debug_assertions)]
const FLAG_QA_FLATHUB: &str = "--qa-flathub";
#[cfg(debug_assertions)]
const FLAG_QA_SIGLEVEL: &str = "--qa-siglevel";
#[cfg(debug_assertions)]
const FLAG_QA_DATE: &str = "--qa-date";
#[cfg(debug_assertions)]
const FLAG_QA_EDITORIAL_DIR: &str = "--qa-editorial-dir";
#[cfg(debug_assertions)]
const FLAG_QA_OPEN_REVIEW: &str = "--qa-open-review";
#[cfg(debug_assertions)]
const FLAG_QA_SIM: &str = "--qa-sim";
#[cfg(debug_assertions)]
const FLAG_QA_CONFIRM_REVIEW: &str = "--qa-confirm-review";
#[cfg(debug_assertions)]
const FLAG_QA_QUEUE: &str = "--qa-queue";
#[cfg(debug_assertions)]
const FLAG_QA_PAGE: &str = "--qa-page";
#[cfg(debug_assertions)]
const FLAG_VARIANT: &str = "--variant";
const FLAG_QA_NO_WINDOW_TAGS: &str = "--qa-no-window-tags";
const FLAG_INSTALL_HEADLESS: &str = "--install-headless";
const FLAG_PLAN: &str = "--plan";
const FLAG_ACTIVATION_SERVICE: &str = "--activation-service";
const FLAG_SETTLE: &str = "--settle";
const FLAG_JSON: &str = "--json";
const FLAG_JSON_LINES: &str = "--json-lines";
const FLAG_HELP: &str = "--help";
const FLAG_HELP_SHORT: &str = "-h";

/// Parses the arguments after the program name. A debug build checks each
/// `--variant` against the real axis list; a release build knows no variant.
pub fn parse(args: &[String]) -> Result<Command, CliError> {
    parse_with(
        args,
        #[cfg(debug_assertions)]
        AXES,
    )
}

/// [`parse`] over the raw process arguments: one that is not valid UTF-8 is
/// refused (exit 2) instead of panicking, unless `--help` is also on the
/// line, which wins over everything.
pub fn parse_os(args: impl IntoIterator<Item = OsString>) -> Result<Command, CliError> {
    let mut strings = Vec::new();
    let mut not_unicode = None;
    for arg in args {
        match arg.into_string() {
            Ok(arg) => strings.push(arg),
            Err(raw) => {
                not_unicode.get_or_insert_with(|| raw.to_string_lossy().into_owned());
            }
        }
    }
    match not_unicode {
        // A headless line has no `--help` that wins: it is refused whole.
        Some(arg) if !wants_help(&strings) || is_headless(&strings) => {
            Err(CliError::NotUnicode(arg))
        }
        _ => parse(&strings),
    }
}

/// The flag of `arg`, its inline value cut off (`--flag=value`).
fn flag_of(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
        _ => (arg, None),
    }
}

/// A headless mode or its JSON flag is on the line: the line is parsed as
/// a headless one ([`parse_headless`]), before `--help`.
fn is_headless(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(
            flag_of(arg).0,
            FLAG_INSTALL_HEADLESS | FLAG_PLAN | FLAG_JSON | FLAG_JSON_LINES
        )
    })
}

/// `--install-headless <name> --json-lines` or `--plan <name> --json`, in
/// any order, each mode's value inline or next: anything more, less or
/// else is [`CliError::HeadlessUsage`], a name pacman would not take
/// [`CliError::BadPackageName`].
fn parse_headless(args: &[String]) -> Result<Command, CliError> {
    let mut mode: Option<(&str, &str)> = None;
    let mut json: Option<&str> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match flag_of(arg) {
            (flag @ (FLAG_INSTALL_HEADLESS | FLAG_PLAN), inline) if mode.is_none() => {
                let value = match inline {
                    Some(value) => value,
                    None => iter.next().ok_or(CliError::HeadlessUsage)?,
                };
                mode = Some((flag, value));
            }
            (flag @ (FLAG_JSON | FLAG_JSON_LINES), None) if json.is_none() => json = Some(flag),
            _ => return Err(CliError::HeadlessUsage),
        }
    }
    let (flag, value) = mode.ok_or(CliError::HeadlessUsage)?;
    let wanted = if flag == FLAG_PLAN {
        FLAG_JSON
    } else {
        FLAG_JSON_LINES
    };
    if json != Some(wanted) {
        return Err(CliError::HeadlessUsage);
    }
    let name: PackageName = value.parse().map_err(|_| CliError::BadPackageName)?;
    Ok(if flag == FLAG_PLAN {
        Command::Plan(name)
    } else {
        Command::InstallHeadless(name)
    })
}

/// `--activation-service` or `--settle`: the line is the service's
/// ([`parse_activation`]).
fn is_activation(args: &[String]) -> bool {
    args.iter()
        .any(|arg| matches!(flag_of(arg).0, FLAG_ACTIVATION_SERVICE | FLAG_SETTLE))
}

/// `--activation-service` or `--activation-service --settle`: anything more,
/// less or else is [`CliError::ActivationUsage`].
fn parse_activation(args: &[String]) -> Result<Command, CliError> {
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [FLAG_ACTIVATION_SERVICE] => Ok(Command::ActivationService { settle: false }),
        [FLAG_ACTIVATION_SERVICE, FLAG_SETTLE] => Ok(Command::ActivationService { settle: true }),
        _ => Err(CliError::ActivationUsage),
    }
}

fn wants_help(args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg == FLAG_HELP || arg == FLAG_HELP_SHORT)
}

/// [`parse`], with the axis list a debug build checks `--variant` against
/// (the tests pass their own); a release build takes none.
fn parse_with(
    args: &[String],
    #[cfg(debug_assertions)] axes: &[Axis],
) -> Result<Command, CliError> {
    // A headless line is exactly what Settings runs: nothing else, not even
    // `--help`, goes with it.
    if is_headless(args) {
        return parse_headless(args);
    }
    // `--help` wins over everything else on the line, even a bad flag.
    if wants_help(args) {
        return Ok(Command::Help);
    }
    // The service's line is exactly its flags.
    if is_activation(args) {
        return parse_activation(args);
    }
    let mut options = Options::default();
    let mut checks = Vec::new();
    let mut await_open = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        match flag {
            FLAG_THEME => {
                let value = value_of(FLAG_THEME, inline, &mut iter)?;
                options.theme = Some(match value.as_str() {
                    "dark" => ThemeOverride::Dark,
                    "light" => ThemeOverride::Light,
                    _ => return Err(CliError::BadTheme(value)),
                });
            }
            FLAG_CHECK_LOCALES | FLAG_CHECK_SOURCES | FLAG_CHECK_CATALOG | FLAG_CHECK_UPDATES
            | FLAG_APPLY_SCHEDULE | FLAG_AUTO_UPDATE
                if inline.is_none() =>
            {
                if !checks.contains(&flag) {
                    checks.push(flag);
                }
            }
            #[cfg(debug_assertions)]
            FLAG_QA_APPSTREAM_DIR => {
                let value = value_of(FLAG_QA_APPSTREAM_DIR, inline, &mut iter)?;
                options.qa_appstream_dir = Some(plain_absolute(FLAG_QA_APPSTREAM_DIR, &value)?);
            }
            #[cfg(debug_assertions)]
            FLAG_QA_EDITORIAL_DIR => {
                let value = value_of(FLAG_QA_EDITORIAL_DIR, inline, &mut iter)?;
                options.qa_editorial_dir = Some(plain_absolute(FLAG_QA_EDITORIAL_DIR, &value)?);
            }
            #[cfg(debug_assertions)]
            FLAG_QA_OPEN_REVIEW => {
                let value = value_of(FLAG_QA_OPEN_REVIEW, inline, &mut iter)?;
                options.qa_open_review = Some(
                    value
                        .parse::<AppId>()
                        .map_err(|_| CliError::BadQa(FLAG_QA_OPEN_REVIEW, "an app id", value))?,
                );
            }
            #[cfg(debug_assertions)]
            FLAG_QA_SIM => {
                let value = value_of(FLAG_QA_SIM, inline, &mut iter)?;
                options.qa_sim = Some(
                    plain_absolute(FLAG_QA_SIM, &value)
                        .map_err(|_| CliError::BadQaFile(FLAG_QA_SIM, value))?,
                );
            }
            #[cfg(debug_assertions)]
            FLAG_QA_CONFIRM_REVIEW if inline.is_none() => options.qa_confirm_review = true,
            #[cfg(debug_assertions)]
            FLAG_QA_QUEUE => {
                use crate::ui::updates::queue::Scope;
                let value = value_of(FLAG_QA_QUEUE, inline, &mut iter)?;
                options.qa_queue = Some(match value.as_str() {
                    "all" => Scope::Everything,
                    "store" => Scope::Store,
                    "community" => Scope::Community,
                    _ => {
                        return Err(CliError::BadQa(
                            FLAG_QA_QUEUE,
                            "all, store or community",
                            value,
                        ))
                    }
                });
            }
            #[cfg(debug_assertions)]
            FLAG_QA_OPEN => {
                let value = value_of(FLAG_QA_OPEN, inline, &mut iter)?;
                match value.as_str() {
                    "sort" => options.qa_open.sort = true,
                    "filters" => options.qa_open.filters = true,
                    _ => return Err(CliError::BadQa(FLAG_QA_OPEN, "sort or filters", value)),
                }
            }
            #[cfg(debug_assertions)]
            FLAG_QA_FILTERS => {
                let value = value_of(FLAG_QA_FILTERS, inline, &mut iter)?;
                match value.as_str() {
                    "free" => {
                        options.qa_filters = Some(Filters {
                            free_only: true,
                            ..Filters::default()
                        })
                    }
                    "picks" => {
                        options.qa_filters = Some(Filters {
                            picks_only: true,
                            ..Filters::default()
                        })
                    }
                    _ => return Err(CliError::BadQa(FLAG_QA_FILTERS, "free or picks", value)),
                }
            }
            #[cfg(debug_assertions)]
            FLAG_QA_LEVEL => {
                let value = value_of(FLAG_QA_LEVEL, inline, &mut iter)?;
                options.qa_level = Some(match value.as_str() {
                    "basic" => Level::Basic,
                    "advanced" => Level::Advanced,
                    _ => return Err(CliError::BadQa(FLAG_QA_LEVEL, "basic or advanced", value)),
                });
            }
            #[cfg(debug_assertions)]
            FLAG_QA_FLATHUB => {
                let value = value_of(FLAG_QA_FLATHUB, inline, &mut iter)?;
                options.qa_flathub = Some(match value.as_str() {
                    "none" => QaFlathub::None,
                    "system" => QaFlathub::System,
                    "user" => QaFlathub::User,
                    "both" => QaFlathub::Both,
                    "declined" => QaFlathub::Declined,
                    "foreign" => QaFlathub::Foreign,
                    "absent" => QaFlathub::Absent,
                    _ => {
                        return Err(CliError::BadQa(
                            FLAG_QA_FLATHUB,
                            "none, system, user, both, declined, foreign or absent",
                            value,
                        ))
                    }
                });
            }
            #[cfg(debug_assertions)]
            FLAG_QA_SIGLEVEL => {
                let value = value_of(FLAG_QA_SIGLEVEL, inline, &mut iter)?;
                options.qa_siglevel = Some(match value.as_str() {
                    "required" => true,
                    "unknown" => false,
                    _ => {
                        return Err(CliError::BadQa(
                            FLAG_QA_SIGLEVEL,
                            "required or unknown",
                            value,
                        ))
                    }
                });
            }
            #[cfg(debug_assertions)]
            FLAG_QA_DATE => {
                let value = value_of(FLAG_QA_DATE, inline, &mut iter)?;
                options.qa_date = Some(Day::parse_iso(&value).ok_or(CliError::BadQa(
                    FLAG_QA_DATE,
                    "a day as YYYY-MM-DD",
                    value,
                ))?);
            }
            #[cfg(debug_assertions)]
            FLAG_QA_PAGE => {
                let value = value_of(FLAG_QA_PAGE, inline, &mut iter)?;
                options.qa_page = Some(
                    value
                        .parse::<QaPage>()
                        .map_err(|_| CliError::BadQaPage(value))?,
                );
            }
            FLAG_QA_NO_WINDOW_TAGS if inline.is_none() => options.qa_no_window_tags = true,
            FLAG_AWAIT_OPEN if inline.is_none() => await_open = true,
            FLAG_LANG => {
                let value = value_of(FLAG_LANG, inline, &mut iter)?;
                if parse_tag(&value).is_none() {
                    return Err(CliError::BadLang(value));
                }
                options.lang = Some(value);
            }
            #[cfg(debug_assertions)]
            FLAG_VARIANT => {
                let value = value_of(FLAG_VARIANT, inline, &mut iter)?;
                let (axis, choice) = parse_variant(&value, axes)?;
                options.variants.0.insert(axis, choice);
            }
            FLAG_SEARCH => {
                let value = value_of(FLAG_SEARCH, inline, &mut iter)?;
                options.open =
                    Some(link::search(&value).map_err(|why| CliError::BadLink(value, why))?);
            }
            _ if arg.starts_with('-') => return Err(CliError::UnknownFlag(arg.clone())),
            _ => {
                let request = link::parse_argument(arg, || std::env::current_dir().ok())
                    .map_err(|why| CliError::BadLink(arg.clone(), why))?;
                options.open = Some(request);
            }
        }
    }
    // The picks filter with no editorial file of the run's own is a page
    // the developer's system decides: refused, not quietly dropped
    // (whatever the order of flags).
    #[cfg(debug_assertions)]
    if options.qa_filters.as_ref().is_some_and(|f| f.picks_only)
        && options.qa_editorial_dir.is_none()
    {
        return Err(CliError::QaPicksFilterWithoutEditorial);
    }
    // Confirming is only ever of a review the run opened, in a simulation.
    #[cfg(debug_assertions)]
    if options.qa_confirm_review && (options.qa_open_review.is_none() || options.qa_sim.is_none()) {
        return Err(CliError::QaConfirmReviewAlone);
    }
    // A queue is only ever started over a simulation.
    #[cfg(debug_assertions)]
    if options.qa_queue.is_some() && options.qa_sim.is_none() {
        return Err(CliError::QaQueueWithoutSim);
    }
    if options.open.is_some() && !checks.is_empty() {
        return Err(CliError::LinkWithCheck);
    }
    if await_open && checks[..] != [FLAG_CHECK_UPDATES] {
        return Err(CliError::AwaitOpenAlone);
    }
    match checks[..] {
        [] => Ok(Command::Run(options)),
        [FLAG_CHECK_LOCALES] => Ok(Command::CheckLocales),
        [FLAG_CHECK_SOURCES] => Ok(Command::CheckSources),
        [FLAG_CHECK_CATALOG] => Ok(Command::CheckCatalog(options)),
        [FLAG_CHECK_UPDATES] => Ok(Command::CheckUpdates { await_open }),
        [FLAG_APPLY_SCHEDULE] => Ok(Command::ApplySchedule),
        [FLAG_AUTO_UPDATE] => Ok(Command::AutoUpdate),
        _ => Err(CliError::TwoChecks),
    }
}

/// `flag`'s `value` as an absolute path with no `..` component (an inner
/// `.` is dropped, as `Path` reads it).
#[cfg(debug_assertions)]
fn plain_absolute(flag: &'static str, value: &str) -> Result<PathBuf, CliError> {
    use std::path::Component;
    let path = PathBuf::from(value);
    let plain = path.is_absolute()
        && path
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)));
    if plain {
        Ok(path)
    } else {
        Err(CliError::BadQaDir(flag, value.to_string()))
    }
}

/// The value of `flag`: the inline `=value`, else the next argument.
fn value_of<'a>(
    flag: &'static str,
    inline: Option<String>,
    rest: &mut impl Iterator<Item = &'a String>,
) -> Result<String, CliError> {
    inline
        .or_else(|| rest.next().cloned())
        .ok_or(CliError::MissingValue(flag))
}

/// `<axis>=<value>`, both known to `axes`.
#[cfg(debug_assertions)]
fn parse_variant(raw: &str, axes: &[Axis]) -> Result<(String, String), CliError> {
    let Some((axis, choice)) = raw.split_once('=') else {
        return Err(CliError::BadVariant(format!(
            "expects <axis>=<value>, got '{raw}'"
        )));
    };
    let Some(known) = axes.iter().find(|known| known.name == axis) else {
        let names: Vec<&str> = axes.iter().map(|known| known.name).collect();
        let list = if names.is_empty() {
            "none yet".to_string()
        } else {
            names.join(", ")
        };
        return Err(CliError::BadVariant(format!(
            "unknown axis '{axis}' (known: {list})"
        )));
    };
    if !known.values.contains(&choice) {
        return Err(CliError::BadVariant(format!(
            "{axis} expects one of {}, got '{choice}'",
            known.values.join(", ")
        )));
    }
    Ok((axis.to_string(), choice.to_string()))
}

/// `--help`'s output: every flag this binary accepts.
pub fn help_text() -> String {
    let mut text = "\
Usage: hyprnux-store [OPTIONS] [LINK...]

A link opens a page: hyprnux-store://app/<id>, hyprnux-store://updates
(the Updates screen), appstream:<id> or a .flatpakref (a file:// URI or a
path) naming Flathub. In a store already running if there is one; the last
page asked for on the line is shown.

Options:
  --theme dark|light      Render in this scheme instead of the desktop's
  --lang <tag>            Interface language (for example fr or pt-BR)
  --search <text>         Open the search for this text
  --check-locales         Check the translation catalogs and exit (no window)
  --check-sources         Detect the package managers, print the report as
                          JSON and exit (no window). Its line \"aur\":
                          \"installed\" or \"not-installed\" says whether
                          the AUR install is there; \"aurMissing\" names
                          its entry point when it is missing
  --check-catalog         Build the catalog, print its counts as JSON and
                          exit (no window)
  --check-updates         Look for updates (unless the settings say off),
                          write the list to the state folder, print the
                          report as JSON and exit (no window, never as root)
  --await-open            With --check-updates only: the notification gets
                          an Open button, and the check waits up to 8 hours
                          for it before it exits
  --apply-schedule        Write the update schedule of the settings as the
                          update timer's drop-in, print the report as JSON
                          and exit (no window, never as root)
  --auto-update           When the settings say so, update your own Flatpak
                          apps that need nothing more from you, print the
                          report as JSON and exit (no window, never as root)
  --install-headless <name> --json-lines
                          Install one package of the Store's short list with
                          no window, as Settings does: the password prompt,
                          then one JSON line per step (never as root)
  --plan <name> --json    Plan the install of one package of that list, print
                          the plan as JSON and exit (no window, no network)
  --activation-service [--settle]
                          Answer the pages of the packages the Store turns on
                          (a service of your session, never as root); with
                          --settle it only closes a run that was cut short
  --qa-no-window-tags     QA: never dispatch window tags or glass presets to
                          the compositor
"
    .to_string();
    #[cfg(debug_assertions)]
    text.push_str(
        "\
  --qa-appstream-dir <dir>
                          QA (debug builds): read the AppStream catalogs
                          from this folder instead of the system's
  --qa-open sort|filters  QA (debug builds): a category page or a search
                          opens with that menu or window open (repeatable)
  --qa-filters free|picks QA (debug builds): the page opened on starts
                          with this filter on; picks needs --qa-editorial-dir
  --qa-level basic|advanced
                          QA (debug builds): the disclosure level
  --qa-flathub none|system|user|both|declined|foreign|absent
                          QA (debug builds): draw Flathub as being there
                          (display only)
  --qa-siglevel required|unknown
                          QA (debug builds): draw an app page's safety line
                          as if pacman's SigLevel were this (display only)
  --qa-date YYYY-MM-DD    QA (debug builds): Discover's overline shows this
                          day instead of today
  --qa-editorial-dir <dir>
                          QA (debug builds): read the editorial file from
                          this folder alone; the run stops if it is refused
  --qa-open-review <app id>
                          QA (debug builds): open on that app's page and
                          show its install review, or its removal's when it
                          is installed (nothing is confirmed)
  --qa-sim <fixture.json> QA (debug builds): every action the window starts
                          is that fixture's script, planned by a sim;
                          nothing real is ever run, and a fixture that
                          cannot be used stops the run
  --qa-confirm-review     QA (debug builds): with --qa-open-review and
                          --qa-sim only, confirm that review once its plan
                          is made, as a press of its button would
  --qa-queue all|store|community
                          QA (debug builds): with --qa-sim only, start the
                          Updates screen's queue once its list is read, and
                          confirm the system's review it opens
  --variant <axis>=<value>
                          QA (debug builds): pick a design variant
                          (repeatable):
                            sidebar=tinted|quiet|plain  results=rows|tiles
                            pill=page|disabled
                            discover=hero|magazine|mosaic
                            cards=feature|tile|row
                            pick=badge|accent|text
                            review=sheet|dialog  recent=few|last
                            activity=page|sheet|sidebar
                            activity_badge=ring|label
                            sources=sidebar|installed
                            flathub-offer=banner|card-only
                            (the first is the default)
  --qa-page <route>       QA (debug builds): open on a screen: discover,
                          category:<id>, updates, installed, system,
                          activity, sources, search:<text>, app:<app id>
",
    );
    text.push_str("  -h, --help              Show this help\n");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(debug_assertions)]
    const TEST_AXES: &[Axis] = &[Axis {
        name: "card",
        values: &["flat", "raised"],
    }];

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn run(list: &[&str]) -> Result<Options, CliError> {
        match parse_with(
            &args(list),
            #[cfg(debug_assertions)]
            TEST_AXES,
        )? {
            Command::Run(options) => Ok(options),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn no_flags_run_with_every_default() {
        assert_eq!(run(&[]), Ok(Options::default()));
    }

    #[test]
    fn theme_accepts_dark_and_light_in_both_spellings() {
        assert_eq!(
            run(&["--theme", "dark"]).unwrap().theme,
            Some(ThemeOverride::Dark)
        );
        assert_eq!(
            run(&["--theme=light"]).unwrap().theme,
            Some(ThemeOverride::Light)
        );
    }

    #[test]
    fn theme_refuses_any_other_value() {
        assert_eq!(
            run(&["--theme", "sepia"]),
            Err(CliError::BadTheme("sepia".into()))
        );
    }

    #[test]
    fn theme_without_a_value_is_refused() {
        assert_eq!(run(&["--theme"]), Err(CliError::MissingValue("--theme")));
    }

    #[test]
    fn lang_keeps_the_tag_given() {
        assert_eq!(
            run(&["--lang", "fr-FR"]).unwrap().lang.as_deref(),
            Some("fr-FR")
        );
        assert_eq!(
            run(&["--lang=pt_BR"]).unwrap().lang.as_deref(),
            Some("pt_BR")
        );
    }

    #[test]
    fn lang_refuses_a_value_that_is_not_a_tag() {
        for bad in ["", "fr FR", "fr--FR", "../etc", "-fr"] {
            assert_eq!(
                run(&["--lang", bad]),
                Err(CliError::BadLang(bad.into())),
                "{bad:?}"
            );
        }
    }

    /// `--lang` takes what the shared resolver takes: an undetermined or
    /// POSIX-only value is refused before any window.
    #[test]
    fn lang_follows_the_shared_tag_parser() {
        for good in ["fr_FR", "pt-br", "zh-Hans-CN", "es-419"] {
            assert_eq!(
                run(&["--lang", good]).map(|options| options.lang),
                Ok(Some(good.to_string())),
                "{good:?}"
            );
        }
        for bad in ["und", "C", "fr-", "12"] {
            assert_eq!(
                run(&["--lang", bad]),
                Err(CliError::BadLang(bad.into())),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn qa_no_window_tags_is_a_bare_switch() {
        assert!(!run(&[]).unwrap().qa_no_window_tags);
        assert!(run(&["--qa-no-window-tags"]).unwrap().qa_no_window_tags);
        // Combined with the other QA flags, as a QA run does.
        let options = run(&["--theme", "dark", "--qa-no-window-tags"]).unwrap();
        assert!(options.qa_no_window_tags && options.theme.is_some());
        assert_eq!(
            run(&["--qa-no-window-tags=1"]),
            Err(CliError::UnknownFlag("--qa-no-window-tags=1".into()))
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn variant_is_repeatable_and_stores_each_axis() {
        let options = run(&["--variant", "card=raised", "--variant=card=flat"]).unwrap();
        // The last pick of an axis wins.
        assert_eq!(options.variants.get("card"), Some("flat"));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn variant_refuses_an_unknown_axis() {
        let err = run(&["--variant", "mood=happy"]).unwrap_err();
        assert!(matches!(err, CliError::BadVariant(why) if why.contains("unknown axis 'mood'")));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn variant_refuses_a_value_the_axis_does_not_have() {
        let err = run(&["--variant", "card=glowing"]).unwrap_err();
        assert!(matches!(err, CliError::BadVariant(why) if why.contains("card expects one of")));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn variant_refuses_a_pick_without_a_value() {
        let err = run(&["--variant", "card"]).unwrap_err();
        assert!(matches!(err, CliError::BadVariant(why) if why.contains("<axis>=<value>")));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_real_axes_are_the_open_design_choices_and_default_to_their_first_value() {
        let expected: &[(&str, &str)] = &[
            ("sidebar", "tinted"),
            ("results", "rows"),
            ("pill", "page"),
            ("discover", "hero"),
            ("cards", "feature"),
            ("pick", "badge"),
            ("review", "sheet"),
            ("recent", "few"),
            ("activity", "page"),
            ("activity_badge", "ring"),
            ("sources", "sidebar"),
            // The Flathub card (and so its offer) needs the network seam.
            #[cfg(feature = "net")]
            ("flathub-offer", "banner"),
        ];
        let names: Vec<&str> = AXES.iter().map(|axis| axis.name).collect();
        assert_eq!(
            names,
            expected.iter().map(|(name, _)| *name).collect::<Vec<_>>()
        );
        for (axis, (_, first)) in AXES.iter().zip(expected) {
            assert_eq!(axis.values[0], *first, "{}", axis.name);
            for value in axis.values {
                let line = format!("{}={value}", axis.name);
                assert!(
                    matches!(parse(&args(&["--variant", &line])), Ok(Command::Run(_))),
                    "{line}"
                );
            }
        }
        assert!(matches!(
            parse(&args(&["--variant", "pill=glowing"])),
            Err(CliError::BadVariant(_))
        ));
        // Picking nothing is picking every default.
        let Ok(Command::Run(options)) = parse(&args(&[])) else {
            panic!("expected a run");
        };
        assert_eq!(
            nav::Layout::from_variant(options.variants.get("sidebar")),
            nav::Layout::Tinted
        );
        assert_eq!(
            search::Layout::from_variant(options.variants.get("results")),
            search::Layout::Rows
        );
        assert_eq!(
            cards::Pill::from_variant(options.variants.get("pill")),
            cards::Pill::Page
        );
        assert_eq!(
            discover::Layout::from_variant(options.variants.get("discover")),
            discover::Layout::Hero
        );
        assert_eq!(
            categories::Cards::from_variant(options.variants.get("cards")),
            categories::Cards::Feature
        );
        assert_eq!(
            cards::Mark::from_variant(options.variants.get("pick")),
            cards::Mark::Badge
        );
        assert_eq!(
            review::Layout::from_variant(options.variants.get("review")),
            review::Layout::Sheet
        );
        assert_eq!(
            review::Layout::from_variant(Some("dialog")),
            review::Layout::Dialog
        );
        assert_eq!(
            installed::Recent::from_variant(options.variants.get("recent")),
            installed::Recent::Few
        );
        assert_eq!(
            activity::Mode::from_variant(options.variants.get("activity")),
            activity::Mode::Page
        );
        assert_eq!(
            activity::Mode::from_variant(Some("sheet")),
            activity::Mode::Sheet
        );
        assert_eq!(
            activity::Mode::from_variant(Some("sidebar")),
            activity::Mode::Sidebar
        );
        assert_eq!(
            activity::BadgeStyle::from_variant(options.variants.get("activity_badge")),
            activity::BadgeStyle::Ring
        );
        assert_eq!(
            activity::BadgeStyle::from_variant(Some("label")),
            activity::BadgeStyle::Label
        );
        assert_eq!(
            sources::Placement::from_variant(options.variants.get("sources")),
            sources::Placement::Sidebar
        );
        assert_eq!(
            sources::Placement::from_variant(Some("installed")),
            sources::Placement::Installed
        );
        #[cfg(feature = "net")]
        {
            assert_eq!(
                welcome::Offer::from_variant(options.variants.get("flathub-offer")),
                welcome::Offer::Banner
            );
            assert_eq!(
                welcome::Offer::from_variant(Some("card-only")),
                welcome::Offer::CardOnly
            );
        }
    }

    /// `--variant flathub-offer=card-only`: the card alone, no
    /// banner after « Pas maintenant »; `banner` is the default; any other
    /// value is refused.
    #[cfg(all(debug_assertions, feature = "net"))]
    #[test]
    fn the_flathub_offer_variant_picks_the_banner_or_the_card_alone() {
        let Ok(Command::Run(options)) = parse(&args(&["--variant", "flathub-offer=card-only"]))
        else {
            panic!("expected a run");
        };
        assert_eq!(
            welcome::Offer::from_variant(options.variants.get("flathub-offer")),
            welcome::Offer::CardOnly
        );
        let Ok(Command::Run(options)) = parse(&args(&["--variant=flathub-offer=banner"])) else {
            panic!("expected a run");
        };
        assert_eq!(
            welcome::Offer::from_variant(options.variants.get("flathub-offer")),
            welcome::Offer::Banner
        );
        assert!(matches!(
            parse(&args(&["--variant", "flathub-offer=sometimes"])),
            Err(CliError::BadVariant(why)) if why.contains("flathub-offer expects one of banner, card-only")
        ));
        assert!(help_text().contains("flathub-offer=banner|card-only"));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn qa_page_takes_a_route_in_both_spellings_and_refuses_the_rest() {
        use crate::ui::history::Route;
        let page = |list: &[&str]| run(list).map(|options| options.qa_page);
        assert_eq!(page(&[]), Ok(None));
        assert_eq!(
            page(&["--qa-page", "installed"]).unwrap().unwrap().route,
            Route::Installed
        );
        assert_eq!(
            page(&["--qa-page=updates"]).unwrap().unwrap().route,
            Route::Updates
        );
        assert_eq!(
            page(&["--qa-page=sources"]).unwrap().unwrap().route,
            Route::Sources
        );
        let fire = page(&["--qa-page=search:fire"]).unwrap().unwrap();
        assert_eq!((fire.route, fire.query.as_str()), (Route::Search, "fire"));
        for bad in [
            "",
            "nowhere",
            "categories",
            "search:",
            "category:nope",
            "installed:1",
        ] {
            assert_eq!(
                page(&["--qa-page", bad]),
                Err(CliError::BadQaPage(bad.into())),
                "{bad:?}"
            );
        }
        assert_eq!(
            page(&["--qa-page"]),
            Err(CliError::MissingValue("--qa-page"))
        );
    }

    #[test]
    fn an_unknown_flag_is_refused_by_name() {
        assert_eq!(
            run(&["--bogus"]),
            Err(CliError::UnknownFlag("--bogus".into()))
        );
        assert_eq!(
            run(&["--bogus=1"]),
            Err(CliError::UnknownFlag("--bogus=1".into()))
        );
        // A word that is not a flag is read as a link, and refused as one.
        assert_eq!(
            run(&["stray"]),
            Err(CliError::BadLink("stray".into(), LinkError::NotFlatpakRef))
        );
    }

    #[test]
    fn search_and_links_ask_for_a_page() {
        let open = |list: &[&str]| run(list).map(|options| options.open);
        assert_eq!(
            open(&["--search", "  gimp\u{202E}  "]),
            Ok(Some(OpenRequest::Search("gimp".into())))
        );
        assert_eq!(
            open(&["--search=foo"]),
            Ok(Some(OpenRequest::Search("foo".into())))
        );
        assert_eq!(
            open(&["--search", ""]),
            Ok(Some(OpenRequest::Search(String::new())))
        );
        let gimp = OpenRequest::App("org.gimp.GIMP".parse().unwrap());
        assert_eq!(
            open(&["hyprnux-store://app/org.gimp.GIMP"]),
            Ok(Some(gimp.clone()))
        );
        assert_eq!(open(&["appstream:org.gimp.GIMP"]), Ok(Some(gimp.clone())));
        assert_eq!(
            open(&["hyprnux-store://updates"]),
            Ok(Some(OpenRequest::Updates))
        );
        // The last request on the line wins.
        assert_eq!(
            open(&["--search", "foo", "appstream:org.gimp.GIMP"]),
            Ok(Some(gimp.clone()))
        );
        assert_eq!(
            open(&["appstream:org.gimp.GIMP", "--search", "foo"]),
            Ok(Some(OpenRequest::Search("foo".into())))
        );
        assert!(matches!(
            open(&["/srv/apps/gimp.flatpakref"]),
            Ok(Some(OpenRequest::FlatpakRef(_)))
        ));
        assert_eq!(
            open(&["--search"]),
            Err(CliError::MissingValue(FLAG_SEARCH))
        );
    }

    #[test]
    fn a_bad_link_is_refused_and_never_opened() {
        for (link, why) in [
            (
                "hyprnux-store://app/org.gimp.GIMP?install",
                LinkError::Query,
            ),
            ("hyprnux-store://install/org.gimp.GIMP", LinkError::Scheme),
            ("hyprnux-store://updates/", LinkError::Scheme),
            ("hyprnux-store://updates?now", LinkError::Scheme),
            ("hyprnux-store://Updates", LinkError::Scheme),
            ("https://flathub.org/apps/org.gimp.GIMP", LinkError::Scheme),
            ("file://evil.example/a.flatpakref", LinkError::Host),
            ("../a.flatpakref", LinkError::DotPart),
        ] {
            assert_eq!(
                run(&[link]),
                Err(CliError::BadLink(link.into(), why)),
                "{link}"
            );
        }
        let long = "a".repeat(crate::link::INPUT_MAX + 1);
        assert_eq!(
            run(&["--search", &long]),
            Err(CliError::BadLink(long.clone(), LinkError::TooLong))
        );
        // A release build's message leaves the link out.
        let message = CliError::BadLink("appstream:secret?x".into(), LinkError::Query).to_string();
        assert_eq!(
            message.contains("secret"),
            cfg!(debug_assertions),
            "{message}"
        );
    }

    #[test]
    fn a_page_cannot_ride_along_a_check_run() {
        for list in [
            &["--check-catalog", "--search", "foo"][..],
            &["appstream:org.gimp.GIMP", "--check-updates"][..],
            &["--check-locales", "appstream:org.gimp.GIMP"][..],
        ] {
            assert_eq!(parse(&args(list)), Err(CliError::LinkWithCheck), "{list:?}");
        }
    }

    #[test]
    fn check_locales_replaces_the_window_but_still_refuses_bad_flags() {
        assert_eq!(
            parse(&args(&["--check-locales"])),
            Ok(Command::CheckLocales)
        );
        assert_eq!(
            parse(&args(&["--lang", "fr", "--check-locales"])),
            Ok(Command::CheckLocales)
        );
        assert_eq!(
            parse(&args(&["--check-locales", "--bogus"])),
            Err(CliError::UnknownFlag("--bogus".into()))
        );
        assert_eq!(
            parse(&args(&["--check-locales=1"])),
            Err(CliError::UnknownFlag("--check-locales=1".into()))
        );
    }

    #[test]
    fn check_sources_replaces_the_window_and_runs_alone() {
        assert_eq!(
            parse(&args(&["--check-sources"])),
            Ok(Command::CheckSources)
        );
        assert_eq!(
            parse(&args(&["--theme", "dark", "--check-sources"])),
            Ok(Command::CheckSources)
        );
        assert_eq!(
            parse(&args(&["--check-sources", "--bogus"])),
            Err(CliError::UnknownFlag("--bogus".into()))
        );
        assert_eq!(
            parse(&args(&["--check-sources=1"])),
            Err(CliError::UnknownFlag("--check-sources=1".into()))
        );
        assert_eq!(
            parse(&args(&["--check-locales", "--check-sources"])),
            Err(CliError::TwoChecks)
        );
    }

    #[test]
    fn check_updates_runs_alone() {
        assert_eq!(
            parse(&args(&["--check-updates"])),
            Ok(Command::CheckUpdates { await_open: false })
        );
        assert_eq!(
            parse(&args(&["--lang", "fr", "--check-updates"])),
            Ok(Command::CheckUpdates { await_open: false })
        );
        assert_eq!(
            parse(&args(&["--check-updates=1"])),
            Err(CliError::UnknownFlag("--check-updates=1".into()))
        );
        assert_eq!(
            parse(&args(&["--check-sources", "--check-updates"])),
            Err(CliError::TwoChecks)
        );
    }

    #[test]
    fn apply_schedule_runs_alone() {
        assert_eq!(
            parse(&args(&["--apply-schedule"])),
            Ok(Command::ApplySchedule)
        );
        assert_eq!(
            parse(&args(&["--apply-schedule=1"])),
            Err(CliError::UnknownFlag("--apply-schedule=1".into()))
        );
        for other in ["--check-updates", "--check-sources", "--check-locales"] {
            assert_eq!(
                parse(&args(&["--apply-schedule", other])),
                Err(CliError::TwoChecks)
            );
        }
        assert_eq!(
            parse(&args(&["--apply-schedule", "--await-open"])),
            Err(CliError::AwaitOpenAlone)
        );
        assert_eq!(
            parse(&args(&["--apply-schedule", "appstream:org.gnome.Maps"])),
            Err(CliError::LinkWithCheck)
        );
    }

    #[test]
    fn the_activation_service_line_is_exactly_its_flags() {
        assert_eq!(
            parse(&args(&["--activation-service"])),
            Ok(Command::ActivationService { settle: false })
        );
        assert_eq!(
            parse(&args(&["--activation-service", "--settle"])),
            Ok(Command::ActivationService { settle: true })
        );
        for line in [
            &["--settle"][..],
            &["--settle", "--activation-service"],
            &["--activation-service=1"],
            &["--activation-service", "--settle", "--settle"],
            &["--activation-service", "--theme", "dark"],
            &["--activation-service", "--check-updates"],
            &["--activation-service", "appstream:org.gnome.Maps"],
            &["--activation-service", "--install-headless", "demo"],
        ] {
            let outcome = parse(&args(line));
            assert!(
                matches!(
                    outcome,
                    Err(CliError::ActivationUsage) | Err(CliError::HeadlessUsage)
                ),
                "{line:?}: {outcome:?}"
            );
        }
        // The help still wins, as for every line but a headless one.
        assert_eq!(
            parse(&args(&["--activation-service", "--help"])),
            Ok(Command::Help)
        );
    }

    #[test]
    fn auto_update_runs_alone() {
        assert_eq!(parse(&args(&["--auto-update"])), Ok(Command::AutoUpdate));
        assert_eq!(
            parse(&args(&["--auto-update=1"])),
            Err(CliError::UnknownFlag("--auto-update=1".into()))
        );
        for other in ["--check-updates", "--apply-schedule", "--check-sources"] {
            assert_eq!(
                parse(&args(&["--auto-update", other])),
                Err(CliError::TwoChecks)
            );
        }
        assert_eq!(
            parse(&args(&["--auto-update", "--await-open"])),
            Err(CliError::AwaitOpenAlone)
        );
        assert_eq!(
            parse(&args(&["--auto-update", "appstream:org.gnome.Maps"])),
            Err(CliError::LinkWithCheck)
        );
    }

    #[test]
    fn await_open_goes_with_check_updates_alone() {
        for list in [
            &["--check-updates", "--await-open"][..],
            &["--await-open", "--check-updates"][..],
            &["--await-open", "--check-updates", "--await-open"][..],
        ] {
            assert_eq!(
                parse(&args(list)),
                Ok(Command::CheckUpdates { await_open: true }),
                "{list:?}"
            );
        }
        // Refused (exit 2, as every refused line): alone, with a window,
        // with another check or with two.
        for list in [
            &["--await-open"][..],
            &["--await-open", "--lang", "fr"][..],
            &["--check-locales", "--await-open"][..],
            &["--check-sources", "--await-open"][..],
            &["--check-catalog", "--await-open"][..],
            &["--check-sources", "--check-updates", "--await-open"][..],
        ] {
            assert_eq!(
                parse(&args(list)),
                Err(CliError::AwaitOpenAlone),
                "{list:?}"
            );
        }
        assert_eq!(
            parse(&args(&["--check-updates", "--await-open=1"])),
            Err(CliError::UnknownFlag("--await-open=1".into()))
        );
    }

    #[test]
    fn check_catalog_runs_alone_with_the_language_given() {
        let Ok(Command::CheckCatalog(options)) = parse(&args(&["--check-catalog", "--lang", "fr"]))
        else {
            panic!("expected the catalog check");
        };
        assert_eq!(options.lang.as_deref(), Some("fr"));
        // Given twice, still one check.
        assert!(matches!(
            parse(&args(&["--check-catalog", "--check-catalog"])),
            Ok(Command::CheckCatalog(_))
        ));
        for other in ["--check-locales", "--check-sources"] {
            assert_eq!(
                parse(&args(&[other, "--check-catalog"])),
                Err(CliError::TwoChecks)
            );
        }
        assert_eq!(
            parse(&args(&["--check-catalog=1"])),
            Err(CliError::UnknownFlag("--check-catalog=1".into()))
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn qa_appstream_dir_takes_an_absolute_plain_folder() {
        assert_eq!(
            run(&["--qa-appstream-dir", "/srv/qa/xml"])
                .unwrap()
                .qa_appstream_dir,
            Some(PathBuf::from("/srv/qa/xml"))
        );
        assert!(run(&["--qa-appstream-dir=/srv/qa"])
            .unwrap()
            .qa_appstream_dir
            .is_some());
        for bad in ["relative/xml", "", "/srv/../etc", "/..", "./xml"] {
            assert_eq!(
                run(&["--qa-appstream-dir", bad]),
                Err(CliError::BadQaDir("--qa-appstream-dir", bad.into())),
                "{bad:?}"
            );
        }
        assert_eq!(
            run(&["--qa-appstream-dir"]),
            Err(CliError::MissingValue("--qa-appstream-dir"))
        );
        let Ok(Command::CheckCatalog(options)) =
            parse(&args(&["--check-catalog", "--qa-appstream-dir", "/srv/qa"]))
        else {
            panic!("expected the catalog check");
        };
        assert!(options.qa_appstream_dir.is_some());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_category_qa_flags_take_their_few_values_and_refuse_the_rest() {
        let options = run(&[
            "--qa-open",
            "sort",
            "--qa-open=filters",
            "--qa-filters",
            "free",
            "--qa-level=advanced",
        ])
        .unwrap();
        assert_eq!(
            options.qa_open,
            Open {
                filters: true,
                sort: true
            }
        );
        assert_eq!(options.qa_filters.map(|f| f.free_only), Some(true));
        assert_eq!(options.qa_level, Some(Level::Advanced));
        let none = run(&[]).unwrap();
        assert_eq!(none.qa_open, Open::default());
        assert!(none.qa_filters.is_none() && none.qa_level.is_none());
        assert_eq!(
            run(&["--qa-level", "basic"]).unwrap().qa_level,
            Some(Level::Basic)
        );
        for (flag, bad) in [
            ("--qa-open", "menu"),
            ("--qa-filters", "popular"),
            ("--qa-level", "expert"),
        ] {
            assert!(
                matches!(run(&[flag, bad]), Err(CliError::BadQa(name, _, got)) if name == flag && got == bad),
                "{flag} {bad}"
            );
        }
        assert_eq!(
            run(&["--qa-level"]),
            Err(CliError::MissingValue("--qa-level"))
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_flathub_qa_flag_takes_its_seven_values_and_refuses_the_rest() {
        for (value, expected) in [
            ("none", QaFlathub::None),
            ("system", QaFlathub::System),
            ("user", QaFlathub::User),
            ("both", QaFlathub::Both),
            ("declined", QaFlathub::Declined),
            ("foreign", QaFlathub::Foreign),
            ("absent", QaFlathub::Absent),
        ] {
            assert_eq!(
                run(&["--qa-flathub", value]).unwrap().qa_flathub,
                Some(expected),
                "{value}"
            );
        }
        assert_eq!(
            run(&["--qa-flathub=both"]).unwrap().qa_flathub,
            Some(QaFlathub::Both)
        );
        assert!(matches!(
            run(&["--qa-flathub", "everywhere"]),
            Err(CliError::BadQa("--qa-flathub", _, got)) if got == "everywhere"
        ));
        assert_eq!(
            run(&["--qa-flathub"]),
            Err(CliError::MissingValue("--qa-flathub"))
        );
        assert!(run(&[]).unwrap().qa_flathub.is_none());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn qa_siglevel_takes_required_or_unknown_and_refuses_the_rest() {
        assert_eq!(run(&[]).unwrap().qa_siglevel, None);
        assert_eq!(
            run(&["--qa-siglevel", "required"]).unwrap().qa_siglevel,
            Some(true)
        );
        assert_eq!(
            run(&["--qa-siglevel=unknown"]).unwrap().qa_siglevel,
            Some(false)
        );
        for bad in ["optional", "never", "Required", ""] {
            assert!(
                matches!(
                    run(&["--qa-siglevel", bad]),
                    Err(CliError::BadQa("--qa-siglevel", _, got)) if got == bad
                ),
                "{bad:?}"
            );
        }
        assert_eq!(
            run(&["--qa-siglevel"]),
            Err(CliError::MissingValue("--qa-siglevel"))
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn qa_date_takes_a_real_day_and_refuses_the_rest() {
        use crate::ui::format::Day;
        assert_eq!(run(&[]).unwrap().qa_date, None);
        let day = Day::new(2026, 10, 3);
        assert_eq!(run(&["--qa-date", "2026-10-03"]).unwrap().qa_date, day);
        assert_eq!(run(&["--qa-date=2026-10-03"]).unwrap().qa_date, day);
        for bad in [
            "",
            "today",
            "2026-10-3",
            "2026-02-30",
            "2026-13-01",
            "03-10-2026",
        ] {
            assert!(
                matches!(
                    run(&["--qa-date", bad]),
                    Err(CliError::BadQa("--qa-date", _, got)) if got == bad
                ),
                "{bad:?}"
            );
        }
        assert_eq!(
            run(&["--qa-date"]),
            Err(CliError::MissingValue("--qa-date"))
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_picks_filter_is_a_qa_value_that_needs_an_editorial_file() {
        let on = run(&["--qa-editorial-dir", "/srv/qa", "--qa-filters", "picks"]).unwrap();
        assert_eq!(
            on.qa_filters,
            Some(Filters {
                picks_only: true,
                ..Filters::default()
            })
        );
        // Whatever the order of the flags.
        assert!(run(&["--qa-filters=picks", "--qa-editorial-dir=/srv/qa"]).is_ok());
        // No file of the run's own: refused, never the system's picks.
        assert_eq!(
            run(&["--qa-filters", "picks"]),
            Err(CliError::QaPicksFilterWithoutEditorial)
        );
        // An editorial folder alone, or the free filter alone, is as before.
        assert!(run(&["--qa-editorial-dir", "/srv/qa"])
            .unwrap()
            .qa_filters
            .is_none());
        assert!(run(&["--qa-filters", "free"]).is_ok());
        assert!(help_text().contains("--qa-filters free|picks"));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn qa_editorial_dir_takes_an_absolute_plain_folder_and_qa_picks_is_gone() {
        assert_eq!(run(&[]).unwrap().qa_editorial_dir, None);
        assert_eq!(
            run(&["--qa-editorial-dir", "/srv/qa/editorial"])
                .unwrap()
                .qa_editorial_dir,
            Some(PathBuf::from("/srv/qa/editorial"))
        );
        for bad in ["relative", "", "/srv/../etc", "/..", "./qa"] {
            assert_eq!(
                run(&["--qa-editorial-dir", bad]),
                Err(CliError::BadQaDir("--qa-editorial-dir", bad.into())),
                "{bad:?}"
            );
        }
        assert_eq!(
            run(&["--qa-editorial-dir"]),
            Err(CliError::MissingValue("--qa-editorial-dir"))
        );
        let Ok(Command::CheckCatalog(options)) =
            parse(&args(&["--check-catalog", "--qa-editorial-dir", "/srv/qa"]))
        else {
            panic!("expected the catalog check");
        };
        assert!(options.qa_editorial_dir.is_some());
        // The seam that marked apps with no source check is gone.
        assert_eq!(
            run(&["--qa-picks", "org.gimp.GIMP"]),
            Err(CliError::UnknownFlag("--qa-picks".into()))
        );
        assert!(!help_text().contains("--qa-picks"));
    }

    /// A release build refuses the QA flags of the category page, whatever
    /// their value, and does not name them (`scripts/check-release-no-sim.sh`
    /// looks for the strings in the binary).
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_does_not_know_the_category_qa_flags() {
        for (flag, value) in [
            ("--qa-open", "sort"),
            ("--qa-filters", "free"),
            ("--qa-filters", "picks"),
            ("--qa-level", "advanced"),
            ("--qa-flathub", "none"),
            ("--qa-siglevel", "required"),
            ("--qa-siglevel", "unknown"),
            ("--qa-date", "2026-10-03"),
            ("--qa-picks", "org.gimp.GIMP"),
        ] {
            assert_eq!(
                run(&[flag, value]),
                Err(CliError::UnknownFlag(flag.into())),
                "{flag}"
            );
            assert!(!help_text().contains(flag), "{flag}");
        }
    }

    /// The simulation is not a flag of a release build: refused before
    /// anything, like any unknown flag (exit 2), and not in the help.
    /// `cargo test --release` runs it. Fails without the flag's cfg gate.
    #[cfg(not(debug_assertions))]
    #[test]
    fn sim_flag_unknown_in_release() {
        assert_eq!(
            run(&["--qa-sim", "/srv/qa/done.json"]),
            Err(CliError::UnknownFlag("--qa-sim".into()))
        );
        assert_eq!(
            run(&["--qa-sim=/srv/qa/done.json"]),
            Err(CliError::UnknownFlag("--qa-sim=/srv/qa/done.json".into()))
        );
        assert!(!help_text().contains("--qa-sim"));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn qa_sim_takes_an_absolute_plain_file() {
        assert_eq!(run(&[]).unwrap().qa_sim, None);
        assert_eq!(
            run(&["--qa-sim", "/srv/qa/done.json"]).unwrap().qa_sim,
            Some(PathBuf::from("/srv/qa/done.json"))
        );
        assert_eq!(
            run(&["--qa-sim=/srv/qa/done.json"]).unwrap().qa_sim,
            Some(PathBuf::from("/srv/qa/done.json"))
        );
        for bad in ["done.json", "", "/srv/../done.json", "./done.json"] {
            assert_eq!(
                run(&["--qa-sim", bad]),
                Err(CliError::BadQaFile("--qa-sim", bad.into())),
                "{bad:?}"
            );
        }
        assert_eq!(run(&["--qa-sim"]), Err(CliError::MissingValue("--qa-sim")));
    }

    /// `--qa-confirm-review` goes with the review `--qa-open-review` opens
    /// and the simulation `--qa-sim` runs, in any order. Fails without the
    /// flag's arm.
    #[cfg(debug_assertions)]
    #[test]
    fn qa_confirm_review_is_taken_with_the_review_and_the_sim() {
        assert!(!run(&[]).unwrap().qa_confirm_review);
        for line in [
            [
                "--qa-confirm-review",
                "--qa-open-review",
                "org.videolan.VLC",
                "--qa-sim",
                "/srv/qa/done.json",
            ],
            [
                "--qa-sim",
                "/srv/qa/done.json",
                "--qa-open-review",
                "org.videolan.VLC",
                "--qa-confirm-review",
            ],
        ] {
            assert!(run(&line).unwrap().qa_confirm_review, "{line:?}");
        }
    }

    /// Alone, with only the review or only the simulation: refused before
    /// the window, whatever the order. Each fails if its combination is
    /// let through.
    #[cfg(debug_assertions)]
    #[test]
    fn qa_confirm_review_alone_is_refused() {
        let review = ["--qa-open-review", "org.videolan.VLC"];
        let sim = ["--qa-sim", "/srv/qa/done.json"];
        assert_eq!(
            run(&["--qa-confirm-review"]),
            Err(CliError::QaConfirmReviewAlone)
        );
        assert_eq!(
            run(&["--qa-confirm-review", review[0], review[1]]),
            Err(CliError::QaConfirmReviewAlone)
        );
        assert_eq!(
            run(&[review[0], review[1], "--qa-confirm-review"]),
            Err(CliError::QaConfirmReviewAlone)
        );
        assert_eq!(
            run(&["--qa-confirm-review", sim[0], sim[1]]),
            Err(CliError::QaConfirmReviewAlone)
        );
        assert_eq!(
            run(&[sim[0], sim[1], "--qa-confirm-review"]),
            Err(CliError::QaConfirmReviewAlone)
        );
        assert!(CliError::QaConfirmReviewAlone
            .to_string()
            .contains("--qa-open-review and --qa-sim"));
    }

    /// `--qa-queue` takes all, store or community, and only with `--qa-sim`, in
    /// any order. Fails if a queue may start over anything but a simulation.
    #[cfg(debug_assertions)]
    #[test]
    fn qa_queue_is_taken_only_with_the_sim() {
        use crate::ui::updates::queue::Scope;
        assert_eq!(run(&[]).unwrap().qa_queue, None);
        let sim = ["--qa-sim", "/srv/qa/update.json"];
        for (value, scope) in [
            ("all", Scope::Everything),
            ("store", Scope::Store),
            ("community", Scope::Community),
        ] {
            for line in [
                vec!["--qa-queue", value, sim[0], sim[1]],
                vec![sim[0], sim[1], "--qa-queue", value],
            ] {
                assert_eq!(
                    run(&line).unwrap().qa_queue,
                    Some(scope.clone()),
                    "{line:?}"
                );
            }
            assert_eq!(
                run(&["--qa-queue", value]),
                Err(CliError::QaQueueWithoutSim)
            );
        }
        assert_eq!(
            run(&["--qa-queue", "one", sim[0], sim[1]]),
            Err(CliError::BadQa(
                "--qa-queue",
                "all, store or community",
                "one".into()
            ))
        );
        assert!(CliError::QaQueueWithoutSim.to_string().contains("--qa-sim"));
    }

    /// The flag takes no value.
    #[cfg(debug_assertions)]
    #[test]
    fn qa_confirm_review_takes_no_value() {
        assert_eq!(
            run(&["--qa-confirm-review=yes"]),
            Err(CliError::UnknownFlag("--qa-confirm-review=yes".into()))
        );
    }

    /// A release build does not know `--qa-queue`, and its help does not
    /// name it. Fails without the flag's cfg gate.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_does_not_know_the_qa_queue_flag() {
        assert_eq!(
            run(&["--qa-queue", "all"]),
            Err(CliError::UnknownFlag("--qa-queue".into()))
        );
        assert!(!help_text().contains("--qa-queue"));
    }

    /// A release build does not know the flag, and its help does not name
    /// it. Fails without the flag's cfg gate.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_does_not_know_the_qa_confirm_review_flag() {
        assert_eq!(
            run(&["--qa-confirm-review"]),
            Err(CliError::UnknownFlag("--qa-confirm-review".into()))
        );
        assert!(!help_text().contains("--qa-confirm-review"));
    }

    /// A release build does not know `--variant` or `--qa-page`, and its help
    /// does not name them. Fails without their cfg gates.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_does_not_know_the_variant_and_qa_page_flags() {
        for list in [
            &["--variant", "card=flat"][..],
            &["--variant=card=flat"],
            &["--variant"],
            &["--qa-page", "installed"],
            &["--qa-page=installed"],
            &["--qa-page"],
        ] {
            assert_eq!(
                run(list),
                Err(CliError::UnknownFlag(list[0].into())),
                "{list:?}"
            );
        }
        let help = help_text();
        assert!(!help.contains("--variant") && !help.contains("--qa-page"));
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_does_not_know_the_qa_editorial_dir() {
        assert_eq!(
            run(&["--qa-editorial-dir", "/srv/qa"]),
            Err(CliError::UnknownFlag("--qa-editorial-dir".into()))
        );
        assert!(!help_text().contains("--qa-editorial-dir"));
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_does_not_know_the_qa_appstream_dir() {
        assert_eq!(
            run(&["--qa-appstream-dir", "/srv/qa"]),
            Err(CliError::UnknownFlag("--qa-appstream-dir".into()))
        );
        assert!(!help_text().contains("--qa-appstream-dir"));
    }

    #[test]
    fn help_wins_over_every_other_argument() {
        assert_eq!(parse(&args(&["--bogus", "--help"])), Ok(Command::Help));
        assert_eq!(parse(&args(&["-h"])), Ok(Command::Help));
    }

    #[test]
    fn an_argument_that_is_not_unicode_is_refused_not_a_panic() {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![b'-', b'-', 0xff]);
        assert!(matches!(
            parse_os([OsString::from("--theme"), bad.clone()]),
            Err(CliError::NotUnicode(arg)) if arg.starts_with("--")
        ));
        // `--help` still wins over everything on the line.
        assert_eq!(parse_os([bad, OsString::from("-h")]), Ok(Command::Help));
        assert_eq!(
            parse_os([OsString::from("--theme=dark")]),
            Ok(Command::Run(Options {
                theme: Some(ThemeOverride::Dark),
                ..Options::default()
            }))
        );
    }

    #[test]
    fn help_text_names_every_flag_the_parser_knows() {
        let help = help_text();
        for flag in [
            FLAG_THEME,
            FLAG_LANG,
            FLAG_CHECK_LOCALES,
            FLAG_CHECK_SOURCES,
            FLAG_CHECK_CATALOG,
            FLAG_CHECK_UPDATES,
            FLAG_AWAIT_OPEN,
            FLAG_APPLY_SCHEDULE,
            FLAG_AUTO_UPDATE,
            FLAG_ACTIVATION_SERVICE,
            FLAG_SETTLE,
            FLAG_QA_NO_WINDOW_TAGS,
            #[cfg(debug_assertions)]
            FLAG_QA_APPSTREAM_DIR,
            #[cfg(debug_assertions)]
            FLAG_QA_OPEN,
            #[cfg(debug_assertions)]
            FLAG_QA_FILTERS,
            #[cfg(debug_assertions)]
            FLAG_QA_LEVEL,
            #[cfg(debug_assertions)]
            FLAG_QA_FLATHUB,
            #[cfg(debug_assertions)]
            FLAG_QA_SIGLEVEL,
            #[cfg(debug_assertions)]
            FLAG_QA_DATE,
            #[cfg(debug_assertions)]
            FLAG_QA_EDITORIAL_DIR,
            #[cfg(debug_assertions)]
            FLAG_QA_OPEN_REVIEW,
            #[cfg(debug_assertions)]
            FLAG_QA_SIM,
            #[cfg(debug_assertions)]
            FLAG_QA_QUEUE,
            #[cfg(debug_assertions)]
            FLAG_QA_PAGE,
            #[cfg(debug_assertions)]
            FLAG_VARIANT,
            FLAG_SEARCH,
            FLAG_INSTALL_HEADLESS,
            FLAG_PLAN,
            FLAG_JSON,
            FLAG_JSON_LINES,
            FLAG_HELP,
            FLAG_HELP_SHORT,
        ] {
            assert!(help.contains(flag), "{flag} missing from the help");
            // And the parser answers to it: a value-less flag is a missing
            // value or a run, never an unknown flag.
            let outcome = parse_with(
                &[flag.to_string()],
                #[cfg(debug_assertions)]
                TEST_AXES,
            );
            assert!(
                !matches!(outcome, Err(CliError::UnknownFlag(_))),
                "{flag} is in the help but the parser refuses it"
            );
        }
    }

    #[test]
    fn help_text_lists_only_flags_the_parser_knows() {
        let help = help_text();
        for word in help.split_whitespace() {
            let word = word.trim_end_matches(',');
            if word.starts_with('-') && !word.starts_with("--variant=") {
                let outcome = parse_with(
                    &[word.to_string()],
                    #[cfg(debug_assertions)]
                    TEST_AXES,
                );
                assert!(
                    !matches!(outcome, Err(CliError::UnknownFlag(_))),
                    "{word} is in the help but the parser refuses it"
                );
            }
        }
    }

    fn headless(list: &[&str]) -> Result<Command, CliError> {
        parse_with(
            &args(list),
            #[cfg(debug_assertions)]
            TEST_AXES,
        )
    }

    #[test]
    fn install_headless_and_plan_take_a_name_and_their_json_flag() {
        let example: PackageName = "hyprnux-example".parse().unwrap();
        for line in [
            &["--install-headless", "hyprnux-example", "--json-lines"][..],
            &["--install-headless=hyprnux-example", "--json-lines"],
            &["--json-lines", "--install-headless", "hyprnux-example"],
        ] {
            assert_eq!(
                headless(line),
                Ok(Command::InstallHeadless(example.clone())),
                "{line:?}"
            );
        }
        for line in [
            &["--plan", "hyprnux-example", "--json"][..],
            &["--plan=hyprnux-example", "--json"],
            &["--json", "--plan", "hyprnux-example"],
        ] {
            assert_eq!(
                headless(line),
                Ok(Command::Plan(example.clone())),
                "{line:?}"
            );
        }
        // The list is the run's to check, after the parse.
        assert_eq!(
            headless(&["--plan", "vlc", "--json"]),
            Ok(Command::Plan("vlc".parse().unwrap()))
        );
    }

    /// A headless line holds its mode, its name and its JSON flag, nothing
    /// else: anything more or less is refused, `--help` included.
    #[test]
    fn a_headless_line_with_anything_else_is_refused() {
        for line in [
            &["--install-headless", "hyprnux-example"][..],
            &["--install-headless", "hyprnux-example", "--json"],
            &["--plan", "hyprnux-example"],
            &["--plan", "hyprnux-example", "--json-lines"],
            &["--plan", "hyprnux-example", "--json", "--json"],
            &[
                "--install-headless",
                "hyprnux-example",
                "--plan",
                "hyprnux-example",
                "--json",
                "--json-lines",
            ],
            &[
                "--install-headless",
                "hyprnux-example",
                "--install-headless",
                "hyprnux-example",
                "--json-lines",
            ],
            &[
                "--install-headless",
                "hyprnux-example",
                "--json-lines",
                "--theme",
                "dark",
            ],
            &[
                "--install-headless",
                "hyprnux-example",
                "--json-lines",
                "--check-updates",
            ],
            &[
                "--install-headless",
                "hyprnux-example",
                "--json-lines",
                "--help",
            ],
            &["--plan", "hyprnux-example", "--json", "-h"],
            &[
                "--install-headless",
                "hyprnux-example",
                "--json-lines",
                "appstream:x",
            ],
            &["--json-lines=1", "--install-headless", "hyprnux-example"],
            &["--install-headless"],
            &["--plan"],
            &["--json"],
            &["--json-lines"],
            &["--check-updates", "--json"],
        ] {
            assert_eq!(headless(line), Err(CliError::HeadlessUsage), "{line:?}");
        }
    }

    /// A name pacman would not take, or one naming its repository, is
    /// refused, and the refusal does not echo it.
    #[test]
    fn a_hostile_or_qualified_name_is_refused_without_echo() {
        let long = "a".repeat(256);
        for name in [
            "",
            "-rf",
            "--json",
            ".hidden",
            "extra/hyprnux-example",
            "hyprnux-core/hyprnux-example",
            "example now",
            "example;reboot",
            "example\nnext",
            "$(reboot)",
            "../example",
            "exämple",
            long.as_str(),
        ] {
            let inline = format!("--install-headless={name}");
            let outcome = headless(&[inline.as_str(), "--json-lines"]);
            assert_eq!(outcome, Err(CliError::BadPackageName), "{name:?}");
            let shown = outcome.unwrap_err().to_string();
            if name.len() > 2 {
                assert!(!shown.contains(name), "{shown}");
            }
            let outcome = headless(&["--plan", name, "--json"]);
            assert_eq!(outcome, Err(CliError::BadPackageName), "{name:?}");
        }
    }

    #[test]
    fn a_headless_line_that_is_not_unicode_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let outcome = parse_os([
            OsString::from("--install-headless"),
            OsString::from_vec(b"example\xff".to_vec()),
            OsString::from("--json-lines"),
            OsString::from("--help"),
        ]);
        assert!(outcome.is_err(), "{outcome:?}");
    }
}
