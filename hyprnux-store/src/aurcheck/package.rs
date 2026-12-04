//! The checker's `package` mode (`docs/privileged-helper.md` section 9.7):
//! a built `.pkg.tar.zst` read from stdin, unprivileged, in memory, never
//! extracted. Its own copy of a tar and zstd reader: the keyring's is not
//! reachable from here (MUST f), and its bounds are not this one's.
//!
//! What it reads, all of it or nothing:
//!
//! - one or more zstd frames and nothing after them, each frame's window at
//!   most [`MAX_ZSTD_WINDOW`], at most [`Limits::unpacked`] bytes unpacked
//!   in all (a zstd bomb ends here, in bounded memory);
//! - the tar, walked raw to its end, so that it names each entry as
//!   libarchive (pacman's reader) does and no extension can make the two
//!   read different archives: every header POSIX ustar (`ustar\0` `00`), its
//!   size and mode plain octal; a path is the ustar `prefix`, a `/` unless
//!   the prefix ends with one, and the name, as libarchive joins them, or the
//!   `path` of the pax header just before it, the link target likewise its
//!   `linkpath`. A pax header holds whole records, each key once, and only
//!   the keys of [`Pax::parse`]: no `size`, no owner, no sparse or GNU key.
//!   A GNU long name or long link, a pax global header, a pax header not
//!   followed by one entry, and a folder or link that carries data refuse;
//! - at most [`Limits::entries`] entries, each at most [`ENTRY_MAX_BYTES`];
//!   each path relative, without `.` or `..` components, empty components or
//!   NUL; only regular files, folders, symbolic links and hard links to an
//!   earlier regular file (no device, FIFO, sparse or unknown entry);
//! - `.PKGINFO` exactly once, regular, at most [`PKGINFO_MAX_BYTES`]:
//!   known keys only, `pkgname`, `pkgbase`, `pkgver` and `arch` exactly
//!   once each, every relation readable;
//! - `.INSTALL` at most once, regular, at most [`INSTALL_MAX_BYTES`], and
//!   text ([`is_text`](super::answer::is_text): UTF-8 with no NUL, a script a person could read):
//!   its sha256;
//! - the counts the review shows.
//!
//! Anything else is a [`Refused`] with its reason: the program prints it on
//! stderr and exits non-zero, and root refuses (`build_check`, `checker`).

use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, Read};

use sha2::{Digest, Sha256};
use tar::EntryType;

use super::answer::{is_text, Capped, PackageAnswer, Relation};
use crate::ident::Sha256Hex;

/// The largest zstd window a frame may ask for: `--ultra -22` uses
/// 128 MiB.
pub const MAX_ZSTD_WINDOW: u64 = 128 * 1024 * 1024;
/// The most bytes a package may unpack to.
pub const UNPACKED_MAX_BYTES: u64 = 16 << 30;
/// The most tar entries of a package.
pub const ENTRIES_MAX: u64 = 262_144;
/// The largest single entry.
pub const ENTRY_MAX_BYTES: u64 = 4 << 30;
/// The largest `.PKGINFO`.
pub const PKGINFO_MAX_BYTES: u64 = 64 * 1024;
/// The largest `.INSTALL`: a recipe file's own bound, since it must be one.
pub const INSTALL_MAX_BYTES: u64 = 256 * 1024;
/// The longest entry path or link target, in bytes.
pub const PATH_MAX_BYTES: usize = 4096;
/// The most zstd frames of one package.
pub const FRAMES_MAX: u32 = 65_536;
/// The largest pax extended header: a path, a link target, times and a
/// few extended attributes.
pub const PAX_MAX_BYTES: u64 = 64 * 1024;

/// The bounds a test can lower.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub unpacked: u64,
    pub entries: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            unpacked: UNPACKED_MAX_BYTES,
            entries: ENTRIES_MAX,
        }
    }
}

/// Why a package was not read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("not a zstd stream the checker reads")]
    Zstd,
    #[error("unpacks past its bound")]
    TooLarge,
    #[error("not a tar the checker reads")]
    Tar,
    #[error("more entries than allowed")]
    TooManyEntries,
    #[error("an entry larger than allowed")]
    EntryTooLarge,
    #[error("an entry path that is not a plain relative path")]
    BadPath,
    #[error("a link whose target is not allowed")]
    BadLink,
    #[error("an entry of a type packages do not have")]
    BadEntryType,
    #[error("the same path twice")]
    RepeatedPath,
    #[error("no .PKGINFO, a second one, or one that is not a regular file")]
    PkginfoPlacement,
    #[error(".PKGINFO is larger than allowed")]
    PkginfoTooLarge,
    #[error(".PKGINFO line {0} cannot be read")]
    PkginfoLine(usize),
    #[error(".PKGINFO has the unknown key on line {0}")]
    PkginfoUnknownKey(usize),
    #[error(".PKGINFO lacks or repeats {0}")]
    PkginfoField(&'static str),
    #[error(".PKGINFO's {0} is not a value of its type")]
    PkginfoValue(&'static str),
    #[error("a second .INSTALL, or one that is not a regular file")]
    InstallPlacement,
    #[error(".INSTALL is larger than allowed")]
    InstallTooLarge,
    /// The script pacman would run as root is not text (not UTF-8, or a
    /// NUL): no review could have shown it.
    #[error(".INSTALL is not text")]
    InstallNotText,
    /// A header that is not POSIX ustar (GNU, old or unknown magic):
    /// libarchive reads those with other rules.
    #[error("a header that is not POSIX ustar")]
    NotUstar,
    #[error("a header size or mode that is not plain octal")]
    HeaderField,
    #[error("a folder or link that carries data")]
    DataOnNonFile,
    #[error("a GNU long name or long link entry")]
    GnuLongName,
    #[error("a pax global header")]
    PaxGlobal,
    #[error("a pax header not followed by exactly one entry")]
    PaxPlacement,
    #[error("a pax header that cannot be read")]
    PaxRecord,
    #[error("the same pax key twice")]
    PaxRepeatedKey,
    #[error("a pax key the checker does not accept")]
    PaxKey,
}

/// The files makepkg writes at the archive's top, which are not part of
/// what the package installs.
const METADATA: &[&str] = &[".PKGINFO", ".BUILDINFO", ".MTREE", ".INSTALL", ".CHANGELOG"];

/// The keys `.PKGINFO` may have (makepkg 7.1's `write_pkginfo`).
const KNOWN_KEYS: &[&str] = &[
    "pkgname",
    "pkgbase",
    "xdata",
    "pkgver",
    "pkgdesc",
    "url",
    "builddate",
    "packager",
    "size",
    "arch",
    "license",
    "replaces",
    "group",
    "conflict",
    "provides",
    "backup",
    "depend",
    "optdepend",
    "makedepend",
    "checkdepend",
    "makepkgopt",
];

/// Where a systemd unit is installed from.
const UNIT_FOLDERS: &[&str] = &[
    "usr/lib/systemd/system/",
    "usr/lib/systemd/user/",
    "etc/systemd/system/",
    "etc/systemd/user/",
];

/// Where a pacman hook is read from.
const HOOK_FOLDERS: &[&str] = &["usr/share/libalpm/hooks/", "etc/pacman.d/hooks/"];

/// The zstd frames of `source`, one after the other, until it ends.
struct Frames<R: BufRead> {
    current: Option<ruzstd::decoding::StreamingDecoder<R, ruzstd::decoding::FrameDecoder>>,
    source: Option<R>,
    frames: u32,
}

impl<R: BufRead> Frames<R> {
    fn new(source: R) -> Self {
        Self {
            current: None,
            source: Some(source),
            frames: 0,
        }
    }
}

impl<R: BufRead> Read for Frames<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "zstd");
        loop {
            if let Some(decoder) = self.current.as_mut() {
                let read = decoder.read(buf)?;
                if read > 0 || buf.is_empty() {
                    return Ok(read);
                }
                let decoder = self.current.take().expect("just used");
                self.source = Some(decoder.into_inner());
            }
            let mut source = self.source.take().ok_or_else(bad)?;
            if source.fill_buf()?.is_empty() {
                self.source = Some(source);
                return Ok(0);
            }
            self.frames += 1;
            if self.frames > FRAMES_MAX {
                return Err(bad());
            }
            let decoder = ruzstd::decoding::StreamingDecoder::new_with_max_window_size(
                source,
                MAX_ZSTD_WINDOW,
            )
            .map_err(|_| bad())?;
            self.current = Some(decoder);
        }
    }
}

/// A `Take` that says when its bound was reached with more to come.
struct Bounded<R: Read> {
    inner: R,
    left: u64,
    over: bool,
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            // One byte more, to tell the end from the bound.
            let mut one = [0u8; 1];
            return match self.inner.read(&mut one)? {
                0 => Ok(0),
                _ => {
                    self.over = true;
                    Err(io::Error::new(io::ErrorKind::InvalidData, "bound"))
                }
            };
        }
        let room = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let read = self.inner.read(&mut buf[..room])?;
        self.left -= read as u64;
        Ok(read)
    }
}

/// Reads a package from `source`, as the module says.
pub fn check_package(source: impl Read, limits: Limits) -> Result<PackageAnswer, Refused> {
    let frames = Frames::new(BufReader::new(source));
    let mut bounded = Bounded {
        inner: frames,
        left: limits.unpacked,
        over: false,
    };
    let walked = walk(&mut bounded, limits);
    let walked = match walked {
        Err(_) if bounded.over => return Err(Refused::TooLarge),
        other => other?,
    };
    // The rest after the tar's end blocks, within the bound, then the end
    // of the last frame and of the input.
    match io::copy(&mut bounded, &mut io::sink()) {
        Ok(_) => {}
        Err(_) if bounded.over => return Err(Refused::TooLarge),
        Err(_) => return Err(Refused::Zstd),
    }
    walked.finish()
}

/// What the walk of the tar found.
#[derive(Default)]
struct Walked {
    pkginfo: Option<Vec<u8>>,
    install: Option<Sha256Hex>,
    setid: u64,
    outside_usr: u64,
    units: u64,
    hooks: u64,
    entries: u64,
}

fn walk(source: &mut impl Read, limits: Limits) -> Result<Walked, Refused> {
    let mut archive = tar::Archive::new(source);
    let mut walked = Walked::default();
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    // The regular files so far: what a hard link may name.
    let mut files: HashSet<Vec<u8>> = HashSet::new();
    // The pax header just read, for the entry that follows it.
    let mut pending: Option<Pax> = None;
    let entries = archive.entries().map_err(|_| Refused::Tar)?.raw(true);
    for entry in entries {
        let mut entry = entry.map_err(|_| Refused::Tar)?;
        let header = Ustar::read(entry.header().as_bytes())?;
        // `tar` skips by its own reading of the size: the same, or refuse.
        if header.size != entry.size() {
            return Err(Refused::Tar);
        }
        if header.size > ENTRY_MAX_BYTES {
            return Err(Refused::EntryTooLarge);
        }
        if header.typeflag == b'x' {
            if pending.is_some() {
                return Err(Refused::PaxPlacement);
            }
            let records = read_capped(&mut entry, PAX_MAX_BYTES, Refused::PaxRecord)?;
            pending = Some(Pax::parse(&records)?);
            continue;
        }
        let pax = pending.take().unwrap_or_default();
        walked.entries += 1;
        if walked.entries > limits.entries {
            return Err(Refused::TooManyEntries);
        }
        let kind = EntryType::new(header.typeflag);
        if !matches!(
            kind,
            EntryType::Regular
                | EntryType::Continuous
                | EntryType::Directory
                | EntryType::Symlink
                | EntryType::Link
        ) {
            return Err(Refused::BadEntryType);
        }
        if !is_regular(kind) && header.size != 0 {
            return Err(Refused::DataOnNonFile);
        }
        let path = pax.path.unwrap_or(header.path);
        let path = plain_path(&path, kind.is_dir()).ok_or(Refused::BadPath)?;
        if !seen.insert(path.to_vec()) {
            return Err(Refused::RepeatedPath);
        }
        let target = pax.linkpath.unwrap_or(header.linkname);
        match kind {
            EntryType::Symlink => {
                if target.is_empty() || target.len() > PATH_MAX_BYTES || target.contains(&0) {
                    return Err(Refused::BadLink);
                }
            }
            EntryType::Link => {
                let target = plain_path(&target, false).ok_or(Refused::BadLink)?;
                if !files.contains(target) {
                    return Err(Refused::BadLink);
                }
            }
            _ => {}
        }
        if is_regular(kind) {
            files.insert(path.to_vec());
        }
        if header.mode & 0o6000 != 0 {
            walked.setid += 1;
        }
        let text = std::str::from_utf8(path).ok();
        match text {
            Some(".PKGINFO") => {
                if walked.pkginfo.is_some() || !is_regular(kind) {
                    return Err(Refused::PkginfoPlacement);
                }
                walked.pkginfo = Some(read_capped(
                    &mut entry,
                    PKGINFO_MAX_BYTES,
                    Refused::PkginfoTooLarge,
                )?);
                continue;
            }
            Some(".INSTALL") => {
                if walked.install.is_some() || !is_regular(kind) {
                    return Err(Refused::InstallPlacement);
                }
                let bytes = read_capped(&mut entry, INSTALL_MAX_BYTES, Refused::InstallTooLarge)?;
                if !is_text(&bytes) {
                    return Err(Refused::InstallNotText);
                }
                walked.install = Some(Sha256Hex::from_bytes(Sha256::digest(&bytes).into()));
                continue;
            }
            Some(name) if METADATA.contains(&name) => continue,
            _ => {}
        }
        if kind.is_dir() {
            continue;
        }
        let under = |folders: &[&str]| {
            folders
                .iter()
                .any(|folder| path.starts_with(folder.as_bytes()))
        };
        if !path.starts_with(b"usr/") {
            walked.outside_usr += 1;
        }
        if under(UNIT_FOLDERS) {
            walked.units += 1;
        }
        if under(HOOK_FOLDERS) && path.ends_with(b".hook") {
            walked.hooks += 1;
        }
    }
    if pending.is_some() {
        return Err(Refused::PaxPlacement);
    }
    Ok(walked)
}

/// A header block as libarchive reads a POSIX ustar one.
struct Ustar {
    typeflag: u8,
    size: u64,
    mode: u64,
    /// `prefix`, a `/` unless it ends with one, and `name`, each up to its
    /// first NUL (libarchive's `header_ustar`).
    path: Vec<u8>,
    linkname: Vec<u8>,
}

impl Ustar {
    fn read(block: &[u8; 512]) -> Result<Self, Refused> {
        let typeflag = block[156];
        match typeflag {
            b'L' | b'K' => return Err(Refused::GnuLongName),
            b'g' => return Err(Refused::PaxGlobal),
            _ => {}
        }
        if &block[257..263] != b"ustar\0" || &block[263..265] != b"00" {
            return Err(Refused::NotUstar);
        }
        let size = octal(&block[124..136]).ok_or(Refused::HeaderField)?;
        let mode = octal(&block[100..108]).ok_or(Refused::HeaderField)?;
        let name = until_nul(&block[..100]);
        let prefix = until_nul(&block[345..500]);
        let mut path = Vec::with_capacity(prefix.len() + 1 + name.len());
        if !prefix.is_empty() {
            path.extend_from_slice(prefix);
            if !prefix.ends_with(b"/") {
                path.push(b'/');
            }
        }
        path.extend_from_slice(name);
        Ok(Self {
            typeflag,
            size,
            mode,
            path,
            linkname: until_nul(&block[157..257]).to_vec(),
        })
    }
}

/// A field's bytes before its first NUL.
fn until_nul(field: &[u8]) -> &[u8] {
    field
        .iter()
        .position(|&b| b == 0)
        .map_or(field, |end| &field[..end])
}

/// A numeric field as bsdtar writes it: octal digits, then only NULs or
/// spaces. No leading space, no base-256: where readers differ.
fn octal(field: &[u8]) -> Option<u64> {
    let digits = field
        .iter()
        .take_while(|b| (b'0'..=b'7').contains(*b))
        .count();
    if digits == 0 || field[digits..].iter().any(|&b| b != 0 && b != b' ') {
        return None;
    }
    field[..digits].iter().try_fold(0u64, |value, &digit| {
        value.checked_mul(8)?.checked_add(u64::from(digit - b'0'))
    })
}

/// What a pax extended header says of the entry after it.
#[derive(Default)]
struct Pax {
    path: Option<Vec<u8>>,
    linkpath: Option<Vec<u8>>,
}

/// The extended attribute keys a pax header may hold: the `user.`
/// namespace, which bsdtar copies from the build's files. Others (a file
/// capability in `security.`, an ACL) would grant what the review does not
/// show.
const XATTR_USER: &[&[u8]] = &[b"SCHILY.xattr.user.", b"LIBARCHIVE.xattr.user."];

impl Pax {
    /// Parses whole `<length> <key>=<value>\n` records, each key once.
    /// Kept: what bsdtar writes in makepkg's packages (the fixtures in
    /// `tests/fixtures/aur/package/`): `path` and `linkpath` past ustar's
    /// fields or not ASCII, `hdrcharset=BINARY` first when makepkg's
    /// `LANG=C` cannot convert a name, `mtime`, `atime`, `ctime`, and
    /// `user.` extended attributes. Anything else, `size`, owners and sparse
    /// or GNU keys among them, refuses.
    fn parse(mut records: &[u8]) -> Result<Self, Refused> {
        let mut pax = Self::default();
        let mut keys: Vec<&[u8]> = Vec::new();
        let mut binary = false;
        while !records.is_empty() {
            let (key, value, rest) = record(records).ok_or(Refused::PaxRecord)?;
            records = rest;
            if keys.contains(&key) {
                return Err(Refused::PaxRepeatedKey);
            }
            match key {
                b"path" => pax.path = Some(value.to_vec()),
                b"linkpath" => pax.linkpath = Some(value.to_vec()),
                b"hdrcharset" if keys.is_empty() && value == b"BINARY" => binary = true,
                b"hdrcharset" => return Err(Refused::PaxRecord),
                b"mtime" | b"atime" | b"ctime" if is_time(value) => {}
                b"mtime" | b"atime" | b"ctime" => return Err(Refused::PaxRecord),
                key if XATTR_USER
                    .iter()
                    .any(|prefix| key.len() > prefix.len() && key.starts_with(prefix)) => {}
                _ => return Err(Refused::PaxKey),
            }
            keys.push(key);
        }
        // Without `hdrcharset=BINARY` libarchive decodes UTF-8: what is not
        // UTF-8 would not reach pacman as these bytes.
        for value in [&pax.path, &pax.linkpath].into_iter().flatten() {
            if value.contains(&0) || (!binary && std::str::from_utf8(value).is_err()) {
                return Err(Refused::PaxRecord);
            }
        }
        Ok(pax)
    }
}

/// The record at the start of `records`: its key, its value and what
/// follows it. Its decimal length, without a leading zero, counts the whole
/// record, which ends in its one `\n`; the key is what comes before the first
/// `=`, not empty and without NUL.
fn record(records: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let space = records.iter().position(|&b| b == b' ')?;
    let digits = &records[..space];
    if digits.is_empty() || digits.len() > 7 || digits[0] == b'0' {
        return None;
    }
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let length: usize = std::str::from_utf8(digits).ok()?.parse().ok()?;
    let (record, rest) = records.split_at_checked(length)?;
    let body = record.get(space + 1..)?.strip_suffix(b"\n")?;
    let equals = body.iter().position(|&b| b == b'=')?;
    let (key, value) = (&body[..equals], &body[equals + 1..]);
    if key.is_empty() || key.contains(&0) {
        return None;
    }
    Some((key, value, rest))
}

/// A pax time: decimal seconds, maybe negative, maybe with a fraction.
fn is_time(value: &[u8]) -> bool {
    let value = value.strip_prefix(b"-").unwrap_or(value);
    let (seconds, fraction) = match value.iter().position(|&b| b == b'.') {
        Some(dot) => (&value[..dot], Some(&value[dot + 1..])),
        None => (value, None),
    };
    let digits = |part: &[u8]| !part.is_empty() && part.iter().all(u8::is_ascii_digit);
    digits(seconds) && fraction.is_none_or(digits)
}

fn is_regular(kind: EntryType) -> bool {
    matches!(kind, EntryType::Regular | EntryType::Continuous)
}

/// The entry's bytes, at most `max`; more refuses with `too_large`.
fn read_capped(entry: &mut impl Read, max: u64, too_large: Refused) -> Result<Vec<u8>, Refused> {
    let mut bytes = Vec::new();
    entry
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Refused::Tar)?;
    if bytes.len() as u64 > max {
        return Err(too_large);
    }
    Ok(bytes)
}

/// `path` without the one trailing `/` a folder may have, if it is a plain
/// relative path: not empty, at most [`PATH_MAX_BYTES`], no NUL, no leading
/// `/`, and every `/`-separated component neither empty, `.` nor `..`.
fn plain_path(path: &[u8], dir: bool) -> Option<&[u8]> {
    let path = if dir {
        path.strip_suffix(b"/").unwrap_or(path)
    } else {
        path
    };
    let good = !path.is_empty()
        && path.len() <= PATH_MAX_BYTES
        && !path.contains(&0)
        && path
            .split(|&b| b == b'/')
            .all(|part| !part.is_empty() && part != b"." && part != b"..");
    good.then_some(path)
}

impl Walked {
    fn finish(self) -> Result<PackageAnswer, Refused> {
        let pkginfo = self.pkginfo.ok_or(Refused::PkginfoPlacement)?;
        let info = parse_info(&pkginfo)?;
        Ok(PackageAnswer {
            pkgname: info.pkgname,
            pkgbase: info.pkgbase,
            pkgver: info.pkgver,
            arch: info.arch,
            depends: info.depends,
            provides: info.provides,
            conflicts: info.conflicts,
            replaces: info.replaces,
            install_script: self.install,
            setid_entries: self.setid,
            outside_usr: self.outside_usr,
            systemd_units: self.units,
            pacman_hooks: self.hooks,
            entries: self.entries,
        })
    }
}

/// What `.PKGINFO` says that the answer carries.
struct Info {
    pkgname: crate::ident::PackageName,
    pkgbase: crate::ident::AurBase,
    pkgver: crate::ident::PackageVersion,
    arch: super::answer::ArchName,
    depends: Capped<Relation, { super::answer::RELATIONS_MAX }>,
    provides: Capped<Relation, { super::answer::RELATIONS_MAX }>,
    conflicts: Capped<Relation, { super::answer::RELATIONS_MAX }>,
    replaces: Capped<Relation, { super::answer::RELATIONS_MAX }>,
}

/// Parses `.PKGINFO`: `key = value` lines, `#` comments and blank lines
/// skipped. Stricter than libalpm: a line it cannot read, an unknown key, a
/// repeated `pkgname`, `pkgbase`, `pkgver` or `arch`, or a relation it
/// cannot read refuses.
fn parse_info(text: &[u8]) -> Result<Info, Refused> {
    let text = std::str::from_utf8(text).map_err(|_| Refused::PkginfoLine(0))?;
    let mut single: [(&'static str, Vec<&str>); 4] = [
        ("pkgname", Vec::new()),
        ("pkgbase", Vec::new()),
        ("pkgver", Vec::new()),
        ("arch", Vec::new()),
    ];
    let mut relations: [(&'static str, Vec<Relation>); 4] = [
        ("depend", Vec::new()),
        ("provides", Vec::new()),
        ("conflict", Vec::new()),
        ("replaces", Vec::new()),
    ];
    for (index, line) in text.split('\n').enumerate() {
        let number = index + 1;
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.chars().any(char::is_control) {
            return Err(Refused::PkginfoLine(number));
        }
        let (key, value) = line.split_once(" = ").ok_or(Refused::PkginfoLine(number))?;
        if !KNOWN_KEYS.contains(&key) {
            return Err(Refused::PkginfoUnknownKey(number));
        }
        if let Some((_, values)) = single.iter_mut().find(|(name, _)| *name == key) {
            values.push(value);
        } else if let Some((name, list)) = relations.iter_mut().find(|(name, _)| *name == key) {
            let relation = Relation::parse(value).ok_or(Refused::PkginfoValue(name))?;
            list.push(relation);
        }
    }
    let one = |at: usize| -> Result<&str, Refused> {
        match single[at].1.as_slice() {
            [value] => Ok(value),
            _ => Err(Refused::PkginfoField(single[at].0)),
        }
    };
    let value = |field: &'static str| Refused::PkginfoValue(field);
    let [depends, provides, conflicts, replaces] = relations.map(|(_, list)| list);
    let capped = |list: Vec<Relation>, field: &'static str| Capped::new(list).ok_or(value(field));
    Ok(Info {
        pkgname: one(0)?.parse().map_err(|_| value("pkgname"))?,
        pkgbase: one(1)?.parse().map_err(|_| value("pkgbase"))?,
        pkgver: one(2)?.parse().map_err(|_| value("pkgver"))?,
        arch: one(3)?.parse().map_err(|_| value("arch"))?,
        depends: capped(depends, "depend")?,
        provides: capped(provides, "provides")?,
        conflicts: capped(conflicts, "conflict")?,
        replaces: capped(replaces, "replaces")?,
    })
}

#[cfg(test)]
mod tests;
