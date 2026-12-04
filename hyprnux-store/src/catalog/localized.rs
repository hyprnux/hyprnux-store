//! Text per language, with fallback.
//!
//! AppStream repeats a localized field once per `xml:lang`, plus once
//! without one (the untranslated value, English in practice); the editorial
//! data gives a map from language to text with English required. A
//! [`Localized`] holds both shapes, and [`Localized::get`] walks one
//! fallback order, so no caller invents its own: the language asked for,
//! each shorter form of it (`fr-CA`, then `fr`), the untranslated value,
//! then `en`. Nothing else: a field never falls back to an arbitrary
//! language, and when none of these exists the caller moves on to its next
//! source for the field.
//!
//! Reading never fails on one bad entry: a tag [`Lang`] refuses (a POSIX
//! modifier such as `sr@latin`) or a second value for one language is
//! skipped and counted ([`Localized::skipped`]), and the rest of the field
//! is kept.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ident::IdentError;

/// Longest [`Lang`]: far more than any real tag (`zh-Hant-TW`,
/// `ca-valencia`).
pub const LANG_MAX: usize = 64;

/// The JSON key of the untranslated value. No [`Lang`] can be spelled so: a
/// language subtag has two or three letters.
pub const UNTRANSLATED: &str = "C";

/// A language tag, in its canonical spelling: subtags joined by `-` (a `_`
/// is read as one), the language lowercase, a four-letter script `Title`, a
/// two-letter region `UPPER`, anything else lowercase. The first subtag has
/// two or three ASCII letters, each other one one to eight ASCII letters or
/// digits; at most [`LANG_MAX`] bytes. A POSIX modifier (`sr@latin`) is not
/// a tag.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Lang(String);

impl Lang {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The tag without its last subtag (`fr-CA` gives `fr`), `None` for a
    /// bare language.
    pub fn parent(&self) -> Option<Lang> {
        self.0
            .rsplit_once('-')
            .map(|(parent, _)| Self(parent.to_string()))
    }
}

impl FromStr for Lang {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        if text.is_empty() {
            return Err(IdentError::Empty);
        }
        if text.len() > LANG_MAX {
            return Err(IdentError::TooLong { max: LANG_MAX });
        }
        if let Some(bad) = text
            .chars()
            .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
        {
            return Err(IdentError::BadChar(bad));
        }
        let mut canonical = Vec::new();
        for (index, subtag) in text.split(['-', '_']).enumerate() {
            if subtag.is_empty() || subtag.len() > 8 {
                return Err(IdentError::EmptyPart);
            }
            let lower = subtag.to_ascii_lowercase();
            let alpha = subtag.chars().all(|c| c.is_ascii_alphabetic());
            canonical.push(match (index, subtag.len()) {
                (0, 2 | 3) if alpha => lower,
                (0, _) => return Err(IdentError::BadStart(subtag.chars().next().unwrap())),
                (_, 4) if alpha => {
                    let mut title = lower;
                    title[..1].make_ascii_uppercase();
                    title
                }
                (_, 2) if alpha => subtag.to_ascii_uppercase(),
                _ => lower,
            });
        }
        Ok(Self(canonical.join("-")))
    }
}

impl TryFrom<String> for Lang {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<Lang> for String {
    fn from(lang: Lang) -> String {
        lang.0
    }
}

impl fmt::Display for Lang {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One field in several languages: the untranslated value and the
/// translations. In JSON, one object from language to value, the
/// untranslated value under [`UNTRANSLATED`] (sorted first).
#[derive(Debug, Clone)]
pub struct Localized<T = String> {
    untranslated: Option<T>,
    translations: BTreeMap<Lang, T>,
    /// Entries left out while reading: a trace of the input, not part of
    /// the value, so equality ignores it and JSON does not hold it.
    skipped: usize,
}

impl<T> Default for Localized<T> {
    fn default() -> Self {
        Self {
            untranslated: None,
            translations: BTreeMap::new(),
            skipped: 0,
        }
    }
}

impl<T: PartialEq> PartialEq for Localized<T> {
    fn eq(&self, other: &Self) -> bool {
        self.untranslated == other.untranslated && self.translations == other.translations
    }
}

impl<T: Eq> Eq for Localized<T> {}

impl<T> Localized<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Only an untranslated value.
    pub fn untranslated(value: T) -> Self {
        Self {
            untranslated: Some(value),
            ..Self::default()
        }
    }

    /// Reads `(tag, value)` entries as AppStream gives them, `None` for the
    /// value without `xml:lang`. A tag is read in any spelling [`Lang`]
    /// accepts (`pt_BR` is `pt-BR`); a tag it refuses, or a second value for
    /// one language, is skipped and counted, the first value kept.
    pub fn from_tagged<S: AsRef<str>>(entries: impl IntoIterator<Item = (Option<S>, T)>) -> Self {
        let mut localized = Self::new();
        for (tag, value) in entries {
            localized.read_entry(tag.as_ref().map(AsRef::as_ref), value);
        }
        localized
    }

    /// How many entries reading left out ([`Localized::from_tagged`]).
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// The same field with each value mapped through `f`, the count of
    /// skipped entries kept.
    pub fn map<U>(&self, mut f: impl FnMut(&T) -> U) -> Localized<U> {
        Localized {
            untranslated: self.untranslated.as_ref().map(&mut f),
            translations: self
                .translations
                .iter()
                .map(|(lang, value)| (lang.clone(), f(value)))
                .collect(),
            skipped: self.skipped,
        }
    }

    fn read_entry(&mut self, tag: Option<&str>, value: T) {
        let lang = match tag.map(str::parse::<Lang>) {
            None => None,
            Some(Ok(lang)) => Some(lang),
            Some(Err(_)) => {
                self.skipped += 1;
                return;
            }
        };
        let taken = match &lang {
            None => self.untranslated.is_some(),
            Some(lang) => self.translations.contains_key(lang),
        };
        if taken {
            self.skipped += 1;
        } else {
            self.set(lang, value);
        }
    }

    /// With `value` for `lang` (`None`: the untranslated value), replacing
    /// what was there.
    pub fn with(mut self, lang: Option<Lang>, value: T) -> Self {
        self.set(lang, value);
        self
    }

    pub fn set(&mut self, lang: Option<Lang>, value: T) {
        match lang {
            Some(lang) => {
                self.translations.insert(lang, value);
            }
            None => self.untranslated = Some(value),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.untranslated.is_none() && self.translations.is_empty()
    }

    /// Keeps only what [`get`](Self::get) can give for `wanted`: `wanted`,
    /// its shorter forms, the untranslated value and `en`. A catalog keeps
    /// about a hundred languages per field; the store shows one.
    pub fn retain_for(&mut self, wanted: &Lang) {
        let mut kept = Vec::new();
        let mut lang = Some(wanted.clone());
        while let Some(tag) = lang {
            lang = tag.parent();
            kept.push(tag);
        }
        kept.push(Lang("en".to_string()));
        self.translations.retain(|lang, _| kept.contains(lang));
    }

    /// Whether [`get`](Self::get) gives text in `wanted`'s own language: a
    /// translation for it or for a shorter form of it or, when `wanted` is
    /// English, the untranslated value (AppStream's is English).
    pub fn speaks(&self, wanted: &Lang) -> bool {
        let mut lang = Some(wanted.clone());
        let mut bare = wanted.clone();
        while let Some(tag) = lang {
            if self.translations.contains_key(&tag) {
                return true;
            }
            lang = tag.parent();
            bare = tag;
        }
        bare.as_str() == "en" && self.untranslated.is_some()
    }

    /// The value for `wanted`: `wanted`, each shorter form of it, the
    /// untranslated value, then `en`; `None` when there is none of them.
    pub fn get(&self, wanted: &Lang) -> Option<&T> {
        let mut lang = Some(wanted.clone());
        while let Some(tag) = lang {
            if let Some(value) = self.translations.get(&tag) {
                return Some(value);
            }
            lang = tag.parent();
        }
        self.untranslated
            .as_ref()
            .or_else(|| self.translations.get(&Lang("en".to_string())))
    }
}

impl<T: Serialize> Serialize for Localized<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let count = self.translations.len() + usize::from(self.untranslated.is_some());
        let mut map = serializer.serialize_map(Some(count))?;
        if let Some(value) = &self.untranslated {
            map.serialize_entry(UNTRANSLATED, value)?;
        }
        for (lang, value) in &self.translations {
            map.serialize_entry(lang.as_str(), value)?;
        }
        map.end()
    }
}

/// Reads the JSON object with the rule of [`Localized::from_tagged`]: keys
/// come in byte order, so of `pt-BR` and `pt_BR` the canonical one is kept.
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Localized<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = BTreeMap::<String, T>::deserialize(deserializer)?;
        Ok(Self::from_tagged(raw.into_iter().map(|(key, value)| {
            ((key != UNTRANSLATED).then_some(key), value)
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lang(text: &str) -> Lang {
        text.parse().unwrap()
    }

    #[test]
    fn language_tags_take_their_canonical_spelling() {
        for (raw, canonical) in [
            ("fr", "fr"),
            ("FR", "fr"),
            ("pt_BR", "pt-BR"),
            ("pt-br", "pt-BR"),
            ("zh-hant-tw", "zh-Hant-TW"),
            ("be-Cyrl", "be-Cyrl"),
            ("ca-valencia", "ca-valencia"),
            ("es-419", "es-419"),
            ("ast", "ast"),
        ] {
            assert_eq!(lang(raw).as_str(), canonical, "{raw}");
        }
        for bad in [
            "", "C", "f", "fren", "1a", "sr@latin", "fr-", "fr--CA", "fr CA", "-fr",
        ] {
            assert!(bad.parse::<Lang>().is_err(), "{bad:?}");
        }
        assert!("fr-abcdefghi".parse::<Lang>().is_err());
        assert_eq!(lang("zh-Hant-TW").parent(), Some(lang("zh-Hant")));
        assert_eq!(lang("fr").parent(), None);
    }

    #[test]
    fn a_lookup_falls_back_to_the_shorter_tag_then_untranslated_then_english() {
        let text = Localized::untranslated("Web browser")
            .with(Some(lang("fr")), "Navigateur web")
            .with(Some(lang("pt-BR")), "Navegador");
        assert_eq!(text.get(&lang("fr")), Some(&"Navigateur web"));
        assert_eq!(text.get(&lang("fr-CA")), Some(&"Navigateur web"));
        assert_eq!(text.get(&lang("pt-BR")), Some(&"Navegador"));
        // `pt` alone does not reach `pt-BR`: only shorter forms are tried.
        assert_eq!(text.get(&lang("pt")), Some(&"Web browser"));
        assert_eq!(text.get(&lang("de")), Some(&"Web browser"));

        // The editorial shape: no untranslated value, English required.
        let editorial = Localized::new()
            .with(Some(lang("en")), "Browse freely")
            .with(Some(lang("fr")), "Naviguez librement");
        assert_eq!(editorial.get(&lang("de")), Some(&"Browse freely"));
        assert_eq!(editorial.get(&lang("en-GB")), Some(&"Browse freely"));

        // A missing locale and no fallback: nothing, never another language.
        let french_only = Localized::new().with(Some(lang("fr")), "Seulement en français");
        assert_eq!(french_only.get(&lang("de")), None);
        assert_eq!(Localized::<&str>::new().get(&lang("fr")), None);
        assert!(Localized::<&str>::new().is_empty() && !french_only.is_empty());
    }

    #[test]
    fn a_localized_field_is_one_json_object_untranslated_first() {
        let text = Localized::untranslated("Firefox".to_string())
            .with(Some(lang("fr")), "Firefox".to_string())
            .with(Some(lang("ar")), "فايرفوكس".to_string());
        let json = serde_json::to_string(&text).unwrap();
        assert_eq!(json, r#"{"C":"Firefox","ar":"فايرفوكس","fr":"Firefox"}"#);
        assert_eq!(serde_json::from_str::<Localized>(&json).unwrap(), text);
        assert_eq!(
            serde_json::to_string(&Localized::<String>::new()).unwrap(),
            "{}"
        );
        // A refused key costs only itself: the rest of the field is read.
        let read: Localized = serde_json::from_str(
            r#"{"C":"Maps","":"x","pt-BR":"Mapas","pt_BR":"y","sr@latin":"Mape"}"#,
        )
        .unwrap();
        assert_eq!(
            read,
            Localized::untranslated("Maps".to_string()).with(Some(lang("pt-BR")), "Mapas".into())
        );
        assert_eq!(read.skipped(), 3);
        assert_eq!(
            serde_json::to_string(&read).unwrap(),
            r#"{"C":"Maps","pt-BR":"Mapas"}"#
        );
    }

    #[test]
    fn a_refused_tag_is_skipped_and_counted_without_failing_the_field() {
        let text = Localized::from_tagged([
            (None, "Maps"),
            (Some("sr@latin"), "Mape"),
            (Some("sr"), "Мапе"),
            (Some("pt_BR"), "Mapas"),
            (Some("pt-BR"), "Mapas de novo"),
            (None, "Maps again"),
        ]);
        assert_eq!(text.skipped(), 3);
        assert_eq!(text.get(&lang("sr")), Some(&"Мапе"));
        assert_eq!(text.get(&lang("pt-BR")), Some(&"Mapas"));
        assert_eq!(text.get(&lang("de")), Some(&"Maps"));
        assert_eq!(Localized::<&str>::from_tagged::<&str>([]).skipped(), 0);
    }

    #[test]
    fn keeping_one_language_keeps_every_answer_it_gives() {
        let full = Localized::untranslated("Maps")
            .with(Some(lang("en")), "Maps (en)")
            .with(Some(lang("fr")), "Cartes")
            .with(Some(lang("fr-CA")), "Cartes (CA)")
            .with(Some(lang("de")), "Karten")
            .with(Some(lang("pt-BR")), "Mapas");
        let mut kept = full.clone();
        kept.retain_for(&lang("fr-CA"));
        assert_eq!(
            kept,
            Localized::untranslated("Maps")
                .with(Some(lang("en")), "Maps (en)")
                .with(Some(lang("fr")), "Cartes")
                .with(Some(lang("fr-CA")), "Cartes (CA)")
        );
        for wanted in ["fr-CA", "fr"] {
            assert_eq!(kept.get(&lang(wanted)), full.get(&lang(wanted)), "{wanted}");
        }
        // English stays as the last fallback when there is no untranslated
        // value.
        let mut editorial = Localized::new()
            .with(Some(lang("en")), "Browse")
            .with(Some(lang("it")), "Naviga");
        editorial.retain_for(&lang("de"));
        assert_eq!(editorial.get(&lang("de")), Some(&"Browse"));
        assert_eq!(editorial, Localized::new().with(Some(lang("en")), "Browse"));
    }
}
