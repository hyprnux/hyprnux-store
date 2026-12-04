//! The keyring pre-step's screens: the consent before anything runs and the
//! plain fallback, Basic and Advanced (`docs/architecture.md` section 2a).
//! The app's half only: the root helper sends the facts, never this text, and
//! does not include this file. No screen gives a command: the store updates
//! the keys itself, and Advanced says what it does in words.

use super::keyring::{
    Fallback, FallbackReason, FileProblem, KeyringEnded, KeyringPlan, MissingKey, ARCH_KEYRING,
};
use crate::i18n::{keys, I18n, Key};

impl KeyringPlan {
    /// The consent screen, shown before anything runs: the words of the
    /// action panel's question while a run waits on the offer.
    pub fn consent_text(&self, i18n: &I18n) -> KeyringText {
        KeyringText {
            basic: i18n.t(keys::PLAN_KEYRING_CONSENT_BASIC),
            detail: i18n.t(keys::PLAN_KEYRING_CONSENT_DETAIL),
            button: Some(i18n.t(keys::PLAN_KEYRING_CONSENT_BUTTON)),
        }
    }
}

/// A keyring screen as text, Basic and Advanced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyringText {
    /// One plain sentence, for Basic.
    pub basic: String,
    /// The facts, for Advanced, in words: never a command.
    pub detail: String,
    /// The consent button's label; `None` on the fallback, which has
    /// nothing to accept.
    pub button: Option<String>,
}

impl Fallback {
    /// The fallback screen: the plain refusal, and in Advanced why and the
    /// key.
    pub fn text(&self, i18n: &I18n) -> KeyringText {
        let mut vars = key_vars(&self.key);
        vars.push(("reason", self.reason.text(i18n)));
        KeyringText {
            basic: i18n.t(keys::PLAN_KEYRING_FALLBACK_BASIC),
            detail: fill(i18n, keys::PLAN_KEYRING_FALLBACK_DETAIL, &vars),
            button: None,
        }
    }
}

impl KeyringEnded {
    /// The screen for a keyring install that may have changed the keys:
    /// updated, or not known. `None` for the fallback, whose screen is
    /// [`Fallback::text`].
    pub fn text(self, i18n: &I18n) -> Option<KeyringText> {
        let (basic, detail) = match self {
            Self::Fallback => return None,
            Self::KeysChanged => (
                keys::PLAN_KEYRING_CHANGED_BASIC,
                keys::PLAN_KEYRING_CHANGED_DETAIL,
            ),
            Self::Uncertain => (
                keys::PLAN_KEYRING_UNCERTAIN_BASIC,
                keys::PLAN_KEYRING_UNCERTAIN_DETAIL,
            ),
        };
        Some(KeyringText {
            basic: i18n.t(basic),
            detail: i18n.t(detail),
            button: None,
        })
    }
}

impl FallbackReason {
    /// The reason in plain words, for Advanced.
    pub fn text(&self, i18n: &I18n) -> String {
        let package = ("package", ARCH_KEYRING.name.to_string());
        match self {
            Self::AlreadyTried => i18n.t(keys::PLAN_KEYRING_ADVANCED_REASON_ALREADY_TRIED),
            Self::HelperDbUnreadable => i18n.t(keys::PLAN_KEYRING_ADVANCED_REASON_HELPER_DB),
            Self::LocalDbUnreadable => i18n.t(keys::PLAN_KEYRING_ADVANCED_REASON_LOCAL_DB),
            Self::NotInRepo => fill(
                i18n,
                keys::PLAN_KEYRING_ADVANCED_REASON_NOT_IN_REPO,
                &[package, ("repo", ARCH_KEYRING.repo.to_string())],
            ),
            Self::UnreadableEntry => i18n.t(keys::PLAN_KEYRING_ADVANCED_REASON_UNREADABLE_ENTRY),
            Self::BadFileName => i18n.t(keys::PLAN_KEYRING_ADVANCED_REASON_BAD_FILENAME),
            Self::NoSignature => i18n.t(keys::PLAN_KEYRING_ADVANCED_REASON_NO_SIGNATURE),
            Self::BadSignature => i18n.t(keys::PLAN_KEYRING_ADVANCED_REASON_BAD_SIGNATURE),
            Self::NoChecksum => i18n.t(keys::PLAN_KEYRING_ADVANCED_REASON_NO_CHECKSUM),
            Self::BadChecksum => i18n.t(keys::PLAN_KEYRING_ADVANCED_REASON_BAD_CHECKSUM),
            Self::NotInstalled => fill(
                i18n,
                keys::PLAN_KEYRING_ADVANCED_REASON_NOT_INSTALLED,
                &[package],
            ),
            Self::NotNewer { offered, installed } => fill(
                i18n,
                keys::PLAN_KEYRING_ADVANCED_REASON_NOT_NEWER,
                &[
                    ("offered", offered.to_string()),
                    ("installed", installed.to_string()),
                ],
            ),
            Self::UnmetDependency(dependency) => fill(
                i18n,
                keys::PLAN_KEYRING_ADVANCED_REASON_UNMET_DEPENDENCY,
                &[("dependency", dependency.to_string())],
            ),
            Self::Conflict(name) => fill(
                i18n,
                keys::PLAN_KEYRING_ADVANCED_REASON_CONFLICT,
                &[("other", name.to_string())],
            ),
            Self::Replaces(name) => fill(
                i18n,
                keys::PLAN_KEYRING_ADVANCED_REASON_REPLACES,
                &[("other", name.to_string())],
            ),
            Self::File(problem) => i18n.t(match problem {
                FileProblem::Missing => keys::PLAN_KEYRING_ADVANCED_REASON_FILE_MISSING,
                FileProblem::Link | FileProblem::NotRegular => {
                    keys::PLAN_KEYRING_ADVANCED_REASON_FILE_NOT_REGULAR
                }
                FileProblem::Owner { .. } | FileProblem::Writable => {
                    keys::PLAN_KEYRING_ADVANCED_REASON_FILE_OWNER
                }
                FileProblem::TooLarge => keys::PLAN_KEYRING_ADVANCED_REASON_FILE_TOO_LARGE,
                FileProblem::ChecksumMismatch => keys::PLAN_KEYRING_ADVANCED_REASON_FILE_CHECKSUM,
                FileProblem::PackageInfoUnreadable => {
                    keys::PLAN_KEYRING_ADVANCED_REASON_FILE_PKGINFO_UNREADABLE
                }
                FileProblem::PackageInfoMismatch => {
                    keys::PLAN_KEYRING_ADVANCED_REASON_FILE_PKGINFO_MISMATCH
                }
                FileProblem::Io(_) => keys::PLAN_KEYRING_ADVANCED_REASON_FILE_IO,
                FileProblem::SignatureNotWritten(_) => {
                    keys::PLAN_KEYRING_ADVANCED_REASON_SIGNATURE_NOT_WRITTEN
                }
            }),
        }
    }
}

/// `{{key}}` and `{{uid}}` (with its brackets and a leading space, or empty).
fn key_vars(key: &MissingKey) -> Vec<(&'static str, String)> {
    vec![
        ("key", key.key_id.to_string()),
        (
            "uid",
            key.uid
                .as_ref()
                .map(|uid| format!(" ({uid})"))
                .unwrap_or_default(),
        ),
    ]
}

/// `key` with its `{{variables}}` filled.
fn fill(i18n: &I18n, key: Key, vars: &[(&str, String)]) -> String {
    let borrowed: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
    i18n.t_with(key, &borrowed)
}
