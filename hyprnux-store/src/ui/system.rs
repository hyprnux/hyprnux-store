//! Composants du système: the parts of the computer that are not apps,
//! read-only, in five groups. A sub-page of Installées.
//!
//! Each group is a header and rows with the icon, the name and the size;
//! a row opens the component's page. There is no remove action here.

use hyprnux_ui::components::{self, CardLayout};
use hyprnux_ui::icons::IconName;
use iced::widget::column;
use iced::Element;

use super::cards::{self, Pill, Style};
use super::history::Route;
use super::page::{self, Catalog, Ctx};
use crate::app::Message;
use crate::catalog::snapshot::{Snapshot, SystemGroup};
use crate::i18n::{keys, Key};

const STYLE: Style = Style {
    layout: CardLayout::Row,
    pill: Pill::Hidden,
    size: true,
    anchored: true,
};

/// The catalog key of a group's name.
pub fn group_label(group: SystemGroup) -> Key {
    match group {
        SystemGroup::Fonts => keys::SYSTEM_GROUP_FONTS,
        SystemGroup::Drivers => keys::SYSTEM_GROUP_DRIVERS,
        SystemGroup::Runtimes => keys::SYSTEM_GROUP_RUNTIMES,
        SystemGroup::LibrariesAndTools => keys::SYSTEM_GROUP_LIBRARIES_AND_TOOLS,
        SystemGroup::Other => keys::SYSTEM_GROUP_OTHER,
    }
}

/// The groups that hold something, in display order, with their items.
pub fn groups(snapshot: &Snapshot) -> Vec<(SystemGroup, &[usize])> {
    SystemGroup::ALL
        .into_iter()
        .filter_map(|group| {
            let items = snapshot.installed.system.get(&group)?;
            (!items.is_empty()).then_some((group, items.as_slice()))
        })
        .collect()
}

pub fn view<'a>(ctx: &Ctx<'a>, catalog: Catalog<'a>) -> Element<'a, Message> {
    let theme = ctx.theme;
    let header = components::sub_page_header(
        ctx.i18n.t(keys::NAV_INSTALLED),
        ctx.i18n.t(keys::NAV_SYSTEM),
        Message::BackTo(Route::Installed),
        theme,
    );
    let mut screen = column![header].spacing(theme.spacing().md);
    if let Some(waiting) = page::without_snapshot(ctx, catalog, 8) {
        return screen.push(waiting).into();
    }
    let Catalog::Ready(snapshot) = catalog else {
        return screen.into();
    };
    let groups = groups(snapshot);
    if groups.is_empty() {
        return screen
            .push(components::empty_state(
                IconName::Cube,
                &ctx.i18n.t(keys::SYSTEM_EMPTY),
                "",
                None::<Element<'_, Message>>,
                theme,
            ))
            .into();
    }
    for (group, list) in groups {
        let shown = list.len().min(ctx.limit);
        let cards = list[..shown]
            .iter()
            .map(|at| cards::card(ctx, &snapshot.items[*at], STYLE))
            .collect();
        let mut rows =
            column![page::cards_layout(ctx, cards, STYLE.layout)].spacing(theme.spacing().xs);
        if let Some(more) = page::show_more(ctx, shown, list.len()) {
            rows = rows.push(more);
        }
        screen = screen
            .push(components::group_header(
                &ctx.i18n.t(group_label(group)),
                theme,
            ))
            .push(rows);
    }
    screen.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_snapshot_of;

    #[test]
    fn five_groups_each_have_a_name_in_both_languages() {
        assert_eq!(SystemGroup::ALL.len(), 5);
        let fr = crate::i18n::I18n::builtin_for("fr");
        let en = crate::i18n::I18n::builtin_for("en");
        let names = |i18n: &crate::i18n::I18n| -> Vec<String> {
            SystemGroup::ALL
                .iter()
                .map(|group| i18n.t(group_label(*group)))
                .collect()
        };
        assert_eq!(
            names(&fr),
            [
                "Polices",
                "Pilotes",
                "Environnements d’exécution",
                "Bibliothèques et outils",
                "Autres composants"
            ]
        );
        assert_eq!(
            names(&en),
            [
                "Fonts",
                "Drivers",
                "Runtimes",
                "Libraries and tools",
                "Other components"
            ]
        );
    }

    #[test]
    fn the_groups_come_in_order_and_only_the_ones_with_something() {
        let packages: Vec<(String, bool)> = [
            "glibc",
            "libpng",
            "gcc",
            "ttf-dejavu",
            "python",
            "linux-firmware",
        ]
        .into_iter()
        .map(|name| (name.to_string(), true))
        .collect();
        let snapshot = test_snapshot_of("", &packages);
        let shown: Vec<(SystemGroup, Vec<&str>)> = groups(&snapshot)
            .into_iter()
            .map(|(group, list)| {
                let names = list
                    .iter()
                    .map(|at| snapshot.items[*at].name.as_str())
                    .collect();
                (group, names)
            })
            .collect();
        assert_eq!(
            shown,
            [
                (SystemGroup::Fonts, vec!["ttf-dejavu"]),
                (SystemGroup::Drivers, vec!["linux-firmware"]),
                (SystemGroup::Runtimes, vec!["python"]),
                (SystemGroup::LibrariesAndTools, vec!["gcc", "libpng"]),
                (SystemGroup::Other, vec!["glibc"]),
            ]
        );
        let none = test_snapshot_of("", &[]);
        assert!(groups(&none).is_empty());
    }
}
