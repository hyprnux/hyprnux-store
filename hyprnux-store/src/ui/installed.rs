//! Installées: what is on this computer, as a list the person can read.
//!
//! On top, « Mettre à jour le système », while the source offers updates
//! and the Updates screen's list, read, has some of the system's
//! ([`shows_system_update`]): never while that list is being read
//! ([`Listed::Reading`]) or unknown, nor when nothing waits. It opens the
//! review of the whole system's update, which confirms nothing by itself
//! (and, in a build that runs nothing, says why its confirm is off, as an
//! install's does). The update's last action shows under it, button or
//! not.
//!
//! Then « Installées récemment », the apps installed last, newest first,
//! when there are any: the three newest (the `recent` variant: `few`), or
//! the newest alone (`last`), and « Voir plus » for the others, up to
//! twelve, with « Voir moins » to fold them back. Then Applications and Outils,
//! each by name, as rows with the icon, the name, the size and the pill
//! (« Ouvrir », which starts the app when it has something to start,
//! « Installé » otherwise). At the bottom, the link to the system
//! components with their count. The row itself opens the app's page.

use hyprnux_ui::components::{self, CardLayout};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonVariant};
use iced::widget::column;
use iced::Element;

use super::cards::{self, Pill, Style};
use super::history::Route;
use super::page::{self, Catalog, Ctx};
use crate::app::Message;
use crate::catalog::snapshot::Snapshot;
use crate::i18n::keys;
use crate::ui::action_panel;
use crate::ui::level::Level;
use crate::ui::review;
use crate::ui::updates::{Listed, Pending};

/// How many of the apps installed last show before « Voir plus » (the
/// `recent` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Recent {
    /// The three newest.
    #[default]
    Few,
    /// The newest alone.
    Last,
}

impl Recent {
    /// The variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["few", "last"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("last") => Self::Last,
            _ => Self::Few,
        }
    }

    /// The apps shown while the section is folded.
    fn folded(self) -> usize {
        match self {
            Self::Few => 3,
            Self::Last => 1,
        }
    }
}

/// The rows: the `pill` variant decides what their button does, like on
/// every other list.
fn style(pill: Pill) -> Style {
    Style {
        layout: CardLayout::Row,
        pill,
        size: true,
        anchored: true,
    }
}

/// Installées, its cards' pills as `pill` says, « Installées récemment »
/// as `recent` says, unfolded when `unfolded` (« Voir plus » was pressed);
/// the system update's action as `level` shows it.
pub fn view<'a>(
    ctx: &Ctx<'a>,
    catalog: Catalog<'a>,
    pill: Pill,
    recent: Recent,
    unfolded: bool,
    level: Level,
    sources: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    if let Some(waiting) = page::without_snapshot(ctx, catalog, 8) {
        return waiting;
    }
    let Catalog::Ready(snapshot) = catalog else {
        return page::unavailable(ctx);
    };
    let theme = ctx.theme;
    let installed = &snapshot.installed;
    let mut screen = column![].spacing(theme.spacing().md);

    if let Some(update) = system_update(ctx, level) {
        screen = screen.push(update);
    }
    if let Some(recent) = recent_section(ctx, snapshot, pill, recent, unfolded) {
        screen = screen.push(recent);
    }
    if installed.apps.is_empty() && installed.tools.is_empty() {
        let discover = primitives::link_button(
            ctx.i18n.t(keys::INSTALLED_EMPTY_ACTION),
            Message::Navigate(Route::Discover, None),
            theme,
        );
        screen = screen.push(components::empty_state(
            IconName::DownloadSimple,
            &ctx.i18n.t(keys::INSTALLED_EMPTY_TITLE),
            "",
            Some(discover),
            theme,
        ));
    }
    for (label, list) in [
        (keys::INSTALLED_APPS, &installed.apps),
        (keys::INSTALLED_TOOLS, &installed.tools),
    ] {
        if list.is_empty() {
            continue;
        }
        screen = screen
            .push(components::group_header(&ctx.i18n.t(label), theme))
            .push(rows(ctx, snapshot, list, style(pill)));
    }
    if let Some(link) = system_link(ctx, snapshot) {
        screen = screen.push(link);
    }
    // The `sources` variant `installed`: the Sources content, last.
    if let Some(sources) = sources {
        screen = screen.push(sources);
    }
    screen.into()
}

/// Whether Installées offers « Mettre à jour le système »: the source
/// offers the system update (`can_update`) and the list the Updates screen
/// shows, read, has something of the source's own waiting. Not while that
/// list is being read ([`Listed::Reading`]) or unknown, nor for community
/// apps alone (they update from the Updates screen, after the system).
pub fn shows_system_update(can_update: bool, listed: &Listed) -> bool {
    can_update && listed.pending().is_some_and(Pending::pacman_behind)
}

/// « Mettre à jour le système » and, under it, the system update's last
/// action: where it is, its Cancel, how it ended. The button shows as
/// [`shows_system_update`] says, and gives way while that action is not
/// over. `None` with neither.
fn system_update<'a>(ctx: &Ctx<'a>, level: Level) -> Option<Element<'a, Message>> {
    let theme = ctx.theme;
    let shown = ctx.actions.of_system();
    let press = review::press_update(shows_system_update(ctx.can_update, ctx.updates))
        .filter(|_| shown.is_none_or(|shown| shown.action.state().is_final()));
    if press.is_none() && shown.is_none() {
        return None;
    }
    let again = press.is_some();
    let mut section = column![].spacing(theme.spacing().sm);
    if let Some(press) = press {
        section = section.push(primitives::button(
            ctx.i18n.t(keys::INSTALLED_UPDATE_SYSTEM),
            ButtonVariant::Primary,
            press,
            theme,
        ));
    }
    if let Some(shown) = shown {
        // The button above starts it again: a keys failure needs no Retry.
        let panel = action_panel::Panel::of(shown, ctx.i18n, level);
        let panel = if again {
            panel.under_update_button()
        } else {
            panel
        };
        section = section.push(action_panel::view(&panel, ctx.sweep, theme));
    }
    Some(section.into())
}

/// The apps installed last under their heading, newest first, as tiles
/// that the arrow keys walk: as many as `recent` says, all of them when
/// `unfolded`, and the link that unfolds or folds them when there are more.
/// The list below owns each app's id (the one Back focuses), so these
/// cards are not anchored.
fn recent_section<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    pill: Pill,
    recent: Recent,
    unfolded: bool,
) -> Option<Element<'a, Message>> {
    if snapshot.recent.is_empty() {
        return None;
    }
    let theme = ctx.theme;
    let style = Style {
        layout: CardLayout::Tile,
        pill,
        size: false,
        anchored: false,
    };
    let folded = recent.folded();
    let shown = if unfolded {
        snapshot.recent.len()
    } else {
        folded.min(snapshot.recent.len())
    };
    let cards = snapshot.recent[..shown]
        .iter()
        .map(|at| cards::card(ctx, &snapshot.items[*at], style))
        .collect();
    let mut section = column![
        components::group_header(&ctx.i18n.t(keys::INSTALLED_RECENT), theme),
        page::cards_layout(ctx, cards, CardLayout::Tile),
    ]
    .spacing(theme.spacing().xs);
    if snapshot.recent.len() > folded {
        let label = if unfolded {
            keys::INSTALLED_RECENT_LESS
        } else {
            keys::INSTALLED_RECENT_MORE
        };
        section = section.push(primitives::link_button(
            ctx.i18n.t(label),
            Message::ToggleMoreResults,
            theme,
        ));
    }
    Some(section.into())
}

/// The rows of `list`, cut at the context's limit with « Afficher plus ».
fn rows<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    list: &[usize],
    style: Style,
) -> Element<'a, Message> {
    let shown = list.len().min(ctx.limit);
    let cards = list[..shown]
        .iter()
        .map(|at| cards::card(ctx, &snapshot.items[*at], style))
        .collect();
    let mut column =
        column![page::cards_layout(ctx, cards, style.layout)].spacing(ctx.theme.spacing().xs);
    if let Some(more) = page::show_more(ctx, shown, list.len()) {
        column = column.push(more);
    }
    column.into()
}

/// « Voir les composants du système (N) », when there are any.
fn system_link<'a>(ctx: &Ctx<'a>, snapshot: &Snapshot) -> Option<Element<'a, Message>> {
    let count = snapshot.counts.installed_system;
    (count > 0).then(|| {
        primitives::link_button(
            ctx.i18n.t_count(keys::INSTALLED_SYSTEM_LINK, count as u64),
            Message::Navigate(Route::System, None),
            ctx.theme,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::I18n;

    #[test]
    fn the_rows_follow_the_pill_variant_and_show_the_size() {
        for pill in [Pill::Page, Pill::Disabled] {
            let style = style(pill);
            assert_eq!(style.pill, pill);
            assert!(style.size && matches!(style.layout, CardLayout::Row));
        }
    }

    #[test]
    fn the_recent_variant_defaults_to_the_three_newest() {
        assert_eq!(Recent::from_variant(None), Recent::Few);
        assert_eq!(Recent::from_variant(Some("few")), Recent::Few);
        assert_eq!(Recent::from_variant(Some("last")), Recent::Last);
        assert_eq!(Recent::from_variant(Some("all")), Recent::Few);
        #[cfg(debug_assertions)]
        assert_eq!(Recent::VARIANTS, ["few", "last"]);
        assert_eq!(Recent::Few.folded(), 3);
        assert_eq!(Recent::Last.folded(), 1);
    }

    /// « Mettre à jour le système » is offered for what waits, never for a
    /// source that can update alone: a read list with nothing of the
    /// system's, one still being read or one that cannot be told offer none.
    #[test]
    fn the_system_update_shows_only_while_the_system_has_updates_waiting() {
        use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
        use crate::ident::SourceId;
        use std::sync::Arc;

        let read = |pending: Pending| Listed::Read(Arc::new(pending));
        let one = Pending {
            system: vec![AvailableUpdate {
                name: "zqxlib".parse().unwrap(),
                source: SourceId::Pacman,
                from: "1-1".into(),
                to: "2-1".into(),
                kind: PackageKind::Unknown,
                origin: Origin::Repo("extra".parse().unwrap()),
            }],
            ..Pending::default()
        };
        assert!(!shows_system_update(true, &read(Pending::default())));
        assert!(!shows_system_update(true, &Listed::Unknown));
        assert!(!shows_system_update(true, &Listed::Reading));
        assert!(shows_system_update(true, &read(one.clone())));
        assert!(!shows_system_update(false, &read(one)));
    }

    #[test]
    fn the_system_link_counts_the_components_in_both_languages() {
        let link = |tag: &str, count: u64| {
            I18n::builtin_for(tag).t_count(keys::INSTALLED_SYSTEM_LINK, count)
        };
        assert_eq!(link("fr", 214), "Voir les composants du système (214)");
        assert_eq!(link("fr", 1), "Voir le composant du système (1)");
        assert_eq!(link("en", 214), "See system components (214)");
        assert_eq!(link("en", 1), "See system component (1)");
        assert_eq!(
            link("fr", 1214),
            "Voir les composants du système (1\u{202f}214)"
        );
    }
}
