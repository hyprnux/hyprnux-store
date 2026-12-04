//! `--install-headless` and `--plan`: the window-less install of one listed
//! package, as Settings runs it (`docs/headless-install.md`).

pub mod control;
pub mod line;
pub mod list;
pub mod rule;
pub mod run;

/// The refresh and the plan together, before any prompt (§4, §9).
pub const PLAN_CAP: std::time::Duration = std::time::Duration::from_secs(90);

#[cfg(all(test, debug_assertions))]
mod run_tests;
#[cfg(test)]
mod tests;
