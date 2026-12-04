//! The package, unpacked into a staging tree: hostile input, read by a
//! whitelist.
//!
//! - **One zstd frame** whose window is at most [`MAX_ZSTD_WINDOW`], at most
//!   [`MAX_UNPACKED_BYTES`] once decoded, then nothing: the tar's end is
//!   followed by zeros only, and the frame by no byte.
//! - **Raw tar entries**: no extension header is applied, so a member's path
//!   and size are its header's own. The type byte must be `0` (a file) or
//!   `5` (a folder): links, devices, fifos, pax (`x`, `g`) and GNU (`L`,
//!   `K`) headers refuse the archive. At most [`MAX_MEMBERS`].
//! - **Paths**: printable ASCII, relative, no empty, `.` or `..` part, a
//!   folder's with one trailing `/`; each at most once.
//! - **Members**: `.PKGINFO` (read, and its name and version must be the
//!   entry's), `.BUILDINFO` and `.MTREE` (read and dropped);
//!   `usr/share/swcatalog/xml/<repo>.xml.gz`; and
//!   `usr/share/swcatalog/icons/archlinux-arch-<repo>/<size>/<name>.(jxl|png)`
//!   for the icon sizes the catalog reads. Folders: only those on the way
//!   to them, of size 0. Anything else refuses the archive. Each file has
//!   its bound, and the files kept add up to at most `%ISIZE%`.
//! - **Writes**: a kept file goes to the same place in the staging tree
//!   (`xml/...`, `icons/...`), by the parts this module checked, into
//!   folders the staging tree made itself; never a path of the archive
//!   joined to a folder.

use std::cell::Cell;
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::rc::Rc;

use super::cache::Staging;
use crate::backend::pacman::keyring::parse_pkginfo;
use crate::catalog::swcatalog::CollectionName;
use crate::icons::catalog::{MAX_FILE_BYTES as MAX_ICON_BYTES, SIZES};

/// The largest zstd window the decoder allocates (makepkg's is 32 MiB).
pub const MAX_ZSTD_WINDOW: u64 = 64 * 1024 * 1024;
/// The most bytes the frame may decode to (the tar, headers included).
pub const MAX_UNPACKED_BYTES: u64 = 64 * 1024 * 1024;
/// The most tar entries (Arch's package has under 4,000).
pub const MAX_MEMBERS: u64 = 16_384;
/// The largest `.PKGINFO` and `.BUILDINFO`.
pub const MAX_INFO_BYTES: u64 = 64 * 1024;
/// The largest `.MTREE`.
pub const MAX_MTREE_BYTES: u64 = 1024 * 1024;
/// The largest catalog (Arch's `extra` is 8 MB).
pub const MAX_XML_BYTES: u64 = 32 * 1024 * 1024;
/// The longest icon file name.
const MAX_ICON_NAME: usize = 255;
/// The longest repository part of an icon folder's name.
const MAX_ORIGIN_REPO: usize = 64;

const ORIGIN_PREFIX: &str = "archlinux-arch-";

/// What the package must say of itself, and its bound from the entry.
#[derive(Debug, Clone, Copy)]
pub struct Expected<'a> {
    pub name: &'a str,
    pub version: &'a str,
    /// `%ISIZE%`: the files kept add up to at most this.
    pub installed_bytes: Option<u64>,
}

/// Why the archive was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFault {
    /// Not the format read here: a compression, a frame, a tar header, a
    /// path, a type or a `.PKGINFO` that is not as the module says.
    Archive,
    /// Past a bound.
    Bound,
    /// A member the whitelist does not name.
    UnknownMember,
    /// The staging tree could not be written.
    Io,
}

/// What was kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extracted {
    pub files: u64,
    pub bytes: u64,
}

/// One member, as the whitelist reads it.
#[derive(Debug, PartialEq, Eq)]
enum Member {
    Folder,
    PkgInfo,
    /// Read to its end and dropped, at most this many bytes.
    Dropped(u64),
    /// Kept at `folder/name` in the staging tree, at most `max` bytes.
    Kept {
        folder: String,
        name: String,
        max: u64,
    },
}

/// Unpacks `source` (the package) into `staging`.
pub fn extract(
    mut source: impl Read,
    expected: &Expected,
    staging: &mut Staging,
) -> Result<Extracted, ArchiveFault> {
    let decoder =
        ruzstd::decoding::StreamingDecoder::new_with_max_window_size(&mut source, MAX_ZSTD_WINDOW)
            .map_err(|why| match why {
                ruzstd::decoding::errors::FrameDecoderError::WindowSizeTooBig { .. } => {
                    ArchiveFault::Bound
                }
                _ => ArchiveFault::Archive,
            })?;
    let hit = Rc::new(Cell::new(false));
    let decoded = Bounded {
        inner: decoder,
        left: MAX_UNPACKED_BYTES,
        hit: Rc::clone(&hit),
    };
    // A read error past the bound is the bound's.
    let fault = |kind: ArchiveFault| if hit.get() { ArchiveFault::Bound } else { kind };

    let mut archive = tar::Archive::new(decoded);
    let mut seen: HashSet<String> = HashSet::new();
    let mut info = None;
    let mut kept = Extracted { files: 0, bytes: 0 };
    let mut catalogs = 0u64;
    let mut members = 0u64;
    let kept_max = expected
        .installed_bytes
        .map_or(MAX_UNPACKED_BYTES, |installed| {
            installed.min(MAX_UNPACKED_BYTES)
        });
    let entries = archive
        .entries()
        .map_err(|_| fault(ArchiveFault::Archive))?
        .raw(true);
    for entry in entries {
        let mut entry = entry.map_err(|_| fault(ArchiveFault::Archive))?;
        members += 1;
        if members > MAX_MEMBERS {
            return Err(ArchiveFault::Bound);
        }
        let kind = entry.header().as_bytes()[156];
        let path = entry.path_bytes();
        let path = std::str::from_utf8(&path)
            .map_err(|_| ArchiveFault::Archive)?
            .to_string();
        let size = entry.size();
        let member = classify(&path, kind)?;
        if !seen.insert(path.trim_end_matches('/').to_string()) {
            return Err(ArchiveFault::Archive);
        }
        match member {
            Member::Folder => {
                if size != 0 {
                    return Err(ArchiveFault::Archive);
                }
            }
            Member::PkgInfo => {
                if size > MAX_INFO_BYTES {
                    return Err(ArchiveFault::Bound);
                }
                let mut text = Vec::new();
                copy_exact(&mut entry, &mut text, size).map_err(|why| fault(why.fault()))?;
                info = Some(text);
            }
            Member::Dropped(max) => {
                if size > max {
                    return Err(ArchiveFault::Bound);
                }
                copy_exact(&mut entry, &mut io::sink(), size).map_err(|why| fault(why.fault()))?;
            }
            Member::Kept { folder, name, max } => {
                if size > max || kept.bytes + size > kept_max {
                    return Err(ArchiveFault::Bound);
                }
                let mut file = staging
                    .create_file(&folder, &name)
                    .map_err(|_| ArchiveFault::Io)?;
                copy_exact(&mut entry, &mut file, size).map_err(|why| fault(why.fault()))?;
                kept.files += 1;
                kept.bytes += size;
                if folder == "xml" {
                    catalogs += 1;
                }
            }
        }
    }

    // The tar's end blocks are read; what follows in the frame must be
    // zeros, within the bound, and the frame the last thing in the file.
    let mut rest = archive.into_inner();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = match rest.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(fault(ArchiveFault::Archive)),
        };
        if buffer[..count].iter().any(|byte| *byte != 0) {
            return Err(ArchiveFault::Archive);
        }
    }
    drop(rest);
    let mut after = [0u8; 1];
    if !matches!(source.read(&mut after), Ok(0)) {
        return Err(ArchiveFault::Archive);
    }

    let info = info
        .and_then(|text| parse_pkginfo(&text))
        .ok_or(ArchiveFault::Archive)?;
    if info.name != expected.name || info.version != expected.version || catalogs == 0 {
        return Err(ArchiveFault::Archive);
    }
    Ok(kept)
}

/// The whitelist: what `path`, of the tar type byte `kind`, is.
fn classify(path: &str, kind: u8) -> Result<Member, ArchiveFault> {
    let plain = !path.is_empty() && path.bytes().all(|byte| byte.is_ascii_graphic());
    if !plain {
        return Err(ArchiveFault::Archive);
    }
    let (body, folder) = match (kind, path.strip_suffix('/')) {
        (b'5', Some(body)) => (body, true),
        (b'0', None) => (path, false),
        _ => return Err(ArchiveFault::Archive),
    };
    if body
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(ArchiveFault::Archive);
    }
    let parts: Vec<&str> = body.split('/').collect();
    if folder {
        let known = match parts.as_slice() {
            ["usr"] | ["usr", "share"] | ["usr", "share", "swcatalog"] => true,
            ["usr", "share", "swcatalog", "xml" | "icons"] => true,
            ["usr", "share", "swcatalog", "icons", origin] => is_origin(origin),
            ["usr", "share", "swcatalog", "icons", origin, size] => {
                is_origin(origin) && is_size(size)
            }
            _ => false,
        };
        return if known {
            Ok(Member::Folder)
        } else {
            Err(ArchiveFault::UnknownMember)
        };
    }
    match parts.as_slice() {
        [".PKGINFO"] => Ok(Member::PkgInfo),
        [".BUILDINFO"] => Ok(Member::Dropped(MAX_INFO_BYTES)),
        [".MTREE"] => Ok(Member::Dropped(MAX_MTREE_BYTES)),
        ["usr", "share", "swcatalog", "xml", name]
            if name.ends_with(".xml.gz") && CollectionName::parse(name).is_some() =>
        {
            Ok(Member::Kept {
                folder: "xml".to_string(),
                name: name.to_string(),
                max: MAX_XML_BYTES,
            })
        }
        ["usr", "share", "swcatalog", "icons", origin, size, name]
            if is_origin(origin) && is_size(size) && is_icon_name(name) =>
        {
            Ok(Member::Kept {
                folder: format!("icons/{origin}/{size}"),
                name: name.to_string(),
                max: MAX_ICON_BYTES,
            })
        }
        _ => Err(ArchiveFault::UnknownMember),
    }
}

/// `archlinux-arch-<repo>`, the repository part lower-case letters,
/// digits, `_` and `-`.
fn is_origin(name: &str) -> bool {
    name.strip_prefix(ORIGIN_PREFIX).is_some_and(|repo| {
        !repo.is_empty()
            && repo.len() <= MAX_ORIGIN_REPO
            && repo
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    })
}

fn is_size(name: &str) -> bool {
    SIZES.iter().any(|(size, _, _)| *size == name)
}

/// An icon's file name: letters, digits and `. _ + @ -`, not starting with
/// `.`, ending with `.jxl` or `.png`.
fn is_icon_name(name: &str) -> bool {
    name.len() <= MAX_ICON_NAME
        && !name.starts_with('.')
        && (name.ends_with(".jxl") || name.ends_with(".png"))
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'@' | b'-'))
}

/// How a member's copy failed.
enum CopyFault {
    /// The archive ended early or could not be read.
    Read,
    Write,
}

impl CopyFault {
    fn fault(self) -> ArchiveFault {
        match self {
            Self::Read => ArchiveFault::Archive,
            Self::Write => ArchiveFault::Io,
        }
    }
}

/// Copies exactly `size` bytes of `from` (a member, which ends at its size)
/// into `to`.
fn copy_exact(from: &mut impl Read, to: &mut impl Write, size: u64) -> Result<(), CopyFault> {
    let mut buffer = [0u8; 64 * 1024];
    let mut copied = 0u64;
    loop {
        let count = match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(CopyFault::Read),
        };
        to.write_all(&buffer[..count])
            .map_err(|_| CopyFault::Write)?;
        copied += count as u64;
    }
    if copied == size {
        Ok(())
    } else {
        Err(CopyFault::Read)
    }
}

/// A reader that fails, and says so, past `left` bytes.
struct Bounded<R> {
    inner: R,
    left: u64,
    hit: Rc<Cell<bool>>,
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            // One byte more is past the bound; none is the end.
            let mut probe = [0u8; 1];
            return match self.inner.read(&mut probe)? {
                0 => Ok(0),
                _ => {
                    self.hit.set(true);
                    Err(io::Error::other("past the bound"))
                }
            };
        }
        let want = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let count = self.inner.read(&mut buf[..want])?;
        self.left -= count as u64;
        Ok(count)
    }
}
