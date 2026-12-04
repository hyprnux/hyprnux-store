//! The on-disk record: what `<id>.json` holds, as types (version 1,
//! serde). Display only: nothing here turns back into a plan or a step.

use serde::{Deserialize, Serialize};

use crate::backend::transaction::{ChangeAction, Privilege, Transaction, Warning};
use crate::ident::{ActionId, PackageName, SourceId, TransactionId};
use crate::planner::action::{Changed, Intent, Lane, StoreErrorKind};

/// The records' format.
pub const VERSION: u32 = 1;
/// A record's size at most: a `-Syu` of 400 packages is about 100 KiB.
pub const RECORD_MAX: usize = 1024 * 1024;

/// How far an action got, as its record says. A milestone never goes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Milestone {
    /// It left its queue: nothing was asked of the system yet.
    Started,
    /// The root helper accepted the plan and named its transaction.
    Accepted,
    /// A step was about to cross its point of no return.
    Committing,
    /// It ended, and the record says how.
    Ended,
}

/// What was asked, as a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IntentKind {
    Install,
    Remove,
    Update,
}

impl From<&Intent> for IntentKind {
    fn from(intent: &Intent) -> Self {
        match intent {
            Intent::Install(_) => Self::Install,
            Intent::Remove(..) => Self::Remove,
            Intent::Update(_) => Self::Update,
        }
    }
}

/// How an action ended, as its record says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndState {
    Done,
    DoneWithProblems,
    Failed,
    Cancelled,
}

/// The output kept in `<id>.out`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputSize {
    pub lines: u64,
    pub bytes: u64,
    /// More was shown, or more came, than the file holds.
    pub truncated: bool,
}

/// One action's `<id>.json`. Display only (see the [module](super) docs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Record {
    pub(super) version: u32,
    pub(super) id: ActionId,
    #[serde(with = "lane_word")]
    pub(super) lane: Lane,
    pub(super) intent: IntentKind,
    pub(super) started_at: u64,
    pub(super) ended_at: Option<u64>,
    pub(super) milestone: Milestone,
    pub(super) helper: Option<TransactionId>,
    pub(super) plan: TransactionRecord,
    pub(super) state: Option<EndState>,
    pub(super) failure: Option<StoreErrorKind>,
    pub(super) changed: Option<Changed>,
    pub(super) output: Option<OutputSize>,
    /// An AUR build and its install: what the plan cannot say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) aur: Option<AurRecord>,
    /// Who started it, when not the window: absent for the window's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) origin: Option<Origin>,
}

/// Who started an action the window did not: a headless install that
/// Settings ran (`--install-headless`, `docs/headless-install.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Settings,
}

impl Origin {
    /// The words the Activity names it with: « Installé par Réglages ».
    // The Activity screen is its reader to come.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn title_key(self) -> crate::i18n::keys::Key {
        match self {
            Self::Settings => crate::i18n::keys::ACTIVITY_SETTINGS,
        }
    }
}

/// What an AUR action's record keeps beside the common fields: what it
/// installs, whether a node built with the network, and each run's
/// transaction (`helper` names the latest).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AurRecord {
    pub packages: Vec<PackageName>,
    pub network: bool,
    /// The build's transaction, its id once accepted.
    pub build: Option<TransactionId>,
    /// The install's, once accepted.
    pub install: Option<TransactionId>,
}

impl Record {
    pub fn id(&self) -> &ActionId {
        &self.id
    }

    pub fn lane(&self) -> Lane {
        self.lane
    }

    pub fn intent(&self) -> IntentKind {
        self.intent
    }

    /// Seconds since the epoch.
    pub fn started_at(&self) -> u64 {
        self.started_at
    }

    pub fn ended_at(&self) -> Option<u64> {
        self.ended_at
    }

    pub fn milestone(&self) -> Milestone {
        self.milestone
    }

    /// The root helper's transaction, already parsed: the only form in
    /// which a record names one.
    pub fn helper(&self) -> Option<&TransactionId> {
        self.helper.as_ref()
    }

    pub fn plan(&self) -> &TransactionRecord {
        &self.plan
    }

    pub fn state(&self) -> Option<EndState> {
        self.state
    }

    pub fn failure(&self) -> Option<StoreErrorKind> {
        self.failure
    }

    /// For an action that did not finish well: whether anything changed.
    pub fn changed(&self) -> Option<Changed> {
        self.changed
    }

    /// `None` until the end, and when the output could not be kept.
    pub fn output(&self) -> Option<OutputSize> {
        self.output
    }

    /// An AUR action's own facts; `None` for any other.
    // The Activity screen is its reader to come.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn aur(&self) -> Option<&AurRecord> {
        self.aur.as_ref()
    }

    /// Who started it, when not the window.
    // The Activity screen is its reader to come.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn origin(&self) -> Option<Origin> {
        self.origin
    }

    /// Whether a record read from the file named `name` may be shown.
    pub(super) fn valid(&self, name: &ActionId) -> bool {
        self.version == VERSION && self.id == *name && self.plan.displayable()
    }
}

/// A plan as text to show: what a [`Transaction`] said, with each step's
/// command as Advanced shows it. There is no way back to a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransactionRecord {
    source: SourceId,
    /// The state of the databases the plan was made from
    /// ([`DbFingerprint`](crate::backend::transaction::DbFingerprint)), in
    /// hex: what the person sends with the plan before a first real run.
    fingerprint: String,
    changes: Vec<ChangeRecord>,
    replacements: Vec<ReplacementRecord>,
    warnings: Vec<WarningRecord>,
    steps: Vec<StepRecord>,
}

/// Fails to compile if a [`TransactionRecord`] or a [`Record`] can ever be
/// turned into a plan, a step or a confirmed plan (`From`, `Into`,
/// `TryFrom` or `TryInto`): the second impl below would then apply too, and
/// naming `check` would be ambiguous. Only a backend makes a step.
const _: fn() = || {
    trait AmbiguousIfConvertible<A> {
        fn check() {}
    }
    impl<T: ?Sized> AmbiguousIfConvertible<()> for T {}
    struct ToPlan;
    impl<T: TryInto<Transaction>> AmbiguousIfConvertible<ToPlan> for T {}
    struct ToStep;
    impl<T: TryInto<crate::backend::transaction::Step>> AmbiguousIfConvertible<ToStep> for T {}
    struct ToConfirmed;
    impl<T: TryInto<crate::planner::ConfirmedTransaction>> AmbiguousIfConvertible<ToConfirmed> for T {}
    let _ = <TransactionRecord as AmbiguousIfConvertible<_>>::check;
    let _ = <Record as AmbiguousIfConvertible<_>>::check;
    let _ = <&TransactionRecord as AmbiguousIfConvertible<_>>::check;
};

impl TransactionRecord {
    /// An AUR action's: its source, and no plan of the app's (the helper's
    /// plans are asked of the person as they come).
    pub(super) fn aur() -> Self {
        Self {
            source: SourceId::Aur,
            fingerprint: String::new(),
            changes: Vec::new(),
            replacements: Vec::new(),
            warnings: Vec::new(),
            steps: Vec::new(),
        }
    }

    pub(super) fn of(plan: &Transaction) -> Self {
        Self {
            source: plan.source(),
            fingerprint: plan.fingerprint().to_hex(),
            changes: plan.changes().iter().map(ChangeRecord::of).collect(),
            replacements: plan
                .replacements()
                .iter()
                .map(|replacement| ReplacementRecord {
                    old: replacement.old.clone(),
                    new: replacement.new.clone(),
                })
                .collect(),
            warnings: plan.warnings().iter().map(WarningRecord::of).collect(),
            steps: plan
                .steps()
                .iter()
                .map(|step| StepRecord {
                    privilege: StepPrivilege::of(step.privilege()),
                    command: step.display_for_reading(),
                    details: step.details(),
                })
                .collect(),
        }
    }

    pub fn source(&self) -> SourceId {
        self.source
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn changes(&self) -> &[ChangeRecord] {
        &self.changes
    }

    pub fn replacements(&self) -> &[ReplacementRecord] {
        &self.replacements
    }

    pub fn warnings(&self) -> &[WarningRecord] {
        &self.warnings
    }

    pub fn steps(&self) -> &[StepRecord] {
        &self.steps
    }

    /// No text holds a control character (an escape, a newline).
    fn displayable(&self) -> bool {
        let versions = self.changes.iter().flat_map(|change| match &change.change {
            ChangeKind::Add { version } | ChangeKind::Remove { version } => vec![version],
            ChangeKind::Upgrade { from, to } => vec![from, to],
        });
        let commands = self
            .steps
            .iter()
            .flat_map(|step| std::iter::once(&step.command).chain(&step.details));
        versions
            .chain(commands)
            .all(|text| !text.chars().any(char::is_control))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ChangeRecord {
    pub name: PackageName,
    pub change: ChangeKind,
    pub provides_for: Option<PackageName>,
    pub download_bytes: Option<u64>,
    pub installed_bytes: Option<u64>,
}

impl ChangeRecord {
    fn of(change: &crate::backend::transaction::PackageChange) -> Self {
        Self {
            name: change.name.clone(),
            change: match &change.action {
                ChangeAction::Add { version } => ChangeKind::Add {
                    version: version.clone(),
                },
                ChangeAction::Upgrade { from, to } => ChangeKind::Upgrade {
                    from: from.clone(),
                    to: to.clone(),
                },
                ChangeAction::Remove { version } => ChangeKind::Remove {
                    version: version.clone(),
                },
            },
            provides_for: change.provides_for.clone(),
            download_bytes: change.download_bytes,
            installed_bytes: change.installed_bytes,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum ChangeKind {
    Add { version: String },
    Upgrade { from: String, to: String },
    Remove { version: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplacementRecord {
    pub old: PackageName,
    pub new: PackageName,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum WarningRecord {
    RestartNeeded,
    NewPermissions { name: PackageName },
    ProtectedPackage { name: PackageName },
}

impl WarningRecord {
    fn of(warning: &Warning) -> Self {
        match warning {
            Warning::RestartNeeded => Self::RestartNeeded,
            Warning::NewPermissions(name) => Self::NewPermissions { name: name.clone() },
            Warning::ProtectedPackage(name) => Self::ProtectedPackage { name: name.clone() },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepRecord {
    pub privilege: StepPrivilege,
    /// The command as Advanced showed it.
    pub command: String,
    /// Each command that ran for it.
    pub details: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepPrivilege {
    User,
    Root,
}

impl StepPrivilege {
    fn of(privilege: Privilege) -> Self {
        match privilege {
            Privilege::User => Self::User,
            Privilege::Root => Self::Root,
        }
    }
}

/// A lane as a word: `root`, or `user:<source>`.
pub(super) mod lane_word {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::Lane;

    pub fn serialize<S: Serializer>(lane: &Lane, serializer: S) -> Result<S::Ok, S::Error> {
        match lane {
            Lane::Root => serializer.serialize_str("root"),
            Lane::User(source) => serializer.serialize_str(&format!("user:{source}")),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Lane, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text == "root" {
            return Ok(Lane::Root);
        }
        text.strip_prefix("user:")
            .and_then(|source| source.parse().ok())
            .map(Lane::User)
            .ok_or_else(|| serde::de::Error::custom("not a lane"))
    }
}
