//! The Store's live provider for Settings (`live@1`, the settings standard's
//! `docs/standard/live-source.md`): `/usr/lib/hyprnux-store-settings/settings-provider`.
//!
//! It is generic: it names no package and no page. Every package the Store
//! can turn on is an *entry*, a JSON file in
//! `/usr/share/hyprnux/store/activation.d/`, and a page that wants one
//! installed uses this provider (`uses: provider:activation@1`) with the
//! entry's id in `with`. Settings starts it as the person, in its sandbox,
//! for one batch: `hello`, then `snapshot`, or `hello`, `invoke`, `snapshot`.
//!
//! - **It starts nothing.** The sandbox has no network, no bus and
//!   `no_new_privs`, and a batch lasts 30 seconds. `install`, `cancel` and
//!   `plan` each write one small file in the activation folder
//!   (`request.json`, `cancel.json`) and answer `ok` at once; the Store's
//!   user service (`hyprnux-store --activation-service`), which a path unit
//!   starts when `request.json` is there, does the work and writes
//!   `state.json`.
//! - **The snapshot** shows that file as keys, six for each entry in the
//!   entries folder (`<id>.phase`, `.busy`, `.cancellable`, `.error`,
//!   `.plan.state`, `.plan.downloadMegabytes`: [`state`]), and names the
//!   activation folder in `watch`, so each change of the file is a new
//!   snapshot. After a clean install it asks Settings, once, to read the
//!   pages again (`reload.pending`, [`folder`]).
//! - **The entry** comes in `with` as `{"entry": "<id>"}`, from the page
//!   of another app that does not control this program: the key is the only
//!   one accepted, and its value must be the grammar of an id and an entry
//!   that exists ([`entry`]).
//! - **Where the folder is** is found in `/proc/self/mountinfo`
//!   ([`mountinfo`]); nothing else of the sandbox says it.
//!
//! Nothing here needs the Store's own crate or Settings: the package works
//! with no Settings installed, and this program is not run without it.

mod entry;
mod folder;
mod mountinfo;
mod places;
mod refusal;
mod state;

#[cfg(test)]
mod conformance_tests;
#[cfg(test)]
mod drift_tests;
#[cfg(test)]
mod page_tests;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::io;
use std::process::ExitCode;

use hyprnux_settings_provider::{
    serve_live, Done, Invoke, LiveCode, LiveError, LiveHandler, Snapshot,
};

use crate::entry::EntryId;
use crate::folder::{CANCEL, RELOAD, REQUEST, STATE, STATE_BYTES_MAX};
use crate::places::{Places, WATCH};
use crate::state::Reading;

/// The actions the page declares in `live.actions`, each with its class.
/// None names an entry: the entry is in `with`. A test keeps this list, the
/// page and [`Op::of`] equal.
#[cfg(test)]
pub const ACTIONS: [(&str, &str); 3] = [
    ("install", "user"),
    ("cancel", "user"),
    ("plan", "readOnly"),
];

/// What a call asks of the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Install,
    Cancel,
    Plan,
}

impl Op {
    fn of(action: &str) -> Option<Self> {
        match action {
            "install" => Some(Self::Install),
            "cancel" => Some(Self::Cancel),
            "plan" => Some(Self::Plan),
            _ => None,
        }
    }

    /// The `op` of the request, the service's own word.
    fn word(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Cancel => "cancel",
            Self::Plan => "plan",
        }
    }
}

/// The provider: where it looks, a parameter so that the tests look in a
/// folder of their own.
struct Provider {
    places: Places,
}

fn unknown(message: &str) -> LiveError {
    LiveError::new(LiveCode::ActionUnknown, message)
}

fn unavailable(message: String) -> LiveError {
    LiveError::new(LiveCode::Unavailable, message)
}

/// The entry a call names: `with` holds the key `entry` and no other, and
/// its value has the grammar of an id.
fn entry_of(with: Option<&BTreeMap<String, String>>) -> Result<EntryId, LiveError> {
    let Some(with) = with else {
        return Err(unknown("the call names no entry: no \"with\""));
    };
    if with.len() != 1 {
        return Err(unknown("\"with\" must hold the key \"entry\" and no other"));
    }
    let Some(text) = with.get("entry") else {
        return Err(unknown("\"with\" holds a key that is not \"entry\""));
    };
    text.parse()
        .map_err(|()| unknown("\"entry\" is not the id of an entry"))
}

impl LiveHandler for Provider {
    fn snapshot(&mut self, _page: &str, _language: &str) -> Result<Snapshot, LiveError> {
        let ids = entry::list(&self.places);
        let folder = self.places.folder();
        let reading = match &folder {
            Ok(Some(folder)) => Reading::of(folder.read(STATE, STATE_BYTES_MAX)),
            // The service has not made its folder yet.
            Ok(None) => Reading::Absent,
            Err(_) => Reading::Unreadable,
        };
        // A snapshot that has an effect: the marker is removed as it is
        // turned into the request, so the next snapshot does not ask again.
        let reload_pages = matches!(&folder, Ok(Some(folder)) if folder.consume(RELOAD));
        Ok(Snapshot {
            values: state::values(&ids, &reading),
            watch: vec![WATCH.to_string()],
            reload_pages,
            ..Snapshot::default()
        })
    }

    fn invoke(&mut self, call: &Invoke) -> Result<Done, LiveError> {
        let Some(op) = Op::of(&call.action) else {
            return Err(unknown("no such action"));
        };
        let id = entry_of(call.with.as_ref())?;
        entry::check(&self.places, &id)
            .map_err(|why| unavailable(format!("the entry is not usable: {why}")))?;
        let folder = match self.places.folder() {
            Ok(Some(folder)) => folder,
            Ok(None) => return Err(unavailable("the activation folder is not there".into())),
            Err(why) => {
                return Err(unavailable(format!(
                    "the activation folder cannot be used: {why}"
                )))
            }
        };
        let reading = Reading::of(folder.read(STATE, STATE_BYTES_MAX));
        let current = reading.state();
        // The service takes one run at a time and drops a request that comes
        // during one: nothing is written for it. A state that cannot be read
        // is no reason to refuse: the service decides.
        let write = match op {
            Op::Install | Op::Plan => !current.is_some_and(state::State::busy),
            Op::Cancel => current.is_some_and(|current| current.cancellable(&id)),
        };
        if write {
            let name = if op == Op::Cancel { CANCEL } else { REQUEST };
            let body = format!(
                "{{\"v\":1,\"op\":\"{}\",\"entry\":\"{}\"}}",
                op.word(),
                id.as_str()
            );
            folder
                .put(name, body.as_bytes())
                .map_err(|why| unavailable(format!("the request was not written: {why}")))?;
        }
        Ok(Done::default())
    }
}

fn main() -> ExitCode {
    let mut provider = Provider {
        places: Places::real(),
    };
    let served = serve_live(
        io::stdin().lock(),
        io::stdout().lock(),
        "hyprnux-store-activation",
        env!("CARGO_PKG_VERSION"),
        &mut provider,
    );
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(fault) => {
            eprintln!("hyprnux-store-settings-provider: {fault}");
            ExitCode::FAILURE
        }
    }
}
