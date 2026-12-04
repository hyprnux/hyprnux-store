//! The retained-bytes budget: `take` is the only way to spend
//! it, and it never goes past the limit, whatever it is asked.

use super::*;
use crate::catalog::search::{DocId, SearchIndex};
use crate::catalog::{Kind, Localized};

#[test]
fn the_catalog_may_retain_sixty_four_mebibytes() {
    assert_eq!(MAX_RETAINED_BYTES, 64 * 1024 * 1024);
}

#[test]
fn a_new_budget_has_all_its_bytes_left() {
    let budget = RetainedBudget::new(1000);
    assert_eq!((budget.used(), budget.left()), (0, 1000));
    let empty = RetainedBudget::new(0);
    assert_eq!((empty.used(), empty.left()), (0, 0));
}

#[test]
fn take_takes_what_fits_and_nothing_otherwise() {
    let mut budget = RetainedBudget::new(100);
    assert!(budget.take(60));
    assert_eq!((budget.used(), budget.left()), (60, 40));
    // One byte too many: refused, and nothing is taken.
    assert!(!budget.take(41));
    assert_eq!((budget.used(), budget.left()), (60, 40));
    // The exact rest fits, and then nothing does.
    assert!(budget.take(40));
    assert_eq!((budget.used(), budget.left()), (100, 0));
    assert!(!budget.take(1));
    assert_eq!((budget.used(), budget.left()), (100, 0));
}

#[test]
fn take_never_overflows() {
    // The sum of what was used and what is asked does not fit a usize.
    let mut budget = RetainedBudget::new(usize::MAX);
    assert!(budget.take(usize::MAX - 1));
    assert!(!budget.take(2));
    assert!(!budget.take(usize::MAX));
    assert_eq!((budget.used(), budget.left()), (usize::MAX - 1, 1));
    assert!(budget.take(1));
    assert_eq!((budget.used(), budget.left()), (usize::MAX, 0));
    assert!(!budget.take(usize::MAX));

    // And a budget of a few bytes refuses an enormous ask outright.
    let mut small = RetainedBudget::new(10);
    assert!(!small.take(usize::MAX));
    assert_eq!(small.used(), 0);
}

#[test]
fn taking_nothing_always_works() {
    let mut budget = RetainedBudget::new(5);
    assert!(budget.take(5));
    assert!(budget.take(0));
    assert_eq!((budget.used(), budget.left()), (5, 0));
    let mut none = RetainedBudget::new(0);
    assert!(none.take(0));
    assert!(!none.take(1));
}

#[test]
fn what_is_used_and_what_is_left_always_make_the_limit() {
    // Random asks from a fixed seed, of every size from a byte to the
    // whole limit and beyond.
    let limit = 1_000_000;
    let mut budget = RetainedBudget::new(limit);
    let mut seed: u64 = 0xb0d9e7;
    let mut accepted = 0usize;
    for _ in 0..10_000 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let ask = ((seed >> 33) as usize) % (limit / 8 + 1);
        let before = budget.used();
        if budget.take(ask) {
            accepted += ask;
            assert!(before + ask <= limit);
        } else {
            assert!(ask > limit - before);
            assert_eq!(budget.used(), before);
        }
        assert_eq!(budget.used(), accepted);
        assert_eq!(budget.used() + budget.left(), limit);
    }
    // The loop reached the limit: the refusals above were real ones.
    assert!(budget.left() < limit / 8);
}

#[test]
fn an_unlimited_budget_takes_what_a_reader_can_hold() {
    let mut budget = RetainedBudget::unlimited();
    assert!(budget.take(MAX_RETAINED_BYTES * 1000));
    assert_eq!(budget.used(), MAX_RETAINED_BYTES * 1000);
    assert!(budget.left() > MAX_RETAINED_BYTES * 1000);
}

#[test]
fn the_index_estimate_covers_the_measured_heap() {
    // search/latency.rs, measured on 2026-10-02: 15,001 documents held
    // 8.2 MiB (8,598,323 bytes). A constant that falls under it would let
    // the real index outgrow what was counted for it.
    assert!(index_estimate(15_001) >= 8_598_323);
    assert_eq!(index_estimate(0), 0);
    assert_eq!(index_estimate(10), 10 * INDEX_BYTES_PER_DOC);
}

#[test]
fn the_index_estimate_saturates() {
    assert_eq!(index_estimate(usize::MAX), usize::MAX);
    // So a count nobody can hold is refused, not wrapped into a small one.
    let mut budget = RetainedBudget::new(MAX_RETAINED_BYTES);
    assert!(!budget.take(index_estimate(usize::MAX)));
    assert_eq!(budget.used(), 0);
}

#[test]
fn the_index_is_counted_from_what_the_components_left() {
    // The order the snapshot builder follows: the components take their
    // share, then the index asks for its own before it is built.
    let mut budget = RetainedBudget::new(MAX_RETAINED_BYTES);
    assert!(budget.take(MAX_RETAINED_BYTES - index_estimate(10) + 1));
    assert!(!budget.take(index_estimate(10)));
    assert!(budget.take(index_estimate(9)));
}

fn lang(text: &str) -> Lang {
    text.parse().unwrap()
}

#[test]
fn a_budget_keeps_the_language_it_was_told_and_none_before() {
    let mut budget = RetainedBudget::new(100);
    assert_eq!(budget.language(), None);
    assert_eq!(budget.limit(), 100);
    budget.keep_language(&lang("fr"));
    assert_eq!(budget.language(), Some(&lang("fr")));
    // Taking bytes does not touch the limit or the language.
    assert!(budget.take(40));
    assert_eq!(
        (budget.limit(), budget.language()),
        (100, Some(&lang("fr")))
    );
    // A clone is the same budget: the language is part of it.
    assert_eq!(budget.clone(), budget);
}

#[test]
fn the_reserve_is_the_index_estimate_rounded_up_to_a_step() {
    assert_eq!(index_reserve(0), 0);
    // One document is far under a step: a whole step is held back.
    assert_eq!(index_reserve(1), RESERVE_STEP);
    // The last count that fits a step, and the first that does not.
    let fits = RESERVE_STEP / INDEX_BYTES_PER_DOC;
    assert!(index_estimate(fits) <= RESERVE_STEP);
    assert_eq!(index_reserve(fits), RESERVE_STEP);
    assert!(index_estimate(fits + 1) > RESERVE_STEP);
    assert_eq!(index_reserve(fits + 1), 2 * RESERVE_STEP);
    for docs in [1, 7, 999, 15_001, 123_456] {
        let reserve = index_reserve(docs);
        assert_eq!(reserve % RESERVE_STEP, 0, "{docs}");
        assert!(reserve >= index_estimate(docs), "{docs}");
        assert!(reserve - index_estimate(docs) < RESERVE_STEP, "{docs}");
    }
    // A count nobody can hold saturates, never wraps to a small one.
    assert_eq!(index_reserve(usize::MAX), usize::MAX);
}

/// A document of the app `id`, named `id`, with `keywords` of its own.
fn doc_of(id: &str, keywords: &[String]) -> SearchDoc {
    SearchDoc {
        id: DocId::App(id.parse().unwrap()),
        name: Localized::untranslated(id.to_string()),
        aliases: Vec::new(),
        packages: Vec::new(),
        keywords: Localized::untranslated(keywords.to_vec()),
        categories: Vec::new(),
        summary: Localized::new(),
        jobs: Localized::new(),
        tagline: Localized::new(),
        kind: Kind::Application,
        installed: false,
        editorial: false,
    }
}

/// `count` words of `length` letters that differ from one another, from a
/// fixed seed.
fn words_of(seed: u64, count: usize, length: usize) -> Vec<String> {
    let mut state = seed;
    (0..count)
        .map(|n| {
            let mut word = String::new();
            // The first letters tell the words apart whatever the seed gives.
            for digit in [n / 676, n / 26 % 26, n % 26] {
                word.push(char::from(b'a' + digit as u8));
            }
            while word.len() < length {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                word.push(char::from(b'a' + ((state >> 33) % 26) as u8));
            }
            word
        })
        .collect()
}

#[test]
fn a_document_never_costs_less_than_the_measured_figure() {
    let mut tally = IndexTally::new(&lang("en"));
    let plain = tally.doc(&doc_of("org.example.Plain", &[]));
    assert!(plain >= INDEX_BYTES_PER_DOC, "{plain}");
    // The same document again has no new word: still the floor.
    assert!(tally.doc(&doc_of("org.example.Plain", &[])) >= INDEX_BYTES_PER_DOC);
}

#[test]
fn a_document_of_a_thousand_long_words_is_counted_by_its_words_not_as_a_flat_share() {
    let keywords = words_of(7, 1000, 120);
    let doc = doc_of("org.example.Rich", &keywords);
    let counted = IndexTally::new(&lang("en")).doc(&doc);
    // The flat figure the index was once counted at (a constant per app)
    // is nowhere near what such an app takes.
    assert!(counted > 100 * INDEX_BYTES_PER_DOC, "{counted}");

    // And the count covers what the index really holds for it.
    let index = SearchIndex::build([doc], &lang("en"));
    assert!(
        counted >= index.heap_bytes(),
        "counted {counted} bytes for an index of {}",
        index.heap_bytes()
    );
}

#[test]
fn the_count_covers_the_heap_of_an_index_of_documents_that_share_words() {
    let shared = words_of(3, 300, 12);
    let mut docs = Vec::new();
    for n in 0..40 {
        // Some words of the whole, some of its own.
        let mut keywords: Vec<String> = shared.iter().skip(n * 5).take(100).cloned().collect();
        keywords.extend(words_of(100 + n as u64, 60, 9));
        docs.push(doc_of(&format!("org.example.App{n}"), &keywords));
    }
    let mut tally = IndexTally::new(&lang("en"));
    let counted: usize = docs.iter().map(|doc| tally.doc(doc)).sum();
    let index = SearchIndex::build(docs, &lang("en"));
    assert!(
        counted >= index.heap_bytes(),
        "counted {counted} bytes for an index of {}",
        index.heap_bytes()
    );
}

#[test]
fn a_word_the_index_already_has_is_not_paid_again() {
    let keywords = words_of(5, 500, 40);
    let mut tally = IndexTally::new(&lang("en"));
    let first = tally.doc(&doc_of("org.example.One", &keywords));
    let second = tally.doc(&doc_of("org.example.Two", &keywords));
    // The second has the same words: what it adds is its hold on each
    // (a posting) and its own two words, a small part of the first's.
    assert!(second >= INDEX_BYTES_PER_DOC);
    assert!(second * 4 < first, "first {first}, second {second}");
    // Alone, in a tally of its own, it costs what the first did.
    let alone = IndexTally::new(&lang("en")).doc(&doc_of("org.example.Two", &keywords));
    assert!(alone * 4 > 3 * first, "first {first}, alone {alone}");
}

#[test]
fn only_the_words_of_the_language_are_counted() {
    let english = words_of(1, 200, 30);
    let french = words_of(2, 200, 30);
    let mut doc = doc_of("org.example.Tongue", &[]);
    doc.keywords = Localized::new()
        .with(Some(lang("en")), english.clone())
        .with(Some(lang("fr")), french.clone());
    let en = IndexTally::new(&lang("en")).doc(&doc);
    let fr = IndexTally::new(&lang("fr")).doc(&doc);
    // Both languages' words in one language are twice the weight.
    let both: Vec<String> = english.into_iter().chain(french).collect();
    let all = IndexTally::new(&lang("en")).doc(&doc_of("org.example.Tongue", &both));
    assert!(en > 5 * INDEX_BYTES_PER_DOC, "{en}");
    assert!(fr > 5 * INDEX_BYTES_PER_DOC, "{fr}");
    // The index is built for one language, and so is the count: the other
    // language's words are not paid for.
    assert!(en * 10 < all * 7, "en {en}, all {all}");
    assert!(fr * 10 < all * 7, "fr {fr}, all {all}");
    // A language with no words of its own is counted as `en` is, the
    // fallback `Localized::get` has.
    assert_eq!(IndexTally::new(&lang("de")).doc(&doc), en);
}
