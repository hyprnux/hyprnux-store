//! One item as a card, the same way on every screen.
//!
//! [`card`] builds hyprnux-ui's `app_card` with the item's icon, name and
//! summary, and the install pill at its end. The tree has the same shape
//! whatever the item's state, so a card keeps its place, focus and hover
//! when its state changes (an install finishes), and its id is the item's
//! ([`item_id`](super::page::item_id)), which is how Back finds it again.
//!
//! Its caption, under the name, is the package it shows
//! ([`package_id`]), so two apps of one name are told apart.
//!
//! The pill is labelled by the card's state (Installer, Ouvrir, Mettre à
//! jour) and is never a Tab stop: the card is. The Install pill (and Retry,
//! after a failed action) opens the review of its packages when the app
//! installs them by name, and the item's page otherwise. The Open pill
//! STARTS the app (`Message::Launch`, `app/launch_flow.rs`) when the item has
//! something to open (`Item::launch`, chosen with the snapshot): that is
//! the only pill that does, and it never opens the page. An installed app with
//! nothing to open (a terminal app, a tool with no launcher, an ambiguous
//! package) says « Installé » instead of « Ouvrir » and opens its page. Every
//! other pill (Update, the progress and done states) opens the item's
//! page; the done state of an install lasts only until the catalog shows
//! the app installed, and the pill is then Open. The Updates screen's own
//! buttons, which are not pills, open a review too. Only the review's Confirm
//! and the AUR review's build button queue an action, and only the Open pill
//! starts an app. The `pill` variant decides whether the pill acts so or is
//! disabled.
//!
//! What Hyprnux says of an item (« Choix de Hyprnux », an
//! [`Endorsement`], set only by the editorial file's picks) is its card's
//! first badge, and the app page draws it in the same slot under the source
//! line: one place, which a seal would take too. The `pick` variant
//! ([`Mark`]) decides how it looks.
//!
//! An app of the AUR's (shown from `sources.aur.browse` or `sources.aur.enabled`) has no pill
//! and, as its first badge, « Communauté, non vérifiée par Hyprnux »
//! ([`community_badge`]).

use hyprnux_ui::components::{
    app_card, app_card_feature, badge, source_badge, source_badge_with_tooltip, tooltip,
    AppCardContent, AppCardOptions, BadgeIcon, CardLayout, InstallButtonLabels,
    InstallButtonOptions, InstallButtonSize, InstallState, TooltipPosition,
};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{caption_with_icon, SemanticColor};
use iced::widget::{container, row};
use iced::{Element, Length};

use super::action_panel::Overlay;
use super::format;
use super::package_id;
use super::page::{item_id, Ctx};
use super::refine::Meta;
use crate::app::{LaunchMsg, Message};
use crate::catalog::snapshot::{Card, Endorsement, Item};
use crate::i18n::{keys, Key};

/// What the pill of a card does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pill {
    /// A press opens the review (Install, Retry; the item's page when it has
    /// none), starts the app (Open, when it has something to start) or opens
    /// the item's page (every other pill).
    #[default]
    Page,
    /// The pill is there and does nothing.
    Disabled,
    /// No pill: a system component has no action.
    Hidden,
}

impl Pill {
    /// The `pill` variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["page", "disabled"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("disabled") => Self::Disabled,
            _ => Self::Page,
        }
    }
}

/// How the mark of an endorsed item is drawn (the `pick` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mark {
    /// A neutral badge with a thumbs-up, of the license's family.
    #[default]
    Badge,
    /// A pill in the theme's accent.
    Accent,
    /// The thumbs-up and the words, with no pill.
    Text,
}

impl Mark {
    /// The `pick` variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["badge", "accent", "text"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("accent") => Self::Accent,
            Some("text") => Self::Text,
            _ => Self::Badge,
        }
    }
}

/// The catalog keys of an endorsement: its label, and the one sentence
/// that says what it is (the tooltip, and the line under it on the page).
pub fn endorsement_keys(endorsement: Endorsement) -> (Key, Key) {
    match endorsement {
        Endorsement::Pick => (keys::PICK_LABEL, keys::PICK_ABOUT),
    }
}

/// The mark `label`, drawn as `ctx` says, with `about` as its tooltip.
pub fn mark<'a>(ctx: &Ctx<'a>, label: &str, about: &str) -> Element<'a, Message> {
    let theme = ctx.theme;
    let glyph = IconName::ThumbsUp;
    let tipped = |shown| tooltip(shown, about, TooltipPosition::Top, theme);
    match ctx.mark {
        Mark::Badge => {
            source_badge_with_tooltip(label, Some(BadgeIcon::Glyph(glyph)), about, theme)
        }
        Mark::Accent => tipped(badge(label, SemanticColor::Accent, theme)),
        Mark::Text => tipped(caption_with_icon(glyph, label, theme)),
    }
}

/// « Communauté, non vérifiée par Hyprnux »: what an app of the AUR's shows
/// first, on its card and on its page, with what it means as its tooltip.
pub fn community_badge<'a>(ctx: &Ctx<'a>) -> Element<'a, Message> {
    tooltip(
        badge(
            &ctx.i18n.t(keys::CARD_COMMUNITY),
            SemanticColor::Warning,
            ctx.theme,
        ),
        ctx.i18n.t(keys::CARD_COMMUNITY_ABOUT),
        TooltipPosition::Top,
        ctx.theme,
    )
}

/// The mark of `item`, if Hyprnux says anything of it.
fn endorsement_badge<'a>(ctx: &Ctx<'a>, item: &Item) -> Option<Element<'a, Message>> {
    let (label, about) = endorsement_keys(item.endorsement?);
    Some(mark(ctx, &ctx.i18n.t(label), &ctx.i18n.t(about)))
}

/// How a card looks on one screen.
#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub layout: CardLayout,
    pub pill: Pill,
    /// A badge with the size on disk (a row only).
    pub size: bool,
    /// Whether this is the item's place on the page that Back focuses. A
    /// page that shows an item twice anchors only one of them: the id is
    /// the item's, and two cards with it would pull the focus to the
    /// first.
    pub anchored: bool,
}

/// The catalog key of the pill's label for a card state.
pub fn pill_label(card: Card) -> Key {
    match card {
        Card::Install => keys::CARD_INSTALL,
        Card::Open => keys::CARD_OPEN,
        Card::Update => keys::CARD_UPDATE,
    }
}

/// The catalog key of the pill's label for `item`: its card state's, except
/// that an installed app with nothing to open says it is installed rather than
/// promising to open.
pub fn pill_label_for(item: &Item) -> Key {
    match item.card {
        Card::Open if item.launch.is_none() => keys::ACTION_END_INSTALLED,
        card => pill_label(card),
    }
}

/// What an idle pill sends when the item has no review to open: Open starts
/// the app when there is something to start, every other pill `open`.
pub(super) fn idle_press(item: &Item, open: &Message) -> Message {
    match (item.card, &item.launch) {
        (Card::Open, Some(_)) => Message::Launch(LaunchMsg::Start(item.id.clone())),
        _ => open.clone(),
    }
}

/// The pill a screen shows for `item`: none on a system component or an
/// app of the AUR's (nothing installs from it), and no Install where the
/// app cannot install (`can_install`).
pub fn pill_for(item: &Item, wanted: Pill, can_install: bool) -> Pill {
    if item.kind.is_system() || item.is_community() || (item.card == Card::Install && !can_install)
    {
        Pill::Hidden
    } else {
        wanted
    }
}

/// The icon of a feature card, in logical px, on its plate (hyprnux-ui's
/// `FEATURE_PLATE`). Bitmaps are drawn at twice this, as every icon is.
pub const FEATURE_ICON: f32 = 80.0;

/// The install pill of `item`'s card: Install opens the review of its
/// packages when it has any, Open starts the app when it has something to
/// start ([`idle_press`]), and every other pill (and an Install on an
/// app that is not pacman's) pressing `open`; `None` where the card has
/// none. The app's last action shows on it: a ring while it runs and a
/// check once installed, both opening the page where the action is, and
/// « Réessayer » opening a new review.
pub(super) fn pill_button<'a>(
    ctx: &Ctx<'a>,
    item: &Item,
    wanted: Pill,
    open: &Message,
) -> Option<Element<'a, Message>> {
    let pill = pill_for(item, wanted, ctx.can_install);
    let review = super::review::press(item, None, ctx.can_install);
    let catalog_label = ctx.i18n.t(pill_label_for(item));
    let (label, state, pressed) = match super::action_panel::overlay(ctx.actions, item, ctx.i18n) {
        Some(Overlay::Working { progress, .. }) => (
            catalog_label,
            InstallState::Working {
                progress,
                phase: None,
            },
            open.clone(),
        ),
        Some(Overlay::Installed(label) | Overlay::Removed(label)) => {
            (label, InstallState::Done, open.clone())
        }
        Some(Overlay::Retry(label)) => (
            label,
            InstallState::Failed,
            review.unwrap_or_else(|| open.clone()),
        ),
        None => (
            catalog_label,
            InstallState::Idle,
            review.unwrap_or_else(|| idle_press(item, open)),
        ),
    };
    (pill != Pill::Hidden).then(|| {
        let labels = InstallButtonLabels {
            working: ctx.i18n.t(keys::CARD_WORKING),
        };
        hyprnux_ui::components::install_button_with_labels(
            &label,
            state,
            InstallButtonOptions {
                size: InstallButtonSize::Compact,
                tab_stop: false,
                disabled: pill == Pill::Disabled,
                spinner_angle: ctx.sweep * 360.0,
                ..Default::default()
            },
            pressed,
            &labels,
            ctx.theme,
        )
    })
}

/// What pressing `item`'s card does: open its page.
fn open_page(item: &Item, style: Style) -> Message {
    Message::Navigate(
        super::history::Route::App(item.id.clone()),
        style.anchored.then(|| item.id.clone()),
    )
}

/// The card of `item`.
pub fn card<'a>(ctx: &Ctx<'a>, item: &'a Item, style: Style) -> Element<'a, Message> {
    card_with(ctx, item, style, &Meta::default())
}

/// The card of `item` as a tile or a row, with `meta` (its license, and in
/// Advanced its source) as badges after the summary.
pub fn card_with<'a>(
    ctx: &Ctx<'a>,
    item: &'a Item,
    style: Style,
    meta: &Meta,
) -> Element<'a, Message> {
    card_trailing(ctx, item, style, meta, None)
}

/// The card of `item` with `note` where a card with no pill has nothing:
/// what the app does instead of an action of its own.
pub fn card_noted<'a>(
    ctx: &Ctx<'a>,
    item: &'a Item,
    style: Style,
    note: Element<'a, Message>,
) -> Element<'a, Message> {
    card_trailing(ctx, item, style, &Meta::default(), Some(note))
}

fn card_trailing<'a>(
    ctx: &Ctx<'a>,
    item: &'a Item,
    style: Style,
    meta: &Meta,
    note: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let icon_side = match style.layout {
        CardLayout::Tile => theme.sizing().app_card_tile_icon,
        CardLayout::Row => theme.sizing().app_card_row_icon,
    };
    let icon = ctx.icons.app_icon(
        &item.name,
        item.stock_icon.as_ref().map(|name| name.as_str()),
        item.cached_icons.as_ref(),
        icon_side,
        theme,
    );
    let open = open_page(item, style);
    let trailing = pill_button(ctx, item, style.pill, &open).or(note);

    // The size sits in the row's trailing group, centred with the pill, in
    // a slot of one width so the sizes line up down a list.
    let size = match (style.size, style.layout, item.size_bytes) {
        (true, CardLayout::Row, Some(bytes)) => Some(
            container(source_badge(&format::size(ctx.i18n, bytes), None, theme))
                .width(Length::Fixed(theme.sizing().badge_height * 4.5))
                .align_x(iced::alignment::Horizontal::Right),
        ),
        _ => None,
    };
    let trailing: Option<Element<'a, Message>> = match (size, trailing) {
        (Some(size), Some(pill)) => Some(
            row![size, pill]
                .spacing(theme.spacing().sm)
                .align_y(iced::Alignment::Center)
                .into(),
        ),
        (Some(size), None) => Some(size.into()),
        (None, trailing) => trailing,
    };

    app_card(
        AppCardContent {
            icon,
            title: item.name.clone(),
            caption: Some(package_id::caption(ctx, item)),
            summary: Some(item.summary.clone()).filter(|summary| !summary.is_empty()),
            badges: badges(ctx, item, meta),
            trailing,
        },
        AppCardOptions {
            layout: style.layout,
            id: style.anchored.then(|| item_id(&item.id)),
            ..Default::default()
        },
        open,
        theme,
    )
}

/// The badges of `item`'s card: the community badge or its mark first, then
/// `meta` as neutral badges.
fn badges<'a>(ctx: &Ctx<'a>, item: &Item, meta: &Meta) -> Vec<Element<'a, Message>> {
    item.is_community()
        .then(|| community_badge(ctx))
        .into_iter()
        .chain(endorsement_badge(ctx, item))
        .chain(meta.parts().map(|text| source_badge(text, None, ctx.theme)))
        .collect()
}

/// The feature card of `item`: its icon on a plate tinted by the icon's own
/// colour, the name with the pill at its end, two lines of summary and
/// `meta` under them.
pub fn feature_card<'a>(
    ctx: &Ctx<'a>,
    item: &'a Item,
    style: Style,
    meta: &Meta,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let (icon, tint) = ctx.icons.app_icon_tinted(
        &item.name,
        item.stock_icon.as_ref().map(|name| name.as_str()),
        item.cached_icons.as_ref(),
        FEATURE_ICON,
        theme,
    );
    let open = open_page(item, style);
    let trailing = pill_button(ctx, item, style.pill, &open);
    app_card_feature(
        AppCardContent {
            icon,
            title: item.name.clone(),
            caption: Some(package_id::caption(ctx, item)),
            summary: Some(item.summary.clone()).filter(|summary| !summary.is_empty()),
            badges: Vec::new(),
            trailing,
        },
        badges(ctx, item, meta),
        AppCardOptions {
            id: style.anchored.then(|| item_id(&item.id)),
            backdrop: tint,
            ..Default::default()
        },
        open,
        theme,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::snapshot::Card;
    use crate::i18n::I18n;

    #[test]
    fn the_pill_is_labelled_by_the_card_state() {
        let fr = I18n::builtin_for("fr");
        let en = I18n::builtin_for("en");
        let label = |i18n: &I18n, card| i18n.t(pill_label(card));
        assert_eq!(label(&fr, Card::Install), "Installer");
        assert_eq!(label(&fr, Card::Open), "Ouvrir");
        assert_eq!(label(&fr, Card::Update), "Mettre à jour");
        assert_eq!(label(&en, Card::Install), "Install");
        assert_eq!(label(&en, Card::Open), "Open");
        assert_eq!(label(&en, Card::Update), "Update");
    }

    /// An installed app with something to start says « Ouvrir »; one with
    /// nothing to start says it is installed, never that it opens.
    #[test]
    fn the_label_of_an_open_pill_follows_whether_the_app_starts() {
        let mut snapshot = crate::ui::test_snapshot("en");
        let item = snapshot.items.first_mut().unwrap();
        item.card = Card::Open;
        item.launch = None;
        let en = I18n::builtin_for("en");
        let fr = I18n::builtin_for("fr");
        assert_eq!(en.t(pill_label_for(item)), "Installed");
        assert_eq!(fr.t(pill_label_for(item)), "Installé");
        item.launch = Some(crate::process::LaunchTarget::Desktop(
            "demo.desktop".parse().unwrap(),
        ));
        assert_eq!(en.t(pill_label_for(item)), "Open");
        assert_eq!(fr.t(pill_label_for(item)), "Ouvrir");
        // The other states keep their own label, whatever launch says.
        for (card, label) in [(Card::Install, "Install"), (Card::Update, "Update")] {
            item.card = card;
            assert_eq!(en.t(pill_label_for(item)), label);
        }
    }

    /// What an idle pill sends: the start for Open with something to start,
    /// the page for everything else.
    #[test]
    fn an_idle_open_pill_starts_the_app_and_every_other_opens_the_page() {
        let mut snapshot = crate::ui::test_snapshot("en");
        let item = snapshot.items.first_mut().unwrap();
        let page = Message::Navigate(super::super::history::Route::App(item.id.clone()), None);
        let target = crate::process::LaunchTarget::Desktop("demo.desktop".parse().unwrap());
        for card in [Card::Install, Card::Open, Card::Update] {
            for launch in [None, Some(target.clone())] {
                item.card = card;
                item.launch = launch.clone();
                let sent = idle_press(item, &page);
                match (card, launch) {
                    (Card::Open, Some(_)) => assert!(
                        matches!(&sent, Message::Launch(LaunchMsg::Start(id)) if *id == item.id),
                        "{sent:?}"
                    ),
                    _ => assert!(matches!(sent, Message::Navigate(..)), "{sent:?}"),
                }
            }
        }
    }

    #[test]
    fn the_pill_variant_defaults_to_the_page() {
        assert_eq!(Pill::from_variant(None), Pill::Page);
        assert_eq!(Pill::from_variant(Some("page")), Pill::Page);
        assert_eq!(Pill::from_variant(Some("disabled")), Pill::Disabled);
        #[cfg(debug_assertions)]
        assert_eq!(Pill::VARIANTS[0], "page");
    }

    #[test]
    fn the_pick_variant_defaults_to_the_badge() {
        assert_eq!(Mark::from_variant(None), Mark::Badge);
        assert_eq!(Mark::from_variant(Some("badge")), Mark::Badge);
        assert_eq!(Mark::from_variant(Some("accent")), Mark::Accent);
        assert_eq!(Mark::from_variant(Some("text")), Mark::Text);
        #[cfg(debug_assertions)]
        assert_eq!(Mark::VARIANTS, ["badge", "accent", "text"]);
    }

    #[test]
    fn a_pick_says_it_is_a_recommendation_and_nothing_more() {
        let (label, about) = endorsement_keys(Endorsement::Pick);
        let fr = I18n::builtin_for("fr");
        let en = I18n::builtin_for("en");
        assert_eq!(fr.t(label), "Choix de Hyprnux");
        assert_eq!(en.t(label), "Hyprnux pick");
        assert_eq!(
            fr.t(about),
            "Une recommandation de l’équipe Hyprnux, rien de plus"
        );
        assert_eq!(
            en.t(about),
            "A recommendation from the Hyprnux team, nothing more"
        );
        assert_eq!(fr.t(keys::PICK_FILTER), "Choix de Hyprnux");
        assert_eq!(en.t(keys::PICK_FILTER), "Hyprnux picks");
    }

    #[test]
    fn a_system_component_has_no_pill_whatever_the_variant() {
        let snapshot = crate::ui::test_snapshot("en");
        let zlib = snapshot
            .items
            .iter()
            .find(|item| item.kind.is_system())
            .unwrap();
        assert_eq!(pill_for(zlib, Pill::Page, true), Pill::Hidden);
        assert_eq!(pill_for(zlib, Pill::Disabled, true), Pill::Hidden);
        let firefox = snapshot
            .items
            .iter()
            .find(|item| !item.kind.is_system())
            .unwrap();
        assert_eq!(pill_for(firefox, Pill::Page, true), Pill::Page);
        assert_eq!(pill_for(firefox, Pill::Disabled, true), Pill::Disabled);
    }

    #[test]
    fn an_app_of_the_aur_has_no_pill_whatever_the_variant() {
        let community = crate::aur::fixture::community();
        let item = &community.items[0];
        assert!(item.is_community());
        for wanted in [Pill::Page, Pill::Disabled] {
            assert_eq!(pill_for(item, wanted, true), Pill::Hidden);
        }
    }

    #[test]
    fn the_community_badge_says_hyprnux_did_not_check_it() {
        let fr = I18n::builtin_for("fr");
        let en = I18n::builtin_for("en");
        assert_eq!(
            fr.t(keys::CARD_COMMUNITY),
            "Communauté, non vérifiée par Hyprnux"
        );
        assert_eq!(
            en.t(keys::CARD_COMMUNITY),
            "Community, not checked by Hyprnux"
        );
    }
}
