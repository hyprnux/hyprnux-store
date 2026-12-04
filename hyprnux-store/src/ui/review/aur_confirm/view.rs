//! Draws the AUR flow's sheet: the prepare, its failure, the review (s3's
//! sheet, with a line above it for an app installed outside the store, when
//! the recipe changed or when the build did not start), then each question
//! of the action: the build plan, the install, and a change of version's
//! removal. Nothing is decided here, and no key answers.

use hyprnux_ui::components::{self, AlertVariant, DialogActionKind, SideSheetOptions};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonVariant};
use hyprnux_ui::theme::{HeadingLevel, HyprnuxTheme};
use iced::widget::{column, container, row, Space};
use iced::{Element, Length};

use super::facts::{
    caution_text, changed_text, other_variants, refusal_text, BuildFacts, FailureFacts,
    InstallFacts,
};
use super::local::{DepsFacts, PackageFacts, RemoveFacts, WarningFacts};
use super::state::{Ask, AurFlow, AurPick, QuestionFacts, Reviewing, Running, Stage};
use super::AurFlowMsg;
use crate::app::Message;
use crate::catalog::community::VariantKind;
use crate::i18n::{keys, I18n};
use crate::planner::aur_runner::AurAnswer;
use crate::sources::updates::community::Caution;
use crate::ui::level::Level;
use crate::ui::review::view::details_view;
use crate::ui::variant_picker::PickerMsg;

/// What drawing the flow needs besides its state.
pub struct Env<'a> {
    pub i18n: &'a I18n,
    pub level: Level,
    /// The moving bar's phase.
    pub sweep: f32,
}

fn msg(message: AurFlowMsg) -> Message {
    Message::Aur(message)
}

/// `content` with the flow's sheet over it: always the same tree, open or
/// not, so the page keeps its scroll and focus.
pub fn around<'a>(
    content: Element<'a, Message>,
    flow: Option<&'a AurFlow>,
    env: &Env<'_>,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sheet = flow.map_or_else(|| Space::new().into(), |flow| stage(flow, env, theme));
    components::side_sheet(
        content,
        flow.is_some_and(|flow| flow.open),
        sheet,
        msg(AurFlowMsg::Close),
        SideSheetOptions {
            on_closed: Some(msg(AurFlowMsg::Closed)),
            ..Default::default()
        },
        theme,
    )
}

/// `content` with the variant picker's question over it while it asks:
/// always the same tree.
pub fn picker_around<'a>(
    content: Element<'a, Message>,
    pick: Option<&AurPick>,
    i18n: &I18n,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let to_app = |item: crate::catalog::snapshot::ItemId| move |msg| msg_of(item.clone(), msg);
    let question = pick.and_then(|pick| {
        pick.picker
            .question(i18n, theme)
            .map(|question| question.map(to_app(pick.item.clone())))
    });
    let dismiss = pick.map(|pick| msg_of(pick.item.clone(), PickerMsg::Dismiss));
    components::modal_overlay_maybe(content, question, dismiss, theme)
}

fn msg_of(item: crate::catalog::snapshot::ItemId, picker: PickerMsg) -> Message {
    msg(AurFlowMsg::Picker(item, picker))
}

fn stage<'a>(flow: &'a AurFlow, env: &Env<'_>, theme: &HyprnuxTheme) -> Element<'a, Message> {
    match &flow.stage {
        Stage::Warning => warning(&WarningFacts::of(&flow.name, env.i18n), theme),
        Stage::Preparing { .. } => preparing(&flow.name, env, theme),
        Stage::Failed(failure) => failed(
            &flow.name,
            &FailureFacts::of(failure, env.level, env.i18n),
            &flow.variant.others,
            env,
            theme,
        ),
        Stage::Reviewing(reviewing) => review(reviewing, flow.caution, env, theme),
        Stage::Running(running) => match &running.ask {
            Some(ask) => question(running, ask, theme),
            None => Space::new().into(),
        },
    }
}

/// A sheet of the flow: the header, the scrolling body, the buttons.
fn frame<'a>(
    title: &str,
    subtitle: &str,
    body: Element<'a, Message>,
    footer: Element<'a, Message>,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sp = theme.spacing();
    let header =
        components::side_sheet_header(title, Some(subtitle), msg(AurFlowMsg::Close), theme);
    let body = container(body).padding([0.0, sp.lg]);
    let footer = container(footer).padding([sp.md, sp.lg]);
    column![header, components::themed_scrollable(body, theme), footer]
        .height(Length::Fill)
        .into()
}

fn cancel_only<'a>(i18n: &I18n, theme: &HyprnuxTheme) -> Element<'a, Message> {
    row![
        Space::new().width(Length::Fill),
        primitives::button(
            i18n.t(keys::ACTION_VERB_CANCEL),
            ButtonVariant::Secondary,
            msg(AurFlowMsg::Close),
            theme,
        ),
    ]
    .into()
}

/// The warning of an app from the community, before its recipe is
/// downloaded: Cancel, or « Continuer ».
fn warning<'a>(facts: &WarningFacts, theme: &HyprnuxTheme) -> Element<'a, Message> {
    let sp = theme.spacing();
    let body = column![
        components::alert(
            IconName::Warning,
            &facts.basic,
            AlertVariant::Warning,
            None,
            theme,
        ),
        primitives::body_secondary(&facts.next, theme),
    ]
    .spacing(sp.md)
    .width(Length::Fill);
    frame(
        &facts.title,
        &facts.subtitle,
        body.into(),
        components::dialog_actions(
            facts.cancel.clone(),
            msg(AurFlowMsg::Close),
            facts.confirm.clone(),
            Some(msg(AurFlowMsg::Proceed)),
            DialogActionKind::Primary,
            theme,
        ),
        theme,
    )
}

/// The recipe is being fetched and read.
fn preparing<'a>(name: &str, env: &Env<'_>, theme: &HyprnuxTheme) -> Element<'a, Message> {
    let sp = theme.spacing();
    let i18n = env.i18n;
    let body = column![
        primitives::progress_bar_indeterminate(env.sweep, theme),
        primitives::body_secondary(&i18n.t(keys::AUR_FLOW_PREPARING), theme),
    ]
    .spacing(sp.sm)
    .width(Length::Fill);
    frame(
        &i18n.t(keys::AUR_REVIEW_TITLE),
        name,
        body.into(),
        cancel_only(i18n, theme),
        theme,
    )
}

/// The review could not be prepared: why, and « Réessayer ».
fn failed<'a>(
    name: &str,
    facts: &FailureFacts,
    others: &[VariantKind],
    env: &Env<'_>,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sp = theme.spacing();
    let i18n = env.i18n;
    let mut body = column![components::alert(
        IconName::Warning,
        &facts.basic,
        AlertVariant::Warning,
        None,
        theme,
    )]
    .spacing(sp.sm)
    .width(Length::Fill);
    if let Some(detail) = &facts.detail {
        body = body.push(primitives::caption_secondary(detail, theme));
    }
    if !others.is_empty() {
        body = body.push(variant_buttons(
            &i18n.t(keys::AUR_FLOW_OTHER_VARIANTS),
            &other_variants(others, i18n),
            theme,
        ));
    }
    frame(
        &i18n.t(keys::AUR_REVIEW_TITLE),
        name,
        body.into(),
        components::dialog_actions(
            i18n.t(keys::ACTION_VERB_CANCEL),
            msg(AurFlowMsg::Close),
            i18n.t(keys::ACTION_RETRY),
            Some(msg(AurFlowMsg::Retry)),
            DialogActionKind::Primary,
            theme,
        ),
        theme,
    )
}

/// s3's review sheet, with above it the caution of an app installed
/// outside the store (`caution`, at both levels) and what stopped the last
/// build press.
fn review<'a>(
    reviewing: &'a Reviewing,
    caution: Option<Caution>,
    env: &Env<'_>,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sp = theme.spacing();
    let sheet = crate::ui::review::aur::view::sheet(&reviewing.state, &reviewing.facts, theme)
        .map(|message| msg(AurFlowMsg::Review(message)));
    let texts: Vec<(String, Option<String>)> = caution
        .map(|caution| (caution_text(caution, env.i18n), None))
        .into_iter()
        .chain(
            reviewing
                .changed
                .iter()
                .map(|changed| changed_text(changed, env.level, env.i18n)),
        )
        .chain(
            reviewing
                .refused
                .iter()
                .map(|refused| refusal_text(refused, env.level, env.i18n)),
        )
        .collect();
    if texts.is_empty() {
        return sheet;
    }
    let mut notes = column![].spacing(sp.xs).width(Length::Fill);
    for (basic, detail) in texts {
        notes = notes.push(components::alert(
            IconName::Warning,
            &basic,
            AlertVariant::Warning,
            None,
            theme,
        ));
        if let Some(detail) = detail {
            notes = notes.push(primitives::caption_secondary(&detail, theme));
        }
    }
    column![container(notes).padding([sp.sm, sp.lg]), sheet]
        .height(Length::Fill)
        .into()
}

/// A question of the running action, from its strings ([`Running::facts`]).
fn question<'a>(running: &'a Running, ask: &Ask, theme: &HyprnuxTheme) -> Element<'a, Message> {
    let id = running.action.clone();
    let asked = ask.id();
    match &running.facts {
        Some(QuestionFacts::Build(facts)) => frame(
            &facts.title,
            &facts.subtitle,
            build_body(facts, theme),
            answer_buttons(
                facts.cancel.clone(),
                facts.confirm.clone(),
                facts.refused.is_none().then_some(AurAnswer::Confirm(asked)),
                AurAnswer::Cancel(asked),
                id,
                theme,
            ),
            theme,
        ),
        Some(QuestionFacts::Install(facts)) => frame(
            &facts.title,
            &facts.subtitle,
            install_body(facts, theme),
            answer_buttons(
                facts.cancel.clone(),
                facts.confirm.clone(),
                Some(AurAnswer::Confirm(asked)),
                AurAnswer::Cancel(asked),
                id,
                theme,
            ),
            theme,
        ),
        Some(QuestionFacts::Deps(facts)) => frame(
            &facts.title,
            &facts.subtitle,
            deps_body(facts, theme),
            answer_buttons(
                facts.cancel.clone(),
                facts.confirm.clone(),
                Some(AurAnswer::Confirm(asked)),
                AurAnswer::Cancel(asked),
                id,
                theme,
            ),
            theme,
        ),
        Some(QuestionFacts::Package(facts)) => frame(
            &facts.title,
            &facts.subtitle,
            package_body(facts, theme),
            answer_buttons(
                facts.cancel.clone(),
                facts.confirm.clone(),
                Some(AurAnswer::Confirm(asked)),
                AurAnswer::Cancel(asked),
                id,
                theme,
            ),
            theme,
        ),
        Some(QuestionFacts::Remove(facts)) => frame(
            &facts.title,
            &facts.subtitle,
            remove_body(facts, theme),
            answer_buttons(
                facts.cancel.clone(),
                facts.confirm.clone(),
                Some(AurAnswer::Confirm(asked)),
                AurAnswer::Cancel(asked),
                id,
                theme,
            ),
            theme,
        ),
        None => Space::new().into(),
    }
}

/// Cancel and the confirm, off without `yes`. No key answers: neither
/// button takes the focus.
fn answer_buttons<'a>(
    cancel: String,
    confirm: String,
    yes: Option<AurAnswer>,
    no: AurAnswer,
    id: crate::ident::ActionId,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let no = msg(AurFlowMsg::Answer(id.clone(), no));
    components::dialog_actions(
        cancel,
        no,
        confirm,
        yes.map(|yes| msg(AurFlowMsg::Answer(id, yes))),
        DialogActionKind::Primary,
        theme,
    )
}

/// A heading, then one button per other variant of the app: it takes
/// that variant instead.
fn variant_buttons<'a>(
    heading: &str,
    others: &[(VariantKind, String)],
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sp = theme.spacing();
    others
        .iter()
        .fold(
            column![components::group_header(heading, theme)].spacing(sp.xs),
            |buttons, (kind, label)| {
                buttons.push(primitives::button(
                    label.clone(),
                    ButtonVariant::Secondary,
                    msg(AurFlowMsg::Variant(*kind)),
                    theme,
                ))
            },
        )
        .into()
}

fn details<'a>(
    title: &str,
    open: bool,
    shown: Option<&crate::ui::review::facts::Details>,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let inner: Element<'a, Message> = shown.map_or_else(
        || Space::new().into(),
        |details| details_view(details, theme),
    );
    components::disclosure(title, open, msg(AurFlowMsg::ToggleDetails), inner, theme)
}

/// The build plan: each recipe and its network, each pinned source on its
/// own line, the password line and « Voir les détails ».
fn build_body<'a>(facts: &'a BuildFacts, theme: &HyprnuxTheme) -> Element<'a, Message> {
    let sp = theme.spacing();
    let mut lines = column![primitives::body(&facts.headline, theme)]
        .spacing(sp.md)
        .width(Length::Fill);
    if let Some(refused) = &facts.refused {
        lines = lines.push(components::alert(
            IconName::Warning,
            refused,
            AlertVariant::Warning,
            None,
            theme,
        ));
    }
    if let Some((heading, others)) = &facts.others {
        lines = lines.push(variant_buttons(heading, others, theme));
    }
    for node in &facts.nodes {
        let mut item = column![
            primitives::heading(&node.title, HeadingLevel::Small, theme),
            primitives::caption_secondary(&node.network, theme),
        ]
        .spacing(sp.xxs);
        for warning in node.prebuilt.iter().chain(&node.ignore_arch) {
            item = item.push(components::alert(
                IconName::Warning,
                warning,
                AlertVariant::Warning,
                None,
                theme,
            ));
        }
        lines = lines.push(item);
    }
    if let Some((heading, warning)) = &facts.pinned_heading {
        lines = lines.push(components::group_header(heading, theme));
        lines = lines.push(components::alert(
            IconName::Warning,
            warning,
            AlertVariant::Warning,
            None,
            theme,
        ));
    }
    for pinned in &facts.pinned {
        let mut item = column![
            primitives::body(&pinned.line, theme),
            components::key_value_mono(&pinned.sha256.0, &pinned.sha256.1, theme),
            primitives::caption_with_icon(IconName::Warning, &pinned.no_check, theme),
        ]
        .spacing(sp.xxs);
        if let Some(weak) = &pinned.weak {
            item = item.push(primitives::caption_secondary(weak, theme));
        }
        lines = lines.push(item);
    }
    lines = lines.push(primitives::caption_with_icon(
        IconName::Lock,
        &facts.password,
        theme,
    ));
    lines = lines.push(details(
        &facts.details_title,
        facts.details_open,
        facts.details.as_ref(),
        theme,
    ));
    lines.into()
}

/// The install: what goes in, with sizes, then « Voir les détails ».
fn install_body<'a>(facts: &'a InstallFacts, theme: &HyprnuxTheme) -> Element<'a, Message> {
    let sp = theme.spacing();
    let mut lines = column![
        primitives::body(&facts.headline, theme),
        primitives::body_secondary(&facts.summary, theme),
    ]
    .spacing(sp.sm)
    .width(Length::Fill);
    for (name, detail) in &facts.lines {
        lines = lines.push(
            column![
                primitives::body(name, theme),
                primitives::caption_secondary(detail, theme),
            ]
            .spacing(sp.xxs),
        );
    }
    for note in &facts.notes {
        lines = lines.push(components::alert(
            IconName::Warning,
            note,
            AlertVariant::Warning,
            None,
            theme,
        ));
    }
    lines = lines.push(details(
        &facts.details_title,
        facts.details_open,
        facts.details.as_ref(),
        theme,
    ));
    lines.into()
}

/// The repository items the builds need: what comes in, the updates that
/// come with it, the password line and « Voir les détails ».
fn deps_body<'a>(facts: &'a DepsFacts, theme: &HyprnuxTheme) -> Element<'a, Message> {
    let sp = theme.spacing();
    let mut lines = column![
        primitives::body(&facts.headline, theme),
        primitives::body_secondary(&facts.summary, theme),
    ]
    .spacing(sp.sm)
    .width(Length::Fill);
    for (name, why) in &facts.lines {
        lines = lines.push(
            column![
                primitives::body(name, theme),
                primitives::caption_secondary(why, theme),
            ]
            .spacing(sp.xxs),
        );
    }
    for note in &facts.notes {
        lines = lines.push(primitives::caption_with_icon(IconName::Info, note, theme));
    }
    lines = lines.push(primitives::caption_with_icon(
        IconName::Lock,
        &facts.password,
        theme,
    ));
    lines = lines.push(details(
        &facts.details_title,
        facts.details_open,
        facts.details.as_ref(),
        theme,
    ));
    lines.into()
}

/// A change of version, all built: what the removal takes (the app's own
/// items, then what goes with them), what is kept and what follows, the
/// password line and « Voir les détails ».
fn remove_body<'a>(facts: &'a RemoveFacts, theme: &HyprnuxTheme) -> Element<'a, Message> {
    let sp = theme.spacing();
    let mut lines = column![
        primitives::body(&facts.headline, theme),
        primitives::body_secondary(&facts.summary, theme),
    ]
    .spacing(sp.sm)
    .width(Length::Fill);
    for (name, why) in &facts.lines {
        lines = lines.push(
            column![
                primitives::body(name, theme),
                primitives::caption_secondary(why, theme),
            ]
            .spacing(sp.xxs),
        );
    }
    for note in &facts.notes {
        lines = lines.push(primitives::caption_with_icon(IconName::Info, note, theme));
    }
    lines = lines.push(primitives::caption_with_icon(
        IconName::Lock,
        &facts.password,
        theme,
    ));
    lines = lines.push(details(
        &facts.details_title,
        facts.details_open,
        facts.details.as_ref(),
        theme,
    ));
    lines.into()
}

/// What was built, before the password: the warning, the install script's
/// line when there is one, the app and its fingerprint, « Voir les
/// détails ».
fn package_body<'a>(facts: &'a PackageFacts, theme: &HyprnuxTheme) -> Element<'a, Message> {
    let sp = theme.spacing();
    let mut lines = column![components::alert(
        IconName::Warning,
        &facts.warning,
        AlertVariant::Warning,
        None,
        theme,
    )]
    .spacing(sp.md)
    .width(Length::Fill);
    if let Some(scripts) = &facts.root_scripts {
        lines = lines.push(components::alert(
            IconName::Warning,
            scripts,
            AlertVariant::Warning,
            None,
            theme,
        ));
    }
    if let Some(needed) = &facts.needed {
        lines = lines.push(primitives::body_secondary(needed, theme));
    }
    lines = lines.push(
        column![
            primitives::body(&facts.built.0, theme),
            primitives::caption_secondary(&facts.built.1, theme),
        ]
        .spacing(sp.xxs),
    );
    lines = lines.push(components::key_value_mono(
        &facts.fingerprint.0,
        &facts.fingerprint.1,
        theme,
    ));
    lines = lines.push(details(
        &facts.details_title,
        facts.details_open,
        facts.details.as_ref(),
        theme,
    ));
    lines.into()
}
