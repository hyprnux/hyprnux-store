//! What every screen shares: the drawing context, the ids the history and
//! the keyboard reach widgets by, the states a screen can be in before its
//! catalog is there, and the scrolling body.

use hyprnux_ui::components::{
    self, app_card_skeleton_captioned, themed_scrollable_with_id, CardLayout, TooltipPosition,
};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, caption_secondary};
use hyprnux_ui::theme::HyprnuxTheme;
use iced::widget::{column, container, Space};
use iced::{Element, Length};
use std::sync::LazyLock;

use super::cards::Mark;
use super::history::Route;
use super::icons::Icons;
use super::level::Level;
use super::updates::Listed;
use crate::actions::ActionsState;
use crate::app::{CatalogueMsg, Message};
use crate::aur::check::Shown;
use crate::catalog::search::DocId;
use crate::catalog::snapshot::{ItemId, Snapshot};
use crate::catalog::SourceOrder;
use crate::i18n::{keys, I18n};

/// The id of the one scrollable every screen shows its body in. The
/// history reads and restores its offset.
pub fn scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("store-page")
}

/// The id of the search field, for the shortcuts and Down.
pub fn search_field_id() -> iced::widget::Id {
    iced::widget::Id::new("store-search")
}

/// The id of an item's card: what Back gives the focus to, and what Down in
/// the search field reaches.
pub fn item_id(id: &ItemId) -> iced::widget::Id {
    let kind = match id {
        DocId::App(_) => "app",
        DocId::Package(_) => "package",
    };
    iced::widget::Id::from(format!("store-item:{kind}:{}", id.text()))
}

/// How many cards a list draws before « Afficher plus ».
pub const LIST_STEP: usize = 200;

/// The narrowest a feature card gets before a column is dropped, and the
/// most columns: the plate, a name and two lines of summary need room.
pub const FEATURE_MIN_WIDTH: f32 = 360.0;
pub const FEATURE_COLUMNS: usize = 3;

/// What every screen needs to draw.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub theme: &'a HyprnuxTheme,
    pub i18n: &'a I18n,
    pub icons: &'a Icons,
    /// The screenshots' pictures the window holds.
    pub shots: &'a crate::ui::shots::ShotImages,
    /// The screen being drawn: what « Afficher plus » names, so a press is
    /// counted on the page it was pressed on.
    pub route: &'a Route,
    /// The skeleton animation's phase, 0 to 1.
    pub phase: f32,
    /// How many cards a list draws.
    pub limit: usize,
    /// How « Choix de Hyprnux » is drawn, on a card and on a page alike.
    pub mark: Mark,
    /// Whether the package manager the catalog comes from offers an
    /// install: without it an Install button is not drawn at all.
    pub can_install: bool,
    /// Whether it offers a removal: without it an installed app's page has
    /// no « Retirer » button.
    pub can_remove: bool,
    /// Whether it offers the system update: without it Installées has no
    /// « Mettre à jour le système » button.
    pub can_update: bool,
    /// What waits to be updated, as the Updates screen has it: Installées
    /// offers « Mettre à jour le système » only when the system has some
    /// ([`shows_system_update`](super::installed::shows_system_update)).
    pub updates: &'a Listed,
    /// What an AUR app's page offers ([`AurInstall`]).
    pub aur_install: AurInstall,
    /// `updates.includeApps`: whether « Tout mettre à jour » also updates
    /// the community apps, after the system.
    pub include_apps: bool,
    /// The variant picker kept for the AUR app page last used.
    pub aur_pick: Option<&'a crate::ui::review::aur_confirm::state::AurPick>,
    /// The variant « Installer » prefers (`sources.aur.preferredVariant`).
    pub aur_preferred: crate::catalog::community::VariantKind,
    /// The source order of the settings: which package an app's card names.
    pub source_order: &'a SourceOrder,
    /// What the window's check of the AUR's archive shows where its apps
    /// would be.
    pub aur_catalogue: crate::aur::check::Shown,
    /// The actions started from the window: an app's buttons show its last
    /// one, and its page the whole of it.
    pub actions: &'a ActionsState,
    /// The phase of the bars and rings of the actions that run, 0 to 1.
    pub sweep: f32,
}

/// What an AUR app's page offers where Install would be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AurInstall {
    /// The AUR is off, or this build cannot fetch a recipe or plan: no
    /// Install, nothing said.
    Off,
    /// The AUR is on but the root helper's `install-aur` entry point is
    /// not installed: no Install and no variants, and the page says so.
    /// The store never installs it by itself.
    Missing,
    /// Install, which opens the review of the recipe.
    On,
}

/// Where the catalog is, as a screen sees it.
#[derive(Clone, Copy)]
pub enum Catalog<'a> {
    /// Not built yet: a skeleton.
    Loading,
    /// There will be none: no pacman, or the builder failed.
    Unavailable,
    Ready(&'a Snapshot),
}

impl<'a> Catalog<'a> {
    /// The snapshot, when the catalog is built and its index is sound: what
    /// every screen draws from.
    pub fn ready(self) -> Option<&'a Snapshot> {
        match self {
            Catalog::Ready(snapshot) if snapshot.index_error.is_none() => Some(snapshot),
            Catalog::Ready(_) | Catalog::Loading | Catalog::Unavailable => None,
        }
    }
}

/// The screens' body for a catalog that is not there: a skeleton of `rows`
/// cards while it builds, the unavailable state when it will not.
pub fn without_snapshot<'a>(
    ctx: &Ctx<'a>,
    catalog: Catalog<'a>,
    rows: usize,
) -> Option<Element<'a, Message>> {
    if catalog.ready().is_some() {
        return None;
    }
    Some(match catalog {
        Catalog::Loading => skeleton(ctx, CardLayout::Row, rows),
        Catalog::Ready(_) | Catalog::Unavailable => unavailable(ctx),
    })
}

/// The line « Préparation de la boutique… » over `placeholder`: what a
/// screen shows while the first catalog is built. The sections of a screen
/// are `spacing().md` apart; this one is a screen.
pub fn preparing<'a>(ctx: &Ctx<'a>, placeholder: Element<'a, Message>) -> Element<'a, Message> {
    column![
        note(&ctx.i18n.t(keys::CATALOG_PREPARING), ctx.theme),
        placeholder,
    ]
    .spacing(ctx.theme.spacing().md)
    .into()
}

/// The source order when the settings give none.
pub fn default_source_order() -> &'static SourceOrder {
    static DEFAULT: LazyLock<SourceOrder> = LazyLock::new(SourceOrder::default);
    &DEFAULT
}

/// `count` skeleton cards of apps in `layout`, each with the caption line
/// an app's card has.
pub fn skeleton<'a>(ctx: &Ctx<'a>, layout: CardLayout, count: usize) -> Element<'a, Message> {
    let cards = (0..count)
        .map(|_| app_card_skeleton_captioned(layout, ctx.phase, ctx.theme))
        .collect();
    cards_layout(ctx, cards, layout)
}

/// The state when no source of apps works.
pub fn unavailable<'a>(ctx: &Ctx<'a>) -> Element<'a, Message> {
    components::empty_state(
        IconName::Storefront,
        &ctx.i18n.t(keys::CATALOG_UNAVAILABLE_TITLE),
        &ctx.i18n.t(keys::CATALOG_UNAVAILABLE_TEXT),
        None::<Element<'_, Message>>,
        ctx.theme,
    )
}

/// Where the AUR's apps would be, what the window's check of their
/// catalogue says: « Chargement du catalogue de la communauté… », or a calm
/// line with « Réessayer » (and in Advanced why); nothing once they are
/// there.
pub fn community_state<'a>(ctx: &Ctx<'a>, level: Level) -> Option<Element<'a, Message>> {
    let theme = ctx.theme;
    match ctx.aur_catalogue {
        Shown::Quiet => None,
        Shown::Loading => Some(note(&ctx.i18n.t(keys::CATALOG_COMMUNITY_LOADING), theme)),
        Shown::Failed { offline, cause } => {
            let line = ctx.i18n.t(if offline {
                keys::CATALOG_COMMUNITY_OFFLINE
            } else {
                keys::CATALOG_COMMUNITY_FAILED
            });
            let mut lines = column![note(&line, theme)].spacing(theme.spacing().xs);
            if level.is_advanced() {
                let why = ctx
                    .i18n
                    .t_with(keys::CATALOG_COMMUNITY_ADVANCED_CAUSE, &[("cause", cause)]);
                lines = lines.push(note(&why, theme));
            }
            Some(
                lines
                    .push(primitives::link_button(
                        ctx.i18n.t(keys::CATALOG_COMMUNITY_RETRY),
                        Message::Catalogue(CatalogueMsg::Retry),
                        theme,
                    ))
                    .into(),
            )
        }
    }
}

/// The card shown when the AppStream data is not installed.
pub fn details_missing<'a>(ctx: &Ctx<'a>) -> Element<'a, Message> {
    components::alert(
        IconName::Info,
        &ctx.i18n.t(keys::CATALOG_DETAILS_MISSING),
        components::AlertVariant::Info,
        None,
        ctx.theme,
    )
}

/// `cards` as the layout asks: a column of rows, or a grid of tiles whose
/// arrow keys keep the focused tile on screen.
pub fn cards_layout<'a>(
    ctx: &Ctx<'a>,
    cards: Vec<Element<'a, Message>>,
    layout: CardLayout,
) -> Element<'a, Message> {
    match layout {
        CardLayout::Row => column(cards).spacing(ctx.theme.spacing().xxs).into(),
        CardLayout::Tile => components::reflow_grid_with_focus(
            cards,
            components::ReflowGridOptions::default(),
            Message::FocusMoved,
            ctx.theme,
        ),
    }
}

/// The feature cards as a grid of up to three columns, each at least
/// [`FEATURE_MIN_WIDTH`] wide; the arrow keys keep the focused card on
/// screen.
pub fn feature_grid<'a>(ctx: &Ctx<'a>, cards: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    components::reflow_grid_with_focus(
        cards,
        components::ReflowGridOptions {
            min_item_width: FEATURE_MIN_WIDTH,
            max_columns: FEATURE_COLUMNS,
            spacing: None,
        },
        Message::FocusMoved,
        ctx.theme,
    )
}

/// The « Afficher plus » link under a list cut at `shown` of `total`.
pub fn show_more<'a>(ctx: &Ctx<'a>, shown: usize, total: usize) -> Option<Element<'a, Message>> {
    (total > shown).then(|| {
        primitives::link_button(
            ctx.i18n.t(keys::LIST_SHOW_MORE),
            Message::ShowMore(ctx.route.clone()),
            ctx.theme,
        )
    })
}

/// A smaller line under a heading, in the secondary ink.
pub fn note<'a>(content: &str, theme: &HyprnuxTheme) -> Element<'a, Message> {
    caption_secondary(content, theme)
}

/// The scrolling body of a screen, in the one scrollable the history reads
/// (timed by the debug builds' scroll probe when it is asked for).
pub fn body<'a>(theme: &HyprnuxTheme, body: Element<'a, Message>) -> Element<'a, Message> {
    let gutter = theme.sizing().gutter;
    let page = column![body, Space::new().height(gutter)]
        .spacing(theme.spacing().md)
        .width(Length::Fill);
    let padded = container(page).width(Length::Fill).padding(iced::Padding {
        top: 0.0,
        right: gutter,
        bottom: 0.0,
        left: gutter,
    });
    super::scroll_probe::wrap(themed_scrollable_with_id(padded, scroll_id(), theme))
}

/// A control with a tooltip below it.
pub fn tip<'a>(
    control: Element<'a, Message>,
    text: String,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    components::tooltip(control, text, TooltipPosition::Bottom, theme)
}
