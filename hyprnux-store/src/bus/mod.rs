//! The D-Bus seam for the store's own bus calls: the single instance on the
//! session bus (`application.rs`, every build), the revoke of the AUR
//! install's kept password on the system bus (`polkit.rs`, every build),
//! and with `net` NetworkManager's connectivity on the system bus
//! (`nm.rs`) and the update check's notification on the session bus.
//! Like the other seams, a closed
//! enum:
//! [`Bus::system`] panics under `cfg(test)`; [`Bus::session`] follows
//! `seam.rs` (a test panics, a debug build gets [`Bus::Refuse`], a release
//! build the real bus). A test uses a private bus address (test builds
//! only: a daemon of its own, `test_bus.rs`) or [`Bus::Refuse`], which
//! connects to nothing; never an address inherited from the environment.

pub mod application;
#[cfg(feature = "net")]
pub mod nm;
pub mod polkit;
#[cfg(test)]
pub mod test_bus;

use std::time::Duration;

use crate::seam::{real_decision, RealDecision};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bus {
    System,
    /// The user's session bus, from [`Bus::session`] only, in a release
    /// build.
    Session,
    /// A private bus, for tests.
    #[cfg(test)]
    Address(String),
    /// Connects to nothing: a test's, and a debug build's session bus.
    Refuse,
}

impl Bus {
    /// The system bus. Panics in a test.
    pub fn system() -> Self {
        if cfg!(test) {
            panic!("Bus::system() in a test: use Bus::Refuse or a private address");
        }
        Self::System
    }

    /// The session bus, in a release build. Panics in a test; a debug build
    /// gets [`Bus::Refuse`] (no override exists).
    pub fn session() -> Self {
        match real_decision(cfg!(test), cfg!(debug_assertions)) {
            RealDecision::Panic => {
                panic!("Bus::session() in a test: use Bus::Refuse or a private address")
            }
            RealDecision::Refuse => Self::Refuse,
            RealDecision::Real => Self::Session,
        }
    }

    /// A connection, or `None` for the refusing seam. Tests only: every
    /// call of the store's own is bounded ([`Bus::connect_bounded`]).
    #[cfg(test)]
    pub(crate) async fn connect(&self) -> Option<zbus::Result<zbus::Connection>> {
        self.connect_with(None).await
    }

    /// A connection whose method calls fail past `timeout`, or `None` for
    /// the refusing seam.
    pub(crate) async fn connect_bounded(
        &self,
        timeout: Duration,
    ) -> Option<zbus::Result<zbus::Connection>> {
        self.connect_with(Some(timeout)).await
    }

    async fn connect_with(
        &self,
        timeout: Option<Duration>,
    ) -> Option<zbus::Result<zbus::Connection>> {
        let builder = match self {
            Self::System => zbus::connection::Builder::system(),
            Self::Session => zbus::connection::Builder::session(),
            #[cfg(test)]
            Self::Address(address) => zbus::connection::Builder::address(address.as_str()),
            Self::Refuse => return None,
        };
        Some(
            async {
                let builder = builder?;
                match timeout {
                    Some(timeout) => builder.method_timeout(timeout),
                    None => builder,
                }
                .build()
                .await
            }
            .await,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "Bus::system() in a test")]
    fn the_system_bus_panics_in_a_test() {
        let _ = Bus::system();
    }

    #[test]
    #[should_panic(expected = "Bus::session() in a test")]
    fn the_session_bus_panics_in_a_test() {
        let _ = Bus::session();
    }

    #[test]
    fn the_refusing_seam_connects_to_nothing() {
        assert!(futures_lite::future::block_on(Bus::Refuse.connect()).is_none());
        let bounded = Bus::Refuse.connect_bounded(Duration::from_secs(1));
        assert!(futures_lite::future::block_on(bounded).is_none());
    }
}
