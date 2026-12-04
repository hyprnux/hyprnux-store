//! `--apply-schedule`: the settings read again, the timer's drop-in put in
//! place from their typed values ([`UserUnitDir::apply`]), and systemd told
//! when it changed ([`reload_timer`]). Started by
//! `hyprnux-store-schedule.path` each time `store.json` or a lock file
//! changes, and once per session; each run reads the settings afresh, so
//! nothing it wrote before is trusted, and again after applying them, so a
//! save that lands during the run is applied too ([`MAX_PASSES`]). Never as
//! root.
//!
//! The report is a JSON object of fixed words, the calendar made from the
//! typed values, and the names of the schedule keys whose value was not one
//! they take (each then used its default).

use serde::Serialize;

use super::systemd::{reload_timer, Reloaded};
use super::unit_dir::{Applied, UnitDirError, UserUnitDir};
use crate::bus::Bus;
use crate::config::ConfigSource;

/// The keys the schedule is made of: one of them in `bad_values` is named
/// in the report.
const SCHEDULE_KEYS: [&str; 4] = [
    "updates.frequency",
    "updates.monthDay",
    "updates.time",
    "updates.weekday",
];

/// `--apply-schedule` refuses root: the drop-in is the user's, under the
/// user's config folder.
pub fn refuse_root(euid: u32) -> Result<(), &'static str> {
    if euid == 0 {
        Err("--apply-schedule runs as the user whose timer it sets, never as root")
    } else {
        Ok(())
    }
}

/// What a run did, printed as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub calendar: String,
    /// [`Applied::word`](super::unit_dir::Applied::word).
    pub dropin: &'static str,
    /// [`Reloaded::word`], or `not-needed` when nothing changed.
    pub systemd: &'static str,
    /// Schedule keys whose value was refused, so their default applied.
    pub bad_keys: Vec<&'static str>,
    #[serde(skip)]
    reloaded: Option<Reloaded>,
}

/// Passes one run makes at most. systemd merges a start of
/// `hyprnux-store-schedule.service` asked while it runs into the running
/// one, so a save that lands during a pass starts nothing new: each pass
/// reads the settings again once it is done, and another pass applies them
/// when the schedule they make changed. A file that keeps changing ends the
/// run after the last pass (its next change starts the service again).
const MAX_PASSES: usize = 3;

/// One run: the settings from `config`, the drop-in under `units`, systemd
/// on `bus`, in [`MAX_PASSES`] passes at most. An error leaves systemd
/// untouched by that pass.
pub fn run(config: &ConfigSource, units: &UserUnitDir, bus: &Bus) -> Result<Report, UnitDirError> {
    run_passes(config, units, bus, |_| {})
}

/// [`run`], with `after_pass` called with each pass's number once the pass
/// told systemd, before the settings are read again: a test saves the
/// settings there, as a save that lands during a run.
fn run_passes(
    config: &ConfigSource,
    units: &UserUnitDir,
    bus: &Bus,
    mut after_pass: impl FnMut(usize),
) -> Result<Report, UnitDirError> {
    let mut loaded = config.load();
    let mut dropin: Option<Applied> = None;
    let mut reloaded = None;
    let mut pass = 1;
    loop {
        let schedule = loaded.config.updates.schedule();
        let bad_keys: Vec<&'static str> = loaded
            .problems
            .bad_values
            .iter()
            .copied()
            .filter(|key| SCHEDULE_KEYS.contains(key))
            .collect();
        let applied = units.apply(&schedule)?;
        if applied.changed() {
            reloaded = Some(reload_timer(bus));
        }
        // A pass that wrote is reported over a later one that had nothing
        // to write.
        if !dropin.is_some_and(Applied::changed) || applied.changed() {
            dropin = Some(applied);
        }
        after_pass(pass);
        let settled = pass == MAX_PASSES || {
            loaded = config.load();
            loaded.config.updates.schedule() == schedule
        };
        if settled {
            return Ok(Report {
                calendar: schedule.on_calendar(),
                dropin: dropin.map_or("unchanged", Applied::word),
                systemd: reloaded.map_or("not-needed", Reloaded::word),
                bad_keys,
                reloaded,
            });
        }
        pass += 1;
    }
}

impl Report {
    /// The report as printed: pretty JSON and a newline.
    pub fn render(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        text
    }

    /// Whether systemd was asked and did not answer.
    pub fn failed(&self) -> bool {
        matches!(self.reloaded, Some(Reloaded::Failed(_)))
    }
}

#[cfg(test)]
mod tests;
