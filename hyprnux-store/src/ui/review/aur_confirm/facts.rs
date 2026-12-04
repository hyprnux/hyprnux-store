//! What the AUR flow's sheets say, as strings: the value the views draw and
//! the tests read. Basic's words come first; the Advanced facts exist only
//! while the details are open.
//!
//! Every name, version, address and hash here comes from the AUR or from
//! the root helper's reading of it: each goes through
//! [`text::line`](crate::ui::review::aur::text::line), shown literally.

use std::collections::BTreeSet;

use super::super::facts::{Details, Row, Section};
use super::prepare::{HandRefusal, PrepareFailure};
use super::state::StartRefusal;
use crate::actions::AurShown;
use crate::aur::recipe::RecipeChanged;
use crate::catalog::community::VariantKind;
use crate::helper::aur::protocol::{
    AurOutcome, AurPlanLine, BaseTree, BuildPlan, Built, PlannedNode, PlannedSource,
};
use crate::helper::aur::protocol::{AurPhase, AurPhaseMessage};
use crate::i18n::keys;
use crate::i18n::I18n;
use crate::ident::SourceSum;
use crate::planner::local_runner::LocalPhase;
use crate::runners::ConfirmBlocked;
use crate::sources::updates::community::{Caution, Exclusion};
use crate::ui::format;
use crate::ui::level::Level;
use crate::ui::review::aur::model::fetcher_name;
use crate::ui::review::aur::text::line;
use crate::ui::updates::model::exclusion_why;
use crate::ui::variant_picker::kind_key;

/// A source of the build plan: its node, then its place among the node's
/// downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceAt {
    pub node: usize,
    pub source: usize,
}

/// The sources of `plan` the store pinned itself (the author gave no strong
/// sum): each is listed on its own line, and the plan's one confirmation
/// (its hash) covers exactly those bytes.
pub fn pinned_sources(plan: &BuildPlan) -> Vec<SourceAt> {
    plan.nodes
        .as_slice()
        .iter()
        .enumerate()
        .flat_map(|(node, planned)| {
            planned
                .sources
                .as_slice()
                .iter()
                .enumerate()
                .filter(|(_, source)| source.pinned)
                .map(move |(source, _)| SourceAt { node, source })
        })
        .collect()
}

/// Whether `plan` pins a download of the app's own recipe (node 0): the
/// author declared no strong sum for it. The author's binary taken by the
/// preference is refused then.
pub fn own_download_pinned(plan: &BuildPlan) -> bool {
    pinned_sources(plan).iter().any(|at| at.node == 0)
}

/// The buttons that take another variant of the app: its name on each.
pub fn other_variants(others: &[VariantKind], i18n: &I18n) -> Vec<(VariantKind, String)> {
    others
        .iter()
        .map(|&kind| (kind, i18n.t(kind_key(kind))))
        .collect()
}

/// Whether the source's own weak sum also matched what was received.
///
/// The hook of the added warning for a weak-sum source:
/// the protocol does not say it yet, so it is never shown.
fn weak_sum_matched(_source: &PlannedSource) -> bool {
    false
}

/// What the build_plan confirm needs besides the plan.
#[derive(Debug, Clone, Copy)]
pub struct BuildInputs<'a> {
    /// The app's name, as the catalog shows it.
    pub name: &'a str,
    /// Advanced: a pinned source's sha256 in full (Basic shortens it).
    pub full_hashes: bool,
    /// The nodes that install the author's prebuilt binary (a `-bin`
    /// variant).
    pub prebuilt: &'a BTreeSet<usize>,
    /// The author's binary, taken by the preference: refused when the plan
    /// pins one of its own downloads.
    pub silent_binary: bool,
    /// The app's other variants, offered when the plan is refused.
    pub others: &'a [VariantKind],
    pub details_open: bool,
}

/// One node of the plan, in Basic words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeLine {
    /// Its name and version.
    pub title: String,
    /// Whether it builds with the network, as ticked in the review.
    pub network: String,
    /// The `-bin` line: the author's binary, built elsewhere.
    pub prebuilt: Option<String>,
    /// Not made for this computer, built at the person's risk (the review
    /// had its tick).
    pub ignore_arch: Option<String>,
}

/// A source the store pinned, on its own line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedFacts {
    /// Its file name and size.
    pub line: String,
    /// Its sha256: shortened in Basic, whole in Advanced.
    pub sha256: (String, String),
    /// « Aucun contrôle d’intégrité de l’auteur ».
    pub no_check: String,
    /// The weak sum matched too.
    pub weak: Option<String>,
}

/// The build_plan confirm's strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildFacts {
    pub title: String,
    pub subtitle: String,
    pub headline: String,
    pub nodes: Vec<NodeLine>,
    /// Heading of the pinned sources and the pinned warning under it,
    /// when there are any.
    pub pinned_heading: Option<(String, String)>,
    pub pinned: Vec<PinnedFacts>,
    pub password: String,
    pub details_title: String,
    pub details_open: bool,
    /// Only while open.
    pub details: Option<Details>,
    pub cancel: String,
    pub confirm: String,
    /// Why « Construire » is off: the author's binary, taken by the
    /// preference, comes with a download its author declared no strong sum
    /// for.
    pub refused: Option<String>,
    /// While refused: the heading and a button per other variant.
    pub others: Option<(String, Vec<(VariantKind, String)>)>,
}

impl BuildFacts {
    pub fn of(plan: &BuildPlan, inputs: BuildInputs<'_>, i18n: &I18n) -> Self {
        let name = line(inputs.name);
        let refused = inputs.silent_binary && own_download_pinned(plan);
        let nodes = plan
            .nodes
            .as_slice()
            .iter()
            .enumerate()
            .map(|(index, node)| NodeLine {
                title: node_title(node, i18n),
                network: i18n.t(if node.network {
                    keys::AUR_CONFIRM_BUILD_NETWORK_ON
                } else {
                    keys::AUR_CONFIRM_BUILD_NETWORK_OFF
                }),
                prebuilt: inputs
                    .prebuilt
                    .contains(&index)
                    .then(|| i18n.t(keys::AUR_CONFIRM_BUILD_PREBUILT)),
                ignore_arch: node
                    .ignore_arch
                    .then(|| i18n.t(keys::AUR_CONFIRM_BUILD_IGNORE_ARCH)),
            })
            .collect();
        let pinned: Vec<PinnedFacts> = pinned_sources(plan)
            .into_iter()
            .filter_map(|at| {
                let source = plan
                    .nodes
                    .as_slice()
                    .get(at.node)?
                    .sources
                    .as_slice()
                    .get(at.source)?;
                Some(pinned_facts(source, inputs.full_hashes, i18n))
            })
            .collect();
        Self {
            title: i18n.t_with(keys::AUR_CONFIRM_BUILD_TITLE, &[("name", &name)]),
            subtitle: i18n.t(keys::AUR_CONFIRM_BUILD_SUBTITLE),
            headline: i18n.t_with(keys::AUR_CONFIRM_BUILD_HEADLINE, &[("name", &name)]),
            nodes,
            pinned_heading: (!pinned.is_empty()).then(|| {
                (
                    i18n.t(keys::AUR_CONFIRM_BUILD_PINNED_HEADING),
                    i18n.t(keys::AUR_CONFIRM_BUILD_PINNED_WARNING),
                )
            }),
            pinned,
            password: i18n.t(keys::AUR_CONFIRM_BUILD_PASSWORD),
            details_title: i18n.t(keys::REVIEW_SEE_DETAILS),
            details_open: inputs.details_open,
            details: inputs.details_open.then(|| build_details(plan, i18n)),
            cancel: i18n.t(keys::ACTION_VERB_CANCEL),
            confirm: i18n.t(keys::AUR_CONFIRM_BUILD_CONFIRM),
            refused: refused.then(|| i18n.t(keys::AUR_CONFIRM_BUILD_BINARY_UNCHECKED)),
            others: (refused && !inputs.others.is_empty()).then(|| {
                (
                    i18n.t(keys::AUR_FLOW_OTHER_VARIANTS),
                    other_variants(inputs.others, i18n),
                )
            }),
        }
    }
}

fn node_title(node: &PlannedNode, i18n: &I18n) -> String {
    i18n.t_with(
        keys::AUR_CONFIRM_NODE,
        &[
            ("name", &line(node.base.as_str())),
            ("version", &line(node.version.as_str())),
        ],
    )
}

fn sum_hex(sum: &SourceSum) -> String {
    crate::hex::hex(sum.as_bytes())
}

fn sum_text(sum: &SourceSum) -> String {
    let algo = match sum.algo() {
        crate::ident::SourceSumAlgo::Sha256 => "sha256",
        crate::ident::SourceSumAlgo::Sha512 => "sha512",
        crate::ident::SourceSumAlgo::B2 => "b2",
    };
    format!("{algo}:{}", sum_hex(sum))
}

fn url_text(url: &crate::url::PublicUrl) -> String {
    line(&String::from(url.clone()))
}

/// How many hex digits of a pinned source's sha256 Basic shows.
const SHORT_HASH: usize = 12;

fn pinned_facts(source: &PlannedSource, full_hashes: bool, i18n: &I18n) -> PinnedFacts {
    let hex = sum_hex(&source.sum);
    let sha256 = if full_hashes || hex.len() <= SHORT_HASH {
        hex
    } else {
        format!("{}…", &hex[..SHORT_HASH])
    };
    PinnedFacts {
        line: format!(
            "{} · {}",
            line(source.file.as_str()),
            format::size(i18n, source.bytes)
        ),
        sha256: (i18n.t(keys::AUR_CONFIRM_BUILD_PINNED_SHA256), sha256),
        no_check: i18n.t(keys::AUR_CONFIRM_BUILD_PINNED_NO_CHECK),
        weak: weak_sum_matched(source).then(|| i18n.t(keys::AUR_CONFIRM_BUILD_PINNED_WEAK)),
    }
}

/// The plan's exact facts: per node its packages, downloads, git pins,
/// network, fetchers and the repository packages its container gets;
/// then the build's own.
fn build_details(plan: &BuildPlan, i18n: &I18n) -> Details {
    let nodes = plan.nodes.as_slice();
    let mut sections = Vec::new();
    for node in nodes {
        let mut rows = Vec::new();
        let packages: Vec<String> = node
            .pkgnames
            .as_slice()
            .iter()
            .map(|name| line(name.as_str()))
            .collect();
        rows.push(Row::KeyValue(
            i18n.t(keys::AUR_CONFIRM_ADVANCED_PACKAGES),
            packages.join(", "),
        ));
        for source in node.sources.as_slice() {
            let key = if source.pinned {
                keys::AUR_CONFIRM_ADVANCED_SOURCE_PINNED
            } else {
                keys::AUR_CONFIRM_ADVANCED_SOURCE
            };
            rows.push(Row::Change(
                line(source.file.as_str()),
                i18n.t_with(
                    key,
                    &[
                        ("url", &url_text(&source.url)),
                        ("sum", &sum_text(&source.sum)),
                        ("size", &format::size(i18n, source.bytes)),
                    ],
                ),
            ));
        }
        for git in node.git.as_slice() {
            rows.push(Row::Change(
                line(git.name.as_str()),
                i18n.t_with(
                    keys::AUR_CONFIRM_ADVANCED_GIT,
                    &[
                        ("url", &url_text(&git.url)),
                        ("ref", &git_ref(&git.reference)),
                        ("size", &format::size(i18n, git.bundle_bytes)),
                    ],
                ),
            ));
            rows.push(Row::KeyValue(
                i18n.t(keys::AUR_CONFIRM_ADVANCED_COMMIT),
                git.commit.to_string(),
            ));
            rows.push(Row::KeyValue(
                i18n.t(keys::AUR_CONFIRM_ADVANCED_TREE),
                git.tree.to_string(),
            ));
        }
        rows.push(Row::KeyValue(
            i18n.t(keys::AUR_CONFIRM_ADVANCED_NETWORK),
            i18n.t(if node.network {
                keys::AUR_CONFIRM_ADVANCED_NETWORK_ON
            } else {
                keys::AUR_CONFIRM_ADVANCED_NETWORK_OFF
            }),
        ));
        let fetchers: Vec<&str> = node
            .fetchers
            .as_slice()
            .iter()
            .map(|fetcher| fetcher_name(*fetcher))
            .collect();
        if !fetchers.is_empty() {
            rows.push(Row::KeyValue(
                i18n.t(keys::AUR_CONFIRM_ADVANCED_FETCHERS),
                fetchers.join(", "),
            ));
        }
        let after: Vec<String> = node
            .aur_deps
            .as_slice()
            .iter()
            .filter_map(|dep| nodes.get(dep.get()))
            .map(|dep| line(dep.base.as_str()))
            .collect();
        if !after.is_empty() {
            rows.push(Row::KeyValue(
                i18n.t(keys::AUR_CONFIRM_ADVANCED_AFTER),
                after.join(", "),
            ));
        }
        sections.push(Section {
            heading: Some(node_title(node, i18n)),
            rows,
        });
        let repo: Vec<Row> = node
            .repo_deps
            .as_slice()
            .iter()
            .map(|dep| {
                Row::Change(
                    format!("{}/{}", line(dep.repo.as_str()), line(dep.name.as_str())),
                    line(dep.version.as_str()),
                )
            })
            .collect();
        if !repo.is_empty() {
            sections.push(Section {
                heading: Some(i18n.t_with(
                    keys::AUR_CONFIRM_ADVANCED_REPO_DEPS,
                    &[("name", &line(node.base.as_str()))],
                )),
                rows: repo,
            });
        }
    }
    let resolvers: Vec<String> = plan
        .resolvers
        .as_slice()
        .iter()
        .map(ToString::to_string)
        .collect();
    sections.push(Section {
        heading: Some(i18n.t(keys::AUR_CONFIRM_ADVANCED_BUILD)),
        rows: vec![
            Row::KeyValue(
                i18n.t(keys::AUR_CONFIRM_ADVANCED_FETCHED),
                format::size(i18n, plan.fetched_bytes),
            ),
            Row::KeyValue(
                i18n.t(keys::AUR_CONFIRM_ADVANCED_DOWNLOAD),
                format::size(i18n, plan.download_bytes),
            ),
            Row::KeyValue(
                i18n.t(keys::AUR_CONFIRM_ADVANCED_BASE_TREE),
                i18n.t(match plan.base_tree {
                    BaseTree::Current => keys::AUR_CONFIRM_ADVANCED_BASE_TREE_CURRENT,
                    BaseTree::Updated => keys::AUR_CONFIRM_ADVANCED_BASE_TREE_UPDATED,
                    BaseTree::Created => keys::AUR_CONFIRM_ADVANCED_BASE_TREE_CREATED,
                }),
            ),
            Row::KeyValue(
                i18n.t(keys::AUR_CONFIRM_ADVANCED_RESOLVERS),
                if resolvers.is_empty() {
                    i18n.t(keys::AUR_CONFIRM_ADVANCED_RESOLVERS_NONE)
                } else {
                    resolvers.join(", ")
                },
            ),
            Row::KeyValue(
                i18n.t(keys::AUR_CONFIRM_ADVANCED_TRANSACTION),
                plan.id.to_string(),
            ),
        ],
    });
    Details { sections }
}

/// A git source's declared ref, as written in its fragment.
fn git_ref(reference: &crate::ident::GitRef) -> String {
    use crate::ident::GitRef;
    match reference {
        GitRef::Default => "HEAD".to_string(),
        GitRef::Commit(id) => id.to_string(),
        GitRef::Tag(name) | GitRef::Branch(name) => line(name.as_str()),
    }
}

/// The install confirm's strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallFacts {
    pub title: String,
    pub subtitle: String,
    pub headline: String,
    /// What is installed, with its size: the count and the total.
    pub summary: String,
    /// Each line: a name, then its version, where it comes from and its
    /// size.
    pub lines: Vec<(String, String)>,
    /// What acts with administrator rights (an install script, setuid
    /// files, services, system hooks), then removals and replacements, in
    /// plain words: Basic shows them.
    pub notes: Vec<String>,
    pub details_title: String,
    pub details_open: bool,
    pub details: Option<Details>,
    pub cancel: String,
    pub confirm: String,
}

impl InstallFacts {
    /// `built` is what the build made: each built line's size comes from
    /// it, by file name.
    pub fn of(
        name: &str,
        outcome: &AurOutcome,
        built: Option<&Built>,
        details_open: bool,
        i18n: &I18n,
    ) -> Self {
        let name = line(name);
        let built_size = |file: &crate::ident::PackageFileName| {
            built.and_then(|built| {
                built
                    .packages
                    .as_slice()
                    .iter()
                    .find(|package| &package.file == file)
                    .map(|package| package.size)
            })
        };
        let mut total = outcome.download_bytes;
        let lines = outcome
            .plan
            .iter()
            .map(|plan_line| match plan_line {
                AurPlanLine::Built(package) => {
                    let size = built_size(&package.file);
                    total = total.saturating_add(size.unwrap_or(0));
                    (
                        line(package.name.as_str()),
                        i18n.t_with(
                            keys::AUR_CONFIRM_INSTALL_BUILT,
                            &[
                                ("version", &line(package.version.as_str())),
                                (
                                    "size",
                                    &size.map_or_else(String::new, |size| format::size(i18n, size)),
                                ),
                            ],
                        ),
                    )
                }
                AurPlanLine::Repo(package) => (
                    line(package.name.as_str()),
                    i18n.t_with(
                        keys::AUR_CONFIRM_INSTALL_NEEDED,
                        &[("version", &line(&package.version))],
                    ),
                ),
            })
            .collect();
        let mut notes = flag_notes(outcome, i18n);
        let taken = outcome.removals.len() + outcome.replacements.len();
        if taken > 0 {
            notes.push(i18n.t_count(keys::AUR_CONFIRM_INSTALL_REMOVALS, taken as u64));
        }
        Self {
            title: i18n.t_with(keys::AUR_CONFIRM_INSTALL_TITLE, &[("name", &name)]),
            subtitle: i18n.t(keys::AUR_CONFIRM_INSTALL_SUBTITLE),
            headline: i18n.t_with(keys::AUR_CONFIRM_INSTALL_HEADLINE, &[("name", &name)]),
            summary: i18n.t_count_with(
                keys::REVIEW_INSTALL_SUMMARY_SIZE,
                outcome.plan.len() as u64,
                &[("size", &format::size(i18n, total))],
            ),
            lines,
            notes,
            details_title: i18n.t(keys::REVIEW_SEE_DETAILS),
            details_open,
            details: details_open.then(|| install_details(outcome, built, i18n)),
            cancel: i18n.t(keys::ACTION_VERB_CANCEL),
            confirm: i18n.t(keys::ACTION_VERB_INSTALL),
        }
    }
}

/// What the built packages hold that acts with administrator rights, in
/// Basic words, from the summaries root's checker gave: an install script
/// (it runs as root), setuid or setgid files, systemd units, pacman hooks.
/// One line per kind, whichever packages have it.
fn flag_notes(outcome: &AurOutcome, i18n: &I18n) -> Vec<String> {
    let summaries: Vec<_> = outcome
        .plan
        .iter()
        .filter_map(|plan_line| match plan_line {
            AurPlanLine::Built(package) => Some(&package.summary),
            AurPlanLine::Repo(_) => None,
        })
        .collect();
    [
        (
            summaries.iter().any(|s| s.install_script.is_some()),
            keys::AUR_CONFIRM_INSTALL_SCRIPT,
        ),
        (
            summaries.iter().any(|s| s.setid_entries > 0),
            keys::AUR_CONFIRM_INSTALL_SETID,
        ),
        (
            summaries.iter().any(|s| s.systemd_units > 0),
            keys::AUR_CONFIRM_INSTALL_UNITS,
        ),
        (
            summaries.iter().any(|s| s.pacman_hooks > 0),
            keys::AUR_CONFIRM_INSTALL_HOOKS,
        ),
    ]
    .into_iter()
    .filter(|(has, _)| *has)
    .map(|(_, key)| i18n.t(key))
    .collect()
}

/// The install's exact facts: what each built package holds, what it
/// replaces or removes, and the commands the commit runs.
fn install_details(outcome: &AurOutcome, built: Option<&Built>, i18n: &I18n) -> Details {
    let mut sections = Vec::new();
    let mut rows = Vec::new();
    for plan_line in &outcome.plan {
        match plan_line {
            AurPlanLine::Built(package) => {
                let summary = &package.summary;
                rows.push(Row::Change(
                    line(package.file.as_str()),
                    i18n.t_with(
                        keys::AUR_CONFIRM_ADVANCED_SUMMARY,
                        &[
                            ("entries", &summary.entries.to_string()),
                            ("outside", &summary.outside_usr.to_string()),
                            ("setid", &summary.setid_entries.to_string()),
                            ("units", &summary.systemd_units.to_string()),
                            ("hooks", &summary.pacman_hooks.to_string()),
                        ],
                    ),
                ));
                if let Some(sha) = summary.install_script {
                    rows.push(Row::KeyValue(
                        i18n.t(keys::AUR_CONFIRM_ADVANCED_INSTALL_SCRIPT),
                        sha.to_hex(),
                    ));
                }
                let sha = built.and_then(|built| {
                    built
                        .packages
                        .as_slice()
                        .iter()
                        .find(|built| built.file == package.file)
                        .map(|built| built.sha256)
                });
                if let Some(sha) = sha {
                    rows.push(Row::KeyValue(
                        i18n.t(keys::AUR_CONFIRM_ADVANCED_SHA256),
                        sha.to_hex(),
                    ));
                }
            }
            AurPlanLine::Repo(package) => rows.push(Row::Change(
                format!(
                    "{}/{}",
                    line(package.repo.as_str()),
                    line(package.name.as_str())
                ),
                line(&package.version),
            )),
        }
    }
    sections.push(Section {
        heading: Some(i18n.t(keys::REVIEW_ADVANCED_CHANGES)),
        rows,
    });
    let mut taken: Vec<Row> = outcome
        .removals
        .iter()
        .map(|removal| Row::Change(line(removal.name.as_str()), line(&removal.version)))
        .collect();
    taken.extend(outcome.replacements.iter().map(|replacement| {
        Row::Change(
            line(replacement.old.as_str()),
            line(&replacement.new.to_string()),
        )
    }));
    if !taken.is_empty() {
        sections.push(Section {
            heading: Some(i18n.t(keys::AUR_CONFIRM_ADVANCED_TAKEN)),
            rows: taken,
        });
    }
    let commands: Vec<Row> = outcome
        .commit_argv
        .iter()
        .map(|argv| Row::Command {
            runs_as: i18n.t(keys::REVIEW_ADVANCED_RUNS_AS_ROOT),
            command: line(&argv.join(" ")),
        })
        .collect();
    if !commands.is_empty() {
        sections.push(Section {
            heading: Some(i18n.t(keys::REVIEW_ADVANCED_COMMAND)),
            rows: commands,
        });
    }
    sections.push(Section {
        heading: None,
        rows: vec![Row::KeyValue(
            i18n.t(keys::AUR_CONFIRM_ADVANCED_TRANSACTION),
            outcome.id.to_string(),
        )],
    });
    Details { sections }
}

/// The texts of a prepare that failed: the cause in plain words, and in
/// Advanced its exact detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureFacts {
    pub basic: String,
    /// Advanced only.
    pub detail: Option<String>,
}

impl FailureFacts {
    pub fn of(failure: &PrepareFailure, level: Level, i18n: &I18n) -> Self {
        let (basic, detail) = failure_texts(failure, i18n);
        Self {
            basic,
            detail: level
                .is_advanced()
                .then(|| i18n.t_with(keys::AUR_FLOW_FAILED_DETAIL, &[("error", &detail)])),
        }
    }
}

/// Each cause its own plain sentence (never a generic text for a cause the
/// store knows), and the exact cause.
fn failure_texts(failure: &PrepareFailure, i18n: &I18n) -> (String, String) {
    use crate::aur::recipe::PrepareError as E;
    use crate::ui::review::aur::model::ModelError;
    let plain = |key| (i18n.t(key), line(&failure.to_string()));
    match failure {
        #[cfg(feature = "net")]
        PrepareFailure::Prepare(E::Net { base, error }) => {
            let basic = net_basic(error, i18n);
            let detail = format!("{}: {}", line(base.as_str()), error.detail_text(i18n));
            (basic, detail)
        }
        PrepareFailure::Prepare(E::Snapshot { .. }) => plain(keys::AUR_FLOW_FAILED_UNSAFE),
        PrepareFailure::Prepare(E::Srcinfo { .. }) => plain(keys::AUR_FLOW_FAILED_UNREADABLE),
        PrepareFailure::Prepare(E::WrongBase { .. }) => plain(keys::AUR_FLOW_FAILED_WRONG),
        PrepareFailure::Prepare(E::Plan(error)) => {
            let args = error.detail_args();
            let args: Vec<(&str, &str)> = args
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            (
                i18n.t(error.basic_key()),
                i18n.t_with(error.detail_key(), &args),
            )
        }
        PrepareFailure::Prepare(E::Model(error)) => plain(match error {
            ModelError::TooDeep | ModelError::TooMany => keys::AUR_FLOW_FAILED_TOO_BIG,
            ModelError::NoName | ModelError::NoPkgbuild => keys::AUR_FLOW_FAILED_UNREADABLE,
        }),
        PrepareFailure::Prepare(E::CacheHome(_)) => plain(keys::AUR_FLOW_FAILED_NO_FOLDER),
        PrepareFailure::Prepare(E::Cache(_)) => plain(keys::AUR_FLOW_FAILED_CACHE),
        PrepareFailure::Prepare(E::NoCache) => plain(keys::AUR_FLOW_FAILED_DEV_BUILD),
        PrepareFailure::Prepare(E::Cancelled) => plain(keys::AUR_FLOW_FAILED_STOPPED),
        PrepareFailure::DbCopy(_) | PrepareFailure::DbRead(_) => {
            plain(keys::AUR_FLOW_FAILED_SYSTEM)
        }
        PrepareFailure::AurOff => plain(keys::AUR_FLOW_FAILED_OFF),
        PrepareFailure::NoPacman => plain(keys::AUR_FLOW_FAILED_NO_MANAGER),
        PrepareFailure::NoIndex => plain(keys::AUR_FLOW_FAILED_NO_INDEX),
        PrepareFailure::NoNetwork => plain(keys::AUR_FLOW_FAILED_NO_NETWORK),
        PrepareFailure::Stopped(_) => plain(keys::AUR_FLOW_FAILED_INTERNAL),
        // An app installed outside the store, checked again: the network's
        // own sentence, the AUR's answer, or why it no longer passes.
        #[cfg(feature = "net")]
        PrepareFailure::Hand(HandRefusal::Net { name, error }) => {
            let basic = net_basic(error, i18n);
            let detail = format!("{}: {}", line(name.as_str()), error.detail_text(i18n));
            (basic, detail)
        }
        PrepareFailure::Hand(HandRefusal::Answer { .. }) => plain(keys::AUR_FLOW_FAILED_SERVER),
        PrepareFailure::Hand(HandRefusal::NotListed(_)) => plain(keys::AUR_FLOW_FAILED_NOT_FOUND),
        PrepareFailure::Hand(HandRefusal::NotEligible { why, .. }) => (
            i18n.t_with(
                keys::AUR_FLOW_FAILED_NOT_ELIGIBLE,
                &[("why", &i18n.t(exclusion_why(*why)))],
            ),
            line(&failure.to_string()),
        ),
        PrepareFailure::Hand(HandRefusal::SyncRepo(_)) => plain(keys::AUR_FLOW_FAILED_SYNC_REPO),
    }
}

/// The line above the review of an app installed outside the store
/// ([`Caution`]), at both levels: its author may have changed, read the
/// whole recipe; for one whose recipe was created again after the install,
/// that it may not be the same app (the conditions for such a source).
pub fn caution_text(caution: Caution, i18n: &I18n) -> String {
    let elsewhere = i18n.t(keys::AUR_FLOW_ELSEWHERE);
    match caution {
        Caution::Excluded(Exclusion::Recreated) => {
            format!("{elsewhere} {}", i18n.t(keys::AUR_FLOW_RECREATED))
        }
        Caution::Elsewhere | Caution::Excluded(_) => elsewhere,
    }
}

/// A download of the recipe that failed, in plain words: the network's
/// own sentence where it is about the connection, else what the AUR or
/// the store did.
#[cfg(feature = "net")]
fn net_basic(error: &crate::net::error::FetchError, i18n: &I18n) -> String {
    use crate::net::error::{FetchError as F, Refusal};
    let key = match error {
        F::Status(404) => keys::AUR_FLOW_FAILED_NOT_FOUND,
        F::Status(_) => keys::AUR_FLOW_FAILED_SERVER,
        F::Refused(Refusal::Consent | Refusal::SourceOff) => keys::AUR_FLOW_FAILED_OFF,
        F::Refused(_) => keys::AUR_FLOW_FAILED_DEV_BUILD,
        F::TooLarge { .. } => keys::AUR_FLOW_FAILED_TOO_LARGE,
        F::Policy(_) | F::Tls(_) | F::Protocol(_) | F::HashMismatch => {
            keys::AUR_FLOW_FAILED_UNSAFE_DOWNLOAD
        }
        F::Io(_) => keys::AUR_FLOW_FAILED_CACHE,
        F::Cancelled => keys::AUR_FLOW_FAILED_STOPPED,
        F::Offline
        | F::CaptivePortal
        | F::ProxyUnsupported(_)
        | F::Dns
        | F::Connect
        | F::TimedOut(_)
        | F::Stalled => {
            return error
                .basic_text(i18n)
                .unwrap_or_else(|| i18n.t(keys::AUR_FLOW_FAILED_STOPPED));
        }
    };
    i18n.t(key)
}

/// Why the build did not start from the review: a build that may run
/// nothing, or the engine's refusal.
pub fn refusal_text(refusal: &StartRefusal, level: Level, i18n: &I18n) -> (String, Option<String>) {
    let (basic, detail) = match refusal {
        StartRefusal::Blocked(ConfirmBlocked::NoHelper) => (
            keys::REVIEW_BLOCKED_NO_HELPER_BASIC,
            Some(keys::REVIEW_BLOCKED_NO_HELPER_DETAIL),
        ),
        StartRefusal::Blocked(ConfirmBlocked::NoRunner) => (
            keys::REVIEW_BLOCKED_BASIC,
            Some(keys::REVIEW_BLOCKED_DETAIL),
        ),
        StartRefusal::Refused(_) => (keys::AUR_FLOW_REFUSED, None),
        StartRefusal::NotForThisComputer => (keys::AUR_FLOW_NOT_FOR_THIS_COMPUTER, None),
    };
    let detail = level.is_advanced().then(|| match (detail, refusal) {
        (Some(key), _) => i18n.t(key),
        (None, StartRefusal::Refused(error)) => i18n.t_with(
            keys::AUR_FLOW_FAILED_DETAIL,
            &[("error", &line(&error.to_string()))],
        ),
        (None, StartRefusal::Blocked(blocked)) => line(&blocked.to_string()),
        (None, StartRefusal::NotForThisComputer) => i18n.t(keys::AUR_FLOW_OTHER_ARCH_DETAIL),
    });
    (i18n.t(basic), detail)
}

/// The recipe changed between the reading and the build: the review shown
/// is of the recipe as it is now. The file named in Advanced.
pub fn changed_text(
    changed: &RecipeChanged,
    level: Level,
    i18n: &I18n,
) -> (String, Option<String>) {
    (
        i18n.t(keys::AUR_FLOW_CHANGED_BASIC),
        level.is_advanced().then(|| {
            i18n.t_with(
                keys::AUR_FLOW_CHANGED_DETAIL,
                &[
                    ("name", &line(changed.base.as_str())),
                    ("file", &line(changed.file.as_str())),
                ],
            )
        }),
    )
}

/// What an AUR action says while it runs: its phase, or the question it
/// waits on.
pub fn phase_text(phase: AurPhase, asking: bool, i18n: &I18n) -> String {
    if asking {
        return i18n.t(keys::AUR_FLOW_PHASE_CONFIRM);
    }
    i18n.t(match phase {
        AurPhase::Preparing => keys::AUR_FLOW_PHASE_PREPARING,
        AurPhase::Fetching => keys::AUR_FLOW_PHASE_FETCHING,
        AurPhase::Evaluating => keys::AUR_FLOW_PHASE_EVALUATING,
        AurPhase::Building => keys::AUR_FLOW_PHASE_BUILDING,
        AurPhase::Syncing => keys::AUR_FLOW_PHASE_SYNCING,
        AurPhase::Downloading => keys::ACTION_PHASE_DOWNLOADING,
        AurPhase::Checking => keys::AUR_FLOW_PHASE_CHECKING,
        AurPhase::Committing => keys::ACTION_PHASE_APPLYING_INSTALL,
        AurPhase::Finishing => keys::ACTION_PHASE_FINISHING,
    })
}

/// The Advanced lines of an AUR action: the recipe a phase is at, and
/// whether a recipe builds with the network.
pub fn advanced_lines(
    shown: &AurShown,
    phase: Option<AurPhaseMessage>,
    local: Option<LocalPhase>,
    i18n: &I18n,
) -> Vec<String> {
    let mut lines = Vec::new();
    let node = match local {
        Some(LocalPhase::Building { node, .. } | LocalPhase::Installing { node, .. }) => Some(node),
        Some(LocalPhase::Deps | LocalPhase::Removing) => None,
        None => phase.and_then(|phase| phase.node).map(|node| node.get()),
    };
    let at = node.and_then(|node| shown.bases.get(node));
    if let Some(base) = at {
        lines.push(i18n.t_with(keys::AUR_FLOW_ADVANCED_NODE, &[("name", &line(base))]));
    }
    if shown.network {
        lines.push(i18n.t(keys::AUR_FLOW_ADVANCED_NETWORK));
    }
    lines
}
