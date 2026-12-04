//! The document as a whole: DTDs, entities, truncations, depth, the real
//! Arch data and generated input.

use std::fs;
use std::io::{self, Read};

use super::*;
use crate::catalog::budget::RetainedBudget;
use crate::catalog::Kind;
use crate::test_support::fixtures_dir;

// The recorded Arch data.

fn excerpt() -> Vec<u8> {
    fs::read(fixtures_dir().join("catalog/appstream/extra-kinds.xml.gz")).unwrap()
}

#[test]
fn the_arch_catalogs_read_whole() {
    let extra = arch("extra");
    assert_eq!(
        extra.origin.as_ref().unwrap().as_str(),
        "archlinux-arch-extra"
    );
    assert_eq!(extra.truncated, None);
    let ids: Vec<&str> = extra.components.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "org.mozilla.firefox",
            "org.videolan.vlc",
            "org.gimp.GIMP",
            "org.gnome.cantarell",
            "acme.desktop"
        ]
    );
    // `blobby` has no domain: the one component left out.
    assert_eq!(extra.skipped, [(SkipReason::BadId, 1)]);
    assert_eq!(extra.dropped, []);
    assert_eq!(
        extra.kinds(),
        [
            (ComponentKind::DesktopApplication, 4),
            (ComponentKind::Font, 1)
        ]
    );

    let multilib = arch("multilib");
    assert_eq!(multilib.components.len(), 1);
    assert_eq!(
        multilib.components[0].id.as_str(),
        "com.valvesoftware.Steam.desktop"
    );
    let core = arch("core");
    assert!(core.components.is_empty() && core.skipped.is_empty());
    assert_eq!(core.truncated, None);
}

#[test]
fn the_excerpt_holds_the_other_kinds() {
    let collection = read(&excerpt()).unwrap();
    assert_eq!(collection.truncated, None);
    assert_eq!(collection.skipped, []);
    assert_eq!(
        collection.kinds(),
        [
            (ComponentKind::ConsoleApplication, 2),
            (ComponentKind::Addon, 1),
            (ComponentKind::Runtime, 1),
            (ComponentKind::Generic, 1)
        ]
    );
    let cli = find(&collection, "org.freedesktop.appstream.cli");
    assert_eq!(cli.kind.catalog_kind(), Kind::Tool);
    // Its description has inline emphasis, and a French translation.
    let blocks = untranslated(&cli.description).blocks();
    assert!(blocks.iter().any(|block| matches!(
        block,
        RichBlock::Paragraph(spans) if spans.iter().any(|span| matches!(span, Inline::Emphasis(_)))
    )));
    assert_ne!(
        cli.description.get(&lang("fr")),
        cli.description.get(&lang("zxx"))
    );
    let nvtop = find(&collection, "io.github.syllo.nvtop");
    assert_eq!(nvtop.launchables[0].as_str(), "nvtop.desktop");
    let pcsc = find(&collection, "fr.apdu.pcsclite");
    assert_eq!(pcsc.kind, ComponentKind::Generic);
    assert_eq!(pcsc.kind.catalog_kind(), Kind::System);
}

// DTDs, entities and malformed documents refuse the document.

#[test]
fn a_doctype_refuses_the_document() {
    assert!(matches!(
        read(&hostile("doctype.xml")),
        Err(CollectionError::Doctype)
    ));
    let late = "<components><!DOCTYPE x></components>";
    assert!(matches!(
        read(late.as_bytes()),
        Err(CollectionError::Doctype)
    ));
}

#[test]
fn only_the_five_predefined_entities_and_character_references_are_read() {
    let (component, _) = only(&one(
        "<name>&lt;&gt;&amp;&apos;&quot; &#x2019;&#8217;</name>\
         <url type=\"homepage\">https://example.invalid/?a=1&amp;b=&#50;</url>",
    ));
    assert_eq!(untranslated(&component.name), "<>&'\" \u{2019}\u{2019}");
    assert_eq!(
        component.urls.homepage.as_ref().unwrap().as_str(),
        "https://example.invalid/?a=1&b=2"
    );
    for refused in [
        one("<name>&custom;</name>"),
        one("<icon type=\"stock\" width=\"&custom;\">x</icon>"),
    ] {
        assert!(
            matches!(read(refused.as_bytes()), Err(CollectionError::Entity)),
            "{refused}"
        );
    }
    for forbidden in ["&#0;", "&#x1;", "&#xFFFE;", "&#xD800;"] {
        let xml = one(&format!("<name>{forbidden}</name>"));
        assert!(
            matches!(read(xml.as_bytes()), Err(CollectionError::Malformed(_))),
            "{forbidden}"
        );
        let xml = one(&format!("<name xml:lang=\"{forbidden}\">x</name>"));
        assert!(
            matches!(read(xml.as_bytes()), Err(CollectionError::Malformed(_))),
            "{forbidden} in an attribute"
        );
    }
}

#[test]
fn malformed_xml_refuses_the_document() {
    for malformed in [
        "<components><component></components>",
        "<components></components><components></components>",
        "<components></components>trailing text",
        "<components><component a=\"1\" a=\"2\"/></components>",
        "<components><!x></components>",
        "<components>& </components>",
        "<components><!-- a -- b --></components>",
    ] {
        assert!(
            matches!(
                read(malformed.as_bytes()),
                Err(CollectionError::Malformed(_))
            ),
            "{malformed}: {:?}",
            read(malformed.as_bytes())
        );
    }
    for not_one in ["", "  \n", "<?xml version=\"1.0\"?>", "<feed></feed>"] {
        assert!(
            matches!(
                read(not_one.as_bytes()),
                Err(CollectionError::NotACollection(_))
            ),
            "{not_one:?}"
        );
    }
}

// The root.

#[test]
fn an_origin_that_is_not_one_plain_name_is_dropped() {
    let xml =
        "<components origin=\"../../home\"><component><id>a.b.c</id></component></components>";
    let collection = ok(xml);
    assert_eq!(collection.origin, None);
    assert_eq!(collection.dropped, [(DropReason::Origin, 1)]);
    assert_eq!(collection.components.len(), 1);
}

// Truncations.

#[test]
fn a_truncated_component_is_left_out_and_counted() {
    let collection = read(&hostile("truncated.xml")).unwrap();
    assert_eq!(collection.components.len(), 1);
    assert_eq!(
        collection.components[0].id.as_str(),
        "org.hyprnux.fixture.Good"
    );
    assert_eq!(collection.skipped, [(SkipReason::Truncated, 1)]);
    assert_eq!(collection.truncated, Some(Truncation::EndOfInput));
}

#[test]
fn input_that_stops_between_components_is_truncated_too() {
    let xml = doc("<component><id>org.hyprnux.fixture.A</id></component>\n");
    let cut = xml.strip_suffix("</components>\n").unwrap();
    let collection = ok(cut);
    assert_eq!(collection.components.len(), 1);
    assert_eq!(collection.skipped, []);
    assert_eq!(collection.truncated, Some(Truncation::EndOfInput));
}

#[test]
fn reading_stops_at_the_component_cap() {
    let item = "<component><id>a.b.c</id></component>";
    let collection = ok(&doc(&many(item, MAX_COMPONENTS + 1)));
    assert_eq!(collection.components.len(), MAX_COMPONENTS);
    assert_eq!(collection.truncated, Some(Truncation::Components));
}

/// A collection that never ends: one component, then empty elements and
/// runs of spaces (no token is long), generated as it is read.
struct Endless {
    head: &'static [u8],
    /// Where the next read starts in [`ENDLESS_TAIL`].
    at: usize,
}

const ENDLESS_TAIL: &[u8] = &{
    let mut tail = [b' '; 4096];
    tail[0] = b'<';
    tail[1] = b'x';
    tail[2] = b'/';
    tail[3] = b'>';
    tail
};

impl Read for Endless {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.head.is_empty() {
            return self.head.read(buf);
        }
        let n = buf.len().min(ENDLESS_TAIL.len() - self.at);
        buf[..n].copy_from_slice(&ENDLESS_TAIL[self.at..self.at + n]);
        self.at = (self.at + n) % ENDLESS_TAIL.len();
        Ok(n)
    }
}

#[test]
fn reading_stops_at_the_decompressed_size_cap() {
    let endless = Endless {
        head: b"<components><component><id>a.b.c</id></component>",
        at: 0,
    };
    let collection = parse(endless, &Origin::default()).unwrap();
    assert_eq!(collection.truncated, Some(Truncation::Size));
    assert_eq!(collection.components.len(), 1);
}

// No panic, whatever the input.

/// Reads `bytes` and checks the result is bounded by `full`, the complete
/// document's.
fn read_bounded(bytes: &[u8], full: &Collection) -> Result<Collection, CollectionError> {
    let result = read(bytes);
    if let Ok(collection) = &result {
        let skipped: usize = collection.skipped.iter().map(|(_, count)| count).sum();
        let total = full.components.len() + full.skipped.iter().map(|(_, n)| n).sum::<usize>();
        assert!(collection.components.len() + skipped <= total);
    }
    result
}

#[test]
fn every_cut_of_a_document_is_read_or_refused_cleanly() {
    let tricky = fs::read(fixtures_dir().join("catalog/handmade/tricky.xml")).unwrap();
    let full = read(&tricky).unwrap();
    // Where the root's start tag ends: before it, no collection.
    let start = tricky
        .windows(11)
        .position(|w| w == b"<components")
        .unwrap();
    let root = start + tricky[start..].iter().position(|&b| b == b'>').unwrap();
    let close = tricky
        .windows(13)
        .position(|w| w == b"</components>")
        .unwrap();
    for cut in 0..tricky.len() {
        match read_bounded(&tricky[..cut], &full) {
            Ok(collection) => {
                assert!(cut > root, "{cut}");
                let whole = cut >= close + b"</components>".len();
                let truncated = (!whole).then_some(Truncation::EndOfInput);
                assert_eq!(collection.truncated, truncated, "{cut}");
            }
            Err(CollectionError::NotACollection(_)) => assert!(cut <= root, "{cut}"),
            Err(err) => panic!("cut at {cut}: {err}"),
        }
    }
}

#[test]
fn cuts_and_flipped_bytes_of_real_data_never_panic() {
    let gzipped = excerpt();
    let mut plain = Vec::new();
    flate2::read::MultiGzDecoder::new(gzipped.as_slice())
        .read_to_end(&mut plain)
        .unwrap();
    let full = read(&plain).unwrap();
    // A sample of cuts, of the XML and of the gzip stream.
    for cut in (0..plain.len()).step_by(97) {
        let collection = read_bounded(&plain[..cut], &full);
        assert!(
            matches!(collection, Ok(_) | Err(CollectionError::NotACollection(_))),
            "cut at {cut}: {collection:?}"
        );
    }
    for cut in (0..gzipped.len()).step_by(31) {
        let _ = read_bounded(&gzipped[..cut], &full);
    }
    // Flipped bytes, from a fixed seed: anything but a panic.
    let mut seed: u64 = 0x5eed;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };
    for _ in 0..400 {
        let mut bytes = plain.clone();
        for _ in 0..1 + next() % 4 {
            let at = next() % bytes.len();
            let noise = b"<>/&;\"'=! \x00\xff";
            bytes[at] = noise[next() % noise.len()];
        }
        let _ = read_bounded(&bytes, &full);
    }
}

#[test]
fn the_first_homepage_and_vcs_browser_are_kept() {
    let (component, _) = only(&one("<name>N</name>\
         <url type=\"vcs-browser\">https://github.com/o/r</url>\
         <url type=\"vcs-browser\">https://gitlab.com/o/r</url>\
         <url type=\"homepage\">https://example.org/</url>\
         <url type=\"faq\">https://example.org/faq</url>"));
    assert_eq!(
        component.urls.vcs_browser.as_ref().unwrap().as_str(),
        "https://github.com/o/r"
    );
    assert_eq!(
        component.urls.homepage.as_ref().unwrap().as_str(),
        "https://example.org/"
    );
}

// The retained-bytes budget. The documents below are written by
// hand; the figures asserted are relations (each component costs the same, a
// field costs at least its text), never absolute byte counts, which depend on
// the platform's type sizes.

/// `count` components, each with a numbered id, a name in two languages and a
/// summary: the numbers have a fixed width, so every component has the same
/// size and costs the same.
fn numbered_items(count: usize) -> String {
    (0..count)
        .map(|n| {
            format!(
                "<component type=\"desktop-application\">\
                 <id>org.hyprnux.fixture.App{n:04}</id>\
                 <name>Fixture {n:04}</name><name xml:lang=\"fr\">Essai {n:04}</name>\
                 <summary>A fixture application</summary></component>\n"
            )
        })
        .collect()
}

fn numbered(count: usize) -> String {
    doc(&numbered_items(count))
}

/// Reads `xml` with `budget`.
fn read_with(xml: &str, budget: &mut RetainedBudget) -> Collection {
    parse_budgeted(xml.as_bytes(), &Origin::default(), budget).unwrap()
}

/// What `xml` retains, read with a budget nothing exceeds.
fn retained(xml: &str) -> usize {
    let mut budget = RetainedBudget::unlimited();
    read_with(xml, &mut budget);
    budget.used()
}

fn assert_same(a: &Collection, b: &Collection) {
    assert_eq!(a.origin, b.origin);
    assert_eq!(a.tree, b.tree);
    assert_eq!(a.components, b.components);
    assert_eq!(a.skipped, b.skipped);
    assert_eq!(a.dropped, b.dropped);
    assert_eq!(a.truncated, b.truncated);
}

fn ids(collection: &Collection) -> Vec<&str> {
    collection
        .components
        .iter()
        .map(|component| component.id.as_str())
        .collect()
}

#[test]
fn a_budget_of_ten_components_keeps_ten_of_a_thousand() {
    let each = retained(&numbered(1));
    assert!(each > 0);
    let mut budget = RetainedBudget::new(10 * each);
    let collection = read_with(&numbered(1000), &mut budget);
    assert_eq!(collection.components.len(), 10);
    assert_eq!(collection.truncated, Some(Truncation::Budget));
    // The first ten, in order, and nothing counted for the others.
    let kept = ids(&collection);
    assert_eq!(kept[0], "org.hyprnux.fixture.App0000");
    assert_eq!(kept[9], "org.hyprnux.fixture.App0009");
    assert_eq!(collection.skipped, []);
    assert_eq!(collection.dropped, []);
    assert_eq!((budget.used(), budget.left()), (10 * each, 0));
}

#[test]
fn a_component_that_does_not_fit_by_one_byte_is_left_out() {
    let each = retained(&numbered(1));
    let mut budget = RetainedBudget::new(each - 1);
    let collection = read_with(&numbered(3), &mut budget);
    assert!(collection.components.is_empty());
    assert_eq!(collection.truncated, Some(Truncation::Budget));
    assert_eq!((budget.used(), budget.left()), (0, each - 1));

    // One byte more and it is kept: the count is the component's whole cost.
    let mut budget = RetainedBudget::new(each);
    let collection = read_with(&numbered(3), &mut budget);
    assert_eq!(collection.components.len(), 1);
    assert_eq!(collection.truncated, Some(Truncation::Budget));
    assert_eq!((budget.used(), budget.left()), (each, 0));
}

#[test]
fn a_budget_that_fits_everything_changes_nothing() {
    let xml = numbered(50);
    let whole = parse(xml.as_bytes(), &Origin::default()).unwrap();
    assert_eq!(whole.truncated, None);

    let mut unlimited = RetainedBudget::unlimited();
    assert_same(&whole, &read_with(&xml, &mut unlimited));
    assert_eq!(unlimited.used(), 50 * retained(&numbered(1)));

    // Exactly the bytes it takes: it fits, and leaves nothing.
    let mut exact = RetainedBudget::new(unlimited.used());
    assert_same(&whole, &read_with(&xml, &mut exact));
    assert_eq!(exact.left(), 0);
}

#[test]
fn an_unlimited_budget_reads_the_real_data_as_parse_does() {
    let gzipped = excerpt();
    let whole = parse(gzipped.as_slice(), &Origin::default()).unwrap();
    let mut budget = RetainedBudget::unlimited();
    let budgeted = parse_budgeted(gzipped.as_slice(), &Origin::default(), &mut budget).unwrap();
    assert_same(&whole, &budgeted);
    assert!(!whole.components.is_empty());
    assert!(budget.used() > 0);

    // A budget of what it took is the same read, and one byte less is not.
    let mut exact = RetainedBudget::new(budget.used());
    let again = parse_budgeted(gzipped.as_slice(), &Origin::default(), &mut exact).unwrap();
    assert_same(&whole, &again);
    let mut short = RetainedBudget::new(budget.used() - 1);
    let cut = parse_budgeted(gzipped.as_slice(), &Origin::default(), &mut short).unwrap();
    assert_eq!(cut.truncated, Some(Truncation::Budget));
    assert_eq!(cut.components.len(), whole.components.len() - 1);
}

#[test]
fn components_that_are_skipped_cost_nothing() {
    let each = retained(&numbered(1));
    // `blobby` has no domain, the next has no id, the last is a merge.
    let xml = doc(&format!(
        "<component><id>blobby</id><name>Blobby</name></component>\n\
         <component><name>No id</name></component>\n\
         <component merge=\"append\"><id>org.hyprnux.fixture.Merge</id></component>\n{}",
        numbered_items(1)
    ));
    let mut budget = RetainedBudget::new(each);
    let collection = read_with(&xml, &mut budget);
    assert_eq!(collection.components.len(), 1);
    assert_eq!(collection.truncated, None);
    assert_eq!(collection.skipped.len(), 3);
    assert_eq!(budget.used(), each);
}

#[test]
fn one_budget_is_shared_by_the_collections_read_with_it() {
    let each = retained(&numbered(1));
    let mut budget = RetainedBudget::new(15 * each);
    let first = read_with(&numbered(10), &mut budget);
    assert_eq!(first.components.len(), 10);
    assert_eq!(first.truncated, None);
    assert_eq!(budget.used(), 10 * each);
    // The second finds 5 components' worth left.
    let second = read_with(&numbered(10), &mut budget);
    assert_eq!(second.components.len(), 5);
    assert_eq!(second.truncated, Some(Truncation::Budget));
    assert_eq!((budget.used(), budget.left()), (15 * each, 0));
    // And a third finds nothing.
    let third = read_with(&numbered(1), &mut budget);
    assert!(third.components.is_empty());
    assert_eq!(third.truncated, Some(Truncation::Budget));
}

#[test]
fn a_small_document_that_retains_far_more_than_its_size_is_cut() {
    // 2000 bare components: a few dozen bytes of XML each, but each keeps
    // the whole of a component's fixed footprint. Read as XML or gzip'd, the
    // input's own size does not bound what is retained.
    let xml = doc(&many("<component><id>a.b.c</id></component>", 2000));
    let all = retained(&xml);
    assert!(all > 4 * xml.len(), "{all} bytes from {} of XML", xml.len());

    // A budget as large as the input itself is gone within the first few
    // components' worth, long before the document's end.
    let mut budget = RetainedBudget::new(xml.len());
    let collection = read_with(&xml, &mut budget);
    assert_eq!(collection.truncated, Some(Truncation::Budget));
    assert!(collection.components.len() * std::mem::size_of::<Component>() <= xml.len());
    assert!(collection.components.len() < 2000 / 4);
    assert!(budget.used() <= xml.len());
}

#[test]
fn reading_stops_at_the_budget() {
    // After the one component that fits, the second does not and the rest
    // of the document is never read: a well-formedness error past it is not
    // met, where an unbounded read of the same bytes meets it.
    let each = retained(&numbered(1));
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<components version=\"1.0\">\n\
         {}</wrong></components>\n",
        numbered_items(3)
    );
    assert!(matches!(
        read(xml.as_bytes()),
        Err(CollectionError::Malformed(_))
    ));
    let mut budget = RetainedBudget::new(each);
    let collection = read_with(&xml, &mut budget);
    assert_eq!(collection.components.len(), 1);
    assert_eq!(collection.truncated, Some(Truncation::Budget));
}

#[test]
fn every_field_a_component_keeps_is_counted() {
    let base = retained(&one(""));
    assert!(base > 0);
    // Each field holds 40 bytes of text that the count must cover; each case
    // fails if its field is left out of the count.
    let pad = "a".repeat(40);
    let cases = [
        ("name", format!("<name>{pad}</name>")),
        ("summary", format!("<summary>{pad}</summary>")),
        (
            "developer",
            format!("<developer><name>{pad}</name></developer>"),
        ),
        (
            "developer_name",
            format!("<developer_name>{pad}</developer_name>"),
        ),
        (
            "description",
            format!("<description><p>{pad}</p></description>"),
        ),
        (
            "description list",
            format!("<description><ul><li>{pad}</li></ul></description>"),
        ),
        (
            "keywords",
            format!("<keywords><keyword>{pad}</keyword></keywords>"),
        ),
        (
            "categories",
            format!("<categories><category>{pad}</category></categories>"),
        ),
        (
            "license",
            format!("<project_license>{pad}</project_license>"),
        ),
        ("package", format!("<pkgname>{pad}</pkgname>")),
        (
            "bundle",
            format!("<bundle type=\"flatpak\">app/org.hyprnux.{pad}/x86_64/stable</bundle>"),
        ),
        ("stock icon", format!("<icon type=\"stock\">{pad}</icon>")),
        (
            "cached icon",
            format!("<icon type=\"cached\" width=\"64\" height=\"64\">{pad}.png</icon>"),
        ),
        (
            "remote icon",
            format!("<icon type=\"remote\">https://e.invalid/{pad}.png</icon>"),
        ),
        (
            "launchable",
            format!("<launchable type=\"desktop-id\">{pad}.desktop</launchable>"),
        ),
        (
            "homepage",
            format!("<url type=\"homepage\">https://e.invalid/{pad}</url>"),
        ),
        (
            "vcs-browser",
            format!("<url type=\"vcs-browser\">https://e.invalid/{pad}</url>"),
        ),
        (
            "screenshot caption",
            format!("<screenshots><screenshot><caption>{pad}</caption></screenshot></screenshots>"),
        ),
        (
            "screenshot image",
            format!(
                "<screenshots><screenshot>\
                 <image type=\"source\">https://e.invalid/{pad}.png</image>\
                 </screenshot></screenshots>"
            ),
        ),
        (
            "content rating",
            format!(
                "<content_rating type=\"oars-1.1\">\
                 <content_attribute id=\"violence-cartoon\">{pad}</content_attribute>\
                 </content_rating>"
            ),
        ),
    ];
    for (label, body) in cases {
        let xml = one(&body);
        // The component is kept: the field is read, not skipped.
        let (component, _) = only(&xml);
        assert_eq!(component.id.as_str(), "org.hyprnux.fixture.Test", "{label}");
        let with = retained(&xml);
        assert!(with >= base + pad.len(), "{label}: {with} against {base}");
    }
}

/// 100 two-letter languages, `aa` to `dw`.
fn a_hundred_languages() -> Vec<String> {
    (0..100u8)
        .map(|n| format!("{}{}", char::from(b'a' + n / 26), char::from(b'a' + n % 26)))
        .collect()
}

#[test]
fn each_translation_is_counted() {
    // A 40-byte name in each of 100 languages: the translations are most of
    // what a real component keeps.
    let pad = "a".repeat(40);
    let base = retained(&one(""));
    let names: String = a_hundred_languages()
        .iter()
        .map(|tag| format!("<name xml:lang=\"{tag}\">{pad}</name>"))
        .collect();
    assert!(retained(&one(&names)) >= base + 100 * pad.len());
    // The description is translated as a whole, and counted the same way.
    let texts: String = a_hundred_languages()
        .iter()
        .map(|tag| format!("<description xml:lang=\"{tag}\"><p>{pad}</p></description>"))
        .collect();
    assert!(retained(&one(&texts)) >= base + 100 * pad.len());
}

#[test]
fn a_component_over_a_bound_takes_nothing_from_the_budget() {
    // A second `<id>` skips the component: it is counted as skipped and
    // costs no bytes, though it was read whole.
    let xml = one("<id>org.hyprnux.fixture.Second</id><name>Never kept</name>");
    let mut budget = RetainedBudget::new(usize::MAX);
    let collection = read_with(&xml, &mut budget);
    assert!(collection.components.is_empty());
    assert_eq!(collection.skipped, [(SkipReason::Structure, 1)]);
    assert_eq!(budget.used(), 0);
}

// A budget that names a language counts only the
// translations the store keeps in it, as the read drops the others.

/// Reads `xml` in `tag` with a budget nothing exceeds: the collection, and
/// the bytes it took.
fn read_in(xml: &str, tag: &str) -> (Collection, usize) {
    let mut budget = RetainedBudget::unlimited();
    budget.keep_language(&lang(tag));
    let collection = read_with(xml, &mut budget);
    (collection, budget.used())
}

/// `<name>` in each of `tags`, 40 bytes each.
fn names_in(tags: &[String]) -> String {
    let pad = "a".repeat(40);
    tags.iter()
        .map(|tag| format!("<name xml:lang=\"{tag}\">{pad}</name>"))
        .collect()
}

#[test]
fn a_budget_with_a_language_counts_only_the_translations_it_keeps() {
    let pad = "a".repeat(40);
    let kept = format!(
        "<name>{pad}</name><name xml:lang=\"fr\">{pad}f</name>\
         <name xml:lang=\"fr-CA\">{pad}c</name><name xml:lang=\"en\">{pad}e</name>"
    );
    // Fifty other languages the person's would never show.
    let fifty = names_in(&a_hundred_languages()[..50]);
    let heavy = one(&format!("{fifty}{kept}"));
    let light = one(&kept);

    let (collection, counted) = read_in(&heavy, "fr-CA");
    let (_, light_counted) = read_in(&light, "fr-CA");
    // What stays is what was counted: the fifty cost nothing.
    assert_eq!(counted, light_counted);
    // Without the language the same read counts every one of them.
    let everything = retained(&heavy);
    assert!(
        everything >= counted + 50 * pad.len(),
        "{everything} against {counted}"
    );
    // And what is kept is what the store shows in that language.
    let name = &collection.components[0].name;
    assert_eq!(name.get(&lang("fr-CA")).unwrap(), &format!("{pad}c"));
    assert_eq!(name.get(&lang("fr")).unwrap(), &format!("{pad}f"));
    assert_eq!(name.get(&lang("aa")).unwrap(), &pad);
}

#[test]
fn a_budget_of_a_language_is_not_spent_on_the_ones_that_are_dropped() {
    // A budget that holds the kept text and not the rest: the component fits
    // when the language is named, and is left out when it is not.
    let pad = "a".repeat(40);
    let kept = format!("<name>{pad}</name><name xml:lang=\"fr\">{pad}</name>");
    let heavy = one(&format!("{}{kept}", names_in(&a_hundred_languages()[..50])));
    let (_, light) = read_in(&one(&kept), "fr");

    let mut budget = RetainedBudget::new(light);
    budget.keep_language(&lang("fr"));
    let collection = read_with(&heavy, &mut budget);
    assert_eq!(ids(&collection), ["org.hyprnux.fixture.Test"]);
    assert_eq!(budget.used(), light);

    let mut other = RetainedBudget::new(light);
    let collection = read_with(&heavy, &mut other);
    assert!(collection.components.is_empty());
    assert_eq!(collection.truncated, Some(Truncation::Budget));
}

/// A component with every localized field in many languages, an invalid tag
/// and a `developer` whose only name is in a language that is not kept.
fn translated_everywhere() -> String {
    let langs: Vec<String> = ["aa", "de", "fr", "fr-CA", "pt-BR", "pt", "en", "ja"]
        .iter()
        .map(|tag| (*tag).to_string())
        .collect();
    let mut body = String::new();
    for tag in &langs {
        body.push_str(&format!(
            "<name xml:lang=\"{tag}\">Name {tag}</name>\
             <summary xml:lang=\"{tag}\">Summary {tag}</summary>\
             <developer_name xml:lang=\"{tag}\">Developer {tag}</developer_name>\
             <description xml:lang=\"{tag}\"><p>Text {tag}</p></description>\
             <keywords xml:lang=\"{tag}\"><keyword>key {tag}</keyword></keywords>\
             <screenshots><screenshot><caption xml:lang=\"{tag}\">Shot {tag}</caption>\
             </screenshot></screenshots>"
        ));
    }
    body.push_str(
        "<name>Name</name><summary>Summary</summary>\
         <name xml:lang=\"not a tag!\">Bad</name>\
         <keywords><keyword>plain</keyword></keywords>",
    );
    one(&body)
}

#[test]
fn a_read_in_a_language_is_the_read_then_retain_language() {
    for xml in [
        translated_everywhere(),
        // A `developer` the language keeps nothing of: the document says
        // which field is read, so `developer_name` does not stand in.
        one(
            "<developer><name xml:lang=\"de\">German developer</name></developer>\
             <developer_name>Fallback</developer_name><name>Name</name>",
        ),
        one("<developer_name>Only this</developer_name><name>Name</name>"),
    ] {
        for tag in ["fr", "fr-CA", "pt-BR", "en", "zxx", "ja"] {
            let mut whole = ok(&xml);
            for component in &mut whole.components {
                component.retain_language(&lang(tag));
            }
            let (cut, _) = read_in(&xml, tag);
            assert_eq!(cut.components, whole.components, "{tag}");
            assert_eq!(cut.skipped, whole.skipped, "{tag}");
            assert_eq!(cut.dropped, whole.dropped, "{tag}");
            assert_eq!(cut.truncated, whole.truncated, "{tag}");
        }
    }
}

#[test]
fn a_budget_with_a_language_counts_the_captions_it_keeps_only() {
    let pad = "a".repeat(40);
    let captions = |tags: &[String]| -> String {
        let all: String = tags
            .iter()
            .map(|tag| format!("<caption xml:lang=\"{tag}\">{pad}</caption>"))
            .collect();
        format!("<screenshots><screenshot>{all}</screenshot></screenshots>")
    };
    let mut many = a_hundred_languages()[..50].to_vec();
    many.push("fr".to_string());
    let (collection, counted) = read_in(&one(&captions(&many)), "fr");
    let (_, light) = read_in(&one(&captions(&["fr".to_string()])), "fr");
    assert_eq!(counted, light);
    assert!(retained(&one(&captions(&many))) >= counted + 50 * pad.len());
    // The caption in `fr` is there, the others are not.
    let caption = &collection.components[0].screenshots[0].caption;
    assert_eq!(caption.get(&lang("fr")), Some(&pad));
    assert_eq!(caption.get(&lang("aa")), None);
}
