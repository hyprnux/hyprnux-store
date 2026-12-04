//! The window's own refresh of pacman's private copy (`net`
//! feature): the store keeps its lists up to date by itself, so a plan is
//! made on today's lists and the Updates page shows what waits, without the
//! person running anything.
//!
//! It is the update check's refresh and nothing else
//! ([`PacmanBackend::refresh_copy`]): the repositories and servers
//! `pacman-conf` prints, so an edition's gated mirrors; conditional
//! requests; one round at a time. NetworkManager is read first, by the
//! check's own rule ([`route`]): offline, a captive portal, or a metered
//! link while `updates.onMetered` is off open no socket, and the plan is
//! made on the copy as it is, quietly. The system's databases are never
//! written.

use std::sync::Arc;

use super::file::CheckState;
use super::{route, Network};
use crate::backend::pacman::backend::{CopyRefresh, PacmanBackend};
use crate::backend::types::CancelToken;

/// The network seam the window refreshes through: NetworkManager and the
/// real network, or a test's.
pub type SharedNetwork = Arc<dyn Network + Send + Sync>;

/// One refresh of `pacman`'s copy, as the window asks it.
#[derive(Clone)]
pub struct DbRefresh {
    pacman: Arc<PacmanBackend>,
    network: SharedNetwork,
    /// `updates.onMetered`, as the settings say now.
    on_metered: bool,
}

impl std::fmt::Debug for DbRefresh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbRefresh")
            .field("on_metered", &self.on_metered)
            .finish()
    }
}

impl DbRefresh {
    pub fn new(pacman: Arc<PacmanBackend>, network: SharedNetwork, on_metered: bool) -> Self {
        Self {
            pacman,
            network,
            on_metered,
        }
    }

    /// Blocking (a thread of its own): NetworkManager read once, then the
    /// round on the mirrors when the route is open. `None` when it is not:
    /// nothing was asked, the copy is as it was.
    pub fn run(&self, cancel: &CancelToken) -> Option<CopyRefresh> {
        let snapshot = self.network.read();
        if route(snapshot, self.on_metered) != CheckState::Ok {
            return None;
        }
        let net = self.network.net(snapshot);
        Some(self.pacman.refresh_copy(&net, cancel))
    }
}

/// NetworkManager as a test sets it, read through a counter, with a
/// fixture as the network.
#[cfg(test)]
pub mod fixture {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::Network;
    use crate::net::fixture::FixtureNet;
    use crate::net::status::{Connectivity, Metered, NetSnapshot};
    use crate::net::Net;

    pub struct FixtureNetwork {
        pub snapshot: NetSnapshot,
        pub net: Arc<FixtureNet>,
        reads: AtomicUsize,
    }

    impl FixtureNetwork {
        /// Online, not metered, over `net`.
        pub fn online(net: Arc<FixtureNet>) -> Self {
            Self::with(Connectivity::Full, Metered::No, net)
        }

        pub fn with(connectivity: Connectivity, metered: Metered, net: Arc<FixtureNet>) -> Self {
            Self {
                snapshot: NetSnapshot {
                    connectivity,
                    metered,
                    unreachable: false,
                },
                net,
                reads: AtomicUsize::new(0),
            }
        }

        /// Offline, over a fixture that answers nothing.
        pub fn offline() -> Self {
            Self::with(Connectivity::None, Metered::No, Arc::new(FixtureNet::new()))
        }

        /// How many times NetworkManager was read.
        pub fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
    }

    impl Network for FixtureNetwork {
        fn read(&self) -> NetSnapshot {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.snapshot
        }

        fn net(&self, _: NetSnapshot) -> Net {
            Net::Fixture(Arc::clone(&self.net))
        }
    }
}
