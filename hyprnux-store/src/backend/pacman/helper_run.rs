//! One run of the root helper for a pacman transaction, an install, a
//! removal or the system update, as the commands it runs in order and the
//! `outcome` it must announce. Each command is a typed builder of `argv.rs`, so what
//! Advanced's Details lists is the argv root gets, never a string.

use super::argv::{Argv, HelperDbPath, PackageRemove, SyncInstall};
use super::index::InstallTarget;
use super::keyring::KeyringPlan;
use crate::backend::transaction::{ChangeAction, PackageChange};
use crate::helper::protocol::{
    Action, Outcome, PlanPackage, PlanRemoval, PlanReplacement, RemoveMode,
};
use crate::helper::third_party::ThirdParty;
use crate::helper::transaction::argv_strings;
use crate::helper::Family;
use crate::ident::{PackageName, TransactionId};

/// A keyring plan offered to a run of another transaction, to a run the
/// helper has not accepted yet, or to a removal (which downloads nothing,
/// so has no keyring step).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the keyring plan is for another transaction")]
pub struct ForeignKeyringPlan;

/// A change an `outcome` cannot carry.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UnplannedChange {
    /// The helper names every package with its repository.
    #[error("{0} has no repository")]
    NoOrigin(PackageName),
    /// An install's (or an update's) plan only adds and upgrades: a removal
    /// comes from the helper's own `outcome` (a replacement), never from
    /// print mode.
    #[error("{0} is removed, which an install does not plan")]
    Removal(PackageName),
    /// A removal's plan only removes: what `-Rsp` (or `-Rp`) lists.
    #[error("{0} is not removed, which is all a removal plans")]
    NotRemoved(PackageName),
}

/// What the root helper's `outcome` must say for this plan to run without a
/// second review (`docs/privileged-helper.md`, section 4.1): every field of
/// [`Outcome`](crate::helper::protocol::Outcome) but two. Its `id` is the
/// helper's, picked after the review; its `download_bytes` is the
/// `%CSIZE%` total of the helper's databases, where print mode counts a file
/// already in the cache as nothing.
///
/// Built when the plan is made, from the same reading as its changes, so it
/// is part of what the person reviewed ([`Transaction::same_plan`](crate::backend::transaction::Transaction::same_plan)
/// compares steps by value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedOutcome {
    verb: &'static str,
    targets: Vec<String>,
    plan: Vec<PlanPackage>,
    replacements: Vec<PlanReplacement>,
    removals: Vec<PlanRemoval>,
    commit_argv: Vec<Vec<String>>,
}

impl ExpectedOutcome {
    /// The `outcome` of `install` with `changes`, in their order:
    ///
    /// - the verb of the install entry point, and the targets as the helper
    ///   reads them back ([`InstallTarget::to_arg`]);
    /// - each change as a plan line: an add is an `install`, an upgrade an
    ///   `upgrade` to its new version, from the change's repository, marked
    ///   third-party by the helper's own rule ([`ThirdParty::of`]);
    /// - no replacement and no removal: print mode sees neither;
    /// - the commit's argv, from the one builder the helper's own comes
    ///   from (no id in an install's commit).
    pub fn install(
        install: &SyncInstall,
        changes: &[PackageChange],
        third_party: &ThirdParty,
    ) -> Result<Self, UnplannedChange> {
        Ok(Self {
            verb: Family::Install.verb(),
            targets: install
                .targets()
                .iter()
                .map(InstallTarget::to_arg)
                .collect(),
            plan: plan_lines(changes, third_party)?,
            replacements: Vec::new(),
            removals: Vec::new(),
            commit_argv: vec![argv_strings(&install.commit_step())],
        })
    }

    /// The `outcome` of the system update with `changes`, in their order:
    /// the verb of the update entry point and no target (the helper's
    /// `sysupgrade` takes none), each change as a plan line as an install's
    /// are, no replacement and no removal, and the commit of
    /// [`SyncInstall::system_update`], the helper's own `-Su` with no target.
    pub fn update(
        changes: &[PackageChange],
        third_party: &ThirdParty,
    ) -> Result<Self, UnplannedChange> {
        Ok(Self {
            verb: Family::Update.verb(),
            targets: Vec::new(),
            plan: plan_lines(changes, third_party)?,
            replacements: Vec::new(),
            removals: Vec::new(),
            commit_argv: vec![argv_strings(&SyncInstall::system_update().commit_step())],
        })
    }

    /// The `outcome` of `remove` with `changes`, in their order (the
    /// `-Rsp` or `-Rp` order, the helper's own):
    ///
    /// - the verb of the remove entry point, and the names as the request
    ///   carries them;
    /// - no plan line and no replacement;
    /// - each change as a removal at its installed version;
    /// - the commit's argv, from the part builder the helper's own
    ///   [`RootRemove`](super::argv::RootRemove) uses.
    pub fn remove(
        remove: &PackageRemove,
        changes: &[PackageChange],
    ) -> Result<Self, UnplannedChange> {
        let removals = changes
            .iter()
            .map(|change| match &change.action {
                ChangeAction::Remove { version } => Ok(PlanRemoval {
                    name: change.name.clone(),
                    version: version.clone(),
                }),
                ChangeAction::Add { .. } | ChangeAction::Upgrade { .. } => {
                    Err(UnplannedChange::NotRemoved(change.name.clone()))
                }
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            verb: Family::Remove.verb(),
            targets: remove.names().iter().map(ToString::to_string).collect(),
            plan: Vec::new(),
            replacements: Vec::new(),
            removals,
            commit_argv: vec![argv_strings(&remove.commit_step())],
        })
    }

    pub fn verb(&self) -> &str {
        self.verb
    }

    pub fn targets(&self) -> &[String] {
        &self.targets
    }

    pub fn plan(&self) -> &[PlanPackage] {
        &self.plan
    }

    pub fn replacements(&self) -> &[PlanReplacement] {
        &self.replacements
    }

    pub fn removals(&self) -> &[PlanRemoval] {
        &self.removals
    }

    pub fn commit_argv(&self) -> &[Vec<String>] {
        &self.commit_argv
    }

    /// Whether the helper's `outcome` announces exactly this: every field
    /// equal, each list in the same order. Only its `id` (the runner checks
    /// it against `accepted`) and its download total (display only) are
    /// left out.
    pub fn matches(&self, outcome: &Outcome) -> bool {
        let Outcome {
            id: _,
            verb,
            targets,
            plan,
            replacements,
            removals,
            download_bytes: _,
            commit_argv,
        } = outcome;
        self.verb == verb
            && self.targets == *targets
            && self.plan == *plan
            && self.replacements == *replacements
            && self.removals == *removals
            && self.commit_argv == *commit_argv
    }
}

/// Each change of a print-mode plan as the helper's plan line: an add is an
/// `install`, an upgrade an `upgrade` to its new version, from the change's
/// repository, marked third-party by the helper's own rule
/// ([`ThirdParty::of`]). A removal is never a print-mode line.
fn plan_lines(
    changes: &[PackageChange],
    third_party: &ThirdParty,
) -> Result<Vec<PlanPackage>, UnplannedChange> {
    changes
        .iter()
        .map(|change| {
            let repo = change
                .origin
                .as_ref()
                .ok_or_else(|| UnplannedChange::NoOrigin(change.name.clone()))?;
            let (action, version) = match &change.action {
                ChangeAction::Add { version } => (Action::Install, version),
                ChangeAction::Upgrade { to, .. } => (Action::Upgrade, to),
                ChangeAction::Remove { .. } => {
                    return Err(UnplannedChange::Removal(change.name.clone()))
                }
            };
            Ok(PlanPackage {
                repo: repo.clone(),
                name: change.name.clone(),
                version: version.clone(),
                action,
                third_party: third_party.of(repo),
            })
        })
        .collect()
}

/// Why a helper's `outcome` is not adopted as the plan to review: it is not
/// an answer to the request that was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotAdopted {
    #[error("the helper announced another verb")]
    Verb,
    #[error("the helper announced other targets")]
    Targets,
    #[error("the helper announced another commit")]
    Commit,
}

/// The root helper's commands for one transaction (design, section 3), all
/// under one authorization. An install (or an update):
///
/// 1. only when a keyring pre-step was planned, its download then its
///    install ([`KeyringPlan`]): planned after a download step stopped on a
///    missing key, whose databases the keyring download resolves against;
/// 2. the download step ([`SyncInstall::download_step`], `-Syuw` into
///    `/run/hyprnux-store/<id>/db`): the helper's private sync of the
///    databases, and the download;
/// 3. the commit ([`SyncInstall::commit_step`], `-Su`), once the helper
///    installed those databases into `/var/lib/pacman/sync` (a rename of its
///    own, no command).
///
/// The system update ([`SyncInstall::system_update`], the `update` entry
/// point's `sysupgrade`) is an install with no target: the same steps, the
/// keyring pre-step included.
///
/// A removal ([`PackageRemove`], the `remove` entry point): the helper's
/// own `-Rsp` plan, then the `-Rs` commit (`-Rp` then `-R` for the targets
/// alone); no download and no keyring step.
///
/// A plan has no id: the helper picks it when it accepts the request, after
/// the review, so the download step of a plan names its folder with
/// [`PLANNED_ID`](super::argv::PLANNED_ID) in the id's place. Its `outcome`
/// is [`ExpectedOutcome`].
///
/// The user's private copy (`dbcopy`) is refreshed by the store itself,
/// never by a command here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperRun {
    /// The helper's transaction, once it accepted the request.
    id: Option<TransactionId>,
    work: Work,
    /// Boxed: a plan is large, and most runs have none.
    keyring: Option<Box<KeyringPlan>>,
    expected: ExpectedOutcome,
}

/// What a [`HelperRun`] asks of the helper: which entry point, and the
/// commands it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Work {
    Install(SyncInstall),
    /// Always [`SyncInstall::system_update`]: no target.
    Update(SyncInstall),
    Remove(PackageRemove),
}

/// One command of a [`HelperRun`], around its typed builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperStep<'a> {
    KeyringDownload(&'a KeyringPlan),
    KeyringInstall(&'a KeyringPlan),
    /// With the helper's id once it accepted the request; `None` in a plan.
    Download(&'a SyncInstall, Option<&'a TransactionId>),
    Commit(&'a SyncInstall),
    /// A removal's `-Rsp` (or `-Rp`), which the helper runs as root before
    /// its `outcome`.
    RemovePlan(&'a PackageRemove),
    RemoveCommit(&'a PackageRemove),
}

impl HelperStep<'_> {
    /// The exact argv root runs; `None` for the download step of a plan,
    /// whose folder the helper has not named yet.
    pub fn argv(&self) -> Option<Argv> {
        Some(match self {
            Self::KeyringDownload(plan) => plan.download_step(),
            Self::KeyringInstall(plan) => plan.install_step(),
            Self::Download(install, id) => install.download_step(&HelperDbPath::new((*id)?)),
            Self::Commit(install) => install.commit_step(),
            Self::RemovePlan(remove) => remove.plan_step(),
            Self::RemoveCommit(remove) => remove.commit_step(),
        })
    }

    /// The command as Details lists it: its argv, or, for the download step
    /// of a plan, [`SyncInstall::download_step_for_reading`].
    pub fn display_for_reading(&self) -> String {
        match (self.argv(), self) {
            (Some(argv), _) => argv.display_for_reading(),
            (None, Self::Download(install, _)) => install.download_step_for_reading(),
            (None, _) => unreachable!("only a planned download step has no argv"),
        }
    }
}

impl HelperRun {
    /// The plan of an install: `install`'s commands, and its `outcome` made
    /// from `changes` ([`ExpectedOutcome::install`]).
    pub fn new(
        install: SyncInstall,
        changes: &[PackageChange],
        third_party: &ThirdParty,
    ) -> Result<Self, UnplannedChange> {
        let expected = ExpectedOutcome::install(&install, changes, third_party)?;
        Ok(Self {
            id: None,
            work: Work::Install(install),
            keyring: None,
            expected,
        })
    }

    /// The plan of the system update: [`SyncInstall::system_update`]'s
    /// commands, and its `outcome` made from `changes`
    /// ([`ExpectedOutcome::update`]).
    pub fn update(
        changes: &[PackageChange],
        third_party: &ThirdParty,
    ) -> Result<Self, UnplannedChange> {
        let expected = ExpectedOutcome::update(changes, third_party)?;
        Ok(Self {
            id: None,
            work: Work::Update(SyncInstall::system_update()),
            keyring: None,
            expected,
        })
    }

    /// The plan of a removal: `remove`'s commands, and its `outcome` made
    /// from `changes` ([`ExpectedOutcome::remove`]).
    pub fn remove(
        remove: PackageRemove,
        changes: &[PackageChange],
    ) -> Result<Self, UnplannedChange> {
        let expected = ExpectedOutcome::remove(&remove, changes)?;
        Ok(Self {
            id: None,
            work: Work::Remove(remove),
            keyring: None,
            expected,
        })
    }

    /// What the request says goes with a removal's targets: the default
    /// for any other run.
    pub fn remove_mode(&self) -> RemoveMode {
        match &self.work {
            Work::Remove(remove) => remove.mode(),
            Work::Install(_) | Work::Update(_) => RemoveMode::default(),
        }
    }

    /// The helper entry point that runs it: the family whose `pkexec`
    /// action and verb the request goes to.
    pub fn family(&self) -> Family {
        match self.work {
            Work::Install(_) => Family::Install,
            Work::Update(_) => Family::Update,
            Work::Remove(_) => Family::Remove,
        }
    }

    /// The run once the helper accepted it as `id`: its commands name the
    /// helper's own folders.
    pub fn accepted(mut self, id: TransactionId) -> Self {
        self.id = Some(id);
        self
    }

    /// Adds the keyring pre-step. A plan for another transaction, or for a
    /// run the helper has not accepted, is refused, because its commands
    /// would name another folder.
    pub fn with_keyring(mut self, plan: KeyringPlan) -> Result<Self, ForeignKeyringPlan> {
        if matches!(self.work, Work::Remove(_)) {
            return Err(ForeignKeyringPlan);
        }
        if !self.id.as_ref().is_some_and(|id| plan.is_for(id)) {
            return Err(ForeignKeyringPlan);
        }
        self.keyring = Some(Box::new(plan));
        Ok(self)
    }

    /// The command to show and to copy: the `-Syu` a person would run, or
    /// a removal's commit.
    pub fn argv(&self) -> Argv {
        match &self.work {
            Work::Install(install) | Work::Update(install) => install.argv(),
            Work::Remove(remove) => remove.commit_step(),
        }
    }

    /// What the helper's `outcome` must say.
    pub fn expected(&self) -> &ExpectedOutcome {
        &self.expected
    }

    /// The same request with the helper's `outcome` as the plan it must
    /// announce: what a plan the print mode could not see (a replacement, a
    /// conflict's removal) becomes once the helper said it. The verb, the
    /// targets and the commit must be the ones asked for; the rest is the
    /// helper's. With no id and no keyring step, as a plan has.
    pub fn adopt(&self, outcome: &Outcome) -> Result<Self, NotAdopted> {
        let expected = &self.expected;
        if outcome.verb != expected.verb {
            return Err(NotAdopted::Verb);
        }
        if outcome.targets != expected.targets {
            return Err(NotAdopted::Targets);
        }
        if outcome.commit_argv != expected.commit_argv {
            return Err(NotAdopted::Commit);
        }
        Ok(Self {
            id: None,
            work: self.work.clone(),
            keyring: None,
            expected: ExpectedOutcome {
                verb: expected.verb,
                targets: expected.targets.clone(),
                plan: outcome.plan.clone(),
                replacements: outcome.replacements.clone(),
                removals: outcome.removals.clone(),
                commit_argv: expected.commit_argv.clone(),
            },
        })
    }

    /// What the helper runs, in order.
    pub fn steps(&self) -> Vec<HelperStep<'_>> {
        let mut steps = Vec::with_capacity(4);
        if let Some(plan) = self.keyring.as_deref() {
            steps.push(HelperStep::KeyringDownload(plan));
            steps.push(HelperStep::KeyringInstall(plan));
        }
        match &self.work {
            Work::Install(install) | Work::Update(install) => {
                steps.push(HelperStep::Download(install, self.id.as_ref()));
                steps.push(HelperStep::Commit(install));
            }
            Work::Remove(remove) => {
                steps.push(HelperStep::RemovePlan(remove));
                steps.push(HelperStep::RemoveCommit(remove));
            }
        }
        steps
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::pacman::argv::{RootSync, RootTarget};
    use crate::ident::RepoName;
    use crate::test_support::keyring;

    fn install() -> SyncInstall {
        SyncInstall::new(vec![InstallTarget::pinned_for_test(
            "extra/vlc".parse().unwrap(),
        )])
    }

    fn change(name: &str, repo: Option<&str>, action: ChangeAction) -> PackageChange {
        PackageChange {
            name: name.parse().unwrap(),
            action,
            provides_for: None,
            download_bytes: Some(1),
            installed_bytes: None,
            origin: repo.map(|repo| repo.parse().unwrap()),
        }
    }

    fn add(version: &str) -> ChangeAction {
        ChangeAction::Add {
            version: version.into(),
        }
    }

    fn plan() -> HelperRun {
        HelperRun::new(install(), &[], &ThirdParty::default()).unwrap()
    }

    #[test]
    fn a_plan_is_the_download_then_the_commit_with_no_id() {
        let run = plan();
        assert_eq!(
            run.steps(),
            [
                HelperStep::Download(&install(), None),
                HelperStep::Commit(&install())
            ]
        );
        assert_eq!(run.argv(), install().argv());
        assert_eq!(run.steps()[0].argv(), None);
        assert_eq!(
            run.steps()[0].display_for_reading(),
            install().download_step_for_reading()
        );
        assert_eq!(
            run.steps()[1].display_for_reading(),
            install().commit_step().display_for_reading()
        );
    }

    #[test]
    fn an_accepted_run_names_the_helpers_folder() {
        let id = keyring::id();
        let run = plan().accepted(id.clone());
        assert_eq!(
            run.steps(),
            [
                HelperStep::Download(&install(), Some(&id)),
                HelperStep::Commit(&install())
            ]
        );
        let download = install().download_step(&HelperDbPath::new(&id));
        assert_eq!(run.steps()[0].argv(), Some(download.clone()));
        assert_eq!(
            run.steps()[0].display_for_reading(),
            download.display_for_reading()
        );
        // The same plan, reviewed and accepted.
        assert_ne!(run, plan());
        assert_eq!(run.expected(), plan().expected());
    }

    #[test]
    fn the_keyring_pre_step_comes_first_and_only_when_planned() {
        let plan_of_keys = keyring::planned();
        let run = plan()
            .accepted(keyring::id())
            .with_keyring(plan_of_keys.clone())
            .unwrap();
        let steps = run.steps();
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0], HelperStep::KeyringDownload(&plan_of_keys));
        assert_eq!(steps[1], HelperStep::KeyringInstall(&plan_of_keys));
        assert_eq!(steps[0].argv(), Some(plan_of_keys.download_step()));
        assert_eq!(steps[1].argv(), Some(plan_of_keys.install_step()));
        assert!(matches!(steps[2], HelperStep::Download(_, Some(_))));
        assert!(matches!(steps[3], HelperStep::Commit(_)));
    }

    #[test]
    fn a_keyring_plan_of_another_transaction_or_of_none_is_refused() {
        let other: TransactionId = "ffeeddccbbaa99887766554433221100".parse().unwrap();
        let refused = plan().accepted(other).with_keyring(keyring::planned());
        assert_eq!(refused.unwrap_err(), ForeignKeyringPlan);
        assert_eq!(
            plan().with_keyring(keyring::planned()).unwrap_err(),
            ForeignKeyringPlan
        );
    }

    #[test]
    fn the_expected_outcome_is_the_plan_line_by_line() {
        let third_party = ThirdParty::default();
        let changes = [
            change(
                "tzdata",
                Some("core"),
                ChangeAction::Upgrade {
                    from: "2026d-1".into(),
                    to: "2026e-1".into(),
                },
            ),
            change("vlc", Some("extra"), add("3.0.21-8")),
        ];
        let run = HelperRun::new(install(), &changes, &third_party).unwrap();
        let expected = run.expected();
        assert_eq!(expected.verb(), "install");
        assert_eq!(expected.targets(), ["extra/vlc"]);
        assert_eq!(
            expected.plan(),
            [
                PlanPackage {
                    repo: "core".parse().unwrap(),
                    name: "tzdata".parse().unwrap(),
                    version: "2026e-1".into(),
                    action: Action::Upgrade,
                    third_party: None,
                },
                PlanPackage {
                    repo: "extra".parse().unwrap(),
                    name: "vlc".parse().unwrap(),
                    version: "3.0.21-8".into(),
                    action: Action::Install,
                    third_party: None,
                },
            ]
        );
        assert!(expected.replacements().is_empty());
        assert!(expected.removals().is_empty());
        assert_eq!(
            expected.commit_argv(),
            [vec![
                "/usr/bin/pacman".to_string(),
                "--noprogressbar".into(),
                "-Su".into(),
                "--needed".into(),
                "--".into(),
                "extra/vlc".into(),
            ]]
        );
    }

    /// The head of the `outcome` is what the helper builds from the same
    /// targets, read back from the request's text as it reads them.
    #[test]
    fn the_expected_outcome_head_is_the_helpers_own() {
        let install = SyncInstall::new(vec![
            InstallTarget::pinned_for_test("extra/vlc".parse().unwrap()),
            InstallTarget::ByName("gimp".parse().unwrap()),
        ]);
        let run = HelperRun::new(install.clone(), &[], &ThirdParty::default()).unwrap();
        let read_back: Vec<RootTarget> = run
            .expected()
            .targets()
            .iter()
            .map(|text| match text.split_once('/') {
                Some(_) => RootTarget::Repo(text.parse().unwrap()),
                None => RootTarget::Name(text.parse().unwrap()),
            })
            .collect();
        let helpers = RootSync::new(read_back.clone());
        assert_eq!(
            run.expected().targets(),
            read_back.iter().map(RootTarget::to_arg).collect::<Vec<_>>()
        );
        assert_eq!(
            run.expected().commit_argv(),
            [argv_strings(&helpers.commit_step(&keyring::id()))]
        );
        assert_eq!(run.expected().verb(), Family::Install.verb());
    }

    #[test]
    fn a_third_party_repository_is_marked_as_the_helper_marks_it() {
        let scratch = crate::test_support::Scratch::new("helper-run-third-party");
        let base = scratch.path();
        let dir = base.join("etc/pacman.d/hyprnux-repos.d");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("vendor.conf"), "[vendor]\nServer = https://x\n").unwrap();
        let root = crate::helper::root::HelperRoot::sandbox_as_user(base).unwrap();
        let third_party = ThirdParty::read(&root).unwrap();
        let vendor: RepoName = "vendor".parse().unwrap();
        assert_eq!(third_party.of(&vendor), Some(vendor.clone()));
        let changes = [
            change("tool", Some("vendor"), add("1-1")),
            change("vlc", Some("extra"), add("3.0.21-8")),
        ];
        let run = HelperRun::new(install(), &changes, &third_party).unwrap();
        let marks: Vec<_> = run
            .expected()
            .plan()
            .iter()
            .map(|line| line.third_party.clone())
            .collect();
        assert_eq!(marks, [Some(vendor), None]);
    }

    #[test]
    fn a_change_the_outcome_cannot_carry_refuses_the_plan() {
        let third_party = ThirdParty::default();
        assert_eq!(
            HelperRun::new(install(), &[change("vlc", None, add("1-1"))], &third_party)
                .unwrap_err(),
            UnplannedChange::NoOrigin("vlc".parse().unwrap())
        );
        let removal = change(
            "jack2",
            Some("extra"),
            ChangeAction::Remove {
                version: "1-1".into(),
            },
        );
        assert_eq!(
            HelperRun::new(install(), &[removal], &third_party).unwrap_err(),
            UnplannedChange::Removal("jack2".parse().unwrap())
        );
    }

    fn outcome_of(run: &HelperRun) -> Outcome {
        let expected = run.expected();
        Outcome {
            id: keyring::id(),
            verb: expected.verb().to_string(),
            targets: expected.targets().to_vec(),
            plan: expected.plan().to_vec(),
            replacements: expected.replacements().to_vec(),
            removals: expected.removals().to_vec(),
            download_bytes: 7,
            commit_argv: expected.commit_argv().to_vec(),
        }
    }

    #[test]
    fn the_outcome_matches_field_by_field_in_order() {
        let changes = [
            change("tzdata", Some("core"), add("2026e-1")),
            change("vlc", Some("extra"), add("3.0.21-8")),
        ];
        let run = HelperRun::new(install(), &changes, &ThirdParty::default()).unwrap();
        let same = outcome_of(&run);
        assert!(run.expected().matches(&same));
        let mut swapped = same.clone();
        swapped.plan.reverse();
        assert!(!run.expected().matches(&swapped));
        let mut verb = same.clone();
        verb.verb = "update".into();
        assert!(!run.expected().matches(&verb));
        let mut targets = same.clone();
        targets.targets.clear();
        assert!(!run.expected().matches(&targets));
        let mut commit = same.clone();
        commit.commit_argv[0].pop();
        assert!(!run.expected().matches(&commit));
        let mut removal = same.clone();
        removal.removals.push(PlanRemoval {
            name: "jack2".parse().unwrap(),
            version: "1.9.22-1".into(),
        });
        assert!(!run.expected().matches(&removal));
        let mut replacement = same;
        replacement.replacements.push(PlanReplacement {
            old: "pulseaudio".parse().unwrap(),
            new: "extra/pipewire-pulse".parse().unwrap(),
        });
        assert!(!run.expected().matches(&replacement));
    }

    #[test]
    fn an_adopted_outcome_is_the_plan_to_review_and_nothing_else() {
        let changes = [change("vlc", Some("extra"), add("3.0.21-8"))];
        let run = HelperRun::new(install(), &changes, &ThirdParty::default()).unwrap();
        let mut announced = outcome_of(&run);
        announced.plan[0].version = "3.0.21-9".into();
        announced.replacements.push(PlanReplacement {
            old: "pulseaudio".parse().unwrap(),
            new: "extra/pipewire-pulse".parse().unwrap(),
        });
        announced.removals.push(PlanRemoval {
            name: "jack2".parse().unwrap(),
            version: "1.9.22-1".into(),
        });
        assert!(!run.expected().matches(&announced));
        let adopted = run.adopt(&announced).unwrap();
        assert!(adopted.expected().matches(&announced));
        assert_eq!(adopted.argv(), run.argv());
        assert_eq!(adopted.steps().len(), 2, "no id and no keyring step");
        let mut verb = announced.clone();
        verb.verb = "remove".into();
        assert_eq!(run.adopt(&verb).unwrap_err(), NotAdopted::Verb);
        let mut targets = announced.clone();
        targets.targets.push("extra/gimp".into());
        assert_eq!(run.adopt(&targets).unwrap_err(), NotAdopted::Targets);
        let mut commit = announced;
        commit.commit_argv[0].push("--overwrite=*".into());
        assert_eq!(run.adopt(&commit).unwrap_err(), NotAdopted::Commit);
    }

    fn removal(names: &[&str]) -> PackageRemove {
        PackageRemove::new(
            names.iter().map(|name| name.parse().unwrap()).collect(),
            RemoveMode::WithOrphans,
        )
    }

    fn gone(name: &str, version: &str) -> PackageChange {
        PackageChange {
            name: name.parse().unwrap(),
            action: ChangeAction::Remove {
                version: version.into(),
            },
            provides_for: None,
            download_bytes: None,
            installed_bytes: Some(10),
            origin: None,
        }
    }

    /// A removal goes to the remove entry point, as the helper's own `-Rsp`
    /// then `-Rs`, and expects exactly the outcome the helper builds:
    /// its verb, the names, each package at its version in `-Rsp` order,
    /// and its commit.
    #[test]
    fn a_removal_expects_the_helpers_own_outcome() {
        let remove = removal(&["vlc"]);
        let changes = [gone("vlc", "3.0.21-8"), gone("libvlc", "3.0.21-8")];
        let run = HelperRun::remove(remove.clone(), &changes).unwrap();
        assert_eq!(run.family(), Family::Remove);
        assert_eq!(plan().family(), Family::Install);
        assert_eq!(
            run.steps(),
            [
                HelperStep::RemovePlan(&remove),
                HelperStep::RemoveCommit(&remove)
            ]
        );
        assert_eq!(run.argv(), remove.commit_step());
        let root = crate::backend::pacman::argv::RootRemove::new(
            remove.names().to_vec(),
            RemoveMode::WithOrphans,
        );
        let id = keyring::id();
        assert_eq!(run.steps()[0].argv(), Some(root.plan_step(&id)));
        assert_eq!(run.steps()[1].argv(), Some(root.commit_step(&id)));
        let expected = run.expected();
        assert_eq!(expected.verb(), Family::Remove.verb());
        assert_eq!(expected.targets(), ["vlc"]);
        assert!(expected.plan().is_empty());
        assert!(expected.replacements().is_empty());
        assert_eq!(
            expected.removals(),
            [
                PlanRemoval {
                    name: "vlc".parse().unwrap(),
                    version: "3.0.21-8".into(),
                },
                PlanRemoval {
                    name: "libvlc".parse().unwrap(),
                    version: "3.0.21-8".into(),
                },
            ]
        );
        assert_eq!(
            expected.commit_argv(),
            [argv_strings(&root.commit_step(&id))]
        );
        // The helper's outcome for it, as `remove_checked` builds it.
        let announced = Outcome {
            id: id.clone(),
            verb: "remove".into(),
            targets: vec!["vlc".into()],
            plan: Vec::new(),
            replacements: Vec::new(),
            removals: expected.removals().to_vec(),
            download_bytes: 0,
            commit_argv: vec![argv_strings(&root.commit_step(&id))],
        };
        assert!(expected.matches(&announced));
        let mut more = announced.clone();
        more.removals.push(PlanRemoval {
            name: "glibc".parse().unwrap(),
            version: "2.40-1".into(),
        });
        assert!(!expected.matches(&more));
        let adopted = run.adopt(&more).unwrap();
        assert!(adopted.expected().matches(&more));
        assert_eq!(adopted.family(), Family::Remove);
        let mut install = announced;
        install.verb = "install".into();
        assert_eq!(run.adopt(&install).unwrap_err(), NotAdopted::Verb);
    }

    #[test]
    fn a_removal_plans_only_removals_and_no_keyring_step() {
        let refused = HelperRun::remove(removal(&["vlc"]), &[change("vlc", None, add("1-1"))]);
        assert_eq!(
            refused.unwrap_err(),
            UnplannedChange::NotRemoved("vlc".parse().unwrap())
        );
        let run = HelperRun::remove(removal(&["vlc"]), &[gone("vlc", "1-1")])
            .unwrap()
            .accepted(keyring::id());
        assert_eq!(
            run.with_keyring(keyring::planned()).unwrap_err(),
            ForeignKeyringPlan
        );
    }

    fn upgrade(from: &str, to: &str) -> ChangeAction {
        ChangeAction::Upgrade {
            from: from.into(),
            to: to.into(),
        }
    }

    /// The system update goes to the update entry point with no target, as
    /// the helper's one `-Syuw` into its own databases then its `-Su`, and
    /// expects exactly the outcome the helper builds for `sysupgrade`: its
    /// verb, no target, each line at its new version, and the commit the
    /// helper's own builder makes from no target. The keyring pre-step is
    /// the install's (consented only on the person's click).
    #[test]
    fn a_system_update_expects_the_helpers_sysupgrade_outcome() {
        let changes = [
            change("glibc", Some("core"), upgrade("2.40-1", "2.41-1")),
            change("libplacebo", Some("extra"), add("7.349-1")),
        ];
        let run = HelperRun::update(&changes, &ThirdParty::default()).unwrap();
        let update = SyncInstall::system_update();
        assert_eq!(run.family(), Family::Update);
        assert_eq!(
            run.steps(),
            [
                HelperStep::Download(&update, None),
                HelperStep::Commit(&update)
            ]
        );
        assert_eq!(run.argv(), update.argv());
        let id = keyring::id();
        let accepted = run.clone().accepted(id.clone());
        let download = update.download_step(&HelperDbPath::new(&id));
        assert_eq!(accepted.steps()[0].argv(), Some(download));
        let expected = run.expected();
        assert_eq!(expected.verb(), "sysupgrade");
        assert!(expected.targets().is_empty());
        assert!(expected.replacements().is_empty());
        assert!(expected.removals().is_empty());
        assert_eq!(
            expected
                .plan()
                .iter()
                .map(|line| (line.name.to_string(), line.version.clone(), line.action))
                .collect::<Vec<_>>(),
            [
                ("glibc".to_string(), "2.41-1".to_string(), Action::Upgrade),
                (
                    "libplacebo".to_string(),
                    "7.349-1".to_string(),
                    Action::Install
                ),
            ]
        );
        let helpers = RootSync::new(Vec::new());
        assert_eq!(
            expected.commit_argv(),
            [argv_strings(&helpers.commit_step(&id))]
        );
        // The helper's own outcome for it matches; one more line does not,
        // and adopting it keeps the update's family.
        let mut announced = outcome_of(&run);
        assert!(expected.matches(&announced));
        announced.plan.push(PlanPackage {
            repo: "core".parse().unwrap(),
            name: "linux".parse().unwrap(),
            version: "6.20-1".into(),
            action: Action::Upgrade,
            third_party: None,
        });
        assert!(!expected.matches(&announced));
        let adopted = run.adopt(&announced).unwrap();
        assert_eq!(adopted.family(), Family::Update);
        assert!(adopted.expected().matches(&announced));
        let mut install = announced;
        install.verb = Family::Install.verb().into();
        assert_eq!(run.adopt(&install).unwrap_err(), NotAdopted::Verb);
        let keyed = accepted.with_keyring(keyring::planned()).unwrap();
        assert_eq!(keyed.steps().len(), 4);
    }
}
