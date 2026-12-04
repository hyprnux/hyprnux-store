//! The administrator's locks, read again by the helper
//! (`docs/privileged-helper.md` section 5.3). The app's view counts for
//! nothing: the helper reads the lock files itself, through
//! `hyprnux-policy` and the store's one compiled schema
//! ([`lock_schema`]), held to [`Trust::system`] in every build.
//!
//! 1. [`read_system`]: `/etc/hyprnux/store-locks.json`, else
//!    `/usr/lib/hyprnux/store-locks.json`. The first that exists is read
//!    whole; one that exists and cannot be used refuses every verb
//!    (`locks_unusable`, exit 4), and the other is never read in its place.
//! 2. [`check_assumed`]: each value the app's decision relied on
//!    ([`Assumed`], closed keys) against the lock of that key. A
//!    contradiction refuses (`policy`, exit 4): the app reads its config
//!    again.
//! 3. [`policy`]: the edition hook every verb passes through. In v1 it
//!    applies the locks only: a verb whose source is locked off is refused,
//!    whatever `assumed` said. Any other rule needs a security review.

use std::path::PathBuf;

use hyprnux_policy::{read_locks, Locks, Trust};
use serde_json::Value;

use super::protocol::{Assumed, Detail, LockKey, Reason, Refusal, RefusalCode};
use super::request::Scope;
use super::Family;
use crate::config::schema::lock_schema;
use crate::ident::RepoPkg;

/// The lock files, in the order they are tried.
pub const LOCK_FILES: [&str; 2] = [
    "/etc/hyprnux/store-locks.json",
    "/usr/lib/hyprnux/store-locks.json",
];

/// The switch of pacman, the source of every verb the helper takes.
pub const PACMAN_ENABLED: &str = "sources.pacman.enabled";

/// The switch of the AUR, the source of the AUR entry points' verbs.
pub const AUR_ENABLED: &str = "sources.aur.enabled";

/// Reads the locks at [`LOCK_FILES`], held to [`Trust::system`]: the
/// helper never reads them with another trust, in any build.
pub fn read_system() -> Result<Option<Locks>, hyprnux_policy::Error> {
    read(&LOCK_FILES.map(PathBuf::from), &Trust::system())
}

/// Reads the locks at `candidates` with the store's schema: the first file
/// that exists, whole, and no other. `Ok(None)` when none exists.
pub fn read(candidates: &[PathBuf], trust: &Trust) -> Result<Option<Locks>, hyprnux_policy::Error> {
    read_locks(candidates, &lock_schema(), trust)
}

/// `refused locks_unusable`, exit 4.
pub fn unusable_refusal() -> Refusal {
    Refusal {
        code: RefusalCode::LocksUnusable,
        detail: Detail::default(),
    }
}

/// Why a lock refuses the transaction (`policy`, exit 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyRefusal {
    /// The app relied on a value this key's lock contradicts.
    Contradiction(LockKey),
    /// The verb's source is locked off.
    SourceOff(LockKey),
}

impl PolicyRefusal {
    /// `refused policy`, naming the lock key and why.
    pub fn refusal(&self) -> Refusal {
        let (reason, key) = match *self {
            Self::Contradiction(key) => (Reason::Contradiction, key),
            Self::SourceOff(key) => (Reason::SourceOff, key),
        };
        Refusal {
            code: RefusalCode::Policy,
            detail: Detail {
                reason: Some(reason),
                key: Some(key),
                ..Detail::default()
            },
        }
    }
}

/// The values the app's decision relied on, by lock key. Destructured
/// whole: a key added to [`Assumed`] does not build until it is listed.
fn assumed_values(assumed: &Assumed) -> [(&'static str, Option<bool>); 1] {
    let Assumed { pacman_enabled } = *assumed;
    [(PACMAN_ENABLED, pacman_enabled)]
}

/// The lock key named by the compiled schema.
fn lock_key(key: &'static str) -> LockKey {
    LockKey::new(key).expect("a key of the compiled schema")
}

/// Refuses when a lock fixes a key of `assumed` to another value. A key the
/// app did not send, or that no lock fixes, is not compared.
pub fn check_assumed(assumed: &Assumed, locks: Option<&Locks>) -> Result<(), PolicyRefusal> {
    let Some(locks) = locks else {
        return Ok(());
    };
    for (key, value) in assumed_values(assumed) {
        let (Some(value), Some(locked)) = (value, locks.values.get(key)) else {
            continue;
        };
        if *locked != Value::Bool(value) {
            return Err(PolicyRefusal::Contradiction(lock_key(key)));
        }
    }
    Ok(())
}

/// The switches of a verb's sources: pacman for protocol 1's entry points,
/// the AUR for `build`, both for `install_aur` (pacman installs what was
/// built).
pub fn source_keys(family: Family) -> &'static [&'static str] {
    match family {
        Family::Update | Family::Install | Family::Remove | Family::Maintain => &[PACMAN_ENABLED],
        Family::Build => &[AUR_ENABLED],
        Family::InstallAur => &[PACMAN_ENABLED, AUR_ENABLED],
    }
}

/// The edition hook: whether `family`'s verb, in `scope`, may run `plan`
/// (each package with the repository it comes from) under `locks`. In v1
/// it applies the locks only, so the plan is not read: a verb one of whose
/// sources is locked off is refused.
pub fn policy(
    family: Family,
    scope: Scope,
    plan: &[RepoPkg],
    locks: Option<&Locks>,
) -> Result<(), PolicyRefusal> {
    let Scope::System = scope;
    let _ = plan;
    for &key in source_keys(family) {
        if let Some(Value::Bool(false)) = locks.and_then(|locks| locks.values.get(key)) {
            return Err(PolicyRefusal::SourceOff(lock_key(key)));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;

    use super::*;
    use crate::backend::SystemRoot;
    use crate::config::fixture::{Fixture, Lock};
    use crate::test_support::Scratch;

    const PACMAN_OFF: &str = r#"{"sources":{"pacman":{"enabled":false}}}"#;
    const PACMAN_ON: &str = r#"{"sources":{"pacman":{"enabled":true}}}"#;

    /// [`read`] over the fixture's lock files, trusted for whoever runs the
    /// test (the helper itself only ever reads with [`Trust::system`]).
    fn read_in(fixture: &Fixture) -> Result<Option<Locks>, hyprnux_policy::Error> {
        let base = fixture.root().base();
        let owner = fs::metadata(base).unwrap().uid();
        read(
            &fixture.root().store_lock_files(),
            &Trust::for_tests(owner, base),
        )
    }

    fn locks(json: &str) -> Locks {
        let fixture = Fixture::new("helper-policy-locks");
        fixture.write_lock(Lock::Etc, json);
        read_in(&fixture).unwrap().unwrap()
    }

    fn assumed(pacman_enabled: Option<bool>) -> Assumed {
        Assumed { pacman_enabled }
    }

    fn key() -> LockKey {
        LockKey::new(PACMAN_ENABLED).unwrap()
    }

    #[test]
    fn the_shared_vectors_pass_in_the_helpers_tests() {
        let scratch = Scratch::new("helper-policy-vectors");
        let vectors = Path::new(crate::config::vectors::VECTORS);
        crate::config::vectors::vector_runner::run_all(vectors, scratch.path());
    }

    /// The helper reads the files the app reads, with the app's one
    /// compiled table (held to the vectors' `store` schema by the config's
    /// own tests).
    #[test]
    fn the_helper_reads_the_stores_files_and_keys() {
        let sandbox = SystemRoot::sandbox("/sandbox").unwrap();
        assert_eq!(
            LOCK_FILES.map(|path| Path::new("/sandbox").join(&path[1..])),
            sandbox.store_lock_files()
        );
        assert_eq!(
            crate::config::schema::known_key(PACMAN_ENABLED),
            Some(PACMAN_ENABLED)
        );
    }

    #[test]
    fn the_etc_file_replaces_the_usr_lib_one_whole() {
        let fixture = Fixture::new("helper-policy-etc-first");
        fixture.write_lock(Lock::Etc, PACMAN_ON);
        fixture.write_lock(Lock::UsrLib, PACMAN_OFF);
        let locks = read_in(&fixture).unwrap().unwrap();
        assert_eq!(locks.source, fixture.lock_path(Lock::Etc));
        assert_eq!(locks.values[PACMAN_ENABLED], Value::Bool(true));
    }

    #[test]
    fn with_no_etc_file_the_usr_lib_one_is_read() {
        let fixture = Fixture::new("helper-policy-usr-lib");
        fixture.write_lock(Lock::UsrLib, PACMAN_OFF);
        let locks = read_in(&fixture).unwrap().unwrap();
        assert_eq!(locks.source, fixture.lock_path(Lock::UsrLib));
        assert_eq!(locks.values[PACMAN_ENABLED], Value::Bool(false));
    }

    #[test]
    fn with_no_file_there_is_no_lock() {
        let fixture = Fixture::new("helper-policy-none");
        assert!(read_in(&fixture).unwrap().is_none());
    }

    /// An `/etc` file that exists and cannot be used is the answer: the
    /// valid `/usr/lib` file beside it is never read in its place.
    #[test]
    fn an_invalid_etc_file_never_falls_back_to_usr_lib() {
        let too_large = format!(r#"{{"images":{{"remote":"{}"}}}}"#, "x".repeat(1 << 20));
        let cases: [(&str, &str, Option<u32>); 5] = [
            (
                "unknown_key",
                r#"{"sources":{"pacman":{"mirror":true}}}"#,
                None,
            ),
            (
                "wrong_type",
                r#"{"sources":{"pacman":{"enabled":"no"}}}"#,
                None,
            ),
            ("invalid_json", "{", None),
            ("too_large", &too_large, None),
            ("writable", PACMAN_ON, Some(0o666)),
        ];
        for (code, json, mode) in cases {
            let fixture = Fixture::new("helper-policy-no-fallback");
            fixture.write_lock(Lock::Etc, json);
            fixture.write_lock(Lock::UsrLib, PACMAN_ON);
            if let Some(mode) = mode {
                let etc = fixture.lock_path(Lock::Etc);
                fs::set_permissions(&etc, fs::Permissions::from_mode(mode)).unwrap();
            }
            let error = read_in(&fixture).expect_err(code);
            assert_eq!(error.code(), code);
            assert_eq!(error.path(), fixture.lock_path(Lock::Etc), "{code}");
        }
    }

    #[test]
    fn an_assumed_value_a_lock_contradicts_is_refused() {
        for (lock, value) in [(PACMAN_OFF, true), (PACMAN_ON, false)] {
            assert_eq!(
                check_assumed(&assumed(Some(value)), Some(&locks(lock))),
                Err(PolicyRefusal::Contradiction(key())),
                "{lock} with {value}"
            );
        }
    }

    #[test]
    fn an_assumed_value_the_lock_agrees_with_or_does_not_fix_passes() {
        let other = r#"{"sources":{"aur":{"enabled":false}}}"#;
        for (lock, value) in [
            (PACMAN_OFF, Some(false)),
            (PACMAN_ON, Some(true)),
            (PACMAN_ON, None),
            (other, Some(true)),
            ("{}", Some(false)),
        ] {
            assert_eq!(
                check_assumed(&assumed(value), Some(&locks(lock))),
                Ok(()),
                "{lock} with {value:?}"
            );
        }
        assert_eq!(check_assumed(&assumed(Some(true)), None), Ok(()));
    }

    /// Whatever the app assumed, a verb whose source is locked off is
    /// refused, every entry point alike.
    #[test]
    fn a_source_locked_off_refuses_every_verb_whatever_was_assumed() {
        let off = locks(PACMAN_OFF);
        for family in Family::PROTOCOL_1 {
            assert_eq!(source_keys(family), [PACMAN_ENABLED]);
            assert_eq!(
                policy(family, Scope::System, &[], Some(&off)),
                Err(PolicyRefusal::SourceOff(key())),
                "{family:?}"
            );
            for on in [Some(&locks(PACMAN_ON)), Some(&locks("{}")), None] {
                assert_eq!(policy(family, Scope::System, &[], on), Ok(()));
            }
        }
    }

    /// `build` reads the AUR's switch; `install_aur` both, since pacman
    /// installs what was built.
    #[test]
    fn the_aur_verbs_read_the_aur_switch_and_install_aur_pacmans_too() {
        let aur = LockKey::new(AUR_ENABLED).unwrap();
        assert_eq!(source_keys(Family::Build), [AUR_ENABLED]);
        assert_eq!(
            source_keys(Family::InstallAur),
            [PACMAN_ENABLED, AUR_ENABLED]
        );
        let aur_off = locks(r#"{"sources":{"aur":{"enabled":false}}}"#);
        let pacman_off = locks(PACMAN_OFF);
        let both_off = locks(r#"{"sources":{"aur":{"enabled":false},"pacman":{"enabled":false}}}"#);
        let cases = [
            (Family::Build, &aur_off, Err(PolicyRefusal::SourceOff(aur))),
            (Family::Build, &pacman_off, Ok(())),
            (
                Family::InstallAur,
                &aur_off,
                Err(PolicyRefusal::SourceOff(aur)),
            ),
            (
                Family::InstallAur,
                &pacman_off,
                Err(PolicyRefusal::SourceOff(key())),
            ),
            (
                Family::InstallAur,
                &both_off,
                Err(PolicyRefusal::SourceOff(key())),
            ),
        ];
        for (family, locks, expected) in cases {
            assert_eq!(
                policy(family, Scope::System, &[], Some(locks)),
                expected,
                "{family:?}"
            );
        }
        for family in Family::PROTOCOL_1 {
            assert_eq!(policy(family, Scope::System, &[], Some(&aur_off)), Ok(()));
        }
    }

    /// A refusal's key is one of the table's, on both sides of the line.
    #[test]
    fn a_lock_key_is_a_key_of_the_table() {
        assert_eq!(LockKey::new("sources.pacman.mirror"), None);
        let detail: Detail = serde_json::from_str(r#"{"key":"sources.pacman.enabled"}"#).unwrap();
        assert_eq!(detail.key, Some(key()));
        for bad in [
            r#"{"key":"sources.pacman"}"#,
            r#"{"key":"x"}"#,
            r#"{"key":1}"#,
        ] {
            assert!(serde_json::from_str::<Detail>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_policy_refusal_names_its_key_and_why() {
        let line = |refusal: PolicyRefusal| {
            String::from_utf8(crate::helper::protocol::to_line(
                &crate::helper::protocol::HelperMessage::Refused(refusal.refusal()),
            ))
            .unwrap()
        };
        assert_eq!(
            line(PolicyRefusal::Contradiction(key())),
            "{\"t\":\"refused\",\"code\":\"policy\",\"detail\":{\"reason\":\"contradiction\",\"key\":\"sources.pacman.enabled\"}}\n"
        );
        assert_eq!(
            line(PolicyRefusal::SourceOff(key())),
            "{\"t\":\"refused\",\"code\":\"policy\",\"detail\":{\"reason\":\"source_off\",\"key\":\"sources.pacman.enabled\"}}\n"
        );
    }
}
