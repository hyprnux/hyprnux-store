//! The transient commit unit (`docs/privileged-helper.md` section 10), and
//! the files the helper and the commit runner exchange through `<id>/`.
//!
//! [`CommitUnit`] is the one `systemd-run` argv the helper starts: every
//! part a literal but the transaction's own id, which names the unit, the
//! two output files and the runner's one argument. [`check_unit_argv`]
//! holds it to that exact shape; a test fixes the whole argv. The unit
//! reads nothing on stdin (`systemd-run` without `--pipe`, `-t` or `--pty`),
//! has no `RuntimeMaxSec=` (a commit stuck after its yes keeps its
//! inhibitor and the app shows it) and no `RuntimeDirectory=`.
//!
//! The helper writes the run's [`PlanFile`] to `<id>/plan` (root 0600) and
//! pre-creates `commit.stdout` and `commit.stderr` (root 0600) before the
//! unit starts; the runner reads the plan once and unlinks it. A keyring
//! install's runner writes its [`KeyringEnd`] to `<id>/keyring.json`; a
//! commit's runner writes the result file (`<id>.json`).

use serde::{Deserialize, Serialize};

use crate::ident::TransactionId;
use crate::process::Program;

/// The unit's name, before the id.
pub const UNIT_PREFIX: &str = "hyprnux-store-commit-";
/// The commit runner, as installed. Not a pkexec target, no polkit action.
pub const RUNNER: &str = "/usr/lib/hyprnux-store/hyprnux-store-commit";
/// What the inhibitor blocks: the lid too, since `LidSwitchIgnoreInhibited`
/// would ignore a sleep lock alone.
pub const INHIBIT_WHAT: &str = "shutdown:sleep:handle-lid-switch";
pub const INHIBIT_MODE: &str = "block";
pub const INHIBIT_WHO: &str = "Hyprnux Store";
pub const INHIBIT_WHY: &str = "Installing updates";
/// The plan file, in `<id>/`.
pub const PLAN_FILE: &str = "plan";
/// The runner's two output files, in `<id>/`.
pub const STDOUT_FILE: &str = "commit.stdout";
pub const STDERR_FILE: &str = "commit.stderr";
/// How a keyring install's runner ends, in `<id>/`.
pub const KEYRING_END_FILE: &str = "keyring.json";

/// The `systemd-run` of one transaction's commit or keyring install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitUnit {
    args: Vec<String>,
}

impl CommitUnit {
    /// The unit of transaction `id`.
    pub fn new(id: &TransactionId) -> Self {
        Self {
            args: unit_args(id),
        }
    }

    /// The arguments after the program ([`Program::SystemdRun`]).
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The whole argv, the program first.
    pub fn argv(&self) -> Vec<String> {
        std::iter::once(Program::SystemdRun.path().to_string())
            .chain(self.args.iter().cloned())
            .collect()
    }
}

fn unit_args(id: &TransactionId) -> Vec<String> {
    let run = format!("/run/hyprnux-store/{id}");
    vec![
        "--wait".into(),
        "--collect".into(),
        format!("--unit={UNIT_PREFIX}{id}"),
        "-p".into(),
        format!("StandardOutput=file:{run}/{STDOUT_FILE}"),
        "-p".into(),
        format!("StandardError=file:{run}/{STDERR_FILE}"),
        "-p".into(),
        "Environment=LC_ALL=C".into(),
        Program::SystemdInhibit.path().into(),
        format!("--what={INHIBIT_WHAT}"),
        format!("--mode={INHIBIT_MODE}"),
        format!("--who={INHIBIT_WHO}"),
        format!("--why={INHIBIT_WHY}"),
        RUNNER.into(),
        id.to_string(),
    ]
}

/// An argv that is not the unit of this transaction.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not the commit unit of this transaction")]
pub struct NotTheUnit;

/// Whether `argv` (the program first) is exactly the unit of `id`: no part
/// more, less or other.
pub fn check_unit_argv(argv: &[String], id: &TransactionId) -> Result<(), NotTheUnit> {
    if argv == CommitUnit::new(id).argv().as_slice() {
        Ok(())
    } else {
        Err(NotTheUnit)
    }
}

/// What the runner runs, as the helper wrote it in `<id>/plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlanFile {
    Commit(CommitPlan),
    Keyring(KeyringPlanFile),
    /// The AUR install's commit (`docs/privileged-helper.md` section 9.7,
    /// step 9): its `outcome` is `install_aur`'s line, as hashed.
    BuiltInstall(CommitPlan),
    /// The consented keyring repair: its `keyring_repair_offer` line.
    KeyringRepair(KeyringRepairPlanFile),
}

/// The confirmed commit: the `outcome` line exactly as it was sent and
/// hashed, and the local database's fingerprint taken with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitPlan {
    pub outcome: String,
    /// The fingerprint, in lowercase hex.
    pub local: String,
}

/// The consented keyring install: the `keyring_offer` line exactly as it
/// was sent and hashed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyringPlanFile {
    pub offer: String,
}

/// The consented keyring repair: the `keyring_repair_offer` line exactly
/// as it was sent and hashed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyringRepairPlanFile {
    pub offer: String,
}

/// How a keyring repair ended, as its runner wrote it in
/// `<id>/keyring.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum KeyringRepairEnd {
    /// The keys were reloaded and the check found nothing wrong.
    Repaired,
    /// What the runner read again did not seal to the consented line.
    Changed,
    /// pacman's `db.lck` was there.
    Locked,
    /// A key file or its listing failed a check when read again:
    /// `keyring_files`.
    KeyringFiles,
    /// The populate started and failed, or the check still found a
    /// problem: the keys may have changed.
    KeyringUncertain,
    /// Anything before the populate: nothing changed.
    Fallback,
}

/// How a keyring install ended, as its runner wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum KeyringEnd {
    /// The guard said yes and pacman installed the keyring.
    Installed,
    /// pacman listed something other than the offered keyring.
    Changed,
    /// The guard said yes, pacman did not end cleanly, and the local
    /// database shows the offered keyring: `keyring_changed`.
    KeyringChanged,
    /// The guard said yes, pacman did not end cleanly, and the local
    /// database is unreadable or shows the keyring at neither version:
    /// `keyring_uncertain`.
    KeyringUncertain,
    /// Anything else: the plain fallback.
    Fallback,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> TransactionId {
        "0123456789abcdef0123456789abcdef".parse().unwrap()
    }

    /// The whole argv, as the design gives it: literals but the id.
    #[test]
    fn the_unit_is_the_documented_argv() {
        assert_eq!(
            CommitUnit::new(&id()).argv(),
            [
                "/usr/bin/systemd-run",
                "--wait",
                "--collect",
                "--unit=hyprnux-store-commit-0123456789abcdef0123456789abcdef",
                "-p",
                "StandardOutput=file:/run/hyprnux-store/0123456789abcdef0123456789abcdef/commit.stdout",
                "-p",
                "StandardError=file:/run/hyprnux-store/0123456789abcdef0123456789abcdef/commit.stderr",
                "-p",
                "Environment=LC_ALL=C",
                "/usr/bin/systemd-inhibit",
                "--what=shutdown:sleep:handle-lid-switch",
                "--mode=block",
                "--who=Hyprnux Store",
                "--why=Installing updates",
                "/usr/lib/hyprnux-store/hyprnux-store-commit",
                "0123456789abcdef0123456789abcdef",
            ]
        );
    }

    /// Only that argv passes: not with an option more (a pipe, a terminal,
    /// a time limit, a runtime folder), one less, or another id.
    #[test]
    fn any_other_argv_is_not_the_unit() {
        let good = CommitUnit::new(&id()).argv();
        assert_eq!(check_unit_argv(&good, &id()), Ok(()));
        let other: TransactionId = "fedcba9876543210fedcba9876543210".parse().unwrap();
        assert_eq!(check_unit_argv(&good, &other), Err(NotTheUnit));
        for extra in [
            "--pipe",
            "-t",
            "--pty",
            "--property=RuntimeMaxSec=60",
            "-pRuntimeDirectory=hyprnux-store",
            "--user",
        ] {
            let mut argv = good.clone();
            argv.insert(1, extra.to_string());
            assert_eq!(check_unit_argv(&argv, &id()), Err(NotTheUnit), "{extra}");
        }
        for at in 0..good.len() {
            let mut argv = good.clone();
            argv.remove(at);
            assert_eq!(check_unit_argv(&argv, &id()), Err(NotTheUnit), "{at}");
        }
    }

    /// The plan file's two kinds, spelled as the runner reads them; an
    /// unknown field or kind is refused.
    #[test]
    fn the_plan_file_is_closed() {
        let commit = PlanFile::Commit(CommitPlan {
            outcome: "{}".into(),
            local: "ab".into(),
        });
        assert_eq!(
            serde_json::to_string(&commit).unwrap(),
            r#"{"kind":"commit","outcome":"{}","local":"ab"}"#
        );
        let keyring = PlanFile::Keyring(KeyringPlanFile { offer: "{}".into() });
        assert_eq!(
            serde_json::to_string(&keyring).unwrap(),
            r#"{"kind":"keyring","offer":"{}"}"#
        );
        let repair = PlanFile::KeyringRepair(KeyringRepairPlanFile { offer: "{}".into() });
        assert_eq!(
            serde_json::to_string(&repair).unwrap(),
            r#"{"kind":"keyring_repair","offer":"{}"}"#
        );
        for (end, text) in [
            (KeyringRepairEnd::Repaired, r#"{"t":"repaired"}"#),
            (KeyringRepairEnd::Changed, r#"{"t":"changed"}"#),
            (KeyringRepairEnd::Locked, r#"{"t":"locked"}"#),
            (KeyringRepairEnd::KeyringFiles, r#"{"t":"keyring_files"}"#),
            (
                KeyringRepairEnd::KeyringUncertain,
                r#"{"t":"keyring_uncertain"}"#,
            ),
            (KeyringRepairEnd::Fallback, r#"{"t":"fallback"}"#),
        ] {
            assert_eq!(serde_json::to_string(&end).unwrap(), text);
            assert_eq!(serde_json::from_str::<KeyringRepairEnd>(text).unwrap(), end);
        }
        for bad in [
            r#"{"kind":"keyring_repair","offer":"{}","x":1}"#,
            r#"{"kind":"keyring_repair"}"#,
            r#"{"kind":"commit","outcome":"{}","local":"ab","x":1}"#,
            r#"{"kind":"remove","outcome":"{}","local":"ab"}"#,
            r#"{"kind":"keyring"}"#,
        ] {
            assert!(serde_json::from_str::<PlanFile>(bad).is_err(), "{bad}");
        }
        for (end, text) in [
            (KeyringEnd::Installed, r#"{"t":"installed"}"#),
            (KeyringEnd::Changed, r#"{"t":"changed"}"#),
            (KeyringEnd::KeyringChanged, r#"{"t":"keyring_changed"}"#),
            (KeyringEnd::KeyringUncertain, r#"{"t":"keyring_uncertain"}"#),
            (KeyringEnd::Fallback, r#"{"t":"fallback"}"#),
        ] {
            assert_eq!(serde_json::to_string(&end).unwrap(), text);
            assert_eq!(serde_json::from_str::<KeyringEnd>(text).unwrap(), end);
        }
    }
}
