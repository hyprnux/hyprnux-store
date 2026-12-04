//! Where the AUR flow of one app is: preparing its review, the review
//! open, or its action running, with the question it waits on.

use std::collections::BTreeSet;
use std::sync::Arc;

use hyprnux_i18n::Locale;

use super::facts::{BuildFacts, BuildInputs, InstallFacts};
use super::local::{DepsFacts, PackageFacts, RemoveFacts};
use super::prepare::{PrepareFailure, PreparedRef};
use crate::aur::recipe::RecipeChanged;
use crate::backend::types::CancelToken;
use crate::catalog::community::VariantKind;
use crate::catalog::snapshot::ItemId;
use crate::helper::aur::protocol::{AurOutcome, BuildPlan, Built};
use crate::i18n::I18n;
use crate::ident::ActionId;
use crate::planner::aur_runner::AskId;
use crate::planner::local_runner::{DepsAsk, PackageAsk, RemoveAsk};
use crate::planner::StoreError;
use crate::runners::ConfirmBlocked;
use crate::ui::level::Level;
use crate::ui::review::aur::facts::AurFacts;
use crate::ui::review::aur::AurReviewState;
use crate::ui::variant_picker::VariantPicker;

/// The variant picker of the AUR app whose page was last used, kept while
/// the person clicks its segments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurPick {
    pub item: ItemId,
    pub picker: VariantPicker,
    /// The person chose its variant (a segment or the question), rather
    /// than the preference choosing it for them.
    pub explicit: bool,
}

/// The variant a flow builds, and the app's others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantChoice {
    pub kind: VariantKind,
    /// The person chose it, rather than the preference.
    pub explicit: bool,
    /// The app's other variants, in [`VariantKind`] order: what a refused
    /// plan or a failed prepare offers.
    pub others: Vec<VariantKind>,
}

impl VariantChoice {
    /// The author's binary, taken by the preference: built only when its
    /// recipe declares a strong sum for every download.
    pub fn silent_binary(&self) -> bool {
        self.kind == VariantKind::Binary && !self.explicit
    }

    /// The nodes that install the author's prebuilt binary: its own
    /// recipe, node 0, when it is the `-bin` variant.
    pub fn prebuilt(&self) -> BTreeSet<usize> {
        (self.kind == VariantKind::Binary)
            .then_some(0)
            .into_iter()
            .collect()
    }
}

/// Why the build did not start from the review.
#[derive(Debug)]
pub enum StartRefusal {
    /// This build may run nothing.
    Blocked(ConfirmBlocked),
    /// The engine refused the action.
    Refused(StoreError),
    /// A recipe not made for this computer, ticked to be built anyway: a
    /// local build cannot ignore the architecture.
    NotForThisComputer,
}

/// The question an action waits on.
#[derive(Debug)]
pub enum Ask {
    Build {
        ask: AskId,
        plan: Box<BuildPlan>,
    },
    Install {
        ask: AskId,
        outcome: Box<AurOutcome>,
    },
    /// A local run: the repository items its builds need.
    Deps {
        ask: AskId,
        deps: Box<DepsAsk>,
    },
    /// A local run: what was built, before the password.
    Package {
        ask: AskId,
        package: Box<PackageAsk>,
    },
    /// A local run changing an app's version: all is built and confirmed,
    /// the app installed now is removed before the install.
    Remove {
        ask: AskId,
        remove: Box<RemoveAsk>,
    },
}

impl Ask {
    pub fn id(&self) -> AskId {
        match self {
            Self::Build { ask, .. }
            | Self::Install { ask, .. }
            | Self::Deps { ask, .. }
            | Self::Package { ask, .. }
            | Self::Remove { ask, .. } => *ask,
        }
    }
}

/// The review, open.
pub struct Reviewing {
    pub prepared: PreparedRef,
    pub state: AurReviewState,
    /// The review's strings (the sheet borrows them), made again after
    /// each change and for another language.
    pub facts: AurFacts,
    speech: (Locale, Locale),
    /// The recipe changed since it was read: this review is of the recipe
    /// as it is now.
    pub changed: Option<RecipeChanged>,
    /// The build did not start, and why.
    pub refused: Option<StartRefusal>,
}

impl Reviewing {
    pub fn new(prepared: PreparedRef, state: AurReviewState, i18n: &I18n) -> Self {
        Self {
            facts: AurFacts::of(&state, i18n),
            speech: i18n.speech(),
            prepared,
            state,
            changed: None,
            refused: None,
        }
    }

    /// The strings again, after a change of the state or of the language.
    pub fn refresh(&mut self, i18n: &I18n) {
        self.facts = AurFacts::of(&self.state, i18n);
        self.speech = i18n.speech();
    }

    /// Whether the strings are of another language.
    pub fn is_stale(&self, i18n: &I18n) -> bool {
        self.speech != i18n.speech()
    }
}

/// The strings of the question shown (the sheet borrows them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionFacts {
    Build(BuildFacts),
    Install(InstallFacts),
    Deps(DepsFacts),
    Package(PackageFacts),
    Remove(RemoveFacts),
}

/// The action, running.
pub struct Running {
    pub action: ActionId,
    pub ask: Option<Ask>,
    /// What the build made, once it said so: the install's sizes.
    pub built: Option<Box<Built>>,
    /// The nodes that install the author's prebuilt binary
    /// ([`VariantChoice::prebuilt`]).
    pub prebuilt: BTreeSet<usize>,
    /// The author's binary taken by the preference
    /// ([`VariantChoice::silent_binary`]).
    pub silent_binary: bool,
    /// The app's other variants, offered when its plan is refused.
    pub others: Vec<VariantKind>,
    pub details_open: bool,
    /// A change of version: the name of the app it removes once all is
    /// built, for its question.
    pub replacing: Option<String>,
    /// The strings of [`ask`](Self::ask), made again after every message.
    pub facts: Option<QuestionFacts>,
}

impl Running {
    /// The question's strings, for the app named `name` whose recipe
    /// `maintainer` keeps, at `level`.
    pub fn refresh(&mut self, name: &str, maintainer: Option<&str>, level: Level, i18n: &I18n) {
        self.facts = self.ask.as_ref().map(|ask| match ask {
            Ask::Build { plan, .. } => QuestionFacts::Build(BuildFacts::of(
                plan,
                BuildInputs {
                    name,
                    full_hashes: level.is_advanced(),
                    prebuilt: &self.prebuilt,
                    silent_binary: self.silent_binary,
                    others: &self.others,
                    details_open: self.details_open,
                },
                i18n,
            )),
            Ask::Install { outcome, .. } => QuestionFacts::Install(InstallFacts::of(
                name,
                outcome,
                self.built.as_deref(),
                self.details_open,
                i18n,
            )),
            Ask::Deps { deps, .. } => {
                QuestionFacts::Deps(DepsFacts::of(name, deps, self.details_open, i18n))
            }
            Ask::Package { package, .. } => QuestionFacts::Package(PackageFacts::of(
                name,
                maintainer,
                package,
                self.details_open,
                i18n,
            )),
            Ask::Remove { remove, .. } => QuestionFacts::Remove(RemoveFacts::of(
                self.replacing.as_deref().unwrap_or(name),
                remove,
                self.details_open,
                i18n,
            )),
        });
    }
}

/// Where the flow is.
pub enum Stage {
    /// Install was pressed: the warning waits for a Continue, before
    /// anything is downloaded (`sources.aur.confirmEachInstall`).
    Warning,
    /// The review is being prepared: the prepare numbered `epoch`.
    Preparing {
        epoch: u64,
        cancel: CancelToken,
    },
    /// It could not be.
    Failed(Arc<PrepareFailure>),
    Reviewing(Box<Reviewing>),
    Running(Box<Running>),
}

/// The flow of one AUR app.
pub struct AurFlow {
    pub item: ItemId,
    /// The app's name, as the catalog shows it: the package of the variant
    /// the flow installs.
    pub name: String,
    /// Whoever keeps its recipe on the AUR; `None` when it is orphaned.
    pub maintainer: Option<String>,
    pub stage: Stage,
    /// Whether its sheet is shown.
    pub open: bool,
    /// A recipe that changed, carried to the review prepared again.
    pub changed: Option<RecipeChanged>,
    /// An update queue's row installed outside the store: what its review
    /// says above the sheet. `None` for every other flow.
    pub caution: Option<crate::sources::updates::community::Caution>,
    /// The variant it builds.
    pub variant: VariantChoice,
    /// Another variant the person took on the sheet while the action was
    /// still running: prepared once it ends.
    pub next: Option<VariantKind>,
}

impl AurFlow {
    /// The action this flow runs, once it got that far.
    pub fn action(&self) -> Option<&ActionId> {
        match &self.stage {
            Stage::Running(running) => Some(&running.action),
            _ => None,
        }
    }

    pub fn running_mut(&mut self) -> Option<&mut Running> {
        match &mut self.stage {
            Stage::Running(running) => Some(running),
            _ => None,
        }
    }

    pub fn reviewing_mut(&mut self) -> Option<&mut Reviewing> {
        match &mut self.stage {
            Stage::Reviewing(reviewing) => Some(reviewing),
            _ => None,
        }
    }
}
