//! The Flatpak side of the review and of the pages: which
//! offer a button acts on, what the review says an app may reach, and the
//! badge of an app only the system holds.
//!
//! **The offer pressed is the person's.** An Install or a « Retirer » press
//! asks for the review of an offer in the person's own installation
//! (`PackageKey::Flatpak { installation: User, .. }`) from the remote that
//! offer names. An app the system installation holds has no button on its
//! page: the store says so with a badge. Where an install goes is the
//! review's to say (below); the one removal of the system's the store
//! offers is the « Retirer » of an install for everyone that deployed
//! another version than the reviewed one (`ui::action_panel::flatpak`),
//! and the retry of such a removal, which keeps its installation
//! ([`installation_of`]).
//! When the same app is in both installations, a press on the page only
//! ever targets the person's copy.
//!
//! **What the review says of permissions.** The plan of an install or an
//! update carries the permissions of the exact commit it pins
//! ([`PermissionSummary`]): network, files, devices, sound and screen, in
//! plain words, with a banner when an update asks for more than the
//! installed app had. What lets an app act outside its own space (a bus
//! name that runs commands for it, developer tools, the SSH or GPG agent, a
//! place that runs at sign-in) comes first, each with a warning icon: those
//! flags are read by the backend before any bound, so a long list never
//! hides one. Advanced adds the raw values, the bus names among them. The values come from the
//! app's own metadata, so they are shown as text, cut to a bound, and never
//! as a path the store opens. When the backend cut or left out a value to
//! stay within its own bounds ([`PermissionSummary::truncated`]), the review
//! says there is more, and a list is never shown as the whole one. What
//! the backend does not read at all ([`PermissionSummary::unlisted`]) has
//! its own line, and the review then never says the app reaches nothing.
//!
//! The words are a value ([`Permissions`]) so the tests read them without a
//! window; [`permissions_block`] only draws them.
//!
//! **Who an install is for.** An install asks for everyone
//! (the system installation) by default: the settings say « Tout le
//! monde » or « Seulement moi » (`sources.flatpak.scope`), and an
//! administrator's review has the box « Seulement pour moi », unchecked; a
//! standard account installs for itself, its box checked and greyed, with
//! the line that says why ([`ForWhom`]). The plan read for the review is
//! the same either way (the person's Flathub); only the installation its
//! steps change differs. An administrator's install that no source for
//! everyone allows (the system's `flathub` is elsewhere, unsigned or off, or
//! the app is not Flathub's) is the person's, and says so in one grey line,
//! with the reason in Advanced ([`ForWhom::FellBack`]); no box.

use hyprnux_ui::components::{self, AlertVariant, BadgeIcon};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, SemanticColor};
use hyprnux_ui::theme::{HeadingLevel, HyprnuxTheme};
use iced::widget::{column, row, Column};
use iced::{Element, Length};

use super::{Plan, ReviewState};
use crate::backend::flatpak::{EveryoneRefused, PermissionSummary};
use crate::backend::transaction::Transaction;
use crate::catalog::snapshot::{Card, Item};
use crate::catalog::{PackageKey, Status};
use crate::i18n::keys::Key;
use crate::i18n::{keys, I18n};
use crate::ident::{FlatpakInstallation, FlatpakKind, PackageName, RemoteName, SourceId};
use crate::invisible::is_invisible;
use crate::ui::level::Level;
use hyprnux_flathub_file::FLATHUB_REMOTE_NAME;

/// How many values of a list the Advanced rows show.
const RAW_ENTRIES: usize = 24;

/// How long one value is, in characters, before it is cut with « … ».
const RAW_CHARS: usize = 80;

// --- who an install is for ---

/// Who a Flatpak install is for, as its review shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForWhom {
    /// The settings say « Seulement moi »: no box.
    Me,
    /// An administrator, the settings saying « Tout le monde »: the box,
    /// checked when the person asked for themselves only. `adds_flathub`:
    /// the install for everyone adds Flathub to the whole machine first
    /// (the system has none yet): the review says so. Only the app's flow
    /// sets it, once the plan's backend is known.
    Everyone { only_me: bool, adds_flathub: bool },
    /// A standard account: for itself, the box checked and greyed, with the
    /// line [`keys::REVIEW_FLATPAK_ADMIN_ONLY`].
    Standard,
    /// An administrator whose install would have been for everyone, and
    /// that no source for everyone allows: for the person, no box, and the
    /// lines of [`ForWhom::lines_under_the_box`] say why.
    FellBack(EveryoneRefused),
}

impl ForWhom {
    /// From the settings' choice `setting`, whether the account is an
    /// administrator's ([`crate::admin`]), and the box.
    pub fn of(setting: FlatpakInstallation, admin: bool, only_me: bool) -> Self {
        match (setting, admin) {
            (FlatpakInstallation::User, _) => Self::Me,
            (FlatpakInstallation::System, false) => Self::Standard,
            (FlatpakInstallation::System, true) => Self::Everyone {
                only_me,
                adds_flathub: false,
            },
        }
    }

    /// The installation the install changes: the system's only for an
    /// administrator who left the box unchecked.
    pub fn installation(self) -> FlatpakInstallation {
        match self {
            Self::Everyone { only_me: false, .. } => FlatpakInstallation::System,
            Self::Everyone { only_me: true, .. }
            | Self::Me
            | Self::Standard
            | Self::FellBack(_) => FlatpakInstallation::User,
        }
    }

    /// The grey lines the review says under the box (or in its place), in
    /// order, each with how it is drawn: the one function that says them
    /// all, so a new case touches only this. For an
    /// administrator's box unchecked, who the app is for, then, when the
    /// system has no Flathub yet, that Flathub is added for everyone too;
    /// nothing once the box is checked (the install is the person's, no
    /// Flathub is added for anyone else). For a standard account, its
    /// reason. For an install that fell back to the person, one sentence in
    /// Basic (the refusal's own) and the exact reason after it in
    /// Advanced.
    pub fn lines_under_the_box(self, level: Level, i18n: &I18n) -> Vec<(String, LineStyle)> {
        let sentence = |key: Key| (i18n.t(key), LineStyle::Sentence);
        match self {
            Self::Me | Self::Everyone { only_me: true, .. } => Vec::new(),
            Self::Standard => vec![sentence(keys::REVIEW_FLATPAK_ADMIN_ONLY)],
            Self::Everyone {
                only_me: false,
                adds_flathub: false,
            } => vec![sentence(keys::REVIEW_FLATPAK_FOR_EVERYONE)],
            Self::Everyone {
                only_me: false,
                adds_flathub: true,
            } => vec![
                sentence(keys::REVIEW_FLATPAK_FOR_EVERYONE),
                sentence(keys::REVIEW_FLATPAK_ADDS_FLATHUB),
            ],
            Self::FellBack(why) => {
                let mut lines = vec![sentence(refusal_basic_key(why))];
                if level.is_advanced() {
                    lines.push((i18n.t(refusal_key(why)), LineStyle::Detail));
                }
                lines
            }
        }
    }
}

/// How a grey line under the box is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineStyle {
    /// A sentence: the body text, in grey.
    Sentence,
    /// The exact reason after a sentence (Advanced): the caption, in grey.
    Detail,
}

/// The Basic sentence of a reason an install is not for everyone:
/// an app that is not Flathub's says so, since the source is fine; the other
/// three say the source for everyone cannot be used.
fn refusal_basic_key(why: EveryoneRefused) -> Key {
    match why {
        EveryoneRefused::NotFlathub => keys::REVIEW_FLATPAK_FELL_BACK_BASIC_NOT_FLATHUB,
        EveryoneRefused::Elsewhere | EveryoneRefused::Unsigned | EveryoneRefused::Disabled => {
            keys::REVIEW_FLATPAK_FELL_BACK_BASIC
        }
    }
}

/// The Advanced sentence of a reason an install is not for everyone.
fn refusal_key(why: EveryoneRefused) -> keys::Key {
    match why {
        EveryoneRefused::NotFlathub => keys::REVIEW_FLATPAK_FELL_BACK_DETAIL_NOT_FLATHUB,
        EveryoneRefused::Elsewhere => keys::REVIEW_FLATPAK_FELL_BACK_DETAIL_ELSEWHERE,
        EveryoneRefused::Unsigned => keys::REVIEW_FLATPAK_FELL_BACK_DETAIL_UNSIGNED,
        EveryoneRefused::Disabled => keys::REVIEW_FLATPAK_FELL_BACK_DETAIL_DISABLED,
    }
}

/// What a Flatpak review is about besides its plan: the person's remote
/// its plan reads, and who an install is for (`None` for a removal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatpakAsk {
    pub remote: RemoteName,
    pub for_whom: Option<ForWhom>,
}

/// The box « Seulement pour moi » of an install's review, and under it what
/// the install means: for an administrator whose box is unchecked, that the
/// app is for every account on this computer, and, when the system has no
/// Flathub yet, that Flathub is added for every account too; for
/// a standard account, why the box cannot be unchecked. An install that fell
/// back to the person (no source for everyone can be used) has no box, only
/// its grey line, and in Advanced the reason. `None` when the
/// settings say only me, for a removal, and once the review is confirmed.
/// The label is drawn beside the box: the box's own label would borrow the
/// review.
pub(super) fn for_whom_block<'a>(
    state: &ReviewState,
    level: Level,
    i18n: &I18n,
    theme: &HyprnuxTheme,
) -> Option<Element<'a, crate::app::Message>> {
    let for_whom = state.flatpak()?.for_whom?;
    if state.is_started() {
        return None;
    }
    let sp = theme.spacing();
    let id = state.id();
    let tick = match for_whom {
        ForWhom::Me => return None,
        ForWhom::Everyone { only_me, .. } => Some(primitives::checkbox(
            "",
            only_me,
            move |on| crate::app::Message::Action(super::ActionMsg::FlatpakOnlyMe(id, on)),
            theme,
        )),
        ForWhom::Standard => Some(primitives::checkbox_disabled("", true, theme)),
        ForWhom::FellBack(_) => None,
    };
    let mut lines = Column::new().spacing(sp.xs);
    if let Some(tick) = tick {
        let label = primitives::body(&i18n.t(keys::REVIEW_FLATPAK_ONLY_ME), theme);
        lines = lines.push(
            row![tick, label]
                .spacing(sp.xs)
                .align_y(iced::alignment::Vertical::Center),
        );
    }
    // Who the app is for, a standard account's reason, or the line of an
    // install that fell back: a sentence, then the detail after it.
    for (text, style) in for_whom.lines_under_the_box(level, i18n) {
        lines = lines.push(match style {
            LineStyle::Sentence => primitives::body_secondary(&text, theme),
            LineStyle::Detail => primitives::caption_secondary(&text, theme),
        });
    }
    Some(lines.into())
}

// --- the offers a button acts on ---

/// The user offering of `item` a press acts on: of the Flatpak offerings in
/// the person's installation that `wanted` accepts, the one from Flathub
/// first, then the `stable` branch, then by key, so the same item gives the
/// same offering in any order. An offering in the system installation is
/// never one, and neither is a runtime.
fn user_offering(item: &Item, wanted: fn(&Status) -> bool) -> Option<(PackageName, RemoteName)> {
    item.entry
        .offerings()
        .iter()
        .filter(|offering| wanted(&offering.status))
        .filter_map(|offering| match &offering.key {
            PackageKey::Flatpak {
                installation: FlatpakInstallation::User,
                remote,
                flatpak_ref,
            } if flatpak_ref.kind() == FlatpakKind::App => Some((remote, flatpak_ref)),
            _ => None,
        })
        .min_by_key(|(remote, flatpak_ref)| {
            (
                remote.as_str() != FLATHUB_REMOTE_NAME,
                flatpak_ref.branch() != "stable",
                flatpak_ref.as_str().to_string(),
            )
        })
        // The app's id names the target; the backend resolves the branch.
        // An id that is not a package name is no target.
        .and_then(|(remote, flatpak_ref)| {
            Some((
                flatpak_ref.id().parse::<PackageName>().ok()?,
                remote.clone(),
            ))
        })
}

/// The app and the remote an Install press on `item` asks for: the offer
/// shown (`picked` is the one chosen in « Une autre source ») is Flatpak's,
/// the item is to be installed, and the person's installation has it
/// available. `None` for everything else: such a button keeps doing what it
/// did.
pub fn install_target(item: &Item, picked: Option<SourceId>) -> Option<(PackageName, RemoteName)> {
    if item.card != Card::Install {
        return None;
    }
    let offer = crate::ui::browse::selected_offer(item, picked)?;
    if offer.source != SourceId::Flatpak {
        return None;
    }
    user_offering(item, |status| matches!(status, Status::Available { .. }))
}

/// The app and the remote a « Retirer » press on `item` asks to remove: an
/// installed app (never a part of the system) the person's installation
/// holds. A copy in the system installation is never the target, whether or
/// not the person has one too.
pub fn remove_target(item: &Item) -> Option<(PackageName, RemoteName)> {
    if !item.installed || item.kind.is_system() {
        return None;
    }
    user_offering(item, |status| matches!(status, Status::Installed { .. }))
}

/// The installation the Flatpak runs of `plan` change: the system's when
/// one of them is for everyone (a plan never mixes the two), else the
/// person's. What a retry of an action reads off the plan that action was
/// reviewed as, so a removal for everyone is asked again for everyone.
pub fn installation_of(plan: &Transaction) -> FlatpakInstallation {
    let everyone = plan
        .steps()
        .iter()
        .filter_map(|step| step.flatpak())
        .any(|step| step.run().scope() == FlatpakInstallation::System);
    if everyone {
        FlatpakInstallation::System
    } else {
        FlatpakInstallation::User
    }
}

/// Whether `item` is held by the system installation and not by the
/// person's: it shows the badge « Pour tout l’ordinateur » and no button.
pub fn is_system_only(item: &Item) -> bool {
    let mut system = false;
    for offering in item.entry.offerings() {
        if let PackageKey::Flatpak { installation, .. } = &offering.key {
            match installation {
                FlatpakInstallation::User => return false,
                FlatpakInstallation::System => system = true,
            }
        }
    }
    system
}

/// The badge of an app the system holds: « Pour tout l’ordinateur », and
/// what it means as its tooltip.
pub fn system_badge<'a, M: 'a>(i18n: &I18n, theme: &HyprnuxTheme) -> Element<'a, M> {
    components::source_badge_with_tooltip(
        &i18n.t(keys::FLATPAK_SYSTEM_BADGE),
        Some(BadgeIcon::Glyph(IconName::Desktop)),
        &i18n.t(keys::FLATPAK_SYSTEM_BADGE_ABOUT),
        theme,
    )
}

// --- the permissions ---

/// What a plan lets its apps reach, and whether an update asks for more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    pub summary: PermissionSummary,
    /// An update asks for more than the installed app had.
    pub added: bool,
}

impl Access {
    /// The permissions of the Flatpak steps of `plan`, all of them in one
    /// (see [`merged`](Self::merged)). `None` for a plan with no permissions
    /// to show: a removal, or no Flatpak step.
    pub fn of(plan: &Transaction) -> Option<Self> {
        Self::merged(plan.steps().iter().filter_map(|step| {
            let flatpak = step.flatpak()?;
            Some((flatpak.permissions()?, flatpak.permissions_added()))
        }))
    }

    /// Several apps' permissions in one: what any of them reaches is what the
    /// review says, so nothing a step asks for is left out, and the banner
    /// shows when any of them asks for more.
    pub fn merged<'a>(
        parts: impl IntoIterator<Item = (&'a PermissionSummary, bool)>,
    ) -> Option<Self> {
        let mut access: Option<Self> = None;
        for (summary, added) in parts {
            match &mut access {
                None => {
                    access = Some(Self {
                        summary: summary.clone(),
                        added,
                    });
                }
                Some(all) => {
                    merge(&mut all.summary, summary);
                    all.added |= added;
                }
            }
        }
        access
    }

    /// The permissions of the plan of `state`, once it is made.
    pub fn of_review(state: &ReviewState) -> Option<Self> {
        let result = match &state.plan {
            Plan::Done(result) | Plan::Started(result, _) => result,
            Plan::Planning => return None,
        };
        match result.as_ref() {
            Ok(plan) => Self::of(plan),
            Err(_) => None,
        }
    }
}

/// `into` with everything `other` reaches too.
fn merge(into: &mut PermissionSummary, other: &PermissionSummary) {
    fn union(into: &mut Vec<String>, other: &[String]) {
        for entry in other {
            if !into.contains(entry) {
                into.push(entry.clone());
            }
        }
    }
    into.network |= other.network;
    union(&mut into.filesystems, &other.filesystems);
    union(&mut into.devices, &other.devices);
    union(&mut into.sockets, &other.sockets);
    union(&mut into.features, &other.features);
    union(&mut into.persistent, &other.persistent);
    union(&mut into.session_bus_names, &other.session_bus_names);
    union(&mut into.system_bus_names, &other.system_bus_names);
    into.session_bus_talk = into.session_bus_talk.saturating_add(other.session_bus_talk);
    into.system_bus_talk = into.system_bus_talk.saturating_add(other.system_bus_talk);
    into.unrestricted_home |= other.unrestricted_home;
    into.host_filesystem |= other.host_filesystem;
    into.escapes_sandbox |= other.escapes_sandbox;
    into.devel |= other.devel;
    into.secrets_sockets |= other.secrets_sockets;
    into.printing |= other.printing;
    into.starts_with_session |= other.starts_with_session;
    // One app's cut list is a cut list of the whole.
    into.truncated |= other.truncated;
    into.unlisted |= other.unlisted;
}

/// One thing the app may reach, in plain words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub icon: IconName,
    /// The access is a wide one: its icon is a warning.
    pub wide: bool,
    pub text: String,
}

/// One raw value of the Advanced rows: the metadata's own word, and what it
/// holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raw {
    pub label: String,
    pub value: String,
}

/// What the review says of the permissions, as strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permissions {
    pub heading: String,
    /// « Cette mise à jour demande de nouveaux accès ».
    pub added: Option<String>,
    /// Never empty: when the app reaches nothing special, the line says so;
    /// when a list was cut, the last line says there is more.
    pub lines: Vec<Line>,
    /// Hyprnux does not review the app.
    pub unreviewed: String,
    /// Advanced only.
    pub raw_heading: Option<String>,
    pub raw: Vec<Raw>,
}

/// The entries of `list` that grant something: the metadata writes a denial
/// with a leading `!`.
fn grants(list: &[String]) -> impl Iterator<Item = &str> {
    list.iter()
        .map(String::as_str)
        .filter(|entry| !entry.is_empty() && !entry.starts_with('!'))
}

/// An entry without its mode (`xdg-download:ro` is `xdg-download`).
fn base(entry: &str) -> &str {
    entry.split(':').next().unwrap_or(entry)
}

/// `text` for the screen: without the characters of [`is_invisible`] (the
/// values come from an app's own metadata; the backend's summary removes
/// the same ones), cut to [`RAW_CHARS`].
fn shown(text: &str) -> String {
    let mut chars = text.chars().filter(|c| !is_invisible(*c));
    let mut out: String = chars.by_ref().take(RAW_CHARS).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// A list's values for the Advanced rows, or « aucun ». `truncated` is the
/// summary's own flag (the backend cut or left out a value of one of its
/// lists, and does not say which): every list then ends with « … », an
/// empty one too, since what it lost may be all it had. The mark is added
/// once, even when this list is also cut here.
fn listed(list: &[String], none: &str, truncated: bool) -> String {
    let mut values: Vec<String> = list
        .iter()
        .take(RAW_ENTRIES)
        .map(|entry| shown(entry))
        .collect();
    if values.is_empty() && !truncated {
        return none.to_string();
    }
    if truncated || list.len() > RAW_ENTRIES {
        values.push("…".to_string());
    }
    values.join(", ")
}

impl Permissions {
    pub fn of(summary: &PermissionSummary, added: bool, level: Level, i18n: &I18n) -> Self {
        let mut lines = Vec::new();
        macro_rules! line {
            ($icon:expr, $wide:expr, $text:expr $(,)?) => {
                lines.push(Line {
                    icon: $icon,
                    wide: $wide,
                    text: $text,
                })
            };
        }
        // What lets the app act outside its own space comes first: the
        // backend read each flag before any bound.
        if summary.escapes_sandbox {
            line!(
                IconName::Warning,
                true,
                i18n.t(keys::REVIEW_FLATPAK_ESCAPES),
            );
        }
        if summary.devel {
            line!(IconName::Warning, true, i18n.t(keys::REVIEW_FLATPAK_DEVEL));
        }
        if summary.secrets_sockets {
            line!(
                IconName::Warning,
                true,
                i18n.t(keys::REVIEW_FLATPAK_SECRETS),
            );
        }
        if summary.starts_with_session {
            line!(
                IconName::Warning,
                true,
                i18n.t(keys::REVIEW_FLATPAK_STARTUP),
            );
        }
        if summary.network {
            line!(
                IconName::GlobeSimple,
                false,
                i18n.t(keys::REVIEW_FLATPAK_NETWORK),
            );
        }
        // Files: the wide accesses first, then how many other places.
        if summary.host_filesystem {
            line!(
                IconName::Warning,
                true,
                i18n.t(keys::REVIEW_FLATPAK_FILES_ALL),
            );
        }
        if summary.unrestricted_home {
            line!(
                IconName::Warning,
                true,
                i18n.t(keys::REVIEW_FLATPAK_FILES_HOME),
            );
        }
        let other = grants(&summary.filesystems)
            .filter(|entry| !matches!(base(entry), "home" | "host"))
            .count();
        if other > 0 {
            line!(
                IconName::Folder,
                false,
                i18n.t_count_with(keys::REVIEW_FLATPAK_FILES_SOME, other as u64, &[]),
            );
        }
        // Devices: the graphics card alone is what almost every app asks
        // for and is left to Advanced's raw values.
        if grants(&summary.devices).any(|device| device == "all") {
            line!(
                IconName::Warning,
                true,
                i18n.t(keys::REVIEW_FLATPAK_DEVICES_ALL),
            );
        } else if grants(&summary.devices).any(|device| device != "dri") {
            line!(
                IconName::Usb,
                false,
                i18n.t(keys::REVIEW_FLATPAK_DEVICES_SOME),
            );
        }
        if summary.printing {
            line!(
                IconName::Printer,
                false,
                i18n.t(keys::REVIEW_FLATPAK_PRINTING),
            );
        }
        if grants(&summary.features).any(|feature| matches!(feature, "bluetooth" | "canbus")) {
            line!(
                IconName::Bluetooth,
                false,
                i18n.t(keys::REVIEW_FLATPAK_HARDWARE),
            );
        }
        // Sound and screen.
        if grants(&summary.sockets).any(|socket| socket == "pulseaudio") {
            line!(
                IconName::SpeakerHigh,
                false,
                i18n.t(keys::REVIEW_FLATPAK_SOUND),
            );
        }
        if grants(&summary.sockets).any(|socket| socket == "x11") {
            line!(
                IconName::Monitor,
                false,
                i18n.t(keys::REVIEW_FLATPAK_SCREEN),
            );
        }
        // Other programs: a bus name it may talk to or own, or a whole bus.
        if summary.session_bus_talk > 0
            || summary.system_bus_talk > 0
            || !summary.session_bus_names.is_empty()
            || !summary.system_bus_names.is_empty()
            || grants(&summary.sockets).any(|socket| matches!(socket, "session-bus" | "system-bus"))
        {
            line!(
                IconName::ChatCircle,
                false,
                i18n.t(keys::REVIEW_FLATPAK_PROGRAMS),
            );
        }
        // What the app asks for that the store does not read: said, not
        // described, since the store cannot tell how wide it is.
        if summary.unlisted {
            line!(
                IconName::Question,
                false,
                i18n.t(keys::REVIEW_FLATPAK_UNLISTED),
            );
        }
        // « Nothing beyond its window » is said only of a list that is the
        // whole one: a cut list may have hidden what it left out.
        if lines.is_empty() && !summary.truncated {
            line!(IconName::Check, false, i18n.t(keys::REVIEW_FLATPAK_NONE));
        }
        // The values were cut to the backend's bounds: what is said above is
        // not all there is.
        if summary.truncated {
            line!(
                IconName::DotsThree,
                false,
                i18n.t(keys::REVIEW_FLATPAK_MORE)
            );
        }

        let advanced = level.is_advanced();
        let none = i18n.t(keys::REVIEW_FLATPAK_ADVANCED_NONE);
        let raw = if advanced {
            vec![
                Raw {
                    label: i18n.t(keys::REVIEW_FLATPAK_ADVANCED_LABEL_NETWORK),
                    value: i18n.t(if summary.network {
                        keys::REVIEW_FLATPAK_ADVANCED_YES
                    } else {
                        keys::REVIEW_FLATPAK_ADVANCED_NO
                    }),
                },
                Raw {
                    label: i18n.t(keys::REVIEW_FLATPAK_ADVANCED_LABEL_FILESYSTEMS),
                    value: listed(&summary.filesystems, &none, summary.truncated),
                },
                Raw {
                    label: i18n.t(keys::REVIEW_FLATPAK_ADVANCED_LABEL_DEVICES),
                    value: listed(&summary.devices, &none, summary.truncated),
                },
                Raw {
                    label: i18n.t(keys::REVIEW_FLATPAK_ADVANCED_LABEL_SOCKETS),
                    value: listed(&summary.sockets, &none, summary.truncated),
                },
                Raw {
                    label: i18n.t(keys::REVIEW_FLATPAK_ADVANCED_LABEL_SESSION_BUS),
                    value: listed(
                        &summary.session_bus_names,
                        &none,
                        summary.truncated
                            || summary.session_bus_talk > summary.session_bus_names.len(),
                    ),
                },
                Raw {
                    label: i18n.t(keys::REVIEW_FLATPAK_ADVANCED_LABEL_SYSTEM_BUS),
                    value: listed(
                        &summary.system_bus_names,
                        &none,
                        summary.truncated
                            || summary.system_bus_talk > summary.system_bus_names.len(),
                    ),
                },
                Raw {
                    label: i18n.t(keys::REVIEW_FLATPAK_ADVANCED_LABEL_FEATURES),
                    value: listed(&summary.features, &none, summary.truncated),
                },
                Raw {
                    label: i18n.t(keys::REVIEW_FLATPAK_ADVANCED_LABEL_PERSISTENT),
                    value: listed(&summary.persistent, &none, summary.truncated),
                },
            ]
        } else {
            Vec::new()
        };
        Self {
            heading: i18n.t(keys::REVIEW_FLATPAK_HEADING),
            added: added.then(|| i18n.t(keys::REVIEW_FLATPAK_ADDED)),
            lines,
            unreviewed: i18n.t(keys::REVIEW_FLATPAK_UNREVIEWED),
            raw_heading: advanced.then(|| i18n.t(keys::REVIEW_FLATPAK_ADVANCED_HEADING)),
            raw,
        }
    }

    /// Every text, in the order the block reads them.
    #[cfg(test)]
    pub fn all(&self) -> Vec<&str> {
        let mut texts = vec![self.heading.as_str()];
        texts.extend(self.added.as_deref());
        texts.extend(self.lines.iter().map(|line| line.text.as_str()));
        texts.push(self.unreviewed.as_str());
        texts.extend(self.raw_heading.as_deref());
        for raw in &self.raw {
            texts.extend([raw.label.as_str(), raw.value.as_str()]);
        }
        texts
    }
}

/// The block of what an app may reach: its heading, the banner of an update
/// that asks for more, a line for each thing, that Hyprnux does not review
/// the app, and in Advanced the raw values.
pub fn permissions_block<'a, M: Clone + 'a>(
    summary: &PermissionSummary,
    added: bool,
    level: Level,
    i18n: &I18n,
    theme: &HyprnuxTheme,
) -> Element<'a, M> {
    draw(&Permissions::of(summary, added, level, i18n), theme)
}

/// One thing an app may reach: its icon (a warning one for what reaches
/// outside the app's own space) and its words. The action's panel draws the
/// lines of the installed version with it too.
pub(crate) fn draw_line<'a, M: 'a>(line: &Line, theme: &HyprnuxTheme) -> Element<'a, M> {
    let size = theme.sizing().icon_medium;
    let icon: Element<'a, M> = if line.wide {
        primitives::icon_colored(line.icon, size, SemanticColor::Warning, theme)
    } else {
        primitives::icon(line.icon, size, theme)
    };
    row![icon, primitives::body(&line.text, theme)]
        .spacing(theme.spacing().sm)
        .align_y(iced::Alignment::Center)
        .into()
}

fn draw<'a, M: Clone + 'a>(permissions: &Permissions, theme: &HyprnuxTheme) -> Element<'a, M> {
    let sp = theme.spacing();
    let mut block = column![primitives::heading(
        &permissions.heading,
        HeadingLevel::Small,
        theme
    )]
    .spacing(sp.sm)
    .width(Length::Fill);
    if let Some(added) = &permissions.added {
        block = block.push(components::alert(
            IconName::Warning,
            added,
            AlertVariant::Warning,
            None,
            theme,
        ));
    }
    for line in &permissions.lines {
        block = block.push(draw_line(line, theme));
    }
    block = block.push(primitives::caption_secondary(
        &permissions.unreviewed,
        theme,
    ));
    if let Some(heading) = &permissions.raw_heading {
        block = block.push(components::group_header(heading, theme));
        for raw in &permissions.raw {
            block = block.push(
                column![
                    primitives::caption_secondary(&raw.label, theme),
                    primitives::mono(&raw.value, theme),
                ]
                .spacing(sp.xxs),
            );
        }
    }
    block.into()
}

/// The block of the review `state` shows, when its plan has permissions to
/// say.
pub(super) fn block_of<'a, M: Clone + 'a>(
    state: &ReviewState,
    level: Level,
    i18n: &I18n,
    theme: &HyprnuxTheme,
) -> Option<Element<'a, M>> {
    let access = Access::of_review(state)?;
    Some(permissions_block(
        &access.summary,
        access.added,
        level,
        i18n,
        theme,
    ))
}
