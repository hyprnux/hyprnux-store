//! The service's `state.json`: what the page of an entry shows. One object,
//! compact, its keys in a fixed order, written whole each time (a temporary
//! file renamed over it, so a reader never sees half of it):
//!
//! ```json
//! {"v":1,"seq":17,
//!  "run":{"entry":"demo","phase":"downloading","busy":true,"cancellable":true,"error":null},
//!  "plans":{"demo":{"state":"ready","downloadMegabytes":13}}}
//! ```
//!
//! `run` is `null` before the first run, then the current or last one. Its
//! `entry` is `null` for a request that was refused: it belongs to no entry.
//! A plan's size is `ceil(bytes / 10^6)`, never the bytes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::entries::EntryId;

/// The state format (the `v` field).
pub const FORMAT: u64 = 1;

/// The biggest `state.json` read back.
pub const STATE_BYTES_MAX: u64 = 64 * 1024;

/// Where a run is. The words are the ones a page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Authorizing,
    Syncing,
    Downloading,
    Checking,
    Committing,
    Finishing,
    Activating,
    Done,
    Failed,
    Cancelled,
}

impl Phase {
    pub const ALL: [Phase; 11] = [
        Self::Idle,
        Self::Authorizing,
        Self::Syncing,
        Self::Downloading,
        Self::Checking,
        Self::Committing,
        Self::Finishing,
        Self::Activating,
        Self::Done,
        Self::Failed,
        Self::Cancelled,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Authorizing => "authorizing",
            Self::Syncing => "syncing",
            Self::Downloading => "downloading",
            Self::Checking => "checking",
            Self::Committing => "committing",
            Self::Finishing => "finishing",
            Self::Activating => "activating",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|phase| phase.word() == word)
    }

    /// From `authorizing` to `activating`: a run is going on.
    pub fn busy(self) -> bool {
        matches!(
            self,
            Self::Authorizing
                | Self::Syncing
                | Self::Downloading
                | Self::Checking
                | Self::Committing
                | Self::Finishing
                | Self::Activating
        )
    }
}

/// Why a run failed. The words are the ones a page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The password was not given, or not accepted.
    Denied,
    Offline,
    /// The Store's rule does not allow this install.
    Refused,
    UpdatesPending,
    /// Another Store transaction, or pacman's own lock, was in the way.
    StoreBusy,
    /// The install did not finish cleanly.
    Unsettled,
    /// Installed, but the key, the reload or the start failed.
    ActivateFailed,
    Failed,
}

impl Failure {
    pub const ALL: [Failure; 8] = [
        Self::Denied,
        Self::Offline,
        Self::Refused,
        Self::UpdatesPending,
        Self::StoreBusy,
        Self::Unsettled,
        Self::ActivateFailed,
        Self::Failed,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Self::Denied => "denied",
            Self::Offline => "offline",
            Self::Refused => "refused",
            Self::UpdatesPending => "updates-pending",
            Self::StoreBusy => "store-busy",
            Self::Unsettled => "unsettled",
            Self::ActivateFailed => "activate-failed",
            Self::Failed => "failed",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|failure| failure.word() == word)
    }
}

/// The current or last run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// `None`: a request that was refused.
    pub entry: Option<EntryId>,
    pub phase: Phase,
    /// Only ever true while the run is busy.
    pub cancellable: bool,
    pub error: Option<Failure>,
}

impl Run {
    pub fn started(entry: EntryId) -> Self {
        Self {
            entry: Some(entry),
            phase: Phase::Authorizing,
            cancellable: false,
            error: None,
        }
    }

    pub fn failed(entry: Option<EntryId>, error: Failure) -> Self {
        Self {
            entry,
            phase: Phase::Failed,
            cancellable: false,
            error: Some(error),
        }
    }

    pub fn busy(&self) -> bool {
        self.phase.busy()
    }
}

/// Whether the plan of an entry is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanState {
    Loading,
    Ready,
    Failed,
}

impl PlanState {
    fn word(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }

    fn from_word(word: &str) -> Option<Self> {
        [Self::Loading, Self::Ready, Self::Failed]
            .into_iter()
            .find(|state| state.word() == word)
    }
}

/// What installing an entry would download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub state: PlanState,
    /// `ceil(bytes / 10^6)`; `None` when it is not known.
    pub download_megabytes: Option<u64>,
}

impl Plan {
    pub const LOADING: Plan = Plan {
        state: PlanState::Loading,
        download_megabytes: None,
    };
    pub const FAILED: Plan = Plan {
        state: PlanState::Failed,
        download_megabytes: None,
    };

    pub fn ready(download_megabytes: Option<u64>) -> Self {
        Self {
            state: PlanState::Ready,
            download_megabytes,
        }
    }
}

/// Everything `state.json` says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    /// Counts the writes: 1 more at each one.
    pub seq: u64,
    pub run: Option<Run>,
    pub plans: BTreeMap<EntryId, Plan>,
}

#[derive(Serialize)]
struct WireState<'a> {
    v: u64,
    seq: u64,
    run: Option<WireRun<'a>>,
    plans: BTreeMap<&'a str, WirePlan>,
}

#[derive(Serialize)]
struct WireRun<'a> {
    entry: Option<&'a str>,
    phase: &'static str,
    busy: bool,
    cancellable: bool,
    error: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WirePlan {
    state: &'static str,
    download_megabytes: Option<u64>,
}

/// What is read back: the service's own file, but any file could be there.
#[derive(Deserialize)]
struct ReadState {
    v: u64,
    seq: u64,
    run: Option<ReadRun>,
    plans: BTreeMap<String, ReadPlan>,
}

#[derive(Deserialize)]
struct ReadRun {
    entry: Option<String>,
    phase: String,
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadPlan {
    state: String,
    download_megabytes: Option<u64>,
}

impl State {
    /// `state.json` as it is written: the next `seq` is the caller's.
    pub fn render(&self) -> Vec<u8> {
        let run = self.run.as_ref().map(|run| WireRun {
            entry: run.entry.as_ref().map(EntryId::as_str),
            phase: run.phase.word(),
            busy: run.busy(),
            cancellable: run.busy() && run.cancellable,
            error: run.error.map(Failure::word),
        });
        let plans = self
            .plans
            .iter()
            .map(|(id, plan)| {
                (
                    id.as_str(),
                    WirePlan {
                        state: plan.state.word(),
                        download_megabytes: plan.download_megabytes,
                    },
                )
            })
            .collect();
        serde_json::to_vec(&WireState {
            v: FORMAT,
            seq: self.seq,
            run,
            plans,
        })
        .expect("a state always serializes")
    }

    /// The state in `bytes`; `None` for anything that is not one this
    /// service wrote (other format, unknown word, not JSON).
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let read: ReadState = serde_json::from_slice(bytes).ok()?;
        if read.v != FORMAT {
            return None;
        }
        let run = match read.run {
            None => None,
            Some(run) => Some(Run {
                entry: match run.entry {
                    None => None,
                    Some(entry) => Some(entry.parse().ok()?),
                },
                phase: Phase::from_word(&run.phase)?,
                cancellable: false,
                error: match run.error {
                    None => None,
                    Some(word) => Some(Failure::from_word(&word)?),
                },
            }),
        };
        let mut plans = BTreeMap::new();
        for (id, plan) in read.plans {
            plans.insert(
                id.parse().ok()?,
                Plan {
                    state: PlanState::from_word(&plan.state)?,
                    download_megabytes: plan.download_megabytes,
                },
            );
        }
        Some(Self {
            seq: read.seq,
            run,
            plans,
        })
    }

    /// A run that was busy when its process died is over: it did not
    /// finish, and nobody knows how far it went (`unsettled`). `true` when
    /// it changed the state.
    pub fn settle(&mut self) -> bool {
        match &mut self.run {
            Some(run) if run.busy() => {
                run.phase = Phase::Failed;
                run.cancellable = false;
                run.error = Some(Failure::Unsettled);
                true
            }
            _ => false,
        }
    }

    /// One plan per entry in `ids`: the missing ones are `loading`, the ones
    /// of entries that are gone are dropped. `true` when it changed the
    /// state.
    pub fn align<'a>(&mut self, ids: impl IntoIterator<Item = &'a EntryId>) -> bool {
        let ids: Vec<&EntryId> = ids.into_iter().collect();
        let before = self.plans.len();
        self.plans.retain(|id, _| ids.contains(&id));
        let mut changed = self.plans.len() != before;
        for id in ids {
            if !self.plans.contains_key(id) {
                self.plans.insert(id.clone(), Plan::LOADING);
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests;
