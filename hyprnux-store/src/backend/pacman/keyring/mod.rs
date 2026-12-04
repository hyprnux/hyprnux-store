//! The outdated-keyring pre-step: the library parts the root helper calls
//! when its download step stops on a missing key (design:
//! `docs/architecture.md` section 2a). Nothing here runs a process: it
//! decides, builds argvs and checks files in a folder it is handed. The
//! app's screens for it are in `keyring_text.rs`, which the helper does not
//! include.
//!
//! When `archlinux-keyring` is older than the key that signed an update,
//! `pacman -Syuw --ask 64` stops on the key import ([`Refusal::KeyImport`]),
//! and every update is blocked until the keyring is updated. The pre-step
//! installs **only** that package, after the user's consent, then the update
//! is planned again:
//!
//! 1. **Eligibility** comes only from the helper's own transcript of its
//!    download step: [`KeyringStep::after_download`] parses it itself. The
//!    app supplies nothing that could make a run eligible.
//! 2. **One attempt per transaction.** A [`KeyringStep`] belongs to one
//!    [`TransactionId`] and is not `Clone`; the second key import it sees is
//!    the plain [`Fallback`] ([`FallbackReason::AlreadyTried`]).
//! 3. **[`plan`]** reads the keyring's entry from the helper's own download
//!    databases (never the user's copy) and the local database, and refuses
//!    unless every check holds: listed in `core`; a valid `%FILENAME%`
//!    ([`PackageFileName`], a `.pkg.tar.zst` naming this package and
//!    version); a `%PGPSIG%` that is base64 within a bound; a `%SHA256SUM%`
//!    of 64 lowercase hex digits; installed, and the offered version newer
//!    ([`vercmp`]); every `%DEPENDS%` met by the local database; no
//!    `%CONFLICTS%` with an installed package in either direction, and no
//!    `%REPLACES%` of one. These are the entry's claims: the databases are
//!    unsigned, so step 5 holds the file itself to them.
//! 4. **Consent first**: the helper sends its `keyring_offer` (the key, the
//!    two exact commands, the version and the checksum) and the app shows
//!    the consent screen, blocking, with its button, before anything runs;
//!    Advanced shows the two commands and the key. Under the same
//!    authorization as the update.
//! 5. The helper runs [`KeyringPlan::download_step`] (into the
//!    transaction's own cache, [`HelperCacheDir`]), then
//!    [`KeyringPlan::check_file_under`] on the file it fetched, by the
//!    descriptor of that cache folder (no link followed, a regular
//!    root-owned file, sha256 on the same handle, then its
//!    `.PKGINFO` read on that handle: the same name, version and relation
//!    lists as the entry, the comparison `-Sw` skips and `-U` cannot make,
//!    so a mirror cannot pass an old signed keyring off as a newer one) and
//!    [`KeyringPlan::write_signature`] (`<file>.sig` from `%PGPSIG%`, so `-U`
//!    really verifies it), then [`KeyringPlan::install_step`].
//! 6. Any failed condition is the [`Fallback`]: "update the keyring
//!    separately", with the command to copy (never run by the store).
//!
//! **No key is ever imported by the store**: no `--recv-keys`,
//! `--lsign-key`, `--import` or `--init`. The official package's install
//! script populates the keyring. The one `pacman-key` run is the repair of
//! a current keyring whose keys are broken ([`repair`]): the constant
//! `--populate` of the installed key packages, what their own install
//! scripts run.

// Private: its tar and zstd reader (`read`) is the keyring's alone, and
// nothing of the AUR's reaches it (MUST f, `docs/privileged-helper.md`
// section 9.7; the AUR checker has its own, `src/aurcheck/package.rs`).
// The text parser alone is shared, with the AppStream fetch, which reads a
// `.PKGINFO` it already holds.
mod pkginfo;
// The repair of a current keyring whose keys are broken (`repair`).
pub mod repair;
// The root helper and a build without `net` have no AppStream fetch:
// unused there.
#[cfg_attr(any(not(test), not(feature = "net")), allow(unused_imports))]
pub(super) use pkginfo::parse as parse_pkginfo;
#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::str::FromStr;

use base64::Engine as _;
use hyprnux_policy::{owned_and_not_writable, Untrusted};
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use sha2::{Digest, Sha256};

use super::argv::{Argv, HelperCacheDir, KeyringUpdate};
use super::questions::{parse_download, DownloadOutcome, Exit, Refusal, ShownText};
use super::syncdb::{
    read_helper_package, DbReadError, LocalIndex, PackageDetails, MAX_PGPSIG_BYTES,
};
use super::vercmp::{vercmp, Depend};
use crate::helper::root::HelperRoot;
use crate::ident::{PackageFileName, PackageName, Sha256Hex, TransactionId};
use pkginfo::PackageInfo;

// With the argv builders, which the root helper's entry points compile
// without this module.
pub use super::argv::ARCH_KEYRING;

/// The key pacman asked to import, as its question showed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingKey {
    pub key_id: ShownText,
    pub uid: Option<ShownText>,
}

/// The pre-step's state for one transaction: at most one attempt.
///
/// Not `Clone`: the helper keeps the one value of its transaction, so the
/// attempt cannot be reset by copying it.
#[derive(Debug)]
pub struct KeyringStep {
    id: TransactionId,
    attempted: bool,
}

/// What the helper does after its download step.
#[derive(Debug)]
pub enum KeyringDecision {
    /// The run did not stop on a missing key: its outcome, as
    /// [`parse_download`] read it.
    NotNeeded(DownloadOutcome),
    /// A missing key, the first in this transaction: the pre-step may be
    /// [`plan`]ned.
    Eligible(Eligible),
    /// A missing key again, after the pre-step: the plain refusal.
    Fallback(Fallback),
}

/// A transaction whose download step stopped on a missing key, the first
/// time. Only [`KeyringStep::after_download`] makes one.
#[derive(Debug)]
pub struct Eligible {
    id: TransactionId,
    key: MissingKey,
}

impl KeyringStep {
    pub fn new(id: TransactionId) -> Self {
        Self {
            id,
            attempted: false,
        }
    }

    /// Reads the helper's own transcript of its download step (stdout,
    /// stderr and exit kept apart, as [`parse_download`] wants them) and
    /// decides. A key import makes the transaction eligible once; the next
    /// one is [`FallbackReason::AlreadyTried`].
    pub fn after_download(&mut self, stdout: &[u8], stderr: &[u8], exit: Exit) -> KeyringDecision {
        match parse_download(stdout, stderr, exit) {
            DownloadOutcome::Refused(Refusal::KeyImport { key_id, uid }) => {
                let key = MissingKey { key_id, uid };
                if std::mem::replace(&mut self.attempted, true) {
                    KeyringDecision::Fallback(Fallback {
                        reason: FallbackReason::AlreadyTried,
                        key,
                    })
                } else {
                    KeyringDecision::Eligible(Eligible {
                        id: self.id.clone(),
                        key,
                    })
                }
            }
            other => KeyringDecision::NotNeeded(other),
        }
    }
}

/// A `%PGPSIG%`, decoded: the bytes of the detached signature the helper
/// writes as `<file>.sig`. Standard base64 (padded), at most
/// [`MAX_PGPSIG_BYTES`] of it, not empty, and starting like an OpenPGP
/// packet (the tag byte's top bit). pacman checks the signature itself; this
/// only refuses what cannot be one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgpSignature(Vec<u8>);

impl PgpSignature {
    /// The decoded signature (the AppStream fetch hands it to gpgv).
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl FromStr for PgpSignature {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        if text.is_empty() || text.len() > MAX_PGPSIG_BYTES {
            return Err(());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(|_| ())?;
        match bytes.first() {
            Some(tag) if tag & 0x80 != 0 => Ok(Self(bytes)),
            _ => Err(()),
        }
    }
}

/// Why the pre-step falls back to the plain refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FallbackReason {
    /// The pre-step already ran in this transaction.
    AlreadyTried,
    /// The helper's download databases could not be read.
    HelperDbUnreadable,
    /// The local database could not be read.
    LocalDbUnreadable,
    /// `core` of the helper's databases does not list the keyring.
    NotInRepo,
    /// Its entry has list items that are not understood.
    UnreadableEntry,
    /// `%FILENAME%` is missing, not a [`PackageFileName`], or not this
    /// package at this version.
    BadFileName,
    NoSignature,
    BadSignature,
    NoChecksum,
    BadChecksum,
    /// The keyring is not installed: the pre-step only updates it.
    NotInstalled,
    /// The offered version is not newer than the installed one.
    NotNewer {
        offered: ShownText,
        installed: ShownText,
    },
    /// A `%DEPENDS%` entry the local database does not meet.
    UnmetDependency(Depend),
    /// It conflicts with an installed package, or one with it.
    Conflict(PackageName),
    /// It replaces an installed package.
    Replaces(PackageName),
    /// The downloaded file failed a check ([`KeyringPlan::check_file`]) or
    /// its `.sig` could not be written.
    File(FileProblem),
}

/// The plain refusal, with the key it was about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    pub reason: FallbackReason,
    pub key: MissingKey,
}

/// How a keyring pre-step that did not go on left the system's keys, as
/// the helper's refusal says it: what the app shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyringEnded {
    /// `keyring_fallback`: nothing installed; the fallback screen.
    Fallback,
    /// `keyring_changed`: the keys were updated, the update did not run.
    KeysChanged,
    /// `keyring_uncertain`: whether the keys were updated is unknown, and
    /// is shown as such, never as the fallback.
    Uncertain,
}

/// The pre-step, checked and ready for consent: what the helper runs and
/// verifies, for one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyringPlan {
    steps: KeyringUpdate,
    key: MissingKey,
    file: PackageFileName,
    signature: PgpSignature,
    sha256: Sha256Hex,
    offered: ShownText,
    installed: ShownText,
    relations: Relations,
}

/// The entry's relation lists, which the file's `.PKGINFO` must repeat.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Relations {
    depends: Vec<Depend>,
    conflicts: Vec<Depend>,
    provides: Vec<Depend>,
    replaces: Vec<Depend>,
}

/// The owner the downloaded file must have: root, whatever the caller.
const ROOT_UID: u32 = 0;

/// Plans the pre-step for an [`Eligible`] transaction: reads the keyring's
/// entry from the helper's own download databases, by the descriptor of its
/// run folder's `db/sync/` (`core.db` there held to `owner`), takes the
/// local database the helper read with details, and runs every check. Any
/// failure is a [`Fallback`].
pub fn plan(
    eligible: Eligible,
    sync: BorrowedFd<'_>,
    owner: u32,
    local: Result<LocalIndex, DbReadError>,
) -> Result<KeyringPlan, Fallback> {
    let helper = read_helper_package(sync, &ARCH_KEYRING.repo_pkg(), owner);
    plan_from(eligible, helper, local)
}

/// The commit runner's [`plan`], for the key of the offer the person
/// consented to, in the transaction `id`: every check made again on what
/// the runner reads itself. Its plan is used only once the offer sealed
/// from it is byte for byte the consented line
/// (`HashedKeyringOffer::consent_to_line` in `src/helper/keyring.rs`).
pub fn replan(
    id: TransactionId,
    key: MissingKey,
    sync: BorrowedFd<'_>,
    owner: u32,
    local: Result<LocalIndex, DbReadError>,
) -> Result<KeyringPlan, Fallback> {
    plan(Eligible { id, key }, sync, owner, local)
}

/// [`plan`] over what was read.
pub(crate) fn plan_from(
    eligible: Eligible,
    helper: Result<Option<PackageDetails>, DbReadError>,
    local: Result<LocalIndex, DbReadError>,
) -> Result<KeyringPlan, Fallback> {
    let Eligible { id, key } = eligible;
    let checked = (|| {
        let helper = helper.map_err(|_| FallbackReason::HelperDbUnreadable)?;
        let local = local.map_err(|_| FallbackReason::LocalDbUnreadable)?;
        let entry = helper.ok_or(FallbackReason::NotInRepo)?;
        check(&entry, &local)
    })();
    match checked {
        Ok(Checked {
            file,
            signature,
            sha256,
            offered,
            installed,
            relations,
        }) => Ok(KeyringPlan {
            steps: KeyringUpdate::new(&id),
            key,
            file,
            signature,
            sha256,
            offered,
            installed,
            relations,
        }),
        Err(reason) => Err(Fallback { reason, key }),
    }
}

/// What the checks keep of the entry.
struct Checked {
    file: PackageFileName,
    signature: PgpSignature,
    sha256: Sha256Hex,
    offered: ShownText,
    installed: ShownText,
    relations: Relations,
}

/// Every condition, in order; the first that fails is the reason.
fn check(entry: &PackageDetails, local: &LocalIndex) -> Result<Checked, FallbackReason> {
    if entry.name.as_str() != ARCH_KEYRING.name {
        return Err(FallbackReason::NotInRepo);
    }
    if entry.unreadable_items > 0 {
        return Err(FallbackReason::UnreadableEntry);
    }
    let file: PackageFileName = entry
        .filename
        .as_deref()
        .and_then(|name| name.parse().ok())
        .ok_or(FallbackReason::BadFileName)?;
    // `<name>-<version>-<arch>.pkg.tar.*`: the file the entry names is this
    // package at this version, as far as the entry says.
    // Only zstd is read for the `.PKGINFO` check.
    let stem = format!("{}-{}-", entry.name, entry.version);
    if !file.as_str().starts_with(&stem) || !file.as_str().ends_with(pkginfo::PACKAGE_SUFFIX) {
        return Err(FallbackReason::BadFileName);
    }
    let signature = entry
        .pgpsig
        .as_deref()
        .ok_or(FallbackReason::NoSignature)?
        .parse()
        .map_err(|()| FallbackReason::BadSignature)?;
    let sha256 = entry
        .sha256sum
        .as_deref()
        .ok_or(FallbackReason::NoChecksum)?
        .parse()
        .map_err(|_| FallbackReason::BadChecksum)?;
    let installed = local.get(&entry.name).ok_or(FallbackReason::NotInstalled)?;
    if vercmp(entry.version.as_str(), installed.version.as_str()).is_le() {
        return Err(FallbackReason::NotNewer {
            offered: entry.version.clone(),
            installed: installed.version.clone(),
        });
    }
    if let Some(unmet) = entry.depends.iter().find(|dep| !local.satisfies(dep)) {
        return Err(FallbackReason::UnmetDependency(unmet.clone()));
    }
    // Wider than pacman on purpose: any version, by name or by provision.
    for conflict in &entry.conflicts {
        if let Some(hit) = local.satisfying(&conflict.name).first() {
            return Err(FallbackReason::Conflict(hit.name.clone()));
        }
    }
    let own_names = std::iter::once(&entry.name).chain(entry.provides.iter().map(|p| &p.name));
    for name in own_names {
        // The installed keyring's own conflicts go with it.
        if let Some(hit) = local
            .conflicting_with_any(name)
            .into_iter()
            .find(|record| record.name != entry.name)
        {
            return Err(FallbackReason::Conflict(hit.name.clone()));
        }
    }
    for replaced in &entry.replaces {
        if let Some(hit) = local.satisfying(&replaced.name).first() {
            return Err(FallbackReason::Replaces(hit.name.clone()));
        }
    }
    Ok(Checked {
        file,
        signature,
        sha256,
        offered: entry.version.clone(),
        installed: installed.version.clone(),
        relations: Relations {
            depends: entry.depends.clone(),
            conflicts: entry.conflicts.clone(),
            provides: entry.provides.clone(),
            replaces: entry.replaces.clone(),
        },
    })
}

/// The largest keyring file read for its checksum (the real one is about
/// 1.3 MB).
pub const MAX_PACKAGE_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Why the downloaded file, or its `.sig`, did not pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileProblem {
    Missing,
    /// A symbolic link where the file must be: never followed.
    Link,
    NotRegular,
    /// Not owned by the expected user (root in production).
    Owner {
        found: u32,
        expected: u32,
    },
    /// Writable by its group or by others.
    Writable,
    TooLarge,
    /// Its sha256 is not the `%SHA256SUM%` of the entry.
    ChecksumMismatch,
    /// Its `.PKGINFO` cannot be read: not one zstd frame, no `.PKGINFO` or
    /// two, a line or relation not understood, a bound hit.
    PackageInfoUnreadable,
    /// Its `.PKGINFO` names another package or version than the entry, or
    /// other relations: not the package the entry describes.
    PackageInfoMismatch,
    Io(io::ErrorKind),
    /// The `.sig` could not be written.
    SignatureNotWritten(io::ErrorKind),
}

impl KeyringPlan {
    /// The key pacman asked to import.
    pub fn key(&self) -> &MissingKey {
        &self.key
    }

    /// The keyring version offered, as its entry says it.
    pub fn offered(&self) -> &ShownText {
        &self.offered
    }

    /// The keyring version installed when it was planned, as the local
    /// database said it.
    pub fn installed(&self) -> &ShownText {
        &self.installed
    }

    /// The entry's `%SHA256SUM%`, in lowercase hex.
    pub fn sha256_hex(&self) -> String {
        self.sha256.to_hex()
    }

    /// Whether it was planned for the transaction `id`.
    pub fn is_for(&self, id: &TransactionId) -> bool {
        self.steps == KeyringUpdate::new(id)
    }

    /// The download into the transaction's own cache (no refresh).
    pub fn download_step(&self) -> Argv {
        self.steps.download_step()
    }

    /// The install of the checked file, with its `.sig` beside it.
    pub fn install_step(&self) -> Argv {
        self.steps.install_step(&self.file)
    }

    /// The folder [`download_step`](Self::download_step) fills, which the
    /// helper creates and opens for the file checks (root, 0711: see
    /// [`HelperCacheDir`]).
    pub fn cache_dir(&self) -> &HelperCacheDir {
        self.steps.cache_dir()
    }

    /// The fallback for a later failure of this plan (a file check, the
    /// download or the install), with its key.
    pub fn fallback(&self, reason: FallbackReason) -> Fallback {
        Fallback {
            reason,
            key: self.key.clone(),
        }
    }

    /// The checks before `-U`, in `cache`, the opened cache folder: the file
    /// the entry names, opened without following a link, must be a regular
    /// file owned by root and not writable by others; its sha256, computed
    /// on that same handle within [`MAX_PACKAGE_FILE_BYTES`], must be the
    /// entry's; and its `.PKGINFO`, read on that handle again, must give the
    /// entry's name, version (byte for byte, as libalpm compares them) and
    /// relation lists (in any order).
    pub fn check_file(&self, cache: &impl AsFd) -> Result<(), Fallback> {
        self.check_file_owned_by(cache, ROOT_UID)
    }

    /// [`check_file`](Self::check_file) with the file held to `root`'s
    /// owner: root, except in a debug build's sandbox, the only
    /// [`HelperRoot`] owned by another uid.
    pub fn check_file_under(&self, cache: &impl AsFd, root: &HelperRoot) -> Result<(), Fallback> {
        self.check_file_owned_by(cache, root.owner())
    }

    /// [`check_file`](Self::check_file) with the owner as a parameter:
    /// private, so only a test or a [`HelperRoot`] can name another than
    /// root.
    fn check_file_owned_by(&self, cache: &impl AsFd, owner: u32) -> Result<(), Fallback> {
        let checked = check_package_file(
            cache,
            &self.file,
            owner,
            &self.sha256,
            MAX_PACKAGE_FILE_BYTES,
        )
        .and_then(|file| self.check_package_info(file, pkginfo::Limits::default()));
        checked.map_err(|problem| self.fallback(FallbackReason::File(problem)))
    }

    /// Reads `.PKGINFO` from the start of the checked handle and compares it
    /// with the entry.
    fn check_package_info(&self, file: File, limits: pkginfo::Limits) -> Result<(), FileProblem> {
        let mut file = file;
        file.rewind().map_err(|why| FileProblem::Io(why.kind()))?;
        let info = pkginfo::read(file.take(MAX_PACKAGE_FILE_BYTES), limits)
            .ok_or(FileProblem::PackageInfoUnreadable)?;
        if self.describes(&info) {
            Ok(())
        } else {
            Err(FileProblem::PackageInfoMismatch)
        }
    }

    /// Whether `info` is the package the entry described: what libalpm's
    /// `load_packages` compares for a plain `-S`.
    fn describes(&self, info: &PackageInfo) -> bool {
        let same = |a: &[Depend], b: &[Depend]| {
            a.len() == b.len()
                && a.iter().all(|item| {
                    let count = |list: &[Depend]| list.iter().filter(|x| *x == item).count();
                    count(a) == count(b)
                })
        };
        let wanted = &self.relations;
        info.name == ARCH_KEYRING.name
            && info.version == self.offered.as_str()
            && same(&info.depends, &wanted.depends)
            && same(&info.conflicts, &wanted.conflicts)
            && same(&info.provides, &wanted.provides)
            && same(&info.replaces, &wanted.replaces)
    }

    /// Writes `<file>.sig` in `cache` from the entry's `%PGPSIG%`, so `-U`
    /// verifies the file (pacman's `LocalFileSigLevel` checks a signature
    /// that is present). Beside its final name first, created exclusively
    /// without following a link, 0644, then renamed over it.
    pub fn write_signature(&self, cache: &impl AsFd) -> Result<(), Fallback> {
        write_signature_file(cache, &self.file, &self.signature)
            .map_err(|problem| self.fallback(FallbackReason::File(problem)))
    }
}

/// The file checks of [`KeyringPlan::check_file`] up to the checksum, with
/// the size bound as a parameter; the checked handle, for `.PKGINFO`.
fn check_package_file(
    cache: &impl AsFd,
    file: &PackageFileName,
    owner: u32,
    expected: &Sha256Hex,
    max_bytes: u64,
) -> Result<File, FileProblem> {
    let fd = rustix::fs::openat(
        cache,
        file.as_str(),
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|errno| match errno {
        Errno::NOENT => FileProblem::Missing,
        Errno::LOOP => FileProblem::Link,
        other => FileProblem::Io(io::Error::from(other).kind()),
    })?;
    let stat = rustix::fs::fstat(&fd).map_err(|e| FileProblem::Io(io::Error::from(e).kind()))?;
    if !FileType::from_raw_mode(stat.st_mode).is_file() {
        return Err(FileProblem::NotRegular);
    }
    owned_and_not_writable(&stat, owner).map_err(|why| match why {
        Untrusted::Owner => FileProblem::Owner {
            found: stat.st_uid,
            expected: owner,
        },
        Untrusted::Writable => FileProblem::Writable,
    })?;
    if stat.st_size as u64 > max_bytes {
        return Err(FileProblem::TooLarge);
    }
    let mut hasher = Sha256::new();
    let file = File::from(fd);
    let mut reader = (&file).take(max_bytes + 1);
    let mut buffer = [0u8; 64 * 1024];
    let mut read = 0u64;
    loop {
        let n = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
            Err(why) => return Err(FileProblem::Io(why.kind())),
        };
        read += n as u64;
        if read > max_bytes {
            return Err(FileProblem::TooLarge);
        }
        hasher.update(&buffer[..n]);
    }
    if hasher.finalize().as_slice() != expected.as_bytes() {
        return Err(FileProblem::ChecksumMismatch);
    }
    Ok(file)
}

/// [`KeyringPlan::write_signature`].
fn write_signature_file(
    cache: &impl AsFd,
    file: &PackageFileName,
    signature: &PgpSignature,
) -> Result<(), FileProblem> {
    let failed = |errno: Errno| FileProblem::SignatureNotWritten(io::Error::from(errno).kind());
    let name = format!("{file}.sig");
    let temp = format!(".{name}.tmp-{}", std::process::id());
    match rustix::fs::unlinkat(cache, &temp, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(errno) => return Err(failed(errno)),
    }
    let fd = rustix::fs::openat(
        cache,
        &temp,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o644),
    )
    .map_err(failed)?;
    let result = (|| {
        // The mode asked for, whatever the umask.
        rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o644)).map_err(failed)?;
        let mut out = File::from(fd);
        out.write_all(&signature.0)
            .and_then(|()| out.sync_all())
            .map_err(|why| FileProblem::SignatureNotWritten(why.kind()))?;
        rustix::fs::renameat(cache, &temp, cache, &name).map_err(failed)
    })();
    if result.is_err() {
        let _ = rustix::fs::unlinkat(cache, &temp, AtFlags::empty());
    }
    result
}
