//! Mises à jour: what waits to be updated, apps first, then the system.
//!
//! Under the title, « Tout mettre à jour » with what it covers in one line
//! (« 5 apps et 309 composants système »): pacman updates the whole system
//! at once (Advanced says so in pacman's words). A source that updates a
//! part on its own adds « Mettre à jour le système » and « Mettre à jour
//! les apps ». With community apps the store installed, « Mettre à jour le
//! système » (without them, while « Tout » takes them) and « Mettre à jour
//! les apps de la communauté » (without the system; greyed, with why under
//! it, while the system is behind; not shown when « Tout » is that same
//! queue) sit beside it ([`model`]). The update's
//! last action shows under them, as it does on Installées; the buttons
//! give way while it is not over.
//!
//! Then Applications, one line per app: its card when the catalog knows
//! the app (a press opens its page; no pill, an app is never updated on
//! its own), else its name; each says it updates with the system. In
//! Advanced, every line names the package and its two versions. Then the
//! community apps, each with its own « Mettre à jour » (greyed until the
//! system is up to date); the queue of the ones the store installed is the
//! top's button ([`queue`]). Then Système, folded to one link
//! ([`Browsing::more_open`](super::browsing::Browsing)), which unfolds the
//! other updates. When nothing waits, one line says so; when what waits
//! cannot be told ([`Listed::Unknown`]), one line says that instead, with
//! « Mettre à jour le système » under it when the source offers the update
//! (pacman's whole update needs no list), never « à jour ».
//!
//! With Flatpak on, the person's Flatpak apps that wait follow
//! Applications in a group of their own, « Apps Flatpak »:
//! a card per app the catalog knows, else its name, each saying its update
//! is ready; in Advanced a line each with its two versions. « Tout mettre à
//! jour » takes them. When Flatpak could not tell what waits, the group is
//! one line saying so; the other groups stay as read.
//!
//! While a queue runs, its line (with « Arrêter ») replaces the buttons,
//! with the action it follows under it; no other button of the screen
//! does anything meanwhile.

use std::collections::{BTreeSet, HashMap};

use hyprnux_ui::components::{self, CardLayout};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonVariant};
use iced::widget::{column, container, row, Space};
use iced::{Alignment, Element, Length};

use super::action_panel;
use super::cards::{self, Pill, Style};
use super::level::Level;
use super::page::{self, Catalog, Ctx};
use super::review;
use crate::app::Message;
use crate::backend::types::AvailableUpdate;
use crate::catalog::search::DocId;
use crate::catalog::snapshot::{Item, Snapshot};
use crate::catalog::PackageKey;
use crate::i18n::keys;
use crate::ident::{FlatpakInstallation, PackageName};
use crate::sources::updates::community::CommunityLine;
use queue::Queue;

pub mod model;
pub mod queue;

pub use model::{
    buttons, offers_system_update_unread, Allowed, Button, Buttons, Choice, FlatpakListed,
    FlatpakLists, Listed, Pending,
};

/// The apps' cards: rows, no pill (module docs).
const STYLE: Style = Style {
    layout: CardLayout::Row,
    pill: Pill::Hidden,
    size: false,
    anchored: true,
};

/// The widest line a note under a top button runs to before it wraps: about
/// sixty characters at caption size, a comfortable line. It bounds each
/// block (a button and its note) so that the buttons, which wrap onto a new
/// line when they do not fit, take up to three side by side from 1112 px
/// (3 x 360 + 2 x 16) and two from 736 px. No token fits: `reading_width`
/// (960) is a whole page's.
const NOTE_MAX_WIDTH: f32 = 360.0;

/// How the screen is drawn.
#[derive(Debug, Clone, Copy)]
pub struct PageLook {
    pub level: Level,
    /// Whether the system's list is unfolded.
    pub unfolded: bool,
}

/// The screen over `listed`, read for `catalog`'s snapshot, with the
/// queue under way if any. `flatpak` is the Flatpak apps' last read, what
/// the screen shows of them while the system's list is unknown (a list
/// read holds its own copy).
pub fn view<'a>(
    ctx: &Ctx<'a>,
    catalog: Catalog<'a>,
    listed: &'a Listed,
    flatpak: &'a FlatpakLists,
    queue: Option<&'a Queue>,
    look: PageLook,
) -> Element<'a, Message> {
    if let Some(waiting) = page::without_snapshot(ctx, catalog, 6) {
        return waiting;
    }
    let Some(snapshot) = catalog.ready() else {
        return page::unavailable(ctx);
    };
    let theme = ctx.theme;
    let pending = match listed {
        Listed::Reading => return page::skeleton(ctx, CardLayout::Row, 4),
        Listed::Unknown => return unknown(ctx, snapshot, listed, flatpak, queue, look.level),
        Listed::Read(pending) => pending.as_ref(),
    };
    let mut screen = column![].spacing(theme.spacing().md);
    let shown = match queue {
        Some(queue) => Some(queued(ctx, queue, look.level)),
        None => actions(ctx, pending, look.level),
    };
    if let Some(actions) = shown {
        screen = screen.push(actions);
    }
    if queue.is_none() {
        // Nothing at the top covers these: the lines below do.
        if let Some(pointer) = model::community_pointer_text(pending, ctx.aur_install, ctx.i18n) {
            screen = screen.push(page::note(&pointer, theme));
        }
    }
    if pending.is_empty() {
        // The last update's end stays above, until it is dismissed.
        screen = screen.push(components::empty_state(
            IconName::CheckCircle,
            &ctx.i18n.t(keys::UPDATES_EMPTY),
            "",
            None::<Element<'_, Message>>,
            theme,
        ));
        if let Some(dev) = development(ctx, pending, look.level) {
            screen = screen.push(dev);
        }
        return screen.into();
    }
    if !pending.apps.is_empty() {
        screen = screen
            .push(components::group_header(
                &ctx.i18n.t(keys::UPDATES_GROUP_APPS),
                theme,
            ))
            .push(apps(ctx, snapshot, pending, look.level));
    }
    let lists = (&pending.flatpak, &pending.flatpak_everyone);
    if let Some(group) = flatpak_group(ctx, snapshot, lists, look.level) {
        screen = screen.push(group);
    }
    if !pending.community.is_empty() {
        screen = screen.push(community(
            ctx,
            snapshot,
            pending,
            queue.is_some(),
            look.level,
        ));
    }
    if let Some(dev) = development(ctx, pending, look.level) {
        screen = screen.push(dev);
    }
    if !pending.system.is_empty() {
        screen = screen.push(system(ctx, pending, look));
    }
    screen.into()
}

/// The screen while what waits cannot be told: the line saying so, with
/// « Mettre à jour le système » under it when
/// [`offers_system_update_unread`] says (pacman's whole update does not
/// need the list; the review it opens plans from pacman). As under the
/// buttons of a list read, the update's last action shows below, the button
/// gives way while it is not over, and a queue's line replaces both. The
/// Flatpak apps that wait are listed under it all the same, with their own
/// button: what Flatpak says does not depend on pacman's
/// list.
fn unknown<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    listed: &Listed,
    flatpak: &'a FlatpakLists,
    queue: Option<&'a Queue>,
    level: Level,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let shown = ctx.actions.of_system();
    let press = review::press_update(offers_system_update_unread(ctx.can_update, listed))
        .filter(|_| queue.is_none())
        .filter(|_| shown.is_none_or(|shown| shown.action.state().is_final()));
    let again = press.is_some();
    let button = press.map(|press| {
        primitives::button(
            ctx.i18n.t(keys::UPDATES_SYSTEM),
            ButtonVariant::Primary,
            press,
            theme,
        )
    });
    let mut screen = column![components::empty_state(
        IconName::ArrowsClockwise,
        &ctx.i18n.t(keys::UPDATES_UNKNOWN),
        "",
        button,
        theme,
    )]
    .spacing(theme.spacing().md);
    match (queue, shown) {
        (Some(queue), _) => screen = screen.push(queued(ctx, queue, level)),
        (None, Some(shown)) => {
            let panel = action_panel::Panel::of(shown, ctx.i18n, level);
            let panel = if again {
                panel.under_update_button()
            } else {
                panel
            };
            screen = screen.push(action_panel::view(&panel, ctx.sweep, theme));
        }
        (None, None) => {}
    }
    if queue.is_none() {
        if let Some(actions) = flatpak_actions(ctx, flatpak, level) {
            screen = screen.push(actions);
        }
    }
    if let Some(group) = flatpak_group(ctx, snapshot, (&flatpak.mine, &flatpak.everyone), level) {
        screen = screen.push(group);
    }
    screen.into()
}

/// While the system's list is unknown: the Flatpak apps' own button (their
/// review alone) and their update's last action. `None` when neither.
#[cfg(feature = "net")]
fn flatpak_actions<'a>(
    ctx: &Ctx<'a>,
    flatpak: &FlatpakLists,
    level: Level,
) -> Option<Element<'a, Message>> {
    let theme = ctx.theme;
    let shown = ctx.actions.of_flatpak_updates();
    let running = shown
        .as_ref()
        .is_some_and(|shown| !shown.action.state().is_final());
    let button = model::flatpak_button(flatpak).filter(|_| !running);
    if button.is_none() && shown.is_none() {
        return None;
    }
    let mut section = column![].spacing(theme.spacing().sm);
    if let Some(button) = &button {
        section = section.push(with_note(ctx, button));
    }
    if let Some(shown) = shown {
        let panel = action_panel::Panel::of(shown, ctx.i18n, level);
        section = section.push(action_panel::view(&panel, ctx.sweep, theme));
    }
    Some(section.into())
}

#[cfg(not(feature = "net"))]
fn flatpak_actions<'a>(_: &Ctx<'a>, _: &FlatpakLists, _: Level) -> Option<Element<'a, Message>> {
    None
}

/// The queue's line, with « Arrêter », and under it the action it follows:
/// the system's update, or the app's install.
fn queued<'a>(ctx: &Ctx<'a>, queue: &Queue, level: Level) -> Element<'a, Message> {
    let theme = ctx.theme;
    let mut section = column![queue.view(ctx.i18n, theme)].spacing(theme.spacing().sm);
    let shown = match &queue.stage {
        queue::Stage::System {
            action: Some(id), ..
        }
        | queue::Stage::App {
            action: Some(id), ..
        } => ctx.actions.get(id),
        _ => None,
    };
    if let Some(shown) = shown {
        let panel = action_panel::Panel::of(shown, ctx.i18n, level);
        section = section.push(action_panel::view(&panel, ctx.sweep, theme));
    }
    section.into()
}

/// The community apps with a newer version: a line each with its own
/// button, and in Advanced what is compared and how. Their queue is the
/// top's « Mettre à jour les apps de la communauté », not the header's.
fn community<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    pending: &'a Pending,
    queue_runs: bool,
    level: Level,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let blocked = model::community_blocked(pending, ctx.aur_install);
    let rows = pending
        .community
        .iter()
        .map(|line| community_row(ctx, snapshot, line, blocked, queue_runs, level))
        .collect();
    let mut group = column![
        components::group_header(&ctx.i18n.t(keys::UPDATES_GROUP_COMMUNITY), theme),
        components::grouped_list(rows, theme),
    ]
    .spacing(theme.spacing().xs);
    if level.is_advanced() {
        group = group.push(page::note(
            &ctx.i18n.t(keys::UPDATES_ADVANCED_COMMUNITY),
            theme,
        ));
    }
    group.into()
}

/// A community line's button: live, greyed with why (the system first, the
/// install missing), or greyed while a queue runs. `blocked` is `None`
/// only while the AUR install is on ([`model::community_blocked`]).
fn community_button<'a>(
    ctx: &Ctx<'a>,
    label: String,
    press: Message,
    blocked: Option<crate::i18n::Key>,
    queue_runs: bool,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let variant = ButtonVariant::Secondary;
    match blocked {
        _ if queue_runs => primitives::button_disabled(label, variant, theme),
        Some(why) => {
            primitives::button_disabled_with_reason(label, variant, ctx.i18n.t(why), theme)
        }
        None => primitives::button(label, variant, press, theme),
    }
}

/// One community app: its name as the catalog shows it, a note when the
/// store did not install it, its versions in Advanced, and its button.
fn community_row<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    line: &'a CommunityLine,
    blocked: Option<crate::i18n::Key>,
    queue_runs: bool,
    level: Level,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let update = &line.update;
    let name = snapshot
        .item(&DocId::Package(PackageKey::Aur {
            name: update.name.clone(),
        }))
        .map_or(update.name.as_str(), |item| item.name.as_str());
    let elsewhere = model::community_row_note(line, ctx.i18n, ctx.aur_install);
    let button = community_button(
        ctx,
        ctx.i18n.t(keys::UPDATES_COMMUNITY_ONE),
        model::press_one(line),
        blocked,
        queue_runs,
    );
    let trailing: Element<'a, Message> = if level.is_advanced() {
        row![page::note(&versions(update), theme), button]
            .spacing(theme.spacing().sm)
            .align_y(Alignment::Center)
            .into()
    } else {
        button
    };
    components::list_row(
        IconName::AppWindow,
        name,
        elsewhere.as_deref(),
        trailing,
        theme,
    )
}

/// In Advanced, the development versions installed: never compared,
/// never offered.
fn development<'a>(
    ctx: &Ctx<'a>,
    pending: &'a Pending,
    level: Level,
) -> Option<Element<'a, Message>> {
    if !level.is_advanced() || pending.unverifiable.is_empty() {
        return None;
    }
    let theme = ctx.theme;
    let said = ctx.i18n.t(keys::UPDATES_ADVANCED_DEV_LINE);
    let rows = pending
        .unverifiable
        .iter()
        .map(|dev| {
            components::list_row(
                IconName::Code,
                dev.name.as_str(),
                Some(&format!("{} — {said}", dev.version)),
                Space::new(),
                theme,
            )
        })
        .collect();
    Some(
        column![
            components::group_header(&ctx.i18n.t(keys::UPDATES_ADVANCED_DEV_TITLE), theme),
            components::grouped_list(rows, theme),
        ]
        .spacing(theme.spacing().xs)
        .into(),
    )
}

/// The buttons, what each covers, in Advanced why there is one, and under
/// them the system update's last action. `None` when there is
/// neither a button nor an action to show.
fn actions<'a>(ctx: &Ctx<'a>, pending: &Pending, level: Level) -> Option<Element<'a, Message>> {
    let theme = ctx.theme;
    let shown = ctx.actions.of_system();
    // The Flatpak apps' update « Tout » queued beside it, or alone.
    #[cfg(feature = "net")]
    let flatpak_shown = ctx.actions.of_flatpak_updates();
    #[cfg(not(feature = "net"))]
    let flatpak_shown: Option<crate::actions::Shown<'_>> = None;
    let running = [&shown, &flatpak_shown]
        .into_iter()
        .flatten()
        .any(|shown| !shown.action.state().is_final());
    let buttons = if running {
        Buttons::default()
    } else {
        buttons(
            pending,
            Allowed {
                can_update: ctx.can_update,
                aur: ctx.aur_install,
                include_apps: ctx.include_apps,
            },
        )
    };
    if buttons.shown.is_empty() && shown.is_none() && flatpak_shown.is_none() {
        return None;
    }
    let mut section = column![].spacing(theme.spacing().sm);
    if !buttons.shown.is_empty() {
        // The blocks wrap onto a new line when the window is too narrow for
        // them side by side: a row that does not wrap gives the first block
        // all the width its note asks for and squeezes the others.
        let mut line = row![].spacing(theme.spacing().md).align_y(Alignment::Start);
        for button in &buttons.shown {
            line = line.push(with_note(ctx, button));
        }
        section = section.push(line.wrap().vertical_spacing(theme.spacing().md));
        if buttons.whole && level.is_advanced() {
            section = section.push(page::note(&ctx.i18n.t(keys::UPDATES_ADVANCED_WHOLE), theme));
        }
    }
    // « Tout mettre à jour » or « Mettre à jour le système » shown above
    // starts the system's update again: its keys failure needs no Retry.
    let again = buttons.shown.iter().any(|button| {
        matches!(button.choice, Choice::Everything | Choice::System) && button.blocked.is_none()
    });
    if let Some(shown) = shown {
        let panel = action_panel::Panel::of(shown, ctx.i18n, level);
        let panel = if again {
            panel.under_update_button()
        } else {
            panel
        };
        section = section.push(action_panel::view(&panel, ctx.sweep, theme));
    }
    if let Some(shown) = flatpak_shown {
        let panel = action_panel::Panel::of(shown, ctx.i18n, level);
        section = section.push(action_panel::view(&panel, ctx.sweep, theme));
    }
    Some(section.into())
}

/// A button and, under it, what it covers; a greyed one says why first. The
/// note wraps at [`NOTE_MAX_WIDTH`], so the block is never wider than that
/// unless its button is: a label does not wrap, and is never cut.
fn with_note<'a>(ctx: &Ctx<'a>, button: &Button) -> Element<'a, Message> {
    let theme = ctx.theme;
    let variant = match button.choice {
        Choice::Everything => ButtonVariant::Primary,
        Choice::System | Choice::Apps | Choice::Community | Choice::Flatpak => {
            ButtonVariant::Secondary
        }
    };
    let label = ctx.i18n.t(button.label);
    let control = match (button.blocked, button.press()) {
        (Some(why), _) => {
            primitives::button_disabled_with_reason(label, variant, ctx.i18n.t(why), theme)
        }
        (None, Some(press)) => primitives::button(label, variant, press, theme),
        (None, None) => primitives::button_disabled(label, variant, theme),
    };
    let note = page::note(&button.note_text(ctx.i18n), theme);
    column![control, container(note).max_width(NOTE_MAX_WIDTH)]
        .spacing(theme.spacing().xxs)
        .width(Length::Shrink)
        .into()
}

/// The installed apps and tools of `snapshot` by their pacman packages: the
/// card an app's update is shown with.
fn holders(snapshot: &Snapshot) -> HashMap<&PackageName, usize> {
    let mut holders = HashMap::new();
    for at in snapshot
        .installed
        .apps
        .iter()
        .chain(&snapshot.installed.tools)
    {
        for offering in snapshot.items[*at].entry.offerings() {
            if let (PackageKey::Pacman { name, .. }, true) =
                (&offering.key, offering.is_installed())
            {
                holders.entry(name).or_insert(*at);
            }
        }
    }
    holders
}

/// The Applications group: a card per app the catalog knows (once, even
/// when two of its packages wait), a plain line for the others; in
/// Advanced a line per update with its versions.
fn apps<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    pending: &'a Pending,
    level: Level,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    // No button: an app of the system's source updates with it.
    let with_system = ctx.i18n.t(keys::UPDATES_WITH_SYSTEM);
    let row = |update| update_row(ctx, update, IconName::AppWindow, Some(&with_system), level);
    if level.is_advanced() {
        let rows = pending.apps.iter().map(row).collect();
        return components::grouped_list(rows, theme);
    }
    let holders = holders(snapshot);
    let mut seen = BTreeSet::new();
    let mut cards = Vec::new();
    let mut plain = Vec::new();
    for update in &pending.apps {
        match holders.get(&update.name) {
            Some(at) => {
                if seen.insert(*at) {
                    let note = page::note(&with_system, theme);
                    cards.push(cards::card_noted(ctx, &snapshot.items[*at], STYLE, note));
                }
            }
            None => plain.push(row(update)),
        }
    }
    let mut group = column![].spacing(theme.spacing().xs);
    if !cards.is_empty() {
        group = group.push(page::cards_layout(ctx, cards, CardLayout::Row));
    }
    if !plain.is_empty() {
        group = group.push(components::grouped_list(plain, theme));
    }
    group.into()
}

/// The catalog's installed app whose Flatpak copy in `installation` is
/// `id`: the card its update is shown with. `None` when the catalog has no
/// card of it.
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub fn flatpak_item<'a>(
    snapshot: &'a Snapshot,
    id: &PackageName,
    installation: FlatpakInstallation,
) -> Option<&'a Item> {
    flatpak_holder(snapshot, id, installation).map(|at| &snapshot.items[at])
}

fn flatpak_holder(
    snapshot: &Snapshot,
    id: &PackageName,
    installation: FlatpakInstallation,
) -> Option<usize> {
    snapshot.installed.apps.iter().copied().find(|at| {
        snapshot.items[*at]
            .entry
            .offerings()
            .iter()
            .any(|offering| {
                offering.is_installed()
                    && matches!(
                        &offering.key,
                        PackageKey::Flatpak {
                            installation: held,
                            flatpak_ref,
                            ..
                        } if *held == installation && flatpak_ref.id() == id.as_str()
                    )
            })
    })
}

/// The « Apps Flatpak » group: the Flatpak apps that wait, the person's
/// then the ones installed for everyone, a card per app the
/// catalog knows, else its name, each saying its update is ready; in
/// Advanced a line each with its versions and whose installation it is in
/// (« pour vous », « pour tout le monde »). A line for each list Flatpak
/// could not give. `None` when nothing waits and nothing is unknown.
fn flatpak_group<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    (mine, everyone): (&'a FlatpakListed, &'a FlatpakListed),
    level: Level,
) -> Option<Element<'a, Message>> {
    let theme = ctx.theme;
    let of = |listed: &'a FlatpakListed| match listed {
        FlatpakListed::Read(list) => list.as_slice(),
        FlatpakListed::None | FlatpakListed::Unread => &[],
    };
    let rows: Vec<(&'a AvailableUpdate, FlatpakInstallation)> = of(mine)
        .iter()
        .map(|update| (update, FlatpakInstallation::User))
        .chain(
            of(everyone)
                .iter()
                .map(|update| (update, FlatpakInstallation::System)),
        )
        .collect();
    let unread: Vec<_> = [
        (mine, keys::UPDATES_FLATPAK_UNREAD),
        (everyone, keys::UPDATES_FLATPAK_UNREAD_EVERYONE),
    ]
    .into_iter()
    .filter(|(listed, _)| **listed == FlatpakListed::Unread)
    .map(|(_, key)| key)
    .collect();
    if rows.is_empty() && unread.is_empty() {
        return None;
    }
    let mut group = column![components::group_header(
        &ctx.i18n.t(keys::UPDATES_GROUP_FLATPAK),
        theme
    )]
    .spacing(theme.spacing().xs);
    for key in unread {
        group = group.push(page::note(&ctx.i18n.t(key), theme));
    }
    if rows.is_empty() {
        return Some(group.into());
    }
    let ready = ctx.i18n.t(keys::UPDATES_FLATPAK_READY);
    if level.is_advanced() {
        let lines = rows
            .iter()
            .map(|(update, installation)| {
                let whose = ctx.i18n.t(match installation {
                    FlatpakInstallation::User => keys::UPDATES_FLATPAK_MINE,
                    FlatpakInstallation::System => keys::UPDATES_FLATPAK_EVERYONE,
                });
                let note = format!("{ready} · {whose}");
                update_row(ctx, update, IconName::AppWindow, Some(&note), level)
            })
            .collect();
        return Some(group.push(components::grouped_list(lines, theme)).into());
    }
    let mut seen = BTreeSet::new();
    let mut cards = Vec::new();
    let mut plain = Vec::new();
    for (update, installation) in rows {
        match flatpak_holder(snapshot, &update.name, installation) {
            Some(at) => {
                if seen.insert(at) {
                    let note = page::note(&ready, theme);
                    cards.push(cards::card_noted(ctx, &snapshot.items[at], STYLE, note));
                }
            }
            None => plain.push(update_row(
                ctx,
                update,
                IconName::AppWindow,
                Some(&ready),
                level,
            )),
        }
    }
    if !cards.is_empty() {
        group = group.push(page::cards_layout(ctx, cards, CardLayout::Row));
    }
    if !plain.is_empty() {
        group = group.push(components::grouped_list(plain, theme));
    }
    Some(group.into())
}

/// The Système group: its header and the link that unfolds its list, which
/// is then drawn up to the screen's limit.
fn system<'a>(ctx: &Ctx<'a>, pending: &'a Pending, look: PageLook) -> Element<'a, Message> {
    let theme = ctx.theme;
    let list = &pending.system;
    let label = if look.unfolded {
        ctx.i18n.t(keys::UPDATES_SYSTEM_HIDE)
    } else {
        ctx.i18n
            .t_count(keys::UPDATES_SYSTEM_SHOW, list.len() as u64)
    };
    let mut group = column![
        components::group_header(&ctx.i18n.t(keys::UPDATES_GROUP_SYSTEM), theme),
        primitives::link_button(label, Message::ToggleMoreResults, theme),
    ]
    .spacing(theme.spacing().xs);
    if look.unfolded {
        let shown = list.len().min(ctx.limit);
        let rows = list[..shown]
            .iter()
            .map(|update| update_row(ctx, update, IconName::Cube, None, look.level))
            .collect();
        group = group.push(components::grouped_list(rows, theme));
        if let Some(more) = page::show_more(ctx, shown, list.len()) {
            group = group.push(more);
        }
    }
    group.into()
}

/// One update as a line: its name, `note` under it (an app of the
/// system's source updates with the system) and, in Advanced,
/// « 1.2-1 → 1.3-1 ».
fn update_row<'a>(
    ctx: &Ctx<'a>,
    update: &'a AvailableUpdate,
    icon: IconName,
    note: Option<&str>,
    level: Level,
) -> Element<'a, Message> {
    let versions: Element<'a, Message> = if level.is_advanced() {
        page::note(&versions(update), ctx.theme)
    } else {
        Space::new().into()
    };
    components::list_row(icon, update.name.as_str(), note, versions, ctx.theme)
}

/// « from → to », as the source wrote them.
fn versions(update: &AvailableUpdate) -> String {
    format!("{} → {}", update.from, update.to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::types::{Origin, PackageKind};
    use crate::ident::SourceId;

    #[test]
    fn versions_read_from_the_installed_to_the_offered() {
        let update = AvailableUpdate {
            name: "zqxapp".parse().unwrap(),
            source: SourceId::Pacman,
            from: "1:2.0-1".into(),
            to: "1:2.1-1".into(),
            kind: PackageKind::Unknown,
            origin: Origin::Repo("extra".parse().unwrap()),
        };
        assert_eq!(versions(&update), "1:2.0-1 → 1:2.1-1");
    }
}
