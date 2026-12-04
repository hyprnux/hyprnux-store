//! After the drop-in changed: the user's systemd reads its units again
//! (`Reload`) and the timer is restarted when it runs (`TryRestartUnit`),
//! so its next start follows the new calendar. Two calls to
//! `org.freedesktop.systemd1` on the session bus, through the bus seam
//! ([`Bus::session`] refuses in a debug build and panics in a test, which
//! uses a private bus); never `systemctl`, never a process. A timer that
//! is not running (masked, or outside a Hyprnux session) is not started.

use std::time::Duration;

use super::schedule::TIMER_UNIT;
use crate::bus::Bus;

const SERVICE: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
/// The bound of each call. A reload of a user manager takes well under it.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// What [`reload_timer`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reloaded {
    /// Both calls answered.
    Done,
    /// The refusing seam: nothing was asked.
    Refuse,
    /// No bus, or a call failed: the word says which.
    Failed(&'static str),
}

impl Reloaded {
    pub fn word(self) -> &'static str {
        match self {
            Self::Done => "reloaded",
            Self::Refuse => "refuse",
            Self::Failed(word) => word,
        }
    }
}

/// `Reload`, then `TryRestartUnit` of the updates timer in `replace` mode.
pub fn reload_timer(bus: &Bus) -> Reloaded {
    futures_lite::future::block_on(async {
        let Some(conn) = bus.connect_bounded(CALL_TIMEOUT).await else {
            return Reloaded::Refuse;
        };
        let Ok(conn) = conn else {
            return Reloaded::Failed("no-bus");
        };
        if conn
            .call_method(Some(SERVICE), PATH, Some(MANAGER), "Reload", &())
            .await
            .is_err()
        {
            return Reloaded::Failed("reload-failed");
        }
        match conn
            .call_method(
                Some(SERVICE),
                PATH,
                Some(MANAGER),
                "TryRestartUnit",
                &(TIMER_UNIT, "replace"),
            )
            .await
        {
            Ok(_) => Reloaded::Done,
            Err(_) => Reloaded::Failed("restart-failed"),
        }
    })
}

#[cfg(test)]
pub(crate) mod fake {
    //! A stand-in for the user's systemd manager on a private test bus: it
    //! records each call and answers like the real one.

    use std::sync::{Arc, Mutex, PoisonError};

    use zbus::zvariant::OwnedObjectPath;

    use crate::bus::test_bus::TestBus;
    use crate::bus::Bus;

    struct Manager {
        calls: Arc<Mutex<Vec<String>>>,
    }

    #[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
    impl Manager {
        fn reload(&self) {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push("Reload".to_string());
        }

        fn try_restart_unit(&self, name: String, mode: String) -> OwnedObjectPath {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(format!("TryRestartUnit {name} {mode}"));
            OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/1").unwrap()
        }
    }

    pub struct FakeManager {
        _conn: zbus::Connection,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl FakeManager {
        pub fn serve(bus: &TestBus) -> Self {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let Bus::Address(address) = bus.bus() else {
                unreachable!("a test bus has an address")
            };
            let conn = futures_lite::future::block_on(async {
                zbus::connection::Builder::address(address.as_str())?
                    .serve_at(
                        "/org/freedesktop/systemd1",
                        Manager {
                            calls: Arc::clone(&calls),
                        },
                    )?
                    .name("org.freedesktop.systemd1")?
                    .build()
                    .await
            })
            .expect("the fake manager starts");
            Self { _conn: conn, calls }
        }

        pub fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeManager;
    use super::*;
    use crate::bus::test_bus::TestBus;

    #[test]
    fn the_manager_reloads_then_restarts_the_timer_if_it_runs() {
        let bus = TestBus::start("autoupdate-systemd");
        let manager = FakeManager::serve(&bus);
        assert_eq!(reload_timer(&bus.bus()), Reloaded::Done);
        assert_eq!(
            manager.calls(),
            [
                "Reload",
                "TryRestartUnit hyprnux-store-updates.timer replace"
            ]
        );
    }

    #[test]
    fn no_manager_on_the_bus_is_a_failure_and_the_refusing_seam_asks_nothing() {
        let bus = TestBus::start("autoupdate-systemd-none");
        assert_eq!(reload_timer(&bus.bus()), Reloaded::Failed("reload-failed"));
        assert_eq!(reload_timer(&Bus::Refuse), Reloaded::Refuse);
    }
}
