//! What the Store turns on once it has installed a package. The packages
//! that can be activated are not named in the code: each ships one entry
//! under `/usr/share/hyprnux/store/activation.d/`, which [`entries`] reads
//! and checks. See `docs/headless-install.md`, section 11, and
//! `docs/activation-service.md` for the service that does the activating.
//!
//! - [`entries`]: which packages, read from the system's folder.
//! - [`folder`], [`request`], [`state`]: the file protocol with the page of
//!   an entry (`request.json`, `cancel.json`, `state.json`).
//! - [`feed`], [`plan`]: the headless stream and plan read into that state.
//! - [`steps`]: the key written and the user's unit started.
//! - [`service`]: the cycle that ties them together.

pub mod entries;
pub mod feed;
pub mod folder;
pub mod plan;
pub mod request;
pub mod service;
pub mod state;
pub mod steps;

#[cfg(test)]
mod testing;
#[cfg(test)]
mod units_tests;
