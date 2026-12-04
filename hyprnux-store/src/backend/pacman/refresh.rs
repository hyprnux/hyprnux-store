//! The network refresh of the private copy of the sync databases (`net`
//! feature): one conditional GET per repository on the servers `pacman-conf`
//! prints, into the copy only. The system's databases are never written
//! (this module is handed the copy, never the system root), and the store
//! never runs as root here.
//!
//! - **Which repositories**: `pacman-conf`'s, in its order, whose usage has
//!   `Sync` (libalpm skips the others on `-Sy`). One the copy lacks (the
//!   system never synced it) is fetched the same way, with no
//!   `If-Modified-Since`, when the copy may take it
//!   ([`RuntimeDbCopy::fetchable`]): [`RepoOutcome::Fetched`].
//! - **Which servers**: the repository's `Server` values, in order, each
//!   `<Server>/<repo>.db` (`pacman-conf` has already expanded `$repo` and
//!   `$arch`). A value the store cannot fetch (`file://`, a query, not a
//!   URL) is passed over. The next server is tried only after a failure that
//!   another server could escape ([`FetchError::tries_next_server`]), at most
//!   [`MAX_SERVERS_TRIED`] per repository.
//! - **Conditional**: `If-Modified-Since` is the copy's modification time.
//!   A 304 changes nothing. A 200 older than the copy (a mirror behind the
//!   one used before) is ignored ([`freshness`]). Else the new database gets
//!   the answer's `Last-Modified` as its time (the current time when it has
//!   none), but never a time later than now: a date ahead of the clock
//!   would become every next `If-Modified-Since` and freeze the copy.
//! - **The signature**, by the repository's `SigLevel` for databases
//!   (`pacman-conf`'s, [`RepoOrder::sig_policy`]; a level the reader could
//!   not take is `Required`), after the freshness test and before anything
//!   is written:
//!   - `Required`: `<Server>/<repo>.db.sig` is fetched from the server that
//!     served the database, never conditionally, and checked
//!     ([`verify_db`]: `gpgv` on the very bytes then written, the primary
//!     key in a `*-trusted` list, neither key in a `*-revoked` one). A 404
//!     is `missing`.
//!   - `Optional`: the same, but a 404 writes the database alone (the copy's
//!     old signature goes with the old database). Any other failure of the
//!     signature is still the repository's failure.
//!   - `Never`: no signature is fetched and gpgv does not run; the database
//!     is written alone.
//!
//!   A refused signature ([`RepoFailure::Verify`], or a signature that did
//!   not come, [`RepoFailure::Signature`]) leaves the old pair as it was and
//!   ends that repository's round: no other server is asked, never a new
//!   database with an old, missing or unchecked signature. Taken, the two
//!   replace the copy's pair together ([`RuntimeDbCopy::replace_pair`]).
//! - **Offline**: the seam's gate refuses every request while NetworkManager
//!   says offline or captive portal, and such a failure (like a cancel, an
//!   unusable proxy or a refusing seam) stops the round: every server would
//!   end the same. "Unreachable" never stops a request.
//! - **Bounds**: a body is the seam's bounded bytes (64 MiB for a database,
//!   64 KiB for a signature) and is never parsed here: it is checked and
//!   written as is. gpgv runs at most once per new database.
//! - **No log**: the report holds fixed words, statuses and repository names;
//!   a server (which may carry credentials) is never kept in it.

use std::time::{SystemTime, UNIX_EPOCH};

use super::conf::{MirrorServer, RepoOrder, SigCheck};
use super::dbcopy::{NewFile, RuntimeDbCopy};
use super::sigcheck::{verify_db, DbSigFault};
use crate::backend::types::CancelToken;
use crate::helper::root::HelperRoot;
use crate::ident::RepoName;
use crate::net::error::{FetchError, ProtocolProblem};
use crate::net::request::Request;
use crate::net::url::{MirrorFile, MirrorUrl};
use crate::net::validators::{freshness, Freshness, HttpDate};
use crate::net::{Net, Outcome, Response};
use crate::process::Exec;

/// The most servers one repository tries in a round.
pub const MAX_SERVERS_TRIED: usize = 10;

/// What one round did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshReport {
    /// `pacman-conf`'s repositories, in its order.
    pub repos: Vec<RepoRefresh>,
    /// What stopped the round (offline, a captive portal, an unusable proxy,
    /// a cancel, a refusing seam); the repositories from there on are
    /// [`RepoOutcome::Skipped`].
    pub stopped: Option<FetchError>,
}

impl RefreshReport {
    /// Whether the round left a repository behind while the network served:
    /// it stopped, or a repository failed or was skipped. Such a list is not
    /// refreshed, and the update check says so (`not-refreshed`). `NoServer`
    /// and `MirrorBehind` are not: the copy's date (its oldest database)
    /// already tells their age.
    pub fn left_behind(&self) -> bool {
        self.stopped.is_some()
            || self
                .repos
                .iter()
                .any(|repo| matches!(repo.outcome, RepoOutcome::Failed(_) | RepoOutcome::Skipped))
    }

    /// The repositories whose database the copy lacked and now holds, for
    /// [`RuntimeDbCopy::adopt`].
    pub fn fetched(&self) -> impl Iterator<Item = &RepoName> {
        self.repos
            .iter()
            .filter(|repo| matches!(repo.outcome, RepoOutcome::Fetched { .. }))
            .map(|repo| &repo.repo)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRefresh {
    pub repo: RepoName,
    pub outcome: RepoOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoOutcome {
    /// A newer database is in the copy, with its new signature when
    /// `signed`.
    Replaced {
        signed: bool,
    },
    /// A database the copy lacked is in it now, with its signature when
    /// `signed`.
    Fetched {
        signed: bool,
    },
    /// The server said the copy is current.
    NotModified,
    /// The server's database is older than the copy's: the copy is kept.
    MirrorBehind,
    /// Its usage has no `Sync`: pacman does not refresh it either.
    NotSynced,
    /// No server the store can fetch.
    NoServer,
    Failed(RepoFailure),
    /// The round stopped before it was done.
    Skipped,
}

impl RepoOutcome {
    /// A fixed word, for a report.
    pub fn word(&self) -> &'static str {
        match self {
            Self::Replaced { .. } => "replaced",
            Self::Fetched { .. } => "fetched",
            Self::NotModified => "not-modified",
            Self::MirrorBehind => "mirror-behind",
            Self::NotSynced => "not-synced",
            Self::NoServer => "no-server",
            Self::Failed(_) => "failed",
            Self::Skipped => "skipped",
        }
    }
}

/// Why a repository was not refreshed; its copy is as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoFailure {
    /// Every server tried failed: the last failure.
    Database(FetchError),
    /// The database came and its signature did not: the old pair is kept.
    Signature(FetchError),
    /// The database came and its signature is not taken (its `SigLevel`,
    /// module docs): the old pair is kept, and no other server is tried.
    Verify(DbSigFault),
    /// The copy could not be written: [`DbCopyError::kind`](super::dbcopy::DbCopyError::kind).
    Copy(&'static str),
}

/// One round over `order`'s repositories into `copy`. A new database's
/// signature is checked with `gpgv` through `exec`, the key lists read
/// under `trust` (`None`: nothing can be trusted, so no signed database is
/// taken).
pub fn refresh(
    copy: &RuntimeDbCopy,
    order: &RepoOrder,
    net: &Net,
    exec: &Exec,
    trust: Option<&HelperRoot>,
    cancel: &CancelToken,
) -> RefreshReport {
    let check = SigChecker { exec, trust };
    let mut report = RefreshReport {
        repos: Vec::new(),
        stopped: None,
    };
    for repo in order.repos() {
        let outcome = if report.stopped.is_some() {
            RepoOutcome::Skipped
        } else if !order.usage(repo).is_some_and(|usage| usage.serves_sync()) {
            RepoOutcome::NotSynced
        } else if !copy.repos().contains(repo) && !copy.fetchable(repo) {
            // A copy not prepared for this order: nothing to write into.
            RepoOutcome::Failed(RepoFailure::Copy("not-fetchable"))
        } else {
            let need = order
                .sig_policy(repo)
                .map_or(SigCheck::Required, |policy| policy.database.check);
            match refresh_repo(copy, repo, order.servers(repo), (need, &check), net, cancel) {
                Ok(outcome) => outcome,
                Err(stop) => {
                    report.stopped = Some(stop);
                    RepoOutcome::Skipped
                }
            }
        };
        report.repos.push(RepoRefresh {
            repo: repo.clone(),
            outcome,
        });
    }
    report
}

/// What checks a new database's signature: gpgv's runner and the root its
/// key lists are read under.
struct SigChecker<'a> {
    exec: &'a Exec,
    trust: Option<&'a HelperRoot>,
}

/// One repository, server after server, its database signature checked as
/// `need` says (module docs); `Err` stops the round.
fn refresh_repo(
    copy: &RuntimeDbCopy,
    repo: &RepoName,
    servers: &[MirrorServer],
    (need, check): (SigCheck, &SigChecker<'_>),
    net: &Net,
    cancel: &CancelToken,
) -> Result<RepoOutcome, FetchError> {
    let held = copy.repos().contains(repo);
    let copy_time = match copy.db_modified(repo) {
        Ok(time) => time.and_then(HttpDate::from_system_time),
        Err(why) => return Ok(RepoOutcome::Failed(RepoFailure::Copy(why.kind()))),
    };
    let usable = servers.iter().filter_map(|server| {
        let db = MirrorUrl::for_file(server.as_str(), repo, MirrorFile::Db).ok()?;
        let sig = MirrorUrl::for_file(server.as_str(), repo, MirrorFile::Sig).ok()?;
        Some((db, sig))
    });
    let mut last = None;
    for (db_url, sig_url) in usable.take(MAX_SERVERS_TRIED) {
        let answer = match net.fetch(&Request::mirror(db_url, copy_time), cancel) {
            Ok(answer) => answer,
            Err(why) if why.tries_next_server() => {
                last = Some(why);
                continue;
            }
            Err(why) => return Err(why),
        };
        let Outcome::Fresh(db) = answer.outcome else {
            return Ok(RepoOutcome::NotModified);
        };
        let answer_time = answer.validators.last_modified;
        if freshness(copy_time, answer_time) == Freshness::KeepCopy {
            return Ok(RepoOutcome::MirrorBehind);
        }
        let db_time = kept_time(answer_time).unwrap_or_else(now);
        let sig = match need {
            SigCheck::Never => None,
            SigCheck::Optional | SigCheck::Required => {
                match net.fetch(&Request::mirror(sig_url, None), cancel) {
                    Ok(Response {
                        outcome: Outcome::Fresh(sig),
                        validators,
                        ..
                    }) => {
                        // The bytes checked are the bytes written below.
                        if let Err(fault) = verify_db(
                            check.exec,
                            db.as_bytes(),
                            sig.as_bytes(),
                            check.trust,
                            unix_secs(SystemTime::now()),
                        ) {
                            return Ok(RepoOutcome::Failed(RepoFailure::Verify(fault)));
                        }
                        Some((sig, kept_time(validators.last_modified).unwrap_or(db_time)))
                    }
                    // The seam refuses a 304 to a request that named no version.
                    Ok(_) => {
                        return Ok(RepoOutcome::Failed(RepoFailure::Signature(
                            FetchError::Protocol(ProtocolProblem::UnaskedNotModified),
                        )))
                    }
                    // No signature on the server: only `Optional` takes the
                    // database alone.
                    Err(FetchError::Status(404)) if need == SigCheck::Optional => None,
                    Err(FetchError::Status(404)) => {
                        return Ok(RepoOutcome::Failed(RepoFailure::Verify(
                            DbSigFault::Missing,
                        )))
                    }
                    Err(why) if why.tries_next_server() => {
                        return Ok(RepoOutcome::Failed(RepoFailure::Signature(why)))
                    }
                    Err(why) => return Err(why),
                }
            }
        };
        let signed = sig.is_some();
        let replaced = copy.replace_pair(
            repo,
            NewFile {
                bytes: db.as_bytes(),
                modified: db_time,
            },
            sig.as_ref().map(|(bytes, modified)| NewFile {
                bytes: bytes.as_bytes(),
                modified: *modified,
            }),
            // Another writer may have put a newer copy meanwhile.
            |current| {
                freshness(current.and_then(HttpDate::from_system_time), answer_time)
                    == Freshness::Replace
            },
        );
        return Ok(match replaced {
            Ok(true) if held => RepoOutcome::Replaced { signed },
            Ok(true) => RepoOutcome::Fetched { signed },
            Ok(false) => RepoOutcome::MirrorBehind,
            Err(why) => RepoOutcome::Failed(RepoFailure::Copy(why.kind())),
        });
    }
    Ok(match last {
        Some(why) => RepoOutcome::Failed(RepoFailure::Database(why)),
        None => RepoOutcome::NoServer,
    })
}

/// The time a file is kept under: its `Last-Modified`, never later than now.
fn kept_time(date: Option<HttpDate>) -> Option<SystemTime> {
    date.map(|date| date.to_system_time().min(now()))
}

/// Seconds since the epoch (gpgv's dates are; a clock before 1970 reads 0).
fn unix_secs(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Now, to the second (what an HTTP date can say).
fn now() -> SystemTime {
    let now = SystemTime::now();
    HttpDate::from_system_time(now).map_or(now, HttpDate::to_system_time)
}

#[cfg(test)]
mod tests;
