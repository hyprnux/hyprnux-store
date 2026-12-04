//! The data below is written by hand, in the shape of Flathub's AppStream
//! (`<bundle type="flatpak">` and `<launchable type="desktop-id">` per
//! application, a runtime with a `runtime/` ref). It is not a recording:
//! the first real run on the bench records the real ones.

use super::*;
use crate::catalog::appstream::{self, ComponentKind, Origin};
use crate::catalog::search::DocId;
use crate::catalog::Kind;
use crate::catalog::Listing;

/// A component of AppStream type `kind`, with the one bundle `reference`.
fn component(kind: &str, id: &str, launchable: Option<&str>, reference: &str) -> String {
    let launchable = launchable
        .map(|desktop| format!("<launchable type=\"desktop-id\">{desktop}</launchable>"))
        .unwrap_or_default();
    format!(
        "<component type=\"{kind}\"><id>{id}</id><name>{id} name</name>\
         <summary>About {id}</summary><bundle type=\"flatpak\">{reference}</bundle>\
         {launchable}</component>"
    )
}

/// An application whose bundle is its own id's stable ref.
fn app_component(id: &str, launchable: Option<&str>) -> String {
    let reference = format!("app/{}/x86_64/stable", normalize(id));
    component("desktop-application", id, launchable, &reference)
}

fn remote(name: &str, components: &[String]) -> (RemoteName, Collection) {
    let xml = format!(
        "<components version=\"0.16\" origin=\"{name}\">{}</components>",
        components.concat()
    );
    (
        name.parse().unwrap(),
        // Read as Flathub's are: with `<provides>`.
        appstream::parse(xml.as_bytes(), &Origin::default().with_provides()).unwrap(),
    )
}

fn flatpaks(remotes: Vec<(RemoteName, Collection)>) -> FlatpakCatalog {
    FlatpakCatalog {
        per_remote: remotes,
        unread: Vec::new(),
    }
}

/// A catalog app of one pacman package.
fn catalog_app(id: &str, package: &str) -> AppEntry {
    let key = PackageKey::Pacman {
        repo: Some("extra".parse().unwrap()),
        name: package.parse().unwrap(),
    };
    let offering = Offering::new(
        key,
        Status::Available {
            version: "1-1".to_string(),
        },
        Listing::default(),
    );
    let classification = classify(&Signals::appstream_only(ComponentKind::DesktopApplication));
    AppEntry {
        app: App::new(id.parse().unwrap(), [], classification.kind, vec![offering]).unwrap(),
        reason: classification.reason,
        component_kind: ComponentKind::DesktopApplication,
        stock_icon: None,
        cached_icons: None,
        install_date: None,
        license: None,
        updated_at: None,
        upstreams: Vec::new(),
        provides: Vec::new(),
    }
}

fn launchables(list: &[(&str, &[&str])]) -> Launchables {
    list.iter()
        .map(|(id, files)| {
            (
                id.parse().unwrap(),
                files.iter().map(|file| file.to_string()).collect(),
            )
        })
        .collect()
}

fn user_app(reference: &str, origin: &str, version: Option<&str>) -> UserApp {
    UserApp {
        reference: reference.parse().unwrap(),
        origin: origin.parse().unwrap(),
        version: version.map(str::to_owned),
        active: None,
    }
}

fn system_app(reference: &str, origin: &str) -> SystemApp {
    SystemApp {
        reference: reference.parse().unwrap(),
        origin: origin.parse().unwrap(),
    }
}

fn run<'a>(
    apps: &[AppEntry],
    launch: &Launchables,
    catalog: &'a FlatpakCatalog,
    installed: &[UserApp],
    system: &'a [SystemApp],
) -> Linked<'a> {
    let refs: Vec<&AppEntry> = apps.iter().collect();
    link(&refs, launch, catalog, installed, system)
}

fn describe(kind: &str, id: &AppId, row: &FlatpakRow<'_>) -> String {
    let PackageKey::Flatpak {
        installation,
        remote,
        flatpak_ref,
    } = &row.key
    else {
        panic!("a Flatpak offer has a Flatpak key");
    };
    let state = match &row.status {
        Status::Available { .. } => "available".to_string(),
        Status::Installed { version, .. } => format!("installed {version}"),
    };
    format!(
        "{kind} {id} {installation:?} {remote} {} {state}",
        flatpak_ref.as_str()
    )
}

/// Every offer of `linked` as a line, fused first.
fn lines(linked: &Linked<'_>) -> Vec<String> {
    let fused = linked
        .fused
        .iter()
        .map(|(id, row)| describe("fused", id, row));
    let alone = linked
        .alone
        .iter()
        .map(|row| describe("alone", &row.component.id, row));
    fused.chain(alone).collect()
}

/// The eight cases of the Flathub join in one catalog: a join by id, by id with a
/// `.desktop`, by launchable, an id twice, Chrome and Chromium, VS Code and
/// Code - OSS, an app only Flathub has, and a runtime.
struct Golden {
    apps: Vec<AppEntry>,
    launch: Launchables,
    catalog: FlatpakCatalog,
}

fn golden() -> Golden {
    let apps = vec![
        catalog_app("org.mozilla.firefox", "firefox"),
        catalog_app("org.gimp.GIMP", "gimp"),
        catalog_app("org.example.Writer", "writer"),
        catalog_app("org.example.Twin", "twin"),
        catalog_app("org.example.Twin.desktop", "twin-extra"),
        catalog_app("chromium.desktop", "chromium"),
        catalog_app("code-oss.desktop", "code"),
    ];
    let launch = launchables(&[
        ("org.mozilla.firefox", &["org.mozilla.firefox.desktop"]),
        ("org.example.Writer", &["writer.desktop"]),
        // Two builds that share a launchable (made up), which only the
        // never-joined pairs keep apart.
        ("chromium.desktop", &["chromium.desktop"]),
        ("code-oss.desktop", &["code-oss.desktop"]),
    ]);
    let flathub = remote(
        "flathub",
        &[
            // The same id.
            app_component("org.mozilla.firefox", Some("org.mozilla.firefox.desktop")),
            // An id with a `.desktop`, as older catalogs write it.
            component(
                "desktop-application",
                "org.gimp.GIMP.desktop",
                None,
                "app/org.gimp.GIMP/x86_64/stable",
            ),
            // Another id, the same launchable.
            app_component("org.example.WriterApp", Some("writer.desktop")),
            // An id the catalog has twice.
            app_component("org.example.Twin", None),
            app_component("com.google.Chrome", Some("chromium.desktop")),
            app_component("com.visualstudio.code", Some("code-oss.desktop")),
            // An app only Flathub has.
            app_component("org.gnome.Fractal", Some("org.gnome.Fractal.desktop")),
            // A runtime and an add-on are no app.
            component(
                "runtime",
                "org.freedesktop.Platform",
                None,
                "runtime/org.freedesktop.Platform/x86_64/23.08",
            ),
            component(
                "addon",
                "org.freedesktop.Platform.GL.default",
                None,
                "runtime/org.freedesktop.Platform.GL.default/x86_64/23.08",
            ),
        ],
    );
    Golden {
        apps,
        launch,
        catalog: flatpaks(vec![flathub]),
    }
}

#[test]
fn the_golden_of_eight_cases() {
    let Golden {
        apps,
        launch,
        catalog,
    } = golden();
    let linked = run(&apps, &launch, &catalog, &[], &[]);
    assert_eq!(
        lines(&linked),
        [
            "fused org.example.Writer User flathub app/org.example.WriterApp/x86_64/stable available",
            "fused org.gimp.GIMP User flathub app/org.gimp.GIMP/x86_64/stable available",
            "fused org.mozilla.firefox User flathub app/org.mozilla.firefox/x86_64/stable available",
            "alone com.google.Chrome User flathub app/com.google.Chrome/x86_64/stable available",
            "alone com.visualstudio.code User flathub app/com.visualstudio.code/x86_64/stable available",
            "alone org.gnome.Fractal User flathub app/org.gnome.Fractal/x86_64/stable available",
        ]
    );
    // The catalog's twin ids: joined to nothing, said once, and the
    // Flatpak app with that id is not shown under a catalog app's id.
    assert_eq!(linked.ambiguous, 1);
}

/// Arch's Chromium and Flathub's Chrome share a launchable (made up): no
/// join. The other way round has no real case: a Flathub id has three
/// parts at least, which `chromium` and `code-oss` have not.
#[test]
fn chrome_never_joins_archs_chromium() {
    let launch = launchables(&[("chromium.desktop", &["shared.desktop"])]);
    let apps = [catalog_app("chromium.desktop", "chromium")];
    let chrome = flatpaks(vec![remote(
        "flathub",
        &[app_component("com.google.Chrome", Some("shared.desktop"))],
    )]);
    let linked = run(&apps, &launch, &chrome, &[], &[]);
    assert!(linked.fused.is_empty());
    assert_eq!(linked.alone.len(), 1);
    assert_eq!(linked.ambiguous, 0);
    assert_eq!(linked.tally.guarded, 1);
}

#[test]
fn vs_code_never_joins_archs_code_oss() {
    let launch = launchables(&[("code-oss.desktop", &["shared.desktop"])]);
    let apps = [catalog_app("code-oss.desktop", "code")];
    let vs_code = flatpaks(vec![remote(
        "flathub",
        &[app_component(
            "com.visualstudio.code",
            Some("shared.desktop"),
        )],
    )]);
    let linked = run(&apps, &launch, &vs_code, &[], &[]);
    assert!(linked.fused.is_empty());
    assert_eq!(linked.alone.len(), 1);
}

#[test]
fn the_same_launchable_without_the_guard_would_join() {
    // The same shape as the Chrome case with ids that are not a never-joined
    // pair: it joins, which is what the guard is for.
    let launch = launchables(&[("org.example.One", &["shared.desktop"])]);
    let apps = [catalog_app("org.example.One", "one")];
    let other = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.example.Two", Some("shared.desktop"))],
    )]);
    let linked = run(&apps, &launch, &other, &[], &[]);
    assert_eq!(linked.fused.len(), 1);
    assert!(linked.alone.is_empty());
}

#[test]
fn ids_are_compared_with_their_case() {
    let apps = [catalog_app("org.example.app", "app")];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.example.App", None)],
    )]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert!(linked.fused.is_empty());
    assert_eq!(linked.alone.len(), 1);
}

#[test]
fn normalize_removes_one_final_desktop_only() {
    assert_eq!(normalize("org.gimp.GIMP.desktop"), "org.gimp.GIMP");
    assert_eq!(normalize("org.gimp.GIMP"), "org.gimp.GIMP");
    assert_eq!(
        normalize("org.gimp.GIMP.desktop.desktop"),
        "org.gimp.GIMP.desktop"
    );
    assert_eq!(normalize("org.gimp.GIMP.Desktop"), "org.gimp.GIMP.Desktop");
    assert_eq!(normalize("org.desktop.App"), "org.desktop.App");
}

#[test]
fn a_launchable_two_catalog_apps_have_joins_nothing() {
    let launch = launchables(&[
        ("org.example.One", &["shared.desktop"]),
        ("org.example.Two", &["shared.desktop"]),
    ]);
    let apps = [
        catalog_app("org.example.One", "one"),
        catalog_app("org.example.Two", "two"),
    ];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.example.Three", Some("shared.desktop"))],
    )]);
    let linked = run(&apps, &launch, &catalog, &[], &[]);
    assert!(linked.fused.is_empty());
    assert_eq!(linked.alone.len(), 1);
    assert_eq!(linked.ambiguous, 1);
}

#[test]
fn a_launchable_two_flatpak_apps_have_joins_nothing() {
    let launch = launchables(&[("org.example.One", &["shared.desktop"])]);
    let apps = [catalog_app("org.example.One", "one")];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            app_component("org.example.Two", Some("shared.desktop")),
            app_component("org.example.Three", Some("shared.desktop")),
        ],
    )]);
    let linked = run(&apps, &launch, &catalog, &[], &[]);
    assert!(linked.fused.is_empty());
    assert_eq!(linked.alone.len(), 2);
    assert_eq!(linked.ambiguous, 2);
}

#[test]
fn two_flatpak_apps_for_one_catalog_app_by_launchable_join_neither() {
    let launch = launchables(&[("org.example.One", &["a.desktop", "b.desktop"])]);
    let apps = [catalog_app("org.example.One", "one")];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            app_component("org.example.Two", Some("a.desktop")),
            app_component("org.example.Three", Some("b.desktop")),
        ],
    )]);
    let linked = run(&apps, &launch, &catalog, &[], &[]);
    assert!(linked.fused.is_empty());
    assert_eq!(linked.ambiguous, 2);
}

#[test]
fn an_id_found_twice_in_one_remote_joins_nothing() {
    let apps = [catalog_app("org.example.App", "app")];
    // The same app under two ids of one remote.
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            app_component("org.example.App", None),
            component(
                "desktop-application",
                "org.example.App.desktop",
                None,
                "app/org.example.App/x86_64/stable",
            ),
        ],
    )]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert!(linked.fused.is_empty());
    assert_eq!(linked.ambiguous, 1);
    // Neither of the two is shown as an app of its own beside the catalog's.
    assert!(linked.alone.is_empty());
}

#[test]
fn the_same_app_in_another_remote_stays_an_app_of_its_own() {
    let apps = [catalog_app("org.example.App", "app")];
    let catalog = flatpaks(vec![
        remote("flathub", &[app_component("org.example.App", None)]),
        remote("gnome-nightly", &[app_component("org.example.App", None)]),
    ]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert_eq!(linked.ambiguous, 0);
    // Flathub's joins by id; the other remote's offer is not fused.
    assert_eq!(
        lines(&linked),
        [
            "fused org.example.App User flathub app/org.example.App/x86_64/stable available",
            "alone org.example.App User gnome-nightly app/org.example.App/x86_64/stable available",
        ]
    );
    // Applied: the catalog app holds pacman's and Flathub's offers, the
    // other remote's is its own app beside it.
    let mut entries = entries_of(&apps);
    apply(&mut entries, linked);
    let ids = app_ids(&entries);
    assert_eq!(ids, ["org.example.App", "org.example.App.gnome-nightly"]);
    assert_eq!(
        entries[0]
            .offerings()
            .iter()
            .map(Offering::source)
            .collect::<Vec<_>>(),
        [SourceId::Pacman, SourceId::Flatpak]
    );
    assert!(entries[1]
        .offerings()
        .iter()
        .all(|offering| matches!(&offering.key, PackageKey::Flatpak { remote, .. } if remote.as_str() == "gnome-nightly")));
}

/// A third party's remote offering an app under the catalog app's id, by
/// its launchable, or under the id an alias or a provided id names: no
/// rule joins it, so its offer is never shown as the catalog app's.
#[test]
fn a_third_party_remote_joins_by_no_rule() {
    let mut firefox = catalog_app("org.mozilla.firefox", "firefox");
    firefox.provides = vec!["org.example.Provided".parse().unwrap()];
    let apps = [firefox, catalog_app("code-oss.desktop", "code")];
    let launch = launchables(&[("org.mozilla.firefox", &["org.mozilla.firefox.desktop"])]);
    let catalog = flatpaks(vec![remote(
        "third-party",
        &[
            app_component("org.mozilla.firefox", Some("org.mozilla.firefox.desktop")),
            app_component("org.example.Launched", Some("org.mozilla.firefox.desktop")),
            app_component("org.example.Provided", None),
        ],
    )]);
    let refs: Vec<&AppEntry> = apps.iter().collect();
    let aliases = [("org.mozilla.firefox", "org.example.Aliased")];
    let linked = link_with(&aliases, NEVER_JOINED, &refs, &launch, &catalog, &[], &[]);
    assert!(linked.fused.is_empty(), "{:?}", lines(&linked));
    assert_eq!(linked.alone.len(), 3);
    assert_eq!(linked.ambiguous, 0);
    assert_eq!(linked.tally, Tally::default());

    let mut entries = entries_of(&apps);
    apply(&mut entries, linked);
    let ids = app_ids(&entries);
    assert_eq!(
        ids,
        [
            "code-oss.desktop",
            "org.example.Launched",
            "org.example.Provided",
            "org.mozilla.firefox",
            "org.mozilla.firefox.third-party",
        ]
    );
    // The catalog app is untouched.
    assert_eq!(entries_of(&apps)[1], entries[3]);
    // Applying again changes nothing.
    let again = entries.clone();
    let refs: Vec<&AppEntry> = apps.iter().collect();
    apply(
        &mut entries,
        link_with(&aliases, NEVER_JOINED, &refs, &launch, &catalog, &[], &[]),
    );
    assert_eq!(entries, again);
}

#[test]
fn another_remotes_app_joins_by_an_alias_naming_that_remote_only() {
    let apps = [catalog_app("org.example.App", "app")];
    let catalog = flatpaks(vec![
        remote("nightly", &[app_component("org.example.AppNightly", None)]),
        remote(
            "third-party",
            &[app_component("org.example.AppNightly", None)],
        ),
    ]);
    let refs: Vec<&AppEntry> = apps.iter().collect();
    let linked = link_with_remotes(
        &[],
        &[("nightly", "org.example.App", "org.example.AppNightly")],
        NEVER_JOINED,
        &refs,
        &Launchables::new(),
        &catalog,
        &[],
        &[],
    );
    assert_eq!(
        lines(&linked),
        [
            "fused org.example.App User nightly app/org.example.AppNightly/x86_64/stable available",
            "alone org.example.AppNightly User third-party app/org.example.AppNightly/x86_64/stable available",
        ]
    );
    assert_eq!(linked.tally.by_alias, 1);
    // A Flathub alias never names another remote's app.
    let flathub_alias = link_with(
        &[("org.example.App", "org.example.AppNightly")],
        NEVER_JOINED,
        &refs,
        &Launchables::new(),
        &catalog,
        &[],
        &[],
    );
    assert!(flathub_alias.fused.is_empty());
    // Nor a remote alias a never-joined pair.
    let chromium = [catalog_app("chromium.desktop", "chromium")];
    let refs: Vec<&AppEntry> = chromium.iter().collect();
    let catalog = flatpaks(vec![remote(
        "google",
        &[app_component("com.google.Chrome", None)],
    )]);
    let guarded = link_with_remotes(
        &[],
        &[("google", "chromium.desktop", "com.google.Chrome")],
        NEVER_JOINED,
        &refs,
        &Launchables::new(),
        &catalog,
        &[],
        &[],
    );
    assert!(guarded.fused.is_empty());
    assert_eq!(guarded.tally.guarded, 1);
}

#[test]
fn the_same_app_in_two_other_remotes_is_one_app_of_its_own() {
    let catalog = flatpaks(vec![
        remote("gnome-nightly", &[app_component("org.example.App", None)]),
        remote("kde-nightly", &[app_component("org.example.App", None)]),
    ]);
    let mut entries = Vec::new();
    apply(
        &mut entries,
        run(&[], &Launchables::new(), &catalog, &[], &[]),
    );
    assert_eq!(entries.len(), 1);
    assert_eq!(app_ids(&entries), ["org.example.App"]);
    assert_eq!(entries[0].offerings().len(), 2);
    // Beside Flathub's app of the same id: one app per other remote.
    let catalog = flatpaks(vec![
        remote("flathub", &[app_component("org.example.App", None)]),
        remote("gnome-nightly", &[app_component("org.example.App", None)]),
        remote("kde-nightly", &[app_component("org.example.App", None)]),
    ]);
    let mut entries = Vec::new();
    apply(
        &mut entries,
        run(&[], &Launchables::new(), &catalog, &[], &[]),
    );
    let ids = app_ids(&entries);
    assert_eq!(
        ids,
        [
            "org.example.App",
            "org.example.App.gnome-nightly",
            "org.example.App.kde-nightly",
        ]
    );
    let once = entries.clone();
    apply(
        &mut entries,
        run(&[], &Launchables::new(), &catalog, &[], &[]),
    );
    assert_eq!(entries, once);
}

#[test]
fn a_system_copy_goes_with_the_offer_of_its_own_remote() {
    let catalog = flatpaks(vec![
        remote("aaa-extra", &[app_component("org.example.App", None)]),
        remote("flathub", &[app_component("org.example.App", None)]),
    ]);
    let system = [system_app("app/org.example.App/x86_64/stable", "flathub")];
    let linked = run(&[], &Launchables::new(), &catalog, &[], &system);
    assert_eq!(
        lines(&linked),
        [
            "alone org.example.App User aaa-extra app/org.example.App/x86_64/stable available",
            "alone org.example.App User flathub app/org.example.App/x86_64/stable available",
            "alone org.example.App System flathub app/org.example.App/x86_64/stable installed ",
        ]
    );
}

#[test]
fn a_bundle_naming_another_apps_ref_is_not_offered() {
    let apps = [catalog_app("org.example.App", "app")];
    // A remote's component for one app that points at another's ref.
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[component(
            "desktop-application",
            "org.example.App",
            None,
            "app/org.mozilla.firefox/x86_64/stable",
        )],
    )]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert_eq!(linked, Linked::default());
}

#[test]
fn a_component_with_no_app_bundle_is_not_offered() {
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            "<component type=\"desktop-application\"><id>org.example.App</id>\
           <name>App</name></component>"
                .to_string(),
        ],
    )]);
    let linked = run(&[], &Launchables::new(), &catalog, &[], &[]);
    assert_eq!(linked, Linked::default());
}

#[test]
fn the_editorial_aliases_join_what_the_ids_do_not() {
    let apps = [catalog_app("org.example.Old", "old")];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.example.New", None)],
    )]);
    let refs: Vec<&AppEntry> = apps.iter().collect();
    let none = Launchables::new();
    let aliases = [("org.example.Old", "org.example.New")];
    let linked = link_with(&aliases, NEVER_JOINED, &refs, &none, &catalog, &[], &[]);
    assert_eq!(linked.fused.len(), 1);
    assert_eq!(linked.fused[0].0.as_str(), "org.example.Old");
    assert_eq!(linked.tally.by_alias, 1);
    // The same catalog without the alias: two apps.
    let plain = link_with(&[], NEVER_JOINED, &refs, &none, &catalog, &[], &[]);
    assert!(plain.fused.is_empty());
    assert_eq!(plain.alone.len(), 1);
    // An alias never joins a never-joined pair.
    let chromium = [catalog_app("chromium.desktop", "chromium")];
    let chrome = flatpaks(vec![remote(
        "flathub",
        &[app_component("com.google.Chrome", None)],
    )]);
    let refs: Vec<&AppEntry> = chromium.iter().collect();
    let aliases = [("chromium.desktop", "com.google.Chrome")];
    let linked = link_with(&aliases, NEVER_JOINED, &refs, &none, &chrome, &[], &[]);
    assert!(linked.fused.is_empty());
    assert_eq!(linked.tally.guarded, 1);
}

/// The table itself: each id once on each side, no pair the guard refuses,
/// and real ids (each parses as an app id).
#[test]
fn the_aliases_name_each_app_once_and_no_never_joined_pair() {
    assert!(!ALIASES.is_empty());
    let catalog: BTreeSet<&str> = ALIASES.iter().map(|(c, _)| normalize(c)).collect();
    let flathub: BTreeSet<&str> = ALIASES.iter().map(|(_, f)| normalize(f)).collect();
    assert_eq!(catalog.len(), ALIASES.len());
    assert_eq!(flathub.len(), ALIASES.len());
    for (c, f) in ALIASES {
        assert!(
            c.parse::<AppId>().is_ok() && f.parse::<AppId>().is_ok(),
            "{c} {f}"
        );
        let app = catalog_app(c, "app");
        assert!(
            !never_joined(NEVER_JOINED, &app.app, normalize(f)),
            "{c} {f}"
        );
    }
}

#[test]
fn an_offer_is_installed_for_the_same_ref_from_the_same_remote_only() {
    let apps = [catalog_app("org.example.App", "app")];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.example.App", None)],
    )]);
    let status_of = |installed: &[UserApp]| {
        let linked = run(&apps, &Launchables::new(), &catalog, installed, &[]);
        assert_eq!(linked.fused.len(), 1);
        linked.fused[0].1.status.clone()
    };
    let available = Status::Available {
        version: String::new(),
    };
    assert_eq!(status_of(&[]), available);
    // The same app from another remote, or another branch: not this offer.
    assert_eq!(
        status_of(&[user_app(
            "app/org.example.App/x86_64/stable",
            "elsewhere",
            None
        )]),
        available
    );
    assert_eq!(
        status_of(&[user_app("app/org.example.App/x86_64/beta", "flathub", None)]),
        available
    );
    assert_eq!(
        status_of(&[user_app(
            "app/org.example.App/x86_64/stable",
            "flathub",
            Some("1.2.3")
        )]),
        Status::Installed {
            version: "1.2.3".to_string(),
            reason: InstallReason::Explicit,
            offered: Some("1.2.3".to_string()),
            update: false,
        }
    );
}

#[test]
fn an_app_of_the_system_is_a_second_offer_installed_and_the_persons_stays() {
    let apps = [catalog_app("org.example.App", "app")];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.example.App", None)],
    )]);
    let system = [system_app("app/org.example.App/x86_64/stable", "flathub")];
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &system);
    assert_eq!(
        lines(&linked),
        [
            "fused org.example.App User flathub app/org.example.App/x86_64/stable available",
            "fused org.example.App System flathub app/org.example.App/x86_64/stable installed ",
        ]
    );
    // Both installed: two keys, so a removal names one of them.
    let both = run(
        &apps,
        &Launchables::new(),
        &catalog,
        &[user_app(
            "app/org.example.App/x86_64/stable",
            "flathub",
            Some("2.0"),
        )],
        &system,
    );
    let keys: BTreeSet<&PackageKey> = both.fused.iter().map(|(_, row)| &row.key).collect();
    assert_eq!(keys.len(), 2);
    assert!(both
        .fused
        .iter()
        .all(|(_, row)| matches!(row.status, Status::Installed { .. })));
}

#[test]
fn a_system_app_no_remote_of_the_person_offers_is_not_listed() {
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.example.Other", None)],
    )]);
    let system = [system_app("app/org.example.App/x86_64/stable", "flathub")];
    let linked = run(&[], &Launchables::new(), &catalog, &[], &system);
    assert_eq!(linked.alone.len(), 1);
    assert_eq!(linked.alone[0].component.id.as_str(), "org.example.Other");
}

#[test]
fn a_system_app_of_two_remotes_with_the_same_app_is_one_offer() {
    let catalog = flatpaks(vec![
        remote("flathub", &[app_component("org.example.App", None)]),
        remote("mirror", &[app_component("org.example.App", None)]),
    ]);
    let system = [system_app("app/org.example.App/x86_64/stable", "flathub")];
    let linked = run(&[], &Launchables::new(), &catalog, &[], &system);
    let system_rows = linked
        .alone
        .iter()
        .filter(|row| {
            matches!(
                row.key,
                PackageKey::Flatpak {
                    installation: FlatpakInstallation::System,
                    ..
                }
            )
        })
        .count();
    assert_eq!(system_rows, 1);
}

#[test]
fn the_result_does_not_depend_on_the_order_of_the_inputs() {
    let Golden {
        apps,
        launch,
        catalog,
    } = golden();
    let installed = [
        user_app("app/org.gnome.Fractal/x86_64/stable", "flathub", Some("7")),
        user_app("app/org.gimp.GIMP/x86_64/stable", "flathub", None),
    ];
    let system = [
        system_app("app/org.mozilla.firefox/x86_64/stable", "flathub"),
        system_app("app/org.gnome.Fractal/x86_64/stable", "flathub"),
    ];
    let first = run(&apps, &launch, &catalog, &installed, &system);

    // The same inputs in reverse order: a second copy, since the offers of
    // `first` borrow the components of the first one.
    let Golden {
        apps: mut reversed_apps,
        launch: reversed_launch,
        catalog: mut reversed_catalog,
    } = golden();
    reversed_apps.reverse();
    for (_, collection) in &mut reversed_catalog.per_remote {
        collection.components.reverse();
    }
    let reversed_installed: Vec<UserApp> = installed.iter().rev().cloned().collect();
    let reversed_system: Vec<SystemApp> = system.iter().rev().cloned().collect();
    let second = run(
        &reversed_apps,
        &reversed_launch,
        &reversed_catalog,
        &reversed_installed,
        &reversed_system,
    );
    assert_eq!(first, second);
    // And the installed ones are there to compare.
    assert!(first
        .alone
        .iter()
        .any(|row| matches!(row.status, Status::Installed { .. })));
}

#[test]
fn linking_twice_gives_the_same_result() {
    let Golden {
        apps,
        launch,
        catalog,
    } = golden();
    assert_eq!(
        run(&apps, &launch, &catalog, &[], &[]),
        run(&apps, &launch, &catalog, &[], &[])
    );
}

/// The ids of `entries`, in their order (the apps' only).
fn app_ids(entries: &[Entry]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|entry| match entry.id() {
            DocId::App(id) => Some(id.to_string()),
            _ => None,
        })
        .collect()
}

fn entries_of(apps: &[AppEntry]) -> Vec<Entry> {
    let mut entries: Vec<Entry> = apps.iter().cloned().map(Entry::App).collect();
    entries.sort_by_key(Entry::id);
    entries
}

fn link_entries<'a>(
    entries: &[Entry],
    launch: &Launchables,
    catalog: &'a FlatpakCatalog,
    installed: &[UserApp],
    system: &'a [SystemApp],
) -> Linked<'a> {
    let apps: Vec<&AppEntry> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::App(app) => Some(app),
            _ => None,
        })
        .collect();
    link(&apps, launch, catalog, installed, system)
}

#[test]
fn applying_the_offers_twice_is_applying_them_once_and_a_second_link_has_nothing_to_add() {
    let Golden {
        apps,
        launch,
        catalog,
    } = golden();
    let mut once = entries_of(&apps);
    apply(&mut once, run(&apps, &launch, &catalog, &[], &[]));

    // Applied again: the same entries.
    let mut twice = once.clone();
    apply(&mut twice, run(&apps, &launch, &catalog, &[], &[]));
    assert_eq!(once, twice);

    // Linked again over what was applied: nothing to add, the same
    // ambiguity.
    let again = link_entries(&once, &launch, &catalog, &[], &[]);
    assert!(again.fused.is_empty(), "{:?}", lines(&again));
    assert!(again.alone.is_empty(), "{:?}", lines(&again));
    assert_eq!(again.ambiguous, 1);
    let mut thrice = once.clone();
    apply(&mut thrice, again);
    assert_eq!(once, thrice);
}

#[test]
fn apply_adds_offers_to_the_apps_they_join_and_apps_of_their_own_in_id_order() {
    let Golden {
        apps,
        launch,
        catalog,
    } = golden();
    let mut entries = entries_of(&apps);
    let before = entries.len();
    apply(&mut entries, run(&apps, &launch, &catalog, &[], &[]));
    // The three apps only Flathub has.
    assert_eq!(entries.len(), before + 3);
    let ids: Vec<DocId> = entries.iter().map(Entry::id).collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted);

    let find = |id: &str| {
        entries
            .iter()
            .find(|entry| entry.id() == DocId::App(id.parse().unwrap()))
            .unwrap_or_else(|| panic!("{id}"))
    };
    // Firefox: pacman's offer first, Flathub's second.
    let sources: Vec<SourceId> = find("org.mozilla.firefox")
        .offerings()
        .iter()
        .map(Offering::source)
        .collect();
    assert_eq!(sources, [SourceId::Pacman, SourceId::Flatpak]);
    // The one Flathub has alone is an application with its text.
    let fractal = find("org.gnome.Fractal");
    assert_eq!(fractal.kind(), Kind::Application);
    assert_eq!(fractal.offerings().len(), 1);
    assert_eq!(
        fractal.offerings()[0]
            .listing
            .component
            .as_ref()
            .unwrap()
            .as_str(),
        "org.gnome.Fractal"
    );
    // The twin ids kept their one offer each.
    assert_eq!(find("org.example.Twin").offerings().len(), 1);
    assert_eq!(find("org.example.Twin.desktop").offerings().len(), 1);
}

#[test]
fn an_app_only_flathub_has_is_installed_when_the_person_has_it() {
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.gnome.Fractal", None)],
    )]);
    let installed = [user_app(
        "app/org.gnome.Fractal/x86_64/stable",
        "flathub",
        Some("7"),
    )];
    let mut entries = Vec::new();
    apply(
        &mut entries,
        run(&[], &Launchables::new(), &catalog, &installed, &[]),
    );
    assert_eq!(entries.len(), 1);
    assert!(entries[0].offerings()[0].is_installed());
}

#[test]
fn the_launchables_of_a_component_in_two_collections_are_joined() {
    let first = remote(
        "flathub",
        &[app_component("org.example.App", Some("a.desktop"))],
    );
    let second = remote(
        "other",
        &[app_component("org.example.App", Some("b.desktop"))],
    );
    let both = catalog_launchables([&first.1, &second.1]);
    let swapped = catalog_launchables([&second.1, &first.1]);
    assert_eq!(both, swapped);
    let files: Vec<&str> = both[&"org.example.App".parse::<AppId>().unwrap()]
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(files, ["a.desktop", "b.desktop"]);
}

fn offering(key: PackageKey, installed: bool) -> Offering {
    let status = if installed {
        Status::Installed {
            version: "1".to_string(),
            reason: InstallReason::Explicit,
            offered: None,
            update: false,
        }
    } else {
        Status::Available {
            version: "1".to_string(),
        }
    };
    Offering::new(key, status, Listing::default())
}

fn pacman_key() -> PackageKey {
    PackageKey::Pacman {
        repo: Some("extra".parse().unwrap()),
        name: "app".parse().unwrap(),
    }
}

fn flatpak_key(remote: &str) -> PackageKey {
    PackageKey::Flatpak {
        installation: FlatpakInstallation::User,
        remote: remote.parse().unwrap(),
        flatpak_ref: "app/org.example.App/x86_64/stable".parse().unwrap(),
    }
}

fn app_of(offerings: Vec<Offering>) -> App {
    App::new(
        "org.example.App".parse().unwrap(),
        [],
        Kind::Application,
        offerings,
    )
    .unwrap()
}

fn main_key(app: &App, order: &SourceOrder) -> PackageKey {
    main_offering(app.offerings(), None, order, None)
        .unwrap()
        .key
        .clone()
}

#[test]
fn pacman_stays_the_main_offering_and_flathub_is_the_second() {
    let app = app_of(vec![
        offering(pacman_key(), false),
        offering(flatpak_key("flathub"), false),
    ]);
    assert_eq!(main_key(&app, &SourceOrder::default()), pacman_key());
}

#[test]
fn an_app_only_flathub_has_offers_flathub_as_the_main() {
    let app = app_of(vec![offering(flatpak_key("flathub"), false)]);
    assert_eq!(
        main_key(&app, &SourceOrder::default()),
        flatpak_key("flathub")
    );
}

#[test]
fn a_remote_added_by_hand_is_never_in_front_of_flathub() {
    // `aaa-extra` sorts before `flathub` in the keys' own order, which the
    // ranking falls back on between two offers of one source: left alone it
    // would win.
    let app = app_of(vec![
        offering(flatpak_key("aaa-extra"), false),
        offering(flatpak_key("flathub"), false),
    ]);
    let order = SourceOrder::default();
    assert_eq!(
        app.main_offering(None, &order, None).key,
        flatpak_key("aaa-extra")
    );
    assert_eq!(main_key(&app, &order), flatpak_key("flathub"));
}

#[test]
fn a_remote_added_by_hand_is_never_in_front_of_pacman_whatever_the_order() {
    let app = app_of(vec![
        offering(pacman_key(), false),
        offering(flatpak_key("aaa-extra"), false),
    ]);
    let flatpak_first = SourceOrder::new([SourceId::Flatpak]).0;
    assert_eq!(main_key(&app, &flatpak_first), pacman_key());
    // Flathub's own offer follows the person's order.
    let app = app_of(vec![
        offering(pacman_key(), false),
        offering(flatpak_key("flathub"), false),
    ]);
    assert_eq!(main_key(&app, &flatpak_first), flatpak_key("flathub"));
}

#[test]
fn a_remote_added_by_hand_is_the_main_offering_when_alone_or_installed() {
    let alone = app_of(vec![offering(flatpak_key("aaa-extra"), false)]);
    assert_eq!(
        main_key(&alone, &SourceOrder::default()),
        flatpak_key("aaa-extra")
    );
    let installed = app_of(vec![
        offering(flatpak_key("aaa-extra"), true),
        offering(flatpak_key("flathub"), false),
    ]);
    assert_eq!(
        main_key(&installed, &SourceOrder::default()),
        flatpak_key("aaa-extra")
    );
}

/// The key of the main offering of `offers`, as the card and the page take
/// it (the offers as they come, whatever their order).
fn main_of(offers: &[Offering], order: &SourceOrder) -> PackageKey {
    main_offering(offers, None, order, None)
        .expect("there are offers")
        .key
        .clone()
}

#[test]
fn of_two_flatpak_offers_the_foreign_one_is_taken_only_when_installed_or_alone() {
    let order = SourceOrder::default();
    // One remote's name sorts before Flathub's, the other's after: the
    // ranking's fallback on the keys cannot be what keeps Flathub's first.
    for foreign in ["aaa-extra", "zzz-extra"] {
        let hand = |installed| offering(flatpak_key(foreign), installed);
        let flathub = |installed| offering(flatpak_key("flathub"), installed);
        for reversed in [false, true] {
            let in_order = |mut offers: Vec<Offering>| {
                if reversed {
                    offers.reverse();
                }
                main_of(&offers, &order)
            };
            // Neither installed: Flathub's, in whatever order they come.
            assert_eq!(
                in_order(vec![hand(false), flathub(false)]),
                flatpak_key("flathub"),
                "{foreign}, reversed: {reversed}"
            );
            // The remote added by hand installed: its own offer.
            assert_eq!(
                in_order(vec![hand(true), flathub(false)]),
                flatpak_key(foreign),
                "{foreign}, reversed: {reversed}"
            );
            // Flathub's installed, the other not: Flathub's.
            assert_eq!(
                in_order(vec![hand(false), flathub(true)]),
                flatpak_key("flathub"),
                "{foreign}, reversed: {reversed}"
            );
        }
        // Alone: the only offer there is.
        assert_eq!(main_of(&[hand(false)], &order), flatpak_key(foreign));
        assert_eq!(main_of(&[hand(true)], &order), flatpak_key(foreign));
    }
    // Two remotes added by hand and no other source: still one of them.
    let two = [
        offering(flatpak_key("aaa-extra"), false),
        offering(flatpak_key("zzz-extra"), false),
    ];
    assert_eq!(main_of(&two, &order), flatpak_key("aaa-extra"));
    // No offers, no main one.
    assert!(main_offering(&[], None, &order, None).is_none());
}

#[test]
fn only_a_flatpak_offer_of_another_remote_than_flathub_is_foreign() {
    assert!(is_foreign(&flatpak_key("aaa-extra")));
    assert!(!is_foreign(&flatpak_key(FLATHUB_REMOTE_NAME)));
    assert!(!is_foreign(&pacman_key()));
}

fn big_component(id: &str) -> String {
    let reference = format!("app/{id}/x86_64/stable");
    format!(
        "<component type=\"desktop-application\"><id>{id}</id><name>{id}</name>\
         <description><p>{}</p></description>\
         <bundle type=\"flatpak\">{reference}</bundle></component>",
        "word ".repeat(8_000)
    )
}

fn en() -> Lang {
    "en".parse().unwrap()
}

/// What the index will take for each alone offer of `linked`, in the order
/// [`within`] counts them: the tally of a fresh index, as `within` makes it.
fn shares(linked: &Linked<'_>) -> Vec<usize> {
    let mut tally = IndexTally::new(&en());
    linked
        .alone
        .iter()
        .map(|row| index_share(&mut tally, row))
        .collect()
}

#[test]
fn the_offers_stop_at_the_first_that_does_not_fit_the_budget() {
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            big_component("org.example.Big"),
            app_component("org.example.Small", None),
        ],
    )]);
    let linked = run(&[], &Launchables::new(), &catalog, &[], &[]);
    assert_eq!(linked.alone.len(), 2);
    let share = shares(&linked);
    let small = row_bytes(&linked.alone[1]) + share[1];
    assert!(
        row_bytes(&linked.alone[0]) > 2 * small,
        "the big one is big"
    );

    // Room for the small one twice, not for the big one: the big one is
    // first, so nothing is kept, even though the small one would fit.
    let mut budget = RetainedBudget::new(2 * small);
    let (kept, left_out) = within(&mut budget, &en(), linked.clone());
    assert!(kept.alone.is_empty());
    assert_eq!(left_out, 2);

    // Room for both: all are kept, and the budget is taken.
    let all = row_bytes(&linked.alone[0]) + row_bytes(&linked.alone[1]) + share[0] + share[1];
    let mut budget = RetainedBudget::new(all + 1);
    let (kept, left_out) = within(&mut budget, &en(), linked.clone());
    assert_eq!((kept.alone.len(), left_out), (2, 0));
    assert_eq!(budget.left(), 1);

    // Room for the big one only: it is kept, the small one is not.
    let big = row_bytes(&linked.alone[0]) + share[0];
    let mut budget = RetainedBudget::new(big + 1);
    let (kept, left_out) = within(&mut budget, &en(), linked);
    assert_eq!(kept.alone.len(), 1);
    assert_eq!(kept.alone[0].component.id.as_str(), "org.example.Big");
    assert_eq!(left_out, 1);
}

#[test]
fn an_offer_pays_the_index_share_once_per_app() {
    // The person's offer and the system's copy: two offers, one app in
    // the index.
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.example.App", None)],
    )]);
    let system = [system_app("app/org.example.App/x86_64/stable", "flathub")];
    let linked = run(&[], &Launchables::new(), &catalog, &[], &system);
    assert_eq!(linked.alone.len(), 2);
    let share = shares(&linked);
    // The second offer adds no word the first did not: what it pays beyond
    // the floor of a share is less than a share, never a second share.
    let second = share[1].saturating_sub(INDEX_BYTES_PER_DOC);
    assert!(second < INDEX_BYTES_PER_DOC, "{second}");
    let both = row_bytes(&linked.alone[0]) + row_bytes(&linked.alone[1]) + share[0] + second;
    let mut budget = RetainedBudget::new(both + 1);
    let (kept, left_out) = within(&mut budget, &en(), linked.clone());
    assert_eq!((kept.alone.len(), left_out), (2, 0));
    // One byte short of that, as if the second app paid a share too.
    let mut budget = RetainedBudget::new(both - 1);
    let (kept, left_out) = within(&mut budget, &en(), linked);
    assert_eq!((kept.alone.len(), left_out), (1, 1));
}

#[test]
fn a_budget_of_nothing_keeps_no_offer_but_still_counts_the_ambiguity() {
    let Golden {
        apps,
        launch,
        catalog,
    } = golden();
    let linked = run(&apps, &launch, &catalog, &[], &[]);
    let total = linked.fused.len() + linked.alone.len();
    let mut budget = RetainedBudget::new(0);
    let (kept, left_out) = within(&mut budget, &en(), linked);
    assert!(kept.fused.is_empty() && kept.alone.is_empty());
    assert_eq!(left_out, total);
    assert_eq!(kept.ambiguous, 1);
}

/// `count` words of `length` letters after a number that makes each one
/// differ from every other, from a fixed seed.
fn long_words(seed: u64, count: usize, length: usize) -> Vec<String> {
    let mut state = seed;
    (0..count)
        .map(|n| {
            let mut word = format!("{n:04}");
            for _ in 0..length {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                word.push(char::from(b'a' + ((state >> 33) % 26) as u8));
            }
            word
        })
        .collect()
}

/// An application with a thousand long keywords of its own: small as the
/// XML read (about 130 KB), large once indexed.
fn rich_app(id: &str) -> String {
    let reference = format!("app/{id}/x86_64/stable");
    let keywords: String = long_words(11, 1024, 116)
        .iter()
        .map(|word| format!("<keyword>{word}</keyword>"))
        .collect();
    format!(
        "<component type=\"desktop-application\"><id>{id}</id><name>{id}</name>\
         <keywords>{keywords}</keywords>\
         <bundle type=\"flatpak\">{reference}</bundle></component>"
    )
}

#[test]
fn an_offer_with_a_thousand_long_words_is_not_counted_as_a_flat_share() {
    let catalog = flatpaks(vec![remote("flathub", &[rich_app("org.example.Rich")])]);
    let linked = run(&[], &Launchables::new(), &catalog, &[], &[]);
    assert_eq!(linked.alone.len(), 1);
    let row = row_bytes(&linked.alone[0]);
    let share = shares(&linked)[0];
    // The share is far above the flat figure the index was once counted at.
    assert!(share > 50 * INDEX_BYTES_PER_DOC, "{share}");

    // Room for the row and the flat share: the offer does not fit, the
    // count being of its words.
    let mut budget = RetainedBudget::new(row + INDEX_BYTES_PER_DOC + 1);
    let (kept, left_out) = within(&mut budget, &en(), linked.clone());
    assert!(kept.alone.is_empty());
    assert_eq!(left_out, 1);
    assert_eq!(budget.used(), 0);

    // Room for the row and what its words weigh: it fits.
    let mut budget = RetainedBudget::new(row + share);
    let (kept, left_out) = within(&mut budget, &en(), linked);
    assert_eq!((kept.alone.len(), left_out), (1, 0));
    assert_eq!(budget.left(), 0);
}

#[test]
fn the_offers_borrow_the_reads_components_instead_of_copying_them() {
    let Golden {
        apps,
        launch,
        catalog,
    } = golden();
    let linked = run(&apps, &launch, &catalog, &[], &[]);
    assert!(!linked.fused.is_empty() && !linked.alone.is_empty());
    let in_the_read = |component: &Component| {
        catalog.per_remote.iter().any(|(_, collection)| {
            collection
                .components
                .iter()
                .any(|held| std::ptr::eq(held, component))
        })
    };
    // Each row is the read's own component: nothing was cloned to be cut
    // to the budget, and `within` keeps those references as they are.
    fn rows<'a>(linked: &Linked<'a>) -> Vec<&'a Component> {
        linked
            .fused
            .iter()
            .map(|(_, row)| row.component)
            .chain(linked.alone.iter().map(|row| row.component))
            .collect()
    }
    let held = rows(&linked);
    assert!(held.iter().all(|component| in_the_read(component)));
    let mut budget = RetainedBudget::new(usize::MAX / 2);
    let (kept, left_out) = within(&mut budget, &en(), linked.clone());
    assert_eq!(left_out, 0);
    let kept = rows(&kept);
    assert_eq!(kept.len(), held.len());
    assert!(kept.iter().all(|component| in_the_read(component)));
}

// --- One card for an app Arch and Flathub both offer ---------

/// A Flathub application that names `provided` in `<provides><id>` (the ids
/// it was known by), with a `<mediatype>` beside them, which is not read.
fn providing_component(id: &str, provided: &[&str]) -> String {
    let ids: String = provided.iter().map(|p| format!("<id>{p}</id>")).collect();
    format!(
        "<component type=\"desktop-application\"><id>{id}</id><name>{id} name</name>\
         <summary>About {id}</summary><bundle type=\"flatpak\">app/{id}/x86_64/stable</bundle>\
         <launchable type=\"desktop-id\">{id}.desktop</launchable>\
         <provides>{ids}<mediatype>x-scheme-handler/example</mediatype></provides></component>"
    )
}

/// The never-joined pairs with the real ids: Arch's catalog id and package
/// (archlinux-appstream-data, `extra`) and Flathub's id, 2026-11-13.
const REAL_NEVER_JOINED: &[(&str, &str, &str)] = &[
    ("chromium.desktop", "chromium", "com.google.Chrome"),
    ("chromium.desktop", "chromium", "com.brave.Browser"),
    ("code-oss.desktop", "code", "com.visualstudio.code"),
    (
        "net.thunderbird.Thunderbird",
        "thunderbird",
        "org.mozilla.thunderbird_esr",
    ),
    ("dev.zed.Zed", "zed", "dev.zed.Zed-Preview"),
    ("org.godotengine.Godot", "godot", "org.godotengine.Godot3"),
    (
        "org.godotengine.Godot",
        "godot",
        "org.godotengine.GodotSharp",
    ),
    (
        "org.gpodder.gpodder",
        "gpodder",
        "org.gpodder.gpodder-adaptive",
    ),
    (
        "virt-manager.desktop",
        "virt-manager",
        "org.virt_manager.virt-viewer",
    ),
];

/// Each real pair given what would join it, one rule at a time: a shared
/// launchable, a provided id naming the catalog app or the Flathub app, an
/// alias. None joins.
#[test]
fn the_real_never_joined_pairs_join_by_no_rule() {
    let mut joined = Vec::new();
    for (catalog_id, package, flatpak_id) in REAL_NEVER_JOINED {
        let apps = [catalog_app(catalog_id, package)];
        let refs: Vec<&AppEntry> = apps.iter().collect();
        let shared = launchables(&[(catalog_id, &["shared.desktop"])]);
        let by_launchable = flatpaks(vec![remote(
            "flathub",
            &[app_component(flatpak_id, Some("shared.desktop"))],
        )]);
        let by_provides = flatpaks(vec![remote(
            "flathub",
            &[providing_component(flatpak_id, &[catalog_id])],
        )]);
        let by_id = flatpaks(vec![remote("flathub", &[app_component(flatpak_id, None)])]);
        let mut providing = catalog_app(catalog_id, package);
        providing.provides = vec![flatpak_id.parse().unwrap()];
        let providing = [providing];
        let providing: Vec<&AppEntry> = providing.iter().collect();
        let none = Launchables::new();
        let tries = [
            (
                "catalog provides",
                link(&providing, &none, &by_id, &[], &[]),
            ),
            ("launchable", link(&refs, &shared, &by_launchable, &[], &[])),
            ("provides", link(&refs, &none, &by_provides, &[], &[])),
            (
                "alias",
                link_with(
                    &[(catalog_id, flatpak_id)],
                    NEVER_JOINED,
                    &refs,
                    &none,
                    &by_id,
                    &[],
                    &[],
                ),
            ),
        ];
        for (rule, linked) in tries {
            if !linked.fused.is_empty() || linked.alone.len() != 1 {
                joined.push(format!("{catalog_id} + {flatpak_id} by {rule}"));
            }
        }
    }
    assert!(joined.is_empty(), "joined: {joined:#?}");
}

/// The same tries without the guard: each pair joins by each rule, so the
/// test above fails if a pair leaves the guard.
#[test]
fn without_the_guard_the_real_pairs_would_join() {
    for (catalog_id, package, flatpak_id) in REAL_NEVER_JOINED {
        let apps = [catalog_app(catalog_id, package)];
        let refs: Vec<&AppEntry> = apps.iter().collect();
        let shared = launchables(&[(catalog_id, &["shared.desktop"])]);
        let none = Launchables::new();
        let tries = [
            (
                &shared,
                remote(
                    "flathub",
                    &[app_component(flatpak_id, Some("shared.desktop"))],
                ),
                &[][..],
            ),
            (
                &none,
                remote("flathub", &[providing_component(flatpak_id, &[catalog_id])]),
                &[][..],
            ),
            (
                &none,
                remote("flathub", &[app_component(flatpak_id, None)]),
                &[(*catalog_id, *flatpak_id)][..],
            ),
        ];
        for (launch, flathub, aliases) in tries {
            let catalog = flatpaks(vec![flathub]);
            let linked = link_with(aliases, &[], &refs, launch, &catalog, &[], &[]);
            assert_eq!(linked.fused.len(), 1, "{catalog_id} + {flatpak_id}");
        }
        // The catalog app providing the Flathub id.
        let mut providing = catalog_app(catalog_id, package);
        providing.provides = vec![flatpak_id.parse().unwrap()];
        let catalog = flatpaks(vec![remote("flathub", &[app_component(flatpak_id, None)])]);
        let linked = link_with(&[], &[], &[&providing], &none, &catalog, &[], &[]);
        assert_eq!(linked.fused.len(), 1, "{catalog_id} provides {flatpak_id}");
    }
}

/// Each rule's count, once per link: what the build logs.
#[test]
fn the_tally_counts_each_rule() {
    let apps = [
        catalog_app("org.mozilla.firefox", "firefox"),
        catalog_app("org.example.Writer", "writer"),
        catalog_app("calibre-gui.desktop", "calibre"),
        catalog_app("io.mpv.mpv", "mpv"),
        catalog_app("chromium.desktop", "chromium"),
    ];
    let launch = launchables(&[
        ("org.example.Writer", &["writer.desktop"]),
        ("chromium.desktop", &["chromium.desktop"]),
    ]);
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            app_component("org.mozilla.firefox", None),
            app_component("org.example.WriterApp", Some("writer.desktop")),
            providing_component("com.calibre_ebook.calibre", &["calibre-gui.desktop"]),
            app_component("io.mpv.Mpv", None),
            app_component("com.google.Chrome", Some("chromium.desktop")),
        ],
    )]);
    let linked = run(&apps, &launch, &catalog, &[], &[]);
    assert_eq!(
        linked.tally,
        Tally {
            by_id: 1,
            by_launchable: 1,
            by_alias: 1,
            by_provides: 1,
            guarded: 1,
        }
    );
    assert_eq!(
        linked.log_line(),
        "hyprnux-store: Flatpak apps joined: 1 by id, 1 by launchable, 1 by alias, \
         1 by provides; 1 refused by the never-joined pairs, 0 ambiguous"
    );
    // `within` keeps the tally as it is.
    let mut budget = RetainedBudget::new(usize::MAX / 2);
    let (kept, _) = within(&mut budget, &en(), linked.clone());
    assert_eq!(kept.tally, linked.tally);
}

/// gpodder as both catalogs have it: Flathub's gpodder joins Arch's by id;
/// gpodder-adaptive, which provides the same old id, stays apart.
#[test]
fn gpodder_adaptive_stays_apart_from_gpodder() {
    let apps = [catalog_app("org.gpodder.gpodder", "gpodder")];
    let launch = launchables(&[("org.gpodder.gpodder", &["gpodder.desktop"])]);
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            providing_component("org.gpodder.gpodder", &["gpodder.desktop"]),
            providing_component("org.gpodder.gpodder-adaptive", &["gpodder.desktop"]),
        ],
    )]);
    let linked = run(&apps, &launch, &catalog, &[], &[]);
    assert_eq!(
        lines(&linked),
        [
            "fused org.gpodder.gpodder User flathub app/org.gpodder.gpodder/x86_64/stable available",
            "alone org.gpodder.gpodder-adaptive User flathub app/org.gpodder.gpodder-adaptive/x86_64/stable available",
        ]
    );
}

/// Flathub ids whose `.desktop` is part of the app's name: their ref keeps
/// it (`app/org.telegram.desktop/…`). Each is offered, joined when a rule
/// says so. Real ids on both sides; Organic Maps is not in Arch's catalog.
#[test]
fn apps_whose_flathub_id_ends_in_desktop_are_offered() {
    let apps = [
        catalog_app("org.telegram.desktop", "telegram-desktop"),
        catalog_app("org.kiwix.desktop", "kiwix-desktop"),
        catalog_app("bitwarden.desktop", "bitwarden"),
        catalog_app("drawio.desktop", "drawio-desktop"),
        catalog_app("deltachat-desktop.desktop", "deltachat-desktop"),
    ];
    let launch = launchables(&[
        ("org.telegram.desktop", &["org.telegram.desktop.desktop"]),
        ("org.kiwix.desktop", &["org.kiwix.desktop.desktop"]),
        ("bitwarden.desktop", &["bitwarden.desktop"]),
        ("drawio.desktop", &["drawio.desktop"]),
        ("deltachat-desktop.desktop", &["deltachat-desktop.desktop"]),
    ]);
    let own = |id: &str| {
        component(
            "desktop-application",
            id,
            Some(&format!("{id}.desktop")),
            &format!("app/{id}/x86_64/stable"),
        )
    };
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            own("org.telegram.desktop"),
            own("org.kiwix.desktop"),
            own("com.bitwarden.desktop"),
            own("com.jgraph.drawio.desktop"),
            own("chat.delta.desktop"),
            own("app.organicmaps.desktop"),
        ],
    )]);
    let linked = run(&apps, &launch, &catalog, &[], &[]);
    assert_eq!(
        lines(&linked),
        [
            "fused bitwarden.desktop User flathub app/com.bitwarden.desktop/x86_64/stable available",
            "fused deltachat-desktop.desktop User flathub app/chat.delta.desktop/x86_64/stable available",
            "fused drawio.desktop User flathub app/com.jgraph.drawio.desktop/x86_64/stable available",
            "fused org.kiwix.desktop User flathub app/org.kiwix.desktop/x86_64/stable available",
            "fused org.telegram.desktop User flathub app/org.telegram.desktop/x86_64/stable available",
            "alone app.organicmaps.desktop User flathub app/app.organicmaps.desktop/x86_64/stable available",
        ]
    );
}

/// Real: Flathub's calibre and Transmission name Arch's ids in
/// `<provides><id>`, each the only one on both sides.
#[test]
fn a_provided_id_joins_one_flathub_app_to_one_catalog_app() {
    let apps = [
        catalog_app("calibre-gui.desktop", "calibre"),
        catalog_app("transmission-gtk.desktop", "transmission-gtk"),
    ];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            providing_component("com.calibre_ebook.calibre", &["calibre-gui.desktop"]),
            providing_component(
                "com.transmissionbt.Transmission",
                &["transmission-gtk.desktop"],
            ),
        ],
    )]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert_eq!(
        lines(&linked),
        [
            "fused calibre-gui.desktop User flathub app/com.calibre_ebook.calibre/x86_64/stable available",
            "fused transmission-gtk.desktop User flathub app/com.transmissionbt.Transmission/x86_64/stable available",
        ]
    );
    assert_eq!(linked.ambiguous, 0);
}

/// Pacman stays the version shown first after a provides join.
#[test]
fn after_a_provides_join_pacman_stays_the_main_offering() {
    let apps = [catalog_app("calibre-gui.desktop", "calibre")];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[providing_component(
            "com.calibre_ebook.calibre",
            &["calibre-gui.desktop"],
        )],
    )]);
    let mut entries = entries_of(&apps);
    apply(
        &mut entries,
        run(&apps, &Launchables::new(), &catalog, &[], &[]),
    );
    let [Entry::App(app)] = &entries[..] else {
        panic!("one app: {entries:?}");
    };
    assert_eq!(app.app.offerings().len(), 2);
    let main = main_offering(app.app.offerings(), None, &SourceOrder::default(), None).unwrap();
    assert!(
        matches!(main.key, PackageKey::Pacman { .. }),
        "{:?}",
        main.key
    );
}

/// Two Flathub apps that provide one id: neither joins by it.
#[test]
fn a_provided_id_two_flathub_apps_give_joins_neither() {
    let apps = [catalog_app("org.example.Old", "old")];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            providing_component("org.example.One", &["org.example.Old"]),
            providing_component("org.example.Two", &["org.example.Old.desktop"]),
        ],
    )]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert!(linked.fused.is_empty(), "{:?}", lines(&linked));
    assert_eq!(linked.alone.len(), 2);
    assert_eq!(linked.ambiguous, 2);
}

/// A provided id two catalog apps answer to (once normalized): no join.
#[test]
fn a_provided_id_two_catalog_apps_answer_to_joins_neither() {
    let apps = [
        catalog_app("org.example.Old", "old"),
        catalog_app("org.example.Old.desktop", "old-extra"),
    ];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[providing_component("org.example.New", &["org.example.Old"])],
    )]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert!(linked.fused.is_empty(), "{:?}", lines(&linked));
    assert_eq!(linked.ambiguous, 1);
}

/// Real: Flathub's OpenRA provides the three ids of Arch's three OpenRA
/// games. One Flathub app for three catalog apps joins none.
#[test]
fn a_flathub_app_providing_two_catalog_apps_joins_neither() {
    let apps = [
        catalog_app("openra-cnc.desktop", "openra"),
        catalog_app("openra-d2k.desktop", "openra"),
        catalog_app("openra-ra.desktop", "openra"),
    ];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[providing_component(
            "net.openra.OpenRA",
            &[
                "openra.desktop",
                "openra-ra.desktop",
                "openra-cnc.desktop",
                "openra-d2k.desktop",
            ],
        )],
    )]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert!(linked.fused.is_empty(), "{:?}", lines(&linked));
    assert_eq!(linked.alone.len(), 1);
    assert_eq!(linked.ambiguous, 1);
}

/// `<provides>` is Flathub's only: another remote's joins nothing.
#[test]
fn a_provided_id_of_another_remote_joins_nothing() {
    let apps = [catalog_app("calibre-gui.desktop", "calibre")];
    let catalog = flatpaks(vec![remote(
        "elsewhere",
        &[providing_component(
            "com.calibre_ebook.calibre",
            &["calibre-gui.desktop"],
        )],
    )]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert!(linked.fused.is_empty(), "{:?}", lines(&linked));
    assert_eq!(linked.alone.len(), 1);
}

/// A catalog app with the ids `provided` in its `<provides>`.
fn providing_app(id: &str, package: &str, provided: &[&str]) -> AppEntry {
    let mut app = catalog_app(id, package);
    app.provides = provided.iter().map(|id| id.parse().unwrap()).collect();
    app
}

/// Rule 4 the other way: the distribution's catalog says its app was known
/// by Flathub's id (Arch's `gimp.desktop` style, made up here).
#[test]
fn a_catalog_apps_provided_id_joins_the_one_flathub_app_of_that_id() {
    let apps = [
        providing_app("gimp.desktop", "gimp", &["org.example.Paint"]),
        catalog_app("org.example.Other", "other"),
    ];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[
            app_component("org.example.Paint", None),
            app_component("org.example.Lone", None),
        ],
    )]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert_eq!(
        lines(&linked),
        [
            "fused gimp.desktop User flathub app/org.example.Paint/x86_64/stable available",
            "alone org.example.Lone User flathub app/org.example.Lone/x86_64/stable available",
        ]
    );
    assert_eq!(linked.tally.by_provides, 1);
    assert_eq!(linked.ambiguous, 0);
    // With `.desktop` on either side, normalized as ids are.
    let apps = [providing_app(
        "gimp.desktop",
        "gimp",
        &["org.example.Paint.desktop"],
    )];
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert_eq!(linked.fused.len(), 1);
}

#[test]
fn a_flathub_id_two_catalog_apps_provide_joins_neither() {
    let apps = [
        providing_app("org.example.One", "one", &["org.example.Paint"]),
        providing_app("org.example.Two", "two", &["org.example.Paint"]),
    ];
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.example.Paint", None)],
    )]);
    let linked = run(&apps, &Launchables::new(), &catalog, &[], &[]);
    assert!(linked.fused.is_empty(), "{:?}", lines(&linked));
    assert_eq!(linked.alone.len(), 1);
    assert_eq!(linked.ambiguous, 1);
    assert_eq!(linked.tally.by_provides, 0);
}

#[test]
fn a_catalog_apps_provided_id_never_takes_another_remotes_app_or_an_aliased_one() {
    let apps = [providing_app(
        "gimp.desktop",
        "gimp",
        &["org.example.Paint"],
    )];
    let refs: Vec<&AppEntry> = apps.iter().collect();
    let none = Launchables::new();
    let elsewhere = flatpaks(vec![remote(
        "elsewhere",
        &[app_component("org.example.Paint", None)],
    )]);
    let linked = run(&apps, &none, &elsewhere, &[], &[]);
    assert!(linked.fused.is_empty(), "{:?}", lines(&linked));
    assert_eq!(linked.alone.len(), 1);
    // A Flathub app an alias names is left to the alias.
    let flathub = flatpaks(vec![remote(
        "flathub",
        &[app_component("org.example.Paint", None)],
    )]);
    let aliases = [("org.example.Absent", "org.example.Paint")];
    let linked = link_with(&aliases, NEVER_JOINED, &refs, &none, &flathub, &[], &[]);
    assert!(linked.fused.is_empty(), "{:?}", lines(&linked));
}

/// Bitwarden as a security review found it: a Flathub app that provides
/// Arch's `bitwarden.desktop`, the real Flathub app providing nothing. The
/// alias joins the real one and the impostor stays apart; without the real
/// one, or for a provided id the real one gives, nothing joins by provides.
#[test]
fn a_provided_id_never_takes_an_app_that_has_an_alias() {
    let apps = [catalog_app("bitwarden.desktop", "bitwarden")];
    let none = Launchables::new();
    let aliases = [("bitwarden.desktop", "com.bitwarden.desktop")];
    let impostor = providing_component("org.example.Vault", &["bitwarden.desktop"]);
    let real = component(
        "desktop-application",
        "com.bitwarden.desktop",
        None,
        "app/com.bitwarden.desktop/x86_64/stable",
    );
    let refs: Vec<&AppEntry> = apps.iter().collect();
    // Both on Flathub: the catalog app is the real one's.
    let catalog = flatpaks(vec![remote("flathub", &[impostor.clone(), real])]);
    let linked = link_with(&aliases, NEVER_JOINED, &refs, &none, &catalog, &[], &[]);
    assert_eq!(
        lines(&linked),
        [
            "fused bitwarden.desktop User flathub app/com.bitwarden.desktop/x86_64/stable available",
            "alone org.example.Vault User flathub app/org.example.Vault/x86_64/stable available",
        ]
    );
    assert_eq!((linked.tally.by_alias, linked.tally.by_provides), (1, 0));
    // The real one not on Flathub: the impostor still joins nothing.
    let catalog = flatpaks(vec![remote("flathub", &[impostor])]);
    let linked = link_with(&aliases, NEVER_JOINED, &refs, &none, &catalog, &[], &[]);
    assert!(linked.fused.is_empty(), "{:?}", lines(&linked));
    assert_eq!(linked.alone.len(), 1);
    // The real one providing another catalog app's id, Arch's Bitwarden
    // absent: the alias's Flathub app is taken by no provided id either.
    let apps = [catalog_app("org.example.Safe", "safe")];
    let refs: Vec<&AppEntry> = apps.iter().collect();
    let catalog = flatpaks(vec![remote(
        "flathub",
        &[providing_component(
            "com.bitwarden.desktop",
            &["org.example.Safe"],
        )],
    )]);
    let linked = link_with(&aliases, NEVER_JOINED, &refs, &none, &catalog, &[], &[]);
    assert!(linked.fused.is_empty(), "{:?}", lines(&linked));
    assert_eq!(linked.alone.len(), 1);
}
