//! The `outcome` line and its hash (`docs/privileged-helper.md` section 6,
//! confirmation hash).
//!
//! An [`Outcome`] is serialized **once**, by [`HashedOutcome::seal`], which
//! keeps the exact bytes of the line and their sha256 with it. The line sent
//! to the app is those bytes ([`HashedOutcome::send`]), `confirm` is
//! compared with that hash ([`HashedOutcome::is_confirmed_by`]), and the
//! commit guard's plan can only be built from a [`HashedOutcome`]
//! ([`GuardPlan::of`](crate::backend::pacman::questions::GuardPlan::of)):
//! what the guard says yes to is what the person confirmed, byte for byte.
//! Nothing else makes one: its fields are private and `seal` is its only
//! constructor.

use std::io::{self, Write};

use sha2::{Digest, Sha256};

use super::local::LocalDb;
use super::protected::{self, ResolvedPlan};
use super::protocol::{
    to_line, Action, HelperMessage, Outcome, PlanPackage, PlanRemoval, PlanReplacement,
};
use super::request::{ValidRequest, ValidTargets};
use super::third_party::ThirdParty;
use crate::backend::pacman::questions::{Replacement, RootPlanLine};
use crate::hex::hex;
use crate::ident::TransactionId;

/// What an `outcome` says besides its plan: the transaction, the request as
/// the helper parsed it, and what the commit runs.
pub struct OutcomeHead {
    pub id: TransactionId,
    pub verb: String,
    pub targets: Vec<String>,
    pub commit_argv: Vec<Vec<String>>,
}

impl Outcome {
    /// The `outcome` of an `install` or `sysupgrade` from its resolved plan:
    /// each line an upgrade when `local` has the name installed, else an
    /// install, marked when its repository is a third-party one; each
    /// replacement's old package a removal at its installed version.
    pub fn from_plan(
        head: OutcomeHead,
        lines: &[RootPlanLine],
        replacements: &[Replacement],
        local: &LocalDb,
        third_party: &ThirdParty,
        download_bytes: u64,
    ) -> Self {
        Self {
            id: head.id,
            verb: head.verb,
            targets: head.targets,
            plan: lines
                .iter()
                .map(|line| PlanPackage {
                    repo: line.package.repo().clone(),
                    name: line.package.name().clone(),
                    version: line.version.clone(),
                    action: if local.version(line.package.name()).is_some() {
                        Action::Upgrade
                    } else {
                        Action::Install
                    },
                    third_party: third_party.of(line.package.repo()),
                })
                .collect(),
            replacements: replacements
                .iter()
                .map(|r| PlanReplacement {
                    old: r.old.clone(),
                    new: r.new.clone(),
                })
                .collect(),
            removals: replacements
                .iter()
                .filter_map(|r| {
                    local.version(&r.old).map(|version| PlanRemoval {
                        name: r.old.clone(),
                        version: version.to_string(),
                    })
                })
                .collect(),
            download_bytes,
            commit_argv: head.commit_argv,
        }
    }
}

/// An [`Outcome`] with the exact bytes it was sent as and their sha256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashedOutcome {
    outcome: Outcome,
    /// The line, without its newline: what the hash is of.
    line: Vec<u8>,
    /// Lowercase hex.
    sha256: String,
}

impl HashedOutcome {
    /// Serializes `outcome` as its `outcome` line, once, and hashes it.
    pub fn seal(outcome: Outcome) -> Self {
        let message = HelperMessage::Outcome(outcome);
        let mut line = to_line(&message);
        line.pop();
        let HelperMessage::Outcome(outcome) = message else {
            unreachable!("sealed as an outcome")
        };
        let sha256 = hex(&Sha256::digest(&line));
        Self {
            outcome,
            line,
            sha256,
        }
    }

    pub fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    /// The line's bytes, without its newline.
    pub fn line(&self) -> &[u8] {
        &self.line
    }

    /// Writes the line, newline included, and flushes it.
    pub fn send<W: Write>(&self, out: &mut W) -> io::Result<()> {
        out.write_all(&self.line)?;
        out.write_all(b"\n")?;
        out.flush()
    }

    /// Whether `hash` is the sha256 of the line, exactly as sent: lowercase
    /// hex, nothing more. Compared once per transaction by the caller.
    pub fn is_confirmed_by(&self, hash: &str) -> bool {
        hash == self.sha256
    }

    /// What the protected list and the edition hook judge after `confirm`:
    /// the hashed plan, its replacements and its removals, and for `remove`
    /// the names `valid` asked for.
    pub fn resolved_plan(&self, valid: &ValidRequest) -> ResolvedPlan {
        let outcome = &self.outcome;
        let removed_targets = match valid.targets() {
            ValidTargets::Remove(names, _) => names.clone(),
            ValidTargets::None | ValidTargets::Install(_) => Vec::new(),
        };
        let removals = if removed_targets.is_empty() {
            Vec::new()
        } else {
            outcome.removals.iter().map(|r| r.name.clone()).collect()
        };
        ResolvedPlan {
            removed_targets,
            removals,
            lines: outcome
                .plan
                .iter()
                .map(|line| crate::ident::RepoPkg::new(line.repo.clone(), line.name.clone()))
                .collect(),
            replacements: outcome
                .replacements
                .iter()
                .map(|replacement| protected::Replacement {
                    old: replacement.old.clone(),
                    new: replacement.new.clone(),
                })
                .collect(),
            conflicts: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::pacman::questions::GuardPlan;

    pub(crate) fn outcome() -> Outcome {
        Outcome {
            id: "0123456789abcdef0123456789abcdef".parse().unwrap(),
            verb: "install".into(),
            targets: vec!["extra/tree".into()],
            plan: vec![
                PlanPackage {
                    repo: "extra".parse().unwrap(),
                    name: "tree".parse().unwrap(),
                    version: "2.3.2-1".into(),
                    action: Action::Install,
                    third_party: None,
                },
                PlanPackage {
                    repo: "core".parse().unwrap(),
                    name: "man-db".parse().unwrap(),
                    version: "2.13-1".into(),
                    action: Action::Upgrade,
                    third_party: None,
                },
            ],
            replacements: vec![PlanReplacement {
                old: "man".parse().unwrap(),
                new: "core/man-db".parse().unwrap(),
            }],
            removals: vec![PlanRemoval {
                name: "man".parse().unwrap(),
                version: "1.6-1".into(),
            }],
            download_bytes: 1234,
            commit_argv: vec![vec!["/usr/bin/pacman".into(), "-Su".into()]],
        }
    }

    /// The line is the message serialized once, the hash is of exactly
    /// those bytes, and the bytes sent are those bytes.
    #[test]
    fn the_outcome_is_serialized_once_and_hashed_as_sent() {
        let hashed = HashedOutcome::seal(outcome());
        let mut expected = to_line(&HelperMessage::Outcome(outcome()));
        assert_eq!(expected.pop(), Some(b'\n'));
        assert_eq!(hashed.line(), expected.as_slice());
        assert!(hashed.line().starts_with(b"{\"t\":\"outcome\",\"id\":\""));
        let mut sent = Vec::new();
        hashed.send(&mut sent).unwrap();
        assert_eq!(&sent[..sent.len() - 1], hashed.line());
        assert_eq!(sent.last(), Some(&b'\n'));
        let hash = hex(&Sha256::digest(&sent[..sent.len() - 1]));
        assert_eq!(hash.len(), 64);
        assert!(hashed.is_confirmed_by(&hash));
        // Read back, it is the same outcome.
        let back: HelperMessage = crate::helper::protocol::parse(hashed.line()).unwrap();
        assert_eq!(back, HelperMessage::Outcome(outcome()));
    }

    /// Only the exact hash confirms: not another line's, not in capitals,
    /// not with the newline hashed, not empty.
    #[test]
    fn only_the_exact_hash_confirms() {
        let hashed = HashedOutcome::seal(outcome());
        let mut other = outcome();
        other.download_bytes += 1;
        let other = HashedOutcome::seal(other);
        let mut with_newline = hashed.line().to_vec();
        with_newline.push(b'\n');
        let good = hex(&Sha256::digest(hashed.line()));
        for wrong in [
            hex(&Sha256::digest(other.line())),
            good.to_uppercase(),
            hex(&Sha256::digest(&with_newline)),
            format!("{good} "),
            String::new(),
        ] {
            assert!(!hashed.is_confirmed_by(&wrong), "{wrong}");
        }
        assert!(hashed.is_confirmed_by(&good));
    }

    /// The guard's plan is the hashed one: its lines with their
    /// repositories, the removals with their installed versions, the
    /// replacements.
    #[test]
    fn the_guard_plan_is_built_from_the_hashed_outcome() {
        let hashed = HashedOutcome::seal(outcome());
        let listed = "Packages (3) man-1.6-1 [removal]  man-db-2.13-1  tree-2.3.2-1\n\n\
                      Total Download Size:  1.00 MiB\n";
        assert!(GuardPlan::of(&hashed).is_listed_in(listed.as_bytes()));
        let mut changed = outcome();
        changed.plan[0].version = "2.3.3-1".into();
        assert!(!GuardPlan::of(&HashedOutcome::seal(changed)).is_listed_in(listed.as_bytes()));
    }
}
