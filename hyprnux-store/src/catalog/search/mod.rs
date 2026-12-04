//! The catalog's search index: in memory, built for one language, tolerant
//! of typos. Pure: no iced, no network, no process, no file read. It is
//! built from [`SearchDoc`]s (an App, or a package no App holds) and
//! answered with `&self`, so a search can run off the UI thread
//! ([`SearchIndex`] is `Send + Sync`); a language change builds it again.
//!
//! **Words.** Every field is cut into folded words by
//! [`search_text::words`] (whole words, their parts, their case humps:
//! `LibreOffice` also gives `libre` and `office`). The index keeps, per
//! word, the documents that hold it and the best field each holds it in, and
//! the word's trigrams. Localized fields are read in the index's language
//! through [`Localized::get`]'s one fallback order; categories are only
//! reached through synonyms.
//!
//! **Matching.** The query is cut like a name ([`search_text::tokens`]), at
//! most [`SEARCH_QUERY_MAX`] bytes and [`MAX_TERMS`] terms. Every term must
//! match the document (AND), each in any field; a document ranks by its
//! weakest term, each term counting its best field. A term matches a word
//! exactly, as a prefix of it (`thun` finds Thunderbird), or as a typo: the
//! words sharing enough trigrams with it ([`MAX_TYPO_WORDS`] at most) are
//! checked by their optimal string alignment distance, at most
//! [`typo::max_edits`] (0 for 1 to 3 characters, 1 for 4 to 7, 2 from 8).
//! A typo is matched against whole words, never prefixes.
//!
//! **Synonyms.** A run of terms that spells a phrase of [`SYNONYMS`] (the
//! longest first) also matches the documents of its targets (a category or a
//! keyword): « traitement de texte » finds LibreOffice Writer through
//! `WordProcessor`. The run's own words still match as usual, and the better
//! of the two counts.
//!
//! **Ranking**, deterministic, by [`Tier`] first: the whole query is the
//! name, the id, an alias or a package name, then name, alias or package,
//! synonym, keyword, summary, each as an exact word, then a prefix; typos
//! come last, whatever the field (the whole name with typos first, then
//! name, alias or package, keyword, summary), so a prefix always beats a
//! typo, however short the name the typo reaches. Within a tier,
//! applications come before tools before system components (a system
//! component that matches by its exact name counts as an application), then
//! installed and editorial ones (one step each, never across a tier or a
//! kind), then by folded name, then by id.
//!
//! **Disclosure.** System components go to [`Results::more`] (« Plus de
//! résultats », folded), except an exact-name match, which stays in
//! [`Results::main`]; both are bounded by the caller's limit. In Advanced,
//! each [`Hit`] says why it matched ([`Why`]).
//!
//! **Bounds.** At most [`MAX_DOCS`] documents (a repeated id is counted and
//! skipped), [`MAX_DOC_WORDS`] distinct words per document (strongest
//! fields first), words of at most [`MAX_WORD_BYTES`]; a term expands to at
//! most [`MAX_PREFIX_WORDS`] prefix words and [`MAX_TYPO_WORDS`] typo
//! candidates.
//!
//! **Cost**, measured on 2026-10-02 in a release build on a quiet machine,
//! on the 15,000 synthetic documents of the latency test (`latency.rs`,
//! three keywords and a summary each in two languages): 8.2 MiB of heap
//! ([`SearchIndex::heap_bytes`]), a build in about 130 ms, and searches of
//! 3 µs to 3 ms median (a whole query of common words), 95 % of runs under
//! 3 ms. The test prints today's figures (`cargo test --release --
//! --ignored --nocapture search_latency`).

mod synonyms;
mod typo;

#[cfg(test)]
mod golden;
#[cfg(test)]
mod latency;
#[cfg(test)]
mod tests;

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::{size_of, size_of_val};

pub use synonyms::{Synonym, Target, SYNONYMS};

use super::appstream::Component;
use super::key::PackageKey;
use super::localized::{Lang, Localized};
use super::model::Kind;
use crate::backend::types::{CatalogEntry, Origin, SEARCH_QUERY_MAX};
use crate::ident::{AppId, PackageName, SourceId};
use crate::search_text;
use typo::{distance_within, max_edits, shared_needed, trigrams};

/// The most terms of a query read; the rest are ignored.
pub const MAX_TERMS: usize = 8;
/// The most documents one index holds.
pub const MAX_DOCS: usize = 250_000;
/// The most distinct words kept for one document.
pub const MAX_DOC_WORDS: usize = 1024;
/// The longest word indexed, in bytes; a longer one is noise and left out.
pub const MAX_WORD_BYTES: usize = 128;
/// The most words one term matches as a prefix (the first ones in order).
pub const MAX_PREFIX_WORDS: usize = 4096;
/// The most words checked as typos of one term (those sharing the most
/// trigrams with it).
pub const MAX_TYPO_WORDS: usize = 512;

/// What a document is: an App, or one package no App holds.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DocId {
    App(AppId),
    Package(PackageKey),
}

impl DocId {
    /// The id as text: the app id, or the package's own name in its source.
    pub(crate) fn text(&self) -> &str {
        match self {
            Self::App(id) => id.as_str(),
            Self::Package(PackageKey::Pacman { name, .. } | PackageKey::Aur { name }) => {
                name.as_str()
            }
            Self::Package(PackageKey::Flatpak { flatpak_ref, .. }) => flatpak_ref.as_str(),
            Self::Package(PackageKey::AppImage { file }) => file.as_str(),
            Self::Package(PackageKey::Snap { name }) => name.as_str(),
        }
    }
}

/// What the index reads of one App or package. Built from what the catalog
/// has: an AppStream [`Component`] (`From`), a pacman catalog entry
/// ([`SearchDoc::from_pacman`]), or any package ([`SearchDoc::package`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchDoc {
    pub id: DocId,
    /// When it has no value in the index's language, the first package name
    /// stands for it, else the id.
    pub name: Localized,
    /// Other ids of the same app (ids merged into it).
    pub aliases: Vec<AppId>,
    pub packages: Vec<PackageName>,
    pub keywords: Localized<Vec<String>>,
    /// freedesktop.org categories, as written; only synonyms reach them.
    pub categories: Vec<String>,
    pub summary: Localized,
    /// The editorial jobs (« écrire une lettre »), matched like keywords.
    pub jobs: Localized<Vec<String>>,
    /// The editorial tagline, matched like the summary.
    pub tagline: Localized,
    pub kind: Kind,
    pub installed: bool,
    /// Picked by the editorial team.
    pub editorial: bool,
}

impl SearchDoc {
    /// A package no App holds: its name is the package name, as in its
    /// [`Listing`](super::Listing).
    pub fn package(
        key: PackageKey,
        name: PackageName,
        summary: Localized,
        kind: Kind,
        installed: bool,
    ) -> Self {
        Self {
            id: DocId::Package(key),
            name: Localized::untranslated(name.as_str().to_string()),
            aliases: Vec::new(),
            packages: vec![name],
            keywords: Localized::new(),
            categories: Vec::new(),
            summary,
            jobs: Localized::new(),
            tagline: Localized::new(),
            kind,
            installed,
            editorial: false,
        }
    }

    /// A pacman package no App holds, from what the pacman index says of it
    /// (an installed one: its `info` entry, `installed` true). `None` for
    /// another source's entry, or one whose repository the index could not
    /// tell ([`Origin::Unknown`]): its key would be a guess, so the caller,
    /// which knows it, uses [`SearchDoc::package`].
    pub fn from_pacman(entry: &CatalogEntry, kind: Kind, installed: bool) -> Option<Self> {
        let repo = match (&entry.source, &entry.origin) {
            (SourceId::Pacman, Origin::Repo(repo)) => Some(repo.clone()),
            (SourceId::Pacman, Origin::Local) => None,
            _ => return None,
        };
        let summary = match entry.summary.is_empty() {
            true => Localized::new(),
            false => Localized::untranslated(entry.summary.clone()),
        };
        let key = PackageKey::Pacman {
            repo,
            name: entry.name.clone(),
        };
        Some(Self::package(
            key,
            entry.name.clone(),
            summary,
            kind,
            installed,
        ))
    }
}

/// A component as the catalog reads it: not installed, not editorial (the
/// caller sets both), its kind from its AppStream type alone.
impl From<&Component> for SearchDoc {
    fn from(component: &Component) -> Self {
        Self {
            id: DocId::App(component.id.clone()),
            name: component.name.clone(),
            aliases: Vec::new(),
            packages: component.packages.clone(),
            keywords: component.keywords.clone(),
            categories: component.categories.clone(),
            summary: component.summary.clone(),
            jobs: Localized::new(),
            tagline: Localized::new(),
            kind: component.kind.catalog_kind(),
            installed: false,
            editorial: false,
        }
    }
}

/// Basic or Advanced: the two disclosure levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disclosure {
    Basic,
    Advanced,
}

/// Where a word was found, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Field {
    Name,
    /// The id or an alias.
    Id,
    Package,
    Keyword,
    /// Through a synonym only.
    Category,
    Job,
    Summary,
    Tagline,
}

/// How a term matched a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum How {
    Exact,
    Prefix,
    Typo,
    Synonym,
}

/// How well a document matched, best first: the order results come in.
/// The typo tiers come after every exact and prefix tier, so a typo never
/// outranks a prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// The whole query is the name, the id, an alias or a package name.
    ExactName,
    NameWord,
    NamePrefix,
    /// The id, an alias or a package name.
    AliasWord,
    AliasPrefix,
    /// A synonym's category or keyword.
    KeywordSynonym,
    /// A keyword or an editorial job.
    KeywordWord,
    KeywordPrefix,
    /// The summary or the tagline.
    SummaryWord,
    SummaryPrefix,
    /// The whole query is the name, with typos.
    ExactNameTypo,
    NameTypo,
    AliasTypo,
    KeywordTypo,
    SummaryTypo,
}

/// Why one term (or one synonym phrase) matched, for Advanced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Why {
    /// The typed term, or the phrase a synonym matched.
    pub term: String,
    pub field: Field,
    /// The word found, folded; for a synonym, its target as written
    /// (categories joined by `+`).
    pub word: String,
    pub how: How,
}

/// One result: an App or a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub id: DocId,
    pub kind: Kind,
    pub tier: Tier,
    /// The whole query is its name, id, an alias or a package name.
    pub exact_name: bool,
    /// One entry per term or synonym phrase, in query order; empty in Basic.
    pub why: Vec<Why>,
}

/// The results of one search, best first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Results {
    /// Apps and tools, and a system component matched by its exact name.
    pub main: Vec<Hit>,
    /// The other system components: « Plus de résultats », folded.
    pub more: Vec<Hit>,
    /// How many documents matched, before the limit.
    pub matched: usize,
}

/// What the index keeps of one document.
#[derive(Debug)]
struct Entry {
    id: DocId,
    kind: Kind,
    /// Installed and editorial, one each.
    boost: u8,
    /// The name's whole words, folded: what the whole query is compared to.
    name: Box<[Box<str>]>,
    /// The id, the aliases and the package names, folded.
    keys: Box<[Box<str>]>,
    /// The position in (folded name, id) order.
    order: u32,
}

/// One phrase of the synonym table, folded into terms, and its entry.
#[derive(Debug)]
struct Phrase {
    terms: Box<[Box<str>]>,
    entry: &'static Synonym,
}

/// The best match of one term in one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TermHit {
    tier: Tier,
    field: Field,
    how: How,
    word: u32,
}

impl TermHit {
    fn rank(&self) -> (Tier, Field, u32) {
        (self.tier, self.field, self.word)
    }
}

/// A run of terms read together: one term, or the terms of a synonym
/// phrase, which also match its targets.
#[derive(Debug)]
struct Group {
    terms: std::ops::Range<usize>,
    synonym: Option<&'static Synonym>,
}

/// One document that matched: its sort key, and what [`Hit`] needs.
struct Ranked {
    key: RankKey,
    doc: u32,
    exact: bool,
}

/// What orders the results, field by field, lower first: the tier, the
/// kind's rank, the boost (higher first), the place in name order. A
/// boost never crosses a kind or a tier, since it is compared after them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct RankKey {
    tier: Tier,
    kind: u8,
    boost: Reverse<u8>,
    order: u32,
}

/// The index. See the module docs.
#[derive(Debug)]
pub struct SearchIndex {
    lang: Lang,
    entries: Vec<Entry>,
    /// Every word, folded, sorted.
    words: Vec<Box<str>>,
    /// Each word's length in characters.
    word_chars: Vec<u8>,
    /// Word `w`'s documents are `posting_docs[posting_starts[w]..posting_starts[w + 1]]`,
    /// sorted, with the best field each holds it in.
    posting_starts: Vec<u32>,
    posting_docs: Vec<u32>,
    posting_fields: Vec<Field>,
    /// Trigram `gram_keys[g]`'s words are `gram_words[gram_starts[g]..gram_starts[g + 1]]`.
    gram_keys: Vec<u64>,
    gram_starts: Vec<u32>,
    gram_words: Vec<u32>,
    /// Folded category to its documents, sorted.
    categories: BTreeMap<Box<str>, Vec<u32>>,
    /// The synonym phrases, longest first.
    phrases: Vec<Phrase>,
    skipped: usize,
}

impl SearchIndex {
    /// The index of `docs` in `lang`. A second document with an id already
    /// read, or one past [`MAX_DOCS`], is skipped and counted.
    pub fn build(docs: impl IntoIterator<Item = SearchDoc>, lang: &Lang) -> Self {
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        let mut sort_names = Vec::new();
        let mut vocab: HashMap<Box<str>, u32> = HashMap::new();
        let mut postings: Vec<(u32, u32, Field)> = Vec::new();
        let mut categories: BTreeMap<Box<str>, Vec<u32>> = BTreeMap::new();
        let mut skipped = 0;
        for doc in docs {
            if entries.len() >= MAX_DOCS || !seen.insert(doc.id.clone()) {
                skipped += 1;
                continue;
            }
            let at = entries.len() as u32;
            let name = doc
                .name
                .get(lang)
                .map(String::as_str)
                .or_else(|| doc.packages.first().map(PackageName::as_str))
                .unwrap_or_else(|| doc.id.text());
            let mut doc_words: HashMap<String, Field> = HashMap::new();
            for (field, text) in fields(&doc, name, lang) {
                for word in search_text::words(text) {
                    if word.len() > MAX_WORD_BYTES {
                        continue;
                    }
                    let full = doc_words.len() >= MAX_DOC_WORDS;
                    match doc_words.get_mut(&word) {
                        Some(best) => *best = (*best).min(field),
                        None if !full => {
                            doc_words.insert(word, field);
                        }
                        None => {}
                    }
                }
            }
            for (word, field) in doc_words {
                let next = vocab.len() as u32;
                let id = *vocab.entry(word.into_boxed_str()).or_insert(next);
                postings.push((id, at, field));
            }
            for category in &doc.categories {
                let docs = categories
                    .entry(search_text::fold(category).into_boxed_str())
                    .or_default();
                if docs.last() != Some(&at) {
                    docs.push(at);
                }
            }
            let name_words = search_text::tokens(name);
            sort_names.push(name_words.join(" "));
            let keys = std::iter::once(doc.id.text())
                .chain(doc.aliases.iter().map(AppId::as_str))
                .chain(doc.packages.iter().map(PackageName::as_str))
                .map(|key| search_text::fold(key).into_boxed_str())
                .collect();
            entries.push(Entry {
                id: doc.id,
                kind: doc.kind,
                boost: u8::from(doc.installed) + u8::from(doc.editorial),
                name: name_words.into_iter().map(String::into_boxed_str).collect(),
                keys,
                order: 0,
            });
        }

        // Ties break by folded name, then id.
        let mut by_name: Vec<usize> = (0..entries.len()).collect();
        by_name.sort_by(|&a, &b| {
            sort_names[a]
                .cmp(&sort_names[b])
                .then_with(|| entries[a].id.cmp(&entries[b].id))
        });
        for (order, at) in by_name.into_iter().enumerate() {
            entries[at].order = order as u32;
        }

        // The words in order, and each one's documents.
        let mut words: Vec<(Box<str>, u32)> = vocab.into_iter().collect();
        words.sort_unstable();
        let mut renumber = vec![0u32; words.len()];
        for (new, (_, old)) in words.iter().enumerate() {
            renumber[*old as usize] = new as u32;
        }
        let words: Vec<Box<str>> = words.into_iter().map(|(word, _)| word).collect();
        for posting in &mut postings {
            posting.0 = renumber[posting.0 as usize];
        }
        postings.sort_unstable_by_key(|&(word, doc, _)| (word, doc));
        let mut posting_starts = Vec::with_capacity(words.len() + 1);
        let mut at = 0;
        for word in 0..words.len() as u32 {
            posting_starts.push(at as u32);
            while at < postings.len() && postings[at].0 == word {
                at += 1;
            }
        }
        posting_starts.push(postings.len() as u32);

        // Trigrams of the words a typo can reach (3 characters or more).
        let word_chars: Vec<u8> = words
            .iter()
            .map(|word| word.chars().count().min(255) as u8)
            .collect();
        let mut grams: Vec<(u64, u32)> = Vec::new();
        for (id, word) in words.iter().enumerate() {
            if word_chars[id] >= 3 {
                let chars: Vec<char> = word.chars().collect();
                grams.extend(trigrams(&chars).into_iter().map(|gram| (gram, id as u32)));
            }
        }
        grams.sort_unstable();
        let mut gram_keys = Vec::new();
        let mut gram_starts = Vec::new();
        for (at, (gram, _)) in grams.iter().enumerate() {
            if gram_keys.last() != Some(gram) {
                gram_keys.push(*gram);
                gram_starts.push(at as u32);
            }
        }
        gram_starts.push(grams.len() as u32);

        let mut phrases: Vec<Phrase> = SYNONYMS
            .iter()
            .flat_map(|entry| {
                entry.phrases.iter().map(move |phrase| Phrase {
                    terms: search_text::tokens(phrase)
                        .into_iter()
                        .map(String::into_boxed_str)
                        .collect(),
                    entry,
                })
            })
            .filter(|phrase| !phrase.terms.is_empty())
            .collect();
        phrases.sort_by_key(|phrase| std::cmp::Reverse(phrase.terms.len()));

        Self {
            lang: lang.clone(),
            entries,
            words,
            word_chars,
            posting_starts,
            posting_docs: postings.iter().map(|&(_, doc, _)| doc).collect(),
            posting_fields: postings.iter().map(|&(_, _, field)| field).collect(),
            gram_keys,
            gram_starts,
            gram_words: grams.into_iter().map(|(_, word)| word).collect(),
            categories,
            phrases,
            skipped,
        }
    }

    /// The language the index was built for.
    pub fn lang(&self) -> &Lang {
        &self.lang
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Documents left out of the build: a repeated id, or past [`MAX_DOCS`].
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// The best `limit` results for `query` in each list (see the module
    /// docs). Text past [`SEARCH_QUERY_MAX`] bytes and terms past
    /// [`MAX_TERMS`] are ignored; a query with no word finds nothing.
    pub fn search(&self, query: &str, disclosure: Disclosure, limit: usize) -> Results {
        let mut end = query.len().min(SEARCH_QUERY_MAX);
        while !query.is_char_boundary(end) {
            end -= 1;
        }
        let mut terms = search_text::tokens(&query[..end]);
        terms.truncate(MAX_TERMS);
        if terms.is_empty() || self.entries.is_empty() {
            return Results::default();
        }
        let groups = self.groups(&terms);
        let mut scratch = vec![None; self.entries.len()];
        let mut term_hits: Vec<Vec<(u32, TermHit)>> = vec![Vec::new(); terms.len()];
        for at in groups.iter().flat_map(|group| group.terms.clone()) {
            term_hits[at] = self.term_hits(&terms[at], &mut scratch);
        }
        let synonym_docs: Vec<Vec<u32>> = groups
            .iter()
            .map(|group| {
                group
                    .synonym
                    .map_or_else(Vec::new, |s| self.synonym_docs(s))
            })
            .collect();

        // Every group must match: by its terms together, or its synonym.
        let mut matched: Option<Vec<(u32, Tier)>> = None;
        for (group, synonym) in groups.iter().zip(&synonym_docs) {
            let mut literal: Option<Vec<(u32, Tier)>> = None;
            for hits in &term_hits[group.terms.clone()] {
                let tiers = hits.iter().map(|&(doc, hit)| (doc, hit.tier)).collect();
                literal = Some(match literal {
                    None => tiers,
                    Some(before) => both(&before, &tiers),
                });
            }
            let synonym: Vec<(u32, Tier)> = synonym
                .iter()
                .map(|&doc| (doc, Tier::KeywordSynonym))
                .collect();
            let hits = either(&literal.unwrap_or_default(), &synonym);
            matched = Some(match matched {
                None => hits,
                Some(before) => both(&before, &hits),
            });
        }
        let matched = matched.unwrap_or_default();

        let whole = terms.join(" ");
        let (mut main, mut more): (Vec<Ranked>, Vec<Ranked>) = matched
            .iter()
            .map(|&(doc, tier)| {
                let entry = &self.entries[doc as usize];
                let tier = if entry.keys.iter().any(|key| **key == *whole)
                    || entry.name.iter().map(|word| &**word).eq(terms.iter())
                {
                    Tier::ExactName
                } else if name_with_typos(&entry.name, &terms) {
                    // A word or a prefix found elsewhere in the name still counts.
                    tier.min(Tier::ExactNameTypo)
                } else {
                    tier
                };
                let exact = tier == Tier::ExactName;
                let kind = match entry.kind {
                    Kind::Application => 0,
                    Kind::Tool => 1,
                    Kind::System if exact => 0,
                    Kind::System => 2,
                };
                Ranked {
                    key: RankKey {
                        tier,
                        kind,
                        boost: Reverse(entry.boost),
                        order: entry.order,
                    },
                    doc,
                    exact,
                }
            })
            .partition(|ranked| {
                ranked.exact || !self.entries[ranked.doc as usize].kind.is_system()
            });
        best_first(&mut main, limit);
        best_first(&mut more, limit);

        let hit = |ranked: Ranked| {
            let entry = &self.entries[ranked.doc as usize];
            Hit {
                id: entry.id.clone(),
                kind: entry.kind,
                tier: ranked.key.tier,
                exact_name: ranked.exact,
                why: match disclosure {
                    Disclosure::Basic => Vec::new(),
                    Disclosure::Advanced => {
                        self.why(ranked.doc, &terms, &groups, &term_hits, &synonym_docs)
                    }
                },
            }
        };
        Results {
            main: main.into_iter().map(hit).collect(),
            more: more.into_iter().map(hit).collect(),
            matched: matched.len(),
        }
    }

    /// The terms read in runs: a synonym phrase where one starts (the
    /// longest that fits), else one term. A run already read adds nothing
    /// to the AND and is left out.
    fn groups(&self, terms: &[String]) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        let mut at = 0;
        while at < terms.len() {
            let phrase = self.phrases.iter().find(|phrase| {
                let end = at + phrase.terms.len();
                end <= terms.len()
                    && phrase
                        .terms
                        .iter()
                        .map(|term| &**term)
                        .eq(terms[at..end].iter().map(String::as_str))
            });
            let len = phrase.map_or(1, |phrase| phrase.terms.len());
            let run = &terms[at..at + len];
            if !groups
                .iter()
                .any(|group| terms[group.terms.clone()] == *run)
            {
                groups.push(Group {
                    terms: at..at + len,
                    synonym: phrase.map(|phrase| phrase.entry),
                });
            }
            at += len;
        }
        groups
    }

    /// Each document `term` matches, sorted, with its best match.
    fn term_hits(&self, term: &str, scratch: &mut [Option<TermHit>]) -> Vec<(u32, TermHit)> {
        let mut touched = Vec::new();
        let mut add = |word: u32, how: How| {
            let range = self.posting_starts[word as usize] as usize
                ..self.posting_starts[word as usize + 1] as usize;
            for (&doc, &field) in self.posting_docs[range.clone()]
                .iter()
                .zip(&self.posting_fields[range])
            {
                let hit = TermHit {
                    tier: tier_of(field, how),
                    field,
                    how,
                    word,
                };
                match &mut scratch[doc as usize] {
                    slot @ None => {
                        touched.push(doc);
                        *slot = Some(hit);
                    }
                    Some(best) if hit.rank() < best.rank() => *best = hit,
                    Some(_) => {}
                }
            }
        };

        // The word itself, then the words it starts, in one sorted run.
        let start = self.words.partition_point(|word| **word < *term);
        let mut prefixes = 0;
        for (at, word) in self.words.iter().enumerate().skip(start) {
            if !word.starts_with(term) {
                break;
            }
            if **word == *term {
                add(at as u32, How::Exact);
            } else if prefixes < MAX_PREFIX_WORDS {
                prefixes += 1;
                add(at as u32, How::Prefix);
            } else {
                break;
            }
        }

        let chars: Vec<char> = term.chars().collect();
        let edits = max_edits(chars.len());
        if edits > 0 && term.len() <= MAX_WORD_BYTES {
            for word in self.typo_words(&chars, edits) {
                if !self.words[word as usize].starts_with(term) {
                    add(word, How::Typo);
                }
            }
        }

        touched.sort_unstable();
        touched
            .into_iter()
            .map(|doc| (doc, scratch[doc as usize].take().expect("touched")))
            .collect()
    }

    /// The words within `edits` of `chars`: those sharing enough trigrams
    /// with it (the [`MAX_TYPO_WORDS`] sharing the most), checked one by one.
    fn typo_words(&self, chars: &[char], edits: usize) -> Vec<u32> {
        let grams = trigrams(chars);
        let needed = shared_needed(grams.len(), edits);
        let mut shared = vec![0u16; self.words.len()];
        let mut seen = Vec::new();
        for gram in &grams {
            let Ok(at) = self.gram_keys.binary_search(gram) else {
                continue;
            };
            let range = self.gram_starts[at] as usize..self.gram_starts[at + 1] as usize;
            for &word in &self.gram_words[range] {
                let count = &mut shared[word as usize];
                if *count == 0 {
                    seen.push(word);
                }
                *count += 1;
            }
        }
        let mut candidates: Vec<(u16, u32)> = seen
            .into_iter()
            .filter(|&word| {
                usize::from(shared[word as usize]) >= needed
                    && usize::from(self.word_chars[word as usize]).abs_diff(chars.len()) <= edits
            })
            .map(|word| (shared[word as usize], word))
            .collect();
        candidates.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        candidates.truncate(MAX_TYPO_WORDS);
        candidates
            .into_iter()
            .filter(|&(_, word)| {
                let other: Vec<char> = self.words[word as usize].chars().collect();
                distance_within(chars, &other, edits).is_some()
            })
            .map(|(_, word)| word)
            .collect()
    }

    /// The documents any target of `synonym` reaches, sorted.
    fn synonym_docs(&self, synonym: &Synonym) -> Vec<u32> {
        let mut docs: Vec<u32> = synonym
            .targets
            .iter()
            .flat_map(|target| self.target_docs(target))
            .collect();
        docs.sort_unstable();
        docs.dedup();
        docs
    }

    /// The documents `target` reaches, sorted.
    fn target_docs(&self, target: &Target) -> Vec<u32> {
        let category = |name: &str| {
            self.categories
                .get(search_text::fold(name).as_str())
                .cloned()
                .unwrap_or_default()
        };
        match target {
            Target::Category(name) => category(name),
            Target::AllCategories(names) => names
                .iter()
                .map(|name| category(name))
                .reduce(|a, b| {
                    a.into_iter()
                        .filter(|doc| b.binary_search(doc).is_ok())
                        .collect()
                })
                .unwrap_or_default(),
            Target::Keyword(word) => {
                let word = search_text::fold(word);
                let Ok(at) = self
                    .words
                    .binary_search_by(|probe| (**probe).cmp(word.as_str()))
                else {
                    return Vec::new();
                };
                let range = self.posting_starts[at] as usize..self.posting_starts[at + 1] as usize;
                self.posting_docs[range.clone()]
                    .iter()
                    .zip(&self.posting_fields[range])
                    .filter(|(_, field)| **field <= Field::Job)
                    .map(|(doc, _)| *doc)
                    .collect()
            }
        }
    }

    /// Why `doc` matched: per group, its synonym when that ranks better than
    /// its terms, else each term's best match.
    fn why(
        &self,
        doc: u32,
        terms: &[String],
        groups: &[Group],
        term_hits: &[Vec<(u32, TermHit)>],
        synonym_docs: &[Vec<u32>],
    ) -> Vec<Why> {
        let find = |hits: &[(u32, TermHit)]| {
            hits.binary_search_by_key(&doc, |(at, _)| *at)
                .ok()
                .map(|at| hits[at].1)
        };
        let mut why = Vec::new();
        for (group, synonyms) in groups.iter().zip(synonym_docs) {
            let literal: Option<Vec<TermHit>> = term_hits[group.terms.clone()]
                .iter()
                .map(|hits| find(hits))
                .collect();
            let literal_tier = literal
                .as_ref()
                .and_then(|hits| hits.iter().map(|hit| hit.tier).max());
            let by_synonym = synonyms.binary_search(&doc).is_ok()
                && literal_tier.is_none_or(|tier| tier > Tier::KeywordSynonym);
            match (group.synonym, literal) {
                (Some(synonym), _) if by_synonym => {
                    let target = synonym
                        .targets
                        .iter()
                        .find(|target| self.target_docs(target).binary_search(&doc).is_ok())
                        .expect("a synonym document has a target");
                    let (field, word) = match target {
                        Target::Category(name) => (Field::Category, name.to_string()),
                        Target::AllCategories(names) => (Field::Category, names.join("+")),
                        Target::Keyword(word) => (Field::Keyword, word.to_string()),
                    };
                    why.push(Why {
                        term: terms[group.terms.clone()].join(" "),
                        field,
                        word,
                        how: How::Synonym,
                    });
                }
                (_, Some(hits)) => {
                    for (term, hit) in terms[group.terms.clone()].iter().zip(hits) {
                        why.push(Why {
                            term: term.clone(),
                            field: hit.field,
                            word: self.words[hit.word as usize].to_string(),
                            how: hit.how,
                        });
                    }
                }
                (_, None) => unreachable!("a matched group has its terms or its synonym"),
            }
        }
        why
    }

    /// About how many bytes of heap the index holds (allocations counted by
    /// capacity, without the allocator's own overhead).
    pub fn heap_bytes(&self) -> usize {
        let boxed = |items: &[Box<str>]| {
            size_of_val(items) + items.iter().map(|item| item.len()).sum::<usize>()
        };
        let entries = self.entries.capacity() * size_of::<Entry>()
            + self
                .entries
                .iter()
                .map(|entry| entry.id.text().len() + boxed(&entry.name) + boxed(&entry.keys))
                .sum::<usize>();
        let categories = self
            .categories
            .iter()
            .map(|(name, docs)| name.len() + docs.capacity() * 4 + 3 * size_of::<usize>())
            .sum::<usize>();
        entries
            + self.words.capacity() * size_of::<Box<str>>()
            + self.words.iter().map(|word| word.len()).sum::<usize>()
            + self.word_chars.capacity()
            + self.posting_starts.capacity() * 4
            + self.posting_docs.capacity() * 4
            + self.posting_fields.capacity() * size_of::<Field>()
            + self.gram_keys.capacity() * 8
            + self.gram_starts.capacity() * 4
            + self.gram_words.capacity() * 4
            + categories
            + self.phrases.capacity() * size_of::<Phrase>()
            + self
                .phrases
                .iter()
                .map(|phrase| boxed(&phrase.terms))
                .sum::<usize>()
    }
}

/// The fields of `doc` in `lang`, strongest first, `name` standing for its
/// name.
fn fields<'a>(doc: &'a SearchDoc, name: &'a str, lang: &Lang) -> Vec<(Field, &'a str)> {
    let mut fields = vec![(Field::Name, name), (Field::Id, doc.id.text())];
    fields.extend(doc.aliases.iter().map(|alias| (Field::Id, alias.as_str())));
    fields.extend(
        doc.packages
            .iter()
            .map(|name| (Field::Package, name.as_str())),
    );
    let list = |field: Field, list: Option<&'a Vec<String>>| {
        list.into_iter()
            .flatten()
            .map(move |item| (field, item.as_str()))
    };
    fields.extend(list(Field::Keyword, doc.keywords.get(lang)));
    fields.extend(list(Field::Job, doc.jobs.get(lang)));
    fields.extend(
        doc.summary
            .get(lang)
            .map(|text| (Field::Summary, text.as_str())),
    );
    fields.extend(
        doc.tagline
            .get(lang)
            .map(|text| (Field::Tagline, text.as_str())),
    );
    fields
}

/// The tier of a match in `field` made `how`.
fn tier_of(field: Field, how: How) -> Tier {
    use Tier::*;
    let tiers = match field {
        Field::Name => [NameWord, NamePrefix, NameTypo],
        Field::Id | Field::Package => [AliasWord, AliasPrefix, AliasTypo],
        Field::Keyword | Field::Category | Field::Job => [KeywordWord, KeywordPrefix, KeywordTypo],
        Field::Summary | Field::Tagline => [SummaryWord, SummaryPrefix, SummaryTypo],
    };
    match how {
        How::Exact => tiers[0],
        How::Prefix => tiers[1],
        How::Typo => tiers[2],
        How::Synonym => KeywordSynonym,
    }
}

/// Whether `terms` are `name`'s words one for one, each exact or within its
/// typo bound.
fn name_with_typos(name: &[Box<str>], terms: &[String]) -> bool {
    name.len() == terms.len()
        && name.iter().zip(terms).all(|(word, term)| {
            if **word == **term {
                return true;
            }
            let term: Vec<char> = term.chars().collect();
            let word: Vec<char> = word.chars().collect();
            distance_within(&term, &word, max_edits(term.len())).is_some()
        })
}

/// The documents in both sorted lists, with the weaker tier.
/// Lower tiers are better, so the weaker of two is their `max`.
fn both(a: &[(u32, Tier)], b: &[(u32, Tier)]) -> Vec<(u32, Tier)> {
    let mut out = Vec::with_capacity(a.len().min(b.len()));
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                out.push((a[i].0, a[i].1.max(b[j].1)));
                i += 1;
                j += 1;
            }
        }
    }
    out
}

/// The documents in either sorted list, with the better tier.
fn either(a: &[(u32, Tier)], b: &[(u32, Tier)]) -> Vec<(u32, Tier)> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        let order = match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) => x.0.cmp(&y.0),
            (Some(_), None) => std::cmp::Ordering::Less,
            _ => std::cmp::Ordering::Greater,
        };
        match order {
            std::cmp::Ordering::Less => {
                out.push(a[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(b[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                out.push((a[i].0, a[i].1.min(b[j].1)));
                i += 1;
                j += 1;
            }
        }
    }
    out
}

/// `ranked`'s best `limit`, in order (keys are unique: each holds the
/// document's place in name order).
fn best_first(ranked: &mut Vec<Ranked>, limit: usize) {
    if ranked.len() > limit {
        if limit == 0 {
            ranked.clear();
            return;
        }
        ranked.select_nth_unstable_by_key(limit - 1, |ranked| ranked.key);
        ranked.truncate(limit);
    }
    ranked.sort_unstable_by_key(|ranked| ranked.key);
}
