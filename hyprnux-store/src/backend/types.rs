//! The values backends hand up: installed packages, catalog entries,
//! available updates, the search text, the cancel token and the error.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::ident::{AppId, PackageName, RepoName, SourceId};

/// Longest [`SearchQuery`], in bytes: far more than anyone types, and small
/// enough that a remote search never sends a large body.
pub const SEARCH_QUERY_MAX: usize = 256;

/// One package as its source has it installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPackage {
    /// The source's own name (a pacman name; a Flatpak app id parses as one).
    pub name: PackageName,
    /// The source's version string, shown as is (`1:3.0.21-2`).
    pub version: String,
    pub source: SourceId,
    pub kind: PackageKind,
    pub reason: InstallReason,
    /// Where the source offers it from now (see [`Origin`]).
    pub origin: Origin,
}

/// Where a package comes from, as its source tells.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Origin {
    /// pacman: the first repository in `pacman.conf`'s order that lists it
    /// (`hyprnux-core`, `extra`...).
    Repo(RepoName),
    /// Installed, and no configured repository lists it (what pacman calls a
    /// foreign package).
    Local,
    /// The repository order, or a database ahead of the package's, could not
    /// be read: the origin is not said rather than guessed.
    Unknown,
    /// A source without repositories.
    None,
}

/// Whether a package is an app a person uses or part of the system. The
/// catalog classifies; a backend that cannot tell says [`Unknown`](Self::Unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PackageKind {
    App,
    /// Libraries, drivers, fonts, runtimes: the "System" area.
    System,
    Unknown,
}

/// Why a package is installed (pacman's `%REASON%`; other sources only
/// have explicit installs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallReason {
    /// Asked for by name.
    Explicit,
    /// Pulled in by another package.
    Dependency,
}

/// One result of a search or a catalog listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub name: PackageName,
    pub source: SourceId,
    pub version: String,
    /// One line, plain text.
    pub summary: String,
    /// The AppStream component, when the source links one.
    pub app_id: Option<AppId>,
    pub origin: Origin,
}

/// What a source knows about one package, for its page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageInfo {
    pub entry: CatalogEntry,
    /// Plain text, never markup.
    pub description: Option<String>,
    pub download_bytes: Option<u64>,
    pub installed_bytes: Option<u64>,
}

/// One package with a newer version available.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub name: PackageName,
    pub source: SourceId,
    pub from: String,
    pub to: String,
    pub kind: PackageKind,
    /// Where the new version comes from (pacman: the repository it would be
    /// upgraded from).
    pub origin: Origin,
}

/// The text a person typed in the search field: trimmed, not empty, at most
/// [`SEARCH_QUERY_MAX`] bytes, no control character. It is matched in
/// memory or sent in a request body; it never reaches an argv.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SearchQuery(String);

/// Why typed text is not a [`SearchQuery`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueryError {
    #[error("the search is empty")]
    Empty,
    #[error("the search is longer than {SEARCH_QUERY_MAX} bytes")]
    TooLong,
    #[error("the search contains the control character {0:?}")]
    Control(char),
}

impl SearchQuery {
    pub fn new(text: &str) -> Result<Self, QueryError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(QueryError::Empty);
        }
        if text.len() > SEARCH_QUERY_MAX {
            return Err(QueryError::TooLong);
        }
        if let Some(bad) = text.chars().find(|c| c.is_control()) {
            return Err(QueryError::Control(bad));
        }
        Ok(Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A shared flag a long call checks between units of work. Cancelling is a
/// request: the call stops at its next check and returns
/// [`BackendError::Cancelled`]; nothing is killed from outside. A call that
/// waits instead is woken by it ([`wake_on_cancel`](Self::wake_on_cancel)).
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<Cancel>);

/// What a waiting call runs when its token is cancelled: it wakes the wait.
pub type CancelWake = dyn Fn() + Send + Sync;

#[derive(Default)]
struct Cancel {
    cancelled: AtomicBool,
    wakes: Mutex<Vec<Weak<CancelWake>>>,
}

impl std::fmt::Debug for Cancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cancel")
            .field("cancelled", &self.cancelled)
            .finish_non_exhaustive()
    }
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the flag, then runs the wakes still alive.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
        let wakes = std::mem::take(&mut *self.wakes());
        for wake in wakes.iter().filter_map(Weak::upgrade) {
            wake();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }

    /// Runs `wake` on the next cancel, while the caller keeps it alive. A
    /// token cancelled already does not run it: the caller checks the flag
    /// after this, under the lock its wait releases.
    pub fn wake_on_cancel(&self, wake: &Arc<CancelWake>) {
        let mut wakes = self.wakes();
        wakes.retain(|alive| alive.strong_count() > 0);
        wakes.push(Arc::downgrade(wake));
    }

    fn wakes(&self) -> std::sync::MutexGuard<'_, Vec<Weak<CancelWake>>> {
        self.0.wakes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `Err(Cancelled)` once cancelled, for `?` between units of work.
    pub fn check(&self) -> Result<(), BackendError> {
        if self.is_cancelled() {
            Err(BackendError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Why a backend call failed. The UI turns each into plain words; Advanced
/// shows this text.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("could not read {path}")]
    Read {
        path: PathBuf,
        #[source]
        why: std::io::Error,
    },
    /// The source's data is not in the shape the reader accepts (it is
    /// untrusted and bounded: anything else is refused, never guessed).
    #[error("{what} is not in a shape the store reads: {why}")]
    Malformed { what: String, why: String },
    #[error("{0} is not known to this source")]
    NotFound(PackageName),
    /// The source refused or cannot do it now (a lock held, a policy).
    #[error("refused: {0}")]
    Refused(String),
    /// An update of some packages only: pacman updates the whole system,
    /// never a part of it. The review says so and offers the whole update.
    #[error("pacman updates the whole system, never a part of it")]
    PartialUpdate,
    /// pacman cannot make the plan asked for: why, as its output said it
    /// (the UI words it with [`Refusal::text`](crate::backend::pacman::questions::Refusal)).
    #[error("pacman cannot make this plan")]
    PlanRefused(Box<crate::backend::pacman::questions::Refusal>),
    /// The plan would remove a package of the protected list (the one the
    /// root helper checks again), by the route it names: refused before any
    /// review.
    #[error("{} is protected ({:?})", .0.name, .0.route)]
    Protected(Box<crate::helper::protected::Protected>),
    #[error("cancelled")]
    Cancelled,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_query_is_trimmed_bounded_text() {
        assert_eq!(SearchQuery::new("  vlc ").unwrap().as_str(), "vlc");
        assert_eq!(
            SearchQuery::new("lecteur vidéo").unwrap().as_str(),
            "lecteur vidéo"
        );
        assert!(SearchQuery::new(&"a".repeat(SEARCH_QUERY_MAX)).is_ok());
        assert_eq!(SearchQuery::new(""), Err(QueryError::Empty));
        assert_eq!(SearchQuery::new(" \t\n "), Err(QueryError::Empty));
        assert_eq!(
            SearchQuery::new(&"a".repeat(SEARCH_QUERY_MAX + 1)),
            Err(QueryError::TooLong)
        );
        assert_eq!(SearchQuery::new("a\0b"), Err(QueryError::Control('\0')));
        assert_eq!(SearchQuery::new("a\nb"), Err(QueryError::Control('\n')));
        assert_eq!(
            SearchQuery::new("a\u{1b}[2Jb"),
            Err(QueryError::Control('\u{1b}'))
        );
    }

    #[test]
    fn backend_errors_read_as_one_sentence_with_their_cause() {
        let read = BackendError::Read {
            path: "/var/lib/pacman/local".into(),
            why: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        };
        assert_eq!(read.to_string(), "could not read /var/lib/pacman/local");
        assert!(std::error::Error::source(&read).is_some());
        let malformed = BackendError::Malformed {
            what: "the vlc entry".into(),
            why: "no %VERSION%".into(),
        };
        assert_eq!(
            malformed.to_string(),
            "the vlc entry is not in a shape the store reads: no %VERSION%"
        );
        assert_eq!(
            BackendError::Refused("the database is locked".into()).to_string(),
            "refused: the database is locked"
        );
        assert_eq!(
            BackendError::NotFound("vlc".parse().unwrap()).to_string(),
            "vlc is not known to this source"
        );
    }

    #[test]
    fn a_cancel_token_is_shared_by_its_clones() {
        let token = CancelToken::new();
        let seen = token.clone();
        assert!(seen.check().is_ok());
        token.cancel();
        assert!(seen.is_cancelled());
        assert!(matches!(seen.check(), Err(BackendError::Cancelled)));
    }

    /// A cancel runs the wakes still kept alive, once; a dropped one never.
    #[test]
    fn a_cancel_runs_the_wakes_kept_alive() {
        use std::sync::atomic::AtomicUsize;
        let token = CancelToken::new();
        let runs = Arc::new(AtomicUsize::new(0));
        let wake = |runs: &Arc<AtomicUsize>| -> Arc<CancelWake> {
            let runs = Arc::clone(runs);
            Arc::new(move || {
                runs.fetch_add(1, Ordering::SeqCst);
            })
        };
        let kept = wake(&runs);
        token.wake_on_cancel(&kept);
        token.wake_on_cancel(&wake(&runs));
        token.clone().cancel();
        token.cancel();
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }
}
