//! The bytes the catalog keeps in memory, bounded across its sources
//!: each component a collection keeps takes its share, and the
//! search index its own, from one [`RetainedBudget`]; what does not fit is
//! left out and said so (a truncation), never kept past the bound.
//!
//! The per-collection bounds of the AppStream reader (`MAX_COMPONENTS`,
//! `MAX_DECOMPRESSED_BYTES`) cap one document; they do not cap the sum. A
//! second source (the person's Flatpak remotes) has its own collections, so
//! the sum needs its own bound: a small remote can retain far more than its
//! size, since each component costs its fixed footprint however short its
//! XML is.
//!
//! Nothing here reads a file: it is arithmetic on bytes the callers
//! estimate (the reader counts what a component keeps, the snapshot builder
//! counts the index before building it). The one thing that allocates is
//! [`IndexTally`], which remembers the words and trigrams it has counted so
//! that a word every app shares is paid once, as the index pays it.
//!
//! **What is counted is what is kept.** A reader given a budget that names a
//! language ([`RetainedBudget::keep_language`]) drops the translations the
//! store would never show before it counts, so the count is of the text that
//! stays in memory and not of the text the document carried.

use std::collections::HashSet;

use super::search::{SearchDoc, MAX_DOC_WORDS, MAX_WORD_BYTES};
use super::Lang;
use crate::ident::{AppId, PackageName};
use crate::search_text;

/// The catalog's retained bytes at most.
pub const MAX_RETAINED_BYTES: usize = 64 * 1024 * 1024;

/// The heap the search index takes per document, in bytes, to count it
/// before it is built; the floor of a document's share ([`IndexTally::doc`]
/// never counts less). Measured on 2026-10-02 by the latency test
/// (`search/latency.rs`, `search_latency`): 15,001 synthetic documents
/// (three keywords and a summary each, in two languages) gave 8.2 MiB of
/// [`SearchIndex::heap_bytes`](crate::catalog::search::SearchIndex::heap_bytes),
/// 573 bytes per document; this is that figure with a margin of about a
/// tenth, since a real catalog's words repeat less than the generator's.
/// Over-counting only truncates a little sooner; under-counting would let
/// the index outgrow the bound.
pub const INDEX_BYTES_PER_DOC: usize = 640;

/// About what an index of `docs` documents will hold, to take from the
/// budget before building it. Saturates instead of overflowing.
pub fn index_estimate(docs: usize) -> usize {
    docs.saturating_mul(INDEX_BYTES_PER_DOC)
}

/// The step the share held back for the catalog's own documents is rounded
/// up to ([`index_reserve`]): a figure that moves with every package
/// published would read the remotes again each time.
const RESERVE_STEP: usize = 1024 * 1024;

/// The index heap a document takes besides its words: its slot in the
/// entries (a vector that grows by doubling, so up to twice its size, which
/// is about 150 bytes), its category slots and the box around each name and
/// key.
const DOC_FIXED_BYTES: usize = 512;
/// What a category of a document may add to the index's category map.
const CATEGORY_BYTES: usize = 64;
/// What a word takes in the index whoever holds it: its box and text (the
/// text is added), its length, its start in the postings, and the slack the
/// vectors of those keep.
const WORD_FIXED_BYTES: usize = 48;
/// What a document's hold on a word takes: its document number and field.
const POSTING_BYTES: usize = 8;
/// What a word's trigram takes in `gram_words`: four bytes in a vector that
/// was built in place from sixteen-byte pairs, whose spare room it keeps.
const GRAM_WORD_BYTES: usize = 32;
/// What a trigram no word had before takes in the index's keys and starts,
/// vectors that grow by doubling: twelve bytes, up to twice.
const NEW_GRAM_BYTES: usize = 24;
/// The pad the trigrams of a word have at both ends: any character no word
/// holds (XML forbids it), since only which trigrams are the same matters.
const GRAM_PAD: char = '\0';

/// What is left of the bytes a catalog may keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedBudget {
    /// Always at most `limit`.
    used: usize,
    limit: usize,
    /// The language the reader keeps text in, when it keeps one only.
    language: Option<Lang>,
}

impl RetainedBudget {
    /// A budget of `limit` bytes, none taken.
    pub fn new(limit: usize) -> Self {
        Self {
            used: 0,
            limit,
            language: None,
        }
    }

    /// A budget nothing exceeds: what a reader that is not bounded by the
    /// catalog's total (a test, a single collection) is given.
    pub fn unlimited() -> Self {
        Self::new(usize::MAX)
    }

    /// Takes `bytes` when they fit: `false`, and nothing taken, when they
    /// do not. Never overflows.
    pub fn take(&mut self, bytes: usize) -> bool {
        if bytes > self.left() {
            return false;
        }
        // `bytes <= limit - used`, so the sum is at most `limit`.
        self.used += bytes;
        true
    }

    /// Makes the reader that takes from this budget keep only the text the
    /// store can show in `lang` (what
    /// [`Component::retain_language`](crate::catalog::appstream::Component::retain_language)
    /// keeps), so that what it counts is what it keeps. A budget
    /// with no language counts every translation the document holds.
    pub fn keep_language(&mut self, lang: &Lang) {
        self.language = Some(lang.clone());
    }

    /// The language the reader keeps text in, when it keeps one only.
    pub fn language(&self) -> Option<&Lang> {
        self.language.as_ref()
    }

    /// The most bytes this budget can ever hold.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// The bytes taken so far.
    pub fn used(&self) -> usize {
        self.used
    }

    /// The bytes that can still be taken.
    pub fn left(&self) -> usize {
        self.limit.saturating_sub(self.used)
    }
}

/// The share of the budget the catalog's own documents (pacman's) will take
/// of the index, for `docs` documents at most, to hold back before anything
/// else is read: [`index_estimate`] rounded up to a step.
pub fn index_reserve(docs: usize) -> usize {
    let bytes = index_estimate(docs);
    bytes
        .checked_next_multiple_of(RESERVE_STEP)
        .unwrap_or(bytes)
}

/// Counts what the search index will hold for documents, before it is built
///, from the words each really has: a document of a thousand long
/// words is not a document of three keywords.
///
/// The index pays a word once however many documents hold it (its text, its
/// trigrams), and a document's hold on a word each time; so does the tally,
/// which remembers the words and trigrams it has counted. A document with
/// nothing new costs at least [`INDEX_BYTES_PER_DOC`], the measured figure;
/// one that brings words of its own costs what they weigh in the worst case
/// (every field of the index counted by the capacity its vector may have), so
/// that data which is small as read and large as indexed cannot slip past
/// the bound. The words are the index's: the same fields, the same split,
/// the same [`MAX_DOC_WORDS`] and [`MAX_WORD_BYTES`].
#[derive(Debug)]
pub struct IndexTally {
    lang: Lang,
    words: HashSet<Box<str>>,
    grams: HashSet<[char; 3]>,
}

impl IndexTally {
    /// A tally of the index of `lang`: nothing counted yet.
    pub fn new(lang: &Lang) -> Self {
        Self {
            lang: lang.clone(),
            words: HashSet::new(),
            grams: HashSet::new(),
        }
    }

    /// The bytes `doc` adds to the index, counted once its words are: call it
    /// for each document, in the order they are added.
    pub fn doc(&mut self, doc: &SearchDoc) -> usize {
        let lang = self.lang.clone();
        let name = doc
            .name
            .get(&lang)
            .map(String::as_str)
            .or_else(|| doc.packages.first().map(PackageName::as_str))
            .unwrap_or_else(|| doc.id.text());
        // The id, the aliases and the package names: words and keys both.
        let keys: Vec<&str> = std::iter::once(doc.id.text())
            .chain(doc.aliases.iter().map(AppId::as_str))
            .chain(doc.packages.iter().map(PackageName::as_str))
            .collect();
        let mut texts: Vec<&str> = vec![name];
        texts.extend(keys.iter().copied());
        texts.extend(
            doc.keywords
                .get(&lang)
                .into_iter()
                .flatten()
                .map(String::as_str),
        );
        texts.extend(
            doc.jobs
                .get(&lang)
                .into_iter()
                .flatten()
                .map(String::as_str),
        );
        texts.extend(doc.summary.get(&lang).map(String::as_str));
        texts.extend(doc.tagline.get(&lang).map(String::as_str));

        // What the entry keeps besides words. Folding may make a character
        // longer (a capital letter whose lower case takes more bytes), so
        // the texts it keeps are counted twice over.
        let mut bytes = DOC_FIXED_BYTES
            .saturating_add(16 * name.split_whitespace().count())
            .saturating_add(2 * name.len());
        for key in &keys {
            bytes = bytes.saturating_add(16 + 2 * key.len());
        }
        for category in &doc.categories {
            bytes = bytes.saturating_add(CATEGORY_BYTES + 2 * category.len());
        }
        let mut seen: HashSet<String> = HashSet::new();
        for text in texts {
            for word in search_text::words(text) {
                if word.len() > MAX_WORD_BYTES
                    || seen.len() >= MAX_DOC_WORDS
                    || seen.contains(&word)
                {
                    continue;
                }
                bytes = bytes
                    .saturating_add(POSTING_BYTES)
                    .saturating_add(self.word(&word));
                seen.insert(word);
            }
        }
        bytes.max(INDEX_BYTES_PER_DOC)
    }

    /// What the index takes for `word` itself: nothing when an earlier
    /// document had it.
    fn word(&mut self, word: &str) -> usize {
        if self.words.contains(word) {
            return 0;
        }
        self.words.insert(word.into());
        let mut bytes = WORD_FIXED_BYTES + word.len();
        let chars: Vec<char> = word.chars().collect();
        // Only words of three characters or more have trigrams.
        if chars.len() >= 3 {
            let mut padded = Vec::with_capacity(chars.len() + 2);
            padded.push(GRAM_PAD);
            padded.extend_from_slice(&chars);
            padded.push(GRAM_PAD);
            for gram in padded.windows(3) {
                bytes += GRAM_WORD_BYTES;
                if self.grams.insert([gram[0], gram[1], gram[2]]) {
                    bytes += NEW_GRAM_BYTES;
                }
            }
        }
        bytes
    }
}

#[cfg(test)]
mod tests;
