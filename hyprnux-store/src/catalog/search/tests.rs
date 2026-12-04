//! The rules one at a time, on hand-made documents whose names sort
//! against the rule under test, so a broken rule cannot pass by name order.

use super::*;
use crate::catalog::appstream::{self, Origin as IconOrigin};

fn lang(text: &str) -> Lang {
    text.parse().unwrap()
}

/// An app `org.example.<id>` named `name`, with nothing else.
fn doc(id: &str, name: &str, kind: Kind) -> SearchDoc {
    SearchDoc {
        id: DocId::App(format!("org.example.{id}").parse().unwrap()),
        name: Localized::untranslated(name.to_string()),
        aliases: Vec::new(),
        packages: Vec::new(),
        keywords: Localized::new(),
        categories: Vec::new(),
        summary: Localized::new(),
        jobs: Localized::new(),
        tagline: Localized::new(),
        kind,
        installed: false,
        editorial: false,
    }
}

fn app(id: &str, name: &str) -> SearchDoc {
    doc(id, name, Kind::Application)
}

fn indexed(docs: Vec<SearchDoc>) -> SearchIndex {
    SearchIndex::build(docs, &lang("en"))
}

/// The short ids (`org.example.` left out) of `hits`.
fn ids(hits: &[Hit]) -> Vec<&str> {
    hits.iter()
        .map(|hit| hit.id.text().trim_start_matches("org.example."))
        .collect()
}

fn tiers(hits: &[Hit]) -> Vec<Tier> {
    hits.iter().map(|hit| hit.tier).collect()
}

fn basic(index: &SearchIndex, query: &str) -> Results {
    index.search(query, Disclosure::Basic, 20)
}

#[test]
fn the_field_tiers_come_in_order_whatever_the_names() {
    let mut package = app("alias", "Aaa");
    package.packages = vec!["pad-tools".parse().unwrap()];
    let mut keyword = app("keyword", "Aab");
    keyword.keywords = Localized::untranslated(vec!["pad".to_string()]);
    let mut summary = app("summary", "Aac");
    summary.summary = Localized::untranslated("A pad for notes".to_string());
    let index = indexed(vec![
        summary,
        keyword,
        package,
        app("prefix", "Zz Padlock"),
        app("word", "Zz Pad Notes"),
        app("whole", "Pad"),
    ]);
    let results = basic(&index, "pad");
    assert_eq!(
        ids(&results.main),
        ["whole", "word", "prefix", "alias", "keyword", "summary"]
    );
    assert_eq!(
        tiers(&results.main),
        [
            Tier::ExactName,
            Tier::NameWord,
            Tier::NamePrefix,
            Tier::AliasWord,
            Tier::KeywordWord,
            Tier::SummaryWord,
        ]
    );
    assert!(results.main[0].exact_name && !results.main[1].exact_name);
}

#[test]
fn a_whole_package_name_or_id_is_an_exact_name() {
    let mut gimp = app("gimp", "GNU Image Manipulation Program");
    gimp.packages = vec!["gimp".parse().unwrap()];
    let index = indexed(vec![app("gimpish", "Gimp Helper"), gimp]);
    let results = basic(&index, "gimp");
    assert_eq!(ids(&results.main), ["gimp", "gimpish"]);
    assert_eq!(tiers(&results.main), [Tier::ExactName, Tier::NameWord]);
    assert_eq!(
        basic(&index, "org.example.gimpish").main[0].tier,
        Tier::ExactName
    );
}

#[test]
fn a_typo_ranks_below_every_exact_word_and_prefix() {
    let mut keyword = app("keyword", "Aaa");
    keyword.keywords = Localized::untranslated(vec!["editor".to_string()]);
    let index = indexed(vec![
        keyword,
        app("typo", "Aab Edtior"),
        app("prefix", "Zz Editors"),
        app("exact", "Zz Editor"),
    ]);
    let results = basic(&index, "editor");
    assert_eq!(ids(&results.main), ["exact", "prefix", "keyword", "typo"]);
    assert_eq!(
        tiers(&results.main),
        [
            Tier::NameWord,
            Tier::NamePrefix,
            Tier::KeywordWord,
            Tier::NameTypo
        ]
    );

    // The whole name with a typo comes after a word typed right.
    let index = indexed(vec![
        app("helper", "Firfox Helper"),
        app("firefox", "Firefox"),
    ]);
    let results = basic(&index, "firfox");
    assert_eq!(ids(&results.main), ["helper", "firefox"]);
    assert_eq!(tiers(&results.main), [Tier::NameWord, Tier::ExactNameTypo]);
    assert!(!results.main[1].exact_name);
}

#[test]
fn a_prefix_beats_a_typo_with_appstream() {
    let mut firefox = app("firefox", "Firefox");
    firefox.packages = vec!["firefox".parse().unwrap()];
    firefox.summary = Localized::untranslated("Web browser".to_string());
    let mut roller = app("roller", "File Roller");
    roller.packages = vec!["file-roller".parse().unwrap()];
    roller.summary = Localized::untranslated("Create and modify archives".to_string());
    let mut zilla = app("zilla", "FileZilla");
    zilla.packages = vec!["filezilla".parse().unwrap()];
    zilla.summary = Localized::untranslated("Fast FTP client".to_string());
    let mut firewall = app("firewall", "Firewall");
    firewall.name = Localized::untranslated("Firewall".to_string())
        .with(Some(lang("fr")), "Pare-feu".to_string());
    firewall.packages = vec!["firewalld".parse().unwrap()];
    firewall.keywords = Localized::untranslated(vec!["firewall".to_string()]);
    let mut later = app("later", "Read it later");
    later.name = Localized::untranslated("Read it later".to_string())
        .with(Some(lang("fr")), "À lire plus tard".to_string());
    let index = SearchIndex::build([later, zilla, roller, firewall, firefox], &lang("fr"));
    let results = basic(&index, "fire");
    let order = ids(&results.main);
    assert_eq!(order.len(), 5);
    assert_eq!(order[..2], ["firefox", "firewall"]);
    assert!(order[2..].contains(&"roller") && order[2..].contains(&"zilla"));
    assert_eq!(
        tiers(&results.main)[..2],
        [Tier::NamePrefix, Tier::AliasPrefix]
    );
    assert!(tiers(&results.main)[2..]
        .iter()
        .all(|tier| *tier >= Tier::ExactNameTypo));
}

#[test]
fn a_prefix_beats_a_short_name_typo_without_appstream() {
    let package = |name: &str| {
        let name: PackageName = name.parse().unwrap();
        SearchDoc::package(
            PackageKey::Pacman {
                repo: None,
                name: name.clone(),
            },
            name,
            Localized::new(),
            Kind::Tool,
            false,
        )
    };
    let index = indexed(vec![
        package("file"),
        package("lire"),
        package("firefox"),
        package("python-fire"),
    ]);
    let results = basic(&index, "fire");
    let order = ids(&results.main);
    assert_eq!(order.len(), 4);
    assert!(order[..2].contains(&"firefox") && order[..2].contains(&"python-fire"));
    assert!(order[2..].contains(&"file") && order[2..].contains(&"lire"));
    assert!(tiers(&results.main)[2..]
        .iter()
        .all(|tier| *tier == Tier::ExactNameTypo));
}

#[test]
fn a_typo_alone_still_finds_the_name() {
    let index = indexed(vec![
        app("firefox", "Firefox"),
        app("roller", "File Roller"),
        app("zilla", "FileZilla"),
    ]);
    let results = basic(&index, "firefix");
    assert_eq!(ids(&results.main), ["firefox"]);
    assert_eq!(tiers(&results.main), [Tier::ExactNameTypo]);
}

#[test]
fn the_typo_bound_follows_the_term_length() {
    let index = indexed(vec![
        app("vlc", "VLC"),
        app("gimp", "GIMP"),
        app("inkscape", "Inkscape"),
    ]);
    let found = |query: &str| ids(&basic(&index, query).main).join(",");
    // 1 to 3 characters: typed right or not found.
    assert_eq!(found("vlc"), "vlc");
    assert_eq!(found("vlx"), "");
    // 4 to 7: one edit, a swap included.
    assert_eq!(found("gimq"), "gimp");
    assert_eq!(found("igmp"), "gimp");
    assert_eq!(found("gmiq"), "");
    assert_eq!(found("inkscxx"), "");
    // 8 and more: two edits.
    assert_eq!(found("inkscxpx"), "inkscape");
    assert_eq!(found("iknscape"), "inkscape");
    assert_eq!(found("inkxcxpx"), "");
}

#[test]
fn a_term_matches_the_words_it_starts() {
    let index = indexed(vec![
        app("thunderbird", "Thunderbird"),
        app("thunar", "Thunar"),
    ]);
    let results = basic(&index, "thun");
    assert_eq!(ids(&results.main), ["thunar", "thunderbird"]);
    assert_eq!(tiers(&results.main), [Tier::NamePrefix, Tier::NamePrefix]);
    // Case humps are words too.
    let index = indexed(vec![app("writer", "LibreOffice Writer")]);
    assert_eq!(basic(&index, "office").main[0].tier, Tier::NameWord);
}

#[test]
fn every_term_must_match_and_the_weakest_ranks() {
    let mut both = app("both", "Zz Web");
    both.summary = Localized::untranslated("A fast browser".to_string());
    let index = indexed(vec![
        app("web", "Aa Web"),
        both,
        app("named", "Web Browser"),
    ]);
    let results = basic(&index, "web browser");
    assert_eq!(ids(&results.main), ["named", "both"]);
    assert_eq!(tiers(&results.main), [Tier::ExactName, Tier::SummaryWord]);
    // The terms in any order find the same documents.
    assert_eq!(ids(&basic(&index, "browser web").main), ["named", "both"]);
    // A repeated term is read once, and only a whole name is one.
    let repeated = basic(&index, "web web browser");
    assert_eq!(ids(&repeated.main), ["named", "both"]);
    assert_eq!(tiers(&repeated.main), [Tier::NameWord, Tier::SummaryWord]);
    let echo = indexed(vec![app("echo", "Echo Echo")]);
    assert_eq!(tiers(&basic(&echo, "echo echo").main), [Tier::ExactName]);
}

#[test]
fn a_language_name_matches_itself_not_its_first_letter() {
    let mut gcc = app("gcc", "GCC");
    gcc.keywords = Localized::untranslated(vec!["C++".to_string(), "compiler".to_string()]);
    let mut csharp = app("mono", "Mono");
    csharp.summary = Localized::untranslated("A C# runtime".to_string());
    let index = indexed(vec![app("calc", "Calculator"), gcc, csharp]);
    assert_eq!(ids(&basic(&index, "c++").main), ["gcc"]);
    assert_eq!(ids(&basic(&index, "C#").main), ["mono"]);
    // The bare letter still starts every word it starts.
    assert_eq!(ids(&basic(&index, "c").main), ["calc", "gcc", "mono"]);
}

#[test]
fn applications_come_before_tools_before_system_components() {
    let index = indexed(vec![
        doc("system", "Aa tool", Kind::System),
        doc("tool", "Bb tool", Kind::Tool),
        app("app", "Cc tool"),
        app("prefix", "Aa tools"),
    ]);
    let results = basic(&index, "tool");
    assert_eq!(ids(&results.main), ["app", "tool", "prefix"]);
    assert_eq!(ids(&results.more), ["system"]);
    // Advanced splits the same way.
    let advanced = index.search("tool", Disclosure::Advanced, 20);
    assert_eq!(ids(&advanced.main), ["app", "tool", "prefix"]);
    assert_eq!(ids(&advanced.more), ["system"]);
}

#[test]
fn a_system_component_shows_in_main_only_by_its_exact_name() {
    let mut mesa = doc("mesa", "mesa", Kind::System);
    mesa.summary = Localized::untranslated("Open-source OpenGL drivers".to_string());
    let index = indexed(vec![app("mesh", "Aa Mesas"), mesa]);
    for disclosure in [Disclosure::Basic, Disclosure::Advanced] {
        let results = index.search("mesa", disclosure, 20);
        assert_eq!(ids(&results.main), ["mesa", "mesh"]);
        assert!(results.main[0].exact_name);
        assert!(results.more.is_empty());
        let results = index.search("mes", disclosure, 20);
        assert_eq!(ids(&results.main), ["mesh"]);
        assert_eq!(ids(&results.more), ["mesa"]);
        let results = index.search("opengl", disclosure, 20);
        assert!(results.main.is_empty());
        assert_eq!(ids(&results.more), ["mesa"]);
    }
    // An exact system component ranks with the apps of its tier.
    let index = indexed(vec![app("zz", "mesa"), doc("aa", "mesa", Kind::System)]);
    assert_eq!(ids(&basic(&index, "mesa").main), ["aa", "zz"]);
}

#[test]
fn installed_and_editorial_boost_within_a_tier_and_kind_only() {
    let mut installed = app("installed", "Zz pho");
    installed.installed = true;
    let mut both = app("both", "Zz phonebook");
    both.installed = true;
    both.editorial = true;
    let mut picked = app("picked", "Zy pho");
    picked.editorial = true;
    let mut tool = doc("tool", "Aa pho", Kind::Tool);
    tool.installed = true;
    tool.editorial = true;
    let index = indexed(vec![app("plain", "Aa pho"), installed, both, picked, tool]);
    let results = basic(&index, "pho");
    assert_eq!(
        ids(&results.main),
        ["picked", "installed", "plain", "tool", "both"]
    );
}

#[test]
fn ties_break_by_name_then_id_whatever_the_input_order() {
    let docs = vec![
        app("b", "Same"),
        app("a", "Same"),
        app("c", "Same thing"),
        app("d", "Other same"),
    ];
    let forward = indexed(docs.clone());
    let backward = indexed(docs.into_iter().rev().collect());
    for index in [&forward, &backward] {
        assert_eq!(ids(&basic(index, "same").main), ["a", "b", "d", "c"]);
    }
}

#[test]
fn synonyms_reach_categories_and_keywords() {
    let mut writer = app("writer", "Scribe");
    writer.categories = vec!["Office".to_string(), "WordProcessor".to_string()];
    let mut summary = app("summary", "Aa Notes");
    summary.summary = Localized::untranslated("A word processor".to_string());
    let mut viewer = app("viewer", "Viewer");
    viewer.keywords = Localized::untranslated(vec!["PDF".to_string()]);
    let mut photo = app("photo", "Pictures");
    photo.categories = vec!["Graphics".to_string(), "Viewer".to_string()];
    let mut graphics = app("graphics", "Drawing");
    graphics.categories = vec!["Graphics".to_string()];
    let docs = vec![writer, summary, viewer, photo, graphics];
    for lang in ["fr", "en"] {
        let index = SearchIndex::build(docs.clone(), &super::tests::lang(lang));
        let results = basic(&index, "traitement de texte");
        assert_eq!(ids(&results.main), ["writer"], "{lang}");
        assert_eq!(results.main[0].tier, Tier::KeywordSynonym);
        // The phrase's own words still match, and the synonym ranks first
        // among keywords.
        let results = basic(&index, "Word Processor");
        assert_eq!(ids(&results.main), ["writer", "summary"], "{lang}");
        assert_eq!(
            tiers(&results.main),
            [Tier::KeywordSynonym, Tier::SummaryWord]
        );
        // A keyword target, inside a longer query.
        assert_eq!(ids(&basic(&index, "lecteur pdf").main), ["viewer"]);
        // All the categories of the target, not one of them.
        assert_eq!(ids(&basic(&index, "visionneuse d'images").main), ["photo"]);
        // The phrase must be whole: one of its words is a plain term.
        assert!(basic(&index, "traitement").main.is_empty());
    }
}

#[test]
fn the_longest_phrase_wins() {
    let mut mail = app("mail", "Aa Post");
    mail.categories = vec!["Email".to_string()];
    let mut chat = app("chat", "Zz Talk");
    chat.categories = vec!["InstantMessaging".to_string()];
    let index = SearchIndex::build(vec![mail, chat], &lang("fr"));
    assert_eq!(ids(&basic(&index, "messagerie").main), ["mail"]);
    assert_eq!(ids(&basic(&index, "messagerie instantanée").main), ["chat"]);
}

#[test]
fn advanced_says_why_and_basic_does_not() {
    let mut writer = app("writer", "Scribe");
    writer.categories = vec!["WordProcessor".to_string()];
    let mut firefox = app("firefox", "Firefox");
    firefox.summary = Localized::untranslated("Fast web browser".to_string());
    let index = indexed(vec![writer, firefox]);

    let results = index.search("firfox fast", Disclosure::Advanced, 5);
    assert_eq!(
        results.main[0].why,
        [
            Why {
                term: "firfox".into(),
                field: Field::Name,
                word: "firefox".into(),
                how: How::Typo,
            },
            Why {
                term: "fast".into(),
                field: Field::Summary,
                word: "fast".into(),
                how: How::Exact,
            },
        ]
    );
    let results = index.search("word processor", Disclosure::Advanced, 5);
    assert_eq!(
        results.main[0].why,
        [Why {
            term: "word processor".into(),
            field: Field::Category,
            word: "WordProcessor".into(),
            how: How::Synonym,
        }]
    );
    let results = index.search("scri", Disclosure::Advanced, 5);
    assert_eq!(results.main[0].why[0].how, How::Prefix);
    assert!(basic(&index, "firfox").main[0].why.is_empty());
}

#[test]
fn advanced_names_the_synonym_rather_than_a_name_typo() {
    // The name is a typo of the term and the category is its synonym's
    // target. Typos rank last, so the synonym is the better match and the
    // explanation says so.
    let mut sheet = app("sheet", "Spreadsheat");
    sheet.categories = vec!["Spreadsheet".to_string()];
    let index = indexed(vec![sheet]);
    let results = index.search("spreadsheet", Disclosure::Advanced, 5);
    assert_eq!(
        results.main[0].why,
        [Why {
            term: "spreadsheet".into(),
            field: Field::Category,
            word: "Spreadsheet".into(),
            how: How::Synonym,
        }]
    );
}

#[test]
fn the_query_and_the_results_are_bounded() {
    let docs = (0..30)
        .map(|i| app(&format!("a{i:02}"), &format!("Alpha {i:02}")))
        .collect();
    let index = indexed(docs);
    let results = index.search("alpha", Disclosure::Basic, 5);
    assert_eq!(results.main.len(), 5);
    assert_eq!(results.matched, 30);
    assert_eq!(ids(&results.main), ["a00", "a01", "a02", "a03", "a04"]);
    assert!(index.search("alpha", Disclosure::Basic, 0).main.is_empty());

    // Terms past the eighth are ignored, text past the cap too.
    assert_eq!(
        index
            .search("al al al al al al al al nothing", Disclosure::Basic, 50)
            .matched,
        30
    );
    let long = format!("{} nothing", "al ".repeat(85));
    assert!(long.len() > SEARCH_QUERY_MAX);
    assert_eq!(index.search(&long, Disclosure::Basic, 50).matched, 30);
    // A cut inside a character keeps the text before it.
    let wide = format!("{}é nothing", "a".repeat(SEARCH_QUERY_MAX - 1));
    assert_eq!(index.search(&wide, Disclosure::Basic, 5).matched, 0);

    for empty in ["", "   ", "… -- !"] {
        assert_eq!(
            index.search(empty, Disclosure::Basic, 5),
            Results::default()
        );
    }
    assert_eq!(
        SearchIndex::build(Vec::new(), &lang("en")).search("alpha", Disclosure::Basic, 5),
        Results::default()
    );
}

#[test]
fn a_repeated_id_is_skipped_and_counted() {
    let index = indexed(vec![
        app("a", "First"),
        app("a", "Second"),
        app("b", "Third"),
    ]);
    assert_eq!(index.len(), 2);
    assert!(!index.is_empty());
    assert_eq!(index.skipped(), 1);
    assert_eq!(ids(&basic(&index, "first").main), ["a"]);
    assert!(basic(&index, "second").main.is_empty());
}

#[test]
fn localized_fields_are_read_in_the_index_language() {
    let mut calculator = app("calc", "");
    calculator.name = Localized::untranslated("Calculator".to_string())
        .with(Some(lang("fr")), "Calculatrice".to_string());
    let french = SearchIndex::build(vec![calculator.clone()], &lang("fr-CA"));
    let english = SearchIndex::build(vec![calculator], &lang("en"));
    assert_eq!(french.lang(), &lang("fr-CA"));
    assert_eq!(basic(&french, "calculatrice").main[0].tier, Tier::ExactName);
    assert!(basic(&french, "calculator").main.is_empty());
    assert_eq!(basic(&english, "calculator").main[0].tier, Tier::ExactName);

    // No name in any language: the package name stands for it, else the id.
    let mut nameless = app("nameless", "");
    nameless.name = Localized::new();
    nameless.packages = vec!["blob-tools".parse().unwrap()];
    let mut bare = app("bare", "");
    bare.name = Localized::new();
    let index = indexed(vec![nameless, bare]);
    assert_eq!(basic(&index, "blob-tools").main[0].tier, Tier::ExactName);
    assert_eq!(
        basic(&index, "org.example.bare").main[0].tier,
        Tier::ExactName
    );
}

#[test]
fn the_index_is_send_and_sync() {
    fn shared<T: Send + Sync>() {}
    shared::<SearchIndex>();
    shared::<Results>();
}

#[test]
fn a_component_and_a_pacman_entry_convert() {
    let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<components version="1.0">
<component type="desktop-application">
  <id>org.example.Writer</id>
  <name>Writer</name>
  <name xml:lang="fr">Rédacteur</name>
  <summary>Write letters</summary>
  <pkgname>writer-suite</pkgname>
  <categories><category>WordProcessor</category></categories>
  <keywords><keyword>letter</keyword></keywords>
</component>
<component type="font">
  <id>org.example.Font</id>
  <name>Example Sans</name>
</component>
</components>"#;
    let collection = appstream::parse(xml.as_bytes(), &IconOrigin::default()).unwrap();
    let writer = SearchDoc::from(&collection.components[0]);
    assert_eq!(writer.id, DocId::App("org.example.Writer".parse().unwrap()));
    assert_eq!(writer.kind, Kind::Application);
    assert_eq!(
        writer.packages,
        ["writer-suite".parse::<PackageName>().unwrap()]
    );
    assert_eq!(writer.categories, ["WordProcessor"]);
    assert!(!writer.installed && !writer.editorial);
    assert_eq!(
        SearchDoc::from(&collection.components[1]).kind,
        Kind::System
    );

    let entry = |origin: Origin, source: SourceId| CatalogEntry {
        name: "zlib".parse().unwrap(),
        source,
        version: "1:1.3.2-3".to_string(),
        summary: "Compression library".to_string(),
        app_id: None,
        origin,
    };
    let core: crate::ident::RepoName = "core".parse().unwrap();
    let synced = SearchDoc::from_pacman(
        &entry(Origin::Repo(core.clone()), SourceId::Pacman),
        Kind::System,
        true,
    )
    .unwrap();
    assert_eq!(
        synced.id,
        DocId::Package(PackageKey::Pacman {
            repo: Some(core),
            name: "zlib".parse().unwrap()
        })
    );
    assert_eq!(synced.name.get(&lang("fr")).unwrap(), "zlib");
    assert_eq!(
        synced.summary.get(&lang("fr")).unwrap(),
        "Compression library"
    );
    assert!(synced.installed);
    let local = SearchDoc::from_pacman(&entry(Origin::Local, SourceId::Pacman), Kind::System, true)
        .unwrap();
    assert!(matches!(
        local.id,
        DocId::Package(PackageKey::Pacman { repo: None, .. })
    ));
    assert_eq!(
        SearchDoc::from_pacman(
            &entry(Origin::Unknown, SourceId::Pacman),
            Kind::System,
            false
        ),
        None
    );
    assert_eq!(
        SearchDoc::from_pacman(&entry(Origin::None, SourceId::Flatpak), Kind::System, false),
        None
    );

    let index = SearchIndex::build([writer, synced], &lang("fr"));
    assert_eq!(basic(&index, "redacteur").main[0].tier, Tier::ExactName);
    assert_eq!(basic(&index, "writer-suite").main[0].tier, Tier::ExactName);
    assert_eq!(basic(&index, "suite").main[0].tier, Tier::AliasWord);
    assert_eq!(basic(&index, "letter").main[0].tier, Tier::KeywordWord);
    assert_eq!(ids(&basic(&index, "compression").more), ["zlib"]);
}

#[test]
fn the_synonym_table_is_well_formed() {
    let mut seen = HashSet::new();
    for entry in SYNONYMS {
        assert!(!entry.targets.is_empty(), "{:?}", entry.phrases);
        for phrase in entry.phrases {
            let terms = search_text::tokens(phrase);
            assert!((1..=MAX_TERMS).contains(&terms.len()), "{phrase}");
            assert!(seen.insert(terms), "{phrase} is in two entries or twice");
        }
        for target in entry.targets {
            match target {
                Target::Category(name) => assert!(!name.is_empty()),
                Target::AllCategories(names) => assert!(names.len() >= 2),
                Target::Keyword(word) => assert_eq!(search_text::tokens(word).len(), 1),
            }
        }
    }
    assert!((15..=25).contains(&SYNONYMS.len()), "keep the table short");
}
