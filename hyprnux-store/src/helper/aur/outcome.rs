//! `install_aur`'s `outcome` line and its hash (`docs/privileged-helper.md`
//! section 9.7, step 8), as protocol 1's [`HashedOutcome`] is for `install`.
//!
//! An [`AurOutcome`] is serialized **once**, by [`HashedAurOutcome::seal`],
//! which keeps the exact bytes of the line and their sha256 with it. The
//! line sent is those bytes, `confirm` is compared with that hash, the
//! commit runner seals the line it is given again and needs the same bytes,
//! and the commit guard's plan can only be built from a
//! [`HashedAurOutcome`]
//! ([`GuardPlan::of_aur`](crate::backend::pacman::questions::GuardPlan::of_aur)).
//! Its fields are private and `seal` is its only constructor.
//!
//! [`HashedOutcome`]: crate::helper::outcome::HashedOutcome

use std::io::{self, Write};

use sha2::{Digest, Sha256};

use super::protocol::{AurHelperMessage, AurOutcome, AurPlanLine};
use crate::helper::protocol::to_line;
use crate::ident::{RepoPkg, Sha256Hex};

/// An [`AurOutcome`] with the exact bytes it was sent as and their sha256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashedAurOutcome {
    outcome: AurOutcome,
    /// The line, without its newline: what the hash is of.
    line: Vec<u8>,
    sha256: Sha256Hex,
}

impl HashedAurOutcome {
    /// Serializes `outcome` as its `outcome` line, once, and hashes it.
    pub fn seal(outcome: AurOutcome) -> Self {
        let message = AurHelperMessage::Outcome(outcome);
        let mut line = to_line(&message);
        line.pop();
        let AurHelperMessage::Outcome(outcome) = message else {
            unreachable!("sealed as an outcome")
        };
        let sha256 = Sha256Hex::from_bytes(Sha256::digest(&line).into());
        Self {
            outcome,
            line,
            sha256,
        }
    }

    pub fn outcome(&self) -> &AurOutcome {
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

    /// Whether `hash` is the sha256 of the line, exactly as sent: 64
    /// lowercase hex digits, nothing more. Compared once per transaction by
    /// the caller.
    pub fn is_confirmed_by(&self, hash: &str) -> bool {
        hash.parse::<Sha256Hex>()
            .is_ok_and(|hash| hash == self.sha256)
    }

    /// The plan's repository lines, `repo/name`: what the built deps
    /// download fetches and the locks and the protected list judge.
    pub fn repo_lines(&self) -> Vec<RepoPkg> {
        self.outcome
            .plan
            .iter()
            .filter_map(|line| match line {
                AurPlanLine::Repo(package) => {
                    Some(RepoPkg::new(package.repo.clone(), package.name.clone()))
                }
                AurPlanLine::Built(_) => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helper::aur::protocol::{Bounded, BuiltPlanPackage, PackageSummary};
    use crate::helper::protocol::{Action, PlanPackage};

    pub(crate) fn outcome() -> AurOutcome {
        AurOutcome {
            id: "0123456789abcdef0123456789abcdef".parse().unwrap(),
            verb: "install_aur".into(),
            files: Bounded::new(vec!["foo-1.0-1-x86_64.pkg.tar.zst".parse().unwrap()]).unwrap(),
            plan: vec![
                AurPlanLine::Repo(PlanPackage {
                    repo: "extra".parse().unwrap(),
                    name: "bar".parse().unwrap(),
                    version: "2.0-1".into(),
                    action: Action::Install,
                    third_party: None,
                }),
                AurPlanLine::Built(BuiltPlanPackage {
                    name: "foo".parse().unwrap(),
                    version: "1.0-1".parse().unwrap(),
                    action: Action::Install,
                    file: "foo-1.0-1-x86_64.pkg.tar.zst".parse().unwrap(),
                    summary: PackageSummary {
                        install_script: None,
                        setid_entries: 0,
                        outside_usr: 0,
                        systemd_units: 0,
                        pacman_hooks: 0,
                        entries: 3,
                    },
                }),
            ],
            replacements: vec![],
            removals: vec![],
            download_bytes: 10,
            commit_argv: vec![vec!["/usr/bin/pacman".into()]],
        }
    }

    #[test]
    fn the_hash_is_of_the_line_sent_and_compared_whole() {
        let hashed = HashedAurOutcome::seal(outcome());
        let mut sent = Vec::new();
        hashed.send(&mut sent).unwrap();
        assert_eq!(sent.last(), Some(&b'\n'));
        assert_eq!(&sent[..sent.len() - 1], hashed.line());
        let hash = crate::hex::hex(&Sha256::digest(hashed.line()));
        assert!(hashed.is_confirmed_by(&hash));
        assert!(!hashed.is_confirmed_by(&hash.to_uppercase()));
        assert!(!hashed.is_confirmed_by(&format!("{hash} ")));
        assert!(!hashed.is_confirmed_by(&hash[..63]));
        // The line is an aur.1 `outcome` whose plan lines say their source.
        let text = std::str::from_utf8(hashed.line()).unwrap();
        assert!(text.starts_with(r#"{"t":"outcome","#), "{text}");
        assert!(text.contains(r#""source":"repo""#) && text.contains(r#""source":"built""#));
    }

    #[test]
    fn the_repository_lines_are_the_plan_s_own() {
        let hashed = HashedAurOutcome::seal(outcome());
        assert_eq!(hashed.repo_lines(), vec!["extra/bar".parse().unwrap()]);
    }
}
