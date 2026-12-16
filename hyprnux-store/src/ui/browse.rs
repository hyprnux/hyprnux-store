//! The page of one app (`docs/ux-information-architecture.md`, « Fiche »):
//! a band with the icon, name, publisher, summary and the main button, the
//! source and one safety line; a strip of facts, the screenshots; then
//! About, Information and Similar apps ([`hero`]).
//!
//! **What is a fact and what is a claim.** Everything here is read from
//! the catalog, never decided by the page. The license is the packager's
//! declaration (the words of `refine::license_line`), a label and never a
//! guarantee. The safety line is shown only when pacman's own `SigLevel`
//! for the repository, read from `pacman-conf`, makes it refuse a package
//! that a fully trusted key did not sign
//! ([`Snapshot::verified_repos`]); with a weaker or unknown level the page
//! says nothing at all. It never says *who* signed: a key this computer
//! trusts may be the distribution's, a third-party repository's or the
//! person's own. There is no seal, no popularity and no count of users.
//! An app the team picked says « Choix de Hyprnux » under the source
//! line, the slot a seal would take, with the sentence that it is a
//! recommendation and nothing more, at both levels.
//!
//! The description and the summary are untrusted catalog text: they are
//! drawn as plain text, whatever markup they hold.
//!
//! **An app of the AUR's** (shown by `sources.aur.enabled` or
//! `sources.aur.browse`) says under its source line « Communauté, non
//! vérifiée par Hyprnux ». Its main button is Install only with
//! `sources.aur.enabled` on (it opens the review of its recipe); shown by
//! `browse` alone it has none. While `base-devel` is known to be missing, a
//! line says before any press that the build first offers to add some tools. Its
//! Information adds what the AUR says of it in Advanced (votes, popularity,
//! maintainer or orphaned, flagged out of date, first submitted, the
//! project's address as text, never a link). The AUR's metadata is a
//! search index, not a trust source: those are its words, shown as they
//! are.
//!
//! The main button opens the review of the app's packages when pacman
//! installs them here, and does nothing otherwise. « Une
//! autre source » exists only for an app with two offers or more, which
//! pacman alone never gives.
//!
//! **An app with a community version** (`catalog::link`: AUR packages
//! joined to it) keeps one page with a choice of « Version »: « Version
//! officielle » and « Version de la communauté » in Basic, « Arch Linux
//! (extra) » and « AUR » in Advanced. The page shows the official one first,
//! and the community's only when that is the one installed. On the
//! community choice the page carries the community badge, the AUR app's
//! variant picker, and Install goes through the AUR flow. On
//! an installed app, the other choice's button is « Changer de version »
//! (`ui::switch`).
//!
//! **Under a choice of two offers or more**, one line per offer says in a
//! few plain words what it is, ten at most and one line on
//! the band at 800 px: the official version is updated with the system,
//! Flathub's is kept apart and not checked by Hyprnux, nor is the
//! community's. At both levels: Advanced only adds.

use hyprnux_i18n::Num;
use hyprnux_ui::components::{
    self, BandInk, CardLayout, InstallButtonLabels, InstallButtonOptions,
};
use hyprnux_ui::icons::{icon_text, IconName};
use hyprnux_ui::primitives::{self, ButtonVariant, SegmentedSize};
use hyprnux_ui::theme::{FontRole, HyprnuxTheme};
use iced::widget::text::LineHeight;
use iced::widget::{column, container, row, text};
use iced::{Border, Color, Element, Length};

use super::action_panel;
use super::cards::{self, Mark, Pill, Style};
use super::categories;
use super::format;
use super::level::Level;
use super::package_id;
use super::page::{self, AurInstall, Catalog, Ctx};
use super::refine;
use super::review;
use super::review::aur_confirm::AurFlowMsg;
use super::switch::SwitchMsg;
use super::variant_picker::{PickerMsg, VariantPicker};
use crate::app::{LaunchMsg, Message};
use crate::catalog::community::{AurEntry, AurFacts};
use crate::catalog::merge::Entry;
use crate::catalog::snapshot::{Card, Item, ItemId, ItemSource, Snapshot};
use crate::catalog::{prefer, PackageKey, SourceOrder, Status};
use crate::i18n::{keys, I18n};
use crate::ident::SourceId;
use hyprnux_flathub_file::FLATHUB_REMOTE_NAME;

/// How many apps « Du même genre » lists.
pub const SIMILAR_LEN: usize = 3;

/// The widest a block of reading text is drawn: a line of a description
/// that spans a wide window is hard to follow.
const READING_WIDTH: f32 = 720.0;

/// What the page is drawn with, besides the context.
#[derive(Debug, Clone, Copy)]
pub struct PageLook {
    pub level: Level,
    /// What the pill of a similar app does.
    pub pill: Pill,
    /// `--qa-siglevel` (debug builds only): the signature policy the safety
    /// line is drawn for, instead of the one read. `Some(true)` is
    /// `Required`, `Some(false)` an unknown level. A release build never
    /// has one (the flag does not exist there) and ignores it.
    pub qa_signature: Option<bool>,
    /// The offer picked in « Une autre source » for this page.
    pub offer: Option<SourceId>,
}

impl PageLook {
    /// The defaults: Basic, nothing forced or picked.
    #[cfg(test)]
    pub fn new(level: Level) -> Self {
        Self {
            level,
            pill: Pill::Page,
            qa_signature: None,
            offer: None,
        }
    }
}

/// The offer a page shows: the one picked if the item has it, else its
/// default one in the default source order ([`default_offer`]).
pub fn selected_offer(item: &Item, picked: Option<SourceId>) -> Option<&ItemSource> {
    picked
        .and_then(|source| item.sources.iter().find(|offer| offer.source == source))
        .or_else(|| default_offer(item, &SourceOrder::default()))
}

/// The offer a page shows before any pick: the installed source, else the
/// first of `order` ([`prefer::default_source`]), so the AUR is shown first
/// only when it is the one installed or the only one.
pub fn default_offer<'a>(item: &'a Item, order: &SourceOrder) -> Option<&'a ItemSource> {
    prefer::default_source(item.entry.offerings(), order)
        .and_then(|source| item.sources.iter().find(|offer| offer.source == source))
        .or_else(|| item.sources.first())
}

/// The source `entry`'s installed packages come from, when it is installed.
pub fn installed_source(entry: &Entry) -> Option<SourceId> {
    prefer::installed_wins(entry.offerings(), None, &SourceOrder::default(), None)
        .map(|offering| offering.source())
}

/// Whether `item` is a catalog app with a community version joined to it.
fn has_community_version(item: &Item) -> bool {
    !item.is_community()
        && item
            .sources
            .iter()
            .any(|offer| offer.source == SourceId::Aur)
}

/// Whether `item`, an app of the repositories, is offered by Flathub too
///: its choice reads « Version », Flathub's named so. Not when
/// a remote added by hand offers it: that one keeps its source's name.
fn has_flathub_version(item: &Item) -> bool {
    item.sources
        .iter()
        .any(|offer| offer.source == SourceId::Pacman)
        && flatpak_is_flathub(item)
}

/// Whether the safety line shows for `offer`: pacman's `SigLevel` for
/// every repository the package comes from requires a signature by a fully
/// trusted key (`Required` and `TrustedOnly`, see
/// [`Snapshot::verified_repos`]). Anything weaker, unknown or missing: no.
/// Another source has no such line yet.
pub fn signature_checked(snapshot: &Snapshot, offer: &ItemSource, qa: Option<bool>) -> bool {
    if offer.source != SourceId::Pacman {
        return false;
    }
    #[cfg(debug_assertions)]
    if let Some(forced) = qa {
        return forced;
    }
    #[cfg(not(debug_assertions))]
    let _ = qa;
    !offer.repos.is_empty()
        && offer
            .repos
            .iter()
            .all(|repo| snapshot.verified_repos.contains(repo))
}

/// The apps of the same category as `item`, [`SIMILAR_LEN`] at most: the
/// installed ones first, then A–Z, never the app itself. The category is
/// the item's first one (grid order).
pub fn similar<'a>(snapshot: &'a Snapshot, item: &Item) -> Vec<&'a Item> {
    let Some(category) = item.categories.first() else {
        return Vec::new();
    };
    let mut others: Vec<&Item> = snapshot.by_category[category.index()]
        .iter()
        .map(|at| &snapshot.items[*at])
        .filter(|other| other.id != item.id)
        .collect();
    // Stable: the list is A–Z already, so a tie stays in name order.
    others.sort_by_key(|other| !other.installed);
    others.truncate(SIMILAR_LEN);
    others
}

/// The choice between offers (« Une autre source »): its label, each
/// offer's source, name and whether it is the shown one, and under it one
/// line per offer that says what it is, in the order of `options`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offers {
    pub label: String,
    pub options: Vec<(SourceId, String, bool)>,
    pub about: Vec<String>,
}

/// Every string of the page for one item, resolved at a level: what the
/// view draws, and what the tests read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// The category's name, over the title.
    pub overline: Option<String>,
    pub publisher: Option<String>,
    /// « Source : … ».
    pub source: Option<String>,
    /// The safety line, only when the policy requires verified packages.
    pub signature: Option<String>,
    /// Advanced adds how it is known.
    pub signature_detail: Option<String>,
    /// What Hyprnux says of the app (« Choix de Hyprnux »), and the line
    /// that says what that means; both or neither.
    pub endorsement: Option<String>,
    pub endorsement_about: Option<String>,
    /// Only with two offers or more.
    pub offers: Option<Offers>,
    /// Advanced only: the app the catalog may hold twice, by name and
    /// upstream, never merged.
    pub suggestion: Option<String>,
    /// An app of the AUR's, or the community version shown: « Communauté,
    /// non vérifiée par Hyprnux », at both levels.
    pub community: Option<String>,
    /// Whether the offer shown is the AUR's.
    pub aur: bool,
    /// Information: label and value, in order.
    pub info: Vec<(String, String)>,
    /// The glyph of each line of `info`, in the same order.
    pub info_glyphs: Vec<IconName>,
}

/// The Basic name of a source: pacman is « Applications du système
/// (pacman) », the AUR « Communauté », the others keep their own names.
fn basic_source_name(i18n: &I18n, source: SourceId) -> String {
    match source {
        SourceId::Pacman => i18n.t(keys::APP_SOURCE_PACMAN),
        SourceId::Aur => i18n.t(keys::APP_SOURCE_COMMUNITY),
        other => refine::source_name(i18n, other),
    }
}

/// The name of a choice of « Version »: official, the community's or
/// Flathub's in Basic, the repositories, the AUR or Flatpak in Advanced.
fn version_name(i18n: &I18n, offer: &ItemSource, advanced: bool, flathub: bool) -> String {
    match (offer.source, advanced) {
        (SourceId::Pacman, false) => i18n.t(keys::APP_VERSION_OFFICIAL),
        (SourceId::Aur, false) => i18n.t(keys::APP_VERSION_COMMUNITY),
        (SourceId::Flatpak, false) if flathub => i18n.t(keys::APP_VERSION_FLATHUB),
        (SourceId::Pacman, true) if !offer.repos.is_empty() => {
            let repos: Vec<&str> = offer.repos.iter().map(|repo| repo.as_str()).collect();
            i18n.t_with(
                keys::APP_ADVANCED_VERSION_OFFICIAL,
                &[("repo", &repos.join(", "))],
            )
        }
        (source, true) => refine::source_name(i18n, source),
        (source, false) => basic_source_name(i18n, source),
    }
}

/// What an offer is, in a few plain words, for the line under the choice:
/// the same at both levels. `flathub` is whether every Flatpak offering of
/// the app is Flathub's. A source the choice never shows has none.
fn offer_about(i18n: &I18n, source: SourceId, flathub: bool) -> Option<String> {
    let key = match source {
        SourceId::Pacman => keys::APP_VERSION_ABOUT_OFFICIAL,
        SourceId::Aur => keys::APP_VERSION_ABOUT_COMMUNITY,
        SourceId::Flatpak if flathub => keys::APP_VERSION_ABOUT_FLATHUB,
        SourceId::Flatpak => keys::APP_VERSION_ABOUT_FLATPAK,
        SourceId::AppImage | SourceId::Snap | SourceId::Apt => return None,
    };
    Some(i18n.t(key))
}

/// Whether `item` has Flatpak offerings and every one is Flathub's.
fn flatpak_is_flathub(item: &Item) -> bool {
    let mut remotes = item
        .entry
        .offerings()
        .iter()
        .filter_map(|offering| match &offering.key {
            PackageKey::Flatpak { remote, .. } => Some(remote.as_str()),
            _ => None,
        })
        .peekable();
    remotes.peek().is_some() && remotes.all(|remote| remote == FLATHUB_REMOTE_NAME)
}

/// The remotes other than Flathub that offer `item` when every Flatpak offer
/// of it is theirs (an app of such a remote is one of its own),
/// joined by commas; `None` for every other app.
fn elsewhere_remotes(item: &Item) -> Option<String> {
    let mut remotes: Vec<&str> = item
        .entry
        .offerings()
        .iter()
        .filter_map(|offering| match &offering.key {
            PackageKey::Flatpak { remote, .. } => Some(remote.as_str()),
            _ => None,
        })
        .collect();
    remotes.sort_unstable();
    remotes.dedup();
    let elsewhere =
        !remotes.is_empty() && remotes.iter().all(|remote| *remote != FLATHUB_REMOTE_NAME);
    elsewhere.then(|| remotes.join(", "))
}

/// The name of `offer`'s source as the page shows it: an app of a remote
/// other than Flathub names that remote, at both levels.
fn page_source_name(i18n: &I18n, item: &Item, offer: &ItemSource, advanced: bool) -> String {
    let name = if advanced {
        refine::offer_source_label(offer, i18n)
    } else {
        basic_source_name(i18n, offer.source)
    };
    match elsewhere_remotes(item).filter(|_| offer.source == SourceId::Flatpak) {
        Some(remote) => i18n.t_with(
            keys::APP_SOURCE_FROM_REMOTE,
            &[("source", &name), ("remote", &remote)],
        ),
        None => name,
    }
}

/// The version the offer's package is at: the newest the source offers,
/// else the installed one. `aur` is the item's community version.
fn version_of(item: &Item, offer: &ItemSource, aur: Option<&AurEntry>) -> Option<String> {
    let offering = item
        .entry
        .offerings()
        .iter()
        .chain(aur.map(AurEntry::offerings).unwrap_or_default())
        .find(|offering| offering.source() == offer.source)?;
    Some(match &offering.status {
        Status::Available { version } => version.clone(),
        Status::Installed {
            version, offered, ..
        } => offered.clone().unwrap_or_else(|| version.clone()),
    })
}

/// The names of the offer's packages, for Advanced. `aur` is the item's
/// community version.
fn package_names(item: &Item, offer: &ItemSource, aur: Option<&AurEntry>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let offerings = item
        .entry
        .offerings()
        .iter()
        .chain(aur.map(AurEntry::offerings).unwrap_or_default());
    for offering in offerings.filter(|offering| offering.source() == offer.source) {
        if let PackageKey::Pacman { name, .. } | PackageKey::Aur { name } = &offering.key {
            if !names.iter().any(|known| known == name.as_str()) {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// The facts of `item`'s page.
pub fn facts(snapshot: &Snapshot, item: &Item, i18n: &I18n, look: &PageLook) -> Facts {
    let advanced = look.level.is_advanced();
    let offer = selected_offer(item, look.offer);
    let category = item
        .categories
        .first()
        .map(|category| i18n.t(categories::label(*category)));
    let publisher = item.developer.clone().filter(|name| !name.is_empty());

    let source_name = |source: SourceId| {
        if advanced {
            refine::source_name(i18n, source)
        } else {
            basic_source_name(i18n, source)
        }
    };
    let source = offer.map(|offer| {
        let name = page_source_name(i18n, item, offer, advanced);
        i18n.t_with(keys::APP_SOURCE, &[("source", &name)])
    });

    let checked = offer.is_some_and(|offer| signature_checked(snapshot, offer, look.qa_signature));
    let endorsement = item.endorsement.map(cards::endorsement_keys);
    let linked = has_community_version(item);
    let aur_shown = offer.is_some_and(|offer| offer.source == SourceId::Aur);
    let community_version = snapshot.aur_entry(item).filter(|_| linked);
    let flathub = has_flathub_version(item);
    let versions = linked || flathub;
    let offers = (item.sources.len() >= 2).then(|| {
        let options: Vec<(SourceId, String, bool)> = item
            .sources
            .iter()
            .map(|other| {
                let name = if versions {
                    version_name(i18n, other, advanced, flathub)
                } else {
                    source_name(other.source)
                };
                (
                    other.source,
                    name,
                    offer.is_some_and(|shown| shown.source == other.source),
                )
            })
            .collect();
        let flathub_only = flatpak_is_flathub(item);
        let about = options
            .iter()
            .filter_map(|(source, name, _)| {
                offer_about(i18n, *source, flathub_only).map(|about| {
                    i18n.t_with(
                        keys::APP_VERSION_ABOUT_LINE,
                        &[("name", name), ("about", &about)],
                    )
                })
            })
            .collect();
        Offers {
            label: if versions {
                i18n.t(keys::APP_VERSION_LABEL)
            } else {
                i18n.t(keys::APP_OTHER_SOURCE)
            },
            options,
            about,
        }
    });

    let mut info = Vec::new();
    let mut info_glyphs = Vec::new();
    let mut add = |glyph: IconName, row: (String, String)| {
        info_glyphs.push(glyph);
        info.push(row);
    };
    if let Some(publisher) = &publisher {
        add(
            IconName::UserCircle,
            (i18n.t(keys::APP_INFO_LABEL_PUBLISHER), publisher.clone()),
        );
    }
    if let Some(version) = offer.and_then(|offer| version_of(item, offer, community_version)) {
        add(
            IconName::Tag,
            (i18n.t(keys::APP_INFO_LABEL_VERSION), version),
        );
    }
    // Advanced shows the packager's own text, and « not specified » (Basic's
    // word) when there is none: Advanced only adds.
    let license = refine::license_line(item, look.level, i18n)
        .unwrap_or_else(|| i18n.t(keys::LIST_LICENSE_UNSPECIFIED));
    add(
        IconName::Scales,
        (i18n.t(keys::APP_INFO_LABEL_LICENSE), license),
    );
    if let Some(offer) = offer {
        // One row: Advanced names the exact repository in parentheses, as
        // the source line and the cards do.
        let name = page_source_name(i18n, item, offer, advanced);
        add(
            IconName::DownloadSimple,
            (i18n.t(keys::APP_INFO_LABEL_SOURCE), name),
        );
    }
    if let Some(category) = &category {
        let glyph = item
            .categories
            .first()
            .map_or(IconName::SquaresFour, |first| categories::icon(*first));
        add(
            glyph,
            (i18n.t(keys::APP_INFO_LABEL_CATEGORY), category.clone()),
        );
    }
    if let Some(updated) = item.updated_at {
        add(
            IconName::CalendarBlank,
            (
                i18n.t(keys::APP_INFO_LABEL_UPDATED),
                format::month_year(i18n, updated),
            ),
        );
    }
    if advanced {
        if let Some(offer) = offer {
            let packages = package_names(item, offer, community_version);
            if !packages.is_empty() {
                add(
                    IconName::Package,
                    (
                        i18n.t(keys::APP_ADVANCED_INFO_LABEL_PACKAGE),
                        packages.join(", "),
                    ),
                );
            }
        }
        let aur = match &item.aur {
            Some(aur) => aur_rows(item, aur, i18n),
            None => community_version
                .filter(|_| aur_shown)
                .map(|entry| aur_rows(item, entry.lead().facts, i18n))
                .unwrap_or_default(),
        };
        for row in aur {
            add(IconName::Users, row);
        }
        add(
            IconName::IdentificationCard,
            (
                i18n.t(keys::APP_ADVANCED_INFO_LABEL_ID),
                item.id.text().to_string(),
            ),
        );
    }

    #[cfg(feature = "net")]
    let suggestion = match &item.id {
        ItemId::App(id) if advanced => snapshot
            .suggestions
            .other(id)
            .map(|other| i18n.t_with(keys::APP_ADVANCED_SUGGESTION, &[("id", other.as_str())])),
        _ => None,
    };
    #[cfg(not(feature = "net"))]
    let suggestion = None;

    Facts {
        overline: category,
        publisher,
        source,
        signature: checked.then(|| i18n.t(keys::APP_SIGNATURE)),
        signature_detail: (checked && advanced).then(|| i18n.t(keys::APP_ADVANCED_SIGNATURE)),
        endorsement: endorsement.map(|(label, _)| i18n.t(label)),
        endorsement_about: endorsement.map(|(_, about)| i18n.t(about)),
        offers,
        suggestion,
        community: (item.is_community() || aur_shown).then(|| i18n.t(keys::CARD_COMMUNITY)),
        aur: aur_shown,
        info,
        info_glyphs,
    }
}

/// What the AUR says of `item`, for Advanced: its words, as text.
fn aur_rows(item: &Item, aur: &AurFacts, i18n: &I18n) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if aur.base.as_str() != item.name {
        rows.push((i18n.t(keys::APP_ADVANCED_AUR_BASE), aur.base.to_string()));
    }
    rows.push((
        i18n.t(keys::APP_ADVANCED_AUR_VOTES),
        i18n.format_number(aur.votes),
    ));
    rows.push((
        i18n.t(keys::APP_ADVANCED_AUR_POPULARITY),
        i18n.format_number(Num::with_decimals(aur.popularity_milli as f64 / 1000.0, 2)),
    ));
    rows.push((
        i18n.t(keys::APP_ADVANCED_AUR_MAINTAINER),
        aur.maintainer
            .clone()
            .unwrap_or_else(|| i18n.t(keys::APP_ADVANCED_AUR_ORPHAN)),
    ));
    if let Some(flagged) = aur.out_of_date {
        rows.push((
            i18n.t(keys::APP_ADVANCED_AUR_OUT_OF_DATE),
            format::month_year(i18n, flagged),
        ));
    }
    rows.push((
        i18n.t(keys::APP_ADVANCED_AUR_SUBMITTED),
        format::month_year(i18n, aur.first_submitted),
    ));
    if let Some(upstream) = &aur.upstream {
        rows.push((i18n.t(keys::APP_ADVANCED_AUR_UPSTREAM), upstream.clone()));
    }
    rows
}

/// The page of one app.
pub fn app<'a>(
    ctx: &Ctx<'a>,
    catalog: Catalog<'a>,
    id: &ItemId,
    look: &PageLook,
) -> Element<'a, Message> {
    if let Some(waiting) = page::without_snapshot(ctx, catalog, 3) {
        return waiting;
    }
    let item = catalog.ready().and_then(|snapshot| snapshot.item(id));
    let (Some(snapshot), Some(item)) = (catalog.ready(), item) else {
        // An app of the AUR's while its catalogue loads, or its check
        // failed: what the check says.
        if matches!(id, ItemId::Package(PackageKey::Aur { .. })) {
            if let Some(state) = page::community_state(ctx, look.level) {
                return state;
            }
        }
        return components::empty_state(
            IconName::Storefront,
            &ctx.i18n.t(keys::APP_UNAVAILABLE),
            "",
            None::<Element<'_, Message>>,
            ctx.theme,
        );
    };
    let facts = facts(snapshot, item, ctx.i18n, look);
    hero::page(*ctx, snapshot, item, facts, *look)
}

/// « Du même genre »: the similar apps as rows, `None` when there is none.
fn similar_section<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    item: &Item,
    look: &PageLook,
) -> Option<Element<'a, Message>> {
    let theme = ctx.theme;
    let others = similar(snapshot, item);
    if others.is_empty() {
        return None;
    }
    let style = Style {
        layout: CardLayout::Row,
        pill: look.pill,
        size: false,
        anchored: true,
    };
    let rows = others
        .into_iter()
        .map(|other| cards::card(ctx, other, style))
        .collect();
    Some(
        column![
            components::group_header(&ctx.i18n.t(keys::APP_SIMILAR), theme),
            page::cards_layout(ctx, rows, CardLayout::Row),
        ]
        .spacing(theme.spacing().xs)
        .into(),
    )
}

/// A line of the band's text.
fn line<'a>(
    content: String,
    size: f32,
    font: iced::Font,
    color: Color,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    text(content)
        .font(font)
        .size(size)
        .style(theme.text_style(color))
        .into()
}

/// The band's title lines: the overline, the name, its package, the
/// publisher and the summary.
pub(super) fn title_lines<'a>(
    ctx: &Ctx<'a>,
    snapshot: &Snapshot,
    item: &'a Item,
    facts: &Facts,
    look: &PageLook,
    inks: &BandInk,
) -> iced::widget::Column<'a, Message> {
    let theme = ctx.theme;
    let typography = theme.typography();
    let fonts = theme.fonts();
    let semibold = theme.text_at_weight(typography.weights.semibold);

    let mut lines = column![].spacing(theme.spacing().xxs).width(Length::Fill);
    if let Some(overline) = &facts.overline {
        lines = lines.push(line(
            overline.to_uppercase(),
            typography.label,
            theme.label_font(),
            inks.secondary,
            theme,
        ));
    }
    lines = lines.push(line(
        item.name.clone(),
        typography.display,
        semibold,
        inks.primary,
        theme,
    ));
    // The package the page shows, so two apps of one name are told apart.
    if let Some(id) = package_id::of_page(ctx, item, snapshot.aur_entry(item), look.offer) {
        lines = lines.push(package_id::line(ctx, id, inks.secondary));
    }
    if let Some(publisher) = &facts.publisher {
        lines = lines.push(line(
            publisher.clone(),
            typography.body,
            fonts.text,
            inks.secondary,
            theme,
        ));
    }
    if !item.summary.is_empty() {
        lines = lines.push(line(
            item.summary.clone(),
            typography.body,
            fonts.text,
            inks.primary,
            theme,
        ));
    }
    lines
}

/// The band's meta lines: the source, the mark, the safety line, the
/// choice of offers with a line on each, and the community badge.
pub(super) fn meta_lines<'a>(
    ctx: &Ctx<'a>,
    item: &'a Item,
    facts: &Facts,
    inks: &BandInk,
) -> iced::widget::Column<'a, Message> {
    let theme = ctx.theme;
    let typography = theme.typography();
    let fonts = theme.fonts();
    let mut meta = column![].spacing(theme.spacing().xxs);
    if let Some(source) = &facts.source {
        meta = meta.push(line(
            source.clone(),
            typography.caption,
            fonts.small,
            inks.secondary,
            theme,
        ));
    }
    if let (Some(label), Some(about)) = (&facts.endorsement, &facts.endorsement_about) {
        meta = meta.push(match page_mark(ctx.mark, inks) {
            PageMark::Line => icon_line(
                IconName::ThumbsUp,
                label,
                typography.caption,
                fonts.small,
                inks,
                theme,
            ),
            PageMark::Banded(ink) => banded_badge(label, about, ink, theme),
            PageMark::Own => cards::mark(ctx, label, about),
        });
        meta = meta.push(line(
            about.clone(),
            typography.caption,
            fonts.small,
            inks.secondary,
            theme,
        ));
    }
    if let Some(signature) = &facts.signature {
        meta = meta.push(icon_line(
            IconName::ShieldCheck,
            signature,
            typography.caption,
            fonts.small,
            inks,
            theme,
        ));
        if let Some(detail) = &facts.signature_detail {
            meta = meta.push(line(
                detail.clone(),
                typography.caption,
                fonts.small,
                inks.secondary,
                theme,
            ));
        }
    }
    if let Some(offers) = &facts.offers {
        meta = meta.push(offers_row(&item.id, offers, inks, theme));
        for about in &offers.about {
            meta = meta.push(line(
                about.clone(),
                typography.caption,
                fonts.small,
                inks.secondary,
                theme,
            ));
        }
    }
    if let Some(suggestion) = &facts.suggestion {
        meta = meta.push(line(
            suggestion.clone(),
            typography.caption,
            fonts.small,
            inks.secondary,
            theme,
        ));
    }
    if facts.community.is_some() {
        meta = meta.push(cards::community_badge(ctx));
    }
    #[cfg(feature = "net")]
    if held_by_system_only(item) {
        meta = meta.push(review::flatpak::system_badge(ctx.i18n, theme));
    }
    meta
}

/// The band's actions, in order: the AUR variants, the main button and
/// « Retirer », what is missing for the AUR, and the app's last action.
pub(super) fn actions<'a>(
    ctx: &Ctx<'a>,
    snapshot: &Snapshot,
    item: &'a Item,
    facts: &Facts,
    look: &PageLook,
    inks: &BandInk,
) -> Vec<Element<'a, Message>> {
    let theme = ctx.theme;
    let mut out: Vec<Element<'a, Message>> = Vec::new();
    // An app of the AUR's has no pill on its card, but its page has Install
    // while the AUR is on: it opens the review of its recipe. Without AUR
    // building, the page says so in its place and offers nothing. The
    // community version of a catalog app does the same once chosen.
    let pill = cards::pill_for(item, look.pill, ctx.can_install);
    let aur_install = (item.is_community() || facts.aur) && ctx.aur_install == AurInstall::On;
    // An app only the system holds (Flatpak's system installation) has the
    // badge and no button: the person's installation has none of it.
    let button = ((pill != Pill::Hidden || aur_install) && !held_by_system_only(item))
        .then(|| main_button(ctx, item, look));
    // Its variants, above Install: the segment chosen is what it takes. Not
    // on the community version already installed: there is nothing to pick.
    let installed_shown = has_community_version(item)
        && facts.aur
        && installed_source(&item.entry) == Some(SourceId::Aur);
    if aur_install && !installed_shown {
        if let Some(picker) = variant_picker(ctx, item, snapshot.aur_entry(item)) {
            let id = item.id.clone();
            out.push(
                picker
                    .view(ctx.i18n, theme, look.level.is_advanced())
                    .map(move |msg| Message::Aur(AurFlowMsg::Picker(id.clone(), msg))),
            );
        }
    }
    match (button, remove_button(ctx, item)) {
        (Some(button), Some(remove)) => {
            out.push(
                row![button, remove]
                    .spacing(theme.spacing().sm)
                    .align_y(iced::Alignment::Center)
                    .into(),
            );
        }
        (Some(button), None) => out.push(button),
        (None, Some(remove)) => out.push(remove),
        (None, None) => {}
    }
    // Before any press: the build starts by offering the tools it needs
    // (the install's own question, in the same gesture), when pacman says
    // they are not there.
    if aur_install && !item.installed && snapshot.build_tools_installed == Some(false) {
        out.push(aur_build_tools(inks, theme, ctx.i18n));
    }
    if (item.is_community() || facts.aur) && ctx.aur_install == AurInstall::Missing {
        out.push(aur_missing(look.level, inks, theme, ctx.i18n));
    }
    // The app's last action: where it is, its Cancel, how it ended.
    if let Some(shown) = ctx.actions.of_item(&item.id) {
        let panel = action_panel::Panel::of(shown, ctx.i18n, look.level);
        out.push(action_panel::view(&panel, ctx.sweep, theme));
    }
    out
}

/// The sentence under an AUR app's Install while the build tools
/// (`base-devel`) are not installed: said before the press, the install's
/// own question then offers to add them.
fn aur_build_tools<'a>(inks: &BandInk, theme: &HyprnuxTheme, i18n: &I18n) -> Element<'a, Message> {
    line(
        i18n.t(keys::AUR_BUILD_TOOLS),
        theme.typography().body,
        theme.fonts().text,
        inks.primary,
        theme,
    )
}

/// Where Install would be on an AUR app's page while the AUR install's
/// entry point is not installed: the Basic sentence, and Advanced's line
/// that names it. Nothing to press: the store never installs it by itself.
fn aur_missing<'a>(
    level: Level,
    inks: &BandInk,
    theme: &HyprnuxTheme,
    i18n: &I18n,
) -> Element<'a, Message> {
    let typography = theme.typography();
    let fonts = theme.fonts();
    let mut lines = column![line(
        i18n.t(keys::AUR_MISSING_BASIC),
        typography.body,
        fonts.text,
        inks.primary,
        theme,
    )]
    .spacing(theme.spacing().xxs);
    if level.is_advanced() {
        lines = lines.push(line(
            i18n.t(keys::AUR_MISSING_DETAIL),
            typography.caption,
            fonts.small,
            inks.secondary,
            theme,
        ));
    }
    lines.into()
}

/// The variant picker of AUR app `item`, whose AUR packages are `entry`:
/// the one the window keeps while it is this app's, else a fresh one with
/// the preference preselected.
pub(super) fn variant_picker(
    ctx: &Ctx<'_>,
    item: &Item,
    entry: Option<&AurEntry>,
) -> Option<VariantPicker> {
    match (ctx.aur_pick, entry) {
        (Some(pick), _) if pick.item == item.id => Some(pick.picker.clone()),
        (_, Some(entry)) => Some(VariantPicker::new(entry, ctx.aur_preferred)),
        _ => None,
    }
}

/// Whether only Flatpak's system installation holds `item`.
fn held_by_system_only(item: &Item) -> bool {
    #[cfg(feature = "net")]
    {
        review::flatpak::is_system_only(item)
    }
    #[cfg(not(feature = "net"))]
    {
        let _ = item;
        false
    }
}

/// What the main button of `item`'s page says and sends before any action
/// shows on it: Install (the AUR flow for the AUR's offer, else pacman's
/// review), or « Changer de version » on an installed app whose other
/// version is shown.
fn main_press(ctx: &Ctx<'_>, item: &Item, look: &PageLook) -> (String, Option<Message>) {
    let catalog_label = ctx.i18n.t(cards::pill_label_for(item));
    let shown = selected_offer(item, look.offer).map(|offer| offer.source);
    let installed = installed_source(&item.entry);
    let switchable =
        |source: Option<SourceId>| matches!(source, Some(SourceId::Pacman | SourceId::Aur));
    if has_community_version(item) && switchable(installed) && switchable(shown) {
        if let Some(to) = shown.filter(|shown| Some(*shown) != installed) {
            let can = ctx.can_remove
                && match to {
                    SourceId::Aur => ctx.aur_install == AurInstall::On,
                    _ => ctx.can_install,
                };
            let press = can.then(|| Message::Switch(SwitchMsg::Ask(item.id.clone(), to)));
            return (ctx.i18n.t(keys::APP_SWITCH), press);
        }
    }
    let aur = Message::Aur(AurFlowMsg::Picker(item.id.clone(), PickerMsg::Install));
    let pressed = if item.is_community() {
        (ctx.aur_install == AurInstall::On).then_some(aur)
    } else if shown == Some(SourceId::Aur) {
        (ctx.aur_install == AurInstall::On && installed.is_none()).then_some(aur)
    } else {
        review::press(item, look.offer, ctx.can_install)
    };
    (catalog_label, pressed)
}

/// The page's main button, as its app's last action shows it: working
/// (off: its Cancel is under it), installed (off: nothing to do until the
/// catalog shows the app installed), « Réessayer » (a new review), or the
/// catalog's own button.
fn main_button<'a>(ctx: &Ctx<'a>, item: &Item, look: &PageLook) -> Element<'a, Message> {
    let (catalog_label, pressed) = main_press(ctx, item, look);
    let (label, state, press) = match action_panel::overlay(ctx.actions, item, ctx.i18n) {
        Some(action_panel::Overlay::Working { progress, phase }) => (
            catalog_label,
            components::InstallState::Working {
                progress,
                phase: Some(phase),
            },
            None,
        ),
        Some(action_panel::Overlay::Installed(label) | action_panel::Overlay::Removed(label)) => {
            (label, components::InstallState::Done, None)
        }
        Some(action_panel::Overlay::Retry(label)) => {
            (label, components::InstallState::Failed, pressed)
        }
        None => (
            catalog_label,
            components::InstallState::Idle,
            idle_press(item, pressed),
        ),
    };
    components::install_button_with_labels(
        &label,
        state,
        InstallButtonOptions {
            disabled: press.is_none(),
            spinner_angle: ctx.sweep * 360.0,
            ..InstallButtonOptions::default()
        },
        press.unwrap_or(Message::Inert),
        &InstallButtonLabels {
            working: ctx.i18n.t(keys::CARD_WORKING),
        },
        ctx.theme,
    )
}

/// What the main button sends while no action shows on it: its press, else
/// nothing for an app with an update (pacman updates the whole system,
/// never one app: the button is drawn off, never a « Mettre à jour » that
/// does nothing), else the start of the app when « Ouvrir » has something to
/// start (`Item::launch`), else [`Message::Inert`]: an installed app with
/// nothing to open says « Installé » and sends it, and opens nothing.
fn idle_press(item: &Item, pressed: Option<Message>) -> Option<Message> {
    match pressed {
        Some(press) => Some(press),
        None if item.card == Card::Update => None,
        None if item.card == Card::Open && item.launch.is_some() => {
            Some(Message::Launch(LaunchMsg::Start(item.id.clone())))
        }
        None => Some(Message::Inert),
    }
}

/// « Retirer », beside the main button of an installed app: it opens the
/// review of its removal, which says what goes and confirms nothing by
/// itself. Not while the app's last action is shown on the main button (it
/// runs, or its end waits for the catalog), nor where the source offers no
/// removal.
fn remove_button<'a>(ctx: &Ctx<'a>, item: &Item) -> Option<Element<'a, Message>> {
    if action_panel::overlay(ctx.actions, item, ctx.i18n).is_some() {
        return None;
    }
    let press = review::press_remove(item, ctx.can_remove)?;
    Some(primitives::button(
        ctx.i18n.t(keys::ACTION_VERB_REMOVE),
        ButtonVariant::Secondary,
        press,
        ctx.theme,
    ))
}

/// How the page draws the mark, whose inks it takes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PageMark {
    /// The `text` mark: a line in the header's inks, as the safety line.
    Line,
    /// The `badge` mark on the band: its words, glyph and outline in this
    /// band ink, which holds its contrast on the whole band where the
    /// neutral badge's `text_secondary` does not.
    Banded(Color),
    /// The pill as on a card: the `accent` mark, its own fill and ink.
    Own,
}

/// The mark `mark` on the band drawn in `inks`.
fn page_mark(mark: Mark, inks: &BandInk) -> PageMark {
    match mark {
        Mark::Text => PageMark::Line,
        Mark::Badge => PageMark::Banded(inks.secondary),
        Mark::Accent => PageMark::Own,
    }
}

/// The `badge` mark on a band: `source_badge`'s outlined pill (its height,
/// padding, glyph and label sizes) with `ink` for the words, the glyph and
/// the outline, and `about` as its tooltip.
fn banded_badge<'a>(
    label: &str,
    about: &str,
    ink: Color,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sizing = theme.sizing();
    let height = sizing.badge_height;
    let font = theme.font_at_weight(FontRole::Small, theme.typography().weights.medium);
    let content = row![
        icon_text(IconName::ThumbsUp, sizing.badge_icon)
            .line_height(LineHeight::Relative(1.0))
            .style(theme.text_style(ink)),
        text(label.to_string())
            .size(theme.typography().label)
            .font(font)
            .line_height(LineHeight::Relative(1.0))
            .style(theme.text_style(ink)),
    ]
    .spacing(theme.spacing().xxs)
    .align_y(iced::Alignment::Center);
    let pill = container(content)
        .padding([0.0, theme.spacing().xs])
        .center_y(Length::Fixed(height))
        .style(move |_theme: &iced::Theme| container::Style {
            border: Border {
                color: ink,
                width: 1.0,
                radius: (height / 2.0).into(),
            },
            ..Default::default()
        });
    components::tooltip(pill, about, components::TooltipPosition::Top, theme)
}

/// A line with its glyph: the safety line's check, the `text` mark's
/// thumbs-up.
fn icon_line<'a>(
    icon: IconName,
    content: &str,
    size: f32,
    font: iced::Font,
    inks: &BandInk,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    row![
        icon_text(icon, theme.sizing().icon_small).style(theme.text_style(inks.secondary)),
        line(content.to_string(), size, font, inks.secondary, theme),
    ]
    .spacing(theme.spacing().xxs)
    .align_y(iced::Alignment::Center)
    .into()
}

/// « Une autre source » and one small button per offer. Each names the
/// page's app, `id`: the pick is for this app whatever shows when it is
/// handled.
fn offers_row<'a>(
    id: &ItemId,
    offers: &Offers,
    inks: &BandInk,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let typography = theme.typography();
    let items = offers
        .options
        .iter()
        .map(|(source, name, active)| {
            (
                None,
                name.clone(),
                *active,
                Message::Offer(id.clone(), *source),
            )
        })
        .collect();
    row![
        line(
            offers.label.clone(),
            typography.caption,
            theme.fonts().small,
            inks.secondary,
            theme,
        ),
        primitives::segmented_control_sized(items, SegmentedSize::Compact, theme),
    ]
    .spacing(theme.spacing().sm)
    .align_y(iced::Alignment::Center)
    .into()
}

mod hero;

#[cfg(test)]
mod tests;
