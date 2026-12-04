//! The revoke against a fake authority: only the store's AUR install's
//! grants, by id, in the store's own session; every failure said.

use std::sync::Arc;

use super::fake::{Failing, FakeAuthority, FakeLogin1, Login, Login1Error, SESSION};
use super::*;
use crate::bus::test_bus::TestBus;

const OTHER: &str = "org.freedesktop.udisks2.filesystem-mount";

#[test]
fn only_the_store_s_aur_install_grants_are_revoked_by_id() {
    let fake = FakeAuthority::keeping(&[
        ("tmpauthz1", OTHER),
        ("tmpauthz2", INSTALL_AUR),
        ("tmpauthz3", "org.hyprnux.store.install"),
        ("tmpauthz4", INSTALL_AUR),
        // Close, never the same.
        ("tmpauthz5", "org.hyprnux.store.install-aur.extra"),
        ("tmpauthz6", "org.hyprnux.store.install-au"),
    ]);
    assert_eq!(revoke_kept(&fake), Ok(2));
    assert_eq!(
        fake.calls(),
        [
            "session".to_string(),
            format!("enumerate {SESSION}"),
            "revoke tmpauthz2".to_string(),
            "revoke tmpauthz4".to_string(),
        ]
    );
    assert_eq!(
        fake.kept(),
        ["tmpauthz1", "tmpauthz3", "tmpauthz5", "tmpauthz6"]
    );
}

/// polkit may bind a kept grant to a process rather than the session: an
/// enumeration that finds none of ours is no error.
#[test]
fn nothing_kept_is_no_error() {
    let fake = FakeAuthority::default();
    assert_eq!(revoke_kept(&fake), Ok(0));
    let fake = FakeAuthority::keeping(&[("tmpauthz1", OTHER)]);
    assert_eq!(revoke_kept(&fake), Ok(0));
    assert_eq!(fake.kept(), ["tmpauthz1"]);
    assert!(!fake.calls().iter().any(|call| call.starts_with("revoke")));
}

#[test]
fn every_failure_is_an_error_and_stops_there() {
    for (failing, calls) in [
        (Failing::Session, 1),
        (Failing::Enumerate, 2),
        (Failing::Revoke, 3),
    ] {
        let fake = FakeAuthority::keeping(&[("a", INSTALL_AUR), ("b", INSTALL_AUR)]);
        fake.fail(Some(failing));
        assert!(
            matches!(revoke_kept(&fake), Err(RevokeError::Bus(_))),
            "{failing:?}"
        );
        assert_eq!(fake.calls().len(), calls, "{failing:?}: nothing after");
    }
}

/// A password given again after a revoke is kept again: the next revoke
/// takes it too, each a run of its own from the session on.
#[test]
fn each_revoke_asks_again_from_the_session() {
    let fake = FakeAuthority::default();
    fake.keep_ours("tmpauthz1");
    assert_eq!(revoke_kept(&fake), Ok(1));
    fake.keep_ours("tmpauthz2");
    assert_eq!(revoke_kept(&fake), Ok(1));
    assert_eq!(fake.runs(), 2);
    assert!(fake.kept().is_empty());
}

/// A store launched from the desktop runs in a scope of the user's
/// manager, in no session: logind answers `NoSessionForPID`, and polkitd
/// keeps its grants under the user's `Display` session, the one enumerated
/// then.
#[test]
fn a_pid_in_no_session_takes_the_users_display_session() {
    let fake = FakeAuthority::keeping(&[("tmpauthz1", INSTALL_AUR), ("tmpauthz2", OTHER)]);
    fake.login(Login::NoSession {
        display: "4".into(),
    });
    assert_eq!(revoke_kept(&fake), Ok(1));
    assert_eq!(
        fake.calls(),
        ["session", "display", "enumerate 4", "revoke tmpauthz1"]
    );
    assert_eq!(fake.kept(), ["tmpauthz2"]);
}

/// An empty `Display` (no graphical session) is an error: nothing is
/// enumerated.
#[test]
fn an_empty_display_session_is_an_error() {
    let fake = FakeAuthority::keeping(&[("tmpauthz1", INSTALL_AUR)]);
    fake.login(Login::NoSession {
        display: String::new(),
    });
    assert_eq!(revoke_kept(&fake), Err(RevokeError::Answer("Display")));
    assert_eq!(fake.calls(), ["session", "display"]);
    assert_eq!(fake.kept(), ["tmpauthz1"]);
}

/// Only `NoSessionForPID` takes the `Display` session: any other error of
/// `GetSessionByPID` is an error, with no fallback.
#[test]
fn another_session_error_has_no_fallback() {
    let fake = FakeAuthority::keeping(&[("tmpauthz1", INSTALL_AUR)]);
    fake.login(Login::Refused);
    assert!(matches!(revoke_kept(&fake), Err(RevokeError::Bus(_))));
    assert_eq!(fake.calls(), ["session"]);
    assert_eq!(fake.kept(), ["tmpauthz1"]);
}

/// The pure rule over logind's answers: the pid's own session first, the
/// `Display` one only for a pid in no session, an empty id refused.
#[test]
fn the_session_is_the_pids_then_the_users_display() {
    struct Answers(Result<String, SessionLookup>, Result<String, RevokeError>);
    impl Logind for Answers {
        fn session_by_pid(&self) -> Result<String, SessionLookup> {
            self.0.clone()
        }
        fn display_by_pid(&self) -> Result<String, RevokeError> {
            self.1.clone()
        }
    }
    let display = || Ok("4".to_string());
    assert_eq!(
        session_of(&Answers(Ok("c2".into()), display())),
        Ok("c2".into())
    );
    assert_eq!(
        session_of(&Answers(Ok(String::new()), display())),
        Err(RevokeError::Answer("Id"))
    );
    assert_eq!(
        session_of(&Answers(Err(SessionLookup::NoSession), display())),
        Ok("4".into())
    );
    let lost = RevokeError::Bus("lost".into());
    assert_eq!(
        session_of(&Answers(Err(SessionLookup::NoSession), Err(lost.clone()))),
        Err(lost.clone())
    );
    assert_eq!(
        session_of(&Answers(
            Err(SessionLookup::Failed(lost.clone())),
            display()
        )),
        Err(lost)
    );
    assert_eq!(NO_SESSION_FOR_PID, "org.freedesktop.login1.NoSessionForPID");
}

/// The classification itself, on the real `Logind` over a private bus
/// whose fake logind fails `GetSessionByPID` (the table gives the error name
/// the client must see): the exact name `NoSessionForPID` is
/// [`SessionLookup::NoSession`] (the `Display` fallback), any other error,
/// even one of another prefix whose name ends the same, is
/// [`SessionLookup::Failed`], and no bus is one too.
#[test]
fn only_the_exact_no_session_for_pid_error_takes_the_fallback() {
    for (error, name, no_session) in [
        (
            Login1Error::NoSessionForPid,
            "org.freedesktop.login1.NoSessionForPID",
            true,
        ),
        (
            Login1Error::NoSuchSession,
            "org.freedesktop.login1.NoSuchSession",
            false,
        ),
        (
            Login1Error::AccessDenied,
            "org.freedesktop.DBus.Error.AccessDenied",
            false,
        ),
        (
            Login1Error::OtherPrefixNoSessionForPid,
            "org.hyprnux.Test.NoSessionForPID",
            false,
        ),
    ] {
        let bus = TestBus::start("polkit-login1-error");
        let logind = FakeLogin1::serve(&bus, error);
        let authority = SystemAuthority { bus: bus.bus() };
        let lookup = authority.session_by_pid();
        assert_eq!(logind.asked(), 1, "{error:?}");
        match lookup {
            Err(SessionLookup::NoSession) => assert!(no_session, "{error:?} took the fallback"),
            Err(SessionLookup::Failed(RevokeError::Bus(said))) => {
                assert!(!no_session, "{error:?} was no fallback: {said}");
                assert_eq!(said, format!("{name}: the fake logind's answer"));
            }
            other => panic!("{error:?}: {other:?}"),
        }
    }
    let authority = SystemAuthority { bus: Bus::Refuse };
    assert_eq!(
        authority.session_by_pid(),
        Err(SessionLookup::Failed(RevokeError::Bus("no bus".into())))
    );
}

#[test]
fn a_simulation_keeps_nothing() {
    assert_eq!(revoke_kept(&NothingKept), Ok(0));
}

#[test]
fn the_thread_answers_what_the_revoke_did() {
    let fake = Arc::new(FakeAuthority::keeping(&[("a", INSTALL_AUR)]));
    let reply = spawn(Arc::clone(&fake) as Arc<dyn Authority>).unwrap();
    assert_eq!(futures_lite::future::block_on(reply), Ok(Ok(1)));
    assert!(fake.kept().is_empty());
}

#[test]
#[should_panic(expected = "Bus::system() in a test")]
fn the_real_authority_is_never_made_in_a_test() {
    let _ = SystemAuthority::system();
}
