//! One component at a time: what is left out or dropped, each bound, the
//! locale fallback and Firefox field by field.

use super::*;
use crate::catalog::{Block, Kind};

// The recorded Arch data.

#[test]
fn firefox_reads_with_every_field() {
    let extra = arch("extra");
    let firefox = find(&extra, "org.mozilla.firefox");
    assert_eq!(firefox.kind, ComponentKind::DesktopApplication);
    assert_eq!(firefox.kind.catalog_kind(), Kind::Application);
    assert_eq!(firefox.packages, ["firefox".parse().unwrap()]);
    assert!(firefox.bundles.is_empty());
    assert_eq!(untranslated(&firefox.name), "Firefox");
    assert_eq!(
        untranslated(&firefox.summary),
        "Fast, Private & Safe Web Browser"
    );
    assert_eq!(untranslated(&firefox.developer), "Mozilla");
    assert_eq!(firefox.license.as_deref(), Some("MPL-2.0"));
    assert_eq!(firefox.categories, ["Network", "WebBrowser"]);
    assert_eq!(
        firefox.launchables,
        [DesktopId::new("firefox.desktop").unwrap()]
    );
    let urls = &firefox.urls;
    assert_eq!(
        urls.homepage.as_ref().unwrap().as_str(),
        "https://www.firefox.com/"
    );
    assert_eq!(
        urls.bugtracker.as_ref().unwrap().as_str(),
        "https://bugzilla.mozilla.org/"
    );
    assert_eq!(
        urls.help.as_ref().unwrap().as_str(),
        "https://support.mozilla.org/"
    );
    assert_eq!(
        urls.donation.as_ref().unwrap().as_str(),
        "https://donate.mozilla.org/"
    );
    assert_eq!(
        firefox.keywords.get(&lang("fr")).unwrap(),
        &["Internet", "WWW", "Navigateur", "Web", "Explorer"]
    );
    assert_eq!(
        untranslated(&firefox.keywords),
        &["mozilla", "internet", "web"]
    );
    assert_eq!(
        firefox.content_rating,
        Some(ContentRating {
            kind: Some("oars-1.1".into()),
            attributes: Vec::new()
        })
    );

    // Three cached sizes, then the theme name.
    let cached: Vec<String> = firefox
        .icons
        .iter()
        .filter_map(|icon| match icon {
            Icon::Cached(cached) => Some(cached.relative_path()),
            _ => None,
        })
        .collect();
    assert_eq!(
        cached,
        [
            "48x48/firefox_firefox.jxl",
            "64x64/firefox_firefox.jxl",
            "128x128/firefox_firefox.jxl"
        ]
    );
    let Icon::Stock(stock) = &firefox.icons[3] else {
        panic!("{:?}", firefox.icons);
    };
    assert_eq!(stock.as_str(), "firefox");
    assert_eq!(
        firefox.icons[3],
        Icon::Stock(IconName::new("firefox").unwrap())
    );

    // Three screenshots, the default first, one source image each.
    assert_eq!(firefox.screenshots.len(), 3);
    assert!(firefox.screenshots[0].default && !firefox.screenshots[1].default);
    assert_eq!(
        untranslated(&firefox.screenshots[0].caption),
        "The \u{201c}New Tab\u{201d} page"
    );
    let image = &firefox.screenshots[0].images[0];
    assert_eq!(image.kind, ImageKind::Source);
    assert!(image.url.as_str().ends_with("/screenshots/image1.png"));

    // The description, its lines joined, as the catalog's Listing has it.
    let listing = firefox.listing();
    assert_eq!(listing.component.as_ref(), Some(&firefox.id));
    let [Block::Paragraph(paragraph)] = untranslated(&listing.description).as_slice() else {
        panic!("{:?}", listing.description);
    };
    assert!(paragraph.starts_with("When it comes to your life online, you have a choice: accept"));
    assert!(paragraph.contains("put your privacy first. When you choose Firefox"));
    assert!(paragraph.ends_with("customizable and private."));
    assert_eq!(listing.keywords, firefox.keywords);
}

// Locales.

#[test]
fn a_field_falls_back_from_fr_to_the_untranslated_value_then_en() {
    let (component, _) = only(&one("<name>Untranslated</name>\
         <name xml:lang=\"en\">English</name>\
         <name xml:lang=\"fr\">Français</name>\
         <name xml:lang=\"fr_CA\">Québécois</name>\
         <summary xml:lang=\"en\">Only English</summary>\
         <summary xml:lang=\"fr\">Français seulement</summary>"));
    let name = &component.name;
    assert_eq!(name.get(&lang("fr")).unwrap(), "Français");
    assert_eq!(name.get(&lang("fr-CA")).unwrap(), "Québécois");
    // fr-BE has no value of its own: its parent fr.
    assert_eq!(name.get(&lang("fr-BE")).unwrap(), "Français");
    // No German: the untranslated value comes before en.
    assert_eq!(name.get(&lang("de")).unwrap(), "Untranslated");
    // No untranslated value: en.
    let summary = &component.summary;
    assert_eq!(summary.get(&lang("fr")).unwrap(), "Français seulement");
    assert_eq!(summary.get(&lang("de")).unwrap(), "Only English");
}

#[test]
fn refused_language_tags_are_dropped_and_counted() {
    let (component, collection) = only(std::str::from_utf8(&hostile("bad-lang.xml")).unwrap());
    assert_eq!(component.name.get(&lang("fr")).unwrap(), "Mauvaise langue");
    assert_eq!(component.name.get(&lang("de")).unwrap(), "Bad Lang");
    assert_eq!(
        component.summary.get(&lang("sr")).unwrap(),
        "Bad language tags"
    );
    // `../../etc`, `x-test`, `sr@latin` and an empty tag.
    assert_eq!(collection.dropped, [(DropReason::Language, 4)]);
}

#[test]
fn a_second_value_for_one_language_keeps_the_first() {
    let (component, collection) = only(&one(
        "<name>One</name><name>Two</name><name xml:lang=\"fr\">Un</name>",
    ));
    assert_eq!(untranslated(&component.name), "One");
    assert_eq!(collection.dropped(DropReason::Language), 1);
}

/// A bidi control, a zero-width character and a C1 control, written or as
/// a character reference, are taken out of the text a page shows; the
/// spaces between the words stay one each.
#[test]
fn invisible_characters_are_taken_out_of_the_shown_text() {
    let (component, _) = only(&one("<name>Fire\u{202e}fox \u{200b} Web\u{9b}</name>\
         <summary>&#x202E;Fast&#x200B; &#x9B;browser</summary>\
         <description><p>A\u{2066}b \u{feff} c\u{85}d</p></description>"));
    assert_eq!(untranslated(&component.name), "Firefox Web");
    assert_eq!(untranslated(&component.summary), "Fast browser");
    assert_eq!(
        untranslated(&component.description).blocks(),
        [RichBlock::Paragraph(vec![Inline::Text("Ab cd".into())])]
    );
}

// Components left out, one at a time.

#[test]
fn a_component_without_an_id_is_left_out_and_counted() {
    let collection = read(&hostile("no-id.xml")).unwrap();
    assert_eq!(collection.components.len(), 1);
    assert_eq!(collection.skipped, [(SkipReason::MissingId, 2)]);
}

#[test]
fn a_bad_structure_leaves_the_component_out() {
    assert_eq!(
        skip_reason(&one("<id>org.hyprnux.fixture.Second</id>")),
        SkipReason::Structure
    );
    assert_eq!(
        skip_reason(&one("<name>Bold <b>name</b></name>")),
        SkipReason::Structure
    );
    let merge = doc("<component merge=\"append\"><id>org.hyprnux.fixture.M</id></component>");
    assert_eq!(skip_reason(&merge), SkipReason::Merge);
    let legacy = doc("<component><id>hyprnux-fixture-legacy</id></component>");
    assert_eq!(skip_reason(&legacy), SkipReason::BadId);
}

#[test]
fn ids_elsewhere_in_a_component_are_not_its_own() {
    let (component, _) = only(&one(
        "<provides><id>org.hyprnux.fixture.Old</id></provides>\
         <releases><release><description><p>Notes</p></description></release></releases>",
    ));
    assert_eq!(component.id.as_str(), "org.hyprnux.fixture.Test");
    assert!(component.description.is_empty());
}

#[test]
fn bad_values_of_a_kept_component_are_dropped_and_counted() {
    let (component, collection) = only(&one(
        "<pkgname>Not A Package</pkgname><pkgname>good</pkgname>\
         <bundle type=\"snap\">firefox</bundle>\
         <bundle type=\"flatpak\">not a ref</bundle>\
         <bundle type=\"flatpak\">app/org.hyprnux.fixture.Test/x86_64/stable</bundle>\
         <launchable type=\"desktop-id\">../escape.desktop</launchable>\
         <launchable type=\"service\">ignored.service</launchable>",
    ));
    assert_eq!(component.packages, ["good".parse().unwrap()]);
    assert_eq!(component.bundles.len(), 1);
    assert!(component.launchables.is_empty());
    assert_eq!(
        collection.dropped,
        [
            (DropReason::PackageName, 1),
            (DropReason::Bundle, 2),
            (DropReason::DesktopId, 1)
        ]
    );
}

/// `<provides><id>` as Flathub's link reads them: only when
/// the origin asks, ids only, each an app id.
fn with_provides(body: &str) -> Collection {
    parse(one(body).as_bytes(), &Origin::default().with_provides()).unwrap()
}

#[test]
fn provided_ids_are_read_only_when_the_origin_asks() {
    let body = "<provides><id>org.hyprnux.fixture.Old</id>\
                <id>old.desktop</id><mediatype>text/plain</mediatype>\
                <binary>old</binary></provides>";
    let (component, _) = only(&one(body));
    assert!(component.provides.is_empty());
    let mut collection = with_provides(body);
    let component = collection.components.remove(0);
    assert_eq!(component.id.as_str(), "org.hyprnux.fixture.Test");
    assert_eq!(
        component.provides,
        [
            "org.hyprnux.fixture.Old".parse().unwrap(),
            "old.desktop".parse().unwrap()
        ]
    );
    assert_eq!(collection.dropped, []);
}

#[test]
fn a_provided_id_that_is_no_app_id_is_dropped_and_counted() {
    let mut collection =
        with_provides("<provides><id>../escape</id><id>org.hyprnux.fixture.Old</id></provides>");
    assert_eq!(collection.components.remove(0).provides.len(), 1);
    assert_eq!(collection.dropped, [(DropReason::Provided, 1)]);
    let long = format!("<provides><id>org.{}</id></provides>", "a".repeat(300));
    let mut collection = with_provides(&long);
    assert!(collection.components.remove(0).provides.is_empty());
    assert_eq!(collection.dropped, [(DropReason::Provided, 1)]);
}

#[test]
fn provided_ids_past_their_bound_leave_the_component_out() {
    let ids = |count: usize| {
        let ids: String = (0..count)
            .map(|at| format!("<id>org.hyprnux.fixture.Old{at}</id>"))
            .collect();
        format!("<provides>{ids}</provides>")
    };
    let mut collection = with_provides(&ids(MAX_PROVIDES));
    assert_eq!(collection.components.remove(0).provides.len(), MAX_PROVIDES);
    let collection = with_provides(&ids(MAX_PROVIDES + 1));
    assert!(collection.components.is_empty());
    assert_eq!(collection.skipped, [(SkipReason::Items, 1)]);
}

// Every bound.

#[test]
fn nesting_past_the_depth_bounds() {
    let collection = read(&hostile("deep.xml")).unwrap();
    assert_eq!(collection.components.len(), 1);
    assert_eq!(collection.skipped, [(SkipReason::Depth, 1)]);
    // `<components>` is 1, `<component>` 2: MAX_COMPONENT_DEPTH itself is kept.
    let nested = |depth: usize| {
        one(&format!(
            "{}{}",
            "<x>".repeat(depth - 2),
            "</x>".repeat(depth - 2)
        ))
    };
    assert_eq!(only(&nested(MAX_COMPONENT_DEPTH)).1.skipped, []);
    assert_eq!(
        skip_reason(&nested(MAX_COMPONENT_DEPTH + 1)),
        SkipReason::Depth
    );
    // Past MAX_DOCUMENT_DEPTH, anywhere, the document is refused.
    let deep = |depth: usize| {
        format!(
            "<components>{}{}</components>",
            "<x>".repeat(depth - 1),
            "</x>".repeat(depth - 1)
        )
    };
    assert!(read(deep(MAX_DOCUMENT_DEPTH).as_bytes()).is_ok());
    assert!(matches!(
        read(deep(MAX_DOCUMENT_DEPTH + 1).as_bytes()),
        Err(CollectionError::Bound(_))
    ));
}

#[test]
fn attributes_past_their_bounds() {
    let attributes = |count: usize| {
        (0..count)
            .map(|index| format!(" a{index}=\"v\""))
            .collect::<String>()
    };
    let element = |count: usize| one(&format!("<custom{}/>", attributes(count)));
    assert_eq!(only(&element(MAX_ATTRIBUTES)).1.skipped, []);
    assert_eq!(
        skip_reason(&element(MAX_ATTRIBUTES + 1)),
        SkipReason::Attributes
    );
    let long = |bytes: usize| one(&format!("<custom a=\"{}\"/>", "v".repeat(bytes)));
    assert_eq!(only(&long(MAX_ATTRIBUTE_BYTES)).1.skipped, []);
    assert_eq!(
        skip_reason(&long(MAX_ATTRIBUTE_BYTES + 1)),
        SkipReason::Attributes
    );
    // On the component's own element too.
    let own = doc(&format!(
        "<component{}><id>a.b.c</id></component>",
        attributes(17)
    ));
    assert_eq!(skip_reason(&own), SkipReason::Attributes);
    // On the root, they refuse the document.
    let root = format!(
        "<components{}></components>",
        attributes(MAX_ATTRIBUTES + 1)
    );
    assert!(matches!(
        read(root.as_bytes()),
        Err(CollectionError::Bound(_))
    ));
}

#[test]
fn text_fields_past_their_bounds() {
    let collection = read(&hostile("long-field.xml")).unwrap();
    assert_eq!(collection.components.len(), 1);
    assert_eq!(collection.skipped, [(SkipReason::FieldLength, 1)]);
    let name = |bytes: usize| one(&format!("<name>{}</name>", "n".repeat(bytes)));
    assert_eq!(only(&name(MAX_TEXT_BYTES)).1.skipped, []);
    assert_eq!(
        skip_reason(&name(MAX_TEXT_BYTES + 1)),
        SkipReason::FieldLength
    );
    // Collapsed whitespace does not count.
    let spaced = one(&format!("<name>{}x</name>", " ".repeat(MAX_TEXT_BYTES * 2)));
    assert_eq!(untranslated(&only(&spaced).0.name), "x");
    let url = |bytes: usize| {
        one(&format!(
            "<url type=\"homepage\">https://{}</url>",
            "u".repeat(bytes - 8)
        ))
    };
    assert_eq!(only(&url(MAX_URL_BYTES)).1.skipped, []);
    assert_eq!(
        skip_reason(&url(MAX_URL_BYTES + 1)),
        SkipReason::FieldLength
    );
    let description = |bytes: usize| {
        let lines = "d".repeat(1023) + " ";
        let text = lines.repeat(bytes / 1024) + &"d".repeat(bytes % 1024);
        one(&format!(
            "<description><p>{}</p></description>",
            text.trim_end()
        ))
    };
    assert_eq!(only(&description(MAX_DESCRIPTION_BYTES)).1.skipped, []);
    assert_eq!(
        skip_reason(&description(MAX_DESCRIPTION_BYTES + 1)),
        SkipReason::FieldLength
    );
}

#[test]
fn lists_past_their_bounds() {
    let blocks = |count: usize| {
        one(&format!(
            "<description><p>a</p><ul>{}</ul></description>",
            many("<li>b</li>", count - 1)
        ))
    };
    assert_eq!(only(&blocks(MAX_DESCRIPTION_BLOCKS)).1.skipped, []);
    assert_eq!(
        skip_reason(&blocks(MAX_DESCRIPTION_BLOCKS + 1)),
        SkipReason::DescriptionBlocks
    );
    let names = |count: usize| one(&many("<name xml:lang=\"fr\">n</name>", count));
    assert_eq!(only(&names(MAX_VARIANTS)).1.skipped, []);
    assert_eq!(skip_reason(&names(MAX_VARIANTS + 1)), SkipReason::Variants);
    let captions = |count: usize| {
        one(&format!(
            "<screenshots><screenshot>{}</screenshot></screenshots>",
            many("<caption xml:lang=\"fr\">c</caption>", count)
        ))
    };
    assert_eq!(only(&captions(MAX_VARIANTS)).1.skipped, []);
    assert_eq!(
        skip_reason(&captions(MAX_VARIANTS + 1)),
        SkipReason::Variants
    );
    let shots = |count: usize| {
        one(&format!(
            "<screenshots>{}</screenshots>",
            many(
                "<screenshot><image>https://e.invalid/x.png</image></screenshot>",
                count
            )
        ))
    };
    assert_eq!(
        only(&shots(MAX_SCREENSHOTS)).0.screenshots.len(),
        MAX_SCREENSHOTS
    );
    assert_eq!(
        skip_reason(&shots(MAX_SCREENSHOTS + 1)),
        SkipReason::Screenshots
    );
    // Keywords count across languages.
    let keywords = |count: usize| {
        let half = many("<keyword>k</keyword>", count / 2);
        let rest = many("<keyword>k</keyword>", count - count / 2);
        one(&format!(
            "<keywords>{half}</keywords><keywords xml:lang=\"fr\">{rest}</keywords>"
        ))
    };
    assert_eq!(only(&keywords(MAX_KEYWORDS)).1.skipped, []);
    assert_eq!(
        skip_reason(&keywords(MAX_KEYWORDS + 1)),
        SkipReason::Keywords
    );
    for item in [
        "<categories><category>c</category></categories>",
        "<pkgname>p</pkgname>",
        "<icon type=\"stock\">i</icon>",
        "<launchable type=\"desktop-id\">l.desktop</launchable>",
        "<url type=\"homepage\">https://e.invalid</url>",
        "<content_rating><content_attribute id=\"a\">none</content_attribute></content_rating>",
        "<screenshots><screenshot><image>https://e.invalid/x.png</image></screenshot></screenshots>",
    ] {
        // One element of each list per copy, the containers merged.
        let list = |count: usize| {
            let body = many(item, count);
            let merged = ["</categories><categories>", "</content_rating><content_rating>", "</screenshot></screenshots><screenshots><screenshot>"]
                .iter()
                .fold(body, |body, seam| body.replace(seam, ""));
            one(&merged)
        };
        assert_eq!(only(&list(MAX_ITEMS)).1.skipped, [], "{item}");
        assert_eq!(skip_reason(&list(MAX_ITEMS + 1)), SkipReason::Items, "{item}");
    }
}

#[test]
fn a_component_past_its_size_bound_is_left_out() {
    // Release notes the reader does not keep still count.
    let notes = |bytes: usize| {
        one(&format!(
            "<releases>{}</releases>",
            many(&format!("<p>{}</p>", "r".repeat(1017)), bytes / 1024)
        ))
    };
    assert_eq!(
        only(&notes(MAX_COMPONENT_BYTES as usize - 1024)).1.skipped,
        []
    );
    assert_eq!(
        skip_reason(&notes(MAX_COMPONENT_BYTES as usize + 1024)),
        SkipReason::ComponentBytes
    );
}

#[test]
fn image_sizes_past_their_bound_are_unknown() {
    let (component, _) = only(&one(
        "<screenshots><screenshot>\
         <image type=\"thumbnail\" width=\"16384\" height=\"16385\" xml:lang=\"de\">https://e.invalid/a.png</image>\
         <image type=\"thumbnail\" xml:lang=\"x-bad\">https://e.invalid/b.png</image>\
         <image type=\"other\">https://e.invalid/c.png</image>\
         </screenshot></screenshots>",
    ));
    assert_eq!(
        component.screenshots,
        [Screenshot {
            default: false,
            caption: Localized::new(),
            images: vec![ScreenshotImage {
                kind: ImageKind::Thumbnail,
                url: RawUrl::new("https://e.invalid/a.png".into()),
                width: Some(16384),
                height: None,
                lang: Some(lang("de")),
            }],
        }]
    );
}
