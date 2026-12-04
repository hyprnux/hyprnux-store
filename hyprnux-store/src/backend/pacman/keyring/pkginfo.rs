//! The `.PKGINFO` inside the checked keyring file: what the package says of
//! itself, compared with its database entry before `-U`.
//!
//! A plain `pacman -S` compares the two in `load_packages` (`sync.c`): name,
//! version and every relation list of the file must be the entry's. The
//! pre-step's `-Sw` returns before that comparison, and `-U` knows nothing
//! of the entry, so without this a mirror could serve an old, validly signed
//! keyring under an entry that claims a newer version, or hide a dependency
//! the file has. The file has already passed `-Sw`'s signature check and the
//! sha256 of the entry; this reads it on the same handle, in memory, never
//! extracted.
//!
//! The format (`be_package.c`, `parse_descfile`): `key = value` lines, `#`
//! comments and blank lines skipped. Stricter than libalpm, which skips a
//! line it cannot read and keeps the last `pkgname` or `pkgver`: here such a
//! line, a repeated name or version, a relation it cannot read, a second
//! `.PKGINFO` or anything over a bound makes the file unreadable.

use std::io::{self, Read};

use tar::EntryType;

use crate::backend::pacman::vercmp::Depend;

/// The only compression read: makepkg's default, and the keyring's.
pub const PACKAGE_SUFFIX: &str = ".pkg.tar.zst";

/// The most bytes the package may unpack to (the real keyring is about
/// 1.9 MB).
pub const MAX_UNPACKED_BYTES: u64 = 64 * 1024 * 1024;
/// The most tar entries in the package (the real keyring has 20).
pub const MAX_ARCHIVE_ENTRIES: u64 = 4096;
/// The largest `.PKGINFO` (the real one is under 1 KB).
pub const MAX_PKGINFO_BYTES: u64 = 64 * 1024;
/// The largest zstd window the decoder allocates: level 22 `--ultra` uses
/// 128 MiB, makepkg's default 32 MiB.
const MAX_ZSTD_WINDOW: u64 = 128 * 1024 * 1024;

/// What `.PKGINFO` says, of what the entry also says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageInfo {
    pub name: String,
    /// `pkgver`: `[epoch:]version-release`, as libalpm compares it with
    /// `%VERSION%` (byte for byte).
    pub version: String,
    pub depends: Vec<Depend>,
    pub conflicts: Vec<Depend>,
    pub provides: Vec<Depend>,
    pub replaces: Vec<Depend>,
}

/// The bounds a test can lower.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub unpacked: u64,
    pub entries: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            unpacked: MAX_UNPACKED_BYTES,
            entries: MAX_ARCHIVE_ENTRIES,
        }
    }
}

/// Reads the `.PKGINFO` of a `.pkg.tar.zst` stream: one zstd frame and
/// nothing after it, the whole tar walked (so a second `.PKGINFO` or a
/// damaged archive is caught), each bound held. `None`: not readable here.
pub fn read(mut source: impl Read, limits: Limits) -> Option<PackageInfo> {
    let decoder =
        ruzstd::decoding::StreamingDecoder::new_with_max_window_size(&mut source, MAX_ZSTD_WINDOW)
            .ok()?;
    let mut archive = tar::Archive::new(decoder.take(limits.unpacked));
    let mut info = None;
    let mut entries = 0u64;
    for entry in archive.entries().ok()? {
        let mut entry = entry.ok()?;
        entries += 1;
        if entries > limits.entries {
            return None;
        }
        if entry.path_bytes().as_ref() != b".PKGINFO" {
            continue;
        }
        if info.is_some()
            || entry.header().entry_type() != EntryType::Regular
            || entry.size() > MAX_PKGINFO_BYTES
        {
            return None;
        }
        let mut text = Vec::new();
        (&mut entry)
            .take(MAX_PKGINFO_BYTES + 1)
            .read_to_end(&mut text)
            .ok()?;
        info = Some(parse(&text)?);
    }
    // The rest of the frame after the tar's end blocks, within the bound;
    // then the file must end there.
    let mut rest = archive.into_inner();
    io::copy(&mut rest, &mut io::sink()).ok()?;
    let within = rest.limit() > 0;
    drop(rest);
    if !within {
        return None;
    }
    let mut after = [0u8; 1];
    match source.read(&mut after) {
        Ok(0) => info,
        _ => None,
    }
}

/// Parses `.PKGINFO`: exactly one `pkgname` and one `pkgver`, every
/// relation understood; other keys are not read.
pub fn parse(text: &[u8]) -> Option<PackageInfo> {
    let mut names = Vec::new();
    let mut versions = Vec::new();
    let (mut depends, mut conflicts, mut provides, mut replaces) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for line in text.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        // libalpm splits at the first space, which must open " = ".
        let space = line.iter().position(|byte| *byte == b' ')?;
        let (key, value) = (&line[..space], line[space..].strip_prefix(b" = ")?);
        let list = match key {
            b"pkgname" => &mut names,
            b"pkgver" => &mut versions,
            b"depend" => &mut depends,
            b"conflict" => &mut conflicts,
            b"provides" => &mut provides,
            b"replaces" => &mut replaces,
            _ => continue,
        };
        list.push(std::str::from_utf8(value).ok()?);
    }
    let ([name], [version]) = (names.as_slice(), versions.as_slice()) else {
        return None;
    };
    let relations = |items: Vec<&str>| -> Option<Vec<Depend>> {
        items.into_iter().map(Depend::parse).collect()
    };
    Some(PackageInfo {
        name: name.to_string(),
        version: version.to_string(),
        depends: relations(depends)?,
        conflicts: relations(conflicts)?,
        provides: relations(provides)?,
        replaces: relations(replaces)?,
    })
}
