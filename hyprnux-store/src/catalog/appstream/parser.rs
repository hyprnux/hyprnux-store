//! The event loop: quick-xml's pull reader over the guarded input
//! ([`input`](super::input)), the document's own rules (one `<components>`
//! root, no DTD, the five entities), and one [`Builder`] per component,
//! which keeps only the fields of the subset and drops the component on the
//! first bound it breaks.

use std::borrow::Cow;
use std::io::{BufReader, Read};
use std::mem::{size_of, size_of_val};
use std::sync::Arc;

use quick_xml::errors::{Error as XmlError, IllFormedError, SyntaxError};
use quick_xml::escape::{resolve_predefined_entity, EscapeError};
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::Reader;

use super::component::{ContentRating, DesktopId, OriginName, RawUrl, Screenshot, ScreenshotImage};
use super::icon::{CachedIcon, Icon, IconName, LocalIcon, Origin, RemoteIcon};
use super::input::{self, Shared, Stop, READ_BUFFER};
use super::rich::{is_space, Inline, RichBlock, RichBuilder, RichText};
use super::{
    Collection, CollectionError, Component, ComponentKind, DropReason, ImageKind, SkipReason,
    Tally, Truncation, Urls, MAX_ATTRIBUTES, MAX_ATTRIBUTE_BYTES, MAX_COMPONENTS,
    MAX_COMPONENT_BYTES, MAX_COMPONENT_DEPTH, MAX_DOCUMENT_DEPTH, MAX_ICON_SCALE, MAX_ITEMS,
    MAX_KEYWORDS, MAX_PROVIDES, MAX_SCREENSHOTS, MAX_SIDE_PX, MAX_TEXT_BYTES, MAX_URL_BYTES,
    MAX_VARIANTS,
};
use crate::catalog::budget::RetainedBudget;
use crate::catalog::{Lang, Localized};
use crate::ident::{AppId, FlatpakRef, PackageName};
use crate::invisible::is_invisible;

/// Reads one AppStream collection, plain XML or gzip'd (told apart by the
/// gzip magic bytes, never by a file name). `origin` is what the caller
/// trusts about it: the folders its local icons may be in.
///
/// A component that breaks a bound or the subset's structure is skipped and
/// counted; reading that stops early (the size cap, the component cap, the
/// input's end) keeps the components read so far and says why in
/// [`Collection::truncated`]. Only a problem of the whole document is an
/// error (see [`CollectionError`]).
///
/// This is [`parse_budgeted`] with a budget nothing exceeds: use that one
/// wherever the catalog's retained bytes are bounded across sources.
pub fn parse(source: impl Read, origin: &Origin) -> Result<Collection, CollectionError> {
    parse_budgeted(source, origin, &mut RetainedBudget::unlimited())
}

/// [`parse`], each component it keeps taking the bytes it retains from
/// `budget`. The first component that does not fit stops the
/// reading: it and everything after it are left out, the components before
/// it are kept, and the collection is [`Truncation::Budget`] (what the
/// document goes on to hold is never read). What was taken stays taken: the
/// caller shares one budget among the collections of a catalog and gives the
/// rest to its search index.
///
/// When `budget` names a language ([`RetainedBudget::keep_language`]), a
/// component keeps only the text the store can show in it, and what is not
/// kept is dropped before the component is counted: the budget is taken from
/// what stays in memory, not from every translation the document carries
/// (what [`Component::retain_language`] would leave, counted as such). The
/// values of another language are not counted in [`Collection::dropped`]
/// either, as `retain_language` does not.
pub fn parse_budgeted(
    source: impl Read,
    origin: &Origin,
    budget: &mut RetainedBudget,
) -> Result<Collection, CollectionError> {
    let (input, shared) = input::open(source).map_err(|err| CollectionError::Io(Arc::new(err)))?;
    let mut reader = Reader::from_reader(BufReader::with_capacity(READ_BUFFER, input));
    let config = reader.config_mut();
    config.check_comments = true;
    config.check_end_names = true;
    config.expand_empty_elements = false;
    config.trim_text(false);

    let mut document = Document::new(origin, budget);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let event = reader.read_event_into(&mut buf);
        let position = reader.buffer_position();
        shared.set_event_end(position);
        let event = match event {
            Ok(event) => event,
            Err(err) => {
                document.truncate(failure(err, &shared, position)?);
                break;
            }
        };
        if document.event(event, position)? == Flow::Stop {
            break;
        }
    }
    document.finish()
}

/// What a reader error means: a truncation (`Ok`), or the document's error.
/// `position` is the reader's, after the error.
fn failure(err: XmlError, shared: &Shared, position: u64) -> Result<Truncation, CollectionError> {
    // The input ended inside a tag, a comment, a CDATA section, a
    // declaration, a DOCTYPE or a reference: a cut, once every byte was read.
    let end = match err {
        // The reader stops before the `!` of a `<!` it cannot tell.
        XmlError::Syntax(SyntaxError::InvalidBangMarkup) => Some(position + 1),
        XmlError::Syntax(_) | XmlError::IllFormed(IllFormedError::UnclosedReference) => {
            Some(position)
        }
        _ => None,
    };
    if end.is_some_and(|end| shared.consumed(end)) {
        return Ok(Truncation::EndOfInput);
    }
    Err(match err {
        XmlError::Io(io) => match shared.stop() {
            Some(Stop::Size) => return Ok(Truncation::Size),
            Some(Stop::CutCharacter) => return Ok(Truncation::EndOfInput),
            Some(Stop::Bomb) => CollectionError::Bomb,
            Some(Stop::Token) => CollectionError::TokenTooLong,
            Some(Stop::Encoding) => CollectionError::Encoding,
            None if shared.is_gzip() && !shared.source_failed() => CollectionError::Gzip(io),
            None => CollectionError::Io(io),
        },
        XmlError::Encoding(_) => CollectionError::Encoding,
        XmlError::Escape(EscapeError::UnrecognizedEntity(..)) => CollectionError::Entity,
        err => malformed(&err),
    })
}

fn malformed(err: &dyn std::fmt::Display) -> CollectionError {
    CollectionError::Malformed(err.to_string())
}

/// Whether XML 1.0 allows `c` in a document (its `Char` production).
fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
}

/// The text a reference stands for: a character reference, or one of the
/// five predefined entities. Any other entity refuses the document.
fn resolve(reference: &BytesRef<'_>) -> Result<Cow<'static, str>, CollectionError> {
    match reference.resolve_char_ref() {
        Ok(Some(c)) if is_xml_char(c) => Ok(Cow::Owned(c.to_string())),
        Ok(Some(_)) => Err(CollectionError::Malformed(
            "a character reference to a character XML forbids".into(),
        )),
        Err(err) => Err(malformed(&err)),
        Ok(None) => {
            let name = reference.decode().map_err(|_| CollectionError::Encoding)?;
            resolve_predefined_entity(&name)
                .map(Cow::Borrowed)
                .ok_or(CollectionError::Entity)
        }
    }
}

/// An element's attributes, unescaped. Every attribute is read (so the
/// entity rule holds everywhere), but only those within the bounds are
/// kept; `over` says one was not.
#[derive(Debug, Default)]
struct Attributes {
    values: Vec<(Box<[u8]>, String)>,
    over: bool,
}

impl Attributes {
    fn read(start: &BytesStart<'_>) -> Result<Self, CollectionError> {
        let mut attributes = Self::default();
        // Checked: a repeated attribute is a well-formedness error.
        for attribute in start.attributes() {
            let attribute = attribute.map_err(|err| malformed(&err))?;
            let value = attribute.unescape_value().map_err(|err| match err {
                XmlError::Escape(EscapeError::UnrecognizedEntity(..)) => CollectionError::Entity,
                XmlError::Encoding(_) => CollectionError::Encoding,
                err => malformed(&err),
            })?;
            if !value.chars().all(is_xml_char) {
                return Err(CollectionError::Malformed(
                    "a character reference to a character XML forbids".into(),
                ));
            }
            if attributes.values.len() == MAX_ATTRIBUTES
                || attribute.value.len() > MAX_ATTRIBUTE_BYTES
            {
                attributes.over = true;
                continue;
            }
            attributes
                .values
                .push((attribute.key.as_ref().into(), value.into_owned()));
        }
        Ok(attributes)
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(found, _)| **found == *key.as_bytes())
            .map(|(_, value)| value.trim())
    }

    fn owned(&self, key: &str) -> Option<String> {
        self.get(key).map(str::to_string)
    }

    fn lang(&self) -> Option<String> {
        self.owned("xml:lang")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Next,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Before the root element.
    Prolog,
    Root,
    /// After it: only comments, processing instructions and whitespace.
    Epilog,
}

/// The document being read.
struct Document<'o, 'b> {
    origin: &'o Origin,
    /// What the components kept so far, and the next ones, are taken from.
    budget: &'b mut RetainedBudget,
    /// The languages the components keep text in, when the budget names
    /// one (see [`kept_languages`]).
    keep: Option<Arc<[Lang]>>,
    /// No event read yet.
    first: bool,
    phase: Phase,
    /// Open elements, `<components>` being 1.
    depth: usize,
    collection_origin: Option<OriginName>,
    /// The component being read.
    current: Option<Builder<'o>>,
    /// Components met, kept or not.
    seen: usize,
    components: Vec<Component>,
    skipped: Tally<SkipReason>,
    dropped: Tally<DropReason>,
    truncated: Option<Truncation>,
}

impl<'o, 'b> Document<'o, 'b> {
    fn new(origin: &'o Origin, budget: &'b mut RetainedBudget) -> Self {
        let keep = budget
            .language()
            .map(|lang| Arc::<[Lang]>::from(kept_languages(lang)));
        Self {
            origin,
            budget,
            keep,
            first: true,
            phase: Phase::Prolog,
            depth: 0,
            collection_origin: None,
            current: None,
            seen: 0,
            components: Vec::new(),
            skipped: Tally::default(),
            dropped: Tally::default(),
            truncated: None,
        }
    }

    fn truncate(&mut self, why: Truncation) {
        self.truncated.get_or_insert(why);
    }

    fn event(&mut self, event: Event<'_>, position: u64) -> Result<Flow, CollectionError> {
        let first = std::mem::replace(&mut self.first, false);
        match event {
            Event::DocType(_) => Err(CollectionError::Doctype),
            Event::Decl(decl) => {
                if self.phase != Phase::Prolog || self.depth > 0 {
                    return Err(CollectionError::Malformed(
                        "an XML declaration after the start".into(),
                    ));
                }
                // UTF-8 is the only encoding read; a declaration naming
                // another one is refused even when the bytes happen to be
                // ASCII.
                match decl.encoding() {
                    None => Ok(Flow::Next),
                    Some(Ok(name)) if name.eq_ignore_ascii_case(b"utf-8") => Ok(Flow::Next),
                    Some(_) => Err(CollectionError::Encoding),
                }
            }
            Event::PI(_) | Event::Comment(_) => Ok(Flow::Next),
            Event::Start(start) => self.start(&start, position, false),
            Event::Empty(start) => self.start(&start, position, true),
            Event::End(_) => Ok(self.end(position)),
            Event::Text(text) => {
                let text = text.decode().map_err(|_| CollectionError::Encoding)?;
                // quick-xml without its `encoding` feature hands a UTF-8 byte
                // order mark over as text.
                match first {
                    true => self.text(text.strip_prefix('\u{feff}').unwrap_or(&text)),
                    false => self.text(&text),
                }
            }
            Event::CData(data) => {
                let text = data.decode().map_err(|_| CollectionError::Encoding)?;
                self.text(&text)
            }
            Event::GeneralRef(reference) => {
                let text = resolve(&reference)?;
                self.text(&text)
            }
            Event::Eof => Ok(Flow::Stop),
        }
    }

    fn start(
        &mut self,
        start: &BytesStart<'_>,
        position: u64,
        empty: bool,
    ) -> Result<Flow, CollectionError> {
        self.depth += 1;
        if self.depth > MAX_DOCUMENT_DEPTH {
            return Err(CollectionError::Bound("element nesting"));
        }
        let attributes = Attributes::read(start)?;
        let name = start.name();
        let name = name.as_ref();
        match self.phase {
            Phase::Prolog => {
                if name != b"components" {
                    return Err(CollectionError::NotACollection(
                        "the root element is not <components>",
                    ));
                }
                if attributes.over {
                    return Err(CollectionError::Bound("the attributes of <components>"));
                }
                self.phase = Phase::Root;
                if let Some(origin) = attributes.get("origin") {
                    match OriginName::new(origin) {
                        Ok(origin) => self.collection_origin = Some(origin),
                        Err(_) => self.dropped.add(DropReason::Origin),
                    }
                }
            }
            Phase::Epilog => {
                return Err(CollectionError::Malformed(
                    "an element after the root".into(),
                ))
            }
            Phase::Root => match &mut self.current {
                Some(component) => component.start(name, &attributes, position, self.depth),
                None if self.depth == 2 && name == b"component" => {
                    if self.seen == MAX_COMPONENTS {
                        self.truncate(Truncation::Components);
                        return Ok(Flow::Stop);
                    }
                    self.seen += 1;
                    self.current = Some(Builder::new(
                        self.origin,
                        &attributes,
                        position,
                        self.keep.clone(),
                    ));
                }
                // Anything else under the root is not read.
                None => {}
            },
        }
        if empty {
            return Ok(self.end(position));
        }
        Ok(Flow::Next)
    }

    /// Stops the reading when the component that ends does not fit the
    /// budget.
    fn end(&mut self, position: u64) -> Flow {
        let depth = self.depth;
        self.depth -= 1;
        if self.phase != Phase::Root {
            return Flow::Next;
        }
        if depth == 1 {
            self.phase = Phase::Epilog;
        } else if depth == 2 {
            if let Some(component) = self.current.take() {
                match component.finish(position) {
                    Ok((component, dropped, retained)) => {
                        // Taken before anything is kept: a component that
                        // does not fit leaves no trace, not even its
                        // dropped values.
                        if !self.budget.take(retained) {
                            self.truncate(Truncation::Budget);
                            return Flow::Stop;
                        }
                        self.components.push(component);
                        for (reason, count) in dropped.into_vec() {
                            self.dropped.add_n(reason, count);
                        }
                    }
                    Err(reason) => self.skipped.add(reason),
                }
            }
        } else if let Some(component) = &mut self.current {
            component.end();
        }
        Flow::Next
    }

    fn text(&mut self, text: &str) -> Result<Flow, CollectionError> {
        match (&mut self.current, self.phase) {
            (Some(component), _) => component.text(text),
            (None, Phase::Root) => {}
            (None, _) if text.chars().all(is_space) => {}
            (None, _) => {
                return Err(CollectionError::Malformed(
                    "text outside the root element".into(),
                ))
            }
        }
        Ok(Flow::Next)
    }

    fn finish(mut self) -> Result<Collection, CollectionError> {
        match self.phase {
            Phase::Prolog => {
                return Err(CollectionError::NotACollection("no <components> element"))
            }
            Phase::Root => self.truncate(Truncation::EndOfInput),
            Phase::Epilog => {}
        }
        if self.current.take().is_some() {
            self.skipped.add(SkipReason::Truncated);
        }
        Ok(Collection {
            origin: self.collection_origin,
            tree: self.origin.tree(),
            components: self.components,
            skipped: self.skipped.into_vec(),
            dropped: self.dropped.into_vec(),
            truncated: self.truncated,
        })
    }
}

/// Collects a short text field: whitespace collapsed to one space and
/// trimmed, at most `max` bytes. A text shown as words (a name, a summary,
/// a caption, …) also loses the characters of [`is_invisible`]; an id, a
/// name a command takes or a URL is kept as written, for its own check to
/// refuse.
#[derive(Debug)]
struct TextBuf {
    text: String,
    space: bool,
    max: usize,
    shown: bool,
}

impl TextBuf {
    fn new(max: usize) -> Self {
        Self {
            text: String::new(),
            space: false,
            max,
            shown: false,
        }
    }

    /// A text shown as words, without the characters of [`is_invisible`].
    fn shown(max: usize) -> Self {
        Self {
            shown: true,
            ..Self::new(max)
        }
    }

    /// `Err` once over `max`.
    fn push(&mut self, text: &str) -> Result<(), ()> {
        let shown = self.shown;
        let dropped = |c: &char| shown && is_invisible(*c);
        for (index, word) in text.split(is_space).enumerate() {
            if index > 0 {
                self.space = true;
            }
            // A word of nothing but such characters is no word.
            let mut kept = word.chars().filter(|c| !dropped(c)).peekable();
            if kept.peek().is_none() {
                continue;
            }
            if self.space && !self.text.is_empty() {
                self.text.push(' ');
            }
            self.space = false;
            self.text.extend(kept);
            if self.text.len() > self.max {
                return Err(());
            }
        }
        Ok(())
    }
}

/// An `<icon>`'s attributes.
#[derive(Debug)]
struct IconAttributes {
    kind: Option<String>,
    width: Option<String>,
    height: Option<String>,
    scale: Option<String>,
}

/// An `<image>`'s attributes.
#[derive(Debug)]
struct ImageAttributes {
    kind: Option<String>,
    width: Option<String>,
    height: Option<String>,
    lang: Option<String>,
}

/// The text fields read.
#[derive(Debug)]
enum Field {
    Id,
    Name(Option<String>),
    Summary(Option<String>),
    /// `<developer><name>`.
    Developer(Option<String>),
    /// `<developer_name>`, the older form.
    DeveloperName(Option<String>),
    Package,
    /// With its `type`.
    Bundle(Option<String>),
    Icon(IconAttributes),
    Category,
    Keyword,
    License,
    /// Whether it is a `desktop-id` launchable.
    Launchable(bool),
    /// A `<provides><id>`.
    Provided,
    /// With its `type`.
    Url(Option<String>),
    Caption(Option<String>),
    Image(ImageAttributes),
    /// With its `id`.
    ContentAttribute(Option<String>),
}

/// What an open element inside a component is.
#[derive(Debug)]
enum Ctx {
    /// Not read, nor anything inside it.
    Ignored,
    Text(Field, TextBuf),
    /// The `<description>` itself; its builder is [`Builder::description`].
    Description,
    /// An element inside the description.
    InDescription,
    Developer,
    Categories,
    /// `<provides>`, read only when the origin asks for it.
    Provides,
    Keywords(Option<String>, Vec<String>),
    Screenshots,
    Screenshot(Screenshot, Vec<(Option<String>, String)>),
    ContentRating(ContentRating),
}

/// Localized entries as read: the `xml:lang` (`None` without one) and the
/// value.
type Entries<T> = Vec<(Option<String>, T)>;

/// Pushes `item`, or marks the component invalid when `list` already holds
/// `max`.
fn push_bounded<T>(
    list: &mut Vec<T>,
    item: T,
    max: usize,
    reason: SkipReason,
    invalid: &mut Option<SkipReason>,
) {
    if list.len() >= max {
        invalid.get_or_insert(reason);
    } else {
        list.push(item);
    }
}

/// A pixel size: plain decimal digits, 1 to [`MAX_SIDE_PX`].
fn side(text: Option<&str>) -> Option<u32> {
    let text = text?;
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse()
        .ok()
        .filter(|side| (1..=MAX_SIDE_PX).contains(side))
}

/// The languages [`Localized::retain_for`] keeps for `wanted`, besides the
/// untranslated value: `wanted`, each shorter form of it, and `en`.
fn kept_languages(wanted: &Lang) -> Vec<Lang> {
    let mut kept = Vec::new();
    let mut lang = Some(wanted.clone());
    while let Some(tag) = lang {
        lang = tag.parent();
        kept.push(tag);
    }
    kept.push("en".parse().expect("`en` is a language tag"));
    kept
}

/// Drops from `entries` the values [`Localized::retain_for`] would drop once
/// they were read: those in a language that is not in `kept`. A value with no
/// `xml:lang` stays, and so does one whose tag [`Lang`] refuses, which
/// reading counts as left out and must still see.
fn retain_entries<T>(entries: &mut Entries<T>, kept: &[Lang]) {
    entries.retain(|(tag, _)| match tag.as_deref().map(str::parse::<Lang>) {
        None | Some(Err(_)) => true,
        Some(Ok(lang)) => kept.contains(&lang),
    });
}

/// Builds one component from its events.
struct Builder<'o> {
    origin: &'o Origin,
    /// The languages kept, when the reader keeps one language only.
    keep: Option<Arc<[Lang]>>,
    start: u64,
    /// The first reason to skip it, once one is met: from then on nothing
    /// more is read.
    invalid: Option<SkipReason>,
    /// The open elements below `<component>`, innermost last.
    stack: Vec<Ctx>,
    description: Option<(Option<String>, RichBuilder)>,
    kind: ComponentKind,
    merge: bool,
    id: Option<String>,
    names: Entries<String>,
    summaries: Entries<String>,
    descriptions: Entries<RichText>,
    developers: Entries<String>,
    developer_names: Entries<String>,
    packages: Vec<PackageName>,
    bundles: Vec<FlatpakRef>,
    icons: Vec<Icon>,
    screenshots: Vec<Screenshot>,
    categories: Vec<String>,
    keywords: Entries<Vec<String>>,
    keyword_count: usize,
    license: Option<String>,
    launchables: Vec<DesktopId>,
    provides: Vec<AppId>,
    urls: Urls,
    url_count: usize,
    content_rating: Option<ContentRating>,
    /// What the screenshots' captions keep (see [`tagged_bytes`]): they are
    /// localized fields already by the time the component ends.
    caption_bytes: usize,
    dropped: Tally<DropReason>,
}

impl<'o> Builder<'o> {
    fn new(
        origin: &'o Origin,
        attributes: &Attributes,
        start: u64,
        keep: Option<Arc<[Lang]>>,
    ) -> Self {
        Self {
            origin,
            keep,
            start,
            invalid: attributes.over.then_some(SkipReason::Attributes),
            stack: Vec::new(),
            description: None,
            kind: ComponentKind::parse(attributes.get("type")),
            merge: attributes.get("merge").is_some(),
            id: None,
            names: Vec::new(),
            summaries: Vec::new(),
            descriptions: Vec::new(),
            developers: Vec::new(),
            developer_names: Vec::new(),
            packages: Vec::new(),
            bundles: Vec::new(),
            icons: Vec::new(),
            screenshots: Vec::new(),
            categories: Vec::new(),
            keywords: Vec::new(),
            keyword_count: 0,
            license: None,
            launchables: Vec::new(),
            provides: Vec::new(),
            urls: Urls::default(),
            url_count: 0,
            content_rating: None,
            caption_bytes: 0,
            dropped: Tally::default(),
        }
    }

    fn invalidate(&mut self, reason: SkipReason) {
        self.invalid.get_or_insert(reason);
    }

    fn start(&mut self, name: &[u8], attributes: &Attributes, position: u64, depth: usize) {
        if depth > MAX_COMPONENT_DEPTH {
            self.invalidate(SkipReason::Depth);
        } else if attributes.over {
            self.invalidate(SkipReason::Attributes);
        } else if position - self.start > MAX_COMPONENT_BYTES {
            self.invalidate(SkipReason::ComponentBytes);
        }
        if self.invalid.is_some() {
            self.stack.push(Ctx::Ignored);
            return;
        }
        if let Some((_, rich)) = &mut self.description {
            let translated = attributes.get("xml:lang").is_some();
            if translated {
                self.dropped.add(DropReason::NestedTranslation);
            }
            if rich.start(name, translated).is_err() {
                self.invalidate(SkipReason::DescriptionBlocks);
            }
            self.stack.push(Ctx::InDescription);
            return;
        }
        let short = || TextBuf::new(MAX_TEXT_BYTES);
        let shown = || TextBuf::shown(MAX_TEXT_BYTES);
        let ctx = match (self.stack.last(), name) {
            (Some(Ctx::Text(..)), _) => {
                self.invalidate(SkipReason::Structure);
                Ctx::Ignored
            }
            (None, b"id") => {
                if self.id.is_some() {
                    self.invalidate(SkipReason::Structure);
                }
                Ctx::Text(Field::Id, short())
            }
            (None, b"name") => Ctx::Text(Field::Name(attributes.lang()), shown()),
            (None, b"summary") => Ctx::Text(Field::Summary(attributes.lang()), shown()),
            (None, b"description") => {
                self.description = Some((attributes.lang(), RichBuilder::default()));
                Ctx::Description
            }
            (None, b"developer") => Ctx::Developer,
            (Some(Ctx::Developer), b"name") => {
                Ctx::Text(Field::Developer(attributes.lang()), shown())
            }
            (None, b"developer_name") => {
                Ctx::Text(Field::DeveloperName(attributes.lang()), shown())
            }
            (None, b"pkgname") => Ctx::Text(Field::Package, short()),
            (None, b"bundle") => Ctx::Text(Field::Bundle(attributes.owned("type")), short()),
            (None, b"icon") => Ctx::Text(
                Field::Icon(IconAttributes {
                    kind: attributes.owned("type"),
                    width: attributes.owned("width"),
                    height: attributes.owned("height"),
                    scale: attributes.owned("scale"),
                }),
                TextBuf::new(MAX_URL_BYTES),
            ),
            (None, b"screenshots") => Ctx::Screenshots,
            (Some(Ctx::Screenshots), b"screenshot") => {
                if self.screenshots.len() >= MAX_SCREENSHOTS {
                    self.invalidate(SkipReason::Screenshots);
                }
                let shot = Screenshot {
                    default: attributes.get("type") == Some("default"),
                    ..Screenshot::default()
                };
                Ctx::Screenshot(shot, Vec::new())
            }
            (Some(Ctx::Screenshot(..)), b"caption") => {
                Ctx::Text(Field::Caption(attributes.lang()), shown())
            }
            (Some(Ctx::Screenshot(..)), b"image") => Ctx::Text(
                Field::Image(ImageAttributes {
                    kind: attributes.owned("type"),
                    width: attributes.owned("width"),
                    height: attributes.owned("height"),
                    lang: attributes.lang(),
                }),
                TextBuf::new(MAX_URL_BYTES),
            ),
            (None, b"categories") => Ctx::Categories,
            (Some(Ctx::Categories), b"category") => Ctx::Text(Field::Category, short()),
            (None, b"keywords") => Ctx::Keywords(attributes.lang(), Vec::new()),
            (Some(Ctx::Keywords(..)), b"keyword") => Ctx::Text(Field::Keyword, shown()),
            (None, b"project_license") => Ctx::Text(Field::License, shown()),
            (None, b"launchable") => Ctx::Text(
                Field::Launchable(attributes.get("type") == Some("desktop-id")),
                short(),
            ),
            // Only `<id>` inside it: the other kinds (`mediatype`,
            // `binary`, …) are not read.
            (None, b"provides") if self.origin.reads_provides() => Ctx::Provides,
            (Some(Ctx::Provides), b"id") => Ctx::Text(Field::Provided, short()),
            (None, b"url") => Ctx::Text(
                Field::Url(attributes.owned("type")),
                TextBuf::new(MAX_URL_BYTES),
            ),
            (None, b"content_rating") => Ctx::ContentRating(ContentRating {
                kind: attributes.owned("type"),
                attributes: Vec::new(),
            }),
            (Some(Ctx::ContentRating(_)), b"content_attribute") => {
                Ctx::Text(Field::ContentAttribute(attributes.owned("id")), short())
            }
            _ => Ctx::Ignored,
        };
        self.stack.push(ctx);
    }

    fn text(&mut self, text: &str) {
        if self.invalid.is_some() {
            return;
        }
        if let Some((_, rich)) = &mut self.description {
            if rich.text(text).is_err() {
                self.invalidate(SkipReason::FieldLength);
            }
            return;
        }
        if let Some(Ctx::Text(_, buf)) = self.stack.last_mut() {
            if buf.push(text).is_err() {
                self.invalidate(SkipReason::FieldLength);
            }
        }
        // Anything else is whitespace between elements, or the text of an
        // element that is not read.
    }

    fn end(&mut self) {
        let Some(ctx) = self.stack.pop() else {
            return;
        };
        // Before the `invalid` return, on purpose: a closing description
        // always clears `self.description`, or later text would still go to
        // the rich builder.
        if let Ctx::Description = ctx {
            let (lang, rich) = self.description.take().expect("an open description");
            if self.invalid.is_none() {
                match rich.finish() {
                    Ok(text) if !text.blocks().is_empty() => self.variant_description(lang, text),
                    Ok(_) => {}
                    Err(_) => self.invalidate(SkipReason::DescriptionBlocks),
                }
            }
            return;
        }
        if self.invalid.is_some() {
            return;
        }
        match ctx {
            Ctx::InDescription => {
                let (_, rich) = self.description.as_mut().expect("an open description");
                if rich.end().is_err() {
                    self.invalidate(SkipReason::DescriptionBlocks);
                }
            }
            Ctx::Text(field, buf) => self.field(field, buf.text),
            Ctx::Keywords(lang, list) if !list.is_empty() => {
                push_bounded(
                    &mut self.keywords,
                    (lang, list),
                    MAX_VARIANTS,
                    SkipReason::Variants,
                    &mut self.invalid,
                );
            }
            Ctx::Screenshot(mut shot, mut captions) => {
                if captions.len() > MAX_VARIANTS {
                    self.invalidate(SkipReason::Variants);
                    return;
                }
                if let Some(kept) = &self.keep {
                    retain_entries(&mut captions, kept);
                }
                self.caption_bytes += tagged_bytes(&captions, String::capacity);
                shot.caption = Localized::from_tagged(captions);
                self.dropped
                    .add_n(DropReason::Language, shot.caption.skipped());
                self.screenshots.push(shot);
            }
            Ctx::ContentRating(rating) => {
                self.content_rating.get_or_insert(rating);
            }
            _ => {}
        }
    }

    fn variant_description(&mut self, lang: Option<String>, text: RichText) {
        push_bounded(
            &mut self.descriptions,
            (lang, text),
            MAX_VARIANTS,
            SkipReason::Variants,
            &mut self.invalid,
        );
    }

    /// A text field has ended with `value`.
    fn field(&mut self, field: Field, value: String) {
        let invalid = &mut self.invalid;
        let variant = |list: &mut Entries<String>, lang, invalid: &mut Option<SkipReason>| {
            if !value.is_empty() {
                push_bounded(
                    list,
                    (lang, value.clone()),
                    MAX_VARIANTS,
                    SkipReason::Variants,
                    invalid,
                );
            }
        };
        match field {
            Field::Id => self.id = Some(value),
            Field::Name(lang) => variant(&mut self.names, lang, invalid),
            Field::Summary(lang) => variant(&mut self.summaries, lang, invalid),
            Field::Developer(lang) => variant(&mut self.developers, lang, invalid),
            Field::DeveloperName(lang) => variant(&mut self.developer_names, lang, invalid),
            Field::Package => match value.parse::<PackageName>() {
                Ok(package) => push_bounded(
                    &mut self.packages,
                    package,
                    MAX_ITEMS,
                    SkipReason::Items,
                    invalid,
                ),
                Err(_) => self.dropped.add(DropReason::PackageName),
            },
            Field::Bundle(kind) => match (kind.as_deref(), value.parse::<FlatpakRef>()) {
                (Some("flatpak"), Ok(bundle)) => push_bounded(
                    &mut self.bundles,
                    bundle,
                    MAX_ITEMS,
                    SkipReason::Items,
                    invalid,
                ),
                _ => self.dropped.add(DropReason::Bundle),
            },
            Field::Icon(attributes) => self.icon(attributes, value),
            Field::Category if !value.is_empty() => push_bounded(
                &mut self.categories,
                value,
                MAX_ITEMS,
                SkipReason::Items,
                invalid,
            ),
            Field::Keyword if !value.is_empty() => {
                self.keyword_count += 1;
                if self.keyword_count > MAX_KEYWORDS {
                    self.invalidate(SkipReason::Keywords);
                } else if let Some(Ctx::Keywords(_, list)) = self.stack.last_mut() {
                    list.push(value);
                }
            }
            Field::License if !value.is_empty() => {
                self.license.get_or_insert(value);
            }
            Field::Launchable(true) => match DesktopId::new(&value) {
                Ok(id) => push_bounded(
                    &mut self.launchables,
                    id,
                    MAX_ITEMS,
                    SkipReason::Items,
                    invalid,
                ),
                Err(_) => self.dropped.add(DropReason::DesktopId),
            },
            Field::Provided => match value.parse::<AppId>() {
                Ok(id) => push_bounded(
                    &mut self.provides,
                    id,
                    MAX_PROVIDES,
                    SkipReason::Items,
                    invalid,
                ),
                Err(_) => self.dropped.add(DropReason::Provided),
            },
            Field::Url(kind) if !value.is_empty() => {
                self.url_count += 1;
                if self.url_count > MAX_ITEMS {
                    self.invalidate(SkipReason::Items);
                    return;
                }
                let slot = match kind.as_deref() {
                    Some("homepage") => &mut self.urls.homepage,
                    Some("bugtracker") => &mut self.urls.bugtracker,
                    Some("help") => &mut self.urls.help,
                    Some("donation") => &mut self.urls.donation,
                    Some("vcs-browser") => &mut self.urls.vcs_browser,
                    _ => return,
                };
                slot.get_or_insert(RawUrl::new(value));
            }
            Field::Caption(lang) => {
                if let Some(Ctx::Screenshot(_, captions)) = self.stack.last_mut() {
                    if !value.is_empty() {
                        captions.push((lang, value));
                    }
                }
            }
            Field::Image(attributes) => self.image(attributes, value),
            Field::ContentAttribute(id) => {
                if let Some(Ctx::ContentRating(rating)) = self.stack.last_mut() {
                    let id = id.unwrap_or_default();
                    push_bounded(
                        &mut rating.attributes,
                        (id, value),
                        MAX_ITEMS,
                        SkipReason::Items,
                        &mut self.invalid,
                    );
                }
            }
            // An empty category, keyword, license or URL, or a launchable
            // of another type.
            _ => {}
        }
    }

    fn icon(&mut self, attributes: IconAttributes, value: String) {
        let width = side(attributes.width.as_deref());
        let height = side(attributes.height.as_deref());
        let icon = match attributes.kind.as_deref() {
            Some("stock") => IconName::new(&value)
                .map(Icon::Stock)
                .map_err(|_| DropReason::IconName),
            Some("cached") => {
                let scale = match attributes.scale.as_deref() {
                    None => Some(1),
                    scale => side(scale).filter(|scale| *scale <= MAX_ICON_SCALE),
                };
                match (IconName::new(&value), width, height, scale) {
                    (Err(_), ..) => Err(DropReason::IconName),
                    (Ok(name), Some(width), Some(height), Some(scale)) => {
                        Ok(Icon::Cached(CachedIcon {
                            name,
                            width,
                            height,
                            scale,
                        }))
                    }
                    _ => Err(DropReason::IconShape),
                }
            }
            Some("remote") if !value.is_empty() => Ok(Icon::Remote(RemoteIcon {
                url: RawUrl::new(value),
                width,
                height,
            })),
            Some("local") => match self.origin.local(&value) {
                Ok((dir, path)) => Ok(Icon::Local(LocalIcon {
                    dir,
                    path,
                    width,
                    height,
                })),
                Err(_) => Err(DropReason::IconPath),
            },
            _ => Err(DropReason::IconShape),
        };
        match icon {
            Ok(icon) => push_bounded(
                &mut self.icons,
                icon,
                MAX_ITEMS,
                SkipReason::Items,
                &mut self.invalid,
            ),
            Err(reason) => self.dropped.add(reason),
        }
    }

    fn image(&mut self, attributes: ImageAttributes, value: String) {
        let kind = match attributes.kind.as_deref() {
            None | Some("source") => ImageKind::Source,
            Some("thumbnail") => ImageKind::Thumbnail,
            // Another type: not an image the store shows.
            Some(_) => return,
        };
        let lang = match attributes.lang.as_deref().map(str::parse::<Lang>) {
            None => None,
            Some(Ok(lang)) => Some(lang),
            Some(Err(_)) => {
                self.dropped.add(DropReason::Language);
                return;
            }
        };
        if value.is_empty() {
            return;
        }
        let image = ScreenshotImage {
            kind,
            url: RawUrl::new(value),
            width: side(attributes.width.as_deref()),
            height: side(attributes.height.as_deref()),
            lang,
        };
        if let Some(Ctx::Screenshot(shot, _)) = self.stack.last_mut() {
            push_bounded(
                &mut shot.images,
                image,
                MAX_ITEMS,
                SkipReason::Items,
                &mut self.invalid,
            );
        }
    }

    /// The component, what was dropped from it and the bytes it retains
    /// (see [`retained_bytes`]); or why it is skipped.
    fn finish(mut self, end: u64) -> Result<(Component, Tally<DropReason>, usize), SkipReason> {
        if end - self.start > MAX_COMPONENT_BYTES {
            self.invalidate(SkipReason::ComponentBytes);
        }
        if let Some(reason) = self.invalid {
            return Err(reason);
        }
        if self.merge {
            return Err(SkipReason::Merge);
        }
        let id = self
            .id
            .filter(|id| !id.is_empty())
            .ok_or(SkipReason::MissingId)?;
        let id: AppId = id.parse().map_err(|_| SkipReason::BadId)?;
        // Which developer field is read is the document's, not the language's.
        let has_developer = !self.developers.is_empty();
        // The text of the languages that are not kept goes before anything is
        // counted: what the budget is taken from is what stays.
        if let Some(kept) = &self.keep {
            retain_entries(&mut self.names, kept);
            retain_entries(&mut self.summaries, kept);
            retain_entries(&mut self.developers, kept);
            retain_entries(&mut self.developer_names, kept);
            retain_entries(&mut self.descriptions, kept);
            retain_entries(&mut self.keywords, kept);
        }
        // The localized fields, counted as read: once in a `Localized` the
        // entries cannot be walked without copying them.
        let developers = match has_developer {
            false => &self.developer_names,
            true => &self.developers,
        };
        let localized_bytes = tagged_bytes(&self.names, String::capacity)
            + tagged_bytes(&self.summaries, String::capacity)
            + tagged_bytes(developers, String::capacity)
            + tagged_bytes(&self.descriptions, rich_bytes)
            + tagged_bytes(&self.keywords, |list: &Vec<String>| {
                list.capacity() * size_of::<String>()
                    + list.iter().map(String::capacity).sum::<usize>()
            })
            + self.caption_bytes;
        let mut dropped = self.dropped;
        let mut localized = |entries| {
            let field = Localized::from_tagged(entries);
            dropped.add_n(DropReason::Language, field.skipped());
            field
        };
        let name = localized(self.names);
        let summary = localized(self.summaries);
        let developer = match has_developer {
            false => localized(self.developer_names),
            true => localized(self.developers),
        };
        let description = Localized::from_tagged(self.descriptions);
        let keywords = Localized::from_tagged(self.keywords);
        dropped.add_n(
            DropReason::Language,
            description.skipped() + keywords.skipped(),
        );
        let component = Component {
            id,
            kind: self.kind,
            packages: self.packages,
            bundles: self.bundles,
            name,
            summary,
            description,
            developer,
            icons: self.icons,
            screenshots: self.screenshots,
            categories: self.categories,
            keywords,
            license: self.license,
            launchables: self.launchables,
            provides: self.provides,
            urls: self.urls,
            content_rating: self.content_rating,
        };
        let retained = retained_bytes(&component, localized_bytes);
        Ok((component, dropped, retained))
    }
}

// What a component retains, for the budget. These are estimates,
// counted by capacity where the buffer is in reach and by length where it
// is not, and rounded up where a guess is needed: the budget bounds the
// catalog's memory, and a figure that is a little high only truncates a
// little sooner. They are not allocator-exact (no per-allocation overhead).

/// What the entries of one localized field keep once they are in its map
/// (`Localized`): each a key (`Lang`) and a value, the tag's text, the
/// value's own heap (`heap`), and the share of a map node, which is between
/// half full and full.
fn tagged_bytes<T>(entries: &[(Option<String>, T)], heap: impl Fn(&T) -> usize) -> usize {
    let slot = size_of::<Lang>() + size_of::<T>();
    entries
        .iter()
        .map(|(tag, value)| {
            slot + slot / 2 + tag.as_ref().map_or(0, String::capacity) + heap(value)
        })
        .sum()
}

/// The heap of a description: its blocks and spans, and their text. The
/// text buffers are not in reach, so it is counted by length plus half
/// again (a buffer grown word by word doubles, so it is at most twice its
/// length and half again on average).
fn rich_bytes(text: &RichText) -> usize {
    fn line_bytes(spans: &[Inline]) -> usize {
        size_of_val(spans)
            + spans
                .iter()
                .map(|span| span.text().len() + span.text().len() / 2)
                .sum::<usize>()
    }
    size_of_val(text.blocks())
        + text
            .blocks()
            .iter()
            .map(|block| match block {
                RichBlock::Paragraph(line) => line_bytes(line),
                RichBlock::Bullets(items) | RichBlock::Numbered(items) => {
                    items.len() * size_of::<Vec<Inline>>()
                        + items.iter().map(|item| line_bytes(item)).sum::<usize>()
                }
            })
            .sum::<usize>()
}

/// The heap an icon keeps beyond its slot in the list.
fn icon_bytes(icon: &Icon) -> usize {
    match icon {
        Icon::Stock(name) => name.as_str().len(),
        Icon::Cached(cached) => cached.name.as_str().len(),
        Icon::Remote(remote) => remote.url.as_str().len(),
        // The folder is kept twice, as a path and as its parts.
        Icon::Local(local) => {
            let dir = local.dir.path();
            dir.as_os_str().len() * 2
                + dir.components().count() * size_of::<String>()
                + local.path.as_str().len()
        }
    }
}

/// What `component` retains: its own size, `localized` (the bytes of its
/// localized fields and its captions, counted by the builder) and the heap
/// of everything else it holds.
fn retained_bytes(component: &Component, localized: usize) -> usize {
    let packages = component.packages.capacity() * size_of::<PackageName>()
        + component
            .packages
            .iter()
            .map(|package| package.as_str().len())
            .sum::<usize>();
    let bundles = component.bundles.capacity() * size_of::<FlatpakRef>()
        + component
            .bundles
            .iter()
            .map(|bundle| bundle.as_str().len())
            .sum::<usize>();
    let icons = component.icons.capacity() * size_of::<Icon>()
        + component.icons.iter().map(icon_bytes).sum::<usize>();
    let screenshots = component.screenshots.capacity() * size_of::<Screenshot>()
        + component
            .screenshots
            .iter()
            .map(|shot| {
                shot.images.capacity() * size_of::<ScreenshotImage>()
                    + shot
                        .images
                        .iter()
                        .map(|image| {
                            image.url.as_str().len()
                                + image.lang.as_ref().map_or(0, |lang| lang.as_str().len())
                        })
                        .sum::<usize>()
            })
            .sum::<usize>();
    let categories = component.categories.capacity() * size_of::<String>()
        + component
            .categories
            .iter()
            .map(String::capacity)
            .sum::<usize>();
    let launchables = component.launchables.capacity() * size_of::<DesktopId>()
        + component
            .launchables
            .iter()
            .map(|launchable| launchable.as_str().len())
            .sum::<usize>();
    let provides = component.provides.capacity() * size_of::<AppId>()
        + component
            .provides
            .iter()
            .map(|id| id.as_str().len())
            .sum::<usize>();
    let urls = [
        &component.urls.homepage,
        &component.urls.bugtracker,
        &component.urls.help,
        &component.urls.donation,
        &component.urls.vcs_browser,
    ]
    .into_iter()
    .flatten()
    .map(|url| url.as_str().len())
    .sum::<usize>();
    let rating = component.content_rating.as_ref().map_or(0, |rating| {
        rating.kind.as_ref().map_or(0, String::capacity)
            + rating.attributes.capacity() * size_of::<(String, String)>()
            + rating
                .attributes
                .iter()
                .map(|(id, value)| id.capacity() + value.capacity())
                .sum::<usize>()
    });
    size_of::<Component>()
        + localized
        + component.id.as_str().len()
        + packages
        + bundles
        + icons
        + screenshots
        + categories
        + component.license.as_ref().map_or(0, String::capacity)
        + launchables
        + provides
        + urls
        + rating
}
