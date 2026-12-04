use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::backend::pacman::backend::probe;
use crate::backend::pacman::index::{InstalledRow, OfferedRow};
use crate::backend::pacman::questions::ShownText;
use crate::backend::types::InstallReason;
use crate::catalog::appstream::{self, Origin};
#[cfg(feature = "net")]
use crate::catalog::budget::{IndexTally, INDEX_BYTES_PER_DOC};
use crate::catalog::search::Disclosure;
use crate::catalog::swcatalog::{self, CollectionName};
use crate::ident::AppId;
use crate::test_support::{catalog_root, catalog_rows, conf_dump_all, pacman_sandbox, TestPkg};

const GUARD: Duration = Duration::from_secs(20);

fn lang(text: &str) -> Lang {
    text.parse().unwrap()
}

fn app_id(text: &str) -> ItemId {
    DocId::App(text.parse::<AppId>().unwrap())
}

fn fixture(lang_tag: &str) -> Snapshot {
    let mut catalog = swcatalog::read(&catalog_root());
    catalog.retain_language(&lang(lang_tag));
    Snapshot::build(&catalog_rows(), &catalog, &lang(lang_tag), 1, None)
}

fn names(snapshot: &Snapshot, list: &[usize]) -> Vec<String> {
    list.iter()
        .map(|at| snapshot.items[*at].name.clone())
        .collect()
}

fn row(name: &str, offered: Option<&str>, installed: Option<(&str, u64)>) -> PackageRow {
    PackageRow {
        name: name.parse().unwrap(),
        offered: offered.map(|version| OfferedRow {
            repo: "extra".parse().unwrap(),
            version: Some(ShownText::new(version)),
            summary: Some(ShownText::new("A public test package")),
            download_bytes: None,
            installed_bytes: None,
            licenses: Vec::new(),
            build_date: None,
            pinned: true,
            url: None,
        }),
        installed: installed.map(|(version, date)| InstalledRow {
            version: ShownText::new(version),
            reason: InstallReason::Explicit,
            summary: None,
            installed_bytes: None,
            install_date: Some(date),
            licenses: Vec::new(),
            build_date: None,
            update: false,
        }),
    }
}

/// `row`, which the index says a full upgrade takes to its offer.
fn updating(mut row: PackageRow) -> PackageRow {
    row.installed.as_mut().unwrap().update = true;
    row
}

/// A folder-less catalog with one desktop application per package.
fn apps_catalog(packages: &[&str]) -> SwCatalog {
    let components: String = packages
        .iter()
        .map(|package| {
            format!(
                "<component type=\"desktop-application\"><id>org.example.{package}</id>\
                 <name>{package}</name><pkgname>{package}</pkgname>\
                 <categories><category>Utility</category></categories></component>"
            )
        })
        .collect();
    let xml = format!("<components version=\"1.0\">{components}</components>");
    SwCatalog {
        state: State::Present,
        collections: vec![(
            CollectionName::parse("extra.xml").unwrap(),
            appstream::parse(xml.as_bytes(), &Origin::default()).unwrap(),
        )],
        unread: Vec::new(),
    }
}

fn no_catalog() -> SwCatalog {
    SwCatalog {
        state: State::Missing,
        collections: Vec::new(),
        unread: Vec::new(),
    }
}

#[test]
fn the_fixture_snapshot_lists_each_item_where_the_screens_need_it() {
    let snapshot = fixture("fr");
    assert_eq!(snapshot.items.len(), 9);
    assert_eq!(snapshot.counts.packages, 9);
    assert_eq!(
        (
            snapshot.counts.apps,
            snapshot.counts.tools,
            snapshot.counts.system
        ),
        (5, 0, 4)
    );
    assert_eq!(snapshot.counts.search_docs, 9);
    assert!(matches!(snapshot.appstream, State::Present));

    // Installed: Firefox on purpose; the font and zlib as system components.
    assert_eq!(names(&snapshot, &snapshot.installed.apps), ["Firefox"]);
    assert!(snapshot.installed.tools.is_empty());
    let system: Vec<(SystemGroup, Vec<String>)> = snapshot
        .installed
        .system
        .iter()
        .map(|(group, list)| (*group, names(&snapshot, list)))
        .collect();
    assert_eq!(system.len(), 2);
    assert_eq!(system[0].0, SystemGroup::Fonts);
    assert_eq!(system[1], (SystemGroup::Other, vec!["zlib".to_string()]));
    assert_eq!(names(&snapshot, &snapshot.recent), ["Firefox"]);

    // The categories, in the snapshot's language.
    let category = |c: Category| names(&snapshot, &snapshot.by_category[c.index()]);
    assert_eq!(category(Category::Internet), ["Firefox"]);
    assert_eq!(category(Category::Graphics), ["Éditeur d’image GIMP"]);
    assert_eq!(category(Category::Video).len(), 1);
    assert_eq!(category(Category::Games).len(), 1);
    assert_eq!(category(Category::Development).len(), 1);
    assert!(category(Category::Office).is_empty());

    let firefox = snapshot.item(&app_id("org.mozilla.firefox")).unwrap();
    assert_eq!(firefox.card, Card::Open);
    assert_eq!(firefox.stock_icon.as_ref().unwrap().as_str(), "firefox");
    let cached = firefox.cached_icons.as_deref().unwrap();
    assert_eq!(cached.origin.as_str(), "archlinux-arch-extra");
    assert_eq!(cached.icons.len(), 3);
    assert!(!firefox.summary.is_empty() && !firefox.description.is_empty());
    let vlc = snapshot.item(&app_id("org.videolan.vlc")).unwrap();
    assert_eq!((vlc.card, vlc.installed), (Card::Install, false));
    assert_eq!(vlc.system_group, None);

    // The search index holds the same items.
    let hits = snapshot.search.search("firefox", Disclosure::Basic, 3);
    assert_eq!(hits.main[0].id, app_id("org.mozilla.firefox"));
}

#[test]
fn the_same_inputs_in_another_order_give_the_same_snapshot() {
    let mut rows = catalog_rows();
    let catalog = swcatalog::read(&catalog_root());
    let first = Snapshot::build(&rows, &catalog, &lang("de"), 1, None);
    rows.reverse();
    let mut reversed = swcatalog::read(&catalog_root());
    reversed.collections.reverse();
    let second = Snapshot::build(&rows, &reversed, &lang("de"), 1, None);
    assert_eq!(first.items, second.items);
    assert_eq!(first.installed, second.installed);
    assert_eq!(first.by_category, second.by_category);
    assert_eq!(first.recent, second.recent);
    assert_eq!(first.counts, second.counts);
}

/// The card follows the index's own rule (the one the Updates screen
/// lists by: [`InstalledRow::update`]), never a comparison of its own: a
/// newer version on offer that the index does not take (an unread
/// repository before it, `IgnorePkg`) is no update. The versions' rules are
/// the index's tests.
#[test]
fn the_card_is_update_only_when_the_index_says_the_upgrade_takes_it() {
    let rows = [
        row("current", Some("2-1"), Some(("2-1", 1))),
        updating(row("behind", Some("2-1"), Some(("1-1", 1)))),
        updating(row("epoch-new", Some("1:1.0-1"), Some(("2.0-1", 1)))),
        // Newer on offer, but the index cannot say a full upgrade takes it.
        row("doubtful", Some("2-1"), Some(("1-1", 1))),
        row("gone", None, Some(("1-1", 1))),
        row("offered", Some("1-1"), None),
    ];
    let snapshot = Snapshot::build(&rows, &no_catalog(), &lang("en"), 1, None);
    let card = |name: &str| {
        let repo = (name != "gone").then(|| "extra".parse().unwrap());
        let key = PackageKey::Pacman {
            repo,
            name: name.parse().unwrap(),
        };
        snapshot.item(&DocId::Package(key)).unwrap().card
    };
    assert_eq!(card("current"), Card::Open);
    assert_eq!(card("behind"), Card::Update);
    assert_eq!(card("epoch-new"), Card::Update);
    assert_eq!(card("doubtful"), Card::Open);
    assert_eq!(card("gone"), Card::Open);
    assert_eq!(card("offered"), Card::Install);
    assert_eq!(snapshot.counts.updates, 2);
}

#[test]
fn recent_holds_the_last_installed_apps_newest_first_and_no_more_than_its_bound() {
    let packages: Vec<String> = (0..MAX_RECENT + 3).map(|n| format!("app{n:02}")).collect();
    let names_ref: Vec<&str> = packages.iter().map(String::as_str).collect();
    let mut rows: Vec<PackageRow> = names_ref
        .iter()
        .enumerate()
        .map(|(n, name)| row(name, Some("1-1"), Some(("1-1", 100 + n as u64))))
        .collect();
    // An installed system component is never recent.
    rows.push(row("zlib", Some("1-1"), Some(("1-1", 999))));
    let snapshot = Snapshot::build(&rows, &apps_catalog(&names_ref), &lang("en"), 1, None);
    let recent = names(&snapshot, &snapshot.recent);
    assert_eq!(recent.len(), MAX_RECENT);
    assert_eq!(recent[0], "app14");
    assert_eq!(recent[MAX_RECENT - 1], "app03");
    assert_eq!(
        snapshot.by_category[Category::Utilities.index()].len(),
        packages.len()
    );
}

#[test]
fn app_details_are_there_only_when_the_appstream_data_gave_components() {
    assert!(fixture("en").has_app_details());
    let rows = [row("pkg", Some("1-1"), None)];
    let missing = Snapshot::build(&rows, &no_catalog(), &lang("en"), 1, None);
    assert!(!missing.has_app_details());
    // A folder that exists but holds nothing is as good as a missing one.
    let empty = Snapshot::build(&rows, &apps_catalog(&[]), &lang("en"), 1, None);
    assert!(matches!(empty.appstream, State::Present));
    assert!(!empty.has_app_details());
}

#[test]
fn an_item_has_the_size_on_disk_of_its_packages_or_none() {
    let mut installed = row("sized", Some("1-1"), Some(("1-1", 1)));
    installed.installed.as_mut().unwrap().installed_bytes = Some(88_900_000);
    // Not installed: the size it would take.
    let mut offered = row("offered", Some("1-1"), None);
    offered.offered.as_mut().unwrap().installed_bytes = Some(2_000);
    // A size the database did not give is no size, not zero.
    let unknown = row("unknown", Some("1-1"), Some(("1-1", 2)));
    let snapshot = Snapshot::build(
        &[installed, offered, unknown],
        &apps_catalog(&["sized", "offered", "unknown"]),
        &lang("en"),
        1,
        None,
    );
    let size = |name: &str| {
        snapshot
            .item(&app_id(&format!("org.example.{name}")))
            .unwrap()
            .size_bytes
    };
    assert_eq!(size("sized"), Some(88_900_000));
    assert_eq!(size("offered"), Some(2_000));
    assert_eq!(size("unknown"), None);
}

#[test]
fn a_system_component_falls_in_a_group_by_its_type_then_its_name() {
    let rows: Vec<PackageRow> = [
        "ttf-dejavu",
        "noto-fonts",
        "nvidia-utils",
        "linux-firmware",
        "jre-openjdk",
        "python",
        "fontconfig",
        "glibc",
        "libpng",
        "gtk4-libs",
        "lib32-glibc",
        "libreoffice-fresh",
        "gcc",
        "cmake",
        "libva-mesa-driver",
    ]
    .into_iter()
    .map(|name| row(name, Some("1-1"), Some(("1-1", 1))))
    .collect();
    let snapshot = Snapshot::build(&rows, &no_catalog(), &lang("en"), 1, None);
    let group = |group| names(&snapshot, &snapshot.installed.system[&group]);
    assert_eq!(group(SystemGroup::Fonts), ["noto-fonts", "ttf-dejavu"]);
    assert_eq!(
        group(SystemGroup::Drivers),
        ["libva-mesa-driver", "linux-firmware", "nvidia-utils"]
    );
    assert_eq!(group(SystemGroup::Runtimes), ["jre-openjdk", "python"]);
    // `lib` is a prefix, not a rule: an office suite is not a library.
    assert_eq!(
        group(SystemGroup::Other),
        ["fontconfig", "glibc", "libreoffice-fresh"]
    );
    // Libraries and developer tools are their own group, not Other.
    assert_eq!(
        group(SystemGroup::LibrariesAndTools),
        ["cmake", "gcc", "gtk4-libs", "lib32-glibc", "libpng"]
    );
    // A font by its AppStream type, whatever its package is called.
    let fixture = fixture("en");
    let cantarell = fixture.item(&app_id("org.gnome.cantarell")).unwrap();
    assert_eq!(cantarell.system_group, Some(SystemGroup::Fonts));
}

#[test]
fn an_index_that_failed_gives_the_catalog_alone_and_says_why() {
    let catalog = swcatalog::read(&catalog_root());
    let snapshot = Snapshot::build(&[], &catalog, &lang("en"), 0, Some("locked"));
    assert_eq!(snapshot.index_error, Some("locked"));
    assert!(snapshot.items.is_empty());
    assert_eq!(snapshot.counts.components_dropped, 6);
}

#[test]
fn no_item_is_endorsed_until_the_editorial_data_says_so() {
    let snapshot = fixture("en");
    assert!(snapshot.items.iter().all(|item| item.endorsement.is_none()));
}

#[test]
fn a_listing_says_the_picks_toggle_is_offered_only_when_the_snapshot_holds_a_pick() {
    let mut snapshot = fixture("en");
    let query = ListQuery::new(crate::catalog::listing::Context::Category);
    let all: Vec<usize> = (0..snapshot.items.len()).collect();
    assert!(!snapshot.has_picks());
    assert!(!snapshot.list(&query, &all).counts.picks_offered);
    snapshot.items[0].endorsement = Some(Endorsement::Pick);
    assert!(snapshot.has_picks());
    assert!(snapshot.list(&query, &all).counts.picks_offered);
    // Whatever the candidates are, even none: the snapshot holds the pick.
    assert!(snapshot.list(&query, &[]).counts.picks_offered);
}

#[test]
fn a_snapshot_prints_counts_and_never_its_items() {
    let printed = format!("{:?}", fixture("en"));
    for name in ["firefox", "zlib", "Firefox", "cantarell"] {
        assert!(!printed.contains(name), "{printed}");
    }
}

/// A builder over a sandbox that offers GIMP, whose name is translated in
/// the fixture catalog.
struct Bench {
    sandbox: crate::test_support::PacmanSandbox,
    handle: Option<SnapshotHandle>,
    snapshots: mpsc::Receiver<Arc<Snapshot>>,
    /// Disconnected once the thread has ended (its `send` dropped).
    ended: mpsc::Receiver<()>,
}

fn gimp() -> TestPkg {
    TestPkg::sync("gimp", "3.0-1", "GNU Image Manipulation Program")
}

fn bench(label: &str) -> Bench {
    bench_with(label, Arc::new(AurSource::none()))
}

fn bench_with(label: &str, aur: Arc<AurSource>) -> Bench {
    bench_listing(label, &["extra"], aur)
}

/// [`bench_with`] with `pacman-conf` listing `repos`, in this order: only
/// `extra` has a database.
fn bench_listing(label: &str, repos: &[&str], aur: Arc<AurSource>) -> Bench {
    let sandbox = pacman_sandbox(label, &[("extra", &[gimp()])], &[]);
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_all(repos),
    )
    .unwrap();
    let (sent, snapshots) = mpsc::channel();
    let (alive, ended) = mpsc::channel::<()>();
    let handle = spawn(
        backend,
        Arc::new(AppStreamSource::qa(catalog_root().swcatalog_xml_dir())),
        Arc::new(EditorialSource::system(&sandbox.root)),
        aur,
        lang("fr"),
        move |snapshot| {
            let _alive = &alive;
            sent.send(snapshot).is_ok()
        },
    )
    .unwrap();
    Bench {
        sandbox,
        handle: Some(handle),
        snapshots,
        ended,
    }
}

fn gimp_name(snapshot: &Snapshot) -> &str {
    &snapshot.item(&app_id("org.gimp.GIMP")).unwrap().name
}

fn assert_ended(ended: &mpsc::Receiver<()>) {
    assert_eq!(
        ended.recv_timeout(GUARD),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}

#[test]
fn the_builder_delivers_then_rebuilds_on_a_language_change_and_a_pacman_change() {
    let bench = bench("snapshot-builder");
    let first = bench
        .snapshots
        .recv_timeout(GUARD)
        .expect("a first snapshot");
    assert_eq!(first.lang, lang("fr"));
    assert_eq!(gimp_name(&first), "Éditeur d’image GIMP");
    assert_eq!(first.counts.packages, 1);

    // The language first, while pacman's files are quiet: only the wake of
    // `set_language` can bring this snapshot.
    let handle = bench.handle.as_ref().unwrap();
    // The same language again asks for nothing...
    handle.set_language(lang("fr"));
    assert_eq!(handle.language_requests(), 0);
    // ...and another one is the barrier: every build sends, in order, so
    // the snapshots up to the first in pt-BR are every build since.
    handle.set_language(lang("pt-BR"));
    assert_eq!(handle.language_requests(), 1);
    let mut builds = 0;
    let translated = loop {
        let next = bench.snapshots.recv_timeout(GUARD).expect("a rebuild");
        builds += 1;
        if next.lang == lang("pt-BR") {
            break next;
        }
    };
    assert_eq!(builds, 1, "the same-language call built too");
    assert_eq!(
        gimp_name(&translated),
        "Programa de manipulação de imagem do GNU"
    );
    assert_eq!(translated.generation, first.generation);

    bench.sandbox.replace_db(
        "extra",
        &[gimp(), TestPkg::sync("vlc", "3.0-1", "A media player")],
    );
    let after = loop {
        let next = bench.snapshots.recv_timeout(GUARD).expect("a rebuild");
        if next.counts.packages == 2 {
            break next;
        }
    };
    assert!(after.generation > first.generation);
    assert_eq!(after.lang, lang("pt-BR"));
    assert!(after.item(&app_id("org.videolan.vlc")).is_some());
}

#[test]
fn the_builder_shows_the_aur_only_while_browse_is_on_and_follows_its_archive() {
    use crate::aur::fixture::{archive, entry, keep};
    use crate::cache_dir::CacheDir;
    let scratch = crate::test_support::Scratch::new("snapshot-aur-cache");
    let cache = CacheDir::Sandbox(scratch.path().join("cache"));
    keep(&cache, &archive(&[entry("aurpaint", "Paint program")]));
    let bench = bench_with("snapshot-aur", Arc::new(AurSource::of(cache.clone())));
    let first = bench
        .snapshots
        .recv_timeout(GUARD)
        .expect("a first snapshot");
    assert!(
        first.community.is_none(),
        "off: the kept archive is not read"
    );
    let handle = bench.handle.as_ref().unwrap();

    let next_until = |done: &dyn Fn(&Snapshot) -> bool| loop {
        let next = bench.snapshots.recv_timeout(GUARD).expect("a rebuild");
        if done(&next) {
            break next;
        }
    };
    let community_len = |snapshot: &Snapshot| snapshot.community.as_ref().map(|c| c.items.len());

    handle.set_browse(true);
    let shown = next_until(&|snapshot| snapshot.community.is_some());
    assert_eq!(community_len(&shown), Some(1));
    let id = shown.community.as_ref().unwrap().items[0].id.clone();
    // Apart from the catalog's own items, yet its page opens.
    assert!(!shown.by_id.contains_key(&id));
    assert!(shown.items.iter().all(|item| !item.is_community()));
    assert!(shown.item(&id).is_some_and(Item::is_community));
    assert_eq!(shown.counts.packages, first.counts.packages);

    // A new archive renamed in is read.
    keep(
        &cache,
        &archive(&[entry("aurpaint", "x"), entry("aurnotes", "y")]),
    );
    next_until(&|snapshot| community_len(snapshot) == Some(2));

    // With the AUR enabled, a variant of a catalog app joins it, and only
    // then.
    let mut official = gimp();
    official.desc.push_str("%URL%\nhttps://www.gimp.org/\n\n");
    bench.sandbox.replace_db("extra", &[official]);
    let bin =
        entry("gimp-bin", "x").replace("https://example.org/gimp-bin", "https://www.gimp.org");
    keep(&cache, &archive(&[bin]));
    let variant = DocId::Package(PackageKey::Aur {
        name: "gimp-bin".parse().unwrap(),
    });
    let apart = next_until(&|snapshot| snapshot.item(&variant).is_some_and(Item::is_community));
    assert!(apart.links.by_item.is_empty());
    handle.set_link(true);
    let joined = next_until(&|snapshot| !snapshot.links.by_item.is_empty());
    let app = joined.item(&variant).unwrap();
    assert!(!app.is_community());
    assert!(app
        .sources
        .iter()
        .any(|offer| offer.source == SourceId::Aur));
    handle.set_link(false);
    next_until(&|snapshot| snapshot.links.by_item.is_empty() && snapshot.community.is_some());

    // Off again: dropped, and the page is gone.
    handle.set_browse(false);
    let hidden = next_until(&|snapshot| snapshot.community.is_none());
    assert!(hidden.item(&id).is_none());
}

/// No archive is calm: nothing to say. A file kept under its name that the
/// reader will not open is said once, as refused, and ends when it goes or
/// a good archive replaces it.
#[test]
fn an_archive_kept_that_cannot_be_opened_is_shown_refused() {
    use crate::aur::fixture::{archive, entry, keep, keep_link};
    let scratch = crate::test_support::Scratch::new("snapshot-aur-unopened");
    let cache = crate::cache_dir::CacheDir::Sandbox(scratch.path().join("cache"));
    let aur = AurSource::of(cache.clone());
    let en = lang("en");
    let mut shown = Shown::default();
    assert!(!shown.follow(true, &aur, &en), "none: nothing changed");
    assert!(!shown.refused());

    keep_link(&cache, scratch.path());
    assert!(shown.follow(true, &aur, &en), "kept, and not opened");
    assert!(shown.refused());
    assert!(shown.community.is_none());
    assert!(!shown.follow(true, &aur, &en), "the same: said once");
    assert!(shown.refused());

    // A good archive renamed over it: read, and no longer refused.
    keep(&cache, &archive(&[entry("aurpaint", "Paint")]));
    assert!(shown.follow(true, &aur, &en));
    assert!(!shown.refused());
    assert!(shown.community.is_some());

    // Unopened again, then gone: calm again.
    keep_link(&cache, scratch.path());
    assert!(shown.follow(true, &aur, &en));
    assert!(shown.refused());
    std::fs::remove_file(crate::aur::cache::archive_path(&cache).unwrap()).unwrap();
    assert!(shown.follow(true, &aur, &en));
    assert!(!shown.refused());
    // Off: nothing is read, nothing is said.
    keep_link(&cache, scratch.path());
    assert!(!shown.follow(false, &aur, &en));
    assert!(!shown.refused());
}

/// The same through the builder's inotify watch: with nothing shown yet,
/// a file renamed in under the archive's name that the builder cannot
/// open still brings a snapshot, which says it refused it.
#[test]
fn the_builder_says_so_when_the_archive_kept_cannot_be_opened() {
    use crate::aur::fixture::keep_link;
    let scratch = crate::test_support::Scratch::new("snapshot-aur-unopened-watch");
    let cache = crate::cache_dir::CacheDir::Sandbox(scratch.path().join("cache"));
    let bench = bench_with(
        "snapshot-aur-unopened",
        Arc::new(AurSource::of(cache.clone())),
    );
    let first = bench
        .snapshots
        .recv_timeout(GUARD)
        .expect("a first snapshot");
    assert!(!first.aur_refused);
    bench.handle.as_ref().unwrap().set_browse(true);
    keep_link(&cache, scratch.path());
    let refused = loop {
        let next = bench
            .snapshots
            .recv_timeout(GUARD)
            .expect("a snapshot that says the archive is refused");
        if next.aur_refused {
            break next;
        }
    };
    assert!(refused.community.is_none());
}

#[test]
fn the_builder_ends_when_nobody_listens_or_the_handle_is_dropped() {
    let Bench {
        sandbox: _sandbox,
        handle,
        snapshots,
        ended,
    } = bench("snapshot-no-listener");
    snapshots.recv_timeout(GUARD).expect("a first snapshot");
    drop(snapshots);
    // The next build finds nobody and the thread ends.
    handle.as_ref().unwrap().set_language(lang("de"));
    assert_ended(&ended);

    let Bench {
        sandbox: _sandbox,
        handle,
        snapshots,
        ended,
    } = bench("snapshot-dropped");
    snapshots.recv_timeout(GUARD).expect("a first snapshot");
    drop(handle);
    assert_ended(&ended);
}

/// The editorial file pacman installs while the store runs is read at
/// once, with no index publication: its folder is followed by inotify, and
/// the file arrives as libalpm writes it (an `alpmtmp.*` name renamed over
/// `editorial.json`). A refused file renamed in its place takes the pick
/// away. None of the folders exists when the builder starts.
#[test]
fn the_builder_reads_the_editorial_file_installed_while_it_runs() {
    use crate::test_support::{editorial_in_root, write_editorial};

    let bench = bench("snapshot-editorial");
    let first = bench
        .snapshots
        .recv_timeout(GUARD)
        .expect("a first snapshot");
    let file = bench.sandbox.root.editorial_file();
    assert!(!file.parent().unwrap().parent().unwrap().exists());
    let picked = |snapshot: &Snapshot| snapshot.item(&app_id("org.gimp.GIMP")).unwrap().endorsement;
    assert_eq!(picked(&first), None);
    // Each snapshot until the one wanted is a pass the watch woke; none is
    // an index publication.
    let until = |wanted| loop {
        let next = bench
            .snapshots
            .recv_timeout(GUARD)
            .expect("a rebuild for the editorial file");
        assert_eq!(next.generation, first.generation);
        if picked(&next) == wanted {
            break next;
        }
    };
    editorial_in_root(
        &bench.sandbox.root,
        br#"{"version": 1, "entries": [{"id": "org.gimp.GIMP", "kind": "pick",
            "sources": [{"pacman": {"repo": "extra", "package": "gimp"}}]}]}"#,
    );
    let marked = until(Some(Endorsement::Pick));
    assert_eq!(marked.editorial.matched.pick, 1);
    write_editorial(file.parent().unwrap(), br#"{"version": 1, "entries": [}"#);
    let refused = until(None);
    assert_eq!(refused.editorial, Marks::default());
}

/// A repository listed before `extra` that the system never synced: pacman
/// may take gimp from it, so the pick marks nothing and the snapshot says
/// the lists are to blame. Once the update's sync writes the list (renamed
/// into the sync folder, which inotify follows), the pick marks gimp and
/// the gap goes. Fails if the snapshot is not told a list is missing.
#[test]
fn a_list_synced_later_fills_discover() {
    use crate::catalog::editorial::Miss;
    use crate::test_support::editorial_in_root;

    let bench = bench_listing(
        "snapshot-lists-missing",
        &["hyprnux-pro", "extra"],
        Arc::new(AurSource::none()),
    );
    let picked = |snapshot: &Snapshot| snapshot.item(&app_id("org.gimp.GIMP")).unwrap().endorsement;
    editorial_in_root(
        &bench.sandbox.root,
        br#"{"version": 1, "entries": [{"id": "org.gimp.GIMP", "kind": "pick",
            "sources": [{"pacman": {"repo": "extra", "package": "gimp"}}]}]}"#,
    );
    let held = loop {
        let next = bench
            .snapshots
            .recv_timeout(GUARD)
            .expect("a snapshot with the editorial file read");
        let doubtful = next
            .editorial
            .unmatched
            .iter()
            .any(|entry| entry.why == Miss::DoubtfulRepo);
        if doubtful {
            break next;
        }
    };
    assert_eq!(picked(&held), None);
    assert_eq!(held.showcase_gap, Some(ShowcaseGap::ListsMissing));
    bench.sandbox.replace_db("hyprnux-pro", &[]);
    let filled = loop {
        let next = bench
            .snapshots
            .recv_timeout(GUARD)
            .expect("a rebuild once the list is there");
        if picked(&next) == Some(Endorsement::Pick) {
            break next;
        }
    };
    assert_eq!(filled.showcase_gap, None);
    assert!(filled.editorial.unmatched.is_empty());
}

#[cfg(feature = "net")]
#[test]
fn the_builder_reads_the_newer_tree_until_the_system_package_passes_it() {
    use crate::cache_dir::CacheDir;
    use crate::test_support::appstream_cache_tree;

    let data = |version| TestPkg::local(source::PACKAGE, version, "AppStream data", Some("0"));
    let sandbox = pacman_sandbox(
        "snapshot-cache-tree",
        &[("extra", &[gimp()])],
        &[data("20260901-1")],
    );
    // The system's folder holds the three collections, the cache's tree one.
    let xml = sandbox.root.swcatalog_xml_dir();
    std::fs::create_dir_all(&xml).unwrap();
    for name in ["core.xml.gz", "extra.xml.gz", "multilib.xml.gz"] {
        std::fs::copy(
            catalog_root().swcatalog_xml_dir().join(name),
            xml.join(name),
        )
        .unwrap();
    }
    let cache = sandbox.root.base().join("cache");
    appstream_cache_tree(&cache, "20261001-1");
    let appstream = AppStreamSource::system(&sandbox.root).with_cache(CacheDir::Sandbox(cache));
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_all(&["extra"]),
    )
    .unwrap();
    let (sent, snapshots) = mpsc::channel();
    let editorial = Arc::new(EditorialSource::system(&sandbox.root));
    let _handle = spawn(
        backend,
        Arc::new(appstream),
        editorial,
        Arc::new(AurSource::none()),
        lang("fr"),
        move |snapshot| sent.send(snapshot).is_ok(),
    )
    .unwrap();
    let first = snapshots.recv_timeout(GUARD).expect("a first snapshot");
    assert_eq!(first.counts.collections, 1);
    assert_eq!(gimp_name(&first), "Éditeur d’image GIMP");

    // The system package passes the tree: its folder is read again.
    sandbox.install(&data("20261101-1"));
    std::fs::remove_dir_all(
        sandbox
            .root
            .pacman_local_dir()
            .join(format!("{}-20260901-1", source::PACKAGE)),
    )
    .unwrap();
    loop {
        let next = snapshots.recv_timeout(GUARD).expect("a rebuild");
        if next.counts.collections == 3 {
            break;
        }
    }
}

/// A tree the update check swaps in while the store runs (the timer's run,
/// in another process) is read at once, with no index publication: the
/// cache's `current` is followed by inotify. The cache folder does not
/// exist when the builder starts.
#[cfg(feature = "net")]
#[test]
fn the_builder_reads_a_tree_swapped_in_while_it_runs_without_an_index_publication() {
    use crate::backend::pacman::appstream_fetch::publish_tree;
    use crate::cache_dir::CacheDir;

    let data = TestPkg::local(source::PACKAGE, "20260901-1", "AppStream data", Some("0"));
    let sandbox = pacman_sandbox("snapshot-tree-swap", &[("extra", &[gimp()])], &[data]);
    let system = catalog_root().swcatalog_xml_dir();
    let xml = sandbox.root.swcatalog_xml_dir();
    std::fs::create_dir_all(&xml).unwrap();
    for name in ["core.xml.gz", "extra.xml.gz", "multilib.xml.gz"] {
        std::fs::copy(system.join(name), xml.join(name)).unwrap();
    }
    let cache = CacheDir::Sandbox(sandbox.root.base().join("cache"));
    assert!(!sandbox.root.base().join("cache").exists());
    let appstream = AppStreamSource::system(&sandbox.root).with_cache(cache.clone());
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_all(&["extra"]),
    )
    .unwrap();
    let (sent, snapshots) = mpsc::channel();
    let editorial = Arc::new(EditorialSource::system(&sandbox.root));
    let _handle = spawn(
        backend,
        Arc::new(appstream),
        editorial,
        Arc::new(AurSource::none()),
        lang("fr"),
        move |snapshot| sent.send(snapshot).is_ok(),
    )
    .unwrap();
    let first = snapshots.recv_timeout(GUARD).expect("a first snapshot");
    assert_eq!(first.counts.collections, 3);

    // Each snapshot until the tree's is a pass the watch woke; none is an
    // index publication.
    let read = |collections: usize| loop {
        let next = snapshots
            .recv_timeout(GUARD)
            .expect("a rebuild for the swap");
        assert_eq!(next.generation, first.generation);
        if next.counts.collections == collections {
            break next;
        }
    };
    // The first tree: renamed in.
    publish_tree(&cache, "20261001-1", &[&system.join("extra.xml.gz")]);
    let swapped = read(1);
    assert_eq!(gimp_name(&swapped), "Éditeur d’image GIMP");
    // A newer one: exchanged with it.
    publish_tree(
        &cache,
        "20261002-1",
        &[&system.join("extra.xml.gz"), &system.join("core.xml.gz")],
    );
    read(2);
}

fn in_repo(mut row: PackageRow, repo: &str) -> PackageRow {
    row.offered.as_mut().unwrap().repo = repo.parse().unwrap();
    row
}

#[test]
fn an_item_has_its_license_and_the_date_it_was_built() {
    let mut licensed = row("licensed", Some("1-1"), None);
    let offered = licensed.offered.as_mut().unwrap();
    offered.licenses =
        vec![crate::backend::pacman::syncdb::LicenseText::new("GPL-3.0-or-later").unwrap()];
    offered.build_date = Some(1_700_000_000);
    let bare = row("bare", Some("1-1"), None);
    let snapshot = Snapshot::build(
        &[licensed, bare],
        &apps_catalog(&["licensed", "bare"]),
        &lang("en"),
        1,
        None,
    );
    let item = |name: &str| {
        snapshot
            .item(&app_id(&format!("org.example.{name}")))
            .unwrap()
    };
    let license = item("licensed").license.as_ref().unwrap();
    assert_eq!(license.kind, crate::catalog::license::LicenseKind::Free);
    assert_eq!(item("licensed").updated_at, Some(1_700_000_000));
    // Nothing said is nothing shown.
    assert_eq!(item("bare").license, None);
    assert_eq!(item("bare").updated_at, None);
}

#[test]
fn an_item_lists_the_sources_that_offer_it_with_their_repositories() {
    let rows = [
        in_repo(row("suite-core", Some("1-1"), None), "core"),
        in_repo(row("suite-extra", Some("1-1"), None), "extra"),
        in_repo(row("suite-more", Some("1-1"), None), "extra"),
        row("handmade", None, Some(("1-1", 1))),
        in_repo(row("plain", Some("1-1"), None), "extra"),
    ];
    let components = "<component type=\"desktop-application\"><id>org.example.Suite</id>\
        <name>Suite</name><pkgname>suite-core</pkgname><pkgname>suite-extra</pkgname>\
        <pkgname>suite-more</pkgname></component>";
    let xml = format!("<components version=\"1.0\">{components}</components>");
    let catalog = SwCatalog {
        state: State::Present,
        collections: vec![(
            CollectionName::parse("extra.xml").unwrap(),
            appstream::parse(xml.as_bytes(), &Origin::default()).unwrap(),
        )],
        unread: Vec::new(),
    };
    let snapshot = Snapshot::build(&rows, &catalog, &lang("en"), 1, None);
    let repos = |item: &Item| -> Vec<(SourceId, Vec<String>)> {
        item.sources
            .iter()
            .map(|s| (s.source, s.repos.iter().map(ToString::to_string).collect()))
            .collect()
    };
    // Each repository once, whatever the number of its packages.
    let suite = snapshot.item(&app_id("org.example.Suite")).unwrap();
    assert_eq!(
        repos(suite),
        [(
            SourceId::Pacman,
            vec!["core".to_string(), "extra".to_string()]
        )]
    );
    let plain = snapshot
        .items
        .iter()
        .find(|item| item.name == "plain")
        .unwrap();
    assert_eq!(
        repos(plain),
        [(SourceId::Pacman, vec!["extra".to_string()])]
    );
    // A package only installed is offered by no source.
    let handmade = snapshot
        .items
        .iter()
        .find(|item| item.name == "handmade")
        .unwrap();
    assert!(handmade.sources.is_empty());
}

#[test]
fn sources_are_grouped_in_the_order_of_the_offerings() {
    use crate::catalog::Offering;
    use crate::ident::FlatpakInstallation;
    let available = |key: PackageKey| {
        Offering::new(
            key,
            Status::Available {
                version: "1".into(),
            },
            Listing::default(),
        )
    };
    let pacman = |repo: Option<&str>| PackageKey::Pacman {
        repo: repo.map(|repo| repo.parse().unwrap()),
        name: "firefox".parse().unwrap(),
    };
    let flatpak = |remote: &str| PackageKey::Flatpak {
        installation: FlatpakInstallation::User,
        remote: remote.parse().unwrap(),
        flatpak_ref: "app/org.mozilla.firefox/x86_64/stable".parse().unwrap(),
    };
    let offerings = [
        available(pacman(Some("extra"))),
        available(flatpak("flathub")),
        available(flatpak("beta")),
        available(pacman(None)),
        available(PackageKey::Snap {
            name: "firefox".parse().unwrap(),
        }),
    ];
    let sources = sources_of(&offerings);
    // A source with no repositories lists none; a package of no
    // repository adds no source; two remotes are one source.
    assert_eq!(
        sources,
        [
            ItemSource {
                source: SourceId::Pacman,
                repos: vec!["extra".parse().unwrap()]
            },
            ItemSource {
                source: SourceId::Flatpak,
                repos: Vec::new()
            },
            ItemSource {
                source: SourceId::Snap,
                repos: Vec::new()
            },
        ]
    );
    assert!(sources_of(&[available(pacman(None))]).is_empty());
    assert!(sources_of(&[]).is_empty());
}

/// The birdfont pair, installed: the desktop-file app and its untyped
/// metainfo, which the merge folds into it.
pub(crate) fn birdfont_snapshot() -> Snapshot {
    crate::ui::test_snapshot_of(
        "<component type=\"desktop-application\"><id>birdfont.desktop</id>\
         <name>Birdfont</name><summary>Edit fonts</summary><pkgname>birdfont</pkgname>\
         <launchable type=\"desktop-id\">birdfont.desktop</launchable></component>\
         <component><id>org.birdfont.birdfont</id><name>birdfont</name>\
         <pkgname>birdfont</pkgname>\
         <launchable type=\"desktop-id\">birdfont.desktop</launchable></component>",
        &[("birdfont".to_string(), true)],
    )
}

#[test]
fn an_alias_finds_the_card_it_was_folded_into() {
    let snapshot = birdfont_snapshot();
    let canonical = app_id("birdfont.desktop");
    let alias = app_id("org.birdfont.birdfont");
    assert_eq!(snapshot.items.len(), 1);
    assert_eq!(snapshot.item(&alias).unwrap().id, canonical);
    assert_eq!(snapshot.item(&canonical).unwrap().name, "Birdfont");
    // The folded component is no system component of its own.
    assert_eq!(snapshot.counts.system, 0);
    assert_eq!(snapshot.counts.components_folded, 1);
    assert!(snapshot.installed.system.is_empty());
    assert_eq!(snapshot.installed.apps, [0]);
    // A search for the alias hits the card.
    let found = crate::ui::search::find(&snapshot, "org.birdfont.birdfont");
    assert_eq!(found.apps, [0]);
}

#[test]
fn an_alias_never_shadows_an_items_own_id() {
    // The merge never gives an app an id another app has; the index must
    // still hold if a source ever does.
    let snapshot = crate::ui::test_fire_snapshot(2);
    let (first, second) = (snapshot.items[0].clone(), snapshot.items[1].clone());
    let second_id: AppId = "org.example.fire001".parse().unwrap();
    assert_eq!(second.id, DocId::App(second_id.clone()));
    let free: AppId = "org.example.Free".parse().unwrap();
    let Entry::App(mut claimed) = first.entry.clone() else {
        panic!("an app")
    };
    claimed.app = crate::catalog::App::new(
        "org.example.fire000".parse().unwrap(),
        [second_id.clone(), free.clone()],
        claimed.app.kind(),
        claimed.app.offerings().to_vec(),
    )
    .unwrap();
    let items = vec![
        Item {
            entry: Entry::App(claimed),
            ..first
        },
        second,
    ];
    let by_id = index_ids(&items);
    // The real id is the real card's; an id nobody has goes to the alias.
    assert_eq!(by_id[&DocId::App(second_id)], 1);
    assert_eq!(by_id[&DocId::App(free)], 0);
    // And so is it in a search: the hit for the real id is the real card.
    let docs: Vec<SearchDoc> = items.iter().map(|item| search_doc(item, None)).collect();
    let results = SearchIndex::build(docs, &lang("en")).search(
        "org.example.fire001",
        Disclosure::Basic,
        usize::MAX,
    );
    let hits: Vec<usize> = results.main.iter().map(|hit| by_id[&hit.id]).collect();
    assert!(hits.contains(&1), "{hits:?}");
    for hit in &results.main {
        assert_eq!(items[by_id[&hit.id]].id, hit.id);
    }
}

// Flathub's apps in the snapshot. The AppStream
// below is written by hand, in the shape of Flathub's (not a recording: the
// first real run on the bench records the real one).

#[cfg(feature = "net")]
fn flatpak_app(id: &str, name: &str) -> String {
    format!(
        "<component type=\"desktop-application\"><id>{id}</id><name>{name}</name>\
         <summary>About {name}</summary>\
         <categories><category>Utility</category></categories>\
         <bundle type=\"flatpak\">app/{id}/x86_64/stable</bundle></component>"
    )
}

#[cfg(feature = "net")]
fn remote_of(name: &str, components: &str) -> (crate::ident::RemoteName, appstream::Collection) {
    let xml = format!("<components version=\"0.16\" origin=\"{name}\">{components}</components>");
    (
        name.parse().unwrap(),
        appstream::parse(xml.as_bytes(), &Origin::default()).unwrap(),
    )
}

#[cfg(feature = "net")]
fn flathub(components: &str) -> FlatpakCatalog {
    FlatpakCatalog {
        per_remote: vec![remote_of("flathub", components)],
        unread: Vec::new(),
    }
}

#[cfg(feature = "net")]
fn build_flatpak(
    rows: &[PackageRow],
    catalog: &SwCatalog,
    flatpak: &FlatpakCatalog,
    installed: &[UserApp],
    system: &[SystemApp],
    budget: &mut RetainedBudget,
) -> Snapshot {
    let input = FlatpakInput {
        catalog: flatpak,
        installed,
        system,
    };
    Snapshot::build_full(
        rows,
        catalog,
        &Editorial::empty(),
        &lang("en"),
        1,
        None,
        None,
        Some(&input),
        budget,
    )
}

/// What the search index takes for `row` as the first app counted, as
/// `flatpak_link::within` counts it for the person's language.
#[cfg(feature = "net")]
fn first_share(row: &flatpak_link::FlatpakRow<'_>) -> usize {
    flatpak_link::index_share(&mut IndexTally::new(&lang("en")), row)
}

#[cfg(feature = "net")]
fn big_budget() -> RetainedBudget {
    RetainedBudget::new(MAX_RETAINED_BYTES)
}

#[cfg(feature = "net")]
fn app_entry(item: &Item) -> &crate::catalog::merge::AppEntry {
    match &item.entry {
        Entry::App(app) => app,
        other => panic!("an app, not {other:?}"),
    }
}

#[cfg(feature = "net")]
#[test]
fn build_with_is_build_full_with_no_flatpak() {
    let rows = catalog_rows();
    let catalog = swcatalog::read(&catalog_root());
    let plain = Snapshot::build_with(
        &rows,
        &catalog,
        &Editorial::empty(),
        &lang("en"),
        1,
        None,
        None,
    );
    let full = Snapshot::build_full(
        &rows,
        &catalog,
        &Editorial::empty(),
        &lang("en"),
        1,
        None,
        None,
        None,
        &mut big_budget(),
    );
    assert_eq!(plain.items, full.items);
    assert_eq!(plain.counts, full.counts);
    assert_eq!(plain.counts.flatpak_joined + plain.counts.flatpak_alone, 0);
}

#[cfg(feature = "net")]
#[test]
fn a_flathub_app_joins_the_catalog_app_and_another_is_an_app_of_its_own() {
    let catalog = apps_catalog(&["foo"]);
    let rows = [row("foo", Some("1-1"), None)];
    let components =
        flatpak_app("org.example.foo", "Foo") + &flatpak_app("org.example.Alone", "Alone App");
    let snapshot = build_flatpak(
        &rows,
        &catalog,
        &flathub(&components),
        &[],
        &[],
        &mut big_budget(),
    );
    assert_eq!(snapshot.items.len(), 2);
    assert_eq!(snapshot.counts.flatpak_joined, 1);
    assert_eq!(snapshot.counts.flatpak_alone, 1);
    assert_eq!(snapshot.counts.flatpak_left_out, 0);
    // Both are in the index.
    assert_eq!(snapshot.counts.search_docs, 2);

    // The catalog app: one card, pacman's offer main, Flathub's second.
    let foo = snapshot.item(&app_id("org.example.foo")).unwrap();
    let sources: Vec<SourceId> = foo.sources.iter().map(|offer| offer.source).collect();
    assert_eq!(sources, [SourceId::Pacman, SourceId::Flatpak]);
    let main =
        app_entry(foo)
            .app
            .main_offering(None, &crate::catalog::SourceOrder::default(), None);
    assert_eq!(main.source(), SourceId::Pacman);

    // The one only Flathub has: found, offered to install, from Flatpak.
    let alone = snapshot.item(&app_id("org.example.Alone")).unwrap();
    assert_eq!(alone.name, "Alone App");
    assert_eq!(alone.kind, Kind::Application);
    assert_eq!((alone.card, alone.installed), (Card::Install, false));
    let sources: Vec<SourceId> = alone.sources.iter().map(|offer| offer.source).collect();
    assert_eq!(sources, [SourceId::Flatpak]);
    let hits = snapshot.search.search("alone", Disclosure::Basic, 3);
    assert_eq!(hits.main[0].id, app_id("org.example.Alone"));
}

#[cfg(feature = "net")]
#[test]
fn installed_flatpak_apps_are_installed_items_and_a_system_app_is_installed_too() {
    use crate::ident::FlatpakRef;
    let catalog = apps_catalog(&["foo"]);
    let rows = [row("foo", Some("1-1"), None)];
    let components =
        flatpak_app("org.example.foo", "Foo") + &flatpak_app("org.example.Alone", "Alone App");
    let installed = [UserApp {
        reference: "app/org.example.Alone/x86_64/stable"
            .parse::<FlatpakRef>()
            .unwrap(),
        origin: "flathub".parse().unwrap(),
        version: Some("3".to_string()),
        active: None,
    }];
    let system = [SystemApp {
        reference: "app/org.example.foo/x86_64/stable".parse().unwrap(),
        origin: "flathub".parse().unwrap(),
    }];
    let snapshot = build_flatpak(
        &rows,
        &catalog,
        &flathub(&components),
        &installed,
        &system,
        &mut big_budget(),
    );
    let alone = snapshot.item(&app_id("org.example.Alone")).unwrap();
    assert_eq!((alone.card, alone.installed), (Card::Open, true));
    assert!(names(&snapshot, &snapshot.installed.apps).contains(&"Alone App".to_string()));
    // The system's copy makes the catalog app installed, with no action of
    // pacman's: its offers are the person's (available), and the system's.
    let foo = snapshot.item(&app_id("org.example.foo")).unwrap();
    assert!(foo.installed);
    assert_eq!(foo.entry.offerings().len(), 3);
    assert_eq!(snapshot.counts.flatpak_joined, 2);
}

#[cfg(feature = "net")]
#[test]
fn an_offer_of_a_remote_added_by_hand_is_never_put_with_flathubs() {
    let components = flatpak_app("org.example.Alone", "Alone App");
    let flatpak = FlatpakCatalog {
        per_remote: vec![
            remote_of("aaa-extra", &components),
            remote_of("flathub", &components),
        ],
        unread: Vec::new(),
    };
    let snapshot = build_flatpak(&[], &no_catalog(), &flatpak, &[], &[], &mut big_budget());
    // Two apps: Flathub's under its id, the other remote's apart, so the
    // card of the id is never the hand-added remote's.
    let ids: Vec<String> = snapshot
        .items
        .iter()
        .map(|item| match &item.id {
            DocId::App(id) => id.to_string(),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(ids, ["org.example.Alone", "org.example.Alone.aaa-extra"]);
    for item in &snapshot.items {
        assert_eq!(item.entry.offerings().len(), 1);
    }
    let main = flatpak_link::main_offering(
        snapshot.items[0].entry.offerings(),
        None,
        &crate::catalog::SourceOrder::default(),
        None,
    )
    .unwrap();
    assert!(!flatpak_link::is_foreign(&main.key));
    assert!(snapshot.items[1]
        .entry
        .offerings()
        .iter()
        .all(|offering| flatpak_link::is_foreign(&offering.key)));
}

// One golden across the three sources, pacman (with Arch's
// AppStream), the AUR and Flathub. Written by hand in the shape of the real
// data; the real ids where a real pair is meant (Chrome, VS Code, calibre,
// Chromium's alias).

/// The inputs of the golden, each a list a permutation may turn.
#[cfg(feature = "net")]
#[derive(Clone)]
struct ThreeSources {
    rows: Vec<PackageRow>,
    arch: Vec<String>,
    aur: Vec<String>,
    flathub: Vec<String>,
}

#[cfg(feature = "net")]
fn arch_component(id: &str, package: &str, name: &str, extra: &str) -> String {
    format!(
        "<component type=\"desktop-application\"><id>{id}</id><name>{name}</name>\
         <summary>About {name}</summary><pkgname>{package}</pkgname>\
         <categories><category>Utility</category></categories>{extra}</component>"
    )
}

#[cfg(feature = "net")]
fn flathub_component(id: &str, name: &str, extra: &str) -> String {
    format!(
        "<component type=\"desktop-application\"><id>{id}</id><name>{name}</name>\
         <summary>About {name}</summary>\
         <categories><category>Utility</category></categories>\
         <bundle type=\"flatpak\">app/{id}/x86_64/stable</bundle>{extra}</component>"
    )
}

#[cfg(feature = "net")]
fn three_sources() -> ThreeSources {
    let launch = |desktop: &str| format!("<launchable type=\"desktop-id\">{desktop}</launchable>");
    let home = |url: &str| format!("<url type=\"homepage\">{url}</url>");
    let provides = |id: &str| format!("<provides><id>{id}</id></provides>");
    let offered = |name: &str, url: &str| {
        let mut row = row(name, Some("1-1"), None);
        row.offered.as_mut().unwrap().url = Some(url.to_string());
        row
    };
    ThreeSources {
        rows: vec![
            offered("firefox", "https://www.mozilla.org/firefox/"),
            offered("telegram-desktop", "https://desktop.telegram.org/"),
            offered("chromium", "https://www.chromium.org/Home"),
            offered("code", "https://github.com/microsoft/vscode"),
            offered("writer", "https://writer.example.org/"),
            offered("calibre", "https://calibre-ebook.com/"),
            offered("draw", "https://draw.example.org/"),
            offered("notes", "https://notes.example.org/"),
        ],
        arch: vec![
            arch_component(
                "org.mozilla.firefox",
                "firefox",
                "Firefox",
                &launch("org.mozilla.firefox.desktop"),
            ),
            arch_component(
                "org.telegram.desktop",
                "telegram-desktop",
                "Telegram",
                &(home("https://desktop.telegram.org")
                    + "<url type=\"vcs-browser\">https://github.com/telegramdesktop/tdesktop</url>"),
            ),
            arch_component(
                "chromium.desktop",
                "chromium",
                "Chromium",
                &launch("chromium.desktop"),
            ),
            arch_component(
                "code-oss.desktop",
                "code",
                "Code - OSS",
                &launch("code-oss.desktop"),
            ),
            arch_component(
                "org.example.Writer",
                "writer",
                "Writer",
                &launch("writer.desktop"),
            ),
            arch_component("calibre-gui.desktop", "calibre", "calibre", ""),
            // The distribution's catalog says its app was Flathub's id.
            arch_component(
                "io.example.Draw",
                "draw",
                "Draw",
                &provides("com.example.Draw"),
            ),
            arch_component(
                "org.example.Notes",
                "notes",
                "Notes",
                &home("https://notes.example.org/"),
            ),
        ],
        aur: vec![
            aur_package("telegram-desktop-bin", "https://desktop.telegram.org"),
            aur_package(
                "telegram-desktop-git",
                "https://github.com/telegramdesktop/tdesktop.git",
            ),
            aur_package("google-chrome", "https://www.google.com/chrome"),
            aur_package("visual-studio-code-bin", "https://code.visualstudio.com/"),
        ],
        flathub: vec![
            // By id.
            flathub_component("org.mozilla.firefox", "Firefox", ""),
            flathub_component("org.telegram.desktop", "Telegram", ""),
            // By the editorial alias.
            flathub_component("org.chromium.Chromium", "Chromium", ""),
            // A made-up shared launchable each: the never-joined pairs.
            flathub_component(
                "com.google.Chrome",
                "Google Chrome",
                &launch("chromium.desktop"),
            ),
            flathub_component(
                "com.visualstudio.code",
                "Visual Studio Code",
                &launch("code-oss.desktop"),
            ),
            // By the launchable.
            flathub_component("org.example.WriterApp", "Writer", &launch("writer.desktop")),
            // By Flathub's provided id (calibre's real one).
            flathub_component(
                "com.calibre_ebook.calibre",
                "calibre",
                &provides("calibre-gui.desktop"),
            ),
            // By the catalog's provided id.
            flathub_component("com.example.Draw", "Draw", ""),
            // The same name and homepage, no identifier: a suggestion only.
            flathub_component("com.other.Notes", "Notes", &home("https://notes.example.org")),
            // Flathub's only.
            flathub_component("org.gnome.Fractal", "Fractal", ""),
        ],
    }
}

/// One AUR package whose upstream is `url`.
#[cfg(feature = "net")]
fn aur_package(name: &str, url: &str) -> String {
    crate::aur::fixture::entry(name, "From the community")
        .replace(&format!("https://example.org/{name}"), url)
}

#[cfg(feature = "net")]
fn build_three(inputs: &ThreeSources) -> Snapshot {
    // Both catalogs read as the build reads them: with `<provides>`.
    let parse = |origin: &str, components: &[String]| {
        let xml = format!(
            "<components version=\"0.16\" origin=\"{origin}\">{}</components>",
            components.concat()
        );
        appstream::parse(xml.as_bytes(), &Origin::default().with_provides()).unwrap()
    };
    let catalog = SwCatalog {
        state: State::Present,
        collections: vec![(
            CollectionName::parse("extra.xml").unwrap(),
            parse("extra", &inputs.arch),
        )],
        unread: Vec::new(),
    };
    let flatpak = FlatpakCatalog {
        per_remote: vec![(
            "flathub".parse().unwrap(),
            parse("flathub", &inputs.flathub),
        )],
        unread: Vec::new(),
    };
    let aur = Arc::new(Community::build(
        crate::aur::archive::read(&crate::aur::fixture::archive(&inputs.aur)).unwrap(),
        &lang("en"),
    ));
    let input = FlatpakInput {
        catalog: &flatpak,
        installed: &[],
        system: &[],
    };
    Snapshot::build_full(
        &inputs.rows,
        &catalog,
        &Editorial::empty(),
        &lang("en"),
        1,
        None,
        Some(&aur),
        Some(&input),
        &mut big_budget(),
    )
}

#[cfg(feature = "net")]
fn key_text(key: &PackageKey) -> String {
    match key {
        PackageKey::Pacman { name, .. } => format!("pacman {name}"),
        PackageKey::Flatpak {
            remote,
            flatpak_ref,
            ..
        } => {
            let id = flatpak_ref.as_str().split('/').nth(1).unwrap_or_default();
            format!("{remote} {id}")
        }
        PackageKey::Aur { name } => format!("aur {name}"),
        other => format!("{other:?}"),
    }
}

/// Each item as one line, in the snapshot's order: its id, its offers and
/// its AUR variants; then the suggestions and the joined AUR packages.
#[cfg(feature = "net")]
fn three_lines(snapshot: &Snapshot) -> Vec<String> {
    let mut lines: Vec<String> = snapshot
        .items
        .iter()
        .map(|item| {
            let id = match &item.id {
                DocId::App(id) => id.to_string(),
                DocId::Package(key) => key_text(key),
            };
            let mut offers: Vec<String> = item
                .entry
                .offerings()
                .iter()
                .map(|o| key_text(&o.key))
                .collect();
            if let Some(aur) = snapshot.aur_entry(item) {
                offers.extend(
                    aur.variants()
                        .map(|variant| key_text(&variant.offering.key)),
                );
            }
            format!("{id}: {}", offers.join(", "))
        })
        .collect();
    lines.extend(
        snapshot
            .suggestions
            .pairs()
            .iter()
            .map(|pair| format!("suggested {} ~ {}", pair.catalog, pair.flathub)),
    );
    let mut joined: Vec<String> = snapshot
        .links
        .joined
        .iter()
        .map(|id| match id {
            DocId::Package(key) => key_text(key),
            DocId::App(id) => id.to_string(),
        })
        .collect();
    joined.sort();
    lines.extend(joined.into_iter().map(|id| format!("joined {id}")));
    lines
}

#[cfg(feature = "net")]
const THREE_SOURCES_GOLDEN: &[&str] = &[
    "calibre-gui.desktop: pacman calibre, flathub com.calibre_ebook.calibre",
    "chromium.desktop: pacman chromium, flathub org.chromium.Chromium",
    "code-oss.desktop: pacman code",
    "com.google.Chrome: flathub com.google.Chrome",
    "com.other.Notes: flathub com.other.Notes",
    "com.visualstudio.code: flathub com.visualstudio.code",
    "io.example.Draw: pacman draw, flathub com.example.Draw",
    "org.example.Notes: pacman notes",
    "org.example.Writer: pacman writer, flathub org.example.WriterApp",
    "org.gnome.Fractal: flathub org.gnome.Fractal",
    "org.mozilla.firefox: pacman firefox, flathub org.mozilla.firefox",
    "org.telegram.desktop: pacman telegram-desktop, flathub org.telegram.desktop, \
     aur telegram-desktop-bin, aur telegram-desktop-git",
    "suggested org.example.Notes ~ com.other.Notes",
    "joined aur telegram-desktop-bin",
    "joined aur telegram-desktop-git",
];

#[cfg(feature = "net")]
#[test]
fn the_three_sources_join_by_identifiers_only_in_any_order_and_twice() {
    let inputs = three_sources();
    let first = build_three(&inputs);
    assert_eq!(three_lines(&first), THREE_SOURCES_GOLDEN);
    // Each join rule once, the two never-joined pairs refused.
    assert_eq!(
        (first.counts.flatpak_joined, first.counts.suggestions),
        (6, 1)
    );
    // The AUR's Chrome and VS Code stay the community's own.
    for package in ["google-chrome", "visual-studio-code-bin"] {
        let id = DocId::Package(PackageKey::Aur {
            name: package.parse().unwrap(),
        });
        assert!(first.item(&id).unwrap().is_community(), "{package}");
    }
    // Built twice: the same.
    assert_eq!(three_lines(&build_three(&inputs)), THREE_SOURCES_GOLDEN);
    // Every list turned and reversed, in a fixed order of turns.
    for turn in 1..8 {
        let mut turned = inputs.clone();
        turned.rows.rotate_left(turn % inputs.rows.len());
        turned.arch.rotate_left(turn % inputs.arch.len());
        turned.aur.rotate_left(turn % inputs.aur.len());
        turned.flathub.rotate_left(turn % inputs.flathub.len());
        if turn % 2 == 1 {
            turned.rows.reverse();
            turned.arch.reverse();
            turned.aur.reverse();
            turned.flathub.reverse();
        }
        assert_eq!(
            three_lines(&build_three(&turned)),
            THREE_SOURCES_GOLDEN,
            "turn {turn}"
        );
    }
}

#[cfg(feature = "net")]
#[test]
fn the_flatpak_catalog_in_another_order_gives_the_same_snapshot() {
    let one = flatpak_app("org.example.One", "One");
    let two = flatpak_app("org.example.Two", "Two");
    let first = build_flatpak(
        &[],
        &no_catalog(),
        &flathub(&(one.clone() + &two)),
        &[],
        &[],
        &mut big_budget(),
    );
    let second = build_flatpak(
        &[],
        &no_catalog(),
        &flathub(&(two + &one)),
        &[],
        &[],
        &mut big_budget(),
    );
    assert_eq!(first.items.len(), 2);
    assert_eq!(first.items, second.items);
    assert_eq!(first.counts, second.counts);
}

#[cfg(feature = "net")]
#[test]
fn a_budget_of_one_app_keeps_one_flatpak_app_and_counts_the_rest_without_panicking() {
    let components: String = ["A", "B", "C"]
        .iter()
        .map(|name| flatpak_app(&format!("org.example.{name}"), name))
        .collect();
    let flatpak = flathub(&components);
    let linked = flatpak_link::link(&[], &flatpak_link::Launchables::new(), &flatpak, &[], &[]);
    assert_eq!(linked.alone.len(), 3);
    // Room for the first app and the index's share of it (counted from its
    // words), and a byte more.
    let one = flatpak_link::row_bytes(&linked.alone[0]) + first_share(&linked.alone[0]);
    let snapshot = build_flatpak(
        &[],
        &no_catalog(),
        &flatpak,
        &[],
        &[],
        &mut RetainedBudget::new(one + 1),
    );
    assert_eq!(snapshot.items.len(), 1);
    assert_eq!(snapshot.counts.flatpak_alone, 1);
    assert_eq!(snapshot.counts.flatpak_left_out, 2);
    assert_eq!(snapshot.counts.search_docs, 1);
    assert_eq!(snapshot.items[0].name, "A");

    // No room at all: no app, no panic, the rest as without Flatpak.
    let snapshot = build_flatpak(
        &[],
        &no_catalog(),
        &flatpak,
        &[],
        &[],
        &mut RetainedBudget::new(0),
    );
    assert!(snapshot.items.is_empty());
    assert_eq!(snapshot.counts.flatpak_left_out, 3);
}

#[cfg(feature = "net")]
#[test]
fn the_index_share_of_the_catalog_is_counted_before_the_flatpak_apps_take_theirs() {
    let catalog = apps_catalog(&["foo"]);
    let rows = [row("foo", Some("1-1"), None)];
    let flatpak = flathub(&flatpak_app("org.example.Alone", "Alone App"));
    let linked = flatpak_link::link(&[], &flatpak_link::Launchables::new(), &flatpak, &[], &[]);
    let own = flatpak_link::row_bytes(&linked.alone[0]) + first_share(&linked.alone[0]);
    // Room for the Flatpak app alone, but not once the catalog app's share
    // of the index is taken.
    let snapshot = build_flatpak(
        &rows,
        &catalog,
        &flatpak,
        &[],
        &[],
        &mut RetainedBudget::new(own + INDEX_BYTES_PER_DOC - 1),
    );
    assert_eq!(snapshot.counts.flatpak_alone, 0);
    assert_eq!(snapshot.counts.flatpak_left_out, 1);
    assert_eq!(snapshot.items.len(), 1);
    // With room for both: both.
    let snapshot = build_flatpak(
        &rows,
        &catalog,
        &flatpak,
        &[],
        &[],
        &mut RetainedBudget::new(own + INDEX_BYTES_PER_DOC + 1),
    );
    assert_eq!(snapshot.items.len(), 2);
}

// The Flatpak read and the build share ONE budget.
// Each test below reads a Flatpak installation made in a scratch folder (no
// Flatpak run, no network) and fails when the read and the build count
// apart.

/// A commit's checksum, 64 hexadecimal digits (written by hand).
#[cfg(feature = "net")]
const COMMIT: &str = "9d1e4c7a0b3f6258e1d4a7c0b3f6928c5e8b1d4a7c0f3b6925e8a1d4c7b0f3a6";

/// A Flatpak user installation in a scratch folder: each remote of
/// `remotes` fetched, holding the apps `names` as its AppStream data.
#[cfg(feature = "net")]
fn flatpak_install(
    label: &str,
    remotes: &[(&str, &[&str])],
) -> (crate::test_support::Scratch, Arc<FlatpakAppStream>) {
    use std::os::unix::fs::PermissionsExt;

    let open = |path: &std::path::Path| {
        if !path.exists() {
            std::fs::create_dir(path).unwrap();
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let scratch = crate::test_support::Scratch::new(label);
    let flatpak = scratch.path().join("flatpak");
    open(&flatpak);
    open(&flatpak.join("appstream"));
    for (remote, names) in remotes {
        let arch = flatpak.join("appstream").join(remote).join("x86_64");
        open(&flatpak.join("appstream").join(remote));
        open(&arch);
        let commit = arch.join(COMMIT);
        open(&commit);
        let components: String = names
            .iter()
            .map(|name| flatpak_app(&format!("org.example.{name}"), name))
            .collect();
        let xml =
            format!("<components version=\"0.16\" origin=\"{remote}\">{components}</components>");
        let file = commit.join("appstream.xml.gz");
        std::fs::write(&file, crate::test_support::db::gzip(xml.as_bytes())).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(COMMIT, arch.join("active")).unwrap();
    }
    let source = FlatpakAppStream::new(
        crate::backend::flatpak::FlatpakUserDir::at(flatpak).unwrap(),
        remotes
            .iter()
            .map(|(remote, _)| remote.parse().unwrap())
            .collect(),
        rustix::process::geteuid().as_raw(),
    );
    (scratch, Arc::new(source))
}

/// What reading the installation takes of a budget: nothing else counted.
#[cfg(feature = "net")]
fn read_cost(source: &FlatpakAppStream) -> usize {
    let mut budget = RetainedBudget::new(MAX_RETAINED_BYTES);
    let read = source.read(&mut budget, &lang("en"));
    assert!(read.unread.is_empty(), "{:?}", read.unread);
    budget.used()
}

/// Every component the read kept, over its remotes.
#[cfg(feature = "net")]
fn kept_components(catalog: &FlatpakCatalog) -> usize {
    catalog
        .per_remote
        .iter()
        .map(|(_, collection)| collection.components.len())
        .sum()
}

#[cfg(feature = "net")]
#[test]
fn the_flatpak_read_leaves_the_build_what_it_did_not_take_of_one_budget() {
    let (_scratch, source) =
        flatpak_install("snapshot-one-budget", &[("flathub", &["A", "B", "C"])]);
    let read_used = read_cost(&source);
    assert!(read_used > 0);

    let limit = read_used + 4 * INDEX_BYTES_PER_DOC;
    let mut read = FlatpakRead::with_limit(limit);
    assert!(read.apply(Some(source), Vec::new(), Vec::new(), (1, 0), &lang("en"), 0));
    let (input, budget) = read.input();
    let input = input.expect("a read was made");
    // The build's budget is the catalog's one: its bound, with the read's
    // bytes already in it.
    assert_eq!(budget.limit(), limit);
    assert_eq!(budget.used(), read_used);
    assert_eq!(budget.left(), limit - read_used);
    assert_eq!(kept_components(input.catalog), 3);
}

#[cfg(feature = "net")]
#[test]
fn what_the_flatpak_read_took_is_not_given_again_to_the_flatpak_offers() {
    let (_scratch, source) =
        flatpak_install("snapshot-read-then-build", &[("flathub", &["A", "B", "C"])]);
    let read_used = read_cost(&source);
    let linked_catalog = {
        let mut budget = RetainedBudget::new(MAX_RETAINED_BYTES);
        source.read(&mut budget, &lang("en"))
    };
    let linked = flatpak_link::link(
        &[],
        &flatpak_link::Launchables::new(),
        &linked_catalog,
        &[],
        &[],
    );
    assert_eq!(linked.alone.len(), 3);
    let one = flatpak_link::row_bytes(&linked.alone[0]) + first_share(&linked.alone[0]);

    // One budget for the read and the build: the read's bytes, then room for
    // one offer and a byte more. With a build budget of its own (the whole
    // limit, whatever the read took) all three would be kept.
    let mut read = FlatpakRead::with_limit(read_used + one + 1);
    read.apply(Some(source), Vec::new(), Vec::new(), (1, 0), &lang("en"), 0);
    let snapshot = build_snapshot(
        &[],
        &no_catalog(),
        &Editorial::empty(),
        &lang("en"),
        1,
        None,
        None,
        &read,
    );
    assert_eq!(snapshot.counts.flatpak_alone, 1);
    assert_eq!(snapshot.counts.flatpak_left_out, 2);
    assert_eq!(snapshot.items.len(), 1);
}

#[cfg(feature = "net")]
#[test]
fn the_flatpak_read_is_made_with_the_catalogs_own_index_share_held_back() {
    let (_scratch, source) =
        flatpak_install("snapshot-held-back", &[("flathub", &["A", "B", "C"])]);
    let read_used = read_cost(&source);
    let reserve = crate::catalog::budget::index_reserve(10);
    assert!(reserve >= index_estimate(10));

    // Room for the whole read, and not once the reserve is held back: the
    // read is cut, and the share of the catalog's documents stays free.
    let limit = read_used + reserve - 1;
    let mut read = FlatpakRead::with_limit(limit);
    read.apply(
        Some(Arc::clone(&source)),
        Vec::new(),
        Vec::new(),
        (1, 0),
        &lang("en"),
        reserve,
    );
    let (catalog, taken) = read.read.as_ref().expect("a read was made");
    assert_eq!(taken.limit(), limit - reserve);
    assert!(taken.used() <= limit - reserve);
    assert!(
        kept_components(catalog) < 3,
        "the read took what was held back"
    );
    let (_, budget) = read.input();
    assert!(
        budget.left() >= reserve,
        "{} left of {reserve}",
        budget.left()
    );

    // With nothing to hold back, the same limit holds the whole read.
    let mut whole = FlatpakRead::with_limit(limit);
    whole.apply(Some(source), Vec::new(), Vec::new(), (1, 0), &lang("en"), 0);
    let (catalog, taken) = whole.read.as_ref().unwrap();
    assert_eq!(kept_components(catalog), 3);
    assert_eq!(taken.used(), read_used);
}

#[cfg(feature = "net")]
#[test]
fn the_flatpak_read_is_made_again_when_the_catalogs_share_to_hold_back_grows() {
    let (_scratch, source) = flatpak_install("snapshot-reserve-grows", &[("flathub", &["A", "B"])]);
    let reserve = crate::catalog::budget::index_reserve(1);
    let mut read = FlatpakRead::with_limit(MAX_RETAINED_BYTES);
    // Nothing read yet: not outgrown, the first pass reads.
    assert!(!read.outgrown(reserve));
    assert!(read.apply(
        Some(Arc::clone(&source)),
        Vec::new(),
        Vec::new(),
        (1, 0),
        &lang("en"),
        0
    ));
    assert_eq!(read.reserved, 0);
    assert!(read.outgrown(reserve));
    assert!(!read.outgrown(0));

    // The same counters and language, a bigger share: read again with it.
    assert!(read.apply(
        Some(Arc::clone(&source)),
        Vec::new(),
        Vec::new(),
        (1, 0),
        &lang("en"),
        reserve
    ));
    assert_eq!(read.reserved, reserve);
    assert_eq!(
        read.read.as_ref().unwrap().1.limit(),
        MAX_RETAINED_BYTES - reserve
    );
    assert!(!read.outgrown(reserve));
    // A smaller one is no reason to read again.
    assert!(!read.outgrown(0));
}

#[cfg(feature = "net")]
#[test]
fn the_flatpak_read_follows_only_what_changed_the_buffer_the_language_or_the_reserve() {
    let (_scratch, source) = flatpak_install("snapshot-follow", &[("flathub", &["A", "B"])]);
    let sandbox = pacman_sandbox("snapshot-follow-backend", &[("extra", &[gimp()])], &[]);
    let backend = probe(
        sandbox.root.clone(),
        Ok(sandbox.runtime()),
        conf_dump_all(&["extra"]),
    )
    .unwrap();
    // A control of its own: no builder thread runs against it.
    let shared = Shared {
        control: Mutex::new(Control {
            lang: lang("en"),
            asked: 0,
            trees: 0,
            editorial: 0,
            browse: false,
            link: false,
            archives: 0,
            flatpak: Some(Arc::clone(&source)),
            flatpak_trees: 0,
            flatpak_apps: (Vec::new(), Vec::new()),
            flatpak_installed: 0,
            stopped: false,
        }),
        changes: backend.catalog_changes(),
    };
    let reserve = crate::catalog::budget::index_reserve(1);
    assert!(reserve > 0);
    let mut read = FlatpakRead::with_limit(MAX_RETAINED_BYTES);

    // Nothing seen yet: the first pass is a change, and reads.
    assert!(read.follow(&shared, (1, 0), &lang("en"), 0));
    assert_eq!(kept_components(&read.read.as_ref().unwrap().0), 2);
    // The same counters, language and reserve: nothing changed.
    assert!(!read.follow(&shared, (1, 0), &lang("en"), 0));

    // The trees' counter moved.
    assert!(read.follow(&shared, (2, 0), &lang("en"), 0));
    assert!(!read.follow(&shared, (2, 0), &lang("en"), 0));
    // The installed apps' counter moved.
    assert!(read.follow(&shared, (2, 1), &lang("en"), 0));
    assert!(!read.follow(&shared, (2, 1), &lang("en"), 0));
    // The language changed.
    assert!(read.follow(&shared, (2, 1), &lang("fr"), 0));
    assert!(!read.follow(&shared, (2, 1), &lang("fr"), 0));
    // The share to hold back grew, then a smaller one changed nothing.
    assert!(read.follow(&shared, (2, 1), &lang("fr"), reserve));
    assert_eq!(read.reserved, reserve);
    assert!(!read.follow(&shared, (2, 1), &lang("fr"), reserve));
    assert!(!read.follow(&shared, (2, 1), &lang("fr"), 0));
}

#[cfg(feature = "net")]
#[test]
fn the_builder_holds_the_flatpak_read_and_the_build_in_one_budget_of_the_catalog() {
    let (_scratch, source) =
        flatpak_install("snapshot-handle-flatpak", &[("flathub", &["A", "B"])]);
    let bench = bench("snapshot-handle-flatpak-bench");
    let first = bench
        .snapshots
        .recv_timeout(GUARD)
        .expect("a first snapshot");
    assert_eq!(first.counts.flatpak_alone, 0);

    bench.handle.as_ref().unwrap().set_flatpak(Some(source));
    let with = loop {
        let next = bench.snapshots.recv_timeout(GUARD).expect("a rebuild");
        if next.counts.flatpak_alone > 0 {
            break next;
        }
    };
    // The 64 MiB of the catalog hold the read, the pacman documents' share
    // and the offers: nothing is left out of two small apps.
    assert_eq!(with.counts.flatpak_alone, 2);
    assert_eq!(with.counts.flatpak_left_out, 0);
    assert!(with.item(&app_id("org.example.A")).is_some());
}

// An app on Arch and Flathub shows the richest text of the two.

/// Arch's AppStream with one app, `foo`, its description `about` (a French
/// one too when `fr` is given), no publisher and no screenshot.
#[cfg(feature = "net")]
fn arch_with_text(about: &str, fr: Option<&str>) -> SwCatalog {
    let fr = fr
        .map(|text| format!("<description xml:lang=\"fr\"><p>{text}</p></description>"))
        .unwrap_or_default();
    let xml = format!(
        "<components version=\"1.0\"><component type=\"desktop-application\">\
         <id>org.example.foo</id><name>Foo</name><pkgname>foo</pkgname>\
         <description><p>{about}</p></description>{fr}\
         <categories><category>Utility</category></categories></component></components>"
    );
    SwCatalog {
        state: State::Present,
        collections: vec![(
            CollectionName::parse("extra.xml").unwrap(),
            appstream::parse(xml.as_bytes(), &Origin::default()).unwrap(),
        )],
        unread: Vec::new(),
    }
}

/// Flathub's component of the same app: `about` in English only, with a
/// list, a publisher and two screenshots.
#[cfg(feature = "net")]
fn flathub_rich(about: &str) -> FlatpakCatalog {
    flathub(&format!(
        "<component type=\"desktop-application\"><id>org.example.foo</id><name>Foo</name>\
         <summary>About Foo</summary>\
         <description><p>{about}</p><ul><li>One thing it does</li><li>Another</li></ul>\
         </description><developer id=\"org.example\"><name>Example Team</name></developer>\
         <categories><category>Utility</category></categories>\
         <screenshots><screenshot type=\"default\"><caption>The main window</caption>\
         <image type=\"source\">https://dl.flathub.org/media/foo/main.png</image>\
         <image type=\"thumbnail\" width=\"624\" height=\"351\">https://dl.flathub.org/media/foo/main-624.png</image>\
         <image type=\"thumbnail\" width=\"1248\" height=\"702\">https://dl.flathub.org/media/foo/main-1248.png</image>\
         </screenshot><screenshot>\
         <image type=\"source\">https://dl.flathub.org/media/foo/second.png</image>\
         </screenshot></screenshots>\
         <bundle type=\"flatpak\">app/org.example.foo/x86_64/stable</bundle></component>"
    ))
}

#[cfg(feature = "net")]
fn joined_foo(arch: &SwCatalog, flathub: &FlatpakCatalog, tag: &str) -> Item {
    let rows = [row("foo", Some("1-1"), None)];
    let input = FlatpakInput {
        catalog: flathub,
        installed: &[],
        system: &[],
    };
    let snapshot = Snapshot::build_full(
        &rows,
        arch,
        &Editorial::empty(),
        &lang(tag),
        1,
        None,
        None,
        Some(&input),
        &mut big_budget(),
    );
    assert_eq!(snapshot.items.len(), 1, "one card for Arch and Flathub");
    let item = snapshot.items[0].clone();
    assert_eq!(item.entry.offerings().len(), 2, "both offers on it");
    item
}

#[cfg(feature = "net")]
#[test]
fn a_joined_app_shows_the_longer_description_and_the_publisher_flathub_gives() {
    let item = joined_foo(
        &arch_with_text("Short.", None),
        &flathub_rich("A much longer paragraph that says what Foo does."),
        "en",
    );
    assert_eq!(
        item.description,
        vec![
            Block::Paragraph("A much longer paragraph that says what Foo does.".into()),
            Block::Bullets(vec!["One thing it does".into(), "Another".into()]),
        ]
    );
    assert_eq!(item.developer.as_deref(), Some("Example Team"));
}

#[cfg(feature = "net")]
#[test]
fn a_description_in_the_persons_language_beats_a_longer_one_in_english() {
    let item = joined_foo(
        &arch_with_text("Short.", Some("Courte.")),
        &flathub_rich("A much longer paragraph that says what Foo does."),
        "fr",
    );
    assert_eq!(item.description, vec![Block::Paragraph("Courte.".into())]);
    // In English both are, so the longer wins.
    let item = joined_foo(
        &arch_with_text("Short.", Some("Courte.")),
        &flathub_rich("A much longer paragraph that says what Foo does."),
        "en",
    );
    assert_eq!(item.description.len(), 2, "{:?}", item.description);
}

#[cfg(feature = "net")]
#[test]
fn a_tie_keeps_the_main_offer_text() {
    let item = joined_foo(
        &arch_with_text("Same length text.", None),
        &flathub(
            "<component type=\"desktop-application\"><id>org.example.foo</id><name>Foo</name>\
             <description><p>Sxme length text.</p></description>\
             <bundle type=\"flatpak\">app/org.example.foo/x86_64/stable</bundle></component>",
        ),
        "en",
    );
    assert_eq!(
        item.description,
        vec![Block::Paragraph("Same length text.".into())]
    );
}

#[cfg(feature = "net")]
#[test]
fn a_joined_app_takes_flathubs_screenshots_when_arch_has_none() {
    let item = joined_foo(
        &arch_with_text("Short.", None),
        &flathub_rich("Longer text."),
        "en",
    );
    let urls: Vec<&str> = item
        .screenshots
        .iter()
        .map(|shot| shot.url.as_str())
        .collect();
    // The smallest thumbnail at least 624 wide, else the source.
    assert_eq!(
        urls,
        [
            "https://dl.flathub.org/media/foo/main-624.png",
            "https://dl.flathub.org/media/foo/second.png",
        ]
    );
    assert_eq!(item.screenshots[0].width, Some(624));
    assert_eq!(
        item.screenshots[0]
            .caption
            .get(&lang("en"))
            .map(String::as_str),
        Some("The main window")
    );
}

#[test]
fn richest_never_takes_an_empty_text_and_keeps_order_on_a_tie() {
    use crate::catalog::Shot;
    let listing = |about: &[&str], developer: Option<&str>, shots: &[&str]| Listing {
        description: if about.is_empty() {
            Localized::new()
        } else {
            Localized::untranslated(
                about
                    .iter()
                    .map(|text| Block::Paragraph(text.to_string()))
                    .collect(),
            )
        },
        developer: developer
            .map(|name| Localized::untranslated(name.to_string()))
            .unwrap_or_default(),
        screenshots: shots
            .iter()
            .map(|url| Shot {
                url: url.to_string(),
                width: None,
                height: None,
                caption: Localized::new(),
            })
            .collect(),
        ..Listing::default()
    };
    let offering = |name: &str, listing: Listing| {
        Offering::new(
            PackageKey::Pacman {
                repo: Some("extra".parse().unwrap()),
                name: name.parse().unwrap(),
            },
            Status::Available {
                version: "1".into(),
            },
            listing,
        )
    };
    let offerings = [
        offering("a", listing(&["ab"], Some(""), &[])),
        offering("b", listing(&["", ""], None, &["https://e.invalid/1.png"])),
        offering(
            "c",
            listing(&["cd"], Some("C team"), &["https://e.invalid/2.png"]),
        ),
    ];
    let rich = richest(&offerings, &lang("en"));
    assert_eq!(rich.description, vec![Block::Paragraph("ab".into())]);
    assert_eq!(rich.developer.as_deref(), Some("C team"));
    assert_eq!(rich.screenshots.len(), 1);
    assert_eq!(rich.screenshots[0].url, "https://e.invalid/1.png");
    assert_eq!(richest(&[], &lang("en")), Richest::default());
}
