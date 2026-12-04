//! The thread that keeps the sources in step with the settings: it starts
//! the settings' watch, detects once, and detects again on each new
//! settings, handing every result to the app. It waits on the settings'
//! watch (inotify), never on a timer.

use std::io;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use super::{Probe, Sources, System};
use crate::backend::registry::RegistryError;
use crate::config::watch::{ConfigCell, ConfigWatcher};
use crate::config::EffectiveConfig;

/// The settings as of a detection, and what was detected for them.
#[derive(Debug, Clone)]
pub struct SourcesUpdate {
    pub config: Arc<EffectiveConfig>,
    /// Whether the settings are followed. `false` on the last update: the
    /// one read at startup when their watch could not be made, or the last
    /// detection sent again once the watch stopped (no update follows it).
    pub config_followed: bool,
    /// A registry that cannot be built (a source detected twice) is kept as
    /// the reason, for Advanced.
    pub sources: Result<Sources, RegistryError>,
}

/// Starts the thread. It sends a first update, then one per change of the
/// settings, and ends when `send` returns `false` (no one listens any more)
/// or the settings are no longer followed.
pub fn follow(
    system: System,
    send: impl Fn(SourcesUpdate) -> bool + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("hyprnux-store-sources".to_string())
        .spawn(move || run(system, &send))
}

fn run(system: System, send: &dyn Fn(SourcesUpdate) -> bool) {
    let watcher = match ConfigWatcher::spawn(system.config.clone()) {
        Ok(watcher) => watcher,
        Err(why) => {
            eprintln!("hyprnux-store: the store's settings cannot be followed for changes ({why}); the ones read now are kept");
            let config = Arc::new(system.config.load());
            let sources = Sources::detect(&system.probe, &config, None);
            send(SourcesUpdate {
                config,
                config_followed: false,
                sources,
            });
            return;
        }
    };
    follow_cell(&system.probe, &watcher.cell(), send);
    // Dropping the watcher stops its thread.
    drop(watcher);
}

/// Detects for each config `cell` publishes, until no one listens or the
/// cell has no more to publish. Then the last detection is sent once more
/// with `config_followed: false` (not detected again: the settings did not
/// change), so the app does not keep believing they are followed.
pub(super) fn follow_cell(probe: &Probe, cell: &ConfigCell, send: &dyn Fn(SourcesUpdate) -> bool) {
    let mut seen = cell.generation();
    let mut previous: Option<Sources> = None;
    loop {
        let config = cell.current();
        let sources = Sources::detect(probe, &config, previous.as_ref());
        if let Ok(sources) = &sources {
            previous = Some(sources.clone());
        }
        let update = SourcesUpdate {
            config,
            config_followed: cell.is_following(),
            sources,
        };
        let last = update.clone();
        if !send(update) {
            return;
        }
        match cell.wait_beyond(seen) {
            Some(generation) => seen = generation,
            None => {
                if last.config_followed {
                    send(SourcesUpdate {
                        config_followed: false,
                        ..last
                    });
                }
                return;
            }
        }
    }
}
