//! The description's rich text: the markup kept and the markup flattened.

use std::fs;

use super::*;
use crate::catalog::Block;
use crate::test_support::fixtures_dir;

// The description's rich text.

fn text(spans: &[Inline]) -> String {
    spans.iter().map(Inline::text).collect()
}

#[test]
fn a_description_keeps_the_allowed_markup_and_flattens_the_rest() {
    let path = fixtures_dir().join("catalog/handmade/tricky.xml");
    let collection = read(&fs::read(path).unwrap()).unwrap();
    let markup = find(&collection, "org.hyprnux.fixture.Markup");
    let description = untranslated(&markup.description);
    let plain = |text: &str| Inline::Text(text.into());
    assert_eq!(
        description.blocks(),
        [
            RichBlock::Paragraph(vec![
                plain("Edits "),
                Inline::Emphasis("plain".into()),
                plain(" text & shows it with "),
                Inline::Code("--flags".into()),
                plain(" across a wrapped line."),
            ]),
            RichBlock::Numbered(vec![
                vec![plain("First <step>")],
                vec![
                    plain("Second step, with "),
                    Inline::Emphasis("emphasis".into())
                ],
            ]),
            RichBlock::Bullets(vec![
                vec![plain("One point")],
                vec![plain("Another bold point")],
            ]),
            RichBlock::Paragraph(vec![plain("Last paragraph.")]),
        ]
    );
    let french = markup.description.get(&lang("fr")).unwrap();
    assert_eq!(
        french.blocks(),
        [RichBlock::Paragraph(vec![plain(
            "Seul le premier paragraphe est traduit."
        )])]
    );
    assert_eq!(
        untranslated(&markup.listing().description)[1],
        Block::Numbered(vec![
            "First <step>".into(),
            "Second step, with emphasis".into()
        ])
    );
    // The legacy id is the one component left out.
    assert_eq!(collection.skipped, [(SkipReason::BadId, 1)]);
    assert_eq!(collection.skipped(SkipReason::BadId), 1);
    assert_eq!(collection.skipped(SkipReason::MissingId), 0);
}

/// The blocks of a component whose description is `inner`.
fn rich(inner: &str) -> (Vec<RichBlock>, Collection) {
    let (component, collection) = only(&one(&format!("<description>{inner}</description>")));
    let blocks = component
        .description
        .get(&lang("zxx"))
        .map(|text: &RichText| text.blocks().to_vec())
        .unwrap_or_default();
    (blocks, collection)
}

#[test]
fn misplaced_and_unknown_markup_becomes_plain_text() {
    let paragraphs = |blocks: &[RichBlock]| -> Vec<String> {
        blocks
            .iter()
            .map(|block| match block {
                RichBlock::Paragraph(spans) => text(spans),
                RichBlock::Bullets(items) | RichBlock::Numbered(items) => items
                    .iter()
                    .map(|item| text(item))
                    .collect::<Vec<_>>()
                    .join("|"),
            })
            .collect()
    };
    // Stray text, before and after a paragraph, is a paragraph of its own.
    let (blocks, _) = rich("Stray <p>Inside</p> after");
    assert_eq!(paragraphs(&blocks), ["Stray", "Inside", "after"]);
    // A paragraph or a list inside an item is flattened, a space at its edges.
    let (blocks, _) = rich("<ul><li>One<p>two</p><ul><li>three</li></ul></li></ul>");
    assert_eq!(blocks.len(), 1);
    assert_eq!(paragraphs(&blocks), ["One two three"]);
    // Stray text in a list is an item; an item outside a list is text.
    let (blocks, _) = rich("<ol>loose<li>item</li></ol><li>not an item</li>");
    assert!(matches!(&blocks[0], RichBlock::Numbered(items) if items.len() == 2));
    assert_eq!(paragraphs(&blocks), ["loose|item", "not an item"]);
    // Links, images and scripts are their text alone; br is a space.
    let (blocks, _) = rich(
        "<p><a href=\"https://example.invalid\">link</a><img src=\"x\"/>\
         <script>alert(1)</script> line<br/>break</p>",
    );
    assert_eq!(paragraphs(&blocks), ["linkalert(1) line break"]);
    // The outer inline style wins, and whitespace collapses.
    let (blocks, _) = rich("<p>  a  <em>b <code>c</code>  </em>d\n\t e </p>");
    assert_eq!(
        blocks,
        [RichBlock::Paragraph(vec![
            Inline::Text("a ".into()),
            Inline::Emphasis("b c".into()),
            Inline::Text(" d e".into()),
        ])]
    );
    // An empty description is no value at all.
    let (blocks, _) = rich("<p> </p><ul></ul>");
    assert!(blocks.is_empty());
}

#[test]
fn a_translated_element_inside_a_description_is_left_out() {
    let (blocks, collection) = rich("<p>Kept</p><p xml:lang=\"fr\">Gardé <em>non</em></p>");
    assert_eq!(
        blocks,
        [RichBlock::Paragraph(vec![Inline::Text("Kept".into())])]
    );
    assert_eq!(collection.dropped, [(DropReason::NestedTranslation, 1)]);
}
