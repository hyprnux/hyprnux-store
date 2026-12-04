//! A fake polkit and logind for the tests: the grants it keeps, the calls
//! it was asked, in order, and the step that fails. Nothing reaches a bus,
//! but [`FakeLogin1`]'s: that one answers on a private test bus.

use std::sync::{Arc, Mutex, PoisonError};

use zbus::zvariant::OwnedObjectPath;

use crate::bus::test_bus::TestBus;

use super::{session_of, Authority, Kept, Logind, RevokeError, SessionLookup, INSTALL_AUR};

/// The call that fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failing {
    Session,
    Enumerate,
    Revoke,
}

/// What the fake's logind says of the store's pid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Login {
    /// In session [`SESSION`].
    #[default]
    InSession,
    /// In no session (`NoSessionForPID`): the user's `Display` is this id.
    NoSession { display: String },
    /// `GetSessionByPID` fails another way (`AccessDenied`).
    Refused,
}

#[derive(Default)]
pub struct FakeAuthority {
    kept: Mutex<Vec<Kept>>,
    calls: Mutex<Vec<String>>,
    failing: Mutex<Option<Failing>>,
    login: Mutex<Login>,
}

/// The session the fake's logind gives the store.
pub const SESSION: &str = "c7";

impl FakeAuthority {
    /// Keeps `grants`: `(id, action id)`.
    pub fn keeping(grants: &[(&str, &str)]) -> Self {
        let fake = Self::default();
        fake.keep(grants);
        fake
    }

    /// One grant of the store's AUR install, as a password just given.
    pub fn keep_ours(&self, id: &str) {
        self.keep(&[(id, INSTALL_AUR)]);
    }

    pub fn keep(&self, grants: &[(&str, &str)]) {
        lock(&self.kept).extend(grants.iter().map(|(id, action_id)| Kept {
            id: (*id).to_string(),
            action_id: (*action_id).to_string(),
        }));
    }

    /// The grants still kept, by id.
    pub fn kept(&self) -> Vec<String> {
        lock(&self.kept)
            .iter()
            .map(|grant| grant.id.clone())
            .collect()
    }

    /// Every call so far, in order: `session`, `display` (the user's
    /// `Display`, for a pid in no session), `enumerate <session>`,
    /// `revoke <id>`.
    pub fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    /// How many revokes were run: one `session` call each.
    pub fn runs(&self) -> usize {
        lock(&self.calls)
            .iter()
            .filter(|call| *call == "session")
            .count()
    }

    pub fn fail(&self, failing: Option<Failing>) {
        *lock(&self.failing) = failing;
    }

    /// What its logind says of the store's pid from now on.
    pub fn login(&self, login: Login) {
        *lock(&self.login) = login;
    }

    fn step(&self, call: String, step: Failing) -> Result<(), RevokeError> {
        lock(&self.calls).push(call);
        if *lock(&self.failing) == Some(step) {
            return Err(RevokeError::Bus(format!("{step:?} refused")));
        }
        Ok(())
    }
}

impl Logind for FakeAuthority {
    fn session_by_pid(&self) -> Result<String, SessionLookup> {
        self.step("session".to_string(), Failing::Session)
            .map_err(SessionLookup::Failed)?;
        match lock(&self.login).clone() {
            Login::InSession => Ok(SESSION.to_string()),
            Login::NoSession { .. } => Err(SessionLookup::NoSession),
            Login::Refused => Err(SessionLookup::Failed(RevokeError::Bus(
                "org.freedesktop.DBus.Error.AccessDenied".to_string(),
            ))),
        }
    }

    fn display_by_pid(&self) -> Result<String, RevokeError> {
        lock(&self.calls).push("display".to_string());
        match lock(&self.login).clone() {
            Login::NoSession { display } => Ok(display),
            other => panic!("Display asked for a pid {other:?}"),
        }
    }
}

impl Authority for FakeAuthority {
    /// As the real one: [`session_of`] over the fake's logind.
    fn own_session(&self) -> Result<String, RevokeError> {
        session_of(self)
    }

    fn enumerate(&self, session: &str) -> Result<Vec<Kept>, RevokeError> {
        self.step(format!("enumerate {session}"), Failing::Enumerate)?;
        Ok(lock(&self.kept).clone())
    }

    fn revoke_by_id(&self, id: &str) -> Result<(), RevokeError> {
        self.step(format!("revoke {id}"), Failing::Revoke)?;
        lock(&self.kept).retain(|grant| grant.id != id);
        Ok(())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The error a [`FakeLogin1`] answers `GetSessionByPID` with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Login1Error {
    /// logind's `NoSessionForPID`: the pid is in no session.
    NoSessionForPid,
    /// Another error of logind's own (`org.freedesktop.login1.NoSuchSession`):
    /// not the fallback.
    NoSuchSession,
    /// The bus's refusal, `org.freedesktop.DBus.Error.AccessDenied`: not the
    /// fallback.
    AccessDenied,
    /// An error of another prefix whose name ends in `NoSessionForPID`
    /// (`org.hyprnux.Test.NoSessionForPID`): not the fallback either.
    OtherPrefixNoSessionForPid,
}

impl Login1Error {
    /// The D-Bus name the error goes by.
    pub fn name(self) -> &'static str {
        match self {
            Self::NoSessionForPid => "org.freedesktop.login1.NoSessionForPID",
            Self::NoSuchSession => "org.freedesktop.login1.NoSuchSession",
            Self::AccessDenied => "org.freedesktop.DBus.Error.AccessDenied",
            Self::OtherPrefixNoSessionForPid => "org.hyprnux.Test.NoSessionForPID",
        }
    }
}

/// An error reply of the name a [`Login1Error`] stands for: the derive
/// macro fixes one prefix per type, and these names have three.
#[derive(Debug)]
struct Login1Reply {
    name: &'static str,
    said: String,
}

impl std::fmt::Display for Login1Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.said)
    }
}

impl std::error::Error for Login1Reply {}

impl zbus::DBusError for Login1Reply {
    fn create_reply(
        &self,
        call: &zbus::message::Header<'_>,
    ) -> zbus::Result<zbus::message::Message> {
        zbus::message::Message::error(call, self.name())?.build(&(self.said.as_str(),))
    }

    fn name(&self) -> zbus::names::ErrorName<'_> {
        zbus::names::ErrorName::try_from(self.name).expect("a valid error name")
    }

    fn description(&self) -> Option<&str> {
        Some(&self.said)
    }
}

struct Login1Manager {
    error: Login1Error,
    asked: Arc<Mutex<usize>>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Login1Manager {
    #[zbus(name = "GetSessionByPID")]
    fn get_session_by_pid(&self, _pid: u32) -> Result<OwnedObjectPath, Login1Reply> {
        *lock(&self.asked) += 1;
        Err(Login1Reply {
            name: self.error.name(),
            said: "the fake logind's answer".to_string(),
        })
    }
}

/// `org.freedesktop.login1` on a [`TestBus`], whose `GetSessionByPID`
/// always fails with one error.
pub struct FakeLogin1 {
    _conn: zbus::Connection,
    asked: Arc<Mutex<usize>>,
}

impl FakeLogin1 {
    /// Serves on `bus`, answering `GetSessionByPID` with `error`.
    pub fn serve(bus: &TestBus, error: Login1Error) -> Self {
        let asked = Arc::new(Mutex::new(0));
        let manager = Login1Manager {
            error,
            asked: Arc::clone(&asked),
        };
        let crate::bus::Bus::Address(address) = bus.bus() else {
            unreachable!("a test bus has an address")
        };
        let conn = futures_lite::future::block_on(async {
            zbus::connection::Builder::address(address.as_str())?
                .serve_at("/org/freedesktop/login1", manager)?
                .name("org.freedesktop.login1")?
                .build()
                .await
        })
        .expect("the fake logind starts");
        Self { _conn: conn, asked }
    }

    /// How many `GetSessionByPID` calls it answered.
    pub fn asked(&self) -> usize {
        *lock(&self.asked)
    }
}
