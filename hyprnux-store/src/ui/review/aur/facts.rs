//! What the AUR review says, as strings: the value the view draws and the
//! tests read. Basic's words come first (what it is, the files, the ticks,
//! the button); the sources, the tree and the exact action exist only while
//! the details are open, so Basic never carries a hash or a command it did
//! not ask for.
//!
//! Every text that comes from the recipe goes through [`text`] first.

use super::model::{
    fetcher_name, AurNode, FileBody, FileKind, GitRefShown, NodeId, Refusal, Source, SourceKind,
    SourceStatus,
};
use super::state::{AurReviewState, Blocked};
use super::text;
use super::BUILD_TRY_ANYWAY;
use crate::i18n::{keys, I18n};
use crate::ui::format;
use crate::ui::review::facts::{Details, Row, Section};

/// How many characters of a commit the review shows.
const SHORT_HASH: usize = 12;

/// The review's strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurFacts {
    /// « Vérifier avant de construire ».
    pub title: String,
    /// The package asked for, with its version.
    pub app: String,
    /// In plain words, what an AUR package is.
    pub summary: String,
    /// The line that says the password is asked.
    pub password: String,
    /// Maintainer, votes, last update, in one line.
    pub meta: String,
    pub out_of_date: Option<String>,
    /// « 3 fichiers à lire · 12 Ko ».
    pub total: String,
    /// The package asked for first, then its dependencies.
    pub nodes: Vec<NodeFacts>,
    /// Above the dependencies, when there are some.
    pub deps_heading: Option<String>,
    pub details_title: String,
    pub details_open: bool,
    /// Only while open.
    pub details: Option<Details>,
    pub cancel: String,
    pub confirm: String,
    pub can_confirm: bool,
    /// Why the button does not work yet.
    pub reason: Option<String>,
}

/// One package of the review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeFacts {
    pub id: NodeId,
    pub depth: usize,
    /// A dependency's name and version; the package asked for has none (the
    /// header says it).
    pub title: Option<String>,
    pub files: Vec<FileFacts>,
    pub trust_label: String,
    pub trusted: bool,
    pub network: NetworkFacts,
    /// Only for a recipe made for another computer.
    pub other_arch: Option<OtherArchFacts>,
}

/// A recipe that names neither `x86_64` nor `any`: why it may not build or
/// work, in plain words, and the tick that builds it anyway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherArchFacts {
    pub reason: String,
    /// « Essayer quand même ».
    pub label: String,
    pub on: bool,
}

/// One file to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFacts {
    pub index: usize,
    pub name: String,
    /// What it is, in words.
    pub kind: String,
    pub size: String,
    /// « Lire », or « Fermer » while it is the file on screen.
    pub action: String,
    pub opened: bool,
    /// « Lu », once opened.
    pub read_mark: String,
    /// It is the file on screen.
    pub open: bool,
}

/// A package's network opt-in: one tick per package, and the same words
/// under every one of them, shown at both levels before the Build click
/// while [`BUILD_NETWORK_OPTIN`](super::BUILD_NETWORK_OPTIN) is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkFacts {
    pub label: String,
    pub on: bool,
    /// The uniform warning, verbatim.
    pub warning: String,
    /// The warning's last words, again, as their own emphasized line.
    pub emphasized: String,
    /// When the recipe names a toolchain with its own downloader
    /// (`fetchers`, MUST d): the line added to the warning, verbatim, never
    /// in its place.
    pub fetchers: Option<String>,
}

impl AurFacts {
    /// The strings of `state`.
    pub fn of(state: &AurReviewState, i18n: &I18n) -> Self {
        let review = state.review();
        let root = review.root();
        let nodes = review.nodes();
        let total = review.total();
        let reading = state.reading().map(|(node, file, _)| (node, file));
        let blocked = state.can_build();

        let node_facts: Vec<NodeFacts> = nodes
            .iter()
            .map(|(id, depth, node)| NodeFacts {
                id: *id,
                depth: *depth,
                title: (*depth > 0)
                    .then(|| format!("{} {}", text::line(&node.name), text::line(&node.version))),
                files: node
                    .files
                    .iter()
                    .enumerate()
                    .map(|(index, file)| {
                        let open = reading == Some((*id, index));
                        FileFacts {
                            index,
                            name: text::line(&file.name),
                            kind: i18n.t(match file.kind {
                                FileKind::Pkgbuild => keys::AUR_REVIEW_FILES_KIND_PKGBUILD,
                                FileKind::Install => keys::AUR_REVIEW_FILES_KIND_INSTALL,
                                FileKind::Patch => keys::AUR_REVIEW_FILES_KIND_PATCH,
                                FileKind::Other => keys::AUR_REVIEW_FILES_KIND_OTHER,
                            }),
                            size: format::size(i18n, file.size),
                            action: i18n.t(if open {
                                keys::AUR_REVIEW_FILES_CLOSE
                            } else {
                                keys::AUR_REVIEW_FILES_READ
                            }),
                            opened: state.is_opened(*id, index),
                            read_mark: i18n.t(keys::AUR_REVIEW_FILES_READ_MARK),
                            open,
                        }
                    })
                    .collect(),
                trust_label: if *depth == 0 {
                    i18n.t(keys::AUR_REVIEW_TRUST_ROOT)
                } else {
                    i18n.t_with(
                        keys::AUR_REVIEW_TRUST_DEP,
                        &[("name", &text::line(&node.name))],
                    )
                },
                trusted: state.is_trusted(*id),
                network: NetworkFacts {
                    label: i18n.t_with(
                        keys::AUR_REVIEW_NETWORK_LABEL,
                        &[("name", &text::line(&node.name))],
                    ),
                    on: state.network_allowed(*id),
                    warning: i18n.t(keys::AUR_REVIEW_NETWORK_WARNING_DETAIL),
                    emphasized: i18n.t(keys::AUR_REVIEW_NETWORK_EMPHASIZED_DETAIL),
                    fetchers: (!node.fetchers.is_empty())
                        .then(|| i18n.t(keys::AUR_REVIEW_NETWORK_FETCHERS_DETAIL)),
                },
                other_arch: node.other_arch.then(|| OtherArchFacts {
                    reason: i18n.t(keys::AUR_REVIEW_OTHER_ARCH_REASON),
                    label: i18n.t(keys::AUR_REVIEW_OTHER_ARCH_LABEL),
                    on: state.tried_anyway(*id),
                }),
            })
            .collect();

        let reason = blocked.err().map(|why| blocked_reason(state, why, i18n));
        Self {
            title: i18n.t(keys::AUR_REVIEW_TITLE),
            app: format!("{} {}", text::line(&root.name), text::line(&root.version)),
            summary: i18n.t(keys::AUR_REVIEW_SUMMARY),
            password: i18n.t(keys::AUR_REVIEW_PASSWORD),
            meta: meta(root, i18n),
            out_of_date: root
                .out_of_date
                .then(|| i18n.t(keys::AUR_REVIEW_OUT_OF_DATE)),
            total: i18n.t_count_with(
                keys::AUR_REVIEW_FILES_TOTAL,
                total.files as u64,
                &[("size", &format::size(i18n, total.bytes))],
            ),
            deps_heading: (nodes.len() > 1).then(|| i18n.t(keys::AUR_REVIEW_DEPS_HEADING)),
            nodes: node_facts,
            details_title: i18n.t(keys::REVIEW_SEE_DETAILS),
            details_open: state.details_open(),
            details: state.details_open().then(|| details(state, i18n)),
            cancel: i18n.t(keys::ACTION_VERB_CANCEL),
            confirm: i18n.t(keys::AUR_REVIEW_CONFIRM),
            can_confirm: reason.is_none(),
            reason,
        }
    }
}

/// Maintainer, votes and last update, in one line.
fn meta(node: &AurNode, i18n: &I18n) -> String {
    let mut parts = vec![match &node.maintainer {
        Some(name) => i18n.t_with(
            keys::AUR_REVIEW_META_MAINTAINER,
            &[("name", &text::line(name))],
        ),
        None => i18n.t(keys::AUR_REVIEW_META_ORPHAN),
    }];
    parts.push(i18n.t_count(keys::AUR_REVIEW_META_VOTES, u64::from(node.votes)));
    if let Some(secs) = node.last_updated {
        parts.push(i18n.t_with(
            keys::AUR_REVIEW_META_UPDATED,
            &[("date", &format::month_year(i18n, secs))],
        ));
    }
    parts.join(" · ")
}

fn refusal_text(why: Refusal, i18n: &I18n) -> String {
    i18n.t(match why {
        Refusal::Unpinned => keys::AUR_REVIEW_REFUSAL_UNPINNED,
        Refusal::WeakSum => keys::AUR_REVIEW_REFUSAL_WEAK_SUM,
        Refusal::Insecure => keys::AUR_REVIEW_REFUSAL_INSECURE,
        Refusal::Signed => keys::AUR_REVIEW_REFUSAL_SIGNED,
        Refusal::Unusable => keys::AUR_REVIEW_REFUSAL_UNUSABLE,
        Refusal::TooManySources => keys::AUR_REVIEW_REFUSAL_TOO_MANY_SOURCES,
        Refusal::InstallNotText => keys::AUR_REVIEW_REFUSAL_INSTALL_NOT_TEXT,
    })
}

/// The sentence under the button while it does not work.
fn blocked_reason(state: &AurReviewState, why: Blocked, i18n: &I18n) -> String {
    let name_of = |node: NodeId| {
        state
            .review()
            .node(node)
            .map_or_else(String::new, |n| text::line(&n.name))
    };
    match why {
        Blocked::Refused { node, why, .. } => i18n.t_with(
            keys::AUR_REVIEW_BLOCKED_REFUSED,
            &[
                ("name", &name_of(node)),
                ("reason", &refusal_text(why, i18n)),
            ],
        ),
        Blocked::OtherArch(node) => i18n.t_with(
            if BUILD_TRY_ANYWAY {
                keys::AUR_REVIEW_BLOCKED_OTHER_ARCH
            } else {
                keys::AUR_REVIEW_BLOCKED_NOT_FOR_THIS_COMPUTER
            },
            &[("name", &name_of(node))],
        ),
        Blocked::UnreadFiles(count) => i18n.t_count(keys::AUR_REVIEW_BLOCKED_UNREAD, count as u64),
        Blocked::NotTrusted(NodeId(0)) => i18n.t(keys::AUR_REVIEW_BLOCKED_NOT_TRUSTED),
        Blocked::NotTrusted(node) => i18n.t_with(
            keys::AUR_REVIEW_BLOCKED_NOT_TRUSTED_DEP,
            &[("name", &name_of(node))],
        ),
        Blocked::Started => i18n.t(keys::AUR_REVIEW_BLOCKED_STARTED),
    }
}

fn kind_text(kind: SourceKind, i18n: &I18n) -> String {
    i18n.t(match kind {
        SourceKind::Archive => keys::AUR_REVIEW_ADVANCED_SOURCE_KIND_ARCHIVE,
        SourceKind::File => keys::AUR_REVIEW_ADVANCED_SOURCE_KIND_FILE,
        SourceKind::Git => keys::AUR_REVIEW_ADVANCED_SOURCE_KIND_GIT,
        SourceKind::Other => keys::AUR_REVIEW_ADVANCED_SOURCE_KIND_OTHER,
    })
}

/// A git ref as the recipe writes it, a commit shortened.
fn ref_text(reference: &GitRefShown) -> String {
    match reference {
        GitRefShown::Head => "HEAD".to_string(),
        GitRefShown::Branch(name) => format!("branch={}", text::line(name)),
        GitRefShown::Tag(name) => format!("tag={}", text::line(name)),
        GitRefShown::Commit(id) => format!("commit={}", text::short(id, SHORT_HASH)),
    }
}

/// One source as a row: its address, then its kind, its sum and what the
/// build makes of it.
fn source_row(source: &Source, i18n: &I18n) -> Row {
    let sum = match &source.sum {
        Some(sum) => format!("{}:{}", text::line(&sum.algo), text::line(&sum.hex)),
        None => i18n.t(keys::AUR_REVIEW_ADVANCED_SOURCE_NO_SUM),
    };
    let status = match &source.status {
        SourceStatus::Allowed => i18n.t(keys::AUR_REVIEW_ADVANCED_SOURCE_ALLOWED),
        SourceStatus::Pinned {
            reference: Some(reference),
        } => i18n.t_with(
            keys::AUR_REVIEW_ADVANCED_SOURCE_PINNED,
            &[("ref", &ref_text(reference))],
        ),
        SourceStatus::Pinned { reference: None } => {
            i18n.t(keys::AUR_REVIEW_ADVANCED_SOURCE_PINNED_DOWNLOAD)
        }
        SourceStatus::Refused(why) => i18n.t_with(
            keys::AUR_REVIEW_ADVANCED_SOURCE_REFUSED,
            &[("reason", &refusal_text(*why, i18n))],
        ),
    };
    Row::Change(
        text::line(&source.url),
        [kind_text(source.kind, i18n), sum, status].join(" · "),
    )
}

/// The Advanced facts: every source with its sum and its fate, the tree of
/// packages to build, and the exact action.
fn details(state: &AurReviewState, i18n: &I18n) -> Details {
    let review = state.review();
    let nodes = review.nodes();
    let mut sections = Vec::new();
    for (_, _, node) in &nodes {
        if node.sources.is_empty() {
            continue;
        }
        sections.push(Section {
            heading: Some(i18n.t_with(
                keys::AUR_REVIEW_ADVANCED_SOURCES,
                &[("name", &text::line(&node.name))],
            )),
            rows: node.sources.iter().map(|s| source_row(s, i18n)).collect(),
        });
    }
    sections.push(Section {
        heading: Some(i18n.t(keys::AUR_REVIEW_ADVANCED_TREE)),
        rows: nodes
            .iter()
            .map(|(id, depth, node)| {
                let mut network = i18n.t(if state.network_allowed(*id) {
                    keys::AUR_REVIEW_ADVANCED_NETWORK_ALLOWED
                } else {
                    keys::AUR_REVIEW_ADVANCED_NETWORK_DENIED
                });
                if !node.fetchers.is_empty() {
                    let names: Vec<&str> = node.fetchers.iter().map(|f| fetcher_name(*f)).collect();
                    network = format!(
                        "{network} · {}",
                        i18n.t_with(
                            keys::AUR_REVIEW_ADVANCED_FETCHERS,
                            &[("names", &names.join(", "))],
                        )
                    );
                }
                let indent = if *depth == 0 {
                    String::new()
                } else {
                    format!("{}↳ ", "  ".repeat(depth - 1))
                };
                Row::Change(
                    format!("{indent}{}", text::line(&node.name)),
                    format!("{} · {network}", text::line(&node.version)),
                )
            })
            .collect(),
    });
    sections.push(Section {
        heading: Some(i18n.t(keys::AUR_REVIEW_ADVANCED_ACTION)),
        rows: vec![Row::Command {
            runs_as: i18n.t(keys::REVIEW_ADVANCED_RUNS_AS_ROOT),
            command: review
                .helper_action(state.network(), state.ignore_arch())
                .display_for_reading(),
        }],
    });
    Details { sections }
}

/// What a file's body is, for the tests and the viewer: its text, or the
/// words that say it is not text.
pub fn binary_note(size: u64, sha256: &str, i18n: &I18n) -> String {
    i18n.t_with(
        keys::AUR_REVIEW_FILES_BINARY,
        &[
            ("size", &format::size(i18n, size)),
            ("sha256", &text::line(sha256)),
        ],
    )
}

/// The text the viewer shows for a file: the recipe's own text, made
/// visible, or the note of a file that is not text.
pub fn shown_text(file: &super::model::RecipeFile, i18n: &I18n) -> String {
    match &file.body {
        FileBody::Text(body) => text::block(body),
        FileBody::Binary { sha256 } => binary_note(file.size, sha256, i18n),
    }
}
