//! Signatures checked without root (`net` feature): `gpgv` against
//! pacman's keyring, and the key lists of `/usr/share/pacman/keyrings/`.
//! Two checks use it, by the same rule ([`verify_sealed`]): a refreshed
//! sync database's ([`verify_db`], `refresh.rs`) and the AppStream
//! package's (`appstream_fetch`).
//!
//! - **The inputs are sealed.** The data and the signature are each copied
//!   into a `memfd` sealed against writing, growing and shrinking (and
//!   against new seals) before `gpgv` sees them: the bytes it checks are
//!   the bytes used afterwards ([`Sealed::is_sealed`]).
//! - **`gpgv`** runs once per check ([`GPGV_VERIFY`], through the process
//!   seam): the data on stdin, the signature at descriptor 3,
//!   `pubring.gpg` only. Its verdict is its status lines, read as a
//!   whitelist ([`parse_status`]): exit 0; exactly one `NEWSIG` (bare, or
//!   with the signer's user id as its one argument, no whitespace in it),
//!   one `GOODSIG` and one `VALIDSIG`; no other line but `KEY_CONSIDERED`
//!   and `SIG_ID`; the `GOODSIG` key id the end of the signing key's
//!   fingerprint (`VALIDSIG`'s first field); the primary key's fingerprint
//!   (its tenth) 40 hex digits; the signature's expiry (its fourth) none or
//!   later than now. Anything else, an unknown line included, refuses.
//!   Nothing gpgv prints reaches a report.
//! - **Revoked keys.** `gpgv` reads no trust database, so a key pacman
//!   disabled is still in `pubring.gpg`. Every `*-revoked` list of
//!   `/usr/share/pacman/keyrings/` is read (the folder opened by the
//!   descriptor chain of `HelperRoot`, each file without following a link,
//!   regular, root's and not writable by others, at most
//!   [`MAX_LIST_BYTES`], empty or one 40-digit fingerprint per line, else
//!   the check refuses): the signing key and its primary key must be in none.
//! - **Trusted keys.** `pubring.gpg` also holds a key root added without
//!   signing it locally, which pacman's `TrustedOnly` refuses and gpgv
//!   takes. So the primary key must be in a `*-trusted` list of the same
//!   folder, read by the same rules ([`read_trusted`]): the keys
//!   `pacman-key --populate` signs locally. The trust digit of a line is not
//!   read, as `--populate` signs every key listed. `TrustAll` gets the same
//!   rule: the store has no trust database, so it is stricter than pacman
//!   there, never laxer.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{FileType, MemfdFlags, Mode, OFlags, SealFlags};

use crate::helper::root::HelperRoot;
use crate::process::{CallInput, Exec, ExitKind, GPGV_VERIFY};

/// pacman's keyring lists, the trusted and revoked ones among them.
pub const KEYRINGS_DIR: &str = "/usr/share/pacman/keyrings";
/// The suffix of a revoked-keys list.
const REVOKED_SUFFIX: &[u8] = b"-revoked";
/// The suffix of a trusted-keys list.
const TRUSTED_SUFFIX: &[u8] = b"-trusted";
/// The largest key list read (Arch's are under 4 KiB).
pub const MAX_LIST_BYTES: u64 = 64 * 1024;
/// The most names of the folder looked at.
const MAX_KEYRING_ENTRIES: usize = 256;

/// The seals every input carries.
const SEALS: SealFlags = SealFlags::WRITE
    .union(SealFlags::GROW)
    .union(SealFlags::SHRINK)
    .union(SealFlags::SEAL);

/// Bytes in a sealed `memfd`.
#[derive(Debug)]
pub struct Sealed(OwnedFd);

impl Sealed {
    /// `bytes`, copied into a new `memfd` (close-on-exec) and sealed.
    pub fn new(name: &str, bytes: &[u8]) -> io::Result<Self> {
        let fd = rustix::fs::memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        let mut written = 0;
        while written < bytes.len() {
            match rustix::io::write(&fd, &bytes[written..]) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
                Ok(count) => written += count,
                Err(rustix::io::Errno::INTR) => {}
                Err(errno) => return Err(errno.into()),
            }
        }
        rustix::fs::fcntl_add_seals(&fd, SEALS)?;
        Ok(Self(fd))
    }

    /// The seals are all there.
    pub fn is_sealed(&self) -> bool {
        rustix::fs::fcntl_get_seals(&self.0).is_ok_and(|seals| seals.contains(SEALS))
    }

    /// A reader from its first byte, by `pread`: the descriptor's offset is
    /// neither read nor moved.
    pub fn reader(&self) -> SealedReader<'_> {
        SealedReader {
            fd: self.0.as_fd(),
            offset: 0,
        }
    }

    /// A descriptor for gpgv's input.
    pub fn input(&self) -> io::Result<OwnedFd> {
        self.0.try_clone()
    }
}

pub struct SealedReader<'a> {
    fd: BorrowedFd<'a>,
    offset: u64,
}

impl Read for SealedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = rustix::io::pread(self.fd, buf, self.offset)?;
        self.offset += count as u64;
        Ok(count)
    }
}

/// A v4 key's fingerprint: 40 hexadecimal digits, upper case.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Fingerprint(String);

impl Fingerprint {
    pub fn parse(text: &str) -> Option<Self> {
        (text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| Self(text.to_ascii_uppercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Who signed, as gpgv's `VALIDSIG` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedBy {
    /// The key that made the signature (a subkey, for Arch's packagers).
    pub signing: Fingerprint,
    /// Its primary key.
    pub primary: Fingerprint,
}

/// gpgv's status lines, read as the module says. `now` is in seconds since
/// the epoch.
pub fn parse_status(status: ExitKind, stdout: &[u8], now: u64) -> Option<SignedBy> {
    if status != ExitKind::Code(0) {
        return None;
    }
    let text = std::str::from_utf8(stdout).ok()?;
    let text = text.strip_suffix('\n')?;
    let (mut newsigs, mut goodsigs, mut validsigs) = (0, 0, 0);
    let (mut goodsig, mut validsig) = (None, None);
    for line in text.split('\n') {
        let rest = line.strip_prefix("[GNUPG:] ")?;
        let (keyword, argument) = match rest.split_once(' ') {
            Some((keyword, args)) => (keyword, Some(args)),
            None => (rest, None),
        };
        let args = argument.unwrap_or("");
        match keyword {
            // gpg 2.4 adds the signer's user id when the signature carries
            // one: at most one argument, which has no whitespace.
            "NEWSIG"
                if argument.is_none_or(|signer| {
                    !signer.is_empty() && !signer.contains(char::is_whitespace)
                }) =>
            {
                newsigs += 1
            }
            "GOODSIG" => {
                goodsigs += 1;
                goodsig = Some(args);
            }
            "VALIDSIG" => {
                validsigs += 1;
                validsig = Some(args);
            }
            "KEY_CONSIDERED" | "SIG_ID" => {}
            _ => return None,
        }
    }
    if (newsigs, goodsigs, validsigs) != (1, 1, 1) {
        return None;
    }
    let key_id = goodsig?.split(' ').next()?;
    let fields: Vec<&str> = validsig?.split(' ').collect();
    let [signing, _date, _timestamp, expiry, _version, _reserved, _pubkey, _hash, _class, primary, ..] =
        fields.as_slice()
    else {
        return None;
    };
    let signing = Fingerprint::parse(signing)?;
    let primary = Fingerprint::parse(primary)?;
    let key_id_ok = key_id.len() == 16
        && key_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        && signing.as_str().ends_with(&key_id.to_ascii_uppercase());
    if !key_id_ok {
        return None;
    }
    let expiry_ok = *expiry == "0"
        || (expiry.bytes().all(|byte| byte.is_ascii_digit())
            && expiry.parse::<u64>().is_ok_and(|at| at > now));
    expiry_ok.then_some(SignedBy { signing, primary })
}

/// Every `*-revoked` list of [`KEYRINGS_DIR`] under `trust`, as the module
/// says; `None` when one cannot be trusted or read, or the folder is not
/// there.
pub fn read_revoked(trust: &HelperRoot) -> Option<HashSet<Fingerprint>> {
    let mut revoked = HashSet::new();
    for_each_list(trust, REVOKED_SUFFIX, |text| {
        if text.is_empty() {
            return Some(());
        }
        for line in text.strip_suffix('\n').unwrap_or(text).split('\n') {
            revoked.insert(Fingerprint::parse(line)?);
        }
        Some(())
    })?;
    Some(revoked)
}

/// Every `*-trusted` list of [`KEYRINGS_DIR`] under `trust`, read by the
/// rules of [`read_revoked`] for the files; each line is blank, a comment
/// (`#` first, as `pacman-key` skips both) or `<fingerprint>:<digits>:`,
/// the digits not read. `None` when a list cannot be trusted or read, a line
/// is anything else, the folder is not there, or no key is trusted at all.
pub fn read_trusted(trust: &HelperRoot) -> Option<HashSet<Fingerprint>> {
    let mut trusted = HashSet::new();
    for_each_list(trust, TRUSTED_SUFFIX, |text| {
        for line in text.strip_suffix('\n').unwrap_or(text).split('\n') {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (fingerprint, rest) = line.split_once(':')?;
            let level = rest.strip_suffix(':')?;
            if level.is_empty() || !level.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            trusted.insert(Fingerprint::parse(fingerprint)?);
        }
        Some(())
    })?;
    (!trusted.is_empty()).then_some(trusted)
}

/// Calls `each` with the text of every list of [`KEYRINGS_DIR`] whose name
/// ends with `suffix`, at most [`MAX_KEYRING_ENTRIES`] names looked at;
/// `None` as soon as one cannot be read or `each` refuses one.
fn for_each_list(
    trust: &HelperRoot,
    suffix: &[u8],
    mut each: impl FnMut(&str) -> Option<()>,
) -> Option<()> {
    let dir = trust.open_dir(Path::new(KEYRINGS_DIR)).ok()?;
    let mut entries = rustix::fs::Dir::read_from(&dir).ok()?;
    let mut seen = 0;
    while let Some(entry) = entries.read() {
        let entry = entry.ok()?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        seen += 1;
        if seen > MAX_KEYRING_ENTRIES {
            return None;
        }
        if !name.ends_with(suffix) {
            continue;
        }
        let text = read_list(&dir, OsStr::from_bytes(name), trust.owner())?;
        each(&text)?;
    }
    Some(())
}

/// One list: opened from `dir` without following a link, a regular file of
/// `owner`'s not writable by others, at most [`MAX_LIST_BYTES`], text.
fn read_list(dir: &OwnedFd, name: &OsStr, owner: u32) -> Option<String> {
    let fd = rustix::fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let stat = rustix::fs::fstat(&fd).ok()?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || owned_and_not_writable(&stat, owner).is_err()
        || stat.st_size as u64 > MAX_LIST_BYTES
    {
        return None;
    }
    let mut text = String::new();
    File::from(fd)
        .take(MAX_LIST_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= MAX_LIST_BYTES).then_some(text)
}

/// Why a database is not taken (`refresh.rs`): fixed words for the report,
/// never gpgv's text, a key or a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbSigFault {
    /// Its repository needs a signature and the server has none (404).
    Missing,
    /// gpgv did not say exactly one good signature.
    Bad,
    /// A good signature by a key in no `*-trusted` list.
    Untrusted,
    /// A good signature by a key in a `*-revoked` list.
    Revoked,
    /// The check could not be made: no trusted root, a key list that cannot
    /// be read or trusts nothing, gpgv that cannot run.
    Unavailable,
}

impl DbSigFault {
    /// A fixed word, for a report.
    pub fn word(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Bad => "bad",
            Self::Untrusted => "untrusted",
            Self::Revoked => "revoked",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Checks a database's signature (module docs): `data` and `signature`
/// sealed, then [`verify_sealed`] under `trust` (`None`: nothing can be
/// trusted, so nothing is). The caller writes the very bytes it gave here.
pub fn verify_db(
    exec: &Exec,
    data: &[u8],
    signature: &[u8],
    trust: Option<&HelperRoot>,
    now: u64,
) -> Result<SignedBy, DbSigFault> {
    let trust = trust.ok_or(DbSigFault::Unavailable)?;
    let sealed = |name, bytes| Sealed::new(name, bytes).map_err(|_| DbSigFault::Unavailable);
    let data = sealed("hyprnux-store-db", data)?;
    let signature = sealed("hyprnux-store-db-sig", signature)?;
    verify_sealed(exec, &data, &signature, trust, now)
}

/// The rule both checks share (module docs), on sealed inputs: gpgv once,
/// then the primary key in a trusted list and neither key in a revoked
/// list, the lists read under `trust`. Never [`DbSigFault::Missing`].
pub fn verify_sealed(
    exec: &Exec,
    data: &Sealed,
    signature: &Sealed,
    trust: &HelperRoot,
    now: u64,
) -> Result<SignedBy, DbSigFault> {
    let input = CallInput {
        stdin: data.input().map_err(|_| DbSigFault::Unavailable)?,
        fd3: signature.input().map_err(|_| DbSigFault::Unavailable)?,
    };
    let output = exec
        .run_with_input(&GPGV_VERIFY, input)
        .map_err(|_| DbSigFault::Unavailable)?;
    let signed = parse_status(output.status, &output.stdout, now).ok_or(DbSigFault::Bad)?;
    let trusted = read_trusted(trust).ok_or(DbSigFault::Unavailable)?;
    if !trusted.contains(&signed.primary) {
        return Err(DbSigFault::Untrusted);
    }
    let revoked = read_revoked(trust).ok_or(DbSigFault::Unavailable)?;
    if revoked.contains(&signed.signing) || revoked.contains(&signed.primary) {
        return Err(DbSigFault::Revoked);
    }
    Ok(signed)
}
