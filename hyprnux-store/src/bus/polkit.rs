//! The password polkit keeps for the store's AUR install, revoked around
//! each row of an update queue that was installed outside the store
//! (`ui::updates::queue`). `org.hyprnux.store.install-aur` is
//! `auth_admin_keep`: polkit keeps the grant a few minutes, so a second row
//! would not ask for the password again, and any other program of the
//! session could use it meanwhile. This only ever takes a privilege away:
//! no exec, no elevation, nothing asked of the person.
//!
//! On the system bus, in this order and nothing else:
//!
//! 1. logind's `org.freedesktop.login1.Manager.GetSessionByPID` for the
//!    store's own pid ([`std::process::id`], never an environment
//!    variable), then that session's `Id` (`org.freedesktop.DBus.Properties.
//!    Get` of `org.freedesktop.login1.Session`). Only when logind answers
//!    the error [`NO_SESSION_FOR_PID`] (a store launched from the desktop
//!    runs in a scope of the user's manager, in no session): logind's
//!    `GetUserByPID` for the same pid, then that user's `Display` (`Get` of
//!    `org.freedesktop.login1.User`, a `(so)`: its session id), the session
//!    polkitd keeps such a process's grants under ([`session_of`]). Any
//!    other error, or an empty id, is an error;
//! 2. polkit's `org.freedesktop.PolicyKit1.Authority.
//!    EnumerateTemporaryAuthorizations` for the subject `unix-session` of
//!    that id;
//! 3. `RevokeTemporaryAuthorizationById` for each one whose action id is
//!    exactly [`INSTALL_AUR`], and only those. Never
//!    `RevokeTemporaryAuthorizations`, which would take every grant of the
//!    session.
//!
//! An enumeration that finds nothing is no error: polkit may bind a kept
//! grant to a process rather than the session. Any failure is
//! [`RevokeError`], and the queue fails closed on it. The calls are behind
//! [`Authority`], so the tests hand a fake one. The real one
//! ([`SystemAuthority`]) is never made on the system bus in a test: one test
//! makes it on a private test bus, for its logind lookup only, against a fake
//! logind.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_channel::oneshot;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::Bus;
use crate::planner::StoreError;

/// The store's AUR install action, the only one revoked.
pub const INSTALL_AUR: &str = "org.hyprnux.store.install-aur";

const LOGIN1: &str = "org.freedesktop.login1";
const LOGIN1_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_MANAGER: &str = "org.freedesktop.login1.Manager";
const LOGIN1_SESSION: &str = "org.freedesktop.login1.Session";
const LOGIN1_USER: &str = "org.freedesktop.login1.User";
/// logind's error for a pid in no session: the one error the user's
/// `Display` session is taken on.
pub const NO_SESSION_FOR_PID: &str = "org.freedesktop.login1.NoSessionForPID";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const POLKIT: &str = "org.freedesktop.PolicyKit1";
const POLKIT_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const POLKIT_AUTHORITY: &str = "org.freedesktop.PolicyKit1.Authority";
/// Each call fails past this.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// The most kept grants read of one session: polkit keeps a handful.
const MAX_GRANTS: usize = 256;

/// One grant polkit keeps, as far as a revoke needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    /// polkit's opaque id, given back to `RevokeTemporaryAuthorizationById`.
    pub id: String,
    pub action_id: String,
}

/// Why the kept password could not be revoked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RevokeError {
    /// No bus, or a call failed (logind or polkit missing, a refusal).
    #[error("the bus call failed: {0}")]
    Bus(String),
    /// logind or polkit answered something else than its API says.
    #[error("unexpected answer: {0}")]
    Answer(&'static str),
    /// The revoke's thread could not start or ended without an answer.
    #[error("the revoke did not run")]
    // Made off the tests' path only; the queue's tests (a `net` build's) hand it in.
    #[cfg_attr(all(test, not(feature = "net")), allow(dead_code))]
    Lost,
}

/// The three calls, on the system bus in the real one.
pub trait Authority: Send + Sync {
    /// The id of the logind session polkit keeps the store's grants under
    /// ([`session_of`]).
    fn own_session(&self) -> Result<String, RevokeError>;
    /// The grants polkit keeps for that session.
    fn enumerate(&self, session: &str) -> Result<Vec<Kept>, RevokeError>;
    /// Revokes the grant of that id.
    fn revoke_by_id(&self, id: &str) -> Result<(), RevokeError>;
}

/// What logind says of the store's own pid.
pub trait Logind {
    /// `GetSessionByPID`, then that session's `Id`.
    fn session_by_pid(&self) -> Result<String, SessionLookup>;
    /// `GetUserByPID`, then that user's `Display` session id.
    fn display_by_pid(&self) -> Result<String, RevokeError>;
}

/// Why `GetSessionByPID` gave no session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionLookup {
    /// logind's [`NO_SESSION_FOR_PID`]: the pid is in no session.
    NoSession,
    /// Anything else: no fallback.
    Failed(RevokeError),
}

/// The session polkit keeps the store's grants under: the one of its pid;
/// for a pid in no session ([`SessionLookup::NoSession`] only), the user's
/// `Display` session, which polkitd falls back to for it. An empty id is an
/// error; nothing is read from the environment.
pub fn session_of(logind: &dyn Logind) -> Result<String, RevokeError> {
    let (id, what) = match logind.session_by_pid() {
        Ok(id) => (id, "Id"),
        Err(SessionLookup::NoSession) => (logind.display_by_pid()?, "Display"),
        Err(SessionLookup::Failed(error)) => return Err(error),
    };
    if id.is_empty() {
        return Err(RevokeError::Answer(what));
    }
    Ok(id)
}

/// Revokes every grant polkit keeps for the store's AUR install in the
/// store's session, and only those: how many there were. Stops at the
/// first failure.
pub fn revoke_kept(authority: &dyn Authority) -> Result<usize, RevokeError> {
    let session = authority.own_session()?;
    let kept = authority.enumerate(&session)?;
    let ours: Vec<&Kept> = kept
        .iter()
        .filter(|grant| grant.action_id == INSTALL_AUR)
        .collect();
    for grant in &ours {
        authority.revoke_by_id(&grant.id)?;
    }
    Ok(ours.len())
}

/// What a revoke answers.
pub type RevokeResult = Result<usize, RevokeError>;

/// [`revoke_kept`] on a thread of its own: the answer comes on the
/// channel, which closes without one if the thread ends early.
pub fn spawn(authority: Arc<dyn Authority>) -> Result<oneshot::Receiver<RevokeResult>, StoreError> {
    let (sender, reply) = oneshot::channel();
    std::thread::Builder::new()
        .name("hyprnux-store-polkit".into())
        .spawn(move || {
            // A closed receiver: the queue went, nobody waits for it.
            let _ = sender.send(revoke_kept(authority.as_ref()));
        })
        .map_err(StoreError::Thread)?;
    Ok(reply)
}

/// No grant is ever kept: what a simulation runs with, where nothing
/// elevates (debug builds only, like the simulation).
#[cfg(any(debug_assertions, test))]
pub struct NothingKept;

#[cfg(any(debug_assertions, test))]
impl Authority for NothingKept {
    fn own_session(&self) -> Result<String, RevokeError> {
        Ok(String::new())
    }

    fn enumerate(&self, _session: &str) -> Result<Vec<Kept>, RevokeError> {
        Ok(Vec::new())
    }

    fn revoke_by_id(&self, _id: &str) -> Result<(), RevokeError> {
        Ok(())
    }
}

/// logind and polkit on the system bus. One connection per call: a revoke
/// is three or four calls a few times per queue.
pub struct SystemAuthority {
    bus: Bus,
}

impl SystemAuthority {
    /// On the system bus ([`Bus::system`], which a test may not take).
    pub fn system() -> Self {
        Self { bus: Bus::system() }
    }

    /// One method call on the system bus: its reply, or the bus's error
    /// (`None`: no bus).
    fn call_raw<B>(
        &self,
        service: &'static str,
        path: &str,
        interface: &'static str,
        method: &'static str,
        body: &B,
    ) -> Result<zbus::Message, Option<zbus::Error>>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        futures_lite::future::block_on(async {
            let conn = self
                .bus
                .connect_bounded(CALL_TIMEOUT)
                .await
                .ok_or(None)?
                .map_err(Some)?;
            conn.call_method(Some(service), path, Some(interface), method, body)
                .await
                .map_err(Some)
        })
    }

    /// One method call on the system bus: its reply.
    fn call<B>(
        &self,
        service: &'static str,
        path: &str,
        interface: &'static str,
        method: &'static str,
        body: &B,
    ) -> Result<zbus::Message, RevokeError>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        self.call_raw(service, path, interface, method, body)
            .map_err(bus_error)
    }

    /// Property `name` of `interface` on logind's object `path`.
    fn login1_property(
        &self,
        path: &str,
        interface: &'static str,
        name: &'static str,
    ) -> Result<OwnedValue, RevokeError> {
        self.call(LOGIN1, path, PROPERTIES, "Get", &(interface, name))?
            .body()
            .deserialize()
            .map_err(|_| RevokeError::Answer(name))
    }
}

/// A bus error, said.
fn bus_error(error: Option<zbus::Error>) -> RevokeError {
    RevokeError::Bus(error.map_or_else(|| "no bus".to_string(), |error| error.to_string()))
}

impl Logind for SystemAuthority {
    fn session_by_pid(&self) -> Result<String, SessionLookup> {
        let reply = self
            .call_raw(
                LOGIN1,
                LOGIN1_PATH,
                LOGIN1_MANAGER,
                "GetSessionByPID",
                &(std::process::id(),),
            )
            .map_err(|error| match error {
                Some(zbus::Error::MethodError(name, ..)) if name.as_str() == NO_SESSION_FOR_PID => {
                    SessionLookup::NoSession
                }
                other => SessionLookup::Failed(bus_error(other)),
            })?;
        let path: OwnedObjectPath = reply
            .body()
            .deserialize()
            .map_err(|_| SessionLookup::Failed(RevokeError::Answer("GetSessionByPID")))?;
        let id = self
            .login1_property(path.as_str(), LOGIN1_SESSION, "Id")
            .map_err(SessionLookup::Failed)?;
        String::try_from(id).map_err(|_| SessionLookup::Failed(RevokeError::Answer("Id")))
    }

    fn display_by_pid(&self) -> Result<String, RevokeError> {
        let path: OwnedObjectPath = self
            .call(
                LOGIN1,
                LOGIN1_PATH,
                LOGIN1_MANAGER,
                "GetUserByPID",
                &(std::process::id(),),
            )?
            .body()
            .deserialize()
            .map_err(|_| RevokeError::Answer("GetUserByPID"))?;
        let display = self.login1_property(path.as_str(), LOGIN1_USER, "Display")?;
        // `(so)`: the session's id and its object.
        let (id, _session): (String, OwnedObjectPath) = display
            .try_into()
            .map_err(|_| RevokeError::Answer("Display"))?;
        Ok(id)
    }
}

impl Authority for SystemAuthority {
    fn own_session(&self) -> Result<String, RevokeError> {
        session_of(self)
    }

    fn enumerate(&self, session: &str) -> Result<Vec<Kept>, RevokeError> {
        let details = HashMap::from([("session-id", Value::from(session))]);
        let subject = ("unix-session", details);
        type Subject = (String, HashMap<String, OwnedValue>);
        // TemporaryAuthorization: id, action id, subject, obtained, expires.
        let kept: Vec<(String, String, Subject, u64, u64)> = self
            .call(
                POLKIT,
                POLKIT_PATH,
                POLKIT_AUTHORITY,
                "EnumerateTemporaryAuthorizations",
                &(subject,),
            )?
            .body()
            .deserialize()
            .map_err(|_| RevokeError::Answer("EnumerateTemporaryAuthorizations"))?;
        if kept.len() > MAX_GRANTS {
            return Err(RevokeError::Answer("EnumerateTemporaryAuthorizations"));
        }
        Ok(kept
            .into_iter()
            .map(|(id, action_id, ..)| Kept { id, action_id })
            .collect())
    }

    fn revoke_by_id(&self, id: &str) -> Result<(), RevokeError> {
        self.call(
            POLKIT,
            POLKIT_PATH,
            POLKIT_AUTHORITY,
            "RevokeTemporaryAuthorizationById",
            &(id,),
        )
        .map(drop)
    }
}

#[cfg(test)]
pub mod fake;
#[cfg(test)]
mod tests;
