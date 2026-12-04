//! Fresh AppStream data with no root (`net` feature): the daily update
//! check fetches `archlinux-appstream-data` itself when its repository has
//! a newer one than the system's, checks it as pacman would, and unpacks
//! its catalogs and icons into the user's cache (`cache.rs`). The system's
//! files are never written; nothing runs as root.
//!
//! 1. **Which entry** ([`pick`], under the copy lock, right after the
//!    refresh): pacman's rule, the first repository of the order that
//!    upgrades from and lists the package, read from the private copy of
//!    the databases (no link followed, the user's files). That repository
//!    must be an official one ([`is_official`]: `extra`, or one of
//!    Hyprnux's: an edition's, or `hyprnux-testing`) that no file of
//!    `/etc/pacman.d/hyprnux-repos.d` declares; else nothing is fetched
//!    (`source`), and never from the next repository. The entry's
//!    `%FILENAME%` must be `<name>-<version>-any.pkg.tar.zst`, with a
//!    `%SHA256SUM%` and a `%PGPSIG%`.
//! 2. **Whether to fetch** ([`fetch`]): not when the installed package is at
//!    that version or newer (`system-newer`), when the cache holds that
//!    version (`current`) or a newer one (`older`: no going back), or when
//!    the check may not use the network (`no-network`).
//! 3. **The download**: through the `Net` seam, the repository's servers in
//!    order (one that is not a usable URL is passed over), at most
//!    [`MAX_SERVERS_TRIED`], the body in memory, at most
//!    [`MAX_PACKAGE_BYTES`]. Its size must be `%CSIZE%` and its sha256
//!    `%SHA256SUM%`, else the next server.
//! 4. **The signature** (`verify.rs`, on `sigcheck`): a database's rule,
//!    gpgv on sealed copies, its status read as a whitelist, the primary
//!    key in a trusted list, neither key in a revoked list.
//! 5. **The archive** (`extract.rs`), from the same sealed copy, into a
//!    staging tree, then swapped in.
//!
//! The catalog reads the tree back through [`current_tree`]
//! (`catalog/source.rs`), and follows its swap by inotify on
//! [`current_path`] (`catalog/watch.rs`): a tree a run in another
//! process swaps in is read at once.
//!
//! The report gets fixed words only ([`Outcome::word`], [`Cause::word`]):
//! never a URL, a server or a line gpgv printed.

mod cache;
mod extract;
mod verify;

#[cfg(test)]
mod tests;

use std::cmp::Ordering;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::conf::{MirrorServer, RepoOrder};
use super::dbcopy::RuntimeDbCopy;
use super::keyring::PgpSignature;
use super::refresh::MAX_SERVERS_TRIED;
use super::sigcheck::Sealed;
use super::syncdb::read_helper_package;
use super::vercmp::vercmp;
use crate::backend::types::CancelToken;
use crate::backend::SystemRoot;
use crate::cache_dir::CacheDir;
use crate::helper::root::HelperRoot;
use crate::helper::third_party::ThirdParty;
use crate::ident::{PackageFileName, PackageName, RepoName, RepoPkg, Sha256Hex, HYPRNUX_REPOS};
use crate::net::error::FetchError;
use crate::net::request::Request;
use crate::net::url::MirrorPackageUrl;
use crate::net::{Body, Net, Response};
use crate::process::Exec;
use cache::AppstreamDir;
pub use cache::{CurrentTree, Manifest};
use extract::{ArchiveFault, Expected};
use verify::SignatureFault;

/// The package fetched.
pub use crate::catalog::source::PACKAGE;
/// Arch's repository the package comes from.
const ARCH_REPO: &str = "extra";

/// Whether the package may come from `repo`: Arch's `extra`, or one of
/// ours ([`HYPRNUX_REPOS`]: the editions', and `hyprnux-testing`, which
/// may serve it). Never a third-party repository.
pub fn is_official(repo: &str) -> bool {
    repo == ARCH_REPO || HYPRNUX_REPOS.contains(&repo)
}

/// The largest package fetched (Arch's is 21 MB).
pub const MAX_PACKAGE_BYTES: u64 = 64 * 1024 * 1024;
/// The architecture of the package's file name.
const ARCH: &str = "any";

/// What the first repository that lists the package says of it.
#[derive(Debug, Clone)]
pub struct Candidate {
    repo: RepoName,
    file: PackageFileName,
    version: String,
    sha256: Sha256Hex,
    signature: PgpSignature,
    download_bytes: Option<u64>,
    installed_bytes: Option<u64>,
    /// The repository's `Server` values, in order.
    servers: Vec<MirrorServer>,
}

/// What [`pick`] found.
#[derive(Debug)]
pub enum Pick {
    Found(Box<Candidate>),
    /// No repository the order upgrades from lists it.
    Absent,
    /// The first that lists it is not an official one, or is a third-party
    /// one, or that could not be checked.
    Source,
    /// The database could not be read, or the entry lacks what is checked.
    Unusable,
}

/// What the fetch came to, for the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// A newer tree is in the cache.
    Replaced,
    /// The cache holds that version.
    Current,
    /// The installed package is that version or newer.
    SystemNewer,
    /// The repository's version is older than the cache's.
    Older,
    /// The check may not use the network.
    NoNetwork,
    Absent,
    Source,
    /// The cache seam refuses: nothing read or written.
    Refuse,
    Failed(Cause),
}

impl Outcome {
    pub fn word(self) -> &'static str {
        match self {
            Self::Replaced => "replaced",
            Self::Current => "current",
            Self::SystemNewer => "system-newer",
            Self::Older => "older",
            Self::NoNetwork => "no-network",
            Self::Absent => "absent",
            Self::Source => "source",
            Self::Refuse => "refuse",
            Self::Failed(_) => "failed",
        }
    }

    pub fn cause(self) -> Option<Cause> {
        match self {
            Self::Failed(cause) => Some(cause),
            _ => None,
        }
    }
}

/// Why a fetch failed; the cache is as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The database or its entry could not be read.
    Database,
    /// No server gave the file.
    Network,
    /// The file is not the size or the sha256 of the entry.
    Checksum,
    Signature,
    /// A good signature by a key whose primary is in no trusted list.
    UntrustedKey,
    RevokedKey,
    Archive,
    Bound,
    UnknownMember,
    Io,
}

impl Cause {
    pub fn word(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Network => "network",
            Self::Checksum => "checksum",
            Self::Signature => "signature",
            Self::UntrustedKey => "untrusted-key",
            Self::RevokedKey => "revoked-key",
            Self::Archive => "archive",
            Self::Bound => "bound",
            Self::UnknownMember => "unknown-member",
            Self::Io => "io",
        }
    }
}

impl From<ArchiveFault> for Cause {
    fn from(fault: ArchiveFault) -> Self {
        match fault {
            ArchiveFault::Archive => Self::Archive,
            ArchiveFault::Bound => Self::Bound,
            ArchiveFault::UnknownMember => Self::UnknownMember,
            ArchiveFault::Io => Self::Io,
        }
    }
}

impl From<SignatureFault> for Cause {
    fn from(fault: SignatureFault) -> Self {
        match fault {
            SignatureFault::Signature => Self::Signature,
            SignatureFault::UntrustedKey => Self::UntrustedKey,
            SignatureFault::RevokedKey => Self::RevokedKey,
        }
    }
}

/// The cache's tree in use, for the catalog to read; `None` when there is
/// none, the seam refuses, or anything on the way is refused.
pub fn current_tree(cache: &CacheDir) -> Option<CurrentTree> {
    let folder = cache.open().ok()??;
    CurrentTree::open(&folder)
}

/// Where the cache's tree in use is (`hyprnux-store/appstream/current`),
/// with nothing opened or made: the name a swap moves in, which the
/// catalog's watch follows. `None` when the seam refuses or no cache
/// folder is usable.
pub fn current_path(dir: &CacheDir) -> Option<PathBuf> {
    Some(dir.path()?.join(cache::FOLDER).join(cache::CURRENT))
}

/// A test's publish: a tree of `version` holding the catalog files `xml`
/// (each under its own name), written and swapped in as `current/` by the
/// fetch's own [`Staging::commit`](cache::Staging::commit).
#[cfg(test)]
pub fn publish_tree(dir: &CacheDir, version: &str, xml: &[&std::path::Path]) {
    let folder = dir.open().unwrap().expect("a sandbox cache");
    let appstream = AppstreamDir::open(&folder).unwrap();
    let mut staging = appstream.staging().unwrap();
    for path in xml {
        let name = path.file_name().unwrap().to_str().unwrap();
        let mut file = staging.create_file("xml", name).unwrap();
        std::io::Write::write_all(&mut file, &std::fs::read(path).unwrap()).unwrap();
    }
    let manifest = Manifest {
        version: version.to_string(),
        filename: format!("{PACKAGE}-{version}-{ARCH}{}", MirrorPackageUrl::SUFFIX),
        sha256: "0".repeat(64),
        repo: "extra".to_string(),
        fingerprint: "0123456789ABCDEF0123456789ABCDEF01234567".to_string(),
        extracted_at: 0,
        files: xml.len() as u64,
        bytes: 0,
    };
    staging.commit(&manifest).unwrap();
}

/// The root the third-party and key-list files are read under: the
/// system's, owned by root, or a sandbox's (debug and test builds only),
/// owned by the user. `None` when a sandbox cannot be one.
pub fn trust_root(root: &SystemRoot) -> Option<HelperRoot> {
    root.trust()
}

/// The entry to fetch, as the module says (step 1).
pub fn pick(copy: &RuntimeDbCopy, order: &RepoOrder, trust: Option<&HelperRoot>) -> Pick {
    let name: PackageName = PACKAGE.parse().expect("the package's name is valid");
    for repo in order.repos() {
        let upgrades = order
            .usage(repo)
            .is_some_and(|usage| usage.serves_upgrades());
        if !upgrades || !copy.repos().contains(repo) {
            continue;
        }
        let package = RepoPkg::new(repo.clone(), name.clone());
        let entry = match read_helper_package(copy.sync_fd(), &package, copy.uid()) {
            Ok(Some(entry)) => entry,
            Ok(None) => continue,
            Err(_) => return Pick::Unusable,
        };
        // The first repository that lists it decides, never the next one.
        if !is_official(repo.as_str()) {
            return Pick::Source;
        }
        match trust.map(|root| ThirdParty::read_as(root, "hyprnux-store")) {
            Some(Ok(third_party)) if third_party.of(repo).is_none() => {}
            _ => return Pick::Source,
        }
        let version = entry.version.as_str().to_string();
        let file: Option<PackageFileName> = entry.filename.as_deref().and_then(|f| f.parse().ok());
        let named = format!("{PACKAGE}-{version}-{ARCH}{}", MirrorPackageUrl::SUFFIX);
        let candidate = (|| {
            let file = file.filter(|file| file.as_str() == named)?;
            Some(Candidate {
                repo: repo.clone(),
                file,
                version,
                sha256: entry.sha256sum.as_deref()?.parse().ok()?,
                signature: entry.pgpsig.as_deref()?.parse().ok()?,
                download_bytes: entry.download_bytes,
                installed_bytes: entry.installed_bytes,
                servers: order.servers(repo).to_vec(),
            })
        })();
        return candidate.map_or(Pick::Unusable, |candidate| Pick::Found(Box::new(candidate)));
    }
    Pick::Absent
}

/// What [`fetch`] works with.
pub struct Fetch<'a> {
    pub cache: &'a CacheDir,
    /// `None`: the check may not use the network.
    pub net: Option<&'a Net>,
    /// The runner gpgv goes through.
    pub exec: &'a Exec,
    /// Where the trusted and revoked key lists are read ([`trust_root`]).
    pub trust: Option<&'a HelperRoot>,
    pub cancel: &'a CancelToken,
}

/// Steps 2 to 5 for what [`pick`] found; `installed` is the installed
/// package's version.
pub fn fetch(pick: Pick, installed: Option<&str>, with: &Fetch) -> Outcome {
    let candidate = match pick {
        Pick::Found(candidate) => candidate,
        Pick::Absent => return Outcome::Absent,
        Pick::Source => return Outcome::Source,
        Pick::Unusable => return Outcome::Failed(Cause::Database),
    };
    if installed.is_some_and(|installed| vercmp(installed, &candidate.version) != Ordering::Less) {
        return Outcome::SystemNewer;
    }
    let folder = match with.cache.open() {
        Ok(Some(folder)) => folder,
        Ok(None) => return Outcome::Refuse,
        Err(_) => return Outcome::Failed(Cause::Io),
    };
    let Ok(dir) = AppstreamDir::open(&folder) else {
        return Outcome::Failed(Cause::Io);
    };
    if dir.clean_leftovers().is_err() {
        return Outcome::Failed(Cause::Io);
    }
    if let Some(manifest) = dir.current_manifest() {
        match vercmp(&candidate.version, &manifest.version) {
            Ordering::Equal => return Outcome::Current,
            Ordering::Less => return Outcome::Older,
            Ordering::Greater => {}
        }
    }
    let Some(net) = with.net else {
        return Outcome::NoNetwork;
    };
    match replace(&candidate, &dir, net, with) {
        Ok(()) => Outcome::Replaced,
        Err(cause) => Outcome::Failed(cause),
    }
}

/// Steps 3 to 5: download, verify, extract, swap in.
fn replace(
    candidate: &Candidate,
    dir: &AppstreamDir,
    net: &Net,
    with: &Fetch,
) -> Result<(), Cause> {
    let trust = with.trust.ok_or(Cause::Signature)?;
    let (body, sha256) = download(candidate, net, with.cancel)?;
    let data = Sealed::new("hyprnux-store-appstream", body.as_bytes()).map_err(|_| Cause::Io)?;
    drop(body);
    let signature = Sealed::new(
        "hyprnux-store-appstream-sig",
        candidate.signature.as_bytes(),
    )
    .map_err(|_| Cause::Io)?;
    let now = unix_now();
    let signed = verify::verify(with.exec, &data, &signature, trust, now)?;
    // The bytes extracted are the bytes gpgv read.
    if !data.is_sealed() {
        return Err(Cause::Io);
    }
    let mut staging = dir.staging().map_err(|_| Cause::Io)?;
    let expected = Expected {
        name: PACKAGE,
        version: &candidate.version,
        installed_bytes: candidate.installed_bytes,
    };
    let kept = extract::extract(data.reader(), &expected, &mut staging)?;
    let manifest = Manifest {
        version: candidate.version.clone(),
        filename: candidate.file.as_str().to_string(),
        sha256,
        repo: candidate.repo.as_str().to_string(),
        fingerprint: signed.primary.as_str().to_string(),
        extracted_at: now,
        files: kept.files,
        bytes: kept.bytes,
    };
    staging.commit(&manifest).map_err(|_| Cause::Io)
}

/// The package from the first server that gives it whole, with its sha256
/// in hex.
fn download(
    candidate: &Candidate,
    net: &Net,
    cancel: &CancelToken,
) -> Result<(Body, String), Cause> {
    if candidate
        .download_bytes
        .is_some_and(|size| size > MAX_PACKAGE_BYTES)
    {
        return Err(Cause::Bound);
    }
    let urls = candidate
        .servers
        .iter()
        .filter_map(|server| MirrorPackageUrl::for_package(server.as_str(), &candidate.file).ok());
    let mut last = Cause::Network;
    for url in urls.take(MAX_SERVERS_TRIED) {
        let body = match net.fetch(&Request::mirror_package(url), cancel) {
            Ok(Response {
                outcome: crate::net::Outcome::Fresh(body),
                ..
            }) => body,
            // The seam refuses a 304 to a request that named no version.
            Ok(_) => continue,
            Err(why) if why.tries_next_server() => {
                last = match why {
                    FetchError::TooLarge { .. } => Cause::Bound,
                    _ => Cause::Network,
                };
                continue;
            }
            Err(_) => return Err(Cause::Network),
        };
        let bytes = body.as_bytes();
        let digest = Sha256::digest(bytes);
        let hex = crate::hex::hex(&digest);
        let size_ok = candidate
            .download_bytes
            .is_none_or(|size| size == bytes.len() as u64);
        if !size_ok || hex.parse::<Sha256Hex>().ok().as_ref() != Some(&candidate.sha256) {
            last = Cause::Checksum;
            continue;
        }
        return Ok((body, hex));
    }
    Err(last)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}
