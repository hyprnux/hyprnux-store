//! The network signs of an offline build (`docs/privileged-helper.md`
//! section 9.5, "When a build fails offline").
//!
//! An unticked `Build(n)` runs with `lo` alone. A recipe that reaches for
//! the network there (cargo, npm, go, a `curl` in `prepare()`) fails, and
//! its output says why in a few known words ([`SIGNS`]). [`Watched`] reads
//! each line the step relays, as relayed, and [`Signs`] keeps the first
//! [`LINES_MAX`] that carry one, each cut to [`LINE_MAX`] bytes. When the
//! step then fails as any failed step does (`build_failed`,
//! `step_failed`), [`Signs::judge`] makes it `build_failed`,
//! `network_suspected`, with those lines as the detail's text; the step
//! and the node stay. Any other end is left as it is: a timeout, the
//! stage program's own refusal, a cancel, an export that went wrong.
//!
//! Text only, bounded, and only ever the reason word and the lines the
//! app was already shown: it changes nothing of what the build does.

use super::runner::StepIo;
use super::Stop;
use crate::helper::aur::protocol::{
    AurReason, AurRefusalCode, BuildStep, DetailText, DETAIL_TEXT_MAX,
};
use crate::helper::protocol::RelayedLine;
use std::os::fd::BorrowedFd;

/// The signs, matched without regard to ASCII case anywhere in a line.
pub const SIGNS: [&str; 5] = [
    "could not resolve host",
    "temporary failure in name resolution",
    "network is unreachable",
    "getaddrinfo",
    "dial tcp",
];

/// The most lines kept.
pub const LINES_MAX: usize = 4;

/// The most bytes kept of one line.
pub const LINE_MAX: usize = 512;

/// Between two kept lines in the detail's text.
const JOIN: &str = " | ";

/// Whether `text` carries a sign.
pub fn is_sign(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    SIGNS.iter().any(|sign| lower.contains(sign))
}

/// `text` cut to [`LINE_MAX`] bytes on a character boundary, each control
/// character (a tab) a space, trimmed.
fn clean(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if out.len() + c.len_utf8() > LINE_MAX {
            break;
        }
        out.push(if c.is_control() { ' ' } else { c });
    }
    out.trim().to_string()
}

/// The lines with a sign one step relayed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Signs {
    lines: Vec<String>,
}

impl Signs {
    /// Looks at one relayed line.
    pub fn see(&mut self, text: &str) {
        if self.lines.len() < LINES_MAX && is_sign(text) {
            self.lines.push(clean(text));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// The kept lines, joined, as a detail's text.
    pub fn text(&self) -> Option<DetailText> {
        let text = self.lines.join(JOIN);
        debug_assert!(text.len() <= DETAIL_TEXT_MAX);
        DetailText::new(&text).ok()
    }

    /// An offline `Build` step's end: a failed step whose output had a
    /// sign is `network_suspected`; anything else is `ended` as it is.
    pub fn judge<T>(&self, ended: Result<T, Stop>) -> Result<T, Stop> {
        match ended {
            Err(Stop::Refused(mut refusal))
                if !self.is_empty()
                    && refusal.code == AurRefusalCode::BuildFailed
                    && refusal.detail.reason == Some(AurReason::StepFailed)
                    && refusal.detail.step == Some(BuildStep::Build) =>
            {
                refusal.detail.reason = Some(AurReason::NetworkSuspected);
                refusal.detail.text = self.text();
                Err(Stop::Refused(refusal))
            }
            other => other,
        }
    }
}

/// A step's [`StepIo`] whose relayed lines [`Signs`] also reads.
pub struct Watched<'a> {
    pub io: &'a mut dyn StepIo,
    pub signs: &'a mut Signs,
}

impl StepIo for Watched<'_> {
    fn watched(&self) -> [BorrowedFd<'_>; 2] {
        self.io.watched()
    }

    fn cancelled(&mut self) -> Result<(), Stop> {
        self.io.cancelled()
    }

    fn relay(&mut self, line: RelayedLine) -> Result<(), Stop> {
        self.signs.see(&line.text);
        self.io.relay(line)
    }
}

#[cfg(test)]
#[path = "netsign/tests.rs"]
mod tests;
