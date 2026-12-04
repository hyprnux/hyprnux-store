//! The keyring repair's checks (`docs/architecture.md` section 2a): when a
//! key is missing although `archlinux-keyring` is already current, the
//! system's keys are reloaded from the installed key packages
//! (`pacman-key --populate archlinux hyprnux`, what each package's own
//! install script runs), after the person's consent.
//!
//! Nothing here starts a process: it reads the shipped key files by
//! descriptor, parses them and the listing `gpg --show-keys` gave of them,
//! and names the fixed root calls ([`crate::process::ROOT_CALLS`]) the
//! helper runs. No value read here is ever put in an argv: fingerprints,
//! versions and checksums are compared, sealed in the offer and shown,
//! never passed to a program.
//!
//! What a key package must hold before anything is offered:
//!
//! - `<name>.gpg`, `<name>-trusted` and `<name>-revoked` in
//!   `/usr/share/pacman/keyrings`, each a regular file of root (not a
//!   link), with no group or other write, within its bound;
//! - `<name>-trusted`: at least one and at most [`TRUSTED_LINES_MAX`]
//!   lines, each blank, a `#` comment, or `<40 upper-case hex>:<trust>:`
//!   with the package's own ownertrust ([`KeyringName::ownertrust`]);
//! - `<name>-revoked`: at most [`REVOKED_LINES_MAX`] lines, each blank or
//!   40 upper-case hex digits, none of them trusted;
//! - every trusted fingerprint a **primary** key of `<name>.gpg`, by the
//!   colon listing: the `fpr` after a `pub`, never one after a `sub`. A
//!   subkey or an absent key refuses: `--populate` signs every trusted
//!   fingerprint, so a subkey must never reach it.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::os::fd::AsFd;
use std::path::Path;

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{FileType, Mode, OFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::helper::root::{check_dir, open_dir_at, HelperRoot};
use crate::hex::hex;
use crate::process::{
    Output, RootCall, GPG_SHOW_ARCHLINUX, GPG_SHOW_HYPRNUX, KEYRING_CHECK_ARCHLINUX,
    KEYRING_CHECK_HYPRNUX,
};

/// Where the key packages put their files, as the system names it.
pub const KEYRINGS_DIR: &str = "/usr/share/pacman/keyrings";

/// pacman's keyring, as the system names it.
pub const GNUPG_DIR: &str = "/etc/pacman.d/gnupg";

/// The most lines a `-trusted` file holds.
pub const TRUSTED_LINES_MAX: usize = 64;

/// The most lines a `-revoked` file holds (Arch's has about 40).
pub const REVOKED_LINES_MAX: usize = 4096;

/// The largest `-trusted` or `-revoked` file read.
pub const LIST_FILE_MAX: u64 = 1024 * 1024;

/// The largest `<name>.gpg` read for its checksum (Arch's is about 2 MB).
pub const KEY_FILE_MAX: u64 = 16 * 1024 * 1024;

/// The most names read in `private-keys-v1.d` for a `.key`.
const PRIVATE_ENTRIES_MAX: usize = 4096;

/// The most primary keys a listing may give.
pub const PRIMARIES_MAX: usize = 1024;

/// A key package the repair reloads: a closed set, never a name read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyringName {
    Archlinux,
    Hyprnux,
}

impl KeyringName {
    /// Arch's first: `--populate` takes them in this order.
    pub const ALL: [KeyringName; 2] = [Self::Archlinux, Self::Hyprnux];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Archlinux => "archlinux",
            Self::Hyprnux => "hyprnux",
        }
    }

    /// The package that ships it.
    pub const fn package(self) -> &'static str {
        match self {
            Self::Archlinux => "archlinux-keyring",
            Self::Hyprnux => "hyprnux-keyring",
        }
    }

    /// The ownertrust its `-trusted` lines carry, as each package ships
    /// it: Arch's `4` (full), Hyprnux's `3` (marginal: its keys sign
    /// packages and never make another key valid). Any other refuses.
    pub const fn ownertrust(self) -> u8 {
        match self {
            Self::Archlinux => b'4',
            Self::Hyprnux => b'3',
        }
    }

    /// The listing of its `.gpg` in the throwaway folder.
    pub const fn show_call(self) -> RootCall {
        match self {
            Self::Archlinux => GPG_SHOW_ARCHLINUX,
            Self::Hyprnux => GPG_SHOW_HYPRNUX,
        }
    }

    /// The check of pacman's keyring against its lists, after the populate.
    pub const fn check_call(self) -> RootCall {
        match self {
            Self::Archlinux => KEYRING_CHECK_ARCHLINUX,
            Self::Hyprnux => KEYRING_CHECK_HYPRNUX,
        }
    }

    fn file(self, suffix: &str) -> String {
        format!("{}{suffix}", self.as_str())
    }
}

/// A fingerprint as the key files and gpg's listing write it: 40
/// upper-case hex digits.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fingerprint(String);

impl Fingerprint {
    pub fn parse(text: &[u8]) -> Option<Self> {
        (text.len() == 40 && text.iter().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')))
            .then(|| Self(String::from_utf8_lossy(text).into_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why the repair is not offered, or not run. Its code is the helper's
/// ([`RepairProblem::is_key_files`]); the reason goes to stderr only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepairProblem {
    /// A key package is not installed: the repair needs both (the check
    /// script ships with `hyprnux-keyring`).
    NotInstalled(KeyringName),
    /// The local database could not be read.
    LocalDb(String),
    /// pacman's keyring is not set up (no folder, no public keyring, no
    /// local master key): never `--init`, the plain fallback.
    NotInitialised,
    /// `pacman -Qkk` of the key packages did not exit 0, or did not run.
    PackageCheck(String),
    /// A key file failed its file checks.
    File { file: String, why: String },
    /// A `-trusted` line that is not a fingerprint at the package's
    /// ownertrust, a file over its bounds, or one with no key.
    TrustedList { file: String, line: usize },
    /// A `-revoked` line that is not a fingerprint, or a file over its
    /// bound.
    RevokedList { file: String, line: usize },
    /// A fingerprint both trusted and revoked.
    TrustedAndRevoked(Fingerprint),
    /// `gpg --show-keys` did not run, failed, or gave a listing not read.
    Listing(String),
    /// A trusted fingerprint that is not a primary key of its `.gpg`.
    NotPrimary(Fingerprint),
}

impl RepairProblem {
    /// `keyring_files`: a shipped file is not what its package holds, or
    /// would trust a subkey. Anything else is `keyring_fallback`.
    pub fn is_key_files(&self) -> bool {
        !matches!(
            self,
            Self::NotInstalled(_) | Self::LocalDb(_) | Self::NotInitialised
        )
    }
}

/// One key package's files as root read them: their sha256 and the
/// trusted fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFiles {
    pub name: KeyringName,
    pub gpg: String,
    pub trusted_sha256: String,
    pub revoked_sha256: String,
    pub trusted: Vec<Fingerprint>,
}

/// Reads `name`'s three files by descriptor from [`KEYRINGS_DIR`] (opened
/// from `/` down, [`HelperRoot::open_dir`]) and parses its lists.
pub fn read_key_files(root: &HelperRoot, name: KeyringName) -> Result<KeyFiles, RepairProblem> {
    let dir = root
        .open_dir(Path::new(KEYRINGS_DIR))
        .map_err(|why| RepairProblem::File {
            file: KEYRINGS_DIR.to_string(),
            why: why.to_string(),
        })?;
    let read = |suffix: &str, max: u64| {
        let file = name.file(suffix);
        read_root_file(&dir, &file, root.owner(), max)
            .map_err(|why| RepairProblem::File { file, why })
    };
    let gpg = read(".gpg", KEY_FILE_MAX)?;
    let trusted_bytes = read("-trusted", LIST_FILE_MAX)?;
    let revoked_bytes = read("-revoked", LIST_FILE_MAX)?;
    let trusted = parse_trusted(&trusted_bytes, name)?;
    let revoked = parse_revoked(&revoked_bytes, name)?;
    if let Some(both) = trusted.iter().find(|fpr| revoked.contains(fpr)) {
        return Err(RepairProblem::TrustedAndRevoked(both.clone()));
    }
    Ok(KeyFiles {
        name,
        gpg: hex(&Sha256::digest(&gpg)),
        trusted_sha256: hex(&Sha256::digest(&trusted_bytes)),
        revoked_sha256: hex(&Sha256::digest(&revoked_bytes)),
        trusted,
    })
}

/// `name` in `dir`, opened without following a link: a regular file of
/// `owner`, no group or other write, at most `max` bytes, read on that
/// handle.
fn read_root_file(dir: &impl AsFd, name: &str, owner: u32, max: u64) -> Result<Vec<u8>, String> {
    let fd = rustix::fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|errno| match errno {
        Errno::NOENT => "missing".to_string(),
        Errno::LOOP => "a link".to_string(),
        other => other.to_string(),
    })?;
    let stat = rustix::fs::fstat(&fd).map_err(|errno| errno.to_string())?;
    if !FileType::from_raw_mode(stat.st_mode).is_file() {
        return Err("not a regular file".to_string());
    }
    owned_and_not_writable(&stat, owner).map_err(|why| format!("{why:?}"))?;
    if stat.st_size as u64 > max {
        return Err("too large".to_string());
    }
    let mut bytes = Vec::new();
    (&File::from(fd))
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| why.to_string())?;
    if bytes.len() as u64 > max {
        return Err("too large".to_string());
    }
    Ok(bytes)
}

/// The lines of a list file: split on `\n`, the empty one after a final
/// newline left out.
fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut lines: Vec<&[u8]> = bytes.split(|&b| b == b'\n').collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

/// `<name>-trusted`, as the module says: its fingerprints, in order.
pub fn parse_trusted(bytes: &[u8], name: KeyringName) -> Result<Vec<Fingerprint>, RepairProblem> {
    let refuse = |line: usize| RepairProblem::TrustedList {
        file: name.file("-trusted"),
        line,
    };
    let lines = lines(bytes);
    if lines.len() > TRUSTED_LINES_MAX {
        return Err(refuse(TRUSTED_LINES_MAX + 1));
    }
    let mut trusted: Vec<Fingerprint> = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        let fpr = match line {
            [fpr @ .., b':', trust, b':'] if fpr.len() == 40 && *trust == name.ownertrust() => {
                Fingerprint::parse(fpr)
            }
            _ => None,
        }
        .ok_or_else(|| refuse(at + 1))?;
        if trusted.contains(&fpr) {
            return Err(refuse(at + 1));
        }
        trusted.push(fpr);
    }
    if trusted.is_empty() {
        return Err(refuse(0));
    }
    Ok(trusted)
}

/// `<name>-revoked`, as the module says: its fingerprints (none is fine).
pub fn parse_revoked(bytes: &[u8], name: KeyringName) -> Result<Vec<Fingerprint>, RepairProblem> {
    let refuse = |line: usize| RepairProblem::RevokedList {
        file: name.file("-revoked"),
        line,
    };
    let lines = lines(bytes);
    if lines.len() > REVOKED_LINES_MAX {
        return Err(refuse(REVOKED_LINES_MAX + 1));
    }
    let mut revoked = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if line.is_empty() {
            continue;
        }
        revoked.push(Fingerprint::parse(line).ok_or_else(|| refuse(at + 1))?);
    }
    Ok(revoked)
}

/// The primary keys of a `gpg --with-colons --show-keys` listing: the
/// `fpr` record right after each `pub`. A `sub`'s `fpr` is a subkey's,
/// never counted. A secret key, a `pub` with no `fpr`, a malformed `fpr`
/// or more than [`PRIMARIES_MAX`] keys refuses.
pub fn primary_fingerprints(listing: &[u8]) -> Result<BTreeSet<Fingerprint>, RepairProblem> {
    #[derive(PartialEq)]
    enum Next {
        Nothing,
        Primary,
        Subkey,
    }
    let refuse = |why: &str| Err(RepairProblem::Listing(why.to_string()));
    let mut primaries = BTreeSet::new();
    let mut next = Next::Nothing;
    for line in lines(listing) {
        let mut fields = line.split(|&b| b == b':');
        let record = fields.next().unwrap_or_default();
        match record {
            b"pub" => {
                if next == Next::Primary {
                    return refuse("a primary key with no fingerprint");
                }
                next = Next::Primary;
            }
            b"sub" => {
                if next == Next::Primary {
                    return refuse("a primary key with no fingerprint");
                }
                next = Next::Subkey;
            }
            b"sec" | b"ssb" => return refuse("a secret key"),
            b"fpr" => {
                let Some(fpr) = fields.nth(8).and_then(Fingerprint::parse) else {
                    return refuse("a fingerprint not read");
                };
                if next == Next::Primary {
                    primaries.insert(fpr);
                    if primaries.len() > PRIMARIES_MAX {
                        return refuse("too many keys");
                    }
                }
                next = Next::Nothing;
            }
            _ => {}
        }
    }
    if next == Next::Primary {
        return refuse("a primary key with no fingerprint");
    }
    Ok(primaries)
}

/// Every trusted fingerprint is a primary key of the listing.
pub fn check_primaries(
    trusted: &[Fingerprint],
    primaries: &BTreeSet<Fingerprint>,
) -> Result<(), RepairProblem> {
    match trusted.iter().find(|fpr| !primaries.contains(*fpr)) {
        Some(not_primary) => Err(RepairProblem::NotPrimary(not_primary.clone())),
        None => Ok(()),
    }
}

/// Whether pacman's keyring is set up: [`GNUPG_DIR`] opened from `/` down
/// (root's, no group or other write, no link), a non-empty public keyring
/// (`pubring.kbx` or `pubring.gpg`, regular, not a link) and at least one
/// `.key` in `private-keys-v1.d` (the local master key `--init` made).
/// Only names are read there, never a key.
pub fn check_initialised(root: &HelperRoot) -> Result<(), RepairProblem> {
    let dir = root
        .open_dir(Path::new(GNUPG_DIR))
        .map_err(|_| RepairProblem::NotInitialised)?;
    let public = ["pubring.kbx", "pubring.gpg"].into_iter().any(|name| {
        rustix::fs::statat(&dir, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|st| {
            FileType::from_raw_mode(st.st_mode).is_file()
                && st.st_size > 0
                && owned_and_not_writable(&st, root.owner()).is_ok()
        })
    });
    if !public {
        return Err(RepairProblem::NotInitialised);
    }
    let here = Path::new(GNUPG_DIR).join("private-keys-v1.d");
    let private = open_dir_at(&dir, OsStr::new("private-keys-v1.d"), &here)
        .and_then(|private| check_dir(&private, &here, root.owner()).map(|_| private))
        .map_err(|_| RepairProblem::NotInitialised)?;
    let mut entries =
        rustix::fs::Dir::read_from(&private).map_err(|_| RepairProblem::NotInitialised)?;
    let mut seen = 0usize;
    while let Some(entry) = entries.read() {
        let Ok(entry) = entry else {
            return Err(RepairProblem::NotInitialised);
        };
        if entry.file_name().to_bytes().ends_with(b".key") {
            return Ok(());
        }
        seen += 1;
        if seen > PRIVATE_ENTRIES_MAX {
            break;
        }
    }
    Err(RepairProblem::NotInitialised)
}

/// What the check script's run says: good only when it exited 0 and
/// printed nothing on stdout (each finding is a line there).
pub fn check_passed(output: &Output) -> bool {
    output.status.is_success() && output.stdout.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "BF3FA18AE63F226028A83A2E3DA59F85B9821E2C";
    const B: &str = "8058B924401800E3F8869011FDE391957689592E";

    fn fpr(text: &str) -> Fingerprint {
        Fingerprint::parse(text.as_bytes()).unwrap()
    }

    #[test]
    fn a_trusted_list_holds_fingerprints_at_the_package_ownertrust() {
        let hyprnux = format!("# keys\n\n{A}:3:\n");
        assert_eq!(
            parse_trusted(hyprnux.as_bytes(), KeyringName::Hyprnux),
            Ok(vec![fpr(A)])
        );
        let arch = format!("{A}:4:\n{B}:4:");
        assert_eq!(
            parse_trusted(arch.as_bytes(), KeyringName::Archlinux),
            Ok(vec![fpr(A), fpr(B)])
        );
        let lower = A.to_lowercase();
        let short = &A[..39];
        for bad in [
            format!("{lower}:3:\n"),
            format!("{short}:3:\n"),
            format!("{A}0:3:\n"),
            format!("{A}:4:\n"),
            format!("{A}:3:x\n"),
            format!("{A}:3\n"),
            format!(" {A}:3:\n"),
            format!("{A}:3:\r\n"),
            format!("{A}:3:\n{A}:3:\n"),
            "\n# none\n".to_string(),
            String::new(),
            format!("{A}:3:\n").repeat(1) + &"#\n".repeat(TRUSTED_LINES_MAX),
        ] {
            assert!(
                parse_trusted(bad.as_bytes(), KeyringName::Hyprnux).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_revoked_list_holds_bare_fingerprints() {
        assert_eq!(parse_revoked(b"", KeyringName::Hyprnux), Ok(vec![]));
        let two = format!("{A}\n\n{B}\n");
        assert_eq!(
            parse_revoked(two.as_bytes(), KeyringName::Archlinux),
            Ok(vec![fpr(A), fpr(B)])
        );
        for bad in [
            format!("{A}:3:\n"),
            format!("# {A}\n"),
            A.to_lowercase(),
            format!("{A}\n").repeat(REVOKED_LINES_MAX + 1),
        ] {
            assert!(
                parse_revoked(bad.as_bytes(), KeyringName::Archlinux).is_err(),
                "{bad:?}"
            );
        }
    }

    /// The listing gpg gave of the real `hyprnux.gpg`: one primary key and
    /// its signing subkey.
    fn listing(primary: &str, subkey: &str) -> String {
        format!(
            "pub:-:255:22:3DA59F85B9821E2C:1757462400:::-:::scESC::::::ed25519:::0:\n\
             fpr:::::::::{primary}:\n\
             uid:-::::1757462400::0000::Hyprnux <keys@hyprnux.org>::::::::::0:\n\
             sub:-:255:22:FDE391957689592E:1757462400::::::s::::::ed25519::\n\
             fpr:::::::::{subkey}:\n"
        )
    }

    #[test]
    fn only_the_fingerprint_after_pub_is_a_primary_key() {
        let primaries = primary_fingerprints(listing(A, B).as_bytes()).unwrap();
        assert_eq!(primaries, BTreeSet::from([fpr(A)]));
        assert_eq!(check_primaries(&[fpr(A)], &primaries), Ok(()));
        // The subkey listed as trusted is refused, and so is an absent key.
        assert_eq!(
            check_primaries(&[fpr(A), fpr(B)], &primaries),
            Err(RepairProblem::NotPrimary(fpr(B)))
        );
        let swapped = primary_fingerprints(listing(B, A).as_bytes()).unwrap();
        assert_eq!(
            check_primaries(&[fpr(A)], &swapped),
            Err(RepairProblem::NotPrimary(fpr(A)))
        );
    }

    #[test]
    fn a_listing_not_understood_refuses() {
        for bad in [
            "pub:-:255:22:X:1:::-:\nuid:x\n".to_string(),
            format!("sec:-:255:22:X:1:::-:\nfpr:::::::::{A}:\n"),
            format!("pub:-:\nfpr:::::::::{}:\n", A.to_lowercase()),
            "pub:-:\npub:-:\n".to_string(),
            "pub:-:\n".to_string(),
        ] {
            assert!(primary_fingerprints(bad.as_bytes()).is_err(), "{bad:?}");
        }
        let many: String = (0..=PRIMARIES_MAX)
            .map(|n| format!("pub:-:\nfpr:::::::::{n:040X}:\n"))
            .collect();
        assert!(primary_fingerprints(many.as_bytes()).is_err());
    }

    #[test]
    fn the_check_passes_on_exit_0_and_no_finding_only() {
        use crate::process::ExitKind;
        let out = |code, stdout: &[u8]| Output {
            status: ExitKind::Code(code),
            stdout: stdout.to_vec(),
            stderr: Vec::new(),
            stderr_truncated: false,
        };
        assert!(check_passed(&out(0, b"")));
        assert!(!check_passed(&out(0, b"untrusted X\n")));
        assert!(!check_passed(&out(2, b"")));
    }
}
