//! Where a review stands: what has been read, what is ticked, whether the
//! network is allowed, which recipe made for another computer is tried
//! anyway, and whether the build may start.
//!
//! Plain data and rules, no window. The build button's one rule is
//! [`AurReviewState::can_build`]: it holds the reason it does not work,
//! and [`AurReviewState::confirm`] starts nothing else than handing back
//! what to build, once.

use std::collections::BTreeSet;

use hyprnux_ui::components::{CodeBlock, CodeBlockAction};

use super::facts::shown_text;
use super::model::{AurReview, FileKind, NodeId, Refusal};
use super::BUILD_NETWORK_OPTIN;
use crate::i18n::I18n;
use crate::ui::level::Level;

/// Why the build does not start yet. The first rule broken, in this order:
/// a refusal cannot be fixed by the reader, so it comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// This package's recipe (`source` is `None`), or one of its sources
    /// (its place in the sources), is refused.
    Refused {
        node: NodeId,
        source: Option<usize>,
        why: Refusal,
    },
    /// This package's recipe is not made for this computer, and
    /// « Essayer quand même » is not ticked.
    OtherArch(NodeId),
    /// This many files were not opened yet.
    UnreadFiles(usize),
    /// This package's recipe is not ticked.
    NotTrusted(NodeId),
    /// The build was already confirmed.
    Started,
}

/// What a confirmed review hands back: the packages to build, for which of
/// them the network is allowed, and which are built for another computer
/// anyway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Go {
    pub network: BTreeSet<NodeId>,
    pub ignore_arch: BTreeSet<NodeId>,
}

/// The file on screen.
#[derive(Debug)]
struct Reading {
    node: NodeId,
    file: usize,
    block: CodeBlock,
}

/// One review being read.
#[derive(Debug)]
pub struct AurReviewState {
    review: AurReview,
    /// Each file opened at least once: `(package, file)`.
    opened: BTreeSet<(NodeId, usize)>,
    /// Each package whose recipe is ticked.
    trusted: BTreeSet<NodeId>,
    /// Each package built with the network. Empty until asked for.
    network: BTreeSet<NodeId>,
    /// Each package made for another computer that is tried anyway. Only
    /// such packages, off until ticked.
    ignore_arch: BTreeSet<NodeId>,
    reading: Option<Reading>,
    details_open: bool,
    confirmed: bool,
}

impl AurReviewState {
    /// A review nothing has been done in. Advanced opens the details.
    pub fn new(review: AurReview, level: Level) -> Self {
        Self {
            review,
            opened: BTreeSet::new(),
            trusted: BTreeSet::new(),
            network: BTreeSet::new(),
            ignore_arch: BTreeSet::new(),
            reading: None,
            details_open: level.is_advanced(),
            confirmed: false,
        }
    }

    pub fn review(&self) -> &AurReview {
        &self.review
    }

    pub fn details_open(&self) -> bool {
        self.details_open
    }

    pub fn toggle_details(&mut self) {
        self.details_open = !self.details_open;
    }

    pub fn is_opened(&self, node: NodeId, file: usize) -> bool {
        self.opened.contains(&(node, file))
    }

    pub fn is_trusted(&self, node: NodeId) -> bool {
        self.trusted.contains(&node)
    }

    pub fn network_allowed(&self, node: NodeId) -> bool {
        self.network.contains(&node)
    }

    /// The nodes the network is allowed for.
    pub fn network(&self) -> &BTreeSet<NodeId> {
        &self.network
    }

    pub fn tried_anyway(&self, node: NodeId) -> bool {
        self.ignore_arch.contains(&node)
    }

    /// The nodes built for another computer anyway.
    pub fn ignore_arch(&self) -> &BTreeSet<NodeId> {
        &self.ignore_arch
    }

    /// The file on screen, if any.
    pub fn reading(&self) -> Option<(NodeId, usize, &CodeBlock)> {
        self.reading.as_ref().map(|r| (r.node, r.file, &r.block))
    }

    /// Opens file `file` of `node`, or closes it when it is the one on
    /// screen. Opening marks it read, except an install script that is not
    /// text: what is shown then is a size and a sha256, never the script
    /// that would run as administrator, so it never counts as read (its
    /// recipe is refused too). A file that does not exist changes nothing.
    pub fn read(&mut self, node: NodeId, file: usize, i18n: &I18n) {
        if self
            .reading
            .as_ref()
            .is_some_and(|r| r.node == node && r.file == file)
        {
            self.reading = None;
            return;
        }
        let Some(recipe_file) = self.review.node(node).and_then(|n| n.files.get(file)) else {
            return;
        };
        let shown = shown_text(recipe_file, i18n);
        if recipe_file.is_text() || recipe_file.kind != FileKind::Install {
            self.opened.insert((node, file));
        }
        self.reading = Some(Reading {
            node,
            file,
            block: CodeBlock::new(&shown),
        });
    }

    /// What the reader did in the file on screen (a selection, a scroll;
    /// an edit changes nothing).
    pub fn perform(&mut self, action: CodeBlockAction) {
        if let Some(reading) = &mut self.reading {
            reading.block.perform(action);
        }
    }

    /// Ticks, or unticks, « I read the recipe and I trust it » for `node`.
    pub fn set_trusted(&mut self, node: NodeId, on: bool) {
        if self.confirmed || self.review.node(node).is_none() {
            return;
        }
        if on {
            self.trusted.insert(node);
        } else {
            self.trusted.remove(&node);
        }
    }

    /// Allows, or forbids, the network for `node`'s build: one tick per
    /// package, off until the person ticks it, never remembered. Never
    /// allowed while [`BUILD_NETWORK_OPTIN`] is off.
    pub fn set_network(&mut self, node: NodeId, on: bool) {
        if self.confirmed {
            return;
        }
        if on && BUILD_NETWORK_OPTIN && self.review.node(node).is_some() {
            self.network.insert(node);
        } else {
            self.network.remove(&node);
        }
    }

    /// Ticks, or unticks, « Essayer quand même » for `node`: only a package
    /// whose recipe is made for another computer has it, off until ticked.
    pub fn set_try_anyway(&mut self, node: NodeId, on: bool) {
        if self.confirmed {
            return;
        }
        if on && self.review.node(node).is_some_and(|n| n.other_arch) {
            self.ignore_arch.insert(node);
        } else {
            self.ignore_arch.remove(&node);
        }
    }

    /// Whether the build may start, or why not.
    pub fn can_build(&self) -> Result<(), Blocked> {
        if self.confirmed {
            return Err(Blocked::Started);
        }
        let nodes = self.review.nodes();
        for (id, _, node) in &nodes {
            if let Some((source, why)) = node.refused() {
                return Err(Blocked::Refused {
                    node: *id,
                    source,
                    why,
                });
            }
        }
        if let Some((id, _, _)) = nodes
            .iter()
            .find(|(id, _, node)| node.other_arch && !self.ignore_arch.contains(id))
        {
            return Err(Blocked::OtherArch(*id));
        }
        let unread = nodes
            .iter()
            .flat_map(|(id, _, node)| (0..node.files.len()).map(move |n| (*id, n)))
            .filter(|key| !self.opened.contains(key))
            .count();
        if unread > 0 {
            return Err(Blocked::UnreadFiles(unread));
        }
        if let Some((id, _, _)) = nodes.iter().find(|(id, _, _)| !self.trusted.contains(id)) {
            return Err(Blocked::NotTrusted(*id));
        }
        Ok(())
    }

    /// The press of « Build and install »: what to build, once, and only
    /// when [`can_build`](Self::can_build) says so. A second press, or a
    /// press while something is missing, gets nothing.
    pub fn confirm(&mut self) -> Option<Go> {
        self.can_build().ok()?;
        self.confirmed = true;
        self.reading = None;
        Some(Go {
            network: self.network.clone(),
            ignore_arch: self.ignore_arch.clone(),
        })
    }
}
