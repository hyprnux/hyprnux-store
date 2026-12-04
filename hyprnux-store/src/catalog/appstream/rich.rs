//! A description as a small typed rich text: paragraphs and lists of
//! inline spans, plain, emphasized or code. Never markup: nothing of the
//! XML survives but text and these few shapes.
//!
//! The subset is AppStream's: `<p>`, `<ul>` and `<ol>` at the top, `<li>`
//! directly in a list, `<em>` and `<code>` inline. Anything else is
//! flattened to its text: an unknown element (`<b>`, `<a>`) as if its tags
//! were not there, and an allowed one in the wrong place (a `<p>` in a
//! `<li>`, a list in a paragraph) the same way, with a space where its
//! edges were. Text outside any `<p>` or `<li>` becomes a paragraph (or an
//! item, inside a list) of its own. An inline element inside another takes
//! the outer one's style. Whitespace collapses to one space, as in HTML.
//! An element carrying its own `xml:lang` is left out whole: the collection
//! format translates the whole `<description>` instead.

use super::super::model::Block;
use super::{MAX_DESCRIPTION_BLOCKS, MAX_DESCRIPTION_BYTES};
use crate::invisible::is_invisible;

/// A run of text in one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Emphasis(String),
    Code(String),
}

impl Inline {
    fn new(style: Style) -> Self {
        match style {
            Style::Plain => Self::Text(String::new()),
            Style::Emphasis => Self::Emphasis(String::new()),
            Style::Code => Self::Code(String::new()),
        }
    }

    fn style(&self) -> Style {
        match self {
            Self::Text(_) => Style::Plain,
            Self::Emphasis(_) => Style::Emphasis,
            Self::Code(_) => Style::Code,
        }
    }

    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) | Self::Emphasis(text) | Self::Code(text) => text,
        }
    }

    fn text_mut(&mut self) -> &mut String {
        match self {
            Self::Text(text) | Self::Emphasis(text) | Self::Code(text) => text,
        }
    }
}

/// One block of a description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RichBlock {
    Paragraph(Vec<Inline>),
    Bullets(Vec<Vec<Inline>>),
    Numbered(Vec<Vec<Inline>>),
}

/// A description: its blocks, in order, none of them empty.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RichText(Vec<RichBlock>);

impl RichText {
    pub fn blocks(&self) -> &[RichBlock] {
        &self.0
    }

    /// The plain blocks of the catalog model, styles dropped.
    pub fn to_blocks(&self) -> Vec<Block> {
        fn plain(spans: &[Inline]) -> String {
            spans.iter().map(Inline::text).collect()
        }
        self.0
            .iter()
            .map(|block| match block {
                RichBlock::Paragraph(spans) => Block::Paragraph(plain(spans)),
                RichBlock::Bullets(items) => {
                    Block::Bullets(items.iter().map(|item| plain(item)).collect())
                }
                RichBlock::Numbered(items) => {
                    Block::Numbered(items.iter().map(|item| plain(item)).collect())
                }
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Plain,
    Emphasis,
    Code,
}

/// Over a description bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RichError {
    /// Over [`MAX_DESCRIPTION_BYTES`].
    TooLong,
    /// Over [`MAX_DESCRIPTION_BLOCKS`].
    TooManyBlocks,
}

/// Whether `c` is XML whitespace.
pub(super) fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

/// One paragraph or item being written: spans, whitespace collapsed.
#[derive(Debug, Default)]
struct Line {
    spans: Vec<Inline>,
    /// Whitespace seen since the last word, written before the next one.
    space: bool,
}

impl Line {
    /// Appends `text` in `style`, without the characters of
    /// [`is_invisible`]; returns the bytes it added.
    fn push(&mut self, style: Style, text: &str) -> usize {
        let mut added = 0;
        for (index, word) in text.split(is_space).enumerate() {
            if index > 0 {
                self.space = true;
            }
            // A word of nothing but such characters is no word.
            let mut kept = word.chars().filter(|c| !is_invisible(*c)).peekable();
            if kept.peek().is_none() {
                continue;
            }
            if self.space && !self.spans.is_empty() {
                self.span_for_space(style).push(' ');
                added += 1;
            }
            self.space = false;
            let span = self.span(style);
            let before = span.len();
            span.extend(kept);
            added += span.len() - before;
        }
        added
    }

    /// The span a collapsed space goes in: a plain one on either side if
    /// there is one, so styled runs keep tight edges.
    fn span_for_space(&mut self, next: Style) -> &mut String {
        let last_plain = self.spans.last().map(Inline::style) == Some(Style::Plain);
        if last_plain || next != Style::Plain {
            self.spans
                .last_mut()
                .expect("a span was written")
                .text_mut()
        } else {
            self.span(next)
        }
    }

    fn span(&mut self, style: Style) -> &mut String {
        if self.spans.last().map(Inline::style) != Some(style) {
            self.spans.push(Inline::new(style));
        }
        self.spans.last_mut().expect("just pushed").text_mut()
    }
}

/// What an open element of the description is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Paragraph,
    List,
    Item,
    Emphasis,
    Code,
    /// Flattened; `spaced` when its edges read as a space.
    Transparent {
        spaced: bool,
    },
    /// Left out with all it holds.
    Skipped,
}

/// Builds one [`RichText`] from the events inside one `<description>`.
#[derive(Debug, Default)]
pub(super) struct RichBuilder {
    blocks: Vec<RichBlock>,
    roles: Vec<Role>,
    /// The paragraph or item being written, and whether stray text opened
    /// it (no `<p>` or `<li>`).
    line: Option<(Line, bool)>,
    /// The list being written: ordered, and its items.
    list: Option<(bool, Vec<Vec<Inline>>)>,
    bytes: usize,
    count: usize,
}

impl RichBuilder {
    fn skipping(&self) -> bool {
        self.roles.contains(&Role::Skipped)
    }

    fn in_line(&self) -> bool {
        self.roles
            .iter()
            .any(|role| matches!(role, Role::Paragraph | Role::Item))
    }

    fn in_list(&self) -> bool {
        self.roles.contains(&Role::List)
    }

    fn style(&self) -> Style {
        self.roles
            .iter()
            .find_map(|role| match role {
                Role::Emphasis => Some(Style::Emphasis),
                Role::Code => Some(Style::Code),
                _ => None,
            })
            .unwrap_or(Style::Plain)
    }

    fn soft_space(&mut self) {
        if let Some((line, _)) = &mut self.line {
            line.space = true;
        }
    }

    fn counted(&mut self) -> Result<(), RichError> {
        self.count += 1;
        if self.count > MAX_DESCRIPTION_BLOCKS {
            return Err(RichError::TooManyBlocks);
        }
        Ok(())
    }

    /// Ends the line being written, keeping it when it holds text.
    fn close_line(&mut self) -> Result<(), RichError> {
        let Some((line, _)) = self.line.take() else {
            return Ok(());
        };
        if line.spans.is_empty() {
            return Ok(());
        }
        self.counted()?;
        match &mut self.list {
            Some((_, items)) => items.push(line.spans),
            None => self.blocks.push(RichBlock::Paragraph(line.spans)),
        }
        Ok(())
    }

    /// Ends the line when stray text opened it.
    fn close_implicit(&mut self) -> Result<(), RichError> {
        if matches!(self.line, Some((_, true))) {
            self.close_line()?;
        }
        Ok(())
    }

    /// An element starts; `translated` when it has its own `xml:lang`.
    pub(super) fn start(&mut self, name: &[u8], translated: bool) -> Result<(), RichError> {
        if self.skipping() || translated {
            self.roles.push(Role::Skipped);
            return Ok(());
        }
        let top_level = !self.in_line() && !self.in_list();
        let role = match name {
            b"p" if top_level => {
                self.close_implicit()?;
                self.line = Some((Line::default(), false));
                Role::Paragraph
            }
            b"ul" | b"ol" if top_level => {
                self.close_implicit()?;
                self.list = Some((name == b"ol", Vec::new()));
                Role::List
            }
            b"li" if self.in_list() && !self.in_line() => {
                self.close_implicit()?;
                self.line = Some((Line::default(), false));
                Role::Item
            }
            b"em" => Role::Emphasis,
            b"code" => Role::Code,
            b"p" | b"ul" | b"ol" | b"li" | b"br" => {
                self.soft_space();
                Role::Transparent { spaced: true }
            }
            _ => Role::Transparent { spaced: false },
        };
        self.roles.push(role);
        Ok(())
    }

    /// The innermost open element ends.
    pub(super) fn end(&mut self) -> Result<(), RichError> {
        match self.roles.pop() {
            Some(Role::Paragraph | Role::Item) => self.close_line()?,
            Some(Role::List) => {
                self.close_implicit()?;
                if let Some((ordered, items)) = self.list.take() {
                    if !items.is_empty() {
                        self.blocks.push(match ordered {
                            true => RichBlock::Numbered(items),
                            false => RichBlock::Bullets(items),
                        });
                    }
                }
            }
            Some(Role::Transparent { spaced: true }) => self.soft_space(),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn text(&mut self, text: &str) -> Result<(), RichError> {
        if self.skipping() {
            return Ok(());
        }
        if self.line.is_none() {
            if text.chars().all(is_space) {
                return Ok(());
            }
            self.line = Some((Line::default(), true));
        }
        let style = self.style();
        let (line, _) = self.line.as_mut().expect("a line is open");
        self.bytes += line.push(style, text);
        if self.bytes > MAX_DESCRIPTION_BYTES {
            return Err(RichError::TooLong);
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<RichText, RichError> {
        self.close_line()?;
        if let Some((ordered, items)) = self.list.take() {
            if !items.is_empty() {
                self.blocks.push(match ordered {
                    true => RichBlock::Numbered(items),
                    false => RichBlock::Bullets(items),
                });
            }
        }
        Ok(RichText(self.blocks))
    }
}
