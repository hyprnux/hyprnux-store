//! The queue's words: every end is said in both languages, Basic names no
//! package, repository or tool, and an end lists what was and was not
//! updated.

use super::*;

fn i18n(lang: &str) -> I18n {
    I18n::builtin_for(lang)
}

fn app(name: &str, label: &str) -> QueueApp {
    QueueApp {
        name: name.parse().unwrap(),
        label: label.into(),
        caution: None,
        local_base: None,
        install_date: None,
    }
}

fn queue(scope: Scope, stage: Stage, waiting: &[QueueApp]) -> Queue {
    Queue {
        scope,
        stage,
        waiting: waiting.iter().cloned().collect(),
        total: waiting.len(),
        updated: Vec::new(),
        stop_asked: false,
        excluded: Vec::new(),
    }
}

#[test]
fn no_end_is_silent() {
    for lang in ["fr", "en"] {
        let i18n = i18n(lang);
        for kind in EndKind::ALL {
            let text = QueueEnd::at_start(kind, Some("Zqx Paint".into())).text(&i18n);
            assert!(!text.trim().is_empty(), "{lang} {kind:?}");
            assert!(!text.contains("store.updates"), "{lang} {kind:?}: {text}");
            assert!(!text.contains("{{"), "{lang} {kind:?}: {text}");
        }
    }
}

#[test]
fn the_basic_words_name_no_package_repository_or_tool() {
    let basic = [
        keys::UPDATES_WITH_SYSTEM,
        keys::UPDATES_GROUP_COMMUNITY,
        keys::UPDATES_COMMUNITY_ALL,
        keys::UPDATES_COMMUNITY_ONE,
        keys::UPDATES_COMMUNITY_SYSTEM_FIRST,
        keys::UPDATES_COMMUNITY_ELSEWHERE,
        keys::UPDATES_COMMUNITY_SKIPPED,
        keys::UPDATES_COMMUNITY_WHY_OTHER_RECIPE,
        keys::UPDATES_COMMUNITY_WHY_RECREATED,
        keys::UPDATES_COMMUNITY_WHY_UNKNOWN,
        keys::UPDATES_COMMUNITY_WHY_SYNC_REPO,
        keys::UPDATES_COMMUNITY_POINTER,
        keys::UPDATES_LEFT_OUT_ONLY,
        keys::UPDATES_LEFT_OUT_COMMUNITY,
        keys::UPDATES_QUEUE_NOTE,
        keys::UPDATES_QUEUE_NOTE_COMMUNITY,
        keys::UPDATES_QUEUE_NOTE_COMMUNITY_ELSEWHERE,
        keys::UPDATES_QUEUE_END_KEPT,
        keys::UPDATES_QUEUE_END_EXCLUDED,
        keys::AUR_FLOW_ELSEWHERE,
        keys::AUR_FLOW_RECREATED,
        keys::AUR_FLOW_FAILED_NOT_ELIGIBLE,
        keys::AUR_FLOW_FAILED_SYNC_REPO,
        keys::UPDATES_QUEUE_SYSTEM,
        keys::UPDATES_QUEUE_READING,
        keys::UPDATES_QUEUE_APP,
        keys::UPDATES_QUEUE_STOP,
        keys::UPDATES_QUEUE_END_UPDATED,
        keys::UPDATES_QUEUE_END_NOT_UPDATED,
        keys::UPDATES_QUEUE_END_THE_SYSTEM,
    ]
    .into_iter()
    .chain(EndKind::ALL.map(EndKind::key));
    let forbidden = [
        "aur",
        "paquet",
        "dépôt",
        "terminal",
        "package",
        "repositor",
        "pacman",
        "shell",
    ];
    // Without a count, `t()` reads only the plain key: a plural key gave its
    // own path, which holds no forbidden word, so the check passed on
    // nothing. Each key is read plain and in the forms of 1 and 2, and a
    // text that is its own key path (a missing key) fails.
    for key in basic {
        for lang in ["fr", "en"] {
            let i18n = i18n(lang);
            let texts = [
                ("plain", i18n.t(key), false),
                ("1", i18n.t_count(key, 1), true),
                ("2", i18n.t_count(key, 2), true),
            ];
            for (form, text, must_be_said) in texts {
                assert!(
                    !(must_be_said && text == key.path()),
                    "{lang} {key:?} ({form}): no text, only its path"
                );
                let text = text.to_lowercase();
                for word in forbidden {
                    assert!(!text.contains(word), "{lang} {key:?} ({form}): {text}");
                }
            }
        }
    }
}

/// Under a button the warning is a few words, and it stays: the apps are
/// not checked. How each is reviewed and its password asked is said in the
/// review of each app, not here.
#[test]
fn the_note_says_the_apps_are_not_checked() {
    let fr = i18n("fr");
    let en = i18n("en");
    for key in [
        keys::UPDATES_QUEUE_NOTE,
        keys::UPDATES_QUEUE_NOTE_COMMUNITY,
        keys::UPDATES_QUEUE_NOTE_COMMUNITY_ELSEWHERE,
    ] {
        let text = fr.t(key);
        assert!(text.contains("non vérifiées"), "{text}");
        let text = en.t(key);
        assert!(text.contains("not checked"), "{text}");
    }
    // The group's note says Hyprnux does not check them, as « Tout »'s
    // queue does where it names the apps.
    assert!(fr
        .t(keys::UPDATES_QUEUE_NOTE_COMMUNITY)
        .contains("non vérifiées par Hyprnux"));
    assert!(en
        .t(keys::UPDATES_QUEUE_NOTE_COMMUNITY)
        .contains("not checked by Hyprnux"));
}

#[test]
fn the_status_counts_the_app_under_way() {
    let paint = app("zqxpaint", "Zqx Paint");
    let mut shown = queue(
        Scope::Everything,
        Stage::App {
            app: paint.clone(),
            item: DocIdFor::item("zqxpaint"),
            action: None,
        },
        &[app("zqxtool", "Zqx Tool")],
    );
    shown.total = 2;
    let en = i18n("en");
    assert_eq!(shown.status(&en), "Updating Zqx Paint (1 of 2)…");
    shown.updated.push(Updated::System);
    shown.updated.push(Updated::App("Zqx Edit".into()));
    assert_eq!(shown.status(&en), "Updating Zqx Paint (2 of 2)…");
    shown.stage = Stage::AwaitList { behind: None };
    assert_eq!(shown.status(&en), en.t(keys::UPDATES_QUEUE_READING));
    // While the kept password is revoked around a row, the status names
    // that row.
    shown.stage = Stage::Revoking {
        app: paint.clone(),
        when: Revoke::Before,
        ticket: 1,
    };
    assert_eq!(shown.status(&en), "Updating Zqx Paint (2 of 2)…");
    shown.stage = Stage::Revoking {
        app: paint.clone(),
        when: Revoke::After(RowEnd::Done),
        ticket: 2,
    };
    assert_eq!(shown.status(&en), "Updating Zqx Paint (1 of 2)…");
    assert_eq!(shown.action(), None);
    assert_eq!(shown.app_item(), None);
}

#[test]
fn an_end_keeps_what_the_group_left_out_and_a_password_still_kept() {
    let mut ended = queue(Scope::Community, Stage::AwaitList { behind: None }, &[]);
    ended.excluded = vec!["Zqx Tool".into()];
    let end = ended.end(EndKind::Finished, None, true);
    assert_eq!(end.excluded, ["Zqx Tool"]);
    assert!(end.password_kept);
    let start = QueueEnd::at_start(EndKind::PasswordKept, Some("Zqx Paint".into()));
    assert!(start.excluded.is_empty() && !start.password_kept);
}

/// The end of the group's queue says the rows it left to their lines and,
/// when a revoke after a row failed, that the password may still be kept;
/// a revoke that failed before a row has its
/// own words, never « could not be prepared ».
#[test]
fn an_end_says_the_rows_left_to_their_lines_and_a_password_still_kept() {
    let en = i18n("en");
    let fr = i18n("fr");
    let mut ended = queue(
        Scope::Community,
        Stage::AwaitList { behind: None },
        &[app("zqxtool", "Zqx Tool")],
    );
    ended.updated = vec![Updated::App("Zqx Edit".into())];
    ended.excluded = vec!["Zqx View".into(), "Zqx Draw".into()];
    let end = ended.end(
        EndKind::PasswordKept,
        Some(&app("zqxpaint", "Zqx Paint")),
        true,
    );
    assert_eq!(
        end.text(&en),
        "Your password couldn’t be asked again for Zqx Paint: the update stopped. \
         Updated: Zqx Edit. Not updated: Zqx Paint, Zqx Tool. \
         Left out, to update on their own line: Zqx View, Zqx Draw. \
         Your password may still be kept for a few minutes."
    );
    assert_eq!(
        end.text(&fr),
        "Mot de passe impossible à redemander pour Zqx Paint\u{a0}: mise à jour arrêtée. \
         Mis à jour\u{a0}: Zqx Edit. Pas mis à jour\u{a0}: Zqx Paint, Zqx Tool. \
         Laissées de côté, à mettre à jour sur leur ligne\u{a0}: Zqx View, Zqx Draw. \
         Votre mot de passe peut encore être gardé quelques minutes."
    );
    assert_ne!(
        EndKind::PasswordKept.key(),
        EndKind::AppNotOpened.key(),
        "its own sentence"
    );
    // Nothing kept, nothing excluded: neither sentence.
    let plain = queue(Scope::Community, Stage::AwaitList { behind: None }, &[])
        .end(EndKind::Finished, None, false)
        .text(&en);
    assert_eq!(plain, "Update finished.");
    // A finished queue whose last revoke failed still says it.
    let kept = queue(Scope::Community, Stage::AwaitList { behind: None }, &[])
        .end(EndKind::Finished, None, true)
        .text(&en);
    assert_eq!(
        kept,
        "Update finished. Your password may still be kept for a few minutes."
    );
}

/// One app left to its line is « laissée de côté, sur sa ligne » and
/// « left out, on its own line »; several are « laissées de côté, sur leur
/// ligne » and « left out, on their own line »: the sentence agrees with
/// how many there are, in both languages, and names no package, repository
/// or tool.
#[test]
fn the_rows_left_out_are_said_in_the_singular_for_one_and_the_plural_for_several() {
    let finished = |lang: &str, left: &[&str]| {
        let mut end = QueueEnd::at_start(EndKind::Finished, None);
        end.excluded = left.iter().map(|label| (*label).to_string()).collect();
        end.text(&i18n(lang))
    };
    assert_eq!(
        finished("en", &["Zqx View"]),
        "Update finished. Left out, to update on its own line: Zqx View."
    );
    assert_eq!(
        finished("en", &["Zqx View", "Zqx Draw"]),
        "Update finished. Left out, to update on their own line: Zqx View, Zqx Draw."
    );
    assert_eq!(
        finished("fr", &["Zqx View"]),
        "Mise à jour terminée. Laissée de côté, à mettre à jour sur sa ligne\u{a0}: Zqx View."
    );
    assert_eq!(
        finished("fr", &["Zqx View", "Zqx Draw"]),
        "Mise à jour terminée. Laissées de côté, à mettre à jour sur leur ligne\u{a0}: Zqx View, Zqx Draw."
    );
    for lang in ["fr", "en"] {
        for count in [1, 2, 3] {
            let left = ["Zqx View", "Zqx Draw", "Zqx Edit"];
            let text = finished(lang, &left[..count]).to_lowercase();
            for word in [
                "paquet",
                "dépôt",
                "terminal",
                "package",
                "repositor",
                "shell",
            ] {
                assert!(!text.contains(word), "{lang} {count}: {text}");
            }
        }
    }
}

/// The Advanced note of the apps installed outside the Store holds for any
/// source the system is set up with, not for two named ones.
#[test]
fn the_advanced_note_of_the_community_apps_names_no_source() {
    for (lang, said) in [
        ("fr", "aucune des sources configurées"),
        ("en", "none of the configured sources"),
    ] {
        let text = i18n(lang).t(keys::UPDATES_ADVANCED_COMMUNITY);
        assert!(text.contains(said), "{lang}: {text}");
        for named in ["Arch et d", "Arch’s", "Hyprnux’s", "d’Hyprnux"] {
            assert!(!text.contains(named), "{lang}: {text}");
        }
    }
}

#[test]
fn only_a_row_installed_outside_the_store_is_by_hand() {
    use crate::sources::updates::community::{Caution, Exclusion};
    let mut row = app("zqxpaint", "Zqx Paint");
    assert!(!row.by_hand());
    row.caution = Some(Caution::Elsewhere);
    assert!(row.by_hand());
    row.caution = Some(Caution::Excluded(Exclusion::Recreated));
    assert!(row.by_hand());
}

#[test]
fn an_end_lists_what_was_and_was_not_updated() {
    let paint = app("zqxpaint", "Zqx Paint");
    let mut ended = queue(
        Scope::Everything,
        Stage::AwaitList { behind: None },
        &[app("zqxtool", "Zqx Tool")],
    );
    ended.updated = vec![Updated::System, Updated::App("Zqx Edit".into())];
    let end = ended.end(EndKind::AppNotConfirmed, Some(&paint), false);
    assert_eq!(end.not_updated, ["Zqx Paint", "Zqx Tool"]);
    assert_eq!(end.retry, None);
    let en = i18n("en");
    assert_eq!(
        end.text(&en),
        "Update stopped at Zqx Paint, which was not changed. \
         Updated: the system, Zqx Edit. Not updated: Zqx Paint, Zqx Tool."
    );
    let fr = i18n("fr");
    assert_eq!(
        end.text(&fr),
        "Mise à jour arrêtée à Zqx Paint, qui n’a pas été modifiée. \
         Mis à jour\u{a0}: le système, Zqx Edit. Pas mis à jour\u{a0}: Zqx Paint, Zqx Tool."
    );
}

#[test]
fn only_the_ends_the_list_may_get_past_offer_a_retry() {
    for kind in EndKind::ALL {
        for scope in [
            Scope::Everything,
            Scope::Store,
            Scope::Community,
            Scope::One("zqxpaint".parse().unwrap()),
        ] {
            let end =
                queue(scope.clone(), Stage::AwaitList { behind: None }, &[]).end(kind, None, false);
            // The group's button stays the group's: never « Tout »'s, which
            // takes only the store's own.
            let expected = kind.retries().then_some(match scope {
                Scope::One(name) => Scope::One(name),
                Scope::Community => Scope::Community,
                Scope::Everything | Scope::Store => Scope::Everything,
            });
            assert_eq!(end.retry, expected, "{kind:?}");
        }
    }
    assert!(EndKind::SystemMoved.retries());
    assert!(!EndKind::PasswordKept.retries());
    assert!(!EndKind::AppNotConfirmed.retries());
    assert!(!EndKind::Finished.retries());
}

/// An item id for a community package.
struct DocIdFor;

impl DocIdFor {
    fn item(name: &str) -> ItemId {
        crate::catalog::search::DocId::Package(crate::catalog::PackageKey::Aur {
            name: name.parse().unwrap(),
        })
    }
}

/// A community line installed outside the store from the AUR's recipe,
/// which the group's button takes.
fn hand_installed(name: &str) -> crate::sources::updates::community::CommunityLine {
    use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
    crate::sources::updates::community::CommunityLine {
        update: AvailableUpdate {
            name: name.parse().unwrap(),
            source: crate::ident::SourceId::Aur,
            from: "1.0-1".into(),
            to: "1.1-1".into(),
            kind: PackageKind::Unknown,
            origin: Origin::Local,
        },
        provenance: crate::sources::updates::community::Provenance::Elsewhere,
        local_base: Some(name.parse().unwrap()),
        install_date: Some(1_000),
    }
}

/// A line's subtitle stays short: its first sentence (installed outside
/// the store, and its author may have changed) fits 60 characters, and it
/// is all a line installed outside the store from the AUR's recipe says.
#[test]
fn the_elsewhere_subtitle_fits_a_line() {
    for lang in ["fr", "en"] {
        let i18n = i18n(lang);
        let first = i18n.t(keys::UPDATES_COMMUNITY_ELSEWHERE);
        assert!(first.chars().count() <= 60, "{lang}: {first}");
        let whole = crate::ui::updates::model::community_row_note(
            &hand_installed("zqxhand"),
            &i18n,
            crate::ui::page::AurInstall::On,
        )
        .expect("a hand-installed line has a note");
        assert_eq!(whole, first, "{lang}");
    }
}
