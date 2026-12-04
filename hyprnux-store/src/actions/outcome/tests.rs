use super::*;
use crate::backend::sim::fixtures::{name, pacman_like};
use crate::backend::sim::SimCapabilities;
use crate::backend::traits::{Installer, UpdateScope};
use crate::backend::types::CancelToken;
use crate::helper::protocol::RemoveMode;
use crate::i18n::wording::{forbidden_words, is_advanced};
use crate::i18n::{french_typography, I18n};
use crate::planner::{HelperFailure, StepEnd};

fn intents() -> [Intent; 3] {
    [
        Intent::Install(vec![name("vlc")]),
        Intent::Remove(vec![name("vlc")], RemoveMode::WithOrphans),
        Intent::Update(UpdateScope::All),
    ]
}

/// Every mark set.
fn all_marks() -> Vec<Marks> {
    (0..16u8)
        .map(|bits| Marks {
            ever_critical: bits & 1 != 0,
            cancel_refused: bits & 2 != 0,
            cancel_pending: bits & 4 != 0,
            not_recorded: bits & 8 != 0,
            download_only: false,
            keyring_only: false,
        })
        .collect()
}

fn store_kinds() -> Vec<StoreErrorKind> {
    let mut kinds = vec![
        StoreErrorKind::Backend,
        StoreErrorKind::NotOffered,
        StoreErrorKind::StalePlan,
        StoreErrorKind::Refused,
        StoreErrorKind::Cancelled,
        StoreErrorKind::PasswordDismissed,
        StoreErrorKind::PlanChanged,
        StoreErrorKind::JobLost,
        StoreErrorKind::Thread,
        StoreErrorKind::NotRecorded,
    ];
    kinds.extend(HelperFailure::ALL.map(StoreErrorKind::Helper));
    kinds
}

/// Every state an action can be in.
fn all_states() -> Vec<ActionState> {
    let changed = [Changed::Nothing, Changed::Partial, Changed::Unknown];
    let plan = pacman_like(SimCapabilities::ALL)
        .plan_install(&[name("vlc")], &CancelToken::new())
        .unwrap();
    let mut states = vec![
        ActionState::Queued,
        ActionState::Planning,
        ActionState::WaitingForPassword,
        ActionState::Running { critical: false },
        ActionState::Running { critical: true },
        ActionState::Cancelling,
        ActionState::Done { problems: false },
        ActionState::Done { problems: true },
        ActionState::Failed(Failure::PlanChanged(plan)),
        ActionState::Failed(Failure::Unsettled),
    ];
    states.extend(changed.map(|changed| ActionState::Cancelled { changed }));
    states.extend(changed.map(|changed| ActionState::Failed(Failure::Lost { changed })));
    states.extend(
        store_kinds()
            .into_iter()
            .map(|kind| ActionState::Failed(Failure::Store(kind))),
    );
    states
}

/// The displays an end can come with: plain, a dismissed password, every
/// step changed something, only some did.
fn displays() -> Vec<Display> {
    let changed = StepEnd {
        changed: vec![name("vlc")],
        ..StepEnd::default()
    };
    vec![
        Display::default(),
        Display {
            password_dismissed: true,
            ..Display::default()
        },
        Display {
            ends: vec![changed.clone(), changed.clone()],
            ..Display::default()
        },
        Display {
            ends: vec![changed, StepEnd::default()],
            ..Display::default()
        },
    ]
}

/// Every end has a text in both languages, Basic's without a technical
/// word, and a state that is not over has none. A missing arm is a build
/// error already (no wildcard); this holds the texts.
#[test]
fn end_text_exhaustive() {
    let languages = [I18n::builtin_for("en"), I18n::builtin_for("fr")];
    let mut ends = 0;
    for state in all_states() {
        for marks in all_marks() {
            for intent in intents() {
                for display in displays() {
                    let text = EndText::of(&state, marks, &intent, &display);
                    assert_eq!(text.is_none(), !state.is_final(), "{state:?}");
                    let Some(text) = text else { continue };
                    ends += 1;
                    assert!(keys::ALL.contains(&text.basic), "{:?}", text.basic);
                    assert!(!is_advanced(text.basic.path()), "{:?}", text.basic);
                    assert_eq!(text.not_recorded, marks.not_recorded);
                    for i18n in &languages {
                        let words = i18n.t(text.basic);
                        assert!(!words.is_empty() && words != text.basic.path());
                        assert_eq!(forbidden_words(&words), Vec::<&str>::new(), "{words}");
                    }
                }
            }
        }
    }
    assert!(ends > 1000, "{ends}");
}

fn end(state: ActionState) -> EndText {
    end_with(state, Marks::default(), &Display::default())
}

fn end_with(state: ActionState, marks: Marks, display: &Display) -> EndText {
    EndText::of(&state, marks, &intents()[0], display).expect("an end")
}

#[test]
fn a_clean_end_says_what_was_done_by_intent() {
    let done = ActionState::Done { problems: false };
    let words: Vec<Key> = intents()
        .iter()
        .map(|intent| {
            EndText::of(&done, Marks::default(), intent, &Display::default())
                .unwrap()
                .basic
        })
        .collect();
    assert_eq!(
        words,
        [
            keys::ACTION_END_INSTALLED,
            keys::ACTION_END_REMOVED,
            keys::ACTION_END_UPDATED
        ]
    );
    assert_eq!(end(done).weight, AlertVariant::Success);
}

/// A plan of several steps that went through, where only some changed
/// something, is « Terminé en partie »; one where each did is done.
#[test]
fn only_some_steps_changing_is_a_partial_end() {
    let done = ActionState::Done { problems: false };
    let [_, _, all, some] = <[Display; 4]>::try_from(displays()).unwrap();
    let partial = end_with(done.clone(), Marks::default(), &some);
    assert_eq!(partial.basic, keys::ACTION_END_PARTIAL);
    assert_eq!(partial.weight, AlertVariant::Warning);
    let whole = end_with(done, Marks::default(), &all);
    assert_eq!(whole.basic, keys::ACTION_END_INSTALLED);
    assert_eq!(whole.weight, AlertVariant::Success);

    let lost = end(ActionState::Failed(Failure::Lost {
        changed: Changed::Partial,
    }));
    assert_eq!(lost.basic, keys::ACTION_END_PARTIAL);
}

/// A cancel that changed nothing is a choice: told plainly, never as a
/// failure.
#[test]
fn a_cancel_that_changed_nothing_is_no_failure() {
    let nothing = end(ActionState::Cancelled {
        changed: Changed::Nothing,
    });
    assert_eq!(nothing.basic, keys::ACTION_END_CANCELLED_NOTHING);
    assert_eq!(nothing.weight, AlertVariant::Info);
    assert!(!nothing.retry);
    for (changed, key) in [
        (Changed::Partial, keys::ACTION_END_CANCELLED_PARTIAL),
        (Changed::Unknown, keys::ACTION_END_CANCELLED_UNKNOWN),
    ] {
        let text = end(ActionState::Cancelled { changed });
        assert_eq!((text.basic, text.weight), (key, AlertVariant::Warning));
    }
}

#[test]
fn a_dismissed_password_is_told_apart_from_a_cancel_and_offers_retry() {
    let dismissed = Display {
        password_dismissed: true,
        ..Display::default()
    };
    let text = end_with(
        ActionState::Cancelled {
            changed: Changed::Nothing,
        },
        Marks::default(),
        &dismissed,
    );
    assert_eq!(text.basic, keys::ACTION_END_PASSWORD_DISMISSED);
    assert_eq!(text.weight, AlertVariant::Info);
    assert!(text.retry);
}

/// Retry for a refused authentication and for the keys' ends (the keys
/// are offered again on a new review).
#[test]
fn retry_only_for_auth_failed_and_the_keys() {
    for failure in HelperFailure::ALL {
        let text = end(ActionState::Failed(Failure::Store(StoreErrorKind::Helper(
            failure,
        ))));
        assert_eq!(text.basic, failure.text_key());
        assert_eq!(text.weight, AlertVariant::Danger);
        assert_eq!(
            text.retry,
            matches!(
                failure,
                HelperFailure::AuthFailed
                    | HelperFailure::KeyringNeeded
                    | HelperFailure::KeyringUpdated
                    | HelperFailure::KeyringUncertain
            ),
            "{failure:?}"
        );
    }
    // No other failure offers it: a new review is always one Install away.
    for kind in store_kinds() {
        if matches!(
            kind,
            StoreErrorKind::Helper(_) | StoreErrorKind::PasswordDismissed
        ) {
            continue;
        }
        assert!(
            !end(ActionState::Failed(Failure::Store(kind))).retry,
            "{kind:?}"
        );
    }
}

#[test]
fn a_changed_plan_offers_the_new_one_only_when_there_is_one() {
    let plan = pacman_like(SimCapabilities::ALL)
        .plan_install(&[name("vlc")], &CancelToken::new())
        .unwrap();
    let changed = end(ActionState::Failed(Failure::PlanChanged(plan)));
    assert_eq!(changed.basic, keys::ACTION_PLAN_CHANGED);
    assert!(changed.see_new_plan);
    let stale = end(ActionState::Failed(Failure::Store(
        StoreErrorKind::StalePlan,
    )));
    assert_eq!(stale.basic, keys::ACTION_PLAN_CHANGED);
    assert!(!stale.see_new_plan);
}

/// What a forced enqueue under the refusing runner ends with: the
/// review's own reason, never a failure that blames the person.
#[test]
fn refuse_runner_end_text() {
    let text = end(ActionState::Failed(Failure::Store(StoreErrorKind::Refused)));
    assert_eq!(text.basic, keys::REVIEW_BLOCKED_BASIC);
    assert_eq!(text.weight, AlertVariant::Warning);
    assert!(!text.retry && !text.see_new_plan);
}

#[test]
fn a_failure_after_the_point_of_no_return_says_part_was_done() {
    let crossed = Marks {
        ever_critical: true,
        ..Marks::default()
    };
    let lost = ActionState::Failed(Failure::Store(StoreErrorKind::JobLost));
    assert_eq!(
        end_with(lost.clone(), crossed, &Display::default()).basic,
        keys::ACTION_FAILURE_INCOMPLETE
    );
    assert_eq!(end(lost).basic, keys::ACTION_FAILURE_FAILED);
    let unsettled = end(ActionState::Failed(Failure::Lost {
        changed: Changed::Unknown,
    }));
    assert_eq!(unsettled.basic, keys::ACTION_FAILURE_UNSETTLED);
}

#[test]
fn the_problems_of_every_step_are_kept_for_advanced() {
    use crate::helper::protocol::PacnewPath;
    use crate::planner::Problems;

    let step = |hooks: Vec<u32>, pacnew: &str| StepEnd {
        problems: Some(Problems {
            hook_failures: hooks,
            pacnew: vec![PacnewPath::new(pacnew).unwrap()],
        }),
        ..StepEnd::default()
    };
    let display = Display {
        ends: vec![
            step(vec![3], "/etc/a.pacnew"),
            step(vec![5, 6], "/etc/b.pacnew"),
        ],
        ..Display::default()
    };
    let text = end_with(
        ActionState::Done { problems: true },
        Marks::default(),
        &display,
    );
    assert_eq!(text.basic, keys::ACTION_END_PROBLEMS);
    assert_eq!(text.problems.hook_failures, [3, 5, 6]);
    assert_eq!(text.problems.pacnew.len(), 2);
}

/// Every keyring end, update or install, is a plain sentence with
/// « Réessayer » and the same words in Advanced: never a command to type,
/// in English or French. Fails if an end sends the person to a terminal,
/// or loses its retry.
#[test]
fn a_keyring_end_says_it_plainly_and_offers_retry() {
    let ends = [
        (
            HelperFailure::KeyringNeeded,
            keys::ACTION_FAILURE_KEYRING_NEEDED,
        ),
        (
            HelperFailure::KeyringUpdated,
            keys::ACTION_FAILURE_KEYRING_UPDATED,
        ),
        (
            HelperFailure::KeyringUncertain,
            keys::ACTION_FAILURE_KEYRING_UNCERTAIN,
        ),
    ];
    for (failure, sentence) in ends {
        let state = ActionState::Failed(Failure::Store(StoreErrorKind::Helper(failure)));
        for intent in intents() {
            let text = EndText::of(&state, Marks::default(), &intent, &Display::default()).unwrap();
            assert_eq!(text.basic, sentence, "{failure:?} {intent:?}");
            assert!(text.retry, "{failure:?} {intent:?}");
            assert!(!text.see_new_plan);
            assert_eq!(text.detail, Some(keys::ACTION_END_DETAIL_KEYRING));
            for tag in ["en", "fr"] {
                let i18n = I18n::builtin_for(tag);
                for key in [text.basic, keys::ACTION_END_DETAIL_KEYRING] {
                    let words = i18n.t(key).to_lowercase();
                    for banned in [
                        "sudo",
                        "pacman -",
                        "pacman-key",
                        " -s",
                        " -q",
                        " --",
                        "&&",
                        "command",
                        "commande",
                        "terminal",
                    ] {
                        assert!(!words.contains(banned), "{tag}: {words} ({banned})");
                    }
                }
            }
        }
    }
}

/// A clean run's `.pacnew` files (an update's, mostly) are listed in the
/// done screen's details, with the end still a clean one. Fails if a clean
/// end drops them.
#[test]
fn a_clean_runs_pacnew_files_are_listed() {
    use crate::helper::protocol::PacnewPath;

    let display = Display {
        ends: vec![StepEnd {
            changed: vec![name("vlc")],
            pacnew: vec![PacnewPath::new("/etc/pacman.conf.pacnew").unwrap()],
            ..StepEnd::default()
        }],
        ..Display::default()
    };
    let text = EndText::of(
        &ActionState::Done { problems: false },
        Marks::default(),
        &Intent::Update(UpdateScope::All),
        &display,
    )
    .unwrap();
    assert_eq!(text.basic, keys::ACTION_END_UPDATED);
    assert!(text.problems.hook_failures.is_empty());
    assert_eq!(
        text.problems.pacnew,
        [PacnewPath::new("/etc/pacman.conf.pacnew").unwrap()]
    );
}

/// An unusable lock file and a source that is not signed each have their
/// own sentence, in both languages, none of them the words of another
/// refusal, and each adds its Advanced detail. Fails on the old mapping,
/// where the first read « your administrator does not allow this » and the
/// second « the assistant is not installed correctly ».
#[test]
fn a_lock_that_cannot_be_read_and_an_unsigned_source_say_their_own_reason() {
    let failed = |failure| ActionState::Failed(Failure::Store(StoreErrorKind::Helper(failure)));
    let locks = end(failed(HelperFailure::LocksUnusable));
    assert_eq!(locks.basic, keys::ACTION_FAILURE_LOCKS_UNUSABLE);
    assert_ne!(locks.basic, keys::ACTION_FAILURE_POLICY);
    assert_eq!(locks.detail, Some(keys::ACTION_END_DETAIL_LOCKS_UNUSABLE));
    let unsigned = end(failed(HelperFailure::UnsignedSource));
    assert_eq!(unsigned.basic, keys::ACTION_FAILURE_UNSIGNED_SOURCE);
    assert_ne!(unsigned.basic, keys::ACTION_FAILURE_UNSAFE_INSTALL);
    assert_eq!(
        unsigned.detail,
        Some(keys::ACTION_END_DETAIL_UNSIGNED_SOURCE)
    );
    for failure in HelperFailure::ALL {
        if !matches!(
            failure,
            HelperFailure::LocksUnusable
                | HelperFailure::UnsignedSource
                | HelperFailure::UnreadableOutput
                | HelperFailure::AurNotInstalled
                | HelperFailure::KeyringNeeded
                | HelperFailure::KeyringUpdated
                | HelperFailure::KeyringUncertain
        ) {
            assert_eq!(end(failed(failure)).detail, None, "{failure:?}");
        }
    }
    let (en, fr) = (I18n::builtin_for("en"), I18n::builtin_for("fr"));
    assert_eq!(
        en.t(locks.basic),
        "The administrator’s settings can’t be read: nothing was changed."
    );
    assert_eq!(
        fr.t(locks.basic),
        french_typography(
            "Les réglages de l’administrateur sont illisibles : rien n’a été modifié."
        )
    );
    assert!(en.t(unsigned.basic).contains("Unverified source"));
    assert!(fr.t(unsigned.basic).contains("Source non vérifiée"));
    for i18n in [&en, &fr] {
        for key in [locks.basic, unsigned.basic] {
            assert_eq!(forbidden_words(&i18n.t(key)), Vec::<&str>::new());
        }
    }
}

/// Output the helper could not read says so, never that a choice is
/// needed, and keeps « nothing was changed »; its Advanced detail says what
/// could not be read and points at pacman's lines. Fails on the old
/// mapping, where it read « a choice the Store cannot make ».
#[test]
fn unreadable_output_says_its_own_reason_not_a_choice() {
    let failed = |failure| ActionState::Failed(Failure::Store(StoreErrorKind::Helper(failure)));
    let unreadable = end(failed(HelperFailure::UnreadableOutput));
    assert_eq!(unreadable.basic, keys::ACTION_FAILURE_UNREADABLE_OUTPUT);
    assert_ne!(unreadable.basic, keys::ACTION_FAILURE_QUESTION);
    assert_eq!(
        unreadable.detail,
        Some(keys::ACTION_END_DETAIL_UNREADABLE_OUTPUT)
    );
    let (en, fr) = (I18n::builtin_for("en"), I18n::builtin_for("fr"));
    let basic = en.t(unreadable.basic);
    assert!(!basic.contains("choice") && basic.ends_with("Nothing was changed."));
    let basic = fr.t(unreadable.basic);
    assert!(!basic.contains("choix") && basic.ends_with("Rien n’a été modifié."));
    for i18n in [&en, &fr] {
        assert_eq!(
            forbidden_words(&i18n.t(unreadable.basic)),
            Vec::<&str>::new()
        );
        assert!(i18n.t(unreadable.detail.unwrap()).contains("pacman"));
    }
}

/// An AUR run without AUR building installed says so in simple words, not
/// as the store's own entry points missing, and its Advanced detail names
/// the one entry point it needs.
#[test]
fn missing_aur_building_says_its_own_reason() {
    let failed = |failure| ActionState::Failed(Failure::Store(StoreErrorKind::Helper(failure)));
    let aur = end(failed(HelperFailure::AurNotInstalled));
    assert_eq!(aur.basic, keys::ACTION_FAILURE_AUR_NOT_INSTALLED);
    assert_ne!(aur.basic, end(failed(HelperFailure::NotInstalled)).basic);
    assert_eq!(aur.detail, Some(keys::ACTION_END_DETAIL_AUR_NOT_INSTALLED));
    let (en, fr) = (I18n::builtin_for("en"), I18n::builtin_for("fr"));
    assert_eq!(
        en.t(aur.basic),
        "Installing community apps isn’t available. Nothing was changed."
    );
    for i18n in [&en, &fr] {
        assert_eq!(forbidden_words(&i18n.t(aur.basic)), Vec::<&str>::new());
        let detail = i18n.t(aur.detail.unwrap());
        let named = "hyprnux-store-helper-install-aur";
        assert!(detail.contains(named), "{named}: {detail}");
    }
}

/// What the end says of a Flatpak install.
#[cfg(feature = "net")]
mod flatpak {
    use super::*;
    use crate::backend::flatpak::PermissionSummary;
    use crate::planner::flatpak_runner::{Deployed, NotAsReviewed, CHANGED_SINCE_REVIEW};
    use crate::planner::StepNote;

    fn note(deployed: Deployed) -> NotAsReviewed {
        NotAsReviewed {
            reference: "app/org.mozilla.firefox/x86_64/stable".parse().unwrap(),
            reviewed: "a".repeat(64).parse().unwrap(),
            deployed,
            installation: crate::ident::FlatpakInstallation::User,
        }
    }

    fn asks_more() -> Deployed {
        Deployed::AsksForMore {
            commit: "b".repeat(64).parse().unwrap(),
            permissions: PermissionSummary {
                filesystems: vec!["home".into()],
                unrestricted_home: true,
                ..PermissionSummary::default()
            },
        }
    }

    /// The display of a Flatpak install that ended with `notes`.
    fn display_with(notes: Vec<NotAsReviewed>) -> Display {
        Display {
            ends: vec![StepEnd {
                notes: notes
                    .into_iter()
                    .map(|note| StepNote::FlatpakNotAsReviewed(Box::new(note)))
                    .collect(),
                ..StepEnd::default()
            }],
            flatpak_install: true,
            ..Display::default()
        }
    }

    fn done() -> ActionState {
        ActionState::Done { problems: false }
    }

    /// A Flatpak install that found the app changed says so, on both ways
    /// a changed plan ends; any other action keeps « This plan changed ».
    /// Fails without the display's `flatpak_install`.
    #[test]
    fn a_flatpak_install_that_changed_says_the_app_changed_since_the_review() {
        let plan = pacman_like(SimCapabilities::ALL)
            .plan_install(&[name("vlc")], &CancelToken::new())
            .unwrap();
        let changed = |plan: &crate::backend::transaction::Transaction| {
            [
                ActionState::Failed(Failure::PlanChanged(plan.clone())),
                ActionState::Failed(Failure::Store(StoreErrorKind::PlanChanged)),
                ActionState::Failed(Failure::Store(StoreErrorKind::StalePlan)),
            ]
        };
        for state in changed(&plan) {
            let flatpak = end_with(state.clone(), Marks::default(), &display_with(Vec::new()));
            assert_eq!(flatpak.basic, CHANGED_SINCE_REVIEW, "{state:?}");
            assert_eq!(flatpak.weight, AlertVariant::Info, "{state:?}");
            let other = end(state.clone());
            assert_eq!(other.basic, keys::ACTION_PLAN_CHANGED, "{state:?}");
            // What the button offers does not depend on the words.
            assert_eq!(flatpak.see_new_plan, other.see_new_plan, "{state:?}");
        }
        assert!(
            end_with(
                ActionState::Failed(Failure::PlanChanged(plan)),
                Marks::default(),
                &display_with(Vec::new())
            )
            .see_new_plan
        );
    }

    /// A version that asks for more, or that could not be read, is the
    /// end's own sentence and a warning: the app is installed, and the
    /// person is offered its removal. Fails without the notes read from the
    /// display.
    #[test]
    fn a_version_that_asks_for_more_or_was_not_read_is_a_warning_with_its_own_sentence() {
        for (deployed, sentence) in [
            (asks_more(), keys::ACTION_FLATPAK_INSTALLED_ASKS_MORE),
            (
                Deployed::Unread { commit: None },
                keys::ACTION_FLATPAK_INSTALLED_UNREAD,
            ),
        ] {
            let note = note(deployed);
            assert!(note.offers_removal());
            let text = end_with(done(), Marks::default(), &display_with(vec![note.clone()]));
            assert_eq!(text.basic, sentence);
            assert_eq!(text.weight, AlertVariant::Warning);
            assert_eq!(text.not_as_reviewed, [note]);
            assert!(!text.retry && !text.see_new_plan);
        }
    }

    /// A version that asks for nothing more leaves the end as it was (a
    /// clean « Installed »): its line is Advanced's.
    #[test]
    fn a_version_that_asks_for_nothing_more_leaves_the_end_clean() {
        let note = note(Deployed::Other("b".repeat(64).parse().unwrap()));
        assert!(!note.offers_removal());
        let text = end_with(done(), Marks::default(), &display_with(vec![note.clone()]));
        assert_eq!(text.basic, keys::ACTION_END_INSTALLED);
        assert_eq!(text.weight, AlertVariant::Success);
        assert_eq!(text.not_as_reviewed, [note]);
    }

    /// An app installed for everyone in another version, even one
    /// that asks for nothing more, is the end's own sentence and a warning,
    /// with the removal offered. Fails while a system install's other
    /// version passes for a clean « Installed ».
    #[test]
    fn another_version_installed_for_everyone_is_a_warning_with_its_own_sentence() {
        let note = NotAsReviewed {
            installation: crate::ident::FlatpakInstallation::System,
            ..note(Deployed::Other("b".repeat(64).parse().unwrap()))
        };
        assert!(note.offers_removal());
        let text = end_with(done(), Marks::default(), &display_with(vec![note.clone()]));
        assert_eq!(text.basic, keys::ACTION_FLATPAK_INSTALLED_MISMATCH);
        assert_eq!(text.weight, AlertVariant::Warning);
        assert_eq!(text.not_as_reviewed, [note]);
    }

    /// A change for everyone refused (this account, or
    /// polkit) ends with its fixed sentence, folded from the error's fixed
    /// phrase; any other refusal of the backend stays a plain failure.
    /// Fails if the refusal is shown as « failed ».
    #[test]
    fn a_change_for_everyone_refused_says_so_in_its_own_sentence() {
        use crate::backend::types::BackendError;
        use crate::planner::flatpak_runner::EVERYONE_REFUSED;
        use crate::planner::StoreError;

        let mut display = display_with(Vec::new());
        display.end(&Err(StoreError::Backend(BackendError::Refused(
            EVERYONE_REFUSED.into(),
        ))));
        assert!(display.flatpak_everyone_refused);
        let state = ActionState::Failed(Failure::Store(StoreErrorKind::Backend));
        let text = end_with(state.clone(), Marks::default(), &display);
        assert_eq!(text.basic, keys::ACTION_FLATPAK_EVERYONE_REFUSED);
        assert_eq!(text.weight, AlertVariant::Warning);

        let mut other = display_with(Vec::new());
        other.end(&Err(StoreError::Backend(BackendError::Refused(
            "flatpak ended with an error".into(),
        ))));
        assert!(!other.flatpak_everyone_refused);
        let text = end_with(state, Marks::default(), &other);
        assert_eq!(text.basic, keys::ACTION_FAILURE_FAILED);
    }

    /// An install with no note says nothing of one.
    #[test]
    fn an_install_as_reviewed_has_no_note() {
        let text = end_with(done(), Marks::default(), &display_with(Vec::new()));
        assert_eq!(text.basic, keys::ACTION_END_INSTALLED);
        assert_eq!(text.weight, AlertVariant::Success);
        assert!(text.not_as_reviewed.is_empty());
    }
}
