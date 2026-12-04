//! How the app page is drawn: the header on a large band of
//! the icon's colour, a strip of facts under it (category, license, size,
//! version, publisher), the screenshots, then « À propos » with its
//! highlights, « Informations » with a glyph per line, and « Du même
//! genre ».
//!
//! - **The band** is always the colour of the icon shown, and every line
//!   on it reads on all of it (`Icons::app_icon_banded`). On a wide page
//!   the buttons and the source stand in a column at its end; on a narrow
//!   one they follow the name.
//! - **The strip of facts** keeps each fact on one line: on a narrow page
//!   it leaves out the facts the band already says, and any line under a
//!   fact that would not fit ([`fit_cells`]).
//! - **The screenshots** show whole, as many as the width holds, sized to
//!   fill the row ([`strip_layout`]); the others are a scroll away, and
//!   the header says how many there are. An app with no screenshot to show
//!   draws no strip at all, never an empty row ([`shots::strip`]).
//!
//! The band's parts (its lines, its meta lines, its buttons) are the
//! page's own ([`super::title_lines`], [`super::meta_lines`],
//! [`super::actions`]). The short list of the description becomes tiles
//! ([`shots::highlights`]). All the text is plain text.

use hyprnux_ui::components::{self, BandOptions, GalleryOptions, ReflowGridOptions};
use hyprnux_ui::icons::{icon_text, IconName};
use hyprnux_ui::primitives;
use hyprnux_ui::theme::HyprnuxTheme;
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{column, container, responsive, row, text, Space};
use iced::{Alignment, Background, Border, Element, Length};

use super::{
    actions, meta_lines, selected_offer, similar_section, title_lines, version_of, Facts, PageLook,
    READING_WIDTH,
};
use crate::app::{Message, ShotsMsg};
use crate::catalog::license::LicenseKind;
use crate::catalog::snapshot::{Item, Snapshot};
use crate::catalog::Block;
use crate::i18n::keys;
use crate::ui::categories;
use crate::ui::format;
use crate::ui::page::Ctx;
use crate::ui::shots;

/// The icon on the band, on a wide page and on a narrow one.
const ICON_WIDE: f32 = 128.0;
const ICON_NARROW: f32 = 96.0;
/// The band's width from which its buttons and source stand in a column of
/// [`END_WIDTH`] at its end, beside the name.
const BAND_SPLIT: f32 = 720.0;
const END_WIDTH: f32 = 300.0;
/// The width a screenshot is drawn at, about: the row holds as many as
/// round to it ([`strip_layout`]).
const THUMB_WIDTH: f32 = 300.0;
/// The narrowest a fact of the strip gets before the facts the band
/// already says are left out.
const CELL_MIN_WIDTH: f32 = 150.0;
/// The width of an average character, as a share of the text's size: what
/// a line under a fact is measured with ([`fits`]). A little wide, so a
/// line kept is never cut.
const CHAR_SHARE: f32 = 0.6;
/// The narrowest tile of the highlights and line of the information.
const TILE_MIN_WIDTH: f32 = 220.0;
const INFO_MIN_WIDTH: f32 = 200.0;
/// The side of a glyph's disc, in Information.
const GLYPH_DISC: f32 = 32.0;
/// A ratio a screenshot's size must fall in to be drawn at it; else 16:10.
const SHOT_RATIOS: std::ops::RangeInclusive<f32> = 1.2..=2.4;
const SHOT_RATIO: f32 = 16.0 / 10.0;

/// The app's page.
pub(super) fn page<'a>(
    ctx: Ctx<'a>,
    snapshot: &'a Snapshot,
    item: &'a Item,
    facts: Facts,
    look: PageLook,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let top = column![
        band(ctx, snapshot, item, facts.clone(), look),
        ribbon(ctx, item, look),
    ]
    .spacing(theme.spacing().md);
    let mut screen = column![top].spacing(theme.spacing().xl);
    if let Some(strip) = gallery_section(ctx, snapshot, item) {
        screen = screen.push(strip);
    }
    screen = screen.push(about_section(&ctx, item));
    screen = screen.push(info_section(&ctx, item, &facts));
    if let Some(similar) = similar_section(&ctx, snapshot, item, &look) {
        screen = screen.push(similar);
    }
    screen.into()
}

/// The band: the icon, the title lines, the buttons and the meta lines; on
/// a wide page the buttons and meta lines in a column at its end.
fn band<'a>(
    ctx: Ctx<'a>,
    snapshot: &'a Snapshot,
    item: &'a Item,
    facts: Facts,
    look: PageLook,
) -> Element<'a, Message> {
    responsive(move |size| {
        let theme = ctx.theme;
        let wide = size.width >= BAND_SPLIT;
        let side = if wide { ICON_WIDE } else { ICON_NARROW };
        let (icon, tint, inks) = ctx.icons.app_icon_banded(
            &item.name,
            item.stock_icon.as_ref().map(|name| name.as_str()),
            item.cached_icons.as_ref(),
            side,
            theme,
        );
        let title = title_lines(&ctx, snapshot, item, &facts, &look, &inks);
        let mut end = column![].spacing(theme.spacing().md);
        for action in actions(&ctx, snapshot, item, &facts, &look, &inks) {
            end = end.push(action);
        }
        end = end.push(meta_lines(&ctx, item, &facts, &inks));
        let content: Element<'a, Message> = if wide {
            row![
                icon,
                title.width(Length::Fill),
                container(end).width(END_WIDTH),
            ]
            .spacing(theme.spacing().xl)
            .align_y(Alignment::Center)
            .into()
        } else {
            row![
                icon,
                column![title, end]
                    .spacing(theme.spacing().md)
                    .width(Length::Fill),
            ]
            .spacing(theme.spacing().lg)
            .align_y(Alignment::Center)
            .into()
        };
        components::tinted_band(
            content,
            Some(tint),
            BandOptions {
                padding: Some(theme.spacing().xl),
                ..BandOptions::default()
            },
            theme,
        )
    })
    .height(Length::Shrink)
    .into()
}

/// One fact of the strip under the band: its label, a glyph or a value,
/// and a line under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Cell {
    pub label: String,
    pub glyph: Option<IconName>,
    pub value: Option<String>,
    pub note: Option<String>,
    /// The band says it already (the category over the name, the
    /// publisher under it): the first left out on a narrow page.
    pub on_band: bool,
}

/// The strip's facts, in order: the category, the license as a word, the
/// size, the version and the publisher; each only when it is known.
pub(super) fn ribbon_cells(ctx: &Ctx<'_>, item: &Item, look: &PageLook) -> Vec<Cell> {
    let i18n = ctx.i18n;
    let mut cells = Vec::new();
    if let Some(category) = item.categories.first() {
        cells.push(Cell {
            label: i18n.t(keys::APP_INFO_LABEL_CATEGORY),
            glyph: Some(categories::icon(*category)),
            value: None,
            note: Some(i18n.t(categories::label(*category))),
            on_band: true,
        });
    }
    let (word, note) = match &item.license {
        None => (keys::APP_RIBBON_UNSPECIFIED, None),
        Some(license) => (
            match license.kind {
                _ if license.custom => keys::APP_RIBBON_OTHER,
                LicenseKind::Free => keys::APP_RIBBON_FREE,
                LicenseKind::NonFree => keys::APP_RIBBON_NON_FREE,
                LicenseKind::Unknown => keys::APP_RIBBON_OTHER,
            },
            Some(license.text.clone()),
        ),
    };
    cells.push(Cell {
        label: i18n.t(keys::APP_RIBBON_LICENSE),
        glyph: None,
        value: Some(i18n.t(word)),
        note,
        on_band: false,
    });
    if let Some(bytes) = item.size_bytes.filter(|bytes| *bytes > 0) {
        cells.push(Cell {
            label: i18n.t(keys::APP_INFO_LABEL_SIZE),
            glyph: None,
            value: Some(format::size(i18n, bytes)),
            note: Some(i18n.t(keys::APP_RIBBON_SIZE_NOTE)),
            on_band: false,
        });
    }
    let offer = selected_offer(item, look.offer);
    if let Some(version) = offer
        .and_then(|offer| version_of(item, offer, None))
        .filter(|version| !version.is_empty())
    {
        cells.push(Cell {
            label: i18n.t(keys::APP_INFO_LABEL_VERSION),
            glyph: None,
            value: Some(version),
            note: item.updated_at.map(|at| format::month_year(i18n, at)),
            on_band: false,
        });
    }
    if let Some(publisher) = item.developer.as_ref().filter(|name| !name.is_empty()) {
        cells.push(Cell {
            label: i18n.t(keys::APP_INFO_LABEL_PUBLISHER),
            glyph: Some(IconName::UserCircle),
            value: None,
            note: Some(publisher.clone()),
            on_band: true,
        });
    }
    cells
}

/// The facts of `cells` that fit a strip `width` wide, each on one line:
/// when a fact would get less than [`CELL_MIN_WIDTH`], the ones the band
/// already says are left out; then a line under a fact is kept only when it
/// fits its cell at `note_size` ([`fits`]). A fact with nothing left to
/// show (a glyph alone) goes too.
pub(super) fn fit_cells(mut cells: Vec<Cell>, width: f32, gap: f32, note_size: f32) -> Vec<Cell> {
    let share = |count: usize| width / count.max(1) as f32 - gap;
    if share(cells.len()) < CELL_MIN_WIDTH {
        cells.retain(|cell| !cell.on_band);
    }
    let room = share(cells.len());
    for cell in &mut cells {
        cell.note = cell.note.take().filter(|note| fits(note, note_size, room));
    }
    cells.retain(|cell| cell.value.is_some() || cell.note.is_some());
    cells
}

/// Whether `line` holds on one line `room` px wide at `size`, measured
/// with [`CHAR_SHARE`].
fn fits(line: &str, size: f32, room: f32) -> bool {
    line.chars().count() as f32 * size * CHAR_SHARE <= room
}

/// The strip of facts: one cell each, a thin rule between two.
fn ribbon<'a>(ctx: Ctx<'a>, item: &'a Item, look: PageLook) -> Element<'a, Message> {
    responsive(move |size| {
        let theme = ctx.theme;
        let colors = theme.colors();
        let typography = theme.typography();
        let semibold = theme.text_at_weight(typography.weights.semibold);
        let pad = theme.spacing().xs;
        let cells = fit_cells(
            ribbon_cells(&ctx, item, &look),
            size.width,
            2.0 * pad + 1.0,
            typography.caption,
        );
        let mut strip = row![].align_y(Alignment::Start).width(Length::Fill);
        for (at, cell) in cells.into_iter().enumerate() {
            if at > 0 {
                strip = strip.push(
                    container(Space::new())
                        .width(1.0)
                        .height(theme.spacing().xxl)
                        .style(move |_: &iced::Theme| container::Style {
                            background: Some(Background::Color(colors.border_subtle)),
                            ..container::Style::default()
                        }),
                );
            }
            let mut body = column![text(cell.label.to_uppercase())
                .font(theme.fonts().small)
                .size(typography.label)
                .wrapping(Wrapping::None)
                .style(theme.text_style(colors.text_secondary))]
            .spacing(theme.spacing().xxs)
            .align_x(Alignment::Center)
            .width(Length::Fill);
            if let Some(glyph) = cell.glyph {
                body = body.push(
                    icon_text(glyph, typography.heading_large)
                        .line_height(LineHeight::Relative(1.0))
                        .style(theme.text_style(colors.text_secondary)),
                );
            }
            if let Some(value) = cell.value {
                body = body.push(
                    text(value)
                        .font(semibold)
                        .size(typography.heading_small)
                        .wrapping(Wrapping::WordOrGlyph)
                        .align_x(iced::alignment::Horizontal::Center)
                        .style(theme.text_style(colors.text_primary)),
                );
            }
            if let Some(note) = cell.note {
                body = body.push(
                    text(note)
                        .font(theme.fonts().small)
                        .size(typography.caption)
                        .wrapping(Wrapping::None)
                        .style(theme.text_style(colors.text_secondary)),
                );
            }
            strip = strip.push(container(body).padding([0.0, pad]).clip(true));
        }
        container(strip)
            .padding([theme.spacing().sm, 0.0])
            .width(Length::Fill)
            .into()
    })
    .height(Length::Shrink)
    .into()
}

/// How a row `width` wide holds the screenshots, `gap` apart: how many
/// show whole at once (as many as round to [`THUMB_WIDTH`] each, at least
/// one) and each one's width, so that they fill the row exactly and none
/// is cut at its edge.
pub(super) fn strip_layout(width: f32, gap: f32) -> (usize, f32) {
    let width = width.max(1.0);
    let whole = (((width + gap) / (THUMB_WIDTH + gap)).round() as usize).max(1);
    let thumb = ((width - gap * (whole - 1) as f32) / whole as f32).floor();
    (whole, thumb.max(1.0))
}

/// « Aperçu »: the screenshots the window holds a picture for, whole, as
/// many as the width holds ([`strip_layout`]); with more, the others are a
/// scroll away and the header says how many there are. With none to show
/// yet because the image consent was never given (`images.remote` is
/// `ask`), the header and one quiet button that gives it. `None` otherwise
/// when there is none, so no empty row is drawn.
fn gallery_section<'a>(
    ctx: Ctx<'a>,
    snapshot: &Snapshot,
    item: &Item,
) -> Option<Element<'a, Message>> {
    let items = shots::strip(&item.screenshots, ctx.shots, &snapshot.lang);
    if items.is_empty() {
        if !ctx.shots.asks() || item.screenshots.is_empty() {
            return None;
        }
        let theme = ctx.theme;
        return Some(
            column![
                components::group_header(&ctx.i18n.t(keys::APP_SCREENSHOTS), theme),
                primitives::link_button(
                    ctx.i18n.t(keys::APP_SCREENSHOTS_ALLOW),
                    Message::Shots(ShotsMsg::Allow),
                    theme,
                ),
            ]
            .spacing(theme.spacing().xs)
            .into(),
        );
    }
    let ratio = shot_ratio(item);
    Some(
        responsive(move |size| {
            let theme = ctx.theme;
            let (whole, thumb) = strip_layout(size.width, theme.spacing().sm);
            // More than the row holds: say how many, at the header's end.
            let count = (items.len() > whole).then(|| {
                let count = items.len().to_string();
                let label = ctx
                    .i18n
                    .t_with(keys::APP_SCREENSHOTS_COUNT, &[("count", &count)]);
                row![
                    text(label)
                        .font(theme.fonts().small)
                        .size(theme.typography().caption)
                        .style(theme.text_style(theme.colors().text_secondary)),
                    icon_text(IconName::CaretRight, theme.sizing().icon_small)
                        .line_height(LineHeight::Relative(1.0))
                        .style(theme.text_style(theme.colors().text_secondary)),
                ]
                .spacing(theme.spacing().xxs)
                .align_y(Alignment::Center)
            });
            // TODO(viewer): a thumbnail opens `gallery_viewer`.
            let strip = components::gallery(
                &items,
                GalleryOptions {
                    id: "app-screenshots".to_string(),
                    thumbnail_width: thumb,
                    aspect_ratio: ratio,
                },
                |_| Message::Inert,
                ctx.phase,
                theme,
            );
            let mut header = row![
                components::group_header(&ctx.i18n.t(keys::APP_SCREENSHOTS), theme),
                Space::new().width(Length::Fill),
            ]
            .align_y(Alignment::Center);
            if let Some(count) = count {
                header = header.push(container(count).padding([0.0, theme.spacing().sm]));
            }
            column![header, strip].spacing(theme.spacing().xs).into()
        })
        .height(Length::Shrink)
        .into(),
    )
}

/// The ratio of the strip's pictures: the first screenshot's own when the
/// catalog gives a usual one, else 16:10.
fn shot_ratio(item: &Item) -> f32 {
    item.screenshots
        .first()
        .and_then(|shot| Some(shot.width? as f32 / shot.height.filter(|h| *h > 0)? as f32))
        .filter(|ratio| SHOT_RATIOS.contains(ratio))
        .unwrap_or(SHOT_RATIO)
}

/// « À propos »: the description's text, and its short list as tiles under
/// « Points forts »; the line that says the details are missing when there
/// is none.
fn about_section<'a>(ctx: &Ctx<'a>, item: &Item) -> Element<'a, Message> {
    let theme = ctx.theme;
    let header = components::group_header(&ctx.i18n.t(keys::APP_ABOUT), theme);
    if item.description.is_empty() {
        return column![
            header,
            components::alert(
                IconName::Info,
                &ctx.i18n.t(keys::APP_DETAILS_MISSING),
                components::AlertVariant::Info,
                None,
                theme,
            )
        ]
        .spacing(theme.spacing().xs)
        .into();
    }
    let (highlights, rest) = shots::highlights(&item.description);
    let mut section = column![].spacing(theme.spacing().xl);
    if !rest.is_empty() {
        section = section.push(
            column![
                header,
                container(
                    column(rest.iter().map(|block| block_view(block, theme)))
                        .spacing(theme.spacing().sm)
                )
                .padding([0.0, theme.spacing().sm])
                .max_width(READING_WIDTH),
            ]
            .spacing(theme.spacing().xs),
        );
    }
    if !highlights.is_empty() {
        let rows = highlights
            .into_iter()
            .map(|highlight| highlight_row(highlight, theme))
            .collect();
        section = section.push(
            column![
                components::group_header(&ctx.i18n.t(keys::APP_HIGHLIGHTS), theme),
                components::card(
                    components::reflow_grid(
                        rows,
                        ReflowGridOptions {
                            min_item_width: TILE_MIN_WIDTH,
                            max_columns: 2,
                            spacing: Some(theme.spacing().md),
                        },
                        theme,
                    ),
                    theme,
                ),
            ]
            .spacing(theme.spacing().xs),
        );
    }
    section.into()
}

/// One block of the description, as plain text: a paragraph, or a list
/// with its bullets or numbers.
fn block_view<'a>(block: &Block, theme: &'a HyprnuxTheme) -> Element<'a, Message> {
    let body = |content: String| {
        text(content)
            .font(theme.fonts().text)
            .size(theme.typography().body)
            .line_height(LineHeight::Relative(1.5))
            .style(theme.text_style(theme.colors().text_primary))
    };
    let item_row = |mark: Element<'a, Message>, content: &String| -> Element<'a, Message> {
        row![mark, body(content.clone()).width(Length::Fill)]
            .spacing(theme.spacing().xs)
            .align_y(Alignment::Start)
            .into()
    };
    match block {
        Block::Paragraph(paragraph) => body(paragraph.clone()).into(),
        Block::Bullets(items) => column(items.iter().map(|content| {
            item_row(
                icon_text(IconName::Dot, theme.typography().body * 1.5)
                    .line_height(LineHeight::Relative(1.0))
                    .style(theme.text_style(theme.colors().accent_graphic))
                    .into(),
                content,
            )
        }))
        .spacing(theme.spacing().xxs)
        .into(),
        Block::Numbered(items) => column(
            items
                .iter()
                .enumerate()
                .map(|(at, content)| item_row(body(format!("{}.", at + 1)).into(), content)),
        )
        .spacing(theme.spacing().xxs)
        .into(),
    }
}

/// One highlight: a check and its words.
fn highlight_row<'a>(words: String, theme: &'a HyprnuxTheme) -> Element<'a, Message> {
    row![
        icon_text(IconName::CheckCircle, theme.sizing().icon_medium)
            .line_height(LineHeight::Relative(1.0))
            .style(theme.text_style(theme.colors().accent_graphic)),
        text(words)
            .font(theme.fonts().text)
            .size(theme.typography().body)
            .style(theme.text_style(theme.colors().text_primary))
            .width(Length::Fill),
    ]
    .spacing(theme.spacing().sm)
    .align_y(Alignment::Center)
    .into()
}

/// The lines of Information, each with its glyph in a disc: the facts of
/// the page, and the size after the version when it is known.
fn info_rows<'a>(ctx: &Ctx<'a>, item: &Item, facts: &Facts) -> Vec<Element<'a, Message>> {
    let theme = ctx.theme;
    let version_label = ctx.i18n.t(keys::APP_INFO_LABEL_VERSION);
    let mut size = item.size_bytes.filter(|bytes| *bytes > 0).map(|bytes| {
        (
            ctx.i18n.t(keys::APP_INFO_LABEL_SIZE),
            format::size(ctx.i18n, bytes),
        )
    });
    let mut lines: Vec<(IconName, String, String)> = Vec::new();
    for ((label, value), glyph) in facts.info.iter().zip(&facts.info_glyphs) {
        lines.push((*glyph, label.clone(), value.clone()));
        if *label == version_label {
            if let Some((label, value)) = size.take() {
                lines.push((IconName::HardDrive, label, value));
            }
        }
    }
    if let Some((label, value)) = size {
        lines.push((IconName::HardDrive, label, value));
    }
    lines
        .into_iter()
        .map(|(glyph, label, value)| info_line(glyph, label, value, theme))
        .collect()
}

fn info_line<'a>(
    glyph: IconName,
    label: String,
    value: String,
    theme: &'a HyprnuxTheme,
) -> Element<'a, Message> {
    let colors = theme.colors();
    let disc = container(
        icon_text(glyph, theme.sizing().icon_small)
            .line_height(LineHeight::Relative(1.0))
            .style(theme.text_style(colors.accent_graphic)),
    )
    .center(GLYPH_DISC)
    .style(move |_: &iced::Theme| container::Style {
        background: Some(Background::Color(colors.accent_container)),
        border: Border {
            radius: (GLYPH_DISC / 2.0).into(),
            ..Border::default()
        },
        ..container::Style::default()
    });
    row![
        disc,
        column![
            text(label)
                .font(theme.fonts().small)
                .size(theme.typography().caption)
                .style(theme.text_style(colors.text_secondary)),
            text(value)
                .font(theme.fonts().text)
                .size(theme.typography().body)
                .wrapping(Wrapping::WordOrGlyph)
                .style(theme.text_style(colors.text_primary)),
        ]
        .width(Length::Fill),
    ]
    .spacing(theme.spacing().sm)
    .align_y(Alignment::Center)
    .into()
}

/// « Informations »: [`info_rows`] in a grid of up to three columns, on a
/// card.
fn info_section<'a>(ctx: &Ctx<'a>, item: &Item, facts: &Facts) -> Element<'a, Message> {
    let theme = ctx.theme;
    let grid = components::reflow_grid(
        info_rows(ctx, item, facts),
        ReflowGridOptions {
            min_item_width: INFO_MIN_WIDTH,
            max_columns: 3,
            spacing: Some(theme.spacing().lg),
        },
        theme,
    );
    column![
        components::group_header(&ctx.i18n.t(keys::APP_INFO), theme),
        components::card(grid, theme),
    ]
    .spacing(theme.spacing().xs)
    .into()
}
