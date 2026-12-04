//! The apps installed « pour tout le monde » on the Updates screen
//!: for an administrator's account, the apps of the system
//! installation from the system's Flathub are listed beside the person's
//! own, counted in the sidebar, and updated in the same single review,
//! their part through the system's run of the same pinned update.
//!
//! The window is the same bench as the card's tests: a sandbox system
//! whose fixture runner answers only the argv it was given (no Flatpak
//! starts), the system installation a folder of the sandbox, the runners
//! a script's or a fixture's. Nothing reaches the desktop, polkit or the
//! network.
//!
//! The next tests: no Flatpak update is read at all, the
//! person's remotes and the system's Flathub alike, for an account that
//! answered « Pas maintenant » to the Flathub offer. The last ones:
//! a list read before that answer goes with it.

use iced_test::Simulator;

use super::*;
use crate::backend::traits::{UpdateScope, Updater};
use crate::ident::FlatpakRef;
use crate::ui::updates::model::{FlatpakListed, FlatpakLists};

const FIREFOX_REF: &str = "app/org.mozilla.firefox/x86_64/stable";
const FIREFOX_NEW: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

/// `flatpak info --system --show-metadata` and `remote-info --system
/// --show-metadata` of Firefox, the same before and after: no permission
/// added. Written by hand in the shape Flatpak prints.
const FIREFOX_METADATA: &str = "\
[Application]
name=org.mozilla.firefox
runtime=org.freedesktop.Platform/x86_64/24.08
sdk=org.freedesktop.Sdk/x86_64/24.08
command=firefox

[Context]
shared=network;ipc;
sockets=x11;wayland;pulseaudio;fallback-x11;
devices=dri;
";

/// What the screen says of each line in Advanced, in French.
const FOR_YOU: &str = "Mise à jour disponible · pour vous";
const FOR_EVERYONE: &str = "Mise à jour disponible · pour tout le monde";

fn firefox_ref() -> FlatpakRef {
    FIREFOX_REF.parse().unwrap()
}

/// `run` in the system installation: its system run.
fn everyone(run: FlatpakArgv) -> FlatpakArgv {
    run.in_scope(FlatpakInstallation::System)
        .expect("a form with a run for everyone")
}

/// What Flatpak answers, in the system installation, when Firefox (installed
/// for everyone from the system's Flathub) has an update: the list of that
/// remote's updates, its refs, the commit it offers and both metadata.
fn firefox_update_answers() -> Vec<(FlatpakArgv, String)> {
    vec![
        (
            everyone(FlatpakArgv::ListUpdatesOf { origin: flathub() }),
            format!("{FIREFOX_REF}\tflathub\n"),
        ),
        (
            everyone(FlatpakArgv::ListRemote { origin: flathub() }),
            format!("{FIREFOX_REF}\n"),
        ),
        (
            everyone(FlatpakArgv::RemoteCommit {
                origin: flathub(),
                reference: firefox_ref(),
            }),
            format!("{FIREFOX_NEW}\n"),
        ),
        (
            everyone(FlatpakArgv::RemoteMetadata {
                origin: flathub(),
                reference: firefox_ref(),
                commit: FIREFOX_NEW.parse().unwrap(),
            }),
            FIREFOX_METADATA.to_string(),
        ),
        (
            everyone(FlatpakArgv::InstalledMetadata {
                reference: firefox_ref(),
            }),
            FIREFOX_METADATA.to_string(),
        ),
    ]
}

/// A window where Maps is the person's own (Flathub, an update waits) and,
/// when `system` says so, Firefox is installed for everyone from the
/// system's Flathub; Flatpak answers Firefox's reads when `firefox_answers`.
/// The account is an administrator's when `admin`. Its runner is a
/// script's: it queues what it is given and runs nothing.
fn window(system: bool, firefox_answers: bool, admin: bool) -> (World, Script) {
    let mut answers = maps_update_answers();
    if firefox_answers {
        answers.extend(firefox_update_answers());
    }
    let mut world = launch(Setup {
        system: system.then_some(SYSTEM_FLATHUB),
        installed: USER_MAPS,
        answers,
        ..Setup::with_remotes(REMOTES_FLATHUB)
    });
    if system {
        deploy_system_firefox(&world);
    }
    let script = dress(&mut world, admin);
    (world, script)
}

/// What every window of these tests has on: the account (an administrator's
/// when `admin`), a script's runner, French, a catalog and the Updates
/// screen.
fn dress(world: &mut World, admin: bool) -> Script {
    world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(admin);
    let (runner, script) = scripted(Arc::clone(&world.bench.backend));
    world.bench.app.runners = Runners::Test(runner);
    let app = &mut world.bench.app;
    app.i18n = I18n::builtin_for("fr");
    app.lang_override = Some("fr".into());
    app.catalog = CatalogState::Ready(Arc::new(crate::ui::test_snapshot("fr")));
    app.browsing = Browsing::new(History::new(Route::Updates));
    script
}

/// The system's update the screen lists beside the Flatpak apps.
fn system_update() -> crate::backend::types::AvailableUpdate {
    crate::backend::types::AvailableUpdate {
        name: name("zqxlib"),
        source: SourceId::Pacman,
        from: "1.0-1".into(),
        to: "1.1-1".into(),
        kind: crate::backend::types::PackageKind::Unknown,
        origin: crate::backend::types::Origin::Repo("extra".parse().unwrap()),
    }
}

/// One round of reads, as the window makes it: the system's list
/// (`system`, `None` when it cannot be told), then the Flatpak apps' lists
/// from the source the window reads them from. The lists read.
fn read_round(world: &mut World, system: Option<updates::Pending>) -> FlatpakLists {
    let read = world.bench.app.updates_read;
    world
        .bench
        .send(Message::UpdatesRead(read, system.map(Arc::new)));
    let source = world
        .bench
        .app
        .flatpak_updates_source()
        .expect("Flathub is the person's: a source of updates");
    let lists = updates::model::read_flatpak(source.as_ref(), &CancelToken::new());
    world
        .bench
        .send(Message::FlatpakUpdatesRead(read, lists.clone()));
    lists
}

/// Whether the whole window, drawn at `level`, shows `text`.
fn shows(world: &mut World, level: Level, text: &str) -> bool {
    world.bench.app.level = level;
    Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1300.0, 800.0),
        world.bench.app.view(world.bench.app.window_id),
    )
    .find(text)
    .is_ok()
}

/// Every argv the fixture was asked, as words.
fn asked(exec: &FixtureExec) -> Vec<Vec<String>> {
    exec.queries()
        .into_iter()
        .map(|argv| {
            argv.into_iter()
                .map(|word| word.to_string_lossy().into_owned())
                .collect()
        })
        .collect()
}

/// (1) With an update waiting in each installation, the « Apps Flatpak »
/// list holds both: in Advanced, the person's line says « pour vous » and
/// the other « pour tout le monde »; the sidebar counts both. The system's
/// list was read by the system's runs of the person's reads (`--system`,
/// the one remote named), never by a list of every remote. Fails while the
/// apps installed for everyone are not listed, not counted, or not told
/// apart.
#[test]
fn an_app_for_you_and_one_for_everyone_are_listed_and_counted_together() {
    let (mut world, _script) = window(true, true, true);
    let lists = read_round(&mut world, Some(updates::Pending::default()));
    let names = |listed: &FlatpakListed| -> Vec<String> {
        match listed {
            FlatpakListed::Read(list) => list.iter().map(|u| u.name.to_string()).collect(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(names(&lists.mine), ["org.gnome.Maps"]);
    assert_eq!(names(&lists.everyone), ["org.mozilla.firefox"]);
    let pending = world.bench.app.updates.pending().expect("read").clone();
    assert_eq!(pending.flatpak_count(), 2);
    assert_eq!(pending.badge(), Some(2), "Maps and Firefox");

    assert!(shows(&mut world, Level::Advanced, "org.gnome.Maps"));
    assert!(shows(&mut world, Level::Advanced, "org.mozilla.firefox"));
    assert!(shows(&mut world, Level::Advanced, FOR_YOU));
    assert!(shows(&mut world, Level::Advanced, FOR_EVERYONE));
    // Basic says no installation word.
    assert!(!shows(&mut world, Level::Basic, FOR_EVERYONE));
    assert!(shows(&mut world, Level::Basic, "org.mozilla.firefox"));

    let words = asked(&world.exec);
    let list_of_one = everyone(FlatpakArgv::ListUpdatesOf { origin: flathub() }).argv();
    assert!(words.contains(&list_of_one), "{words:?}");
    let every_remote = {
        let mut argv = FlatpakArgv::ListUpdates.argv();
        argv[2] = "--system".to_string();
        argv
    };
    assert!(!words.contains(&every_remote), "{words:?}");
    // Reading changes nothing: no install, update or removal ran.
    assert!(
        !words.iter().any(|argv| argv
            .iter()
            .any(|w| w == "update" || w == "install" || w == "uninstall")),
        "{words:?}"
    );
}

/// (2) « Tout mettre à jour » with the system, Maps (for you) and Firefox
/// (for everyone) waiting opens ONE review, whose first line counts every
/// update and which lists both apps; nothing is queued before Confirm.
/// Confirm queues the system's plan and the Flatpak apps' one; that one's
/// steps, handed to Flatpak's runner over a fixture, ask for exactly the
/// person's `--user` update of Maps and the `--system` update of Firefox,
/// the system run of the same form (`SystemRun`, held by `check`). The
/// runners are a script's and a fixture's: nothing starts. Fails while the
/// review leaves Firefox out, counts the system alone, or runs either part
/// as anything else.
#[test]
fn update_everything_reviews_both_installations_once_and_runs_each_in_its_own() {
    let (mut world, _script) = window(true, true, true);
    read_round(
        &mut world,
        Some(updates::Pending {
            system: vec![system_update()],
            ..updates::Pending::default()
        }),
    );
    let pending = world.bench.app.updates.pending().expect("read").clone();
    assert_eq!(pending.badge(), Some(3), "the system, Maps and Firefox");

    let allowed = updates::Allowed {
        can_update: true,
        aur: crate::ui::page::AurInstall::Off,
        include_apps: true,
    };
    let everything = updates::buttons(&pending, allowed).shown.remove(0);
    assert_eq!(everything.choice, updates::Choice::Everything);
    world.bench.send(everything.press().expect("a press"));
    assert_eq!(world.bench.count(), 0);
    let review = world.bench.app.reviews.open().expect("the review").id();

    let system_plan = world
        .bench
        .backend
        .plan_update(&UpdateScope::All, &CancelToken::new())
        .expect("the sim plans the system's update");
    let system_count = system_plan
        .changes()
        .iter()
        .filter(|change| {
            !matches!(
                change.action,
                crate::backend::transaction::ChangeAction::Remove { .. }
            )
        })
        .count() as u64;
    world.bench.send(Message::Action(ActionMsg::Planned(
        review,
        Arc::new(Ok(system_plan)),
    )));
    // The Flatpak apps' plan, made by the source the press plans with.
    let source = world
        .bench
        .app
        .flatpak_plan_source()
        .expect("the apps of both installations");
    let flatpak_plan = plan_again(
        &Intent::Update(UpdateScope::All),
        &(Arc::clone(&source) as Arc<dyn Backend>),
        &CancelToken::new(),
    )
    .expect("Maps' and Firefox's updates are planned");
    world.bench.send(Message::Action(ActionMsg::PlannedBeside(
        review,
        Arc::new(Ok(flatpak_plan)),
    )));
    let i18n = I18n::builtin_for("fr");
    let open = world.bench.app.reviews.open().unwrap();
    assert_eq!(open.id(), review, "one review");
    let facts = review::facts::Facts::of(open, &i18n, Ok(()));
    assert_eq!(facts.title, "Tout mettre à jour");
    assert!(facts.can_confirm);
    assert_eq!(
        facts.headline,
        i18n.t_count(keys::REVIEW_UPDATE_SUMMARY, system_count + 2),
        "the first line counts the system's and both apps"
    );
    assert!(
        facts
            .notes
            .contains(&"Apps Flatpak\u{a0}: org.gnome.Maps, org.mozilla.firefox".to_string()),
        "{:?}",
        facts.notes
    );
    assert_eq!(world.bench.count(), 0, "nothing queued before Confirm");

    world
        .bench
        .send(Message::Action(ActionMsg::Confirm(review)));
    let actions: Vec<_> = world.bench.app.actions.view().actions().collect();
    assert_eq!(actions.len(), 2, "the system's and the Flatpak apps'");
    let flatpak = actions
        .iter()
        .find(|action| action.lane() == Lane::User(SourceId::Flatpak))
        .expect("the Flatpak apps' action");
    let subject = world
        .bench
        .app
        .actions
        .subject(flatpak.id())
        .expect("tracked");
    assert_eq!(subject.origin, Origin::FlatpakUpdates);
    let reviewed = flatpak.reviewed().expect("the plan reviewed").clone();

    let mine = FlatpakArgv::Update {
        reference: maps_ref(),
        commit: MAPS_NEW.parse().unwrap(),
    };
    let theirs = everyone(FlatpakArgv::Update {
        reference: firefox_ref(),
        commit: FIREFOX_NEW.parse().unwrap(),
    });
    let runs = FixtureExec::new()
        .answering_query(key(&mine), output(""))
        .answering_query(key(&theirs), output(""))
        .into_shared();
    let backend = world.bench.app.flatpak_backend().expect("Flatpak").clone();
    let for_everyone = crate::planner::flatpak_runner::ForEveryone {
        accounts: crate::admin::tests::accounts(true),
        root: backend.root().clone(),
        file_root: world.file_root.clone(),
    };
    let runner = Runners::Refuse.flatpak_runner(
        Arc::new(Exec::Fixture(Arc::clone(&runs))),
        None,
        Some(for_everyone),
        Arc::clone(&subject.planner.backend),
        &subject.intent,
    );
    let context = crate::planner::job::JobContext::with_sink(Arc::new(|_| {}));
    for step in reviewed.steps() {
        runner.run(step, &context).expect("the update ran");
    }
    assert_eq!(asked(&runs), [mine.argv(), theirs.argv()]);
    let system_argv: Vec<String> = [
        "/usr/bin/systemd-inhibit",
        "--what=sleep:shutdown",
        "--mode=block",
        "--who=Hyprnux Store",
        "--why=Updating apps",
        "--",
        "/usr/bin/flatpak",
        "update",
        "--system",
        "--noninteractive",
        "--assumeyes",
    ]
    .map(String::from)
    .into_iter()
    .chain([
        format!("--commit={FIREFOX_NEW}"),
        "--".to_string(),
        FIREFOX_REF.to_string(),
    ])
    .collect();
    assert_eq!(theirs.argv(), system_argv);
    assert!(mine.argv().contains(&"--user".to_string()));
    assert_eq!(
        crate::flatpak_argv::check(&system_argv),
        Ok(theirs.clone()),
        "the system run of the update, as the check reads it"
    );
    assert!(matches!(theirs, FlatpakArgv::System(_)));
}

/// (3) The list of the apps for everyone cannot be read (Flatpak does not
/// answer for the system installation): the « Apps Flatpak » group says so
/// in one plain line, and the person's app and the system's update are
/// still listed, counted and offered; « Tout » then plans the person's
/// apps alone. Fails while that failure hides the person's list or the
/// system's, or is not said.
#[test]
fn a_list_for_everyone_that_cannot_be_read_says_so_and_hides_nothing_else() {
    let (mut world, _script) = window(true, false, true);
    let lists = read_round(
        &mut world,
        Some(updates::Pending {
            system: vec![system_update()],
            ..updates::Pending::default()
        }),
    );
    assert_eq!(lists.everyone, FlatpakListed::Unread);
    let pending = world.bench.app.updates.pending().expect("read").clone();
    assert_eq!(pending.badge(), Some(2), "the system and Maps");
    assert!(!pending.is_empty());

    let line =
        "Apps pour tous\u{a0}: vérification impossible. Les autres mises à jour restent proposées.";
    assert!(shows(&mut world, Level::Basic, line));
    assert!(shows(&mut world, Level::Basic, "org.gnome.Maps"));
    assert!(
        shows(&mut world, Level::Basic, "SYSTÈME"),
        "the group header, in capitals"
    );
    assert!(shows(&mut world, Level::Basic, "Tout mettre à jour"));
    // The person's own list is not said to be unknown.
    let mine_unread = "Mises à jour Flatpak\u{a0}: vérification impossible pour l’instant. \
                       Les autres restent proposées.";
    assert!(!shows(&mut world, Level::Basic, mine_unread));

    let source = world
        .bench
        .app
        .flatpak_plan_source()
        .expect("the person's apps");
    let plan = source
        .plan_update(&UpdateScope::All, &CancelToken::new())
        .expect("Maps' update is planned");
    let runs: Vec<FlatpakInstallation> = plan
        .steps()
        .iter()
        .map(|step| step.flatpak().expect("a Flatpak step").run().scope())
        .collect();
    assert_eq!(runs, [FlatpakInstallation::User]);
}

/// (4) The system's list cannot be told: the screen says so, and the
/// « Apps Flatpak » group is still there with both apps and their own
/// button, « Mettre à jour les apps Flatpak », whose press opens their
/// review alone. Fails while an unknown system list hides the Flatpak apps.
#[test]
fn with_the_systems_list_unknown_the_flatpak_group_still_shows() {
    let (mut world, _script) = window(true, true, true);
    read_round(&mut world, None);
    assert!(matches!(world.bench.app.updates, updates::Listed::Unknown));
    assert!(shows(
        &mut world,
        Level::Basic,
        "Les mises à jour ne peuvent pas être lues pour l’instant"
    ));
    assert!(
        shows(&mut world, Level::Basic, "APPS FLATPAK"),
        "the group header, in capitals"
    );
    assert!(shows(&mut world, Level::Basic, "org.gnome.Maps"));
    assert!(shows(&mut world, Level::Basic, "org.mozilla.firefox"));
    assert!(shows(&mut world, Level::Advanced, FOR_EVERYONE));
    assert!(shows(
        &mut world,
        Level::Basic,
        "Mettre à jour les apps Flatpak"
    ));

    world.bench.app.level = Level::Basic;
    let sent = {
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1300.0, 800.0),
            world.bench.app.view(world.bench.app.window_id),
        );
        ui.click("Mettre à jour les apps Flatpak")
            .expect("the button can be pressed");
        ui.into_messages().collect::<Vec<_>>()
    };
    for message in sent {
        world.bench.send(message);
    }
    assert!(world.bench.app.reviews.open().is_some(), "their review");
    assert_eq!(world.bench.count(), 0, "nothing queued before Confirm");
}

/// (5) Without a system installation, or for an account that is not an
/// administrator's, nothing changes: the person's apps are listed and
/// planned as before, each line in Advanced says « pour vous », nothing is
/// said of the apps for everyone, and no run names the system
/// installation. Fails while the person's lines do not say whose they are,
/// or the system installation is read where it should not be.
#[test]
fn without_a_system_installation_or_an_administrator_nothing_changes() {
    for (system, admin) in [(false, true), (true, false)] {
        let label = format!("system {system}, administrator {admin}");
        let (mut world, _script) = window(system, true, admin);
        let lists = read_round(&mut world, Some(updates::Pending::default()));
        assert_eq!(lists.everyone, FlatpakListed::None, "{label}");
        let pending = world.bench.app.updates.pending().expect("read").clone();
        assert_eq!(pending.badge(), Some(1), "{label}: Maps alone");
        assert!(shows(&mut world, Level::Advanced, FOR_YOU), "{label}");
        assert!(!shows(&mut world, Level::Advanced, FOR_EVERYONE), "{label}");
        assert!(
            !shows(&mut world, Level::Advanced, "org.mozilla.firefox"),
            "{label}"
        );
        let source = world
            .bench
            .app
            .flatpak_plan_source()
            .expect("the person's apps");
        let plan = source
            .plan_update(&UpdateScope::All, &CancelToken::new())
            .expect("Maps' update is planned");
        assert_eq!(plan.steps().len(), 1, "{label}");
        let words = asked(&world.exec);
        assert!(
            !words.iter().flatten().any(|word| word == "--system"),
            "{label}: {words:?}"
        );
    }
}

// --- no Flathub read after « Pas maintenant » ---

/// An administrator's window where the person has no Flathub (the offer is
/// open: the card's system variant), Firefox is installed for everyone from
/// the system's Flathub and Flatpak answers Firefox's reads. `kept` is the
/// answer already in the state folder, written before anything reads it.
fn offered_window(kept: Option<Answer>) -> (World, Script) {
    let mut world = launch(Setup {
        system: Some(SYSTEM_FLATHUB),
        answers: firefox_update_answers(),
        ..Setup::nowhere()
    });
    deploy_system_firefox(&world);
    if let Some(answer) = kept {
        flathub_offer::write(&world.state, &OfferRecord { answer, at: 1 }).unwrap();
    }
    let script = dress(&mut world, true);
    (world, script)
}

/// One round of reads as [`read_round`] makes it, for a window that may
/// have nothing to read the Flatpak apps from: the window's own read then
/// starts nothing and empties the Flatpak lists, and `None` comes back.
fn read_round_if_any(world: &mut World, system: updates::Pending) -> Option<FlatpakLists> {
    let read = world.bench.app.updates_read;
    world
        .bench
        .send(Message::UpdatesRead(read, Some(Arc::new(system))));
    let Some(source) = world.bench.app.flatpak_updates_source() else {
        assert_eq!(world.bench.app.read_flatpak_updates(read).units(), 0);
        return None;
    };
    let lists = updates::model::read_flatpak(source.as_ref(), &CancelToken::new());
    world
        .bench
        .send(Message::FlatpakUpdatesRead(read, lists.clone()));
    Some(lists)
}

/// What the Updates screen says when Flatpak's lists are not read.
const FLATPAK_UNREAD_LINES: [&str; 2] = [
    "Mises à jour Flatpak\u{a0}: vérification impossible pour l’instant. \
     Les autres restent proposées.",
    "Apps pour tous\u{a0}: vérification impossible. Les autres mises à jour restent proposées.",
];

/// A round of reads in a window whose account said no to Flathub: Flatpak
/// is asked nothing (no `remote-ls`, the person's or the system's, no run
/// at all), no source of Flatpak updates or of their plan exists, the screen
/// has no Flatpak group and says nothing of one that cannot be read, and
/// the system's update is listed and counted all the same.
fn assert_no_flathub_read(world: &mut World, label: &str) {
    let before = asked(&world.exec);
    let lists = read_round_if_any(
        world,
        updates::Pending {
            system: vec![system_update()],
            ..updates::Pending::default()
        },
    );
    assert_eq!(lists, None, "{label}: nothing read");
    let words = asked(&world.exec);
    assert_eq!(words, before, "{label}: no run of Flatpak at all");
    assert!(
        !words.iter().flatten().any(|word| word == "remote-ls"),
        "{label}: {words:?}"
    );
    assert!(
        world.bench.app.flatpak_updates_source().is_none(),
        "{label}"
    );
    assert!(world.bench.app.flatpak_plan_source().is_none(), "{label}");
    assert_eq!(
        world.bench.app.flatpak.updates,
        FlatpakLists::default(),
        "{label}"
    );

    let pending = world.bench.app.updates.pending().expect("read").clone();
    assert_eq!(pending.flatpak_count(), 0, "{label}");
    assert_eq!(
        pending.badge(),
        Some(1),
        "{label}: the system's update alone"
    );
    assert!(shows(world, Level::Basic, "SYSTÈME"), "{label}");
    assert!(shows(world, Level::Basic, "Tout mettre à jour"), "{label}");
    assert!(!shows(world, Level::Basic, "APPS FLATPAK"), "{label}");
    assert!(
        !shows(world, Level::Advanced, "org.mozilla.firefox"),
        "{label}"
    );
    for line in FLATPAK_UNREAD_LINES {
        assert!(!shows(world, Level::Basic, line), "{label}: {line}");
    }
}

/// (6) A kept « Pas maintenant » (an earlier run's) on an administrator's
/// account whose system's Flathub already holds an app: the round of reads
/// starts no run of Flatpak, user or system, and the screen has no Flatpak
/// group, while the system's own update is listed as before. Fails while the
/// Updates screen still reads Flathub for an account that said no.
#[test]
fn after_a_kept_not_now_no_flathub_update_is_read_or_shown() {
    let (mut world, _script) = offered_window(Some(Answer::Declined));
    assert_eq!(world.card(), None);
    assert_eq!(
        world
            .bench
            .app
            .flathub_banner()
            .map(|banner| banner.variant),
        Some(CardVariant::SystemOnly),
        "the offer is still open, and was refused"
    );
    assert_no_flathub_read(&mut world, "kept");
}

/// (7) « Pas maintenant » or Escape in this run, with nothing kept for
/// Escape and the kept answer read before « Pas maintenant » written (so
/// only the run's own flag says no): the same, no Flatpak read, no Flatpak
/// group. Fails while the run's putting aside is not held for the updates.
#[test]
fn not_now_or_escape_in_this_run_stops_the_flathub_update_reads_too() {
    for (label, msg, kept) in [
        ("Not now", FlathubMsg::NotNow, Some(Answer::Declined)),
        ("Escape", FlathubMsg::Dismiss, None),
    ] {
        let (mut world, _script) = offered_window(None);
        assert_eq!(
            world.card().map(|card| card.variant),
            Some(CardVariant::SystemOnly),
            "{label}: the card is up, no answer"
        );
        world.press(msg);
        assert_eq!(world.answer(), kept, "{label}");
        assert_eq!(world.card(), None, "{label}");
        assert_no_flathub_read(&mut world, label);
    }
}

/// (8) The positive control: an account that ACCEPTED (a kept add) reads as
/// before, with the system's Flathub only or with its own Flathub too: the
/// system's list is read in the system installation, the apps are listed in
/// the Flatpak group. Fails while the guard is wider than a refusal.
#[test]
fn an_account_that_accepted_reads_its_flathub_updates_as_before() {
    let mine = {
        let (mut world, script) = window(true, true, true);
        flathub_offer::write(
            &world.state,
            &OfferRecord {
                answer: Answer::Added,
                at: 1,
            },
        )
        .unwrap();
        world.bench.app.browsing = Browsing::new(History::new(Route::Updates));
        (world, script)
    };
    let cases = [
        (
            "system's Flathub only",
            offered_window(Some(Answer::Added)),
            None,
        ),
        ("own Flathub too", mine, Some("org.gnome.Maps")),
    ];
    for (label, (mut world, _script), person) in cases {
        let lists = read_round_if_any(
            &mut world,
            updates::Pending {
                system: vec![system_update()],
                ..updates::Pending::default()
            },
        )
        .unwrap_or_else(|| panic!("{label}: a source of updates"));
        let names = |listed: &FlatpakListed| -> Vec<String> {
            match listed {
                FlatpakListed::Read(list) => list.iter().map(|u| u.name.to_string()).collect(),
                FlatpakListed::None => Vec::new(),
                other => panic!("{label}: {other:?}"),
            }
        };
        assert_eq!(names(&lists.everyone), ["org.mozilla.firefox"], "{label}");
        assert_eq!(
            names(&lists.mine),
            person.map(String::from).into_iter().collect::<Vec<_>>(),
            "{label}"
        );
        let words = asked(&world.exec);
        let list_of_one = everyone(FlatpakArgv::ListUpdatesOf { origin: flathub() }).argv();
        assert!(words.contains(&list_of_one), "{label}: {words:?}");
        assert!(world.bench.app.flatpak_plan_source().is_some(), "{label}");
        assert!(
            shows(&mut world, Level::Basic, "org.mozilla.firefox"),
            "{label}"
        );
        assert!(shows(&mut world, Level::Basic, "SYSTÈME"), "{label}");
    }
}

/// (9) A refusal kept at launch, then « Ajouter Flathub » on the banner and
/// an add that ends on Flathub in this run: the reads are back at once, in
/// the same run, though the kept answer read at launch still says no. Fails
/// while an account that just accepted has no Flatpak update until the next
/// launch.
#[test]
fn an_add_after_a_kept_not_now_brings_the_flathub_update_reads_back() {
    let (mut world, _script) = offered_window(Some(Answer::Declined));
    assert!(world.bench.app.flatpak_updates_source().is_none());
    world.press(FlathubMsg::Add);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Adding);
    assert!(
        world.bench.app.flatpak_updates_source().is_none(),
        "while the add runs"
    );
    world.press(added(Ok(user())));
    assert_eq!(world.bench.app.flathub_banner(), None);
    assert!(
        world.bench.app.flatpak_updates_source().is_some(),
        "the add ended on Flathub"
    );
}

// --- a list read before the answer goes with it ---

/// A round of reads while the card is up and nothing is kept, as the window
/// makes it at launch: the system's update is listed and Firefox, installed
/// for everyone, is listed and drawn in the Flatpak group. The lists read.
fn read_and_draw_firefox(world: &mut World, label: &str) -> FlatpakLists {
    let lists = read_round_if_any(
        world,
        updates::Pending {
            system: vec![system_update()],
            ..updates::Pending::default()
        },
    )
    .unwrap_or_else(|| panic!("{label}: the card is up, so Flathub is read"));
    assert!(
        matches!(&lists.everyone, FlatpakListed::Read(list) if list.len() == 1),
        "{label}: {lists:?}"
    );
    assert_eq!(world.bench.app.flatpak.updates, lists, "{label}");
    let pending = world.bench.app.updates.pending().expect("read").clone();
    assert_eq!(pending.flatpak_count(), 1, "{label}");
    assert_eq!(
        pending.badge(),
        Some(2),
        "{label}: the system's and Firefox"
    );
    assert!(shows(world, Level::Basic, "APPS FLATPAK"), "{label}");
    assert!(
        shows(world, Level::Advanced, "org.mozilla.firefox"),
        "{label}"
    );
    assert!(world.bench.app.flatpak_plan_source().is_some(), "{label}");
    lists
}

/// What the Updates screen is once the person said no to Flathub, with a
/// list read before: no Flatpak group and no Firefox, the lists back at
/// their default, nothing to plan, and the system's update still counted,
/// drawn and offered by « Tout mettre à jour ».
fn assert_list_gone_with_the_answer(world: &mut World, label: &str) {
    assert_eq!(
        world.bench.app.flatpak.updates,
        FlatpakLists::default(),
        "{label}: the lists are back at their default"
    );
    assert!(world.bench.app.flatpak_plan_source().is_none(), "{label}");
    let pending = world.bench.app.updates.pending().expect("read").clone();
    assert_eq!(pending.flatpak_lists(), FlatpakLists::default(), "{label}");
    assert_eq!(pending.flatpak_count(), 0, "{label}");
    assert_eq!(
        pending.badge(),
        Some(1),
        "{label}: the system's update alone"
    );
    assert!(!shows(world, Level::Basic, "APPS FLATPAK"), "{label}");
    assert!(
        !shows(world, Level::Advanced, "org.mozilla.firefox"),
        "{label}"
    );
    assert!(shows(world, Level::Basic, "SYSTÈME"), "{label}");
    assert!(shows(world, Level::Basic, "Tout mettre à jour"), "{label}");
}

/// (10) A Flatpak list read while the card was up (Firefox for everyone,
/// drawn in the Flatpak group), then « Pas maintenant »: the list goes with
/// the answer, with no other read: no Flatpak group, no Firefox, the lists
/// at their default, the system's update still counted and drawn. Fails
/// while the list read before the answer stays on the Updates screen.
#[test]
fn not_now_clears_a_flatpak_list_read_while_the_card_was_up() {
    let (mut world, _script) = offered_window(None);
    read_and_draw_firefox(&mut world, "before");
    let before = asked(&world.exec);
    world.press(FlathubMsg::NotNow);
    assert_eq!(world.card(), None);
    assert_eq!(world.answer(), Some(Answer::Declined));
    assert_list_gone_with_the_answer(&mut world, "Not now");
    assert_eq!(asked(&world.exec), before, "clearing reads nothing");
}

/// (11) The same with Escape while the card shows: it keeps nothing, and the
/// list read before goes all the same. Fails while it stays.
#[test]
fn escape_clears_a_flatpak_list_read_while_the_card_was_up() {
    let (mut world, _script) = offered_window(None);
    read_and_draw_firefox(&mut world, "before");
    let before = asked(&world.exec);
    world.press(FlathubMsg::Dismiss);
    assert_eq!(world.card(), None);
    assert_eq!(world.answer(), None, "Escape keeps nothing");
    assert_list_gone_with_the_answer(&mut world, "Escape");
    assert_eq!(asked(&world.exec), before, "clearing reads nothing");
}

/// (12) The control: an account that accepts keeps its list. « Ajouter
/// Flathub » while the list is drawn, then the add's end on Flathub: the
/// list read before is neither reset nor hidden. A press of Escape or « Pas
/// maintenant » while the add runs answers nothing and keeps it too.
#[test]
fn an_add_keeps_the_flatpak_list_read_while_the_card_was_up() {
    let (mut world, _script) = offered_window(None);
    let lists = read_and_draw_firefox(&mut world, "before");
    world.press(FlathubMsg::Add);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Adding);
    for msg in [FlathubMsg::Dismiss, FlathubMsg::NotNow] {
        world.press(msg);
        assert_eq!(world.bench.app.flatpak.updates, lists, "while the add runs");
    }
    world.press(added(Ok(user())));
    assert_eq!(world.bench.app.flathub_banner(), None);
    assert_eq!(world.bench.app.flatpak.updates, lists, "after the add");
    let pending = world.bench.app.updates.pending().expect("read").clone();
    assert_eq!(pending.flatpak_lists(), lists);
    assert_eq!(pending.badge(), Some(2), "the system's and Firefox");
    assert!(shows(&mut world, Level::Basic, "APPS FLATPAK"));
    assert!(shows(&mut world, Level::Advanced, "org.mozilla.firefox"));
}

/// (13) A Flatpak read that was still running when the person said no comes
/// back after the answer: it is dropped, so the list it holds does not come
/// back on the Updates screen. Fails while a late read puts it back.
#[test]
fn a_flatpak_read_that_ends_after_not_now_is_dropped() {
    for (label, msg) in [
        ("Not now", FlathubMsg::NotNow),
        ("Escape", FlathubMsg::Dismiss),
    ] {
        let (mut world, _script) = offered_window(None);
        let read = world.bench.app.updates_read;
        world.bench.send(Message::UpdatesRead(
            read,
            Some(Arc::new(updates::Pending {
                system: vec![system_update()],
                ..updates::Pending::default()
            })),
        ));
        let source = world
            .bench
            .app
            .flatpak_updates_source()
            .expect("the card is up, so Flathub is read");
        let late = updates::model::read_flatpak(source.as_ref(), &CancelToken::new());
        assert!(matches!(&late.everyone, FlatpakListed::Read(list) if list.len() == 1));
        world.press(msg);
        world.bench.send(Message::FlatpakUpdatesRead(read, late));
        assert_list_gone_with_the_answer(&mut world, label);
    }
}
