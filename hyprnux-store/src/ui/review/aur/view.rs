//! Draws the AUR review's sheet with what [`AurFacts`] says. Nothing is
//! decided here: the build button carries a message only when the facts say
//! it can work, and the file on screen is the state's own selectable,
//! read-only block of monospace text.

use hyprnux_ui::components::{self, code_block, AlertVariant, DialogActionKind};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonSize, ButtonVariant};
use hyprnux_ui::theme::{HeadingLevel, HyprnuxTheme};
use iced::widget::{column, container, row, Space};
use iced::{Element, Length};

use super::facts::{AurFacts, FileFacts, NetworkFacts, NodeFacts};
use super::model::NodeId;
use super::state::AurReviewState;
use super::{AurMsg, BUILD_NETWORK_OPTIN, BUILD_TRY_ANYWAY};
use crate::ui::review::view::details_view;

/// How tall the file on screen is; the file scrolls inside.
const FILE_HEIGHT: f32 = 320.0;

/// How far a dependency is moved in, per level.
const INDENT: f32 = 16.0;

/// The sheet: its header, the scrolling body, the buttons.
pub fn sheet<'a>(
    state: &'a AurReviewState,
    facts: &'a AurFacts,
    theme: &HyprnuxTheme,
) -> Element<'a, AurMsg> {
    let sp = theme.spacing();
    let header =
        components::side_sheet_header(&facts.title, Some(&facts.app), AurMsg::Close, theme);
    let body = container(body(state, facts, theme)).padding([0.0, sp.lg]);
    let footer = container(footer(facts, theme)).padding([sp.md, sp.lg]);
    column![header, components::themed_scrollable(body, theme), footer]
        .height(Length::Fill)
        .into()
}

/// What the review says: the plain summary, the files and ticks of each
/// package, and « Voir les détails ».
fn body<'a>(
    state: &'a AurReviewState,
    facts: &'a AurFacts,
    theme: &HyprnuxTheme,
) -> Element<'a, AurMsg> {
    let sp = theme.spacing();
    let mut lines = column![].spacing(sp.md).width(Length::Fill);
    lines = lines.push(primitives::body(&facts.summary, theme));
    lines = lines.push(primitives::caption_secondary(&facts.meta, theme));
    if let Some(note) = &facts.out_of_date {
        lines = lines.push(components::alert(
            IconName::Warning,
            note,
            AlertVariant::Warning,
            None,
            theme,
        ));
    }
    lines = lines.push(primitives::caption_with_icon(
        IconName::Lock,
        &facts.password,
        theme,
    ));
    lines = lines.push(components::group_header(&facts.total, theme));
    for (n, node) in facts.nodes.iter().enumerate() {
        if n == 1 {
            if let Some(heading) = &facts.deps_heading {
                lines = lines.push(components::group_header(heading, theme));
            }
        }
        lines = lines.push(node_view(state, node, theme));
    }
    let details: Element<'a, AurMsg> = facts.details.as_ref().map_or_else(
        || Space::new().into(),
        |details| details_view(details, theme),
    );
    lines = lines.push(components::disclosure(
        &facts.details_title,
        facts.details_open,
        AurMsg::ToggleDetails,
        details,
        theme,
    ));
    lines.into()
}

/// One package: its title when it is a dependency, why a recipe made for
/// another computer may fail and its « Essayer quand même », its files, its
/// tick, and its network opt-in while [`BUILD_NETWORK_OPTIN`] is on (its
/// « Essayer quand même » while [`BUILD_TRY_ANYWAY`] is).
fn node_view<'a>(
    state: &'a AurReviewState,
    node: &'a NodeFacts,
    theme: &HyprnuxTheme,
) -> Element<'a, AurMsg> {
    let sp = theme.spacing();
    let mut lines = column![].spacing(sp.sm).width(Length::Fill);
    if let Some(title) = &node.title {
        lines = lines.push(primitives::heading(title, HeadingLevel::Small, theme));
    }
    let id = node.id;
    if let Some(other) = &node.other_arch {
        lines = lines.push(components::alert(
            IconName::Warning,
            &other.reason,
            AlertVariant::Warning,
            None,
            theme,
        ));
        if BUILD_TRY_ANYWAY {
            lines = lines.push(primitives::checkbox(
                &other.label,
                other.on,
                move |on| AurMsg::TryAnyway(id, on),
                theme,
            ));
        }
    }
    for file in &node.files {
        lines = lines.push(file_view(state, node, file, theme));
    }
    lines = lines.push(primitives::checkbox(
        &node.trust_label,
        node.trusted,
        move |on| AurMsg::Trust(id, on),
        theme,
    ));
    if BUILD_NETWORK_OPTIN {
        lines = lines.push(network_ask(id, &node.network, theme));
    }
    container(lines)
        .padding(iced::Padding::ZERO.left(INDENT * node.depth as f32))
        .into()
}

/// A package's network opt-in: its tick, then the same warnings under
/// every one of them.
fn network_ask<'a>(
    id: NodeId,
    network: &'a NetworkFacts,
    theme: &HyprnuxTheme,
) -> Element<'a, AurMsg> {
    let mut ask = column![primitives::checkbox(
        &network.label,
        network.on,
        move |on| AurMsg::Network(id, on),
        theme,
    )]
    .spacing(theme.spacing().xs);
    ask = ask.push(components::alert(
        IconName::Warning,
        &network.warning,
        AlertVariant::Warning,
        None,
        theme,
    ));
    ask = ask.push(emphasized(&network.emphasized, theme));
    if let Some(fetchers) = &network.fetchers {
        ask = ask.push(components::alert(
            IconName::Warning,
            fetchers,
            AlertVariant::Warning,
            None,
            theme,
        ));
    }
    ask.into()
}

/// One file: its name, what it is, « Lire », and the text under it while it
/// is the one on screen.
fn file_view<'a>(
    state: &'a AurReviewState,
    node: &'a NodeFacts,
    file: &'a FileFacts,
    theme: &HyprnuxTheme,
) -> Element<'a, AurMsg> {
    let sp = theme.spacing();
    let mut line = row![column![
        primitives::mono(&file.name, theme),
        primitives::caption_secondary(&format!("{} · {}", file.kind, file.size), theme),
    ]
    .width(Length::Fill),]
    .spacing(sp.sm)
    .align_y(iced::Alignment::Center);
    if file.opened {
        line = line.push(primitives::caption_with_icon(
            IconName::Check,
            &file.read_mark,
            theme,
        ));
    }
    line = line.push(primitives::button_sized(
        file.action.as_str(),
        ButtonVariant::Secondary,
        ButtonSize::Small,
        AurMsg::Read(node.id, file.index),
        theme,
    ));
    let mut out = column![line].spacing(sp.xs).width(Length::Fill);
    if let Some((_, _, block)) = state.reading().filter(|_| file.open) {
        out = out.push(
            container(components::themed_scrollable(
                code_block(block, AurMsg::File, AurMsg::Copy, theme),
                theme,
            ))
            .height(Length::Fixed(FILE_HEIGHT)),
        );
    }
    out.into()
}

/// Cancel and Build; a Build that is off says why under it.
fn footer<'a>(facts: &'a AurFacts, theme: &HyprnuxTheme) -> Element<'a, AurMsg> {
    match &facts.reason {
        Some(reason) => row![
            Space::new().width(Length::Fill),
            primitives::button(
                facts.cancel.clone(),
                ButtonVariant::Secondary,
                AurMsg::Close,
                theme,
            ),
            primitives::button_disabled_with_reason(
                facts.confirm.clone(),
                ButtonVariant::Primary,
                reason.clone(),
                theme,
            ),
        ]
        .spacing(theme.spacing().sm)
        .into(),
        None => components::dialog_actions(
            facts.cancel.clone(),
            AurMsg::Close,
            facts.confirm.clone(),
            Some(AurMsg::Build),
            DialogActionKind::Primary,
            theme,
        ),
    }
}

/// A line that must not be skimmed: body size, semibold, primary color.
fn emphasized<'a>(content: &str, theme: &HyprnuxTheme) -> Element<'a, AurMsg> {
    iced::widget::text(content.to_string())
        .font(iced::Font {
            weight: iced::font::Weight::Semibold,
            ..theme.fonts().text
        })
        .size(theme.typography().body)
        .style(theme.text_style(theme.colors().text_primary))
        .wrapping(iced::widget::text::Wrapping::Word)
        .into()
}
