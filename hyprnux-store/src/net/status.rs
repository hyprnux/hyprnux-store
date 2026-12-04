//! What the store knows of the network: NetworkManager's connectivity and
//! metered state (followed by `bus/nm.rs`, no timer), and whether the last
//! attempt found the server unreachable.
//!
//! Only two states stop a request before any socket: connectivity `None`
//! ("You're offline.") and `Portal` ("Sign in to the network first.").
//! "Unreachable" is for display only and never stops a request: a click
//! on an action or on Retry always tries. Without NetworkManager the state
//! is `Unknown` and every request is tried.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use super::error::FetchError;

/// NetworkManager's `Connectivity` (NMConnectivityState).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connectivity {
    Unknown,
    None,
    Portal,
    Limited,
    Full,
}

/// NetworkManager's `Metered` (NMMetered, its guesses folded in).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metered {
    Unknown,
    Yes,
    No,
}

impl Connectivity {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::None => 1,
            Self::Portal => 2,
            Self::Limited => 3,
            Self::Full => 4,
        }
    }

    const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::None,
            2 => Self::Portal,
            3 => Self::Limited,
            4 => Self::Full,
            _ => Self::Unknown,
        }
    }
}

impl Metered {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Yes => 1,
            Self::No => 2,
        }
    }

    const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Yes,
            2 => Self::No,
            _ => Self::Unknown,
        }
    }
}

/// One reading, for the UI and the update check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetSnapshot {
    pub connectivity: Connectivity,
    pub metered: Metered,
    /// The last attempt could not reach its server (display only).
    pub unreachable: bool,
}

impl NetSnapshot {
    /// Whether the UI says "You're offline.": NetworkManager says so, or
    /// the last attempt reached nothing. Display only.
    // Kept for its specified caller (architecture §5): the offline and error texts.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn shows_offline(&self) -> bool {
        self.connectivity == Connectivity::None || self.unreachable
    }
}

/// Shared, lock-free.
#[derive(Debug)]
pub struct NetStatus {
    connectivity: AtomicU8,
    metered: AtomicU8,
    unreachable: AtomicBool,
}

impl Default for NetStatus {
    fn default() -> Self {
        Self::new()
    }
}

impl NetStatus {
    /// Everything unknown: every request is tried.
    pub fn new() -> Self {
        Self {
            connectivity: AtomicU8::new(Connectivity::Unknown.to_u8()),
            metered: AtomicU8::new(Metered::Unknown.to_u8()),
            unreachable: AtomicBool::new(false),
        }
    }

    pub fn snapshot(&self) -> NetSnapshot {
        NetSnapshot {
            connectivity: Connectivity::from_u8(self.connectivity.load(Ordering::Acquire)),
            metered: Metered::from_u8(self.metered.load(Ordering::Acquire)),
            unreachable: self.unreachable.load(Ordering::Acquire),
        }
    }

    /// A NetworkManager change; it also clears "unreachable" (the network
    /// is not the one that failed any more). `true` when it changed.
    pub fn set_connectivity(&self, value: Connectivity) -> bool {
        let before = self.connectivity.swap(value.to_u8(), Ordering::AcqRel);
        let changed = before != value.to_u8();
        if changed {
            self.unreachable.store(false, Ordering::Release);
        }
        changed
    }

    pub fn set_metered(&self, value: Metered) -> bool {
        self.metered.swap(value.to_u8(), Ordering::AcqRel) != value.to_u8()
    }

    /// The only check before a socket: NetworkManager's offline and portal
    /// states. "Unreachable" is never read here.
    pub(crate) fn gate(&self) -> Result<(), FetchError> {
        match self.snapshot().connectivity {
            Connectivity::None => Err(FetchError::Offline),
            Connectivity::Portal => Err(FetchError::CaptivePortal),
            Connectivity::Unknown | Connectivity::Limited | Connectivity::Full => Ok(()),
        }
    }

    /// After an attempt: a reachability failure sets "unreachable", a
    /// success clears it, anything else leaves it.
    pub(crate) fn record<T>(&self, result: &Result<T, FetchError>) {
        match result {
            Ok(_) => self.unreachable.store(false, Ordering::Release),
            Err(error) if error.is_unreachable() => self.unreachable.store(true, Ordering::Release),
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_lets_every_request_through() {
        let status = NetStatus::new();
        assert_eq!(status.gate(), Ok(()));
        assert!(!status.snapshot().shows_offline());
    }

    #[test]
    fn only_none_and_portal_stop_a_request() {
        let status = NetStatus::new();
        for (state, expected) in [
            (Connectivity::None, Err(FetchError::Offline)),
            (Connectivity::Portal, Err(FetchError::CaptivePortal)),
            (Connectivity::Limited, Ok(())),
            (Connectivity::Full, Ok(())),
            (Connectivity::Unknown, Ok(())),
        ] {
            status.set_connectivity(state);
            assert_eq!(status.gate(), expected, "{state:?}");
            assert_eq!(status.snapshot().connectivity, state);
        }
    }

    #[test]
    fn unreachable_is_display_only() {
        let status = NetStatus::new();
        status.record::<()>(&Err(FetchError::Connect));
        let snapshot = status.snapshot();
        assert!(snapshot.unreachable && snapshot.shows_offline());
        // It never stops the next attempt.
        assert_eq!(status.gate(), Ok(()));
        // Other failures leave it; a success clears it.
        status.record::<()>(&Err(FetchError::Status(404)));
        assert!(status.snapshot().unreachable);
        status.record(&Ok(()));
        assert!(!status.snapshot().unreachable);
    }

    #[test]
    fn a_network_change_clears_unreachable() {
        let status = NetStatus::new();
        status.set_connectivity(Connectivity::Full);
        status.record::<()>(&Err(FetchError::Dns));
        assert!(!status.set_connectivity(Connectivity::Full));
        assert!(status.snapshot().unreachable);
        assert!(status.set_connectivity(Connectivity::Limited));
        assert!(!status.snapshot().unreachable);
    }

    #[test]
    fn metered_round_trips() {
        let status = NetStatus::new();
        assert!(status.set_metered(Metered::Yes));
        assert!(!status.set_metered(Metered::Yes));
        assert_eq!(status.snapshot().metered, Metered::Yes);
        status.set_metered(Metered::No);
        assert_eq!(status.snapshot().metered, Metered::No);
    }
}
