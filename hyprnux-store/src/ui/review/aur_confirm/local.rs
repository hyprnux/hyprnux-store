//! The strings of a local run's sheets (`planner::local_runner`): the
//! warning before the recipe is downloaded, the question about the
//! repository items the builds need, the one about each built app, asked
//! before any password, and, for a change of version, the removal of the
//! app installed now, asked once all is built. Plain values, as
//! [`facts`](super::facts)'s.
//!
//! The values come from the AUR or from the person's own build: each goes
//! through [`text::line`](crate::ui::review::aur::text::line), shown
//! literally.

use super::super::facts::{Details, Row, Section};
use crate::i18n::keys;
use crate::i18n::I18n;
use crate::planner::local_runner::{DepsAsk, LocalPhase, PackageAsk, RemoveAsk};
use crate::ui::format;
use crate::ui::review::aur::text::line;

/// The warning shown when Install is pressed, before anything is
/// downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarningFacts {
    pub title: String,
    pub subtitle: String,
    pub basic: String,
    pub next: String,
    pub cancel: String,
    pub confirm: String,
}

impl WarningFacts {
    pub fn of(name: &str, i18n: &I18n) -> Self {
        Self {
            title: i18n.t(keys::AUR_REVIEW_TITLE),
            subtitle: line(name),
            basic: i18n.t(keys::AUR_FLOW_WARNING_BASIC),
            next: i18n.t(keys::AUR_FLOW_WARNING_NEXT),
            cancel: i18n.t(keys::ACTION_VERB_CANCEL),
            confirm: i18n.t(keys::AUR_FLOW_WARNING_CONTINUE),
        }
    }
}

/// The repository items the builds need, asked once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepsFacts {
    pub title: String,
    pub subtitle: String,
    pub headline: String,
    pub summary: String,
    /// Each item, with why it is installed.
    pub lines: Vec<(String, String)>,
    /// What comes with them: system updates.
    pub notes: Vec<String>,
    pub password: String,
    pub details_title: String,
    pub details_open: bool,
    pub details: Option<Details>,
    pub cancel: String,
    pub confirm: String,
}

impl DepsFacts {
    pub fn of(name: &str, deps: &DepsAsk, details_open: bool, i18n: &I18n) -> Self {
        let name = line(name);
        let count = deps.added.len() as u64;
        let summary = match deps.download_bytes {
            Some(bytes) => i18n.t_count_with(
                keys::REVIEW_INSTALL_SUMMARY_SIZE,
                count,
                &[("size", &format::size(i18n, bytes))],
            ),
            None => i18n.t_count(keys::REVIEW_INSTALL_SUMMARY, count),
        };
        let needed = i18n.t(keys::AUR_CONFIRM_DEPS_NEEDED);
        let mut notes = Vec::new();
        if deps.updated > 0 {
            notes.push(i18n.t_count(keys::AUR_CONFIRM_DEPS_UPDATES, deps.updated as u64));
        }
        Self {
            title: i18n.t_with(keys::AUR_CONFIRM_DEPS_TITLE, &[("name", &name)]),
            subtitle: i18n.t(keys::AUR_CONFIRM_DEPS_SUBTITLE),
            headline: i18n.t_with(keys::AUR_CONFIRM_DEPS_HEADLINE, &[("name", &name)]),
            summary,
            lines: deps
                .added
                .iter()
                .map(|added| (line(added.as_str()), needed.clone()))
                .collect(),
            notes,
            password: i18n.t(keys::AUR_CONFIRM_DEPS_PASSWORD),
            details_title: i18n.t(keys::REVIEW_SEE_DETAILS),
            details_open,
            details: details_open.then(|| commands_details(&deps.commands, i18n)),
            cancel: i18n.t(keys::ACTION_VERB_CANCEL),
            confirm: i18n.t(keys::ACTION_VERB_INSTALL),
        }
    }
}

/// The commands a step runs as root, exactly.
fn commands_details(commands: &[String], i18n: &I18n) -> Details {
    Details {
        sections: vec![Section {
            heading: Some(i18n.t(keys::REVIEW_ADVANCED_COMMAND)),
            rows: commands
                .iter()
                .map(|command| Row::Command {
                    runs_as: i18n.t(keys::REVIEW_ADVANCED_RUNS_AS_ROOT),
                    command: line(command),
                })
                .collect(),
        }],
    }
}

/// A change of version, all built and confirmed: the removal of the app
/// installed now, as a removal's review says it (what goes, what goes
/// with it), then what follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveFacts {
    pub title: String,
    pub subtitle: String,
    pub headline: String,
    pub summary: String,
    /// Each item that goes: the app's own, then what goes with them.
    pub lines: Vec<(String, String)>,
    /// What is kept, then what follows.
    pub notes: Vec<String>,
    pub password: String,
    pub details_title: String,
    pub details_open: bool,
    pub details: Option<Details>,
    pub cancel: String,
    pub confirm: String,
}

impl RemoveFacts {
    /// `app` is the name of the app being changed.
    pub fn of(app: &str, remove: &RemoveAsk, details_open: bool, i18n: &I18n) -> Self {
        let app = line(app);
        let (target, with) = (
            i18n.t(keys::AUR_CONFIRM_REMOVE_TARGET),
            i18n.t(keys::AUR_CONFIRM_REMOVE_WITH),
        );
        Self {
            title: i18n.t_with(keys::REVIEW_REMOVE_TITLE, &[("name", &app)]),
            subtitle: i18n.t(keys::AUR_CONFIRM_REMOVE_SUBTITLE),
            headline: i18n.t_with(keys::AUR_CONFIRM_REMOVE_HEADLINE, &[("name", &app)]),
            summary: i18n.t_count(keys::REVIEW_REMOVE_SUMMARY, remove.removed.len() as u64),
            lines: remove
                .removed
                .iter()
                .map(|name| {
                    let why = if remove.targets.contains(name) {
                        &target
                    } else {
                        &with
                    };
                    (line(name.as_str()), why.clone())
                })
                .collect(),
            notes: vec![
                i18n.t(keys::AUR_CONFIRM_REMOVE_KEPT),
                i18n.t(keys::AUR_CONFIRM_REMOVE_THEN),
            ],
            password: i18n.t(keys::AUR_CONFIRM_REMOVE_PASSWORD),
            details_title: i18n.t(keys::REVIEW_SEE_DETAILS),
            details_open,
            details: details_open.then(|| commands_details(&remove.commands, i18n)),
            cancel: i18n.t(keys::ACTION_VERB_CANCEL),
            confirm: i18n.t(keys::AUR_CONFIRM_REMOVE_CONFIRM),
        }
    }
}

/// What was built, before the password: what the person confirms is
/// what is sent to root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFacts {
    pub title: String,
    pub subtitle: String,
    /// The warning, in plain words.
    pub warning: String,
    /// It has an install script, which root runs.
    pub root_scripts: Option<String>,
    /// The app this one is built for, when it is a dependency of it.
    pub needed: Option<String>,
    /// Its name and version, and its size.
    pub built: (String, String),
    /// The fingerprint label, then the fingerprint of the file that is sent.
    pub fingerprint: (String, String),
    pub details_title: String,
    pub details_open: bool,
    pub details: Option<Details>,
    pub cancel: String,
    pub confirm: String,
}

impl PackageFacts {
    /// `app` is the name of the app the person asked for; `maintainer` the
    /// AUR's name for whoever keeps its recipe.
    pub fn of(
        app: &str,
        maintainer: Option<&str>,
        package: &PackageAsk,
        details_open: bool,
        i18n: &I18n,
    ) -> Self {
        let name = line(package.name.as_str());
        let sha256 = package.sha256.to_hex();
        Self {
            title: i18n.t_with(keys::AUR_CONFIRM_INSTALL_TITLE, &[("name", &name)]),
            subtitle: i18n.t(keys::AUR_CONFIRM_INSTALL_SUBTITLE),
            warning: i18n.t(keys::AUR_CONFIRM_LOCAL_WARNING),
            root_scripts: package
                .has_install
                .then(|| i18n.t(keys::AUR_CONFIRM_LOCAL_ROOT_SCRIPTS)),
            needed: (package.node + 1 < package.of)
                .then(|| i18n.t_with(keys::AUR_CONFIRM_LOCAL_NEEDED, &[("name", &line(app))])),
            built: (
                name,
                i18n.t_with(
                    keys::AUR_CONFIRM_INSTALL_BUILT,
                    &[
                        ("version", &line(package.version.as_str())),
                        ("size", &format::size(i18n, package.size)),
                    ],
                ),
            ),
            fingerprint: (i18n.t(keys::AUR_CONFIRM_LOCAL_FINGERPRINT), sha256.clone()),
            details_title: i18n.t(keys::REVIEW_SEE_DETAILS),
            details_open,
            details: details_open.then(|| package_details(maintainer, &sha256, package, i18n)),
            cancel: i18n.t(keys::ACTION_VERB_CANCEL),
            confirm: i18n.t(keys::ACTION_VERB_INSTALL),
        }
    }
}

/// Advanced: whose recipe it is and how it was made, the fingerprint, the
/// two limits, then the two exact commands.
fn package_details(
    maintainer: Option<&str>,
    sha256: &str,
    package: &PackageAsk,
    i18n: &I18n,
) -> Details {
    let sentence = match maintainer {
        Some(maintainer) => i18n.t_with(
            keys::AUR_CONFIRM_ADVANCED_LOCAL_RECIPE,
            &[("maintainer", &line(maintainer)), ("sha256", sha256)],
        ),
        None => i18n.t_with(
            keys::AUR_CONFIRM_ADVANCED_LOCAL_RECIPE_ORPHAN,
            &[("sha256", sha256)],
        ),
    };
    Details {
        sections: vec![
            Section {
                heading: None,
                rows: vec![
                    Row::Text(sentence),
                    Row::KeyValue(
                        i18n.t(keys::AUR_CONFIRM_ADVANCED_SHA256),
                        sha256.to_string(),
                    ),
                ],
            },
            Section {
                heading: None,
                rows: vec![
                    Row::Text(i18n.t(keys::AUR_CONFIRM_ADVANCED_LOCAL_UNCHECKED)),
                    Row::Text(i18n.t(keys::AUR_CONFIRM_ADVANCED_LOCAL_STAYS)),
                ],
            },
            Section {
                heading: Some(i18n.t(keys::REVIEW_ADVANCED_COMMAND)),
                rows: vec![
                    Row::Command {
                        runs_as: i18n.t(keys::REVIEW_ADVANCED_RUNS_AS_USER),
                        command: line(&package.makepkg),
                    },
                    Row::Command {
                        runs_as: i18n.t(keys::REVIEW_ADVANCED_RUNS_AS_ROOT),
                        command: line(&package.install),
                    },
                ],
            },
        ],
    }
}

/// The action panel's line while a local run is at `phase`.
pub fn phase_text(phase: LocalPhase, asking: bool, i18n: &I18n) -> String {
    if asking {
        return i18n.t(keys::AUR_FLOW_PHASE_CONFIRM);
    }
    match phase {
        LocalPhase::Deps => i18n.t(keys::AUR_FLOW_PHASE_LOCAL_DEPS),
        LocalPhase::Building { node, of } if of > 1 => i18n.t_with(
            keys::AUR_FLOW_PHASE_LOCAL_BUILDING,
            &[("node", &(node + 1).to_string()), ("of", &of.to_string())],
        ),
        LocalPhase::Building { .. } => i18n.t(keys::AUR_FLOW_PHASE_BUILDING),
        LocalPhase::Installing { .. } => i18n.t(keys::ACTION_PHASE_APPLYING_INSTALL),
        LocalPhase::Removing => i18n.t(keys::ACTION_PHASE_APPLYING_REMOVE),
    }
}
