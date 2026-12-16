//! The app page: what it says (the facts, at each level and in each
//! language) and what it draws, over fixture catalogs.

use hyprnux_ui::theme::HyprnuxTheme;
use iced_test::Simulator;

use super::*;
use crate::catalog::snapshot::ItemSource;
use crate::catalog::Block;
use crate::ident::RepoName;
use crate::process::LaunchTarget;
use crate::test_support::Scratch;
use crate::ui::history::Route;
use crate::ui::icons::Icons;
use crate::ui::page::LIST_STEP;
use crate::ui::{test_category_snapshot, test_licensed_snapshot};

fn repo(name: &str) -> RepoName {
    name.parse().unwrap()
}

/// Five network apps (« Network 000 » to « Network 004 », all in Internet,
/// offered by `extra`) and two games.
fn fixture() -> Snapshot {
    test_category_snapshot(&[("Network", 5), ("Game", 2)], 0)
}

fn item<'a>(snapshot: &'a Snapshot, name: &str) -> &'a Item {
    snapshot
        .items
        .iter()
        .find(|item| item.name == name)
        .unwrap()
}

fn item_mut<'a>(snapshot: &'a mut Snapshot, name: &str) -> &'a mut Item {
    snapshot
        .items
        .iter_mut()
        .find(|item| item.name == name)
        .unwrap()
}

fn look(level: Level) -> PageLook {
    PageLook::new(level)
}

fn facts_of(snapshot: &Snapshot, name: &str, tag: &str, level: Level) -> Facts {
    facts(
        snapshot,
        item(snapshot, name),
        &I18n::builtin_for(tag),
        &look(level),
    )
}

/// The two texts of the safety line in `tag`.
fn signature_texts(tag: &str) -> [String; 2] {
    let i18n = I18n::builtin_for(tag);
    [
        i18n.t(keys::APP_SIGNATURE),
        i18n.t(keys::APP_ADVANCED_SIGNATURE),
    ]
}

#[test]
fn the_signature_line_shows_only_when_the_repository_requires_verified_packages() {
    let unknown = fixture();
    let verified = fixture().with_verified_repos([repo("extra")]);
    let other = fixture().with_verified_repos([repo("core")]);
    for tag in ["fr", "en"] {
        for level in [Level::Basic, Level::Advanced] {
            // Unknown, weaker or never read: nothing, not a warning.
            for snapshot in [&unknown, &other] {
                let facts = facts_of(snapshot, "Network 000", tag, level);
                assert_eq!(facts.signature, None, "{tag} {level:?}");
                assert_eq!(facts.signature_detail, None, "{tag} {level:?}");
            }
            let facts = facts_of(&verified, "Network 000", tag, level);
            let [basic, advanced] = signature_texts(tag);
            assert_eq!(facts.signature, Some(basic), "{tag} {level:?}");
            assert_eq!(
                facts.signature_detail,
                level.is_advanced().then_some(advanced),
                "{tag} {level:?}"
            );
        }
    }
}

#[test]
fn the_signature_line_needs_every_repository_of_the_offer_verified() {
    let mut snapshot = fixture().with_verified_repos([repo("extra")]);
    let at = item(&snapshot, "Network 000").sources[0].clone();
    assert!(signature_checked(&snapshot, &at, None));
    // An offer with a repository this machine does not verify, or with no
    // repository at all, or from another source: no line.
    let mixed = ItemSource {
        source: at.source,
        repos: vec![repo("extra"), repo("custom")],
    };
    assert!(!signature_checked(&snapshot, &mixed, None));
    let none = ItemSource {
        source: at.source,
        repos: Vec::new(),
    };
    assert!(!signature_checked(&snapshot, &none, None));
    let flatpak = ItemSource {
        source: SourceId::Flatpak,
        repos: vec![repo("extra")],
    };
    assert!(!signature_checked(&snapshot, &flatpak, None));
    snapshot.verified_repos.clear();
    assert!(!signature_checked(&snapshot, &at, None));
}

#[cfg(debug_assertions)]
#[test]
fn the_qa_override_forces_the_signature_line_either_way() {
    let unknown = fixture();
    let verified = fixture().with_verified_repos([repo("extra")]);
    let at = item(&unknown, "Network 000").sources[0].clone();
    assert!(signature_checked(&unknown, &at, Some(true)));
    assert!(!signature_checked(&verified, &at, Some(false)));
}

#[test]
fn the_signature_line_never_names_who_signed() {
    for tag in ["fr", "en"] {
        for text in signature_texts(tag) {
            let lower = text.to_lowercase();
            for word in ["arch linux", "distribution", "archlinux", "hyprnux"] {
                assert!(!lower.contains(word), "{tag}: « {text} » names « {word} »");
            }
        }
        // And whatever is drawn of it, at both levels.
        let snapshot = fixture().with_verified_repos([repo("extra")]);
        for level in [Level::Basic, Level::Advanced] {
            let facts = facts_of(&snapshot, "Network 000", tag, level);
            for text in [facts.signature, facts.signature_detail]
                .into_iter()
                .flatten()
            {
                let lower = text.to_lowercase();
                assert!(!lower.contains("arch linux") && !lower.contains("distribution"));
            }
        }
    }
    let [basic, advanced] = signature_texts("en");
    assert_eq!(basic, "Signature checked when installing");
    assert_eq!(
        advanced,
        "Signed by a key this system trusts (SigLevel Required TrustedOnly)"
    );
    let [basic, advanced] = signature_texts("fr");
    assert_eq!(basic, "Signature vérifiée à l’installation");
    assert_eq!(
        advanced,
        "Signé par une clé de confiance de ce système (SigLevel Required TrustedOnly)"
    );
}

/// Two offers for « Network 000 »: pacman's and a Flatpak one.
fn two_offers() -> Snapshot {
    let mut snapshot = fixture();
    item_mut(&mut snapshot, "Network 000")
        .sources
        .push(ItemSource {
            source: SourceId::Flatpak,
            repos: Vec::new(),
        });
    snapshot
}

#[test]
fn another_source_is_offered_only_with_two_offers_or_more() {
    let one = fixture();
    let two = two_offers();
    for tag in ["fr", "en"] {
        let label = I18n::builtin_for(tag).t(keys::APP_OTHER_SOURCE);
        for level in [Level::Basic, Level::Advanced] {
            assert_eq!(facts_of(&one, "Network 000", tag, level).offers, None);
            let offers = facts_of(&two, "Network 000", tag, level).offers.unwrap();
            assert_eq!(offers.label, label);
            assert_eq!(offers.options.len(), 2);
            // Exactly one is the shown one: the first, by default.
            assert_eq!(
                offers
                    .options
                    .iter()
                    .map(|(_, _, shown)| *shown)
                    .collect::<Vec<_>>(),
                [true, false]
            );
        }
    }
    assert_eq!(
        I18n::builtin_for("fr").t(keys::APP_OTHER_SOURCE),
        "Une autre source"
    );
}

/// Under a choice, one line per offer, each led by the offer's
/// name in the choice; an app with one offer has no choice and no line.
#[test]
fn each_offer_has_its_line_and_one_offer_has_none() {
    let one = fixture();
    let two = two_offers();
    for tag in ["fr", "en"] {
        for level in [Level::Basic, Level::Advanced] {
            assert_eq!(facts_of(&one, "Network 000", tag, level).offers, None);
            let offers = facts_of(&two, "Network 000", tag, level).offers.unwrap();
            assert_eq!(offers.about.len(), offers.options.len(), "{tag}");
            for ((_, name, _), line) in offers.options.iter().zip(&offers.about) {
                assert!(line.starts_with(name.as_str()), "{tag}: {line}");
                assert!(line.len() > name.len() + 3, "{tag}: {line}");
            }
        }
    }
    let fr = facts_of(&two, "Network 000", "fr", Level::Basic);
    assert_eq!(
        fr.offers.unwrap().about[0],
        "Applications du système (pacman)\u{a0}: mise à jour avec le système"
    );
}

/// A page's context, theme and icons over an empty folder.
struct Bench {
    _scratch: Scratch,
    theme: HyprnuxTheme,
    i18n: I18n,
    icons: Icons,
    actions: crate::actions::ActionsState,
}

impl Bench {
    fn new(tag: &str) -> Self {
        let scratch = Scratch::new("browse-tests");
        let icons = Icons::sandboxed(scratch.path());
        Self {
            _scratch: scratch,
            theme: HyprnuxTheme::new(false),
            i18n: I18n::builtin_for(tag),
            icons,
            actions: crate::actions::ActionsState::default(),
        }
    }

    fn ctx<'a>(&'a self, route: &'a Route) -> Ctx<'a> {
        Ctx {
            theme: &self.theme,
            i18n: &self.i18n,
            icons: &self.icons,
            shots: crate::ui::shots::ShotImages::none(),
            route,
            phase: 0.0,
            limit: LIST_STEP,
            mark: Mark::default(),
            can_install: true,
            can_remove: true,
            can_update: true,
            updates: &crate::ui::updates::Listed::Reading,
            aur_install: crate::ui::page::AurInstall::Off,
            include_apps: true,
            aur_pick: None,
            aur_preferred: crate::catalog::community::VariantKind::Binary,
            source_order: crate::ui::page::default_source_order(),
            aur_catalogue: crate::aur::check::Shown::Quiet,
            actions: &self.actions,
            sweep: 0.0,
        }
    }
}

/// The page of `name` over `snapshot`, as the texts it shows.
fn page_shows(
    snapshot: &Snapshot,
    name: &str,
    tag: &str,
    page_look: &PageLook,
    texts: &[&str],
) -> Vec<bool> {
    let bench = Bench::new(tag);
    let id = item(snapshot, name).id.clone();
    let route = Route::App(id.clone());
    let ctx = bench.ctx(&route);
    let view = app(&ctx, Catalog::Ready(snapshot), &id, page_look);
    let mut ui = Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1100.0, 1600.0),
        view,
    );
    texts.iter().map(|text| ui.find(*text).is_ok()).collect()
}

#[test]
fn the_page_draws_the_selector_only_with_two_offers_and_the_signature_only_when_verified() {
    let one = fixture().with_verified_repos([repo("extra")]);
    let two = two_offers();
    for tag in ["fr", "en"] {
        let i18n = I18n::builtin_for(tag);
        let other = i18n.t(keys::APP_OTHER_SOURCE);
        let [signature, detail] = signature_texts(tag);
        let seen = |snapshot: &Snapshot, level| {
            page_shows(
                snapshot,
                "Network 000",
                tag,
                &look(level),
                &[&other, &signature, &detail],
            )
        };
        assert_eq!(seen(&one, Level::Basic), [false, true, false], "{tag}");
        assert_eq!(seen(&one, Level::Advanced), [false, true, true], "{tag}");
        assert_eq!(seen(&two, Level::Basic), [true, false, false], "{tag}");
        assert_eq!(seen(&two, Level::Advanced), [true, false, false], "{tag}");
    }
}

#[test]
fn the_source_line_says_pacman_plainly_in_basic_and_the_exact_repository_in_advanced() {
    let snapshot = fixture();
    let basic = facts_of(&snapshot, "Network 000", "fr", Level::Basic);
    let advanced = facts_of(&snapshot, "Network 000", "fr", Level::Advanced);
    assert_eq!(
        basic.source.as_deref(),
        Some("Source\u{a0}: Applications du système (pacman)")
    );
    assert_eq!(
        advanced.source.as_deref(),
        Some("Source\u{a0}: Dépôt Arch (extra)")
    );
    let advanced = facts_of(&snapshot, "Network 000", "en", Level::Advanced);
    assert_eq!(
        advanced.source.as_deref(),
        Some("Source: Arch repository (extra)")
    );
    // Basic never says « dépôt ».
    let line = basic.source.unwrap().to_lowercase();
    assert!(!line.contains("dépôt"));
}

#[test]
fn a_description_is_shown_as_typed_never_as_markup() {
    let mut snapshot = fixture();
    let typed = "<b>Fast</b> & **free** [site](https://example.org) <script>x()</script>";
    item_mut(&mut snapshot, "Network 000").description = vec![
        Block::Paragraph(typed.to_string()),
        Block::Bullets(vec!["<i>one</i>".to_string(), "two".to_string()]),
        Block::Numbered(vec!["first".to_string()]),
    ];
    // Each block is drawn as the text typed, its list items too.
    let shown = page_shows(
        &snapshot,
        "Network 000",
        "en",
        &look(Level::Basic),
        &[typed, "<i>one</i>", "two", "first"],
    );
    assert_eq!(shown, [true, true, true, true]);
}

#[test]
fn an_app_without_a_description_says_so_instead_of_an_empty_section() {
    let snapshot = fixture();
    for tag in ["fr", "en"] {
        let missing = I18n::builtin_for(tag).t(keys::APP_DETAILS_MISSING);
        let shown = page_shows(
            &snapshot,
            "Network 000",
            tag,
            &look(Level::Basic),
            &[&missing],
        );
        assert_eq!(shown, [true], "{tag}");
    }
}

#[test]
fn the_information_has_the_facts_known_and_advanced_adds_the_package_the_repo_and_the_id() {
    use crate::catalog::license::LicenseKind::Free;
    let mut snapshot = test_licensed_snapshot(&[Some(("GPL-3.0-only", Free))]);
    {
        let app = item_mut(&mut snapshot, "Network 000");
        app.developer = Some("The Example Team".to_string());
        // 2025-10-03.
        app.updated_at = Some(1_759_449_600);
    }
    let labels = |facts: &Facts| -> Vec<String> {
        facts.info.iter().map(|(label, _)| label.clone()).collect()
    };
    let value = |facts: &Facts, label: &str| -> String {
        facts
            .info
            .iter()
            .find(|(name, _)| name == label)
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    };
    let basic = facts_of(&snapshot, "Network 000", "en", Level::Basic);
    assert_eq!(basic.publisher.as_deref(), Some("The Example Team"));
    assert_eq!(
        labels(&basic),
        [
            "Publisher",
            "Version",
            "Declared license",
            "Source",
            "Category",
            "Last updated"
        ]
    );
    assert_eq!(value(&basic, "Publisher"), "The Example Team");
    assert_eq!(value(&basic, "Last updated"), "October 2025");
    assert_eq!(value(&basic, "Declared license"), "GPL-3.0-only");
    assert_eq!(value(&basic, "Source"), "System apps (pacman)");

    let advanced = facts_of(&snapshot, "Network 000", "en", Level::Advanced);
    let extra: Vec<String> = labels(&advanced).split_off(basic.info.len());
    assert_eq!(extra, ["Package", "ID"]);
    assert_eq!(value(&advanced, "Declared license"), "GPL-3.0-only");
    // One source row with the repository in parentheses, and no row of its own.
    assert_eq!(value(&advanced, "Source"), "Arch repository (extra)");
    assert!(!labels(&advanced).contains(&"Repository".to_string()));
    let fr_advanced = facts_of(&snapshot, "Network 000", "fr", Level::Advanced);
    assert_eq!(value(&fr_advanced, "Source"), "Dépôt Arch (extra)");
    assert!(!labels(&fr_advanced).contains(&"Dépôt".to_string()));
    assert_eq!(value(&advanced, "Package"), "network000");
    assert_eq!(value(&advanced, "ID"), "org.example.network000");
    // The license is the packager's word: plain in Basic when custom or
    // missing, never a verdict.
    item_mut(&mut snapshot, "Network 000")
        .license
        .as_mut()
        .unwrap()
        .custom = true;
    let custom = facts_of(&snapshot, "Network 000", "en", Level::Basic);
    assert_eq!(value(&custom, "Declared license"), "Custom license");
    item_mut(&mut snapshot, "Network 000").license = None;
    let none = facts_of(&snapshot, "Network 000", "en", Level::Basic);
    assert_eq!(value(&none, "Declared license"), "License not specified");
    assert_eq!(
        value(
            &facts_of(&snapshot, "Network 000", "en", Level::Advanced),
            "Declared license"
        ),
        "License not specified"
    );
    item_mut(&mut snapshot, "Network 000").license = Some(crate::catalog::license::License {
        custom: false,
        text: "GPL-3.0-only".to_string(),
        kind: Free,
    });
    // The date follows the language.
    let fr = facts_of(&snapshot, "Network 000", "fr", Level::Basic);
    assert_eq!(value(&fr, "Dernière mise à jour"), "octobre 2025");
}

#[test]
fn an_app_with_no_publisher_or_date_shows_neither() {
    let snapshot = fixture();
    let facts = facts_of(&snapshot, "Network 000", "en", Level::Basic);
    assert_eq!(facts.publisher, None);
    let labels: Vec<&str> = facts.info.iter().map(|(label, _)| label.as_str()).collect();
    assert!(!labels.contains(&"Publisher") && !labels.contains(&"Last updated"));
}

#[test]
fn the_similar_apps_are_three_of_the_same_category_never_the_app_itself() {
    let mut snapshot = fixture();
    item_mut(&mut snapshot, "Network 004").installed = true;
    let app = item(&snapshot, "Network 002");
    let names: Vec<&str> = similar(&snapshot, app)
        .into_iter()
        .map(|other| other.name.as_str())
        .collect();
    // The installed one first, then A–Z; the app itself is not there, nor a
    // game.
    assert_eq!(names, ["Network 004", "Network 000", "Network 001"]);
    // Few apps in the category: all the others, no padding from elsewhere.
    let game = item(&snapshot, "Game 000");
    let names: Vec<&str> = similar(&snapshot, game)
        .into_iter()
        .map(|other| other.name.as_str())
        .collect();
    assert_eq!(names, ["Game 001"]);
}

#[test]
fn the_page_lists_the_similar_apps_under_their_title_in_both_languages() {
    let snapshot = fixture();
    for tag in ["fr", "en"] {
        let title = I18n::builtin_for(tag).t(keys::APP_SIMILAR).to_uppercase();
        let shown = page_shows(
            &snapshot,
            "Network 002",
            tag,
            &look(Level::Basic),
            &[
                &title,
                "Network 000",
                "Network 001",
                "Network 003",
                "Network 004",
            ],
        );
        // The group header, then three rows (the first three A–Z), not the
        // fourth.
        assert_eq!(shown, [true, true, true, true, false], "{tag}");
    }
    assert_eq!(
        I18n::builtin_for("fr").t(keys::APP_SIMILAR),
        "Du même genre"
    );
}

#[test]
fn an_app_alone_in_its_category_has_no_similar_section() {
    let snapshot = test_category_snapshot(&[("Network", 1)], 0);
    let title = I18n::builtin_for("en").t(keys::APP_SIMILAR).to_uppercase();
    let shown = page_shows(
        &snapshot,
        "Network 000",
        "en",
        &look(Level::Basic),
        &[&title],
    );
    assert_eq!(shown, [false]);
}

#[test]
fn the_page_has_no_previews_no_seal_and_no_popularity() {
    let snapshot = fixture().with_verified_repos([repo("extra")]);
    for tag in ["fr", "en"] {
        for level in [Level::Basic, Level::Advanced] {
            let facts = facts_of(&snapshot, "Network 000", tag, level);
            let mut words: Vec<String> = facts
                .info
                .iter()
                .flat_map(|(a, b)| [a.clone(), b.clone()])
                .collect();
            words.extend(facts.signature);
            words.extend(facts.signature_detail);
            words.extend(facts.source);
            let all = words.join(" ").to_lowercase();
            for banned in [
                "validé",
                "validated",
                "aperçu",
                "screenshot",
                "populaire",
                "popular",
                "bientôt",
                "coming soon",
                "downloads",
                "téléchargements",
            ] {
                assert!(!all.contains(banned), "{tag} {level:?}: « {banned} »");
            }
        }
    }
}

/// The fixture with « Network 000 » picked by the team.
fn picked() -> Snapshot {
    let mut snapshot = fixture().with_verified_repos([repo("extra")]);
    item_mut(&mut snapshot, "Network 000").endorsement =
        Some(crate::catalog::snapshot::Endorsement::Pick);
    snapshot
}

#[test]
fn a_picked_app_says_so_with_its_sentence_at_both_levels_and_promises_nothing() {
    let snapshot = picked();
    for (tag, label, about) in [
        (
            "fr",
            "Choix de Hyprnux",
            "Une recommandation de l’équipe Hyprnux, rien de plus",
        ),
        (
            "en",
            "Hyprnux pick",
            "A recommendation from the Hyprnux team, nothing more",
        ),
    ] {
        for level in [Level::Basic, Level::Advanced] {
            let facts = facts_of(&snapshot, "Network 000", tag, level);
            assert_eq!(facts.endorsement.as_deref(), Some(label), "{tag} {level:?}");
            assert_eq!(facts.endorsement_about.as_deref(), Some(about));
            let mut words: Vec<String> = facts
                .info
                .iter()
                .flat_map(|(a, b)| [a.clone(), b.clone()])
                .collect();
            words.extend(facts.source);
            words.extend(facts.signature);
            words.extend(facts.signature_detail);
            words.extend(facts.endorsement);
            words.extend(facts.endorsement_about);
            for text in &words {
                let promises = crate::i18n::wording::promise_words(text);
                assert!(promises.is_empty(), "{tag} {level:?}: « {text} »");
            }
            for mark in [Mark::Badge, Mark::Accent, Mark::Text] {
                let shown = page_shows_marked(&snapshot, tag, level, mark, &[label, about]);
                assert_eq!(shown, [true, true], "{tag} {level:?} {mark:?}");
            }
            // An app the team did not pick: neither.
            let other = facts_of(&snapshot, "Network 001", tag, level);
            assert_eq!((other.endorsement, other.endorsement_about), (None, None));
            // Its page has no sentence, and the mark only on « Network 000 »'s
            // card, under « Du même genre ».
            let bench = Bench::new(tag);
            let id = item(&snapshot, "Network 001").id.clone();
            let route = Route::App(id.clone());
            let ctx = bench.ctx(&route);
            let view = app(&ctx, Catalog::Ready(&snapshot), &id, &look(level));
            let mut ui = Simulator::with_size(
                iced::Settings::default(),
                iced::Size::new(1100.0, 1600.0),
                view,
            );
            assert!(ui.find(about).is_err(), "{tag} {level:?}");
            let similar = I18n::builtin_for(tag).t(keys::APP_SIMILAR).to_uppercase();
            let similar = ui.find(similar.as_str()).unwrap().bounds().y;
            let mark = ui.find(label).unwrap().bounds().y;
            assert!(mark > similar, "{tag} {level:?}");
        }
    }
}

/// [`page_shows`] of « Network 000 » with the mark drawn as `mark` says.
fn page_shows_marked(
    snapshot: &Snapshot,
    tag: &str,
    level: Level,
    mark: Mark,
    texts: &[&str],
) -> Vec<bool> {
    let bench = Bench::new(tag);
    let id = item(snapshot, "Network 000").id.clone();
    let route = Route::App(id.clone());
    let ctx = Ctx {
        mark,
        ..bench.ctx(&route)
    };
    let view = app(&ctx, Catalog::Ready(snapshot), &id, &look(level));
    let mut ui = Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1100.0, 1600.0),
        view,
    );
    texts.iter().map(|text| ui.find(*text).is_ok()).collect()
}

/// The mark sits under the source line and over the safety line: the one
/// slot a seal would take.
#[test]
fn the_mark_is_between_the_source_line_and_the_safety_line() {
    let snapshot = picked();
    let bench = Bench::new("en");
    let id = item(&snapshot, "Network 000").id.clone();
    let route = Route::App(id.clone());
    let ctx = bench.ctx(&route);
    let facts = facts_of(&snapshot, "Network 000", "en", Level::Basic);
    let view = app(&ctx, Catalog::Ready(&snapshot), &id, &look(Level::Basic));
    let mut ui = Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1100.0, 1600.0),
        view,
    );
    let mut top = |text: &str| ui.find(text).unwrap().bounds().y;
    let source = top(&facts.source.unwrap());
    let mark = top("Hyprnux pick");
    let signature = top(&facts.signature.unwrap());
    assert!(
        source < mark && mark < signature,
        "{source} {mark} {signature}"
    );
}

#[test]
fn the_selected_offer_is_the_one_picked_if_the_app_has_it_else_the_first() {
    let snapshot = two_offers();
    let app = item(&snapshot, "Network 000");
    assert_eq!(selected_offer(app, None).unwrap().source, SourceId::Pacman);
    assert_eq!(
        selected_offer(app, Some(SourceId::Flatpak)).unwrap().source,
        SourceId::Flatpak
    );
    let plain = item(&snapshot, "Network 001");
    assert_eq!(
        selected_offer(plain, Some(SourceId::Flatpak))
            .unwrap()
            .source,
        SourceId::Pacman
    );
    // Picked: the line follows the offer.
    let mut picked = look(Level::Advanced);
    picked.offer = Some(SourceId::Flatpak);
    let facts = facts(&snapshot, app, &I18n::builtin_for("en"), &picked);
    assert!(facts.source.unwrap().contains("Flatpak"));
    let shown: Vec<bool> = facts.offers.unwrap().options.iter().map(|o| o.2).collect();
    assert_eq!(shown, [false, true]);
}

#[test]
fn the_page_draws_its_name_and_its_safety_line() {
    let snapshot = fixture().with_verified_repos([repo("extra")]);
    let name = "Network 000";
    let [signature, _] = signature_texts("en");
    let shown = page_shows(
        &snapshot,
        name,
        "en",
        &look(Level::Basic),
        &[name, &signature],
    );
    assert_eq!(shown, [true, true]);
}

/// The `badge` mark takes the band's secondary ink for its words, glyph
/// and outline, which holds AA on the whole band in both modes; the
/// `accent` pill keeps its own, and the `text` mark is a line in the
/// band's inks.
#[test]
fn the_badge_takes_the_bands_ink_and_reads_on_the_whole_band() {
    use crate::ui::icons::{band_colours, band_inks};
    use hyprnux_ui::contrast::{composite, contrast_ratio};
    use hyprnux_ui::tint::tint_from_rgba;
    for dark in [true, false] {
        let mut theme = HyprnuxTheme::new(false);
        theme.set_dark(dark);
        for rgb in [
            [210, 40, 40],
            [240, 220, 120],
            [40, 90, 200],
            [230, 230, 230],
        ] {
            let pixels: Vec<u8> = (0..16)
                .flat_map(|_| [rgb[0], rgb[1], rgb[2], 255])
                .collect();
            let tint = tint_from_rgba(&pixels, 4, 4, &theme);
            let inks = band_inks(tint);
            let PageMark::Banded(ink) = page_mark(Mark::Badge, &inks) else {
                panic!("dark={dark} {rgb:?}: the badge is not banded");
            };
            assert_eq!(ink, inks.secondary, "dark={dark} {rgb:?}");
            for under in band_colours(tint) {
                let ratio = contrast_ratio(composite(ink, under), under);
                assert!(ratio >= 4.5, "dark={dark} {rgb:?} on {under:?}: {ratio}");
            }
            assert_eq!(page_mark(Mark::Text, &inks), PageMark::Line);
            assert_eq!(page_mark(Mark::Accent, &inks), PageMark::Own);
        }
    }
}

/// The fixture with the AUR's apps shown; the id of `aurpaint`.
fn with_community() -> (Snapshot, ItemId) {
    let community = crate::aur::fixture::community();
    let id = community
        .items
        .iter()
        .find(|item| item.name == "aurpaint")
        .unwrap()
        .id
        .clone();
    (
        fixture().with_community(Some(std::sync::Arc::new(community))),
        id,
    )
}

#[test]
fn an_app_of_the_aur_says_it_is_unchecked_and_in_advanced_what_the_aur_says() {
    let (snapshot, id) = with_community();
    let aurpaint = snapshot.item(&id).unwrap();
    let fr = I18n::builtin_for("fr");
    let basic = facts(&snapshot, aurpaint, &fr, &look(Level::Basic));
    assert_eq!(
        basic.community.as_deref(),
        Some("Communauté, non vérifiée par Hyprnux")
    );
    let labels = |facts: &Facts| -> Vec<String> {
        facts.info.iter().map(|(label, _)| label.clone()).collect()
    };
    assert!(!labels(&basic).contains(&"Votes".to_string()));

    let advanced = facts(&snapshot, aurpaint, &fr, &look(Level::Advanced));
    assert_eq!(
        advanced.community.as_deref(),
        Some("Communauté, non vérifiée par Hyprnux")
    );
    let value = |label: &str| {
        advanced
            .info
            .iter()
            .find(|(shown, _)| shown == label)
            .map(|(_, value)| value.clone())
    };
    assert_eq!(value("Version").as_deref(), Some("1.2.3-1"));
    assert_eq!(value("Votes").as_deref(), Some("42"));
    assert_eq!(value("Popularité").as_deref(), Some("1,25"));
    assert_eq!(value("Mainteneur").as_deref(), Some("alice"));
    assert_eq!(
        value("Site du projet").as_deref(),
        Some("https://example.org/aurpaint")
    );
    assert!(value("Première publication").is_some());
    assert_eq!(value("Signalé périmé"), None, "only when flagged");
    assert_eq!(value("Base du paquet"), None, "only when it differs");
}

#[test]
fn an_orphaned_or_flagged_app_of_the_aur_says_so() {
    use crate::aur::{archive, fixture};
    let orphan = fixture::entry("lonely", "x")
        .replace(r#""Maintainer":"alice""#, r#""Maintainer":null"#)
        .replace(r#""OutOfDate":null"#, r#""OutOfDate":1690000000"#)
        .replace(
            r#""PackageBase":"lonely""#,
            r#""PackageBase":"lonely-base""#,
        );
    let community = crate::catalog::community::Community::build(
        archive::read(&fixture::archive(&[orphan])).unwrap(),
        &"en".parse().unwrap(),
    );
    let item = &community.items[0];
    let en = I18n::builtin_for("en");
    let facts = facts(&fixture(), item, &en, &look(Level::Advanced));
    let value = |label: &str| {
        facts
            .info
            .iter()
            .find(|(shown, _)| shown == label)
            .map(|(_, value)| value.clone())
    };
    assert_eq!(value("Maintainer").as_deref(), Some("None (orphaned)"));
    assert_eq!(value("Flagged out of date").as_deref(), Some("July 2023"));
    assert_eq!(value("Package base").as_deref(), Some("lonely-base"));
}

/// The page of an app with an update has no live « Mettre à jour »: pacman
/// updates the whole system, never one app, so with nothing to send the
/// button is off rather than one that does nothing; « Ouvrir » with nothing
/// to start sends `Message::Inert`, and a press of its own is sent as it is.
#[test]
fn the_page_of_an_app_with_an_update_has_no_live_update_button() {
    let mut snapshot = fixture();
    let app = item_mut(&mut snapshot, "Network 000");
    app.card = Card::Update;
    assert!(idle_press(app, None).is_none());
    assert!(matches!(
        idle_press(app, Some(Message::Done)),
        Some(Message::Done)
    ));
    app.card = Card::Open;
    assert!(matches!(idle_press(app, None), Some(Message::Inert)));
    // With something to start, « Ouvrir » sends the start of that app.
    app.launch = Some(LaunchTarget::Desktop("demo.desktop".parse().unwrap()));
    let id = app.id.clone();
    assert!(matches!(
        idle_press(app, None),
        Some(Message::Launch(LaunchMsg::Start(started))) if started == id
    ));
    // A press of its own still wins, and an update never starts anything.
    assert!(matches!(
        idle_press(app, Some(Message::Done)),
        Some(Message::Done)
    ));
    app.card = Card::Update;
    assert!(idle_press(app, None).is_none());
}

#[test]
fn the_page_of_an_app_of_the_aur_has_no_button_to_install_while_the_aur_is_off() {
    let (snapshot, id) = with_community();
    for (tag, level) in [
        ("fr", Level::Basic),
        ("fr", Level::Advanced),
        ("en", Level::Advanced),
    ] {
        let bench = Bench::new(tag);
        let route = Route::App(id.clone());
        let ctx = bench.ctx(&route);
        let view = app(&ctx, Catalog::Ready(&snapshot), &id, &look(level));
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 1600.0),
            view,
        );
        let i18n = I18n::builtin_for(tag);
        assert!(
            ui.find(i18n.t(keys::CARD_COMMUNITY).as_str()).is_ok(),
            "{tag} {level:?}"
        );
        assert!(
            ui.find(i18n.t(keys::CARD_INSTALL).as_str()).is_err(),
            "{tag} {level:?}"
        );
        // Nothing of it is installed from the store, so nothing to remove
        // either, although the bench's source offers removal.
        assert!(
            ui.find(i18n.t(keys::ACTION_VERB_REMOVE).as_str()).is_err(),
            "{tag} {level:?}"
        );
    }
}

/// While the AUR is on, the page of an app of the AUR's has Install, and
/// its press opens the review of its recipe: never a pacman review.
#[test]
fn the_page_of_an_app_of_the_aur_installs_through_its_review_while_the_aur_is_on() {
    let (snapshot, id) = with_community();
    for (tag, level) in [("fr", Level::Basic), ("en", Level::Advanced)] {
        let bench = Bench::new(tag);
        let route = Route::App(id.clone());
        let mut ctx = bench.ctx(&route);
        ctx.aur_install = crate::ui::page::AurInstall::On;
        let view = app(&ctx, Catalog::Ready(&snapshot), &id, &look(level));
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 1600.0),
            view,
        );
        let i18n = I18n::builtin_for(tag);
        let _ = ui.click(i18n.t(keys::CARD_INSTALL).as_str()).unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert!(
            matches!(
                messages.as_slice(),
                [Message::Aur(AurFlowMsg::Picker(opened, PickerMsg::Install))] if opened == &id
            ),
            "{tag} {level:?}: {messages:?}"
        );
    }
}

mod community_version {
    use super::*;
    use crate::actions::Origin;
    use crate::catalog::link::tests::{telegram, TELEGRAM};
    use crate::planner::action::Intent;
    use crate::ui::page::AurInstall;
    use crate::ui::review::ActionMsg;
    use SourceId::{Aur, Pacman};

    fn telegram_id() -> ItemId {
        ItemId::App(TELEGRAM.parse().unwrap())
    }

    fn chosen(level: Level, offer: Option<SourceId>) -> PageLook {
        PageLook {
            offer,
            ..look(level)
        }
    }

    fn names(offers: &Offers) -> Vec<(SourceId, &str, bool)> {
        offers
            .options
            .iter()
            .map(|(source, name, shown)| (*source, name.as_str(), *shown))
            .collect()
    }

    /// The main button's label and press on Telegram's page, `offer` shown.
    fn press_of(
        snapshot: &Snapshot,
        offer: Option<SourceId>,
        aur: AurInstall,
    ) -> (String, Option<Message>) {
        let bench = Bench::new("fr");
        let route = Route::App(telegram_id());
        let mut ctx = bench.ctx(&route);
        ctx.aur_install = aur;
        let item = snapshot.item(&telegram_id()).unwrap();
        main_press(&ctx, item, &chosen(Level::Basic, offer))
    }

    #[test]
    fn the_page_offers_the_official_and_the_community_version_official_first() {
        let snapshot = telegram(None);
        let item = snapshot.item(&telegram_id()).unwrap();
        let fr = I18n::builtin_for("fr");
        let basic = facts(&snapshot, item, &fr, &look(Level::Basic));
        let offers = basic.offers.as_ref().unwrap();
        assert_eq!(offers.label, "Version");
        assert_eq!(
            names(offers),
            [
                (Pacman, "Version officielle", true),
                (Aur, "Version de la communauté", false),
            ]
        );
        assert!(!basic.aur);
        assert_eq!(basic.community, None);

        let advanced = facts(&snapshot, item, &fr, &look(Level::Advanced));
        assert_eq!(
            names(advanced.offers.as_ref().unwrap()),
            [(Pacman, "Arch Linux (extra)", true), (Aur, "AUR", false)]
        );
    }

    /// Under the choice, each version says what it is, in a
    /// few words, whichever is shown; Advanced keeps them under its names.
    #[test]
    fn each_version_says_what_it_is_under_the_choice() {
        let snapshot = telegram(None);
        let item = snapshot.item(&telegram_id()).unwrap();
        let fr = I18n::builtin_for("fr");
        let official = "Version officielle\u{a0}: mise à jour avec le système";
        let community = "Version de la communauté\u{a0}: non vérifiée par Hyprnux";
        for offer in [None, Some(Pacman), Some(Aur)] {
            let basic = facts(&snapshot, item, &fr, &chosen(Level::Basic, offer));
            assert_eq!(basic.offers.unwrap().about, [official, community]);
        }
        let advanced = facts(&snapshot, item, &fr, &look(Level::Advanced));
        assert_eq!(
            advanced.offers.unwrap().about,
            [
                "Arch Linux (extra)\u{a0}: mise à jour avec le système",
                "AUR\u{a0}: non vérifiée par Hyprnux",
            ]
        );
    }

    #[test]
    fn the_community_version_chosen_carries_its_badge_and_who_prepared_it() {
        let snapshot = telegram(None);
        let item = snapshot.item(&telegram_id()).unwrap();
        let fr = I18n::builtin_for("fr");
        let basic = facts(&snapshot, item, &fr, &chosen(Level::Basic, Some(Aur)));
        assert!(basic.aur);
        assert_eq!(
            basic.community.as_deref(),
            Some("Communauté, non vérifiée par Hyprnux")
        );
        // Basic names no AUR.
        assert_eq!(
            basic.source,
            Some(fr.t_with(keys::APP_SOURCE, &[("source", "Communauté")]))
        );
        assert!(basic.info.iter().all(|(_, value)| !value.contains("AUR")));

        // Advanced names the AUR's packages and what the AUR says.
        let advanced = facts(&snapshot, item, &fr, &chosen(Level::Advanced, Some(Aur)));
        let value = |label: &str| {
            advanced
                .info
                .iter()
                .find(|(shown, _)| shown == label)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(
            value(&fr.t(keys::APP_ADVANCED_INFO_LABEL_PACKAGE)).as_deref(),
            Some("telegram-desktop-bin, telegram-desktop-git")
        );
        assert_eq!(value("Mainteneur").as_deref(), Some("alice"));
    }

    #[test]
    fn install_follows_the_version_chosen() {
        let snapshot = telegram(None);
        let official = press_of(&snapshot, None, AurInstall::On).1;
        assert!(
            matches!(
                &official,
                Some(Message::Action(ActionMsg::Review(Intent::Install(names), Origin::Item(_))))
                    if names.len() == 1 && names[0].as_str() == "telegram-desktop"
            ),
            "{official:?}"
        );
        let community = press_of(&snapshot, Some(Aur), AurInstall::On).1;
        assert!(
            matches!(
                &community,
                Some(Message::Aur(AurFlowMsg::Picker(id, PickerMsg::Install))) if *id == telegram_id()
            ),
            "{community:?}"
        );
        // Without AUR installs, the community version has nothing to press.
        for aur in [AurInstall::Off, AurInstall::Missing] {
            assert!(press_of(&snapshot, Some(Aur), aur).1.is_none());
        }
    }

    #[test]
    fn the_version_installed_is_shown_first_and_the_other_changes_version() {
        let fr = I18n::builtin_for("fr");
        let switch = fr.t(keys::APP_SWITCH);
        // The official one installed: shown first, and the community's
        // asks before changing.
        let snapshot = telegram(Some("telegram-desktop"));
        let item = snapshot.item(&telegram_id()).unwrap();
        assert_eq!(
            default_offer(item, &SourceOrder::default()).map(|offer| offer.source),
            Some(Pacman)
        );
        assert_ne!(press_of(&snapshot, None, AurInstall::On).0, switch);
        let (label, press) = press_of(&snapshot, Some(Aur), AurInstall::On);
        assert_eq!(label, switch);
        assert!(matches!(
            press,
            Some(Message::Switch(SwitchMsg::Ask(id, Aur))) if id == telegram_id()
        ));
        // Without AUR installs: the button says so, and does nothing.
        let (label, press) = press_of(&snapshot, Some(Aur), AurInstall::Off);
        assert_eq!(label, switch);
        assert!(press.is_none());

        // The community's installed: it is the one shown first, and the
        // official one changes back.
        let snapshot = telegram(Some("telegram-desktop-bin"));
        let item = snapshot.item(&telegram_id()).unwrap();
        assert_eq!(
            default_offer(item, &SourceOrder::default()).map(|offer| offer.source),
            Some(Aur)
        );
        let (label, press) = press_of(&snapshot, Some(Pacman), AurInstall::Off);
        assert_eq!(label, switch);
        assert!(matches!(
            press,
            Some(Message::Switch(SwitchMsg::Ask(id, Pacman))) if id == telegram_id()
        ));
        // The version installed shown: no Install again.
        assert!(press_of(&snapshot, Some(Aur), AurInstall::On).1.is_none());
    }

    /// The package Telegram's page names under its name, `offer` shown.
    fn page_package(
        snapshot: &Snapshot,
        offer: Option<SourceId>,
        pick: Option<crate::catalog::community::VariantKind>,
    ) -> Option<&str> {
        let bench = Bench::new("fr");
        let route = Route::App(telegram_id());
        let item = snapshot.item(&telegram_id()).unwrap();
        let entry = snapshot.aur_entry(item);
        let mut ctx = bench.ctx(&route);
        ctx.aur_install = AurInstall::On;
        let pick = pick.and_then(|kind| {
            let mut picker = VariantPicker::new(entry?, ctx.aur_preferred);
            picker.update(PickerMsg::Choose(kind));
            Some(crate::ui::review::aur_confirm::state::AurPick {
                item: item.id.clone(),
                picker,
                explicit: true,
            })
        });
        ctx.aur_pick = pick.as_ref();
        package_id::of_page(&ctx, item, entry, offer)
    }

    #[test]
    fn the_page_names_the_package_of_the_version_it_shows() {
        use crate::catalog::community::VariantKind::{Binary, Nightly};
        let snapshot = telegram(None);
        // The official one by default, the community's once picked: its
        // preferred variant, or the one the picker has chosen.
        assert_eq!(
            page_package(&snapshot, None, None),
            Some("telegram-desktop")
        );
        assert_eq!(
            page_package(&snapshot, Some(Pacman), None),
            Some("telegram-desktop")
        );
        assert_eq!(
            page_package(&snapshot, Some(Aur), None),
            Some("telegram-desktop-bin")
        );
        assert_eq!(
            page_package(&snapshot, Some(Aur), Some(Binary)),
            Some("telegram-desktop-bin")
        );
        assert_eq!(
            page_package(&snapshot, Some(Aur), Some(Nightly)),
            Some("telegram-desktop-git")
        );
        // The version installed is the one shown first.
        let snapshot = telegram(Some("telegram-desktop-bin"));
        assert_eq!(
            page_package(&snapshot, None, None),
            Some("telegram-desktop-bin")
        );
    }

    #[test]
    fn the_page_draws_the_package_under_the_name_and_follows_the_version() {
        let snapshot = telegram(None);
        for (offer, shown, hidden) in [
            (Some(Pacman), "telegram-desktop", "telegram-desktop-bin"),
            (Some(Aur), "telegram-desktop-bin", "telegram-desktop-git"),
        ] {
            let bench = Bench::new("fr");
            let route = Route::App(telegram_id());
            let mut ctx = bench.ctx(&route);
            ctx.aur_install = AurInstall::On;
            let view = app(
                &ctx,
                Catalog::Ready(&snapshot),
                &telegram_id(),
                &chosen(Level::Basic, offer),
            );
            let mut ui = Simulator::with_size(
                iced::Settings::default(),
                iced::Size::new(1100.0, 1600.0),
                view,
            );
            assert!(ui.find(shown).is_ok(), "{offer:?}: {shown}");
            assert!(ui.find(hidden).is_err(), "{offer:?}: {hidden}");
        }
    }

    #[test]
    fn the_page_draws_the_choice_the_badge_and_the_variants_of_the_community_version() {
        let snapshot = telegram(None);
        let bench = Bench::new("fr");
        let route = Route::App(telegram_id());
        let mut ctx = bench.ctx(&route);
        ctx.aur_install = AurInstall::On;
        let view = app(
            &ctx,
            Catalog::Ready(&snapshot),
            &telegram_id(),
            &chosen(Level::Basic, Some(Aur)),
        );
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 1600.0),
            view,
        );
        let fr = I18n::builtin_for("fr");
        for text in [
            fr.t(keys::APP_VERSION_OFFICIAL),
            fr.t(keys::APP_VERSION_COMMUNITY),
            fr.t(keys::CARD_COMMUNITY),
            fr.t(crate::ui::variant_picker::kind_key(
                crate::catalog::community::VariantKind::Binary,
            )),
            fr.t(crate::ui::variant_picker::kind_key(
                crate::catalog::community::VariantKind::Nightly,
            )),
        ] {
            assert!(ui.find(text.as_str()).is_ok(), "{text}");
        }
    }
}

/// An app the repositories and Flathub both offer is one app
/// whose choice reads « Version », Flathub's version named as such.
mod flathub_version {
    use super::*;
    use crate::catalog::merge::{Entry, PackageEntry};
    use crate::catalog::{Listing, Offering};
    use crate::ident::FlatpakInstallation;
    use SourceId::{Flatpak, Pacman};

    /// « Network 000 » offered by Flatpak's `remote` too.
    fn offered_by(remote: &str) -> Snapshot {
        let mut snapshot = two_offers();
        let item = item_mut(&mut snapshot, "Network 000");
        let mut offerings = item.entry.offerings().to_vec();
        offerings.push(Offering::new(
            PackageKey::Flatpak {
                installation: FlatpakInstallation::User,
                remote: remote.parse().unwrap(),
                flatpak_ref: "app/org.example.Network/x86_64/stable".parse().unwrap(),
            },
            Status::Available {
                version: "1.0".into(),
            },
            Listing::default(),
        ));
        item.entry = Entry::Package(PackageEntry {
            offerings,
            kind: item.kind,
            reason: item.reason,
            install_date: None,
            license: None,
            updated_at: None,
        });
        snapshot
    }

    fn names(offers: &Offers) -> Vec<(SourceId, &str, bool)> {
        offers
            .options
            .iter()
            .map(|(source, name, shown)| (*source, name.as_str(), *shown))
            .collect()
    }

    fn shown(level: Level, offer: Option<SourceId>) -> PageLook {
        PageLook {
            offer,
            ..look(level)
        }
    }

    #[test]
    fn the_official_version_and_flathub_s_official_first() {
        let snapshot = offered_by("flathub");
        let item = item(&snapshot, "Network 000");
        let fr = I18n::builtin_for("fr");
        let basic = facts(&snapshot, item, &fr, &look(Level::Basic));
        let offers = basic.offers.as_ref().unwrap();
        assert_eq!(offers.label, "Version");
        assert_eq!(
            names(offers),
            [
                (Pacman, "Version officielle", true),
                (Flatpak, "Version Flathub", false),
            ]
        );
        let en = I18n::builtin_for("en");
        let offers = facts(&snapshot, item, &en, &look(Level::Basic)).offers;
        assert_eq!(
            names(offers.as_ref().unwrap()),
            [
                (Pacman, "Official version", true),
                (Flatpak, "Flathub version", false),
            ]
        );
    }

    /// One line per version under the choice, whichever is
    /// shown; Flathub's says Hyprnux did not check it. No community badge:
    /// Flathub is no AUR.
    #[test]
    fn each_version_says_in_a_few_words_what_it_is() {
        let snapshot = offered_by("flathub");
        let item = item(&snapshot, "Network 000");
        let fr = I18n::builtin_for("fr");
        let en = I18n::builtin_for("en");
        for offer in [None, Some(Pacman), Some(Flatpak)] {
            let basic = facts(&snapshot, item, &fr, &shown(Level::Basic, offer));
            assert_eq!(
                basic.offers.unwrap().about,
                [
                    "Version officielle\u{a0}: mise à jour avec le système",
                    "Version Flathub\u{a0}: isolée, non vérifiée par Hyprnux",
                ]
            );
            assert_eq!(basic.community, None);
            assert!(!basic.aur);
            let basic = facts(&snapshot, item, &en, &shown(Level::Basic, offer));
            assert_eq!(
                basic.offers.unwrap().about,
                [
                    "Official version: updated with the system",
                    "Flathub version: kept apart, not checked by Hyprnux",
                ]
            );
        }
        // Advanced only adds: the same words under its names.
        let advanced = facts(&snapshot, item, &fr, &look(Level::Advanced));
        assert_eq!(
            advanced.offers.unwrap().about,
            [
                "Arch Linux (extra)\u{a0}: mise à jour avec le système",
                "Flatpak\u{a0}: isolée, non vérifiée par Hyprnux",
            ]
        );
    }

    /// An app only a remote other than Flathub offers is an app
    /// of its own, and its page names that remote, at both levels, in the
    /// source line and the information row.
    #[test]
    fn an_app_of_another_remote_names_that_remote() {
        let mut snapshot = offered_by("gnome-nightly");
        let network = item_mut(&mut snapshot, "Network 000");
        let flatpak_only: Vec<Offering> = network
            .entry
            .offerings()
            .iter()
            .filter(|offering| offering.source() == Flatpak)
            .cloned()
            .collect();
        network.entry = Entry::Package(PackageEntry {
            offerings: flatpak_only,
            kind: network.kind,
            reason: network.reason,
            install_date: None,
            license: None,
            updated_at: None,
        });
        network.sources = vec![ItemSource {
            source: Flatpak,
            repos: Vec::new(),
        }];
        let network = item(&snapshot, "Network 000");
        for (tag, from) in [("fr", "depuis gnome-nightly"), ("en", "from gnome-nightly")] {
            let i18n = I18n::builtin_for(tag);
            for level in [Level::Basic, Level::Advanced] {
                let facts = facts(&snapshot, network, &i18n, &look(level));
                let source = facts.source.unwrap();
                assert!(source.contains(from), "{tag} {level:?}: {source}");
                let row = &facts
                    .info
                    .iter()
                    .find(|(label, _)| *label == i18n.t(keys::APP_INFO_LABEL_SOURCE))
                    .unwrap()
                    .1;
                assert!(row.ends_with(from), "{tag} {level:?}: {row}");
            }
        }
        // Flathub's offer: no remote named.
        let snapshot = offered_by("flathub");
        let network = item(&snapshot, "Network 000");
        let en = I18n::builtin_for("en");
        let facts = facts(&snapshot, network, &en, &shown(Level::Basic, Some(Flatpak)));
        assert!(!facts.source.unwrap().contains(" from "));
    }

    /// A suggestion is one Advanced line naming the other app;
    /// Basic shows nothing.
    #[cfg(feature = "net")]
    #[test]
    fn a_suggestion_is_one_advanced_line_and_basic_shows_nothing() {
        let mut snapshot = fixture();
        let ItemId::App(id) = item(&snapshot, "Network 000").id.clone() else {
            panic!("an app");
        };
        let other: crate::ident::AppId = "com.example.Network".parse().unwrap();
        snapshot.suggestions = crate::catalog::suggest::Suggestions::one(id, other);
        let words = "com.example.Network";
        for tag in ["fr", "en"] {
            let basic = facts_of(&snapshot, "Network 000", tag, Level::Basic);
            assert_eq!(basic.suggestion, None, "{tag}");
            let advanced = facts_of(&snapshot, "Network 000", tag, Level::Advanced);
            let line = advanced.suggestion.unwrap();
            assert!(line.contains(words), "{tag}: {line}");
            assert_eq!(
                line,
                I18n::builtin_for(tag).t_with(keys::APP_ADVANCED_SUGGESTION, &[("id", words)])
            );
            // No other app has one.
            let other = facts_of(&snapshot, "Network 001", tag, Level::Advanced);
            assert_eq!(other.suggestion, None);
        }
    }

    /// The page draws the line of each version under the choice, and no
    /// other sentence about Flathub.
    #[test]
    fn the_page_draws_one_line_per_version() {
        let snapshot = offered_by("flathub");
        let fr = I18n::builtin_for("fr");
        let lines = facts_of(&snapshot, "Network 000", "fr", Level::Basic)
            .offers
            .unwrap()
            .about;
        for offer in [None, Some(Flatpak)] {
            let texts: Vec<&str> = lines.iter().map(String::as_str).collect();
            assert_eq!(
                page_shows(
                    &snapshot,
                    "Network 000",
                    "fr",
                    &shown(Level::Basic, offer),
                    &texts
                ),
                [true, true]
            );
        }
        assert_eq!(
            fr.t(keys::APP_VERSION_ABOUT_LINE),
            "{{name}}\u{a0}: {{about}}"
        );
    }

    #[test]
    fn a_remote_added_by_hand_keeps_another_source() {
        let snapshot = offered_by("elsewhere");
        let item = item(&snapshot, "Network 000");
        let fr = I18n::builtin_for("fr");
        let basic = facts(&snapshot, item, &fr, &shown(Level::Basic, Some(Flatpak)));
        let offers = basic.offers.unwrap();
        assert_eq!(offers.label, fr.t(keys::APP_OTHER_SOURCE));
        // Kept apart, like Flathub's, but no word on who checked it: the
        // person added that source.
        assert_eq!(offers.about[1], "Flatpak\u{a0}: isolée");
    }

    /// A few words, in plain ones: ten at most per sentence, none of
    /// Advanced's words, no promise and no word of a command, in either
    /// language.
    #[test]
    fn flathub_s_words_are_few_and_plain() {
        for tag in ["fr", "en"] {
            let i18n = I18n::builtin_for(tag);
            for key in [
                keys::APP_VERSION_FLATHUB,
                keys::APP_VERSION_ABOUT_OFFICIAL,
                keys::APP_VERSION_ABOUT_COMMUNITY,
                keys::APP_VERSION_ABOUT_FLATHUB,
                keys::APP_VERSION_ABOUT_FLATPAK,
            ] {
                let text = i18n.t(key);
                assert!(!text.is_empty() && text != key.path(), "{tag} {key:?}");
                for sentence in text.split_terminator(['.', '!', '?']) {
                    let words = sentence
                        .split_whitespace()
                        .filter(|word| word.chars().any(char::is_alphanumeric))
                        .count();
                    assert!(words <= 10, "{tag}: {words} words: {text}");
                }
                let lower = text.to_lowercase();
                for word in ["commande", "command", "sandbox", "flatpak", "dépôt"] {
                    assert!(!lower.contains(word), "{tag}: {word}: {text}");
                }
                let forbidden = crate::i18n::wording::forbidden_words(&text);
                assert!(forbidden.is_empty(), "{tag}: {forbidden:?}: {text}");
                let promises = crate::i18n::wording::promise_words(&text);
                assert!(promises.is_empty(), "{tag}: {promises:?}: {text}");
            }
        }
    }
}

/// [`page_shows`] with the window holding `images`.
fn page_shows_with(
    snapshot: &Snapshot,
    name: &str,
    tag: &str,
    page_look: &PageLook,
    images: &crate::ui::shots::ShotImages,
    texts: &[&str],
) -> Vec<bool> {
    let bench = Bench::new(tag);
    let id = item(snapshot, name).id.clone();
    let route = Route::App(id.clone());
    let mut ctx = bench.ctx(&route);
    ctx.shots = images;
    let view = app(&ctx, Catalog::Ready(snapshot), &id, page_look);
    let mut ui = Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1100.0, 1600.0),
        view,
    );
    texts.iter().map(|text| ui.find(*text).is_ok()).collect()
}

// The new pages show the screenshots the window holds a picture
// for, and nothing in their place when it holds none.
#[test]
fn a_new_page_shows_the_preview_only_with_a_picture_to_show() {
    use hyprnux_ui::components::RemoteImageState;
    let mut snapshot = fixture();
    let name = "Network 000";
    let url = "https://dl.flathub.org/media/n/0-624.png";
    item_mut(&mut snapshot, name).screenshots = vec![crate::catalog::Shot {
        url: url.to_string(),
        width: Some(624),
        height: Some(351),
        caption: Default::default(),
    }];
    let preview = I18n::builtin_for("en")
        .t(keys::APP_SCREENSHOTS)
        .to_uppercase();
    let none = crate::ui::shots::ShotImages::default();
    let mut failed = crate::ui::shots::ShotImages::default();
    failed.set(url.to_string(), RemoteImageState::Failed);
    let mut held = crate::ui::shots::ShotImages::default();
    held.set(
        url.to_string(),
        RemoteImageState::Loaded(iced::widget::image::Handle::from_rgba(1, 1, vec![255; 4])),
    );
    for images in [&none, &failed] {
        let shown = page_shows_with(
            &snapshot,
            name,
            "en",
            &look(Level::Basic),
            images,
            &[&preview, name],
        );
        assert_eq!(shown, [false, true], "no row without a picture");
    }
    let shown = page_shows_with(
        &snapshot,
        name,
        "en",
        &look(Level::Basic),
        &held,
        &[&preview, name],
    );
    assert_eq!(shown, [true, true]);
    // One picture fits the row: no count beside the header.
    let count = I18n::builtin_for("en").t_with(keys::APP_SCREENSHOTS_COUNT, &[("count", "1")]);
    let shown = page_shows_with(&snapshot, name, "en", &look(Level::Basic), &held, &[&count]);
    assert_eq!(shown, [false]);
}

// Without the image consent (`images.remote` is `ask`), a page
// with screenshots shows « Aperçu » and one quiet button that gives it; a
// page without any shows neither.
#[test]
fn a_page_offers_to_show_its_pictures_while_the_consent_is_asked() {
    let mut snapshot = fixture();
    let name = "Network 000";
    let i18n = I18n::builtin_for("en");
    let preview = i18n.t(keys::APP_SCREENSHOTS).to_uppercase();
    let allow = i18n.t(keys::APP_SCREENSHOTS_ALLOW);
    let mut asking = crate::ui::shots::ShotImages::default();
    asking.set_asks(true);
    // No screenshot listed: nothing to offer.
    let shown = page_shows_with(
        &snapshot,
        name,
        "en",
        &look(Level::Basic),
        &asking,
        &[&preview, &allow],
    );
    assert_eq!(shown, [false, false]);
    item_mut(&mut snapshot, name).screenshots = vec![crate::catalog::Shot {
        url: "https://dl.flathub.org/media/n/0-624.png".to_string(),
        width: Some(624),
        height: Some(351),
        caption: Default::default(),
    }];
    let shown = page_shows_with(
        &snapshot,
        name,
        "en",
        &look(Level::Basic),
        &asking,
        &[&preview, &allow],
    );
    assert_eq!(shown, [true, true]);
    // The press is the consent's yes, nothing else.
    let bench = Bench::new("en");
    let id = item(&snapshot, name).id.clone();
    let route = Route::App(id.clone());
    let mut ctx = bench.ctx(&route);
    ctx.shots = &asking;
    let view = app(&ctx, Catalog::Ready(&snapshot), &id, &look(Level::Basic));
    let mut ui = Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1100.0, 1600.0),
        view,
    );
    let _ = ui.click(allow.as_str()).unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(
        matches!(
            messages.as_slice(),
            [Message::Shots(crate::app::ShotsMsg::Allow)]
        ),
        "{messages:?}"
    );
    // The consent given (or `off`): no button.
    let quiet = crate::ui::shots::ShotImages::default();
    let shown = page_shows_with(
        &snapshot,
        name,
        "en",
        &look(Level::Basic),
        &quiet,
        &[&preview, &allow],
    );
    assert_eq!(shown, [false, false]);
}

// More screenshots than the row holds: the header says how many
// there are, so the others are known to be a scroll away.
#[test]
fn more_screenshots_than_the_row_holds_are_counted_beside_the_header() {
    use hyprnux_ui::components::RemoteImageState;
    let mut snapshot = fixture();
    let name = "Network 000";
    let mut held = crate::ui::shots::ShotImages::default();
    let mut shots = Vec::new();
    for at in 0..8 {
        let url = format!("https://dl.flathub.org/media/n/{at}-624.png");
        held.set(
            url.clone(),
            RemoteImageState::Loaded(iced::widget::image::Handle::from_rgba(1, 1, vec![255; 4])),
        );
        shots.push(crate::catalog::Shot {
            url,
            width: Some(624),
            height: Some(351),
            caption: Default::default(),
        });
    }
    item_mut(&mut snapshot, name).screenshots = shots;
    for tag in ["en", "fr"] {
        let count = I18n::builtin_for(tag).t_with(keys::APP_SCREENSHOTS_COUNT, &[("count", "6")]);
        let shown = page_shows_with(&snapshot, name, tag, &look(Level::Basic), &held, &[&count]);
        assert_eq!(shown, [true], "{tag}: {count}");
    }
}

// The screenshots are whole: as many as the row holds, sized to
// fill it, never one cut at its edge.
#[test]
fn the_row_of_screenshots_holds_only_whole_ones_sized_to_fill_it() {
    let gap = 12.0;
    // The page's width at a window of 800 and of 1280.
    assert_eq!(hero::strip_layout(512.0, gap).0, 2);
    assert_eq!(hero::strip_layout(992.0, gap).0, 3);
    let mut width = 120.0;
    while width <= 2400.0 {
        let (whole, thumb) = hero::strip_layout(width, gap);
        assert!(whole >= 1, "{width}");
        let used = whole as f32 * thumb + gap * (whole - 1) as f32;
        // Never wider than the row (nothing cut), and filling it to the
        // pixel.
        assert!(used <= width, "{width}: {whole} x {thumb} = {used}");
        assert!(
            width - used < whole as f32,
            "{width}: {whole} x {thumb} = {used}"
        );
        // A usual size: neither a stamp nor a whole page.
        if width >= 300.0 {
            assert!((200.0..=460.0).contains(&thumb), "{width}: {thumb}");
        }
        width += 7.0;
    }
}

// Each fact of the strip stays on one line: on a narrow page the
// facts the band says go first, then any line under a fact too long for it.
#[test]
fn the_strip_of_facts_keeps_each_fact_on_one_line() {
    let cell = |label: &str, value: Option<&str>, note: &str, on_band: bool| hero::Cell {
        label: label.to_string(),
        glyph: None,
        value: value.map(str::to_string),
        note: Some(note.to_string()),
        on_band,
    };
    let cells = vec![
        cell("Category", None, "Graphics & Photography", true),
        cell(
            "License",
            Some("Free software"),
            "GPL-3.0-or-later AND LGPL-3.0-or-later",
            false,
        ),
        cell("Size", Some("104 MB"), "Once installed", false),
        cell("Version", Some("3.0.4"), "May 2025", false),
        cell("Publisher", None, "The GNOME Foundation", true),
    ];
    let (gap, size) = (13.0, 12.0);
    // Wide: all five, and every line that fits.
    let wide = hero::fit_cells(cells.clone(), 1040.0, gap, size);
    assert_eq!(wide.len(), 5);
    // Narrow: the band says the category and the publisher already.
    let narrow = hero::fit_cells(cells.clone(), 520.0, gap, size);
    let labels: Vec<&str> = narrow.iter().map(|cell| cell.label.as_str()).collect();
    assert_eq!(labels, ["License", "Size", "Version"]);
    // Every line kept holds on one line of its cell, at any width.
    let mut width = 300.0;
    while width <= 1600.0 {
        let kept = hero::fit_cells(cells.clone(), width, gap, size);
        assert!(!kept.is_empty(), "{width}");
        let room = width / kept.len() as f32 - gap;
        for cell in &kept {
            if let Some(note) = &cell.note {
                let wide = note.chars().count() as f32 * size * 0.6;
                assert!(wide <= room, "{width}: {note} ({wide} > {room})");
            }
            assert!(cell.value.is_some() || cell.note.is_some(), "{width}");
        }
        width += 20.0;
    }
}

// The strip of facts under the header says the license in one
// word, and leaves out what the catalog does not say.
#[test]
fn the_ribbon_says_the_license_in_a_word_and_leaves_out_what_is_not_known() {
    use crate::catalog::license::{License, LicenseKind};
    let license = |text: &str, kind, custom| {
        Some(License {
            text: text.to_string(),
            kind,
            custom,
        })
    };
    let cases = [
        (None, keys::APP_RIBBON_UNSPECIFIED, None),
        (
            license("GPL 3+", LicenseKind::Free, false),
            keys::APP_RIBBON_FREE,
            Some("GPL 3+"),
        ),
        (
            license("CC-BY-NC-4.0", LicenseKind::NonFree, false),
            keys::APP_RIBBON_NON_FREE,
            Some("CC-BY-NC-4.0"),
        ),
        (
            license("Unknown-1.0", LicenseKind::Unknown, false),
            keys::APP_RIBBON_OTHER,
            Some("Unknown-1.0"),
        ),
        // A license of its own is never called free, whatever its kind.
        (
            license("custom", LicenseKind::Free, true),
            keys::APP_RIBBON_OTHER,
            Some("custom"),
        ),
    ];
    let bench = Bench::new("en");
    let i18n = I18n::builtin_for("en");
    let label = |key| i18n.t(key);
    let mut snapshot = fixture();
    let name = "Network 000";
    for (given, word, note) in cases {
        let shown = item_mut(&mut snapshot, name);
        shown.license = given;
        shown.size_bytes = None;
        let shown = item(&snapshot, name);
        let route = Route::App(shown.id.clone());
        let cells = hero::ribbon_cells(&bench.ctx(&route), shown, &look(Level::Basic));
        let cell = cells
            .iter()
            .find(|cell| cell.label == label(keys::APP_RIBBON_LICENSE))
            .expect("the license cell");
        assert_eq!(cell.value, Some(i18n.t(word)), "{word:?}");
        assert_eq!(cell.note.as_deref(), note, "{word:?}");
        // No size known: no cell, never « 0 B ».
        assert!(
            !cells
                .iter()
                .any(|cell| cell.label == label(keys::APP_INFO_LABEL_SIZE)),
            "{word:?}"
        );
    }
    item_mut(&mut snapshot, name).size_bytes = Some(3_100_000);
    let shown = item(&snapshot, name);
    let route = Route::App(shown.id.clone());
    let cells = hero::ribbon_cells(&bench.ctx(&route), shown, &look(Level::Basic));
    let size = cells
        .iter()
        .find(|cell| cell.label == label(keys::APP_INFO_LABEL_SIZE))
        .expect("the size cell");
    assert_eq!(size.value, Some(crate::ui::format::size(&i18n, 3_100_000)));
    assert_eq!(size.note, Some(i18n.t(keys::APP_RIBBON_SIZE_NOTE)));
}

mod open {
    use super::*;

    const DEMO: &str = "<component type=\"desktop-application\"><id>org.example.demo</id>\
        <name>Demo</name><summary>A public test app</summary><pkgname>demo</pkgname></component>";

    /// The page of the installed app « Demo », with `launch` to start or not,
    /// and the messages a click on `text` sends.
    fn press(launch: Option<LaunchTarget>, tag: &str, text: fn(&I18n) -> String) -> Vec<Message> {
        let mut snapshot = crate::ui::test_snapshot_of(DEMO, &[("demo".to_string(), true)]);
        let demo = item_mut(&mut snapshot, "Demo");
        assert_eq!(demo.card, Card::Open);
        demo.launch = launch;
        let id = demo.id.clone();
        let bench = Bench::new(tag);
        let route = Route::App(id.clone());
        let ctx = bench.ctx(&route);
        let view = app(&ctx, Catalog::Ready(&snapshot), &id, &look(Level::Basic));
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 1600.0),
            view,
        );
        let i18n = I18n::builtin_for(tag);
        let _ = ui.click(text(&i18n).as_str()).unwrap();
        ui.into_messages().collect()
    }

    /// The messages a click on `text` sends from the card (a row) of the
    /// installed app « Demo ».
    fn press_card(launch: Option<LaunchTarget>, text: fn(&I18n) -> String) -> Vec<Message> {
        let mut snapshot = crate::ui::test_snapshot_of(DEMO, &[("demo".to_string(), true)]);
        let demo = item_mut(&mut snapshot, "Demo");
        demo.launch = launch;
        let bench = Bench::new("en");
        let route = Route::Discover;
        let ctx = bench.ctx(&route);
        let style = crate::ui::cards::Style {
            layout: hyprnux_ui::components::CardLayout::Row,
            pill: crate::ui::cards::Pill::Page,
            size: false,
            anchored: true,
        };
        let view = crate::ui::cards::card(&ctx, item(&snapshot, "Demo"), style);
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 400.0),
            view,
        );
        let i18n = I18n::builtin_for("en");
        let _ = ui.click(text(&i18n).as_str()).unwrap();
        ui.into_messages().collect()
    }

    fn open(i18n: &I18n) -> String {
        i18n.t(keys::CARD_OPEN)
    }

    fn installed(i18n: &I18n) -> String {
        i18n.t(keys::ACTION_END_INSTALLED)
    }

    fn target() -> LaunchTarget {
        LaunchTarget::Desktop("demo.desktop".parse().unwrap())
    }

    /// « Ouvrir » on the page starts the app: it sends the start, and no
    /// message that opens a page.
    #[test]
    fn the_page_button_of_an_installed_app_starts_it() {
        for tag in ["fr", "en"] {
            let messages = press(Some(target()), tag, open);
            assert!(
                matches!(
                    messages.as_slice(),
                    [Message::Launch(LaunchMsg::Start(started))]
                        if matches!(started, crate::catalog::search::DocId::App(id) if id.as_str() == "org.example.demo")
                ),
                "{tag}: {messages:?}"
            );
        }
    }

    /// The pill of a card does the same: « Open » starts the app, and the
    /// rest of the card still opens the page.
    #[test]
    fn the_pill_of_a_card_starts_the_app_and_the_card_opens_its_page() {
        let messages = press_card(Some(target()), open);
        assert!(
            matches!(messages.as_slice(), [Message::Launch(LaunchMsg::Start(_))]),
            "{messages:?}"
        );
        // Nothing to start: the label says so, and the press opens the page.
        let messages = press_card(None, installed);
        assert!(
            matches!(
                messages.as_slice(),
                [Message::Navigate(Route::App(_), Some(_))]
            ),
            "{messages:?}"
        );
    }

    /// An installed app with nothing to start does not say « Ouvrir »: the
    /// button says it is installed, and sends the message that does nothing.
    #[test]
    fn an_installed_app_with_nothing_to_start_does_not_promise_to_open() {
        for tag in ["fr", "en"] {
            let messages = press(None, tag, installed);
            assert!(
                matches!(messages.as_slice(), [Message::Inert]),
                "{tag}: {messages:?}"
            );
        }
        let i18n = I18n::builtin_for("fr");
        assert_ne!(open(&i18n), installed(&i18n));
    }
}
