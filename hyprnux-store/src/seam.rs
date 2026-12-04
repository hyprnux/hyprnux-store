//! The two rules for a seam's real side. No flag overrides either.
//!
//! - [`app_real_decision`]: the app's own work, which the latest build run
//!   from the checkout needs to be the package (`Net::real`,
//!   `StateDir::real`, `CacheDir::real`): a test that asks for it panics,
//!   every other build, debug or release, gets the real one.
//! - [`real_decision`]: what stays off in a debug build: the session bus
//!   (`Bus::session`: a dev run never takes the session's single instance,
//!   nor forwards its launch to the installed store), the timer's units
//!   folder and the automatic updates' runs (the installed schedule's), and
//!   the root helper's and the AUR checker's runners (a debug one runs only
//!   under the tests' stand-in). A test panics, a debug build gets the
//!   refusing side, and only a release build gets the real one.

/// What a seam's `real()` gives in a build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealDecision {
    Panic,
    Refuse,
    Real,
}

/// The decision for the seams that stay off in a debug build: `test` is
/// `cfg!(test)`, `debug` is `cfg!(debug_assertions)`.
pub const fn real_decision(test: bool, debug: bool) -> RealDecision {
    if test {
        RealDecision::Panic
    } else if debug {
        RealDecision::Refuse
    } else {
        RealDecision::Real
    }
}

/// The decision for the app's own seams: `test` is `cfg!(test)`.
pub const fn app_real_decision(test: bool) -> RealDecision {
    if test {
        RealDecision::Panic
    } else {
        RealDecision::Real
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_release_build_gets_the_real_side() {
        assert_eq!(real_decision(true, true), RealDecision::Panic);
        assert_eq!(real_decision(true, false), RealDecision::Panic);
        assert_eq!(real_decision(false, true), RealDecision::Refuse);
        assert_eq!(real_decision(false, false), RealDecision::Real);
    }

    /// The app's own seams are the package's in a debug build too; only a
    /// test is kept from them. Fails while a debug build refuses them.
    #[test]
    fn the_app_s_own_seams_are_real_outside_a_test() {
        assert_eq!(app_real_decision(true), RealDecision::Panic);
        assert_eq!(app_real_decision(false), RealDecision::Real);
    }
}
