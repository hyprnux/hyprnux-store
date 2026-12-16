//! The archive's fetch (`net` feature), from the scheduled update check
//! (`--check-updates`) and from the window when the AUR's apps turn on to
//! be shown or no archive is kept (`aur::check`), both through the same stage
//! (`sources::updates::aur_archive_stage`); never per keystroke.
//!
//! 1. **Only while shown**: with no [`AurBrowse`] proof
//!    (`sources.aur.browse` and `sources.aur.enabled` off, or `browse`
//!    locked off while `enabled` is the only one on) nothing is read, fetched or
//!    written (`off`), and the proof is read again when the request runs.
//! 2. **At most once a day**: an archive fetched less than
//!    [`REFRESH_AFTER`] ago is kept (`recent`); the timer's random delay
//!    makes « a day » about 22 hours.
//! 3. **One GET** of `https://aur.archlinux.org/packages-meta-ext-v1.json.gz`
//!    through the `Net` seam ([`Request::aur_meta`]): that host only, a
//!    redirect to another host or to `http` refused, strict TLS, the
//!    seam's connect and stall timeouts, at most 32 MiB, no cookie and no
//!    credential, `If-None-Match` with the kept archive's entity-tag.
//! 4. **One at a time**: `aur/`'s `flock` is held from the age check to
//!    the last write, waited for by a second fetch, which then finds the
//!    archive the first one kept recent and asks nothing (its clock is read
//!    once the lock is taken).
//! 5. **Read whole before kept**: a fresh body is parsed by
//!    [`archive::read`] (its decompressed bound and its typed entries)
//!    before it replaces the cached one; one that is refused leaves the
//!    cache as it was. A 304 only records the time.
//!
//! Any failure (an answer such as 429 or 5xx, a refusal, a body too large,
//! an archive refused) keeps the archive already cached. The report gets
//! fixed words only: never a URL, a name or a text the server sent.

use super::archive::{self, ArchiveError};
use super::cache::{self, FetchState};
use crate::backend::types::CancelToken;
use crate::cache_dir::CacheDir;
use crate::net::consent::AurBrowse;
use crate::net::request::Request;
use crate::net::validators::EntityTag;
use crate::net::{Net, Outcome as NetOutcome};

/// How old a fetch may be before the next one: a day, less the timer's
/// random delay.
pub const REFRESH_AFTER: u64 = 22 * 3600;

/// What the fetch came to, for the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The AUR is not shown (`sources.aur.browse` and `sources.aur.enabled`
    /// off): nothing done.
    Off,
    /// The archive kept was fetched less than [`REFRESH_AFTER`] ago.
    Recent,
    /// A new archive is kept.
    Replaced,
    /// The AUR said the archive kept is current.
    NotModified,
    /// The check may not use the network.
    NoNetwork,
    /// The cache seam refuses: nothing read or written.
    Refuse,
    Failed(Cause),
}

/// Why a fetch failed; the archive kept stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The request failed: the fetch error's fixed word.
    Network(&'static str),
    /// The body was refused.
    Archive(ArchiveError),
    /// The cache could not be written.
    Cache,
}

impl Outcome {
    pub fn word(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Recent => "recent",
            Self::Replaced => "replaced",
            Self::NotModified => "not-modified",
            Self::NoNetwork => "no-network",
            Self::Refuse => "refuse",
            Self::Failed(_) => "failed",
        }
    }

    /// For `failed`: a fixed word.
    pub fn cause(self) -> Option<&'static str> {
        match self {
            Self::Failed(Cause::Network(word)) => Some(word),
            Self::Failed(Cause::Archive(why)) => Some(why.word()),
            Self::Failed(Cause::Cache) => Some("cache"),
            _ => None,
        }
    }
}

/// Fetches the archive into `cache` when it is due (module docs), `now`
/// in seconds since the epoch; `net` is `None` when the check may not use
/// the network. The tests' entry: the check's stage calls [`fetch_at`].
#[cfg(test)]
pub fn fetch(cache: &CacheDir, browse: Option<&AurBrowse>, net: Option<&Net>, now: u64) -> Outcome {
    fetch_at(cache, browse, net, || now)
}

/// [`fetch`], its clock read once `aur/`'s lock is taken.
pub fn fetch_at(
    cache: &CacheDir,
    browse: Option<&AurBrowse>,
    net: Option<&Net>,
    clock: impl FnOnce() -> u64,
) -> Outcome {
    let Some(browse) = browse else {
        return Outcome::Off;
    };
    let folder = match cache.open() {
        Ok(Some(folder)) => folder,
        Ok(None) => return Outcome::Refuse,
        Err(_) => return Outcome::Failed(Cause::Cache),
    };
    let Ok(_lock) = cache::lock(&folder) else {
        return Outcome::Failed(Cause::Cache);
    };
    let now = clock();
    let kept = cache::archive_kept(&folder);
    let state = cache::read_state(&folder).filter(|_| kept);
    // A clock set back reads as stale.
    if state
        .as_ref()
        .is_some_and(|state| state.fetched_at <= now && now - state.fetched_at < REFRESH_AFTER)
    {
        return Outcome::Recent;
    }
    let Some(net) = net else {
        return Outcome::NoNetwork;
    };
    let kept_etag = state.and_then(|state| state.etag);
    let previous = kept_etag.as_deref().and_then(EntityTag::parse);
    let response = match net.fetch(&Request::aur_meta(previous, browse), &CancelToken::new()) {
        Ok(response) => response,
        Err(why) => return Outcome::Failed(Cause::Network(why.word())),
    };
    let etag = response
        .validators
        .etag
        .map(|etag| etag.as_str().to_string());
    match response.outcome {
        // A 304 that names no version keeps the one it answered.
        NetOutcome::NotModified => match cache::write_state(
            &folder,
            &FetchState {
                etag: etag.or(kept_etag),
                fetched_at: now,
            },
        ) {
            Ok(()) => Outcome::NotModified,
            Err(_) => Outcome::Failed(Cause::Cache),
        },
        NetOutcome::Fresh(body) => {
            if let Err(why) = archive::read(body.as_bytes()) {
                return Outcome::Failed(Cause::Archive(why));
            }
            let next = FetchState {
                etag,
                fetched_at: now,
            };
            match cache::write(&folder, body.as_bytes(), &next) {
                Ok(()) => Outcome::Replaced,
                Err(_) => Outcome::Failed(Cause::Cache),
            }
        }
    }
}
