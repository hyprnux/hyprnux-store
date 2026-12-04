//! The Updates screen's list and buttons, without a window.

use std::fs;

use super::*;
use crate::actions::Origin;
use crate::app::Message;
use crate::backend::sim::{SimBackend, SimCapabilities};
use crate::backend::traits::UpdateScope;
use crate::backend::types::{Origin as UpdateOrigin, PackageKind};
use crate::ident::{PackageName, SourceId};
use crate::planner::action::Intent;
use crate::sources::updates::ready::ready_counts;
use crate::test_support::Scratch;
use crate::ui::review::ActionMsg;
use crate::ui::updates::queue::{QueueMsg, Scope};

fn update(name: &str) -> AvailableUpdate {
    AvailableUpdate {
        name: name.parse().unwrap(),
        source: SourceId::Pacman,
        from: "1-1".into(),
        to: "2-1".into(),
        kind: PackageKind::Unknown,
        origin: UpdateOrigin::Repo("extra".parse().unwrap()),
    }
}

/// Calls every package whose name starts with `app` an app.
struct AppPrefix;

impl DesktopEntryLookup for AppPrefix {
    fn provides_launcher(&self, name: &PackageName, _: &str) -> bool {
        name.as_str().starts_with("app")
    }
}

/// What the window allows, with `updates.includeApps` on.
fn allowed(can_update: bool, aur: AurInstall) -> Allowed {
    Allowed {
        can_update,
        aur,
        include_apps: true,
    }
}

/// `apps` apps and `system` other updates, sorted.
fn pending(apps: usize, system: usize) -> Pending {
    let list: Vec<AvailableUpdate> = (0..apps)
        .map(|n| update(&format!("app{n}")))
        .chain((0..system).map(|n| update(&format!("lib{n}"))))
        .collect();
    Pending::sort(&list, &AppPrefix)
}

#[test]
fn the_screen_sorts_with_the_files_own_split() {
    let list = [
        update("lib1"),
        update("app1"),
        update("lib2"),
        update("app2"),
    ];
    let pending = Pending::sort(&list, &AppPrefix);
    let names = |updates: &[AvailableUpdate]| -> Vec<String> {
        updates.iter().map(|u| u.name.to_string()).collect()
    };
    assert_eq!(names(&pending.apps), ["app1", "app2"]);
    assert_eq!(names(&pending.system), ["lib1", "lib2"]);
    let ready = ready_counts(&list, &AppPrefix);
    assert_eq!(
        (pending.apps.len(), pending.system.len()),
        (ready.apps as usize, ready.system as usize),
        "the screen and updates.json count the same"
    );
}

#[test]
fn the_sidebar_counts_a_line_per_app_and_one_for_the_system() {
    assert_eq!(pending(5, 309).badge(), Some(6));
    assert_eq!(pending(5, 0).badge(), Some(5));
    assert_eq!(pending(0, 309).badge(), Some(1));
    assert_eq!(pending(0, 0).badge(), None);
}

#[test]
fn nothing_waiting_or_no_update_draws_no_button() {
    assert_eq!(
        buttons(&pending(0, 0), allowed(true, AurInstall::Off)),
        Buttons::default()
    );
    assert_eq!(
        buttons(&pending(5, 309), allowed(false, AurInstall::Off)),
        Buttons::default()
    );
}

fn choices(shown: &Buttons) -> Vec<Choice> {
    shown.shown.iter().map(|button| button.choice).collect()
}

fn notes(shown: &Buttons, i18n: &I18n) -> Vec<String> {
    shown
        .shown
        .iter()
        .map(|button| button.note_text(i18n))
        .collect()
}

/// pacman updates the whole system at once: one button, whatever waits. A
/// second button would promise a part pacman cannot update.
#[test]
fn pacman_gets_one_button_for_everything() {
    let fr = I18n::builtin_for("fr");
    let en = I18n::builtin_for("en");
    for (apps, system, said) in [
        (5, 309, "5 apps et 309 composants système"),
        (0, 3, "3 composants système"),
        (1, 0, "1 app"),
    ] {
        let shown = buttons(&pending(apps, system), allowed(true, AurInstall::Off));
        assert_eq!(choices(&shown), [Choice::Everything], "{apps} and {system}");
        assert!(shown.whole);
        assert_eq!(notes(&shown, &fr), [said]);
        assert_eq!(fr.t(shown.shown[0].label), "Tout mettre à jour");
    }
    let shown = buttons(&pending(5, 309), allowed(true, AurInstall::Off));
    assert_eq!(notes(&shown, &en), ["5 apps and 309 system components"]);
    assert_eq!(en.t(shown.shown[0].label), "Update everything");
}

/// A source that updates a part on its own gets a button per group, each
/// saying its own count, but only when both groups wait.
#[test]
fn a_source_that_updates_apart_gets_a_button_per_group() {
    let apart = |apps, system| Pending {
        apart: true,
        ..pending(apps, system)
    };
    let shown = buttons(&apart(5, 309), allowed(true, AurInstall::Off));
    assert!(!shown.whole);
    assert_eq!(
        choices(&shown),
        [Choice::Everything, Choice::System, Choice::Apps]
    );
    let fr = I18n::builtin_for("fr");
    assert_eq!(
        notes(&shown, &fr),
        [
            "5 apps et 309 composants système",
            "309 composants système",
            "5 apps"
        ]
    );
    let labels: Vec<String> = shown.shown.iter().map(|b| fr.t(b.label)).collect();
    assert_eq!(
        labels,
        [
            "Tout mettre à jour",
            "Mettre à jour le système",
            "Mettre à jour les apps"
        ]
    );
    assert_eq!(
        choices(&buttons(&apart(0, 3), allowed(true, AurInstall::Off))),
        [Choice::Everything]
    );
    assert_eq!(
        choices(&buttons(&apart(2, 0), allowed(true, AurInstall::Off))),
        [Choice::Everything]
    );
}

/// pacman's one button opens the review of the whole system's update; a
/// group's button plans its group only.
#[test]
fn each_button_plans_what_it_says() {
    let opened = |button: &Button| match button.press() {
        Some(Message::Action(ActionMsg::Review(Intent::Update(scope), Origin::System))) => scope,
        other => panic!("{button:?} sends {other:?}"),
    };
    let one = buttons(&pending(5, 309), allowed(true, AurInstall::Off));
    assert_eq!(opened(&one.shown[0]), UpdateScope::All);
    let names = |prefix: &str, count: usize| -> Vec<PackageName> {
        (0..count)
            .map(|n| format!("{prefix}{n}").parse().unwrap())
            .collect()
    };
    let apart = buttons(
        &Pending {
            apart: true,
            ..pending(2, 3)
        },
        allowed(true, AurInstall::Off),
    );
    let scopes: Vec<UpdateScope> = apart.shown.iter().map(opened).collect();
    assert_eq!(
        scopes,
        [
            UpdateScope::All,
            UpdateScope::Only(names("lib", 3)),
            UpdateScope::Only(names("app", 2)),
        ]
    );
}

/// The read goes through the source's own list and the local database's
/// launchers, and a source with no list is no list.
#[test]
fn the_read_sorts_the_sources_list_by_the_local_launchers() {
    let scratch = Scratch::new("updates-screen-read");
    let base = scratch.path().join("system");
    let local = base.join("var/lib/pacman/local");
    for (folder, path) in [
        ("zqxapp-1-1", "usr/share/applications/zqxapp.desktop"),
        ("zqxlib-1-1", "usr/lib/libzqx.so"),
    ] {
        fs::create_dir_all(local.join(folder)).unwrap();
        fs::write(
            local.join(folder).join("files"),
            format!("%FILES%\n{path}\n"),
        )
        .unwrap();
    }
    let root = SystemRoot::sandbox(base).unwrap();
    let sim = SimBackend::new(SourceId::Pacman, SimCapabilities::ALL)
        .with_updates(vec![update("zqxapp"), update("zqxlib")]);
    let read = read(&sim, Some(&root), None, &CancelToken::new()).unwrap();
    assert_eq!(read.apps, [update("zqxapp")]);
    assert_eq!(read.system, [update("zqxlib")]);
    // A simulation has no local database: everything is system.
    let sim_only = super::read(&sim, None, None, &CancelToken::new()).unwrap();
    assert_eq!((sim_only.apps.len(), sim_only.system.len()), (0, 2));
    // The source says whether it updates apart: pacman never, so one
    // button; a source that does gets the group buttons.
    assert!(!read.apart);
    assert_eq!(
        buttons(&read, allowed(true, AurInstall::Off)).shown.len(),
        1
    );
    let flatpak = SimBackend::new(SourceId::Flatpak, SimCapabilities::ALL)
        .with_updates(vec![update("zqxapp"), update("zqxlib")]);
    assert!(
        super::read(&flatpak, Some(&root), None, &CancelToken::new())
            .unwrap()
            .apart
    );
    let none = SimBackend::new(SourceId::Pacman, SimCapabilities::NONE);
    assert!(super::read(&none, Some(&root), None, &CancelToken::new()).is_err());
}

/// A community app with a newer version, installed by the store or not.
fn community_line(name: &str, from_store: bool) -> CommunityLine {
    CommunityLine {
        update: AvailableUpdate {
            name: name.parse().unwrap(),
            source: SourceId::Aur,
            from: "1.0-1".into(),
            to: "1.1-1".into(),
            kind: PackageKind::Unknown,
            origin: UpdateOrigin::Local,
        },
        provenance: crate::sources::updates::community::Provenance::of_store(from_store),
        local_base: None,
        install_date: None,
    }
}

fn with_community(apps: usize, system: usize, lines: &[(&str, bool)]) -> Pending {
    Pending {
        community: lines
            .iter()
            .map(|(name, ours)| community_line(name, *ours))
            .collect(),
        ..pending(apps, system)
    }
}

fn queue_of(button: &Button) -> Option<Scope> {
    match button.press() {
        Some(Message::Queue(QueueMsg::Start(scope))) => Some(scope),
        _ => None,
    }
}

/// A community app counts a line of its own in the sidebar, and the list
/// is not empty with only community apps waiting.
#[test]
fn the_sidebar_counts_community_apps_too() {
    assert_eq!(
        with_community(5, 309, &[("zqxpaint", true)]).badge(),
        Some(7)
    );
    let alone = with_community(0, 0, &[("zqxpaint", false)]);
    assert_eq!(alone.badge(), Some(1));
    assert!(!alone.is_empty());
    assert!(!alone.pacman_behind());
}

/// With community apps the store installed and the system behind,
/// « Tout mettre à jour » starts the queue (the system first) and says
/// what it does; « Mettre à jour le système » is the system's update alone.
#[test]
fn everything_starts_the_queue_and_the_system_gets_its_own_button() {
    let waiting = with_community(5, 309, &[("zqxpaint", true), ("zqxother", false)]);
    let shown = buttons(&waiting, allowed(true, AurInstall::On));
    assert_eq!(
        choices(&shown),
        [Choice::Everything, Choice::System, Choice::Community]
    );
    assert_eq!(queue_of(&shown.shown[0]), Some(Scope::Everything));
    assert_eq!(shown.shown[0].note, Note::Queue { system: true });
    assert_eq!(queue_of(&shown.shown[1]), None);
    match shown.shown[1].press() {
        Some(Message::Action(ActionMsg::Review(
            Intent::Update(UpdateScope::All),
            Origin::System,
        ))) => {}
        other => panic!("the system's button sends {other:?}"),
    }
    let fr = I18n::builtin_for("fr");
    let said = notes(&shown, &fr);
    assert_eq!(
        said[0],
        "Le système, puis les apps de la communauté, non vérifiées. Pas incluse\u{a0}: l’app installée hors de la Boutique."
    );
    assert_eq!(
        said[1],
        "5 apps et 309 composants système. Sans les 2 apps de la communauté."
    );
    assert_eq!(fr.t(shown.shown[1].label), "Mettre à jour le système");
}

/// Each exclusion reason says its own sentence, as written in each
/// language: the clause (`exclusion_why`) and the whole sentence a line
/// shows (`skipped_text`). Fails on two reasons whose words are swapped.
#[test]
fn each_exclusion_reason_says_its_own_sentence_in_both_languages() {
    let fr = I18n::builtin_for("fr");
    let en = I18n::builtin_for("en");
    let frame_fr = |why: &str| format!("Laissée de côté\u{a0}: {why}.");
    let frame_en = |why: &str| format!("Left out: {why}.");
    let table = [
        (
            Exclusion::OtherRecipe,
            "recette d’origine introuvable",
            "original recipe not found",
        ),
        (
            Exclusion::Recreated,
            "recette recréée\u{a0}: peut-être une autre app",
            "recipe recreated: maybe another app",
        ),
        (
            Exclusion::Unknown,
            "date d’installation inconnue",
            "install date unknown",
        ),
        (
            Exclusion::SyncRepo,
            "nom déjà pris par le système",
            "name already used by the system",
        ),
    ];
    for (why, in_fr, in_en) in table {
        assert_eq!(fr.t(exclusion_why(why)), in_fr, "{why:?} fr");
        assert_eq!(en.t(exclusion_why(why)), in_en, "{why:?} en");
        assert_eq!(skipped_text(why, &fr), frame_fr(in_fr), "{why:?} fr");
        assert_eq!(skipped_text(why, &en), frame_en(in_en), "{why:?} en");
    }
}

/// `updates.includeApps` off: « Tout mettre à jour » updates the system
/// alone, as a plain review of it, never a queue of community apps (so no
/// « Mettre à jour le système » saying the same). The community apps keep
/// their own button.
#[test]
fn everything_without_include_apps_is_the_system_alone() {
    let off = Allowed {
        include_apps: false,
        ..allowed(true, AurInstall::On)
    };
    let waiting = with_community(5, 309, &[("zqxpaint", true), ("zqxother", false)]);
    let shown = buttons(&waiting, off);
    assert_eq!(choices(&shown), [Choice::Everything, Choice::Community]);
    assert_eq!(queue_of(&shown.shown[0]), None);
    // Its note says the community apps are left out: no « Mettre à jour le
    // système » here to say it.
    let said = notes(&shown, &I18n::builtin_for("fr"));
    assert_eq!(
        said[0],
        "5 apps et 309 composants système. Sans les 2 apps de la communauté."
    );
    let said = notes(&shown, &I18n::builtin_for("en"));
    assert_eq!(
        said[0],
        "5 apps and 309 system components. Without the 2 community apps."
    );
    match shown.shown[0].press() {
        Some(Message::Action(ActionMsg::Review(
            Intent::Update(UpdateScope::All),
            Origin::System,
        ))) => {}
        other => panic!("the button sends {other:?}"),
    }
    assert_eq!(
        shown.shown[1].queue,
        Some(Scope::Community),
        "the community apps' own button stays"
    );
    // The system up to date: nothing left for « Tout » to do, the
    // community apps' button alone.
    let apps_only = with_community(0, 0, &[("zqxpaint", true)]);
    let shown = buttons(&apps_only, off);
    assert_eq!(choices(&shown), [Choice::Community]);
    assert_eq!(queue_of(&shown.shown[0]), Some(Scope::Community));
    // On: « Tout » is the store's own apps' queue.
    assert_eq!(
        queue_of(&buttons(&apps_only, allowed(true, AurInstall::On)).shown[0]),
        Some(Scope::Store)
    );
}

/// The system up to date: « Tout mettre à jour » is the queue of the store's
/// own community apps alone ([`Scope::Store`]), its note leaving the system out.
#[test]
fn with_the_system_up_to_date_everything_is_the_store_apps_queue() {
    let shown = buttons(
        &with_community(0, 0, &[("zqxpaint", true)]),
        allowed(true, AurInstall::On),
    );
    assert_eq!(choices(&shown), [Choice::Everything]);
    assert_eq!(queue_of(&shown.shown[0]), Some(Scope::Store));
    assert_eq!(shown.shown[0].note, Note::Queue { system: false });
    let en = I18n::builtin_for("en");
    assert!(notes(&shown, &en)[0].starts_with("Community apps, not checked by Hyprnux"));
}

/// No queue without a community app the store installed, or without the
/// AUR install: the buttons are pacman's, and a community app alone gets
/// none at the top (its own line has one).
#[test]
fn only_the_store_s_own_installs_make_a_queue_button() {
    let others = with_community(5, 309, &[("zqxother", false)]);
    let shown = buttons(&others, allowed(true, AurInstall::On));
    assert_eq!(choices(&shown), [Choice::Everything]);
    assert_eq!(queue_of(&shown.shown[0]), None);
    assert_eq!(
        community_button(&others, allowed(true, AurInstall::On)),
        None
    );
    let ours = with_community(5, 309, &[("zqxpaint", true)]);
    for aur in [AurInstall::Off, AurInstall::Missing] {
        let shown = buttons(&ours, allowed(true, aur));
        assert_eq!(choices(&shown), [Choice::Everything], "{aur:?}");
        assert_eq!(queue_of(&shown.shown[0]), None, "{aur:?}");
    }
    assert_eq!(
        buttons(
            &with_community(0, 0, &[("zqxother", false)]),
            allowed(true, AurInstall::On)
        ),
        Buttons::default()
    );
    // No system update offered here: no button at all.
    assert_eq!(
        buttons(&ours, allowed(false, AurInstall::On)),
        Buttons::default()
    );
}

fn names_of(hand: &[(String, bool)]) -> Vec<(&str, bool)> {
    hand.iter()
        .map(|(name, ours)| (name.as_str(), *ours))
        .collect()
}

/// « Tout mettre à jour » says how many community apps it does not include:
/// the ones installed by hand, in one short sentence.
#[test]
fn everything_says_how_many_hand_installed_apps_it_leaves_out() {
    let fr = I18n::builtin_for("fr");
    let en = I18n::builtin_for("en");
    let hand = |count: usize| -> Vec<(String, bool)> {
        (0..count).map(|n| (format!("zqxhand{n}"), false)).collect()
    };
    // The system waits, 25 apps installed by hand: the system's button
    // alone, its note names what it leaves out.
    let by_hand = hand(25);
    let waiting = with_community(5, 309, &names_of(&by_hand));
    let shown = buttons(&waiting, allowed(true, AurInstall::On));
    assert_eq!(choices(&shown), [Choice::Everything]);
    assert_eq!(queue_of(&shown.shown[0]), None);
    assert_eq!(
        notes(&shown, &fr),
        ["5 apps et 309 composants système. Pas incluses\u{a0}: 25 apps installées hors de la Boutique."]
    );
    assert_eq!(
        notes(&shown, &en),
        ["5 apps and 309 system components. Not included: 25 apps installed outside the Store."]
    );
    // One: singular.
    let one = with_community(5, 309, &[("zqxhand", false)]);
    let said = notes(&buttons(&one, allowed(true, AurInstall::On)), &fr);
    assert!(
        said[0].ends_with("Pas incluse\u{a0}: l’app installée hors de la Boutique."),
        "{said:?}"
    );
    // A mix: the store's apps are in the queue, the others are counted
    // apart, in the same sentence.
    let mut mixed = vec![("zqxpaint", true), ("zqxtool", true), ("zqxmore", true)];
    mixed.extend(names_of(&by_hand));
    let shown = buttons(&with_community(0, 3, &mixed), allowed(true, AurInstall::On));
    assert_eq!(shown.shown[0].left_out, 25);
    assert_eq!(
        notes(&shown, &fr)[0],
        "Le système, puis les apps de la communauté, non vérifiées. Pas incluses\u{a0}: 25 apps installées hors de la Boutique."
    );
    assert_eq!(
        notes(&shown, &en)[0],
        "The system, then the community apps, not checked. Not included: 25 apps installed outside the Store."
    );
    // The system's own button never carries that sentence: it leaves out
    // every community app, and says so.
    assert_eq!(shown.shown[1].left_out, 0);
    assert_eq!(
        notes(&shown, &fr)[1],
        "3 composants système. Sans les 28 apps de la communauté."
    );
    // None installed by hand: the notes are what they were.
    let ours = with_community(5, 309, &[("zqxpaint", true)]);
    let shown = buttons(&ours, allowed(true, AurInstall::On));
    assert_eq!(shown.shown[0].left_out, 0);
    assert_eq!(
        notes(&shown, &fr)[0],
        Note::Queue { system: true }.text(&fr)
    );
    let plain = buttons(&pending(5, 309), allowed(true, AurInstall::Off));
    assert_eq!(notes(&plain, &fr), ["5 apps et 309 composants système"]);
    // Hand-installed apps a line cannot update (no AUR install) are not
    // promised a line.
    let off = buttons(&waiting, allowed(true, AurInstall::Missing));
    assert_eq!(notes(&off, &fr), ["5 apps et 309 composants système"]);
}

/// With the system up to date and only apps installed by hand left, no
/// button covers them: a line says how many wait below. Not with a button,
/// with the system behind, or while a line's button cannot act.
#[test]
fn with_the_system_up_to_date_a_line_points_to_the_hand_installed_apps() {
    let fr = I18n::builtin_for("fr");
    let en = I18n::builtin_for("en");
    let by_hand = |count: usize| {
        let names: Vec<String> = (0..count).map(|n| format!("zqxhand{n}")).collect();
        let lines: Vec<(&str, bool)> = names.iter().map(|n| (n.as_str(), false)).collect();
        with_community(0, 0, &lines)
    };
    let said =
        |pending: &Pending, i18n: &I18n| community_pointer_text(pending, AurInstall::On, i18n);
    assert_eq!(
        said(&by_hand(25), &fr).as_deref(),
        Some("25 apps de la communauté à mettre à jour ci-dessous.")
    );
    assert_eq!(
        said(&by_hand(25), &en).as_deref(),
        Some("25 community apps to update below.")
    );
    assert_eq!(
        said(&by_hand(1), &fr).as_deref(),
        Some("Une app de la communauté à mettre à jour ci-dessous.")
    );
    // No button for them at the top: that is what the line is for.
    assert_eq!(
        buttons(&by_hand(25), allowed(true, AurInstall::On)),
        Buttons::default()
    );
    // The system behind (its note says it), an app of the store (its
    // button and note say it), the AUR install missing, nothing waiting.
    assert_eq!(
        community_pointer(&with_community(0, 3, &[("zqxhand", false)]), AurInstall::On),
        None
    );
    assert_eq!(
        community_pointer(
            &with_community(0, 0, &[("zqxpaint", true), ("zqxhand", false)]),
            AurInstall::On
        ),
        None
    );
    assert_eq!(community_pointer(&by_hand(2), AurInstall::Missing), None);
    assert_eq!(community_pointer(&by_hand(0), AurInstall::On), None);
}

/// A line installed outside the store says so and that its author may
/// have changed, in the same words whatever else
/// is on: the store's own line has no note. Once the store updated it, it
/// is kept in the store's list
/// (`app::update_queue_tests::a_line_updated_on_its_own_enters_the_store_s_list`),
/// and the note does not need to say so.
#[test]
fn a_hand_installed_line_says_its_author_may_have_changed() {
    let hand = elsewhere_line("zqxhand");
    let ours = community_line("zqxpaint", true);
    let fr = I18n::builtin_for("fr");
    let en = I18n::builtin_for("en");
    let on = |line: &CommunityLine, i18n: &I18n| community_row_note(line, i18n, AurInstall::On);
    assert_eq!(
        on(&hand, &fr).as_deref(),
        Some("Installée hors de la Boutique, l’auteur a pu changer")
    );
    assert_eq!(
        on(&hand, &en).as_deref(),
        Some("Installed outside the Store, the author may have changed")
    );
    assert_eq!(on(&ours, &fr), None);
    // With the AUR install off or missing the line's button cannot update
    // it: the note stops at where the app comes from, which stays, excluded
    // or not.
    for aur in [AurInstall::Missing, AurInstall::Off] {
        let excluded = community_line("zqxedit", false);
        for line in [&hand, &excluded] {
            assert_eq!(
                community_row_note(line, &fr, aur).as_deref(),
                Some("Installée hors de la Boutique, l’auteur a pu changer"),
                "{aur:?}"
            );
            assert_eq!(
                community_row_note(line, &en, aur).as_deref(),
                Some("Installed outside the Store, the author may have changed"),
                "{aur:?}"
            );
        }
        assert_eq!(community_row_note(&ours, &fr, aur), None);
    }
}

/// A line the group's button excludes says why, in a few words
/// (its own button still works, and its review carries the
/// same warning). With the AUR install off nothing can update it, so only
/// where it comes from is said.
#[test]
fn an_excluded_line_says_why_the_group_leaves_it_out() {
    let fr = I18n::builtin_for("fr");
    let en = I18n::builtin_for("en");
    let recreated = CommunityLine {
        provenance: Provenance::Excluded(Exclusion::Recreated),
        ..community_line("zqxedit", false)
    };
    assert_eq!(
        community_row_note(&recreated, &fr, AurInstall::On).as_deref(),
        Some("Installée hors de la Boutique, l’auteur a pu changer. Laissée de côté\u{a0}: recette recréée\u{a0}: peut-être une autre app."),
    );
    assert_eq!(
        community_row_note(&recreated, &en, AurInstall::On).as_deref(),
        Some("Installed outside the Store, the author may have changed. Left out: recipe recreated: maybe another app."),
    );
    // Each reason its own words, each line the same frame.
    let mut said = Vec::new();
    for why in [
        Exclusion::OtherRecipe,
        Exclusion::Recreated,
        Exclusion::Unknown,
        Exclusion::SyncRepo,
    ] {
        let line = CommunityLine {
            provenance: Provenance::Excluded(why),
            ..community_line("zqxedit", false)
        };
        for i18n in [&fr, &en] {
            let note = community_row_note(&line, i18n, AurInstall::On).unwrap();
            let reason = i18n.t(exclusion_why(why));
            assert!(note.contains(&reason), "{why:?}: {note}");
            assert!(
                note.starts_with(&i18n.t(keys::UPDATES_COMMUNITY_ELSEWHERE)),
                "{note}"
            );
            assert!(note.ends_with(&skipped_text(why, i18n)), "{note}");
            assert!(
                note.chars().count() <= 140,
                "{why:?} {} chars: {note}",
                note.chars().count()
            );
            said.push(reason);
        }
        assert_eq!(
            community_row_note(&line, &fr, AurInstall::Off).as_deref(),
            Some("Installée hors de la Boutique, l’auteur a pu changer")
        );
    }
    said.sort();
    said.dedup();
    assert_eq!(said.len(), 8, "four reasons, two languages, none shared");
}

/// `updates.includeApps` off: « Tout mettre à jour » updates the system
/// alone, so its note says every community app is left out, never the
/// hand-installed count alone (that would read as the store's own being
/// taken).
#[test]
fn with_include_apps_off_the_note_under_everything_leaves_out_every_community_app() {
    let fr = I18n::builtin_for("fr");
    let off = Allowed {
        include_apps: false,
        ..allowed(true, AurInstall::On)
    };
    let mixed = with_community(5, 309, &[("zqxpaint", true), ("zqxhand", false)]);
    let shown = buttons(&mixed, off);
    assert_eq!(shown.shown[0].left_out, 0);
    assert_eq!(
        notes(&shown, &fr)[0],
        "5 apps et 309 composants système. Sans les 2 apps de la communauté."
    );
    // On: the same list says what it leaves out.
    let on = buttons(&mixed, allowed(true, AurInstall::On));
    assert_eq!(on.shown[0].left_out, 1);
}

/// The top's « Mettre à jour les apps de la communauté », when shown.
fn community_button(pending: &Pending, allowed: Allowed) -> Option<Button> {
    buttons(pending, allowed)
        .shown
        .into_iter()
        .find(|button| button.choice == Choice::Community)
}

/// A community line's button waits for the system, and says why; it
/// cannot install without the AUR's install either.
#[test]
fn a_community_button_waits_for_the_system() {
    let behind = with_community(0, 3, &[("zqxpaint", true)]);
    assert_eq!(
        community_blocked(&behind, AurInstall::On),
        Some(keys::UPDATES_COMMUNITY_SYSTEM_FIRST)
    );
    let fr = I18n::builtin_for("fr");
    assert_eq!(
        fr.t(keys::UPDATES_COMMUNITY_SYSTEM_FIRST),
        "Mettez d’abord le système à jour"
    );
    let current = with_community(0, 0, &[("zqxpaint", true)]);
    assert_eq!(community_blocked(&current, AurInstall::On), None);
    assert_eq!(
        community_blocked(&current, AurInstall::Missing),
        Some(keys::AUR_MISSING_BASIC)
    );
    match press_one(&current.community[0]) {
        Message::Queue(QueueMsg::Start(Scope::One(name))) => assert_eq!(name.as_str(), "zqxpaint"),
        other => panic!("{other:?}"),
    }
    let off = Allowed {
        include_apps: false,
        ..allowed(true, AurInstall::On)
    };
    let top = community_button(&current, off).unwrap();
    assert_eq!(queue_of(&top), Some(Scope::Community));
}

// ------------------------------------------------ a group at a time

fn labels(shown: &Buttons, i18n: &I18n) -> Vec<String> {
    shown
        .shown
        .iter()
        .map(|button| i18n.t(button.label))
        .collect()
}

/// The system and community apps the store installed both wait: « Tout »
/// (the system, then the queue), « Mettre à jour le système » (pacman's
/// whole update, without the community apps, and it says so) and « Mettre
/// à jour les apps de la communauté » (their queue, greyed with why while
/// the system is behind).
#[test]
fn system_and_community_apps_get_a_button_each_beside_everything() {
    let fr = I18n::builtin_for("fr");
    let en = I18n::builtin_for("en");
    let waiting = with_community(
        5,
        309,
        &[("zqxpaint", true), ("zqxtool", true), ("zqxhand", false)],
    );
    let shown = buttons(&waiting, allowed(true, AurInstall::On));
    assert_eq!(
        choices(&shown),
        [Choice::Everything, Choice::System, Choice::Community]
    );
    assert_eq!(
        labels(&shown, &fr),
        [
            "Tout mettre à jour",
            "Mettre à jour le système",
            "Mettre à jour les apps de la communauté"
        ]
    );
    assert_eq!(
        labels(&shown, &en),
        [
            "Update everything",
            "Update the system",
            "Update the community apps"
        ]
    );
    // « Tout »: the queue, system first. « Système »: the whole update's
    // review, never a part of it. Communauté: blocked, so no press.
    assert_eq!(queue_of(&shown.shown[0]), Some(Scope::Everything));
    match shown.shown[1].press() {
        Some(Message::Action(ActionMsg::Review(
            Intent::Update(UpdateScope::All),
            Origin::System,
        ))) => {}
        other => panic!("the system's button sends {other:?}"),
    }
    let community = &shown.shown[2];
    assert_eq!(community.queue, Some(Scope::Community));
    assert_eq!(
        community.blocked,
        Some(keys::UPDATES_COMMUNITY_SYSTEM_FIRST)
    );
    assert!(community.press().is_none(), "greyed: a press sends nothing");
    assert_eq!(shown.shown[0].blocked, None);
    assert_eq!(shown.shown[1].blocked, None);
    // The notes: what each takes and leaves out, a few words each.
    let said = notes(&shown, &fr);
    assert_eq!(
        said[0],
        "Le système, puis les apps de la communauté, non vérifiées. Pas incluse\u{a0}: l’app installée hors de la Boutique."
    );
    assert_eq!(
        said[1],
        "5 apps et 309 composants système. Sans les 3 apps de la communauté."
    );
    assert_eq!(said[2], "Apps de la communauté, non vérifiées par Hyprnux.");
    let said = notes(&shown, &en);
    assert_eq!(
        said[0],
        "The system, then the community apps, not checked. Not included: the app installed outside the Store."
    );
    assert_eq!(
        said[1],
        "5 apps and 309 system components. Without the 3 community apps."
    );
    assert_eq!(said[2], "Community apps, not checked by Hyprnux.");
    // The same warning as « Tout »'s queue, word for word.
    assert_eq!(said[2], en.t(keys::UPDATES_QUEUE_NOTE_COMMUNITY));
    // One community app: singular.
    let one = buttons(
        &with_community(0, 3, &[("zqxpaint", true)]),
        allowed(true, AurInstall::On),
    );
    assert_eq!(
        notes(&one, &fr)[1],
        "3 composants système. Sans l’app de la communauté."
    );
    assert_eq!(
        notes(&one, &fr)[2],
        fr.t(keys::UPDATES_QUEUE_NOTE_COMMUNITY)
    );
    assert_eq!(
        notes(&one, &en)[1],
        "3 system components. Without the community app."
    );
    assert_eq!(
        notes(&one, &en)[2],
        en.t(keys::UPDATES_QUEUE_NOTE_COMMUNITY)
    );
}

/// A greyed button says why, in both languages: the community apps' while
/// the system is behind, with the community lines' own reason.
#[test]
fn a_greyed_top_button_says_why() {
    let behind = buttons(
        &with_community(0, 3, &[("zqxpaint", true)]),
        allowed(true, AurInstall::On),
    );
    for button in &behind.shown {
        assert_eq!(
            button.press().is_none(),
            button.blocked.is_some(),
            "{button:?}: greyed exactly when it has a reason"
        );
    }
    let why = behind.shown[2]
        .blocked
        .expect("greyed while the system is behind");
    assert_eq!(
        I18n::builtin_for("fr").t(why),
        "Mettez d’abord le système à jour"
    );
    assert_eq!(I18n::builtin_for("en").t(why), "Update the system first");
    // The system up to date: live, no reason.
    let current = buttons(
        &with_community(0, 0, &[("zqxpaint", true)]),
        Allowed {
            include_apps: false,
            ..allowed(true, AurInstall::On)
        },
    );
    assert_eq!(choices(&current), [Choice::Community]);
    assert!(current.shown.iter().all(|button| button.blocked.is_none()));
}

/// Only the system behind: « Tout » alone, never a second button doing the
/// same thing; with only hand-installed community apps too (« Tout » takes
/// none of them), the same, and no community apps' button.
#[test]
fn the_system_alone_gets_everything_alone() {
    assert_eq!(
        choices(&buttons(&pending(5, 309), allowed(true, AurInstall::On))),
        [Choice::Everything]
    );
    let hand = with_community(5, 309, &[("zqxhand", false), ("zqxmore", false)]);
    let shown = buttons(&hand, allowed(true, AurInstall::On));
    assert_eq!(choices(&shown), [Choice::Everything]);
    assert_eq!(queue_of(&shown.shown[0]), None);
}

/// The system up to date with community apps the store installed:
/// « Tout » is their queue, so it is the one button (never two doing the
/// same thing). With `updates.includeApps` off « Tout » has nothing to do
/// and the community apps' button, live, is the one way.
#[test]
fn with_the_system_up_to_date_one_button_runs_the_community_queue() {
    let fr = I18n::builtin_for("fr");
    let current = with_community(0, 0, &[("zqxpaint", true), ("zqxhand", false)]);
    let shown = buttons(&current, allowed(true, AurInstall::On));
    assert_eq!(
        choices(&shown),
        [Choice::Everything],
        "not twice the same queue"
    );
    assert_eq!(queue_of(&shown.shown[0]), Some(Scope::Store));
    let off = Allowed {
        include_apps: false,
        ..allowed(true, AurInstall::On)
    };
    let shown = buttons(&current, off);
    assert_eq!(choices(&shown), [Choice::Community]);
    assert_eq!(queue_of(&shown.shown[0]), Some(Scope::Community));
    assert_eq!(shown.shown[0].blocked, None);
    // A few words: the app left to its own line is said on that line.
    assert_eq!(
        notes(&shown, &fr)[0],
        fr.t(keys::UPDATES_QUEUE_NOTE_COMMUNITY)
    );
    // Whatever waits, no two top buttons start the same thing.
    for waiting in [
        with_community(0, 0, &[("zqxpaint", true)]),
        with_community(0, 3, &[("zqxpaint", true)]),
        with_community(2, 3, &[("zqxpaint", true), ("zqxhand", false)]),
    ] {
        for include_apps in [true, false] {
            let shown = buttons(
                &waiting,
                Allowed {
                    include_apps,
                    ..allowed(true, AurInstall::On)
                },
            );
            let queues: Vec<_> = shown.shown.iter().filter_map(|b| b.queue.clone()).collect();
            for (at, queue) in queues.iter().enumerate() {
                assert!(
                    !queues[at + 1..].contains(queue),
                    "{include_apps}: {shown:?}"
                );
            }
        }
    }
    // Without the AUR install the line cannot run: no button at the top.
    for aur in [AurInstall::Off, AurInstall::Missing] {
        assert_eq!(buttons(&current, allowed(true, aur)), Buttons::default());
    }
}

/// Nothing waiting, or what waits unknown: no button at all.
#[test]
fn nothing_waiting_or_an_unknown_list_draws_none_of_the_three() {
    for aur in [AurInstall::On, AurInstall::Off] {
        assert_eq!(
            buttons(&pending(0, 0), allowed(true, aur)),
            Buttons::default()
        );
    }
    // An unknown list has no pending: nothing to draw buttons over.
    assert_eq!(Listed::Unknown.pending(), None);
    assert_eq!(Listed::Reading.pending(), None);
}

/// What waits unknown: « Mettre à jour le système » is offered whenever the
/// source offers the update, never over a list read or still being read.
#[test]
fn an_unknown_list_offers_the_system_update_when_the_source_does() {
    assert!(offers_system_update_unread(true, &Listed::Unknown));
    assert!(!offers_system_update_unread(false, &Listed::Unknown));
    assert!(!offers_system_update_unread(true, &Listed::Reading));
    // A list read leaves it to `buttons`: nothing pending, no button.
    let read = Listed::Read(Arc::new(Pending::default()));
    assert!(!offers_system_update_unread(true, &read));
    assert_eq!(
        buttons(&pending(0, 0), allowed(true, AurInstall::On)),
        Buttons::default()
    );
}

// ------------------------------------------- the screen and the cards agree

/// A sandboxed pacman with `core`, `core-testing` (its database written
/// only when `testing_read`) and `extra`, in that order, `zqxheld` held
/// back by `IgnorePkg`; and the local database's launchers under its root.
struct PacmanBench {
    sandbox: crate::test_support::PacmanSandbox,
    pacman: Arc<PacmanBackend>,
}

fn pacman_bench(label: &str, testing_read: bool, usages: &[(&str, &[&str])]) -> PacmanBench {
    use crate::backend::pacman::backend::probe;
    use crate::test_support::{conf_dump, conf_dump_exec, pacman_sandbox, TestPkg};

    let offered = |name: &str, version: &str| TestPkg::sync(name, version, "A public test package");
    let installed = |name: &str, version: &str| {
        TestPkg::local(name, version, "A public test package", Some("0"))
    };
    let sandbox = pacman_sandbox(
        label,
        &[
            (
                "core",
                &[offered("zqxcore", "2-1"), offered("zqxsame", "1-1")],
            ),
            (
                "extra",
                &[offered("zqxapp", "2-1"), offered("zqxheld", "2-1")],
            ),
        ],
        &[
            installed("zqxcore", "1-1"),
            installed("zqxsame", "1-1"),
            installed("zqxapp", "1-1"),
            installed("zqxheld", "1-1"),
            // No repository lists it.
            installed("zqxmine", "1-1"),
        ],
    );
    if testing_read {
        sandbox.replace_db("core-testing", &[]);
    }
    let dump = conf_dump(usages).replace("[options]\n", "[options]\nIgnorePkg = zqxheld\n");
    let pacman = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_exec(dump),
    )
    .expect("pacman is detected");
    PacmanBench { sandbox, pacman }
}

const TESTING_BETWEEN: &[(&str, &[&str])] = &[
    ("core", &["All"]),
    ("core-testing", &["All"]),
    ("extra", &["All"]),
];

impl PacmanBench {
    /// What the Updates screen reads, as the window reads it.
    fn read(&self, community: Option<&CommunityInput>) -> Result<Pending, BackendError> {
        read(
            self.pacman.as_ref(),
            Some(&self.sandbox.root),
            community,
            &CancelToken::new(),
        )
    }

    /// The pacman packages of the installed items whose card says Update,
    /// on the catalog built from the same index.
    fn update_cards(&self) -> std::collections::BTreeSet<String> {
        use crate::catalog::snapshot::{Card, Snapshot};
        use crate::catalog::swcatalog::{State, SwCatalog};
        use crate::catalog::PackageKey;

        let (generation, rows) = self.pacman.catalog_rows().expect("the index is built");
        let catalog = SwCatalog {
            state: State::Missing,
            collections: Vec::new(),
            unread: Vec::new(),
        };
        let snapshot = Snapshot::build(&rows, &catalog, &"en".parse().unwrap(), generation, None);
        snapshot
            .items
            .iter()
            .filter(|item| item.card == Card::Update)
            .flat_map(|item| item.entry.offerings())
            .filter_map(|offering| match &offering.key {
                PackageKey::Pacman { name, .. } => Some(name.to_string()),
                _ => None,
            })
            .collect()
    }
}

/// The names of the pacman updates a Pending holds.
fn pending_names(pending: &Pending) -> std::collections::BTreeSet<String> {
    pending
        .apps
        .iter()
        .chain(&pending.system)
        .map(|update| update.name.to_string())
        .collect()
}

/// One fixture, two screens: the installed items whose card says Update are
/// exactly the holders of what the Updates screen lists (`IgnorePkg` held
/// back on both, the same version on neither).
#[test]
fn the_update_cards_are_the_holders_of_the_screen_s_updates() {
    let bench = pacman_bench("updates-agree", true, TESTING_BETWEEN);
    let pending = bench.read(None).expect("every repository was read");
    let listed = pending_names(&pending);
    assert_eq!(
        listed.iter().map(String::as_str).collect::<Vec<_>>(),
        ["zqxapp", "zqxcore"]
    );
    assert_eq!(bench.update_cards(), listed);
}

/// `[core-testing]` between `core` and `extra` with no database: what waits
/// is unknown. The read is refused (the screen says so, never « Votre
/// ordinateur est à jour »), and no card says Update, not even `core`'s,
/// so nothing offers an update the screen does not list.
#[test]
fn an_unread_repository_makes_the_list_unknown_and_no_card_an_update() {
    let bench = pacman_bench("updates-unread", false, TESTING_BETWEEN);
    assert!(bench.read(None).is_err());
    assert!(bench.update_cards().is_empty());
}

/// With the community lines asked for, a repository skipped by its usage
/// leaves what no repository offers unknown (it may be one of its): the
/// read is refused rather than missing a community update; without them
/// the same list reads.
#[test]
fn the_community_lines_unknown_make_the_list_unknown() {
    let usages: &[(&str, &[&str])] = &[
        ("core", &["All"]),
        ("core-testing", &["All"]),
        ("hidden", &["Search"]),
        ("extra", &["All"]),
    ];
    let bench = pacman_bench("updates-community-unknown", true, usages);
    let state = Scratch::new("updates-community-state");
    let community = CommunityInput {
        foreign: Foreign::Pacman(Arc::clone(&bench.pacman)),
        community: Arc::new(crate::aur::fixture::community()),
        state: StateDir::Sandbox(state.path().join("state")),
    };
    assert!(bench.read(Some(&community)).is_err());
    let pending = bench.read(None).expect("pacman's own list is read");
    assert_eq!(bench.update_cards(), pending_names(&pending));

    let read = pacman_bench("updates-community-read", true, TESTING_BETWEEN);
    let community = CommunityInput {
        foreign: Foreign::Pacman(Arc::clone(&read.pacman)),
        ..community
    };
    assert!(read.read(Some(&community)).is_ok());
}
// ---------------------------------------- installed outside the store

/// A community app installed outside the store from the recipe the AUR
/// holds under its name: the group's button takes it.
fn elsewhere_line(name: &str) -> CommunityLine {
    CommunityLine {
        provenance: crate::sources::updates::community::Provenance::Elsewhere,
        local_base: Some(name.parse().unwrap()),
        install_date: Some(1_000),
        ..community_line(name, false)
    }
}

fn elsewhere(system: usize, count: usize, excluded: &[&str]) -> Pending {
    Pending {
        community: (1..=count)
            .map(|n| elsewhere_line(&format!("zqxhand{n:02}")))
            .chain(excluded.iter().map(|name| community_line(name, false)))
            .collect(),
        ..pending(0, system)
    }
}

/// 25 apps installed outside the store from the AUR's recipe, none the
/// store installed: « Tout », with or without the system, takes none of
/// them and is never the group's queue; the group's button takes the 25,
/// and says it takes them. Fails on a « Tout » that takes them.
#[test]
fn everything_never_takes_the_apps_installed_outside_the_store() {
    let on = allowed(true, AurInstall::On);
    for system in [0, 3] {
        let waiting = elsewhere(system, 25, &["zqxedit"]);
        assert_eq!(waiting.queueable().count(), 0);
        assert_eq!(waiting.group_queueable().count(), 25);
        assert_eq!(waiting.excluded(), 1);
        assert_eq!(waiting.left_out(), 26);
        for include_apps in [true, false] {
            let shown = buttons(&waiting, Allowed { include_apps, ..on });
            for button in &shown.shown {
                if button.choice == Choice::Everything {
                    assert_eq!(button.queue, None, "{system} {include_apps}");
                    // Said only while « Tout » would be read as taking the
                    // store's own apps.
                    assert_eq!(button.left_out, if include_apps { 26 } else { 0 });
                } else if button.choice == Choice::Community {
                    assert_eq!(button.queue, Some(Scope::Community));
                    assert_eq!(button.note, Note::Community { elsewhere: true });
                } else {
                    assert_eq!(button.queue, None);
                }
            }
            assert!(
                shown.shown.iter().any(|b| b.choice == Choice::Community),
                "{system} {include_apps}: the group's button is there"
            );
            let community = shown
                .shown
                .iter()
                .find(|b| b.choice == Choice::Community)
                .unwrap();
            // The system behind: the install refuses, the button says why.
            assert_eq!(community.blocked.is_some(), system > 0);
        }
    }
    // With apps of the store's own too, « Tout » takes those alone, and
    // the group's button, taking more, stays.
    let mut mixed = elsewhere(0, 25, &[]);
    mixed.community.push(community_line("zqxmine", true));
    let shown = buttons(&mixed, on);
    assert_eq!(choices(&shown), [Choice::Everything, Choice::Community]);
    assert_eq!(queue_of(&shown.shown[0]), Some(Scope::Store));
    assert_eq!(shown.shown[0].left_out, 25);
    assert_eq!(queue_of(&shown.shown[1]), Some(Scope::Community));
    assert_eq!(shown.shown[1].note, Note::Community { elsewhere: true });
    // No pointer to the lines while the group's button covers them; one
    // when only excluded apps wait.
    assert_eq!(
        community_pointer(&elsewhere(0, 25, &["zqxedit"]), AurInstall::On),
        None
    );
    assert_eq!(
        community_pointer(&elsewhere(0, 0, &["zqxedit"]), AurInstall::On),
        Some(1)
    );
}

/// What each button says it takes. « Tout mettre à jour » says how many
/// community apps it does not include (the ones installed outside the
/// store), in one short sentence; the group's button says in a few words
/// that it takes them too, not checked either, and nothing more: each
/// app's review says the rest.
#[test]
fn each_button_says_which_community_apps_it_takes() {
    let fr = I18n::builtin_for("fr");
    let en = I18n::builtin_for("en");
    let on = allowed(true, AurInstall::On);
    // 25 outside the store from the AUR's recipe, 1 excluded, 1 of the
    // store's own, the system up to date.
    let mut mixed = elsewhere(0, 25, &["zqxedit"]);
    mixed.community.push(community_line("zqxmine", true));
    let shown = buttons(&mixed, on);
    assert_eq!(choices(&shown), [Choice::Everything, Choice::Community]);
    assert_eq!(shown.shown[0].left_out, 26);
    assert_eq!(
        notes(&shown, &en)[0],
        format!(
            "{} Not included: 26 apps installed outside the Store.",
            en.t(keys::UPDATES_QUEUE_NOTE_COMMUNITY)
        )
    );
    assert!(
        notes(&shown, &fr)[0]
            .ends_with("Pas incluses\u{a0}: 26 apps installées hors de la Boutique."),
        "{:?}",
        notes(&shown, &fr)
    );
    // The group's button replaces the queue's note with the one that says
    // it takes them too, whatever it excludes.
    assert_eq!(
        notes(&shown, &en)[1],
        en.t(keys::UPDATES_QUEUE_NOTE_COMMUNITY_ELSEWHERE)
    );
    assert_eq!(
        notes(&shown, &fr)[1],
        "Apps de la communauté, même hors Boutique, non vérifiées."
    );
    // None excluded: the same note.
    let all_taken = buttons(&elsewhere(0, 3, &[]), on);
    assert_eq!(choices(&all_taken), [Choice::Community]);
    assert_eq!(
        notes(&all_taken, &en),
        [en.t(keys::UPDATES_QUEUE_NOTE_COMMUNITY_ELSEWHERE)]
    );
    // With the system behind: « Tout » is pacman's update, its note still
    // says the 25 are not included (the group's button is greyed until the
    // system is done).
    let behind = elsewhere(3, 25, &[]);
    let shown = buttons(&behind, on);
    assert_eq!(
        notes(&shown, &en)[0],
        "3 system components. Not included: 25 apps installed outside the Store."
    );
    // Only apps the group excludes: the same sentence, « Tout » points
    // nowhere.
    let only_excluded = with_community(0, 3, &[("zqxpaint", true), ("zqxedit", false)]);
    let shown = buttons(&only_excluded, on);
    assert_eq!(
        notes(&shown, &en)[0],
        format!(
            "{} Not included: the app installed outside the Store.",
            en.t(keys::UPDATES_QUEUE_NOTE)
        )
    );
    // The group's button never says « outside the Store » for the store's
    // own alone.
    let ours = buttons(&with_community(3, 0, &[("zqxpaint", true)]), on);
    for note in notes(&ours, &en) {
        assert!(!note.contains("outside the Store"), "{note}");
    }
}

// --- the person's Flatpak apps ---

/// A Flatpak app's update as Flatpak's list gives it: its id, the version
/// installed and the commit it goes to.
fn flatpak_update(id: &str) -> AvailableUpdate {
    AvailableUpdate {
        name: id.parse().unwrap(),
        source: SourceId::Flatpak,
        from: "47.1".into(),
        to: "89abcdef0123".into(),
        kind: PackageKind::App,
        origin: UpdateOrigin::None,
    }
}

/// `pending(apps, system)` with the Flatpak apps `ids` read waiting.
fn with_flatpak(apps: usize, system: usize, ids: &[&str]) -> Pending {
    pending(apps, system).with_flatpak(FlatpakListed::Read(
        ids.iter().map(|id| flatpak_update(id)).collect(),
    ))
}

/// What « Tout mettre à jour »'s press opens.
fn opens(button: &Button) -> &'static str {
    match button.press() {
        #[cfg(feature = "net")]
        Some(Message::Action(ActionMsg::ReviewEverything)) => "everything",
        Some(Message::Action(ActionMsg::Review(
            Intent::Update(UpdateScope::All),
            Origin::System,
        ))) => "system",
        Some(Message::Queue(QueueMsg::Start(_))) => "queue",
        Some(_) => "other",
        None => "nothing",
    }
}

/// (a) The Flatpak apps that wait count in the sidebar, one line each, and
/// « Tout mettre à jour » takes them: its note counts them with the apps,
/// and its press opens the review that plans them beside the system's.
/// With the system up to date, « Tout » is theirs alone, and Advanced's
/// "pacman updates everything at once" is not said. Fails while the count
/// or the button leaves them out.
#[test]
fn the_flatpak_apps_waiting_count_and_join_everything() {
    let fr = I18n::builtin_for("fr");
    let en = I18n::builtin_for("en");
    let both = with_flatpak(1, 3, &["org.gnome.Maps", "org.gnome.Weather"]);
    assert_eq!(both.badge(), Some(4), "1 app, 2 Flatpak apps, the system");
    assert!(!both.is_empty());
    let shown = buttons(&both, allowed(true, AurInstall::Off));
    assert_eq!(choices(&shown), [Choice::Everything]);
    assert!(shown.whole);
    assert_eq!(notes(&shown, &fr), ["3 apps et 3 composants système"]);
    assert_eq!(notes(&shown, &en), ["3 apps and 3 system components"]);
    assert!(shown.shown[0].flatpak);
    #[cfg(feature = "net")]
    assert_eq!(opens(&shown.shown[0]), "everything");

    let alone = with_flatpak(0, 0, &["org.gnome.Maps"]);
    assert_eq!(alone.badge(), Some(1));
    assert!(!alone.is_empty());
    // Nothing of the system's waits: no need of its update right.
    let shown = buttons(&alone, allowed(false, AurInstall::Off));
    assert_eq!(choices(&shown), [Choice::Everything]);
    assert!(!shown.whole, "pacman's whole update is not what runs");
    assert_eq!(notes(&shown, &fr), ["1 app"]);
    #[cfg(feature = "net")]
    assert_eq!(opens(&shown.shown[0]), "everything");
}

/// (a) While « Tout » is the community apps' queue and the system is up to
/// date, « Mettre à jour les apps Flatpak » takes the Flatpak apps; while
/// the system waits, the queue's review of it plans them beside it.
#[test]
fn beside_the_community_queue_the_flatpak_apps_get_their_own_button() {
    let fr = I18n::builtin_for("fr");
    let flatpak = FlatpakListed::Read(vec![flatpak_update("org.gnome.Maps")]);
    let up_to_date = with_community(0, 0, &[("zqxpaint", true)]).with_flatpak(flatpak.clone());
    let shown = buttons(&up_to_date, allowed(true, AurInstall::On));
    assert_eq!(choices(&shown), [Choice::Everything, Choice::Flatpak]);
    assert_eq!(opens(&shown.shown[0]), "queue");
    assert!(!shown.shown[0].flatpak);
    let own = &shown.shown[1];
    assert_eq!(fr.t(own.label), "Mettre à jour les apps Flatpak");
    assert_eq!(own.note_text(&fr), "1 app");
    #[cfg(feature = "net")]
    assert_eq!(opens(own), "everything");

    let behind = with_community(0, 2, &[("zqxpaint", true)]).with_flatpak(flatpak);
    let shown = buttons(&behind, allowed(true, AurInstall::On));
    assert_eq!(
        choices(&shown),
        [Choice::Everything, Choice::System, Choice::Community]
    );
    assert_eq!(opens(&shown.shown[0]), "queue");
    assert!(
        shown.shown[0].flatpak,
        "the queue's system review plans them"
    );
}

/// (c) A Flatpak that could not say what waits hides nothing of the
/// system: its count, its button and its review stay the system's, and
/// the list is never « à jour ». Fails if an unread Flatpak list makes the
/// list empty, or takes the system's button away.
#[test]
fn a_flatpak_list_unread_hides_nothing_of_the_system() {
    let fr = I18n::builtin_for("fr");
    let unread = pending(1, 3).with_flatpak(FlatpakListed::Unread);
    assert_eq!(unread.badge(), Some(2));
    let shown = buttons(&unread, allowed(true, AurInstall::Off));
    assert_eq!(choices(&shown), [Choice::Everything]);
    assert_eq!(notes(&shown, &fr), ["1 app et 3 composants système"]);
    assert!(!shown.shown[0].flatpak);
    assert_eq!(opens(&shown.shown[0]), "system");

    let only = Pending::default().with_flatpak(FlatpakListed::Unread);
    assert!(
        !only.is_empty(),
        "an unknown Flatpak list is never « à jour »"
    );
    assert_eq!(only.badge(), None);
    assert_eq!(
        buttons(&only, allowed(true, AurInstall::Off)),
        Buttons::default()
    );
}

/// (d) Without Flatpak (never read, or read with nothing waiting) the count
/// and the buttons are the system's alone, as before; only a Flatpak app
/// waiting changes them. Fails if a list without Flatpak apps counts, or
/// if one with an app does not.
#[test]
fn without_flatpak_the_count_and_buttons_are_the_systems() {
    let one =
        pending(5, 309).with_flatpak(FlatpakListed::Read(vec![flatpak_update("org.gnome.Maps")]));
    assert_eq!(one.badge(), Some(7), "the control: one Flatpak app counts");
    assert_ne!(
        buttons(&one, allowed(true, AurInstall::Off)),
        buttons(&pending(5, 309), allowed(true, AurInstall::Off))
    );
    for flatpak in [FlatpakListed::None, FlatpakListed::Read(Vec::new())] {
        let list = pending(5, 309).with_flatpak(flatpak.clone());
        assert_eq!(list.badge(), Some(6));
        assert_eq!(
            buttons(&list, allowed(true, AurInstall::Off)),
            buttons(&pending(5, 309), allowed(true, AurInstall::Off))
        );
        let shown = buttons(&list, allowed(true, AurInstall::Off));
        assert_eq!(opens(&shown.shown[0]), "system");
        let empty = Pending::default().with_flatpak(flatpak);
        assert!(empty.is_empty());
        assert_eq!(empty.badge(), None);
    }
}

// ------------------------------------------------ a few words, no more

/// The words a reader counts in `text`: what sits between spaces, a number
/// or a `{{placeholder}}` for one, a lone « : » for none.
fn words(text: &str) -> usize {
    text.split_whitespace()
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .count()
}

/// One sentence of a note under a button or on a row: « a user never reads
/// more than a few words », ten at most (the longest, « Le système, puis
/// les apps de la communauté, non vérifiées. », has ten).
const SENTENCE_WORDS: usize = 10;

/// What stacks under one button or on one row: the queue's note and the
/// sentence of what it leaves out, or where the app comes from and why it
/// is left out.
const NOTE_WORDS: usize = 20;

/// Each sentence a note is made of is a few words, in both languages, in
/// each plural form and with each reason: the detail lives in each app's
/// review, never under a button. Fails on a note that tells the whole
/// story again.
#[test]
fn every_sentence_under_a_button_or_on_a_row_is_a_few_words() {
    let sentences = [
        keys::UPDATES_QUEUE_NOTE,
        keys::UPDATES_QUEUE_NOTE_COMMUNITY,
        keys::UPDATES_QUEUE_NOTE_COMMUNITY_ELSEWHERE,
        keys::UPDATES_LEFT_OUT_ONLY,
        keys::UPDATES_LEFT_OUT_COMMUNITY,
        keys::UPDATES_COMMUNITY_POINTER,
        keys::UPDATES_COMMUNITY_ELSEWHERE,
    ];
    for lang in ["fr", "en"] {
        let i18n = I18n::builtin_for(lang);
        for key in sentences {
            for count in [1, 2, 25] {
                let text = i18n.t_count(key, count);
                assert!(
                    words(&text) <= SENTENCE_WORDS,
                    "{lang} {key:?} ({count}): {} words: {text}",
                    words(&text)
                );
            }
        }
        for why in [
            Exclusion::OtherRecipe,
            Exclusion::Recreated,
            Exclusion::Unknown,
            Exclusion::SyncRepo,
        ] {
            let text = skipped_text(why, &i18n);
            assert!(
                words(&text) <= SENTENCE_WORDS,
                "{lang} {why:?}: {} words: {text}",
                words(&text)
            );
        }
    }
}

/// What the screen draws, built through the model's own functions in the
/// heaviest states (the queue note with what it leaves out, the system's
/// note with the community count, the group's note taking apps installed
/// outside the store, a row with where it comes from and why it is left
/// out), stays within what stacks: under a button, the lines of its note;
/// on a row, its note.
#[test]
fn the_notes_the_screen_draws_stay_a_few_words_even_stacked() {
    let heavy = [
        with_community(
            5,
            309,
            &[("zqxpaint", true), ("zqxtool", true), ("zqxhand", false)],
        ),
        elsewhere(3, 25, &["zqxedit"]),
        elsewhere(0, 25, &["zqxedit"]),
        {
            let mut mixed = elsewhere(0, 25, &["zqxedit"]);
            mixed.community.push(community_line("zqxmine", true));
            mixed
        },
    ];
    for lang in ["fr", "en"] {
        let i18n = I18n::builtin_for(lang);
        for pending in &heavy {
            for include_apps in [true, false] {
                let allowed = Allowed {
                    include_apps,
                    ..allowed(true, AurInstall::On)
                };
                for button in buttons(pending, allowed).shown {
                    let text = button.note_text(&i18n);
                    assert!(
                        words(&text) <= NOTE_WORDS,
                        "{lang} {:?}: {} words: {text}",
                        button.choice,
                        words(&text)
                    );
                }
            }
            for line in &pending.community {
                for aur in [AurInstall::On, AurInstall::Missing] {
                    let Some(note) = community_row_note(line, &i18n, aur) else {
                        continue;
                    };
                    assert!(
                        words(&note) <= NOTE_WORDS,
                        "{lang} {:?}: {} words: {note}",
                        line.provenance,
                        words(&note)
                    );
                }
            }
        }
        for why in [
            Exclusion::OtherRecipe,
            Exclusion::Recreated,
            Exclusion::Unknown,
            Exclusion::SyncRepo,
        ] {
            let line = CommunityLine {
                provenance: Provenance::Excluded(why),
                ..community_line("zqxedit", false)
            };
            let note = community_row_note(&line, &i18n, AurInstall::On).unwrap();
            assert!(
                words(&note) <= NOTE_WORDS,
                "{lang} {why:?}: {} words: {note}",
                words(&note)
            );
        }
    }
}
