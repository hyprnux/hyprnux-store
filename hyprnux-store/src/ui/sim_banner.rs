//! The simulation's banner (`--qa-sim`, debug builds only): a warning above
//! every page and every sheet that nothing is really installed, with no way
//! to close it. Advanced names the scenario's file.

use std::path::Path;

use hyprnux_ui::components::{self, AlertVariant};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::theme::HyprnuxTheme;
use iced::widget::{column, container};
use iced::{Element, Length, Padding};

use super::header::controls_reserve;
use super::level::Level;
use crate::app::Message;
use crate::i18n::{keys, I18n};

/// What the banner says at `level`.
pub fn text(path: &Path, i18n: &I18n, level: Level) -> String {
    let basic = i18n.t(keys::QA_SIM_BANNER);
    match level {
        Level::Basic => basic,
        Level::Advanced => {
            let shown = path.display().to_string();
            let detail = i18n.t_with(keys::QA_SIM_DETAIL, &[("path", shown.as_str())]);
            format!("{basic}\n{detail}")
        }
    }
}

/// `content` under the banner, which keeps clear of the window controls.
pub fn above<'a>(
    content: Element<'a, Message>,
    path: &Path,
    i18n: &I18n,
    level: Level,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let gutter = theme.sizing().gutter;
    let banner = container(components::alert(
        IconName::Warning,
        &text(path, i18n, level),
        AlertVariant::Warning,
        None,
        theme,
    ))
    .padding(Padding {
        top: theme.spacing().sm,
        right: gutter + controls_reserve(theme),
        bottom: 0.0,
        left: gutter,
    })
    .width(Length::Fill);
    column![banner, content].into()
}
