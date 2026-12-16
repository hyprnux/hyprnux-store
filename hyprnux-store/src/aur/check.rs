//! The window's own run of the archive's check: when the AUR's apps turn on
//! to be shown (`sources.aur.browse` or `sources.aur.enabled`), and at
//! startup when they are shown and no archive is kept
//! ([`wanted`]), the window runs the update check's AUR stage
//! (`sources::updates::aur_archive_stage`: the same proof read again at
//! send time, the same NetworkManager route, the same one conditional GET,
//! the same cache) on a thread of its own, in its own process: no process,
//! no unit, no other request. The archive it keeps reaches the catalog
//! through the builder's inotify watch on the archive's name, as the
//! timer's does.
//!
//! One at a time: the window starts none while its own runs, and the
//! fetch's lock on `aur/` makes one that meets the timer's wait for it,
//! then find the archive it kept recent.
//!
//! [`Shown`] is what the window says meanwhile where the AUR's apps would
//! be: loading, or a calm line with « Réessayer » when the check failed.

#[cfg(feature = "net")]
use futures_channel::oneshot;

#[cfg(feature = "net")]
use super::fetch::Outcome;
#[cfg(feature = "net")]
use crate::net::consent::AurBrowse;

/// How a check ended, for the window. Without the `net` feature no check
/// runs, and none ends.
#[cfg_attr(not(feature = "net"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// An archive is kept (new, confirmed or recent): the catalog reads it.
    Kept,
    /// The setting went off meanwhile: nothing was fetched.
    Off,
    /// The check may not use the network: offline, a captive portal, or a
    /// metered link while `updates.onMetered` is off.
    Offline,
    /// It failed: the fetch's fixed word (`status`, `too-large`, `cache`,
    /// `refuse`...).
    Failed(&'static str),
}

#[cfg(feature = "net")]
impl End {
    pub fn of(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Recent | Outcome::Replaced | Outcome::NotModified => Self::Kept,
            Outcome::Off => Self::Off,
            Outcome::NoNetwork => Self::Offline,
            Outcome::Refuse => Self::Failed(outcome.word()),
            Outcome::Failed(_) => Self::Failed(outcome.cause().unwrap_or("failed")),
        }
    }
}

/// What the window shows where the AUR's apps would be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shown {
    /// Nothing: the apps are there, or the setting is off.
    #[default]
    Quiet,
    /// A check runs, or the archive it kept is not in the catalog yet.
    Loading,
    /// The last check failed: a calm line and « Réessayer », and in
    /// Advanced the fixed word of why (`offline` for [`End::Offline`]).
    Failed { offline: bool, cause: &'static str },
}

/// Whether the window starts a check after a detection: never with the
/// setting off or while one runs; when `before` (the setting at the last
/// detection) was off, always; at the first detection (`before` is
/// `None`), only when no archive is kept (`kept`, asked only then).
pub fn wanted(
    before: Option<bool>,
    browse: bool,
    running: bool,
    kept: impl FnOnce() -> bool,
) -> bool {
    if !browse || running {
        return false;
    }
    match before {
        None => !kept(),
        Some(was) => !was,
    }
}

/// What [`Shown`] becomes when a check ends: `listed` is whether the
/// catalog on screen holds the AUR's apps already, which then stay as
/// they are, whatever the end.
pub fn after(end: End, listed: bool) -> Shown {
    if listed {
        return Shown::Quiet;
    }
    match end {
        End::Kept => Shown::Loading,
        End::Off => Shown::Quiet,
        End::Offline => Shown::Failed {
            offline: true,
            cause: "offline",
        },
        End::Failed(cause) => Shown::Failed {
            offline: false,
            cause,
        },
    }
}

/// Who runs a check for the window: the real one, or a test's.
#[cfg(feature = "net")]
pub trait Checker: Send + Sync {
    /// Starts one check under the proof `browse`; the receiver gets its
    /// end (cancelled: the check could not start).
    fn start(&self, browse: AurBrowse, on_metered: bool) -> oneshot::Receiver<End>;
}

/// The real one: the update check's AUR stage, on a thread, over the
/// user's cache and the system's network seam (which a test turns into a
/// panic).
#[cfg(feature = "net")]
pub struct SystemChecker;

#[cfg(feature = "net")]
impl Checker for SystemChecker {
    fn start(&self, browse: AurBrowse, on_metered: bool) -> oneshot::Receiver<End> {
        use crate::sources::updates::{aur_archive_stage, unix_now, Network, SystemNetwork};
        let (send, receive) = oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("hyprnux-store-aur-check".to_string())
            .spawn(move || {
                let network = SystemNetwork;
                let (outcome, _) = aur_archive_stage(
                    &crate::cache_dir::CacheDir::real(),
                    Some(&browse),
                    on_metered,
                    &network,
                    || network.read(),
                    unix_now,
                );
                let _ = send.send(End::of(outcome));
            });
        if let Err(why) = spawned {
            eprintln!("hyprnux-store: the AUR archive cannot be checked: {why}");
        }
        receive
    }
}

/// A checker for tests: each start is counted and answered as the test
/// says; [`FakeChecker::refusing`] refuses (`refuse`), never the real
/// check.
#[cfg(all(test, feature = "net"))]
pub struct FakeChecker {
    mode: FakeMode,
    count: std::sync::atomic::AtomicUsize,
    held: std::sync::Mutex<Vec<oneshot::Sender<End>>>,
}

#[cfg(all(test, feature = "net"))]
enum FakeMode {
    Refuse,
    Answer(Box<dyn Fn() -> End + Send + Sync>),
    Hold,
}

#[cfg(all(test, feature = "net"))]
impl FakeChecker {
    fn with(mode: FakeMode) -> Self {
        Self {
            mode,
            count: std::sync::atomic::AtomicUsize::new(0),
            held: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Each start ends at once as refused.
    pub fn refusing() -> Self {
        Self::with(FakeMode::Refuse)
    }

    /// Each start ends at once with `answer()` (which may keep an archive
    /// in a sandbox first).
    pub fn answering(answer: impl Fn() -> End + Send + Sync + 'static) -> Self {
        Self::with(FakeMode::Answer(Box::new(answer)))
    }

    /// Each start waits for [`finish`](Self::finish).
    pub fn holding() -> Self {
        Self::with(FakeMode::Hold)
    }

    /// How many checks were started.
    pub fn count(&self) -> usize {
        self.count.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Ends the oldest held check with `end` (nobody may listen: a test
    /// that sends the end itself drops the window's task).
    pub fn finish(&self, end: End) {
        let sender = self.held.lock().unwrap().remove(0);
        let _ = sender.send(end);
    }
}

#[cfg(all(test, feature = "net"))]
impl Checker for FakeChecker {
    fn start(&self, _browse: AurBrowse, _on_metered: bool) -> oneshot::Receiver<End> {
        self.count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (send, receive) = oneshot::channel();
        match &self.mode {
            FakeMode::Refuse => {
                let _ = send.send(End::Failed("refuse"));
            }
            FakeMode::Answer(answer) => {
                let _ = send.send(answer());
            }
            FakeMode::Hold => self.held.lock().unwrap().push(send),
        }
        receive
    }
}

#[cfg(test)]
mod tests;
