use hyprnux_ui::theme::HyprnuxTheme;
use iced_test::Simulator;

use super::*;
use crate::actions::tests::{vlc, Bench};
use crate::backend::sim::fixtures::name;
use crate::backend::traits::UpdateScope;
use crate::helper::protocol::RemoveMode;
use crate::i18n::french_typography;
use crate::i18n::wording::forbidden_words;
use crate::planner::action::Failure;
use crate::planner::job::Event;
use crate::planner::{HelperFailure, Progress, StoreError};

use ActionState as S;

fn install() -> Intent {
    Intent::Install(vec![name("vlc")])
}

fn panel(bench: &Bench, id: &ActionId, tag: &str, level: Level) -> Panel {
    Panel::of(
        bench.actions.get(id).unwrap(),
        &I18n::builtin_for(tag),
        level,
    )
}

fn simulate<'a>(panel: &Panel, theme: &'a HyprnuxTheme) -> Simulator<'a, Message> {
    Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(600.0, 400.0),
        view(panel, 0.0, theme),
    )
}

fn cancels(ui: Simulator<'_, Message>) -> usize {
    ui.into_messages()
        .filter(|m| matches!(m, Message::Action(ActionMsg::Cancel(_))))
        .count()
}

#[test]
fn cancel_works_until_the_point_of_no_return() {
    let none = (Marks::default(), Display::default());
    for state in [
        S::Queued,
        S::Planning,
        S::WaitingForPassword,
        S::Running { critical: false },
    ] {
        assert_eq!(
            cancel(&state, none.0, &none.1),
            Some(Cancel::Enabled),
            "{state:?}"
        );
    }
    // Past it: off, and why.
    assert_eq!(
        cancel(&S::Running { critical: true }, none.0, &none.1),
        Some(Cancel::Disabled(Some(keys::ACTION_CANCEL_TOO_LATE)))
    );
    // Under way: off, the line says so.
    assert_eq!(
        cancel(&S::Cancelling, none.0, &none.1),
        Some(Cancel::Disabled(None))
    );
    assert_eq!(cancel(&S::Done { problems: false }, none.0, &none.1), None);
}

/// A cancel refused for being too late keeps the button off after the
/// step lets go of its point of no return: the refusal is in the marks,
/// and the state alone says « running ». Fails without reading
/// `marks.cancel_refused`.
#[test]
fn a_refused_cancel_keeps_cancel_off() {
    let refused = Marks {
        cancel_refused: true,
        ..Marks::default()
    };
    let running = S::Running { critical: false };
    assert_eq!(
        cancel(&running, refused, &Display::default()),
        Some(Cancel::Disabled(Some(keys::ACTION_CANCEL_TOO_LATE)))
    );
    let pending = Marks {
        cancel_pending: true,
        ..refused
    };
    assert_eq!(
        cancel(&S::Running { critical: true }, pending, &Display::default()),
        Some(Cancel::Disabled(Some(keys::ACTION_CANCEL_PENDING)))
    );
    // A "too late" answer the display remembers does the same.
    let too_late = Display {
        too_late: true,
        ..Display::default()
    };
    assert_eq!(
        cancel(&running, Marks::default(), &too_late),
        Some(Cancel::Disabled(Some(keys::ACTION_CANCEL_TOO_LATE)))
    );
}

#[test]
fn cancel_disabled_after_cancellable_false() {
    let theme = HyprnuxTheme::new(false);
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    script.ask_password();
    bench.pump_until(&id, S::WaitingForPassword);
    script.give_password();
    bench.pump_until(&id, S::Running { critical: false });

    let mut ui = simulate(&panel(&bench, &id, "en", Level::Basic), &theme);
    ui.click("Cancel").unwrap();
    assert_eq!(cancels(ui), 1);

    // `Cancellable(false)`: the step is past its point of no return.
    script.cross_pnr();
    bench.pump_until(&id, S::Running { critical: true });
    let shown = panel(&bench, &id, "en", Level::Basic);
    assert_eq!(
        shown.status.as_deref(),
        Some("Finishing… Don’t turn off your computer.")
    );
    let mut ui = simulate(&shown, &theme);
    assert!(ui.find("Too late to cancel: finishing up").is_ok());
    let _ = ui.click("Cancel");
    assert_eq!(cancels(ui), 0);

    script.finish();
    bench.pump_to_end(&id);
}

/// A cancel that came too late applies when the step ends, and the button
/// says so.
#[test]
fn cancel_pending_text() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.reach_critical(&id, &script);
    bench.actions.cancel(&id);
    for (tag, text) in [
        ("en", "Cancelling when this step ends"),
        ("fr", "Annulation à la fin de cette étape"),
    ] {
        let shown = panel(&bench, &id, tag, Level::Basic);
        assert_eq!(shown.cancel_reason.as_deref(), Some(text));
    }
    script.finish();
    bench.pump_to_end(&id);
}

#[test]
fn the_line_puts_the_cancel_then_the_point_of_no_return_then_the_lock_first() {
    let waiting = Display {
        waiting_for_lock: true,
        phase: Some(Phase::Downloading),
        ..Display::default()
    };
    let line = |state: S, display: &Display| status(&state, display, &install());
    assert_eq!(line(S::Cancelling, &waiting), Some(keys::ACTION_CANCELLING));
    assert_eq!(
        line(S::Running { critical: true }, &waiting),
        Some(keys::ACTION_CRITICAL)
    );
    assert_eq!(
        line(S::WaitingForPassword, &waiting),
        Some(keys::ACTION_WAITING_FOR_LOCK)
    );
    assert_eq!(
        line(S::Running { critical: false }, &waiting),
        Some(keys::ACTION_WAITING_FOR_LOCK)
    );
    let plain = Display::default();
    assert_eq!(
        line(S::WaitingForPassword, &plain),
        Some(keys::ACTION_PASSWORD)
    );
    assert_eq!(line(S::Queued, &plain), Some(keys::ACTION_QUEUED));
    assert_eq!(line(S::Done { problems: false }, &plain), None);
}

#[test]
fn applying_says_what_is_applied() {
    let applying = Display {
        phase: Some(Phase::Applying),
        ..Display::default()
    };
    let running = S::Running { critical: false };
    let keys: Vec<Option<Key>> = [
        install(),
        Intent::Remove(vec![name("vlc")], RemoveMode::WithOrphans),
        Intent::Update(UpdateScope::All),
    ]
    .iter()
    .map(|intent| status(&running, &applying, intent))
    .collect();
    assert_eq!(
        keys,
        [
            Some(keys::ACTION_PHASE_APPLYING_INSTALL),
            Some(keys::ACTION_PHASE_APPLYING_REMOVE),
            Some(keys::ACTION_PHASE_APPLYING_UPDATE),
        ]
    );
}

/// Every line of an action is Basic's: no technical word, in either
/// language.
#[test]
fn the_lines_of_an_action_are_plain_words() {
    let lines = [
        keys::ACTION_QUEUED,
        keys::ACTION_PASSWORD,
        keys::ACTION_CANCELLING,
        keys::ACTION_PHASE_PREPARING,
        keys::ACTION_PHASE_DOWNLOADING,
        keys::ACTION_PHASE_APPLYING_INSTALL,
        keys::ACTION_PHASE_APPLYING_REMOVE,
        keys::ACTION_PHASE_APPLYING_UPDATE,
        keys::ACTION_PHASE_FINISHING,
        keys::ACTION_CRITICAL,
        keys::ACTION_CANCEL_TOO_LATE,
        keys::ACTION_CANCEL_PENDING,
        keys::ACTION_SEE_NEW_PLAN,
        keys::ACTION_WAITING_FOR_LOCK,
    ];
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        for key in lines {
            let text = i18n.t(key);
            assert_ne!(text, key.path());
            assert_eq!(forbidden_words(&text), Vec::<&str>::new(), "{text}");
        }
    }
}

/// A kept polkit grant shows no prompt, and the store cannot tell: the
/// waiting line only says it waits for permission.
#[test]
fn the_waiting_line_does_not_say_a_password_is_asked() {
    for (tag, text) in [
        ("en", "Waiting for permission…"),
        ("fr", "En attente de l’autorisation…"),
    ] {
        let i18n = I18n::builtin_for(tag);
        assert_eq!(i18n.t(keys::ACTION_PASSWORD), text);
    }
}

#[test]
fn the_step_and_the_output_are_advanced_only() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    script.ask_password();
    bench.pump_until(&id, S::WaitingForPassword);
    script.line("resolving");
    script.give_password();
    bench.pump_until(&id, S::Running { critical: false });
    while bench.actions.get(&id).unwrap().display.last_line.is_none() {
        bench.pump(&id);
    }
    let basic = panel(&bench, &id, "en", Level::Basic);
    assert!(basic.advanced.is_empty() && basic.last_line.is_none());
    let advanced = panel(&bench, &id, "en", Level::Advanced);
    assert_eq!(advanced.advanced, ["Step 1 of 1"]);
    assert_eq!(advanced.last_line.as_deref(), Some("resolving"));
    bench.actions.cancel(&id);
    bench.pump_to_end(&id);
}

/// A lock file the helper cannot use and a source that is not signed each
/// say so in Basic, and Advanced adds what the sentence cannot: the lock
/// files tried (and the refusal's own line), the repository named on the
/// last line. Fails on the old mapping, which read « your administrator
/// does not allow this » and « the assistant is not installed correctly ».
#[test]
fn a_lock_and_an_unsigned_source_name_their_reason_in_advanced() {
    let line = r#"{"t":"refused","code":"unsafe_install","detail":{"reason":"unsigned_repository","repo":"vendor"}}"#;
    for (failure, basic_en, basic_fr, advanced_en, advanced_fr) in [
        (
            HelperFailure::LocksUnusable,
            "The administrator’s settings can’t be read: nothing was changed.",
            "Les réglages de l’administrateur sont illisibles : rien n’a été modifié.",
            "/etc/hyprnux/store-locks.json, /usr/lib/hyprnux/store-locks.json",
            "/etc/hyprnux/store-locks.json, /usr/lib/hyprnux/store-locks.json",
        ),
        (
            HelperFailure::UnsignedSource,
            "Unverified source: the Store won’t use it. Nothing was changed.",
            "Source non vérifiée : la Boutique ne s’en sert pas. Rien n’a changé.",
            "does not require signed packages",
            "n’exige pas de paquets signés",
        ),
    ] {
        let mut bench = Bench::new();
        let (id, script) = bench.click();
        script.ask_password();
        bench.pump_until(&id, S::WaitingForPassword);
        bench.feed(&id, Event::Progress(Progress::Line(line.into())));
        bench.feed(&id, Event::Done(Err(StoreError::Helper(failure))));
        for (tag, basic, advanced) in [("en", basic_en, advanced_en), ("fr", basic_fr, advanced_fr)]
        {
            let shown = panel(&bench, &id, tag, Level::Basic);
            let basic = if tag == "fr" {
                french_typography(basic)
            } else {
                basic.to_string()
            };
            assert_eq!(shown.end.as_ref().unwrap().text, basic);
            assert!(shown.advanced.is_empty() && shown.last_line.is_none());
            let shown = panel(&bench, &id, tag, Level::Advanced);
            assert!(
                shown.advanced.iter().any(|text| text.contains(advanced)),
                "{failure:?} {tag}: {:?}",
                shown.advanced
            );
            // The refusal's own line names the repository.
            assert!(shown.last_line.as_deref().unwrap().contains("vendor"));
        }
    }
}

#[test]
fn the_end_offers_retry_only_where_it_is_worth_it() {
    let theme = HyprnuxTheme::new(false);
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    script.ask_password();
    bench.pump_until(&id, S::WaitingForPassword);
    // The helper's refused authentication, as the pacman runner ends.
    bench.feed(
        &id,
        Event::Done(Err(StoreError::Helper(HelperFailure::AuthFailed))),
    );
    let shown = panel(&bench, &id, "en", Level::Basic);
    let end = shown.end.as_ref().expect("over");
    assert_eq!(end.text, "Authentication did not succeed.");
    assert_eq!(end.retry.as_deref(), Some("Try again"));
    assert!(shown.cancel.is_none() && shown.status.is_none());
    let mut ui = simulate(&shown, &theme);
    ui.click("Try again").unwrap();
    assert!(ui
        .into_messages()
        .any(|m| matches!(m, Message::Action(ActionMsg::Retry(retried)) if retried == id)));

    let (other, script) = bench.click();
    script.ask_password();
    bench.pump_until(&other, S::WaitingForPassword);
    bench.feed(
        &other,
        Event::Done(Err(StoreError::Helper(HelperFailure::Busy))),
    );
    assert!(panel(&bench, &other, "en", Level::Basic)
        .end
        .unwrap()
        .retry
        .is_none());
}

/// A plan that changed in the queue is never run: the end offers to see
/// the new one, and only a click opens it.
#[test]
fn plan_changed_offers_the_new_plan() {
    let theme = HyprnuxTheme::new(false);
    let mut bench = Bench::new();
    let (id, _script) = bench.click();
    assert_eq!(bench.state(&id), S::Planning);
    let plan = crate::backend::traits::Installer::plan_install(
        bench.backend.as_ref(),
        &[name("vlc")],
        &crate::backend::types::CancelToken::new(),
    )
    .unwrap();
    bench.feed(
        &id,
        Event::Done(Err(StoreError::PlanChanged(Box::new(plan)))),
    );
    assert!(matches!(
        bench.state(&id),
        S::Failed(Failure::PlanChanged(_))
    ));
    let shown = panel(&bench, &id, "fr", Level::Basic);
    let end = shown.end.as_ref().unwrap();
    assert_eq!(end.text, "Ce plan a changé depuis que vous l’avez vu");
    assert_eq!(end.see_new_plan.as_deref(), Some("Voir le nouveau plan"));
    let mut ui = simulate(&shown, &theme);
    ui.click("Voir le nouveau plan").unwrap();
    assert!(ui
        .into_messages()
        .any(|m| matches!(m, Message::Action(ActionMsg::SeeNewPlan(seen)) if seen == id)));
}

#[test]
fn the_buttons_of_the_app_follow_its_last_action() {
    let snapshot = crate::ui::test_snapshot("en");
    let i18n = I18n::builtin_for("en");
    let item = snapshot
        .items
        .iter()
        .find(|item| item.card == Card::Install && !item.kind.is_system())
        .expect("an app to install");
    let mut bench = Bench::new();
    assert_eq!(overlay(&bench.actions, item, &i18n), None);

    let (id, script) = bench.click_for(item.id.clone());
    assert!(matches!(
        overlay(&bench.actions, item, &i18n),
        Some(Overlay::Working { progress: None, .. })
    ));
    bench.reach_critical(&id, &script);
    script.finish();
    bench.pump_to_end(&id);
    assert_eq!(
        overlay(&bench.actions, item, &i18n),
        Some(Overlay::Installed("Installed".into()))
    );
    // Another app's buttons never show it.
    assert!(bench.actions.of_item(&vlc()).is_none());
    bench.actions.dismiss(&id);
    assert_eq!(overlay(&bench.actions, item, &i18n), None);

    // A cancelled install gives the button back. A sim of its own: in this
    // one VLC is installed now, and its plan would have nothing to do.
    let mut bench = Bench::new();
    let (cancelled, _script) = bench.click_for(item.id.clone());
    bench.actions.cancel(&cancelled);
    bench.pump_to_end(&cancelled);
    assert_eq!(
        bench.state(&cancelled),
        S::Cancelled {
            changed: crate::planner::action::Changed::Nothing
        }
    );
    assert_eq!(overlay(&bench.actions, item, &i18n), None);
}

#[test]
fn the_progress_of_the_bytes_fills_the_ring() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.feed(
        &id,
        Event::Progress(Progress::Bytes {
            done: 1,
            total: Some(4),
        }),
    );
    assert_eq!(panel(&bench, &id, "en", Level::Basic).fraction, Some(0.25));
    bench.actions.cancel(&id);
    bench.pump_to_end(&id);
    drop(script);
}

/// The end of a Flatpak install, from the action's reports to
/// the panel's words and buttons.
#[cfg(feature = "net")]
mod flatpak {
    use super::*;
    use crate::actions::Origin;
    use crate::backend::flatpak::PermissionSummary;
    use crate::backend::transaction::flatpak_plan_for_tests;
    use crate::planner::engine::Ended;
    use crate::planner::flatpak_runner::{Deployed, NotAsReviewed, CHANGED_SINCE_REVIEW};
    use crate::planner::{StepEnd, StepNote};

    fn commit(digit: char) -> crate::ident::Sha256Hex {
        digit.to_string().repeat(64).parse().unwrap()
    }

    fn note(deployed: Deployed) -> NotAsReviewed {
        NotAsReviewed {
            reference: "app/org.mozilla.firefox/x86_64/stable".parse().unwrap(),
            reviewed: commit('a'),
            deployed,
            installation: crate::ident::FlatpakInstallation::User,
        }
    }

    fn asks_more() -> Deployed {
        Deployed::AsksForMore {
            commit: commit('b'),
            permissions: PermissionSummary {
                network: true,
                filesystems: vec!["home".into()],
                unrestricted_home: true,
                ..PermissionSummary::default()
            },
        }
    }

    /// An install the person confirmed, past its point of no return.
    fn running() -> (Bench, ActionId) {
        let mut bench = Bench::new();
        let (id, _script) = bench.click_flatpak();
        bench.feed(&id, Event::Progress(Progress::Step { done: 0, total: 1 }));
        bench.feed(&id, Event::Progress(Progress::Cancellable(false)));
        assert_eq!(bench.state(&id), S::Running { critical: true });
        (bench, id)
    }

    /// An install that ended well with `note` from its step.
    fn installed_with(note: NotAsReviewed) -> (Bench, ActionId) {
        let (mut bench, id) = running();
        bench.feed(
            &id,
            Event::Done(Ok(Ended {
                problems: false,
                steps: vec![StepEnd {
                    notes: vec![StepNote::FlatpakNotAsReviewed(Box::new(note))],
                    ..StepEnd::default()
                }],
            })),
        );
        assert_eq!(bench.state(&id), S::Done { problems: false });
        (bench, id)
    }

    /// A version that asks for more: the sentence says so, its permissions
    /// are listed, and « Retirer » opens the usual removal review of that
    /// app, from the remote the plan installed it from. Both commits stay
    /// in Advanced. Fails without the note reaching the panel.
    #[test]
    fn a_version_that_asks_for_more_lists_what_it_reaches_and_offers_the_removal() {
        let theme = HyprnuxTheme::new(false);
        let (bench, id) = installed_with(note(asks_more()));
        let basic = panel(&bench, &id, "en", Level::Basic);
        let end = basic.end.as_ref().expect("over");
        assert_eq!(
            end.text,
            "Installed, but newer than the reviewed version. It asks for more:"
        );
        assert_eq!(end.weight, AlertVariant::Warning);
        assert!(!end.flatpak.permissions.is_empty());
        let offer = end.flatpak.remove.as_ref().expect("a removal is offered");
        assert_eq!(offer.label, "Remove");
        assert_eq!(
            offer.intent,
            Intent::Remove(vec![name("org.mozilla.firefox")], RemoveMode::WithOrphans)
        );
        assert_eq!(offer.origin, Origin::Item(vlc()));
        assert_eq!(offer.remote.as_str(), "flathub");
        // Basic has no commit.
        assert!(basic.advanced.is_empty());

        let mut ui = simulate(&basic, &theme);
        ui.click("Remove").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert!(
            messages.iter().any(|message| matches!(
                message,
                Message::Action(ActionMsg::ReviewFlatpak(
                    Intent::Remove(names, _),
                    origin,
                    remote,
                    crate::ident::FlatpakInstallation::User,
                ))
                    if names == &vec![name("org.mozilla.firefox")]
                        && *origin == Origin::Item(vlc())
                        && remote.as_str() == "flathub"
            )),
            "{messages:?}"
        );
        // The press only asks for a review: nothing else was sent.
        assert_eq!(messages.len(), 1);

        let advanced = panel(&bench, &id, "en", Level::Advanced);
        let commits = format!(
            "Reviewed version: {}. Installed version: {}.",
            commit('a'),
            commit('b')
        );
        assert!(
            advanced.advanced.contains(&commits),
            "{:?}",
            advanced.advanced
        );
    }

    /// A version that could not be read: its sentence, the removal, and in
    /// Advanced a dash where the installed commit is not known.
    #[test]
    fn a_version_that_could_not_be_read_offers_the_removal() {
        let (bench, id) = installed_with(note(Deployed::Unread { commit: None }));
        let basic = panel(&bench, &id, "en", Level::Basic);
        let end = basic.end.as_ref().unwrap();
        assert_eq!(
            end.text,
            "Installed. The installed version could not be read."
        );
        assert_eq!(end.weight, AlertVariant::Warning);
        assert!(end.flatpak.permissions.is_empty());
        assert!(end.flatpak.remove.is_some());
        let advanced = panel(&bench, &id, "en", Level::Advanced);
        assert!(
            advanced
                .advanced
                .iter()
                .any(|line| line.ends_with("Installed version: -.")),
            "{:?}",
            advanced.advanced
        );
    }

    /// A version that asks for nothing more is a clean end: no button, and
    /// its line is Advanced's alone. Fails if Basic shows it, or offers the
    /// removal.
    #[test]
    fn a_version_that_asks_for_nothing_more_is_said_in_advanced_only() {
        let (bench, id) = installed_with(note(Deployed::Other(commit('b'))));
        let basic = panel(&bench, &id, "en", Level::Basic);
        let end = basic.end.as_ref().unwrap();
        assert_eq!(end.text, "Installed");
        assert_eq!(end.weight, AlertVariant::Success);
        assert!(end.flatpak.permissions.is_empty() && end.flatpak.remove.is_none());
        assert!(basic.advanced.is_empty());
        let advanced = panel(&bench, &id, "en", Level::Advanced);
        assert!(advanced.advanced.contains(
            &"Installed in a newer version than the one you reviewed. It asks for nothing more."
                .to_string()
        ));
        assert!(advanced
            .advanced
            .iter()
            .any(|line| line.contains(&commit('b').to_hex())));
    }

    /// An install for everyone that deployed another version:
    /// « Retirer » asks the removal from everyone's apps, where the plan
    /// installed it, even when it asks for nothing more; the person's own
    /// install still asks it from the person's. Fails if the offer forgets
    /// the installation, or reads the scope off the wrong run.
    #[test]
    fn the_removal_offered_for_everyone_is_from_everyones_apps() {
        use crate::backend::transaction::flatpak_everyone_plan_for_tests;
        use crate::ident::FlatpakInstallation;

        let firefox = Intent::Install(vec![name("org.mozilla.firefox")]);
        let done = ActionState::Done { problems: false };
        let mut end =
            EndText::of(&done, Marks::default(), &firefox, &Display::default()).expect("over");
        end.not_as_reviewed = vec![NotAsReviewed {
            installation: FlatpakInstallation::System,
            ..note(Deployed::Other(commit('b')))
        }];
        let i18n = I18n::builtin_for("en");
        let origin = Origin::Item(vlc());
        let everyone = flatpak_everyone_plan_for_tests(None);
        let shown = super::super::flatpak::shown(&end, Some(&everyone), Some(&origin), &i18n);
        let offer = shown.remove.expect("a removal is offered");
        assert_eq!(offer.installation, FlatpakInstallation::System);
        assert_eq!(offer.remote.as_str(), "flathub");
        assert!(
            matches!(
                offer.press(),
                Message::Action(ActionMsg::ReviewFlatpak(
                    Intent::Remove(..),
                    _,
                    _,
                    FlatpakInstallation::System,
                ))
            ),
            "{offer:?}"
        );

        end.not_as_reviewed = vec![note(asks_more())];
        let mine = flatpak_plan_for_tests(None, false);
        let shown = super::super::flatpak::shown(&end, Some(&mine), Some(&origin), &i18n);
        let offer = shown.remove.expect("a removal is offered");
        assert_eq!(offer.installation, FlatpakInstallation::User);
    }

    /// An install found changed while it was running (before or after the
    /// download crossed its point of no return) ends as a plan to review,
    /// and says the app changed since the review, not « This plan changed ».
    /// Fails if the table refuses the change while running, or the end
    /// keeps the generic words.
    #[test]
    fn an_install_found_changed_says_the_app_changed_and_offers_the_new_plan() {
        let theme = HyprnuxTheme::new(false);
        for crossed in [false, true] {
            let (mut bench, id) = if crossed {
                running()
            } else {
                let mut bench = Bench::new();
                let (id, _script) = bench.click_flatpak();
                bench.feed(&id, Event::Progress(Progress::Step { done: 0, total: 1 }));
                (bench, id)
            };
            let fresh = flatpak_plan_for_tests(None, false);
            bench.feed(
                &id,
                Event::Done(Err(StoreError::PlanChanged(Box::new(fresh)))),
            );
            assert!(
                matches!(bench.state(&id), S::Failed(Failure::PlanChanged(_))),
                "crossed: {crossed}: {:?}",
                bench.state(&id)
            );
            let shown = panel(&bench, &id, "en", Level::Basic);
            let end = shown.end.as_ref().unwrap();
            assert_eq!(
                end.text,
                I18n::builtin_for("en").t(CHANGED_SINCE_REVIEW),
                "crossed: {crossed}"
            );
            assert_eq!(
                end.text,
                "The app changed since you reviewed it. Review it again."
            );
            assert_eq!(end.weight, AlertVariant::Info);
            assert_eq!(end.see_new_plan.as_deref(), Some("See the new plan"));
            assert!(end.flatpak.remove.is_none());
            let mut ui = simulate(&shown, &theme);
            ui.click("See the new plan").unwrap();
            assert!(ui
                .into_messages()
                .any(|m| matches!(m, Message::Action(ActionMsg::SeeNewPlan(seen)) if seen == id)));
        }
    }
}

/// Up to a root run that waits on the person's answer to a keyring offer,
/// as the pacman runner reports it.
fn offered(bench: &mut Bench, ask: AskId) -> ActionId {
    let (id, script) = bench.click();
    script.ask_password();
    bench.pump_until(&id, S::WaitingForPassword);
    script.give_password();
    bench.pump_until(&id, S::Running { critical: false });
    bench.feed(
        &id,
        Event::Progress(Progress::KeyringOffer { ask, repair: false }),
    );
    id
}

/// What a text about the keys must never hold: a command, or a word that
/// sends the person to one.
fn assert_no_command(text: &str) {
    let lower = text.to_lowercase();
    for banned in [
        "sudo",
        "pacman -",
        "pacman-key",
        " -s",
        " -q",
        " -u",
        " --",
        "&&",
        "/usr/",
        "command",
        "commande",
        "terminal",
    ] {
        assert!(!lower.contains(banned), "`{banned}` in: {text}");
    }
}

/// Every text a panel shows, in order.
fn texts(panel: &Panel) -> Vec<String> {
    let mut texts = Vec::new();
    texts.extend(panel.status.clone());
    texts.extend(panel.cancel_reason.clone());
    if let Some(keyring) = &panel.keyring {
        texts.extend([keyring.button.clone(), keyring.hint.clone()]);
    }
    if let Some(end) = &panel.end {
        texts.push(end.text.clone());
        texts.extend(end.retry.clone());
        texts.extend(end.see_new_plan.clone());
    }
    texts.extend(panel.advanced.iter().cloned());
    texts.extend(panel.last_line.clone());
    texts
}

/// The offer shows one button, « Mettre à jour les clés », a few words
/// under it and Cancel beside it; the click's message carries the question
/// shown. Advanced says in words what the store does, never a command.
/// Fails if the offer shows no button, or if its message answers another
/// question.
#[test]
fn the_keyring_offer_shows_one_button_that_answers_it() {
    let theme = HyprnuxTheme::new(false);
    let mut bench = Bench::new();
    let ask = AskId(5);
    let id = offered(&mut bench, ask);
    let shown = panel(&bench, &id, "en", Level::Basic);
    assert_eq!(
        shown.keyring,
        Some(KeyringAsk {
            ask,
            button: "Update keys".into(),
            hint: "Arch’s keys, checked by the system.".into(),
        })
    );
    assert_eq!(
        shown.status.as_deref(),
        Some("The keys that verify your software need updating first")
    );
    let mut ui = simulate(&shown, &theme);
    ui.click("Update keys").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(messages.iter().any(|m| matches!(
        m,
        Message::Action(ActionMsg::UpdateKeys(answered, asked))
            if *answered == id && *asked == ask
    )));
    let mut ui = simulate(&shown, &theme);
    ui.click("Cancel").unwrap();
    assert_eq!(cancels(ui), 1);
    let fr = panel(&bench, &id, "fr", Level::Basic);
    let keyring = fr.keyring.as_ref().unwrap();
    assert_eq!(keyring.button, "Mettre à jour les clés");
    assert_eq!(keyring.hint, "Les clés d’Arch, vérifiées par le système.");
    for tag in ["en", "fr"] {
        let basic = panel(&bench, &id, tag, Level::Basic);
        for text in texts(&basic) {
            assert_eq!(forbidden_words(&text), Vec::<&str>::new(), "{text}");
        }
        let advanced = panel(&bench, &id, tag, Level::Advanced);
        assert_eq!(
            advanced.advanced[0],
            I18n::builtin_for(tag).t(keys::PLAN_KEYRING_CONSENT_DETAIL)
        );
        for text in texts(&advanced) {
            assert_no_command(&text);
        }
    }
    // Past a point of no return, or cancelling, the question is gone.
    bench.feed(&id, Event::Progress(Progress::Cancellable(false)));
    assert_eq!(panel(&bench, &id, "en", Level::Basic).keyring, None);
}

/// Without an offer there is no button; a cancel hides it.
#[test]
fn the_keys_button_shows_only_while_the_offer_waits() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    script.ask_password();
    bench.pump_until(&id, S::WaitingForPassword);
    script.give_password();
    bench.pump_until(&id, S::Running { critical: false });
    assert_eq!(panel(&bench, &id, "en", Level::Basic).keyring, None);
    bench.feed(
        &id,
        Event::Progress(Progress::KeyringOffer {
            ask: AskId(3),
            repair: false,
        }),
    );
    assert!(panel(&bench, &id, "en", Level::Basic).keyring.is_some());
    bench.actions.cancel(&id);
    assert_eq!(panel(&bench, &id, "en", Level::Basic).keyring, None);
    bench.pump_to_end(&id);
}

/// Each keyring end, in both languages and both levels: its plain sentence
/// and « Réessayer », and no command anywhere (no `sudo`, no pacman
/// command or flag, no « commande », no terminal). Fails on the old ends,
/// which put the commands to type in Advanced.
#[test]
fn a_keyring_end_shows_its_sentence_and_retry_and_no_command() {
    let theme = HyprnuxTheme::new(false);
    let ends = [
        (
            HelperFailure::KeyringNeeded,
            "The security keys couldn’t be updated. Nothing was changed.",
            "Les clés de sécurité n’ont pas été actualisées. Rien n’a été modifié.",
        ),
        (
            HelperFailure::KeyringUpdated,
            "The security keys were updated, but the operation stopped there.",
            "Les clés de sécurité sont à jour, mais l’opération s’est arrêtée.",
        ),
        (
            HelperFailure::KeyringUncertain,
            "The security keys may have been updated. The operation stopped.",
            "Les clés de sécurité sont peut-être à jour. L’opération s’est arrêtée.",
        ),
    ];
    for (failure, english, french) in ends {
        let mut bench = Bench::new();
        let id = offered(&mut bench, AskId(1));
        bench.feed(&id, Event::Done(Err(StoreError::Helper(failure))));
        for (tag, sentence, retry) in [("en", english, "Try again"), ("fr", french, "Réessayer")] {
            for level in [Level::Basic, Level::Advanced] {
                let shown = panel(&bench, &id, tag, level);
                let end = shown.end.as_ref().expect("over");
                assert_eq!(end.text, french_typography(sentence), "{failure:?} {tag}");
                assert_eq!(end.retry.as_deref(), Some(retry));
                assert_eq!(shown.keyring, None);
                for text in texts(&shown) {
                    assert_no_command(&text);
                    if level == Level::Basic {
                        assert_eq!(forbidden_words(&text), Vec::<&str>::new(), "{text}");
                    }
                }
                if level == Level::Advanced {
                    assert!(
                        shown
                            .advanced
                            .contains(&I18n::builtin_for(tag).t(keys::ACTION_END_DETAIL_KEYRING)),
                        "{:?}",
                        shown.advanced
                    );
                }
            }
            let shown = panel(&bench, &id, tag, Level::Basic);
            let mut ui = simulate(&shown, &theme);
            ui.click(retry).unwrap();
            assert!(ui
                .into_messages()
                .any(|m| matches!(m, Message::Action(ActionMsg::Retry(retried)) if retried == id)));
        }
    }
}

/// Key files that failed the repair's checks (`keyring_files`), in both
/// languages and both levels: its own short sentence, no Retry (the files
/// would fail again), no keys button and no command anywhere.
#[test]
fn changed_key_files_say_so_in_words_only() {
    let mut bench = Bench::new();
    let id = offered(&mut bench, AskId(1));
    bench.feed(
        &id,
        Event::Done(Err(StoreError::Helper(HelperFailure::KeyringFiles))),
    );
    for (tag, sentence) in [
        (
            "en",
            "The system’s key files were changed. Nothing was changed.",
        ),
        (
            "fr",
            "Les fichiers de clés du système ont été modifiés. Rien n’a changé.",
        ),
    ] {
        assert_eq!(
            I18n::builtin_for(tag).t(keys::ACTION_FAILURE_KEYRING_FILES),
            french_typography(sentence)
        );
        for level in [Level::Basic, Level::Advanced] {
            let shown = panel(&bench, &id, tag, level);
            let end = shown.end.as_ref().expect("over");
            assert_eq!(end.text, french_typography(sentence), "{tag} {level:?}");
            assert_eq!(end.retry, None, "{tag} {level:?}");
            assert_eq!(shown.keyring, None);
            for text in texts(&shown) {
                assert_no_command(&text);
                if level == Level::Basic {
                    assert_eq!(forbidden_words(&text), Vec::<&str>::new(), "{text}");
                }
            }
        }
    }
}
