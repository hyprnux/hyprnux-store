//! What the service wrote in `state.json` and what the snapshot shows of it.
//!
//! ```json
//! {"v":1,"seq":17,
//!  "run":{"entry":"demo","phase":"downloading","busy":true,"cancellable":true,"error":null},
//!  "plans":{"demo":{"state":"ready","downloadMegabytes":13}}}
//! ```
//!
//! The file is the person's own and untrusted, so it is read as strictly as
//! the service reads it back (`src/activation/state.rs` of the Store, whose
//! words are copied here on purpose and kept equal by a test): the format is
//! 1, every word is one of the closed lists, every id has the grammar of an
//! entry id. A file that is not one the service wrote is not read at all,
//! never half read.
//!
//! For each entry the snapshot has six keys, the same words as the file:
//!
//! | Key                         | Value                                           |
//! |-----------------------------|-------------------------------------------------|
//! | `<id>.phase`                | the run's phase when the run is this entry's, else `idle` |
//! | `<id>.busy`                 | the run is this entry's and busy                |
//! | `<id>.cancellable`          | busy and cancellable, never `null`              |
//! | `<id>.error`                | the run's error word when the run is this entry's, else `null` |
//! | `<id>.plan.state`           | `loading`, `ready` or `failed`                  |
//! | `<id>.plan.downloadMegabytes` | a whole number of megabytes, or `null`        |
//!
//! When there is nothing to read, the keys are the idle ones and the plan
//! is `loading` when the file is not there (the service has not written
//! it), `failed` when it cannot be read.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::entry::EntryId;
use crate::folder::Taken;

/// The state format (the `v` field).
pub const FORMAT: u64 = 1;

/// The keys of one entry in a snapshot.
pub const KEYS_PER_ENTRY: usize = 6;

/// The most entries a snapshot lists: its 256 keys, six for each.
pub const LISTED_MAX: usize = hyprnux_settings_provider::live::MAX_VALUES / KEYS_PER_ENTRY;

/// A run's phases, in the order of a run.
pub const PHASES: [&str; 11] = [
    "idle",
    "authorizing",
    "syncing",
    "downloading",
    "checking",
    "committing",
    "finishing",
    "activating",
    "done",
    "failed",
    "cancelled",
];

/// The phases from `authorizing` to `activating`: a run is going on.
pub const BUSY_PHASES: [&str; 7] = [
    "authorizing",
    "syncing",
    "downloading",
    "checking",
    "committing",
    "finishing",
    "activating",
];

/// Why a run failed.
pub const FAILURES: [&str; 8] = [
    "denied",
    "offline",
    "refused",
    "updates-pending",
    "store-busy",
    "unsettled",
    "activate-failed",
    "failed",
];

/// Whether a plan is known.
pub const PLAN_STATES: [&str; 3] = ["loading", "ready", "failed"];

/// `text` as the word of `list` it is, if any.
fn word(list: &[&'static str], text: &str) -> Option<&'static str> {
    list.iter().copied().find(|word| *word == text)
}

/// The current or last run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// `None`: a request that was refused, which belongs to no entry.
    pub entry: Option<EntryId>,
    pub phase: &'static str,
    cancellable: bool,
    pub error: Option<&'static str>,
}

impl Run {
    pub fn busy(&self) -> bool {
        BUSY_PHASES.contains(&self.phase)
    }

    /// Only a busy run can be cancelled, whatever the file says.
    pub fn cancellable(&self) -> bool {
        self.busy() && self.cancellable
    }

    fn of(&self, id: &EntryId) -> bool {
        self.entry.as_ref() == Some(id)
    }
}

/// What installing an entry would download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub state: &'static str,
    pub megabytes: Option<u64>,
}

const LOADING: Plan = Plan {
    state: "loading",
    megabytes: None,
};
const FAILED: Plan = Plan {
    state: "failed",
    megabytes: None,
};

/// Everything `state.json` says that a snapshot or a call needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub run: Option<Run>,
    pub plans: BTreeMap<EntryId, Plan>,
}

impl State {
    /// The state in `bytes`; `None` for anything that is not one the
    /// service wrote (other format, unknown word, not JSON).
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let object = value.as_object()?;
        if object.get("v")?.as_u64()? != FORMAT {
            return None;
        }
        object.get("seq")?.as_u64()?;
        let run = match object.get("run") {
            None | Some(Value::Null) => None,
            Some(Value::Object(run)) => Some(parse_run(run)?),
            Some(_) => return None,
        };
        let mut plans: BTreeMap<EntryId, Plan> = BTreeMap::new();
        for (id, plan) in object.get("plans")?.as_object()? {
            plans.insert(id.parse().ok()?, parse_plan(plan.as_object()?)?);
        }
        Some(Self { run, plans })
    }

    /// A run is going on, whichever entry's.
    pub fn busy(&self) -> bool {
        self.run.as_ref().is_some_and(Run::busy)
    }

    /// The run is `id`'s, going on, and can still be stopped.
    pub fn cancellable(&self, id: &EntryId) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| run.of(id) && run.cancellable())
    }
}

fn parse_run(run: &Map<String, Value>) -> Option<Run> {
    let entry = match run.get("entry") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.parse().ok()?),
        Some(_) => return None,
    };
    let error = match run.get("error") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(word(&FAILURES, text)?),
        Some(_) => return None,
    };
    Some(Run {
        entry,
        phase: word(&PHASES, run.get("phase")?.as_str()?)?,
        cancellable: run.get("cancellable")?.as_bool()?,
        error,
    })
}

fn parse_plan(plan: &Map<String, Value>) -> Option<Plan> {
    let megabytes = match plan.get("downloadMegabytes") {
        None | Some(Value::Null) => None,
        Some(number) => Some(number.as_u64()?),
    };
    Some(Plan {
        state: word(&PLAN_STATES, plan.get("state")?.as_str()?)?,
        megabytes,
    })
}

/// What reading the folder came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// There is no file (or no folder) yet.
    Absent,
    /// A file that is not read: a link, too large, not JSON, an unknown word.
    Unreadable,
    State(State),
}

impl Reading {
    pub fn of(taken: Taken) -> Self {
        match taken {
            Taken::Absent => Self::Absent,
            Taken::Refused(_) => Self::Unreadable,
            Taken::Bytes(bytes) => match State::parse(&bytes) {
                Some(state) => Self::State(state),
                None => Self::Unreadable,
            },
        }
    }

    pub fn state(&self) -> Option<&State> {
        match self {
            Self::State(state) => Some(state),
            _ => None,
        }
    }
}

/// The snapshot's keys for `ids`.
pub fn values(ids: &[EntryId], reading: &Reading) -> BTreeMap<String, Value> {
    let mut values = BTreeMap::new();
    for id in ids {
        let name = id.as_str();
        let run = reading
            .state()
            .and_then(|state| state.run.as_ref())
            .filter(|run| run.of(id));
        let plan = match reading {
            Reading::Absent => LOADING,
            Reading::Unreadable => FAILED,
            Reading::State(state) => state.plans.get(id).copied().unwrap_or(LOADING),
        };
        values.insert(
            format!("{name}.phase"),
            json!(run.map_or("idle", |run| run.phase)),
        );
        values.insert(format!("{name}.busy"), json!(run.is_some_and(Run::busy)));
        values.insert(
            format!("{name}.cancellable"),
            json!(run.is_some_and(Run::cancellable)),
        );
        values.insert(
            format!("{name}.error"),
            run.and_then(|run| run.error)
                .map_or(Value::Null, Value::from),
        );
        values.insert(format!("{name}.plan.state"), json!(plan.state));
        values.insert(
            format!("{name}.plan.downloadMegabytes"),
            plan.megabytes.map_or(Value::Null, Value::from),
        );
    }
    values
}

#[cfg(test)]
mod tests;
