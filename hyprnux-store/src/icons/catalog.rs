//! The catalog's own icons (AppStream's `<icon type="cached">`), for an app
//! the icon theme has no file for, which is an app that is not installed:
//! a component's [`CachedIcons`] and a pixel side in, the checked bytes of
//! one PNG or JPEG XL file out, drawn like any icon by `render_bounded`.
//! Local files only, read by file descriptor from one trust root.
//!
//! **Trust root.** The tree the component's collection was read from
//! ([`IconTree`]), and nothing else:
//!
//! - the system's, `/usr/share/swcatalog/icons` under the [`SystemRoot`]
//!   (always `/` in a release build: no flag or variable moves it). Opened
//!   once per generation of the icon service with
//!   `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`; `fstat` must show a folder
//!   owned by root with no group or other write bit. A failed check, or a
//!   kernel without `openat2`, turns catalog icons off for the generation:
//!   letter tiles, one counted reason, no other path tried. A missing root
//!   is no refusal: the catalog data is an optional package.
//! - the user's cache, the `icons/` folder of the very tree the catalog
//!   read ([`AppStreamSource::cache_icons`]), opened and checked by it: a
//!   private folder of the user's. Every step below must be the user's,
//!   with no group or other write bit. An icon of an older read of the
//!   cache is not looked up.
//! - a Flatpak remote's, the `active/icons/` of the very read of its
//!   AppStream data (`FlatpakAppStream::icons`), opened and checked by it
//!   the same way, one folder per remote and read. Its size folders are
//!   straight under it: Flatpak's layout has no folder of the collection's
//!   origin between, so that step is skipped for this tree alone. Only the
//!   store's own `net` build has it; without, nothing is found there.
//!
//! A cached icon is never looked for in another tree.
//!
//! **Origin, size, name.** The origin folder (the component's own
//! collection's [`OriginName`](crate::catalog::appstream::OriginName), but
//! for a Flatpak remote's tree), then a size folder of [`SIZES`], then the
//! file, each opened by
//! `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS)`
//! from its parent's descriptor and checked by `fstat` the same way. The
//! file is opened `O_RDONLY | O_NONBLOCK | O_NOCTTY | O_CLOEXEC`, must be a
//! regular file of at most [`MAX_FILE_BYTES`], is read with a cap of one
//! byte more, and its name must end in `.png` or `.jxl` with the bytes
//! starting with that format's signature.
//!
//! **The pick.** Among the sizes the component declares (in [`SIZES`],
//! side times scale), the smallest at or above the side asked, else the
//! largest; a missing folder or file tries the next one in that order. Any
//! refusal ends the lookup for that icon.
//!
//! **Refusals** are counted by a fixed [`Refusal`], logged once per reason,
//! never with a name. The test build alone can trust another owner than
//! root for the system's tree ([`CatalogIcons::trusting`]), for the sandbox
//! its tests build.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use hyprnux_icons::{JxlIcon, JxlRefusal, ResolvedIcon};
use hyprnux_policy::{owned_and_not_writable, Untrusted};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, ResolveFlags, Stat};
use rustix::io::Errno;

use crate::backend::SystemRoot;
use crate::catalog::appstream::{CachedIcon, CachedIcons, IconTree};
#[cfg(feature = "net")]
use crate::catalog::flatpak_source::FlatpakAppStream;
use crate::catalog::source::AppStreamSource;

/// The largest cached icon file read: the raw size of the largest declared
/// bitmap (256 × 256 RGBA), eight times Arch's largest file (32 KiB).
pub const MAX_FILE_BYTES: u64 = 256 * 1024;

/// The size folders looked in, with their side and scale. Arch declares
/// `@2` icons but ships no `@2` folder: one is simply missing.
pub const SIZES: [(&str, u32, u32); 6] = [
    ("48x48", 48, 1),
    ("64x64", 64, 1),
    ("128x128", 128, 1),
    ("48x48@2", 48, 2),
    ("64x64@2", 64, 2),
    ("128x128@2", 128, 2),
];

/// The owner every folder and file must have.
const ROOT_UID: u32 = 0;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Why a catalog icon was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Refusal {
    /// A folder or the file is not owned by the one that must own it: root,
    /// or the user in the cache's tree.
    NotOwner,
    /// A folder or the file has a group or other write bit.
    Writable,
    /// A symbolic link where a folder or the file should be.
    Link,
    /// Not a folder where one should be, or the file is not a regular one.
    NotRegularFile,
    /// The file is over [`MAX_FILE_BYTES`].
    TooLarge,
    /// The name ends in neither `.png` nor `.jxl`.
    BadExtension,
    /// The bytes do not start with the extension's signature.
    BadSignature,
    /// The image's header was refused (a JPEG XL of another side, animated,
    /// with an ICC profile...).
    BadHeader,
    /// The image did not decode.
    Decode,
}

impl Refusal {
    /// How many reasons there are.
    pub const COUNT: usize = 9;

    pub const ALL: [Self; Self::COUNT] = [
        Self::NotOwner,
        Self::Writable,
        Self::Link,
        Self::NotRegularFile,
        Self::TooLarge,
        Self::BadExtension,
        Self::BadSignature,
        Self::BadHeader,
        Self::Decode,
    ];

    /// A fixed word for the reason, for a log or a report that names no
    /// file.
    pub fn word(self) -> &'static str {
        match self {
            Self::NotOwner => "not-owner",
            Self::Writable => "writable",
            Self::Link => "link",
            Self::NotRegularFile => "not-regular-file",
            Self::TooLarge => "too-large",
            Self::BadExtension => "bad-extension",
            Self::BadSignature => "bad-signature",
            Self::BadHeader => "bad-header",
            Self::Decode => "decode",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Why one open gave no descriptor.
enum Step {
    /// Not there: try the next size (or, for the origin, give up quietly).
    Absent,
    /// Refused: the lookup ends, counted.
    Refused(Refusal),
    /// `openat2` is missing: catalog icons are off for the generation.
    Unsupported,
    /// Another error (no permission, an I/O error): the lookup ends,
    /// uncounted, since nothing about the file was refused.
    Unreadable,
}

/// The trust root, as opened for one generation.
struct Opened {
    generation: Option<u64>,
    root: Option<Arc<OwnedFd>>,
}

/// The catalog icon resolver: the trust root, its counts and logs. Shared
/// by the icon workers.
pub struct CatalogIcons {
    /// `<root>/usr/share/swcatalog/icons`; `None` looks nothing up.
    dir: Option<PathBuf>,
    /// The owner every folder and file of the system's tree must have:
    /// root, except in a test.
    owner: u32,
    opened: Mutex<Opened>,
    /// The AppStream data the catalog reads, for the cache's tree.
    source: Option<Arc<AppStreamSource>>,
    /// The person's Flatpak remotes' AppStream data, for their trees.
    #[cfg(feature = "net")]
    flatpak: Option<Arc<FlatpakAppStream>>,
    counts: [AtomicU64; Refusal::COUNT],
    logged: [AtomicBool; Refusal::COUNT],
    logged_unsupported: AtomicBool,
}

impl CatalogIcons {
    /// The catalog icons of `root`, owned by root.
    pub fn new(root: &SystemRoot) -> Self {
        Self::with_owner(Some(root.swcatalog_icons_dir()), ROOT_UID)
    }

    /// No catalog icon: every lookup is absent.
    pub fn none() -> Self {
        Self::with_owner(None, ROOT_UID)
    }

    /// The catalog icons of the sandbox `root`, whose files `owner` owns
    /// (the test's own uid). Test builds only.
    #[cfg(test)]
    pub fn trusting(root: &SystemRoot, owner: u32) -> Self {
        Self::with_owner(Some(root.swcatalog_icons_dir()), owner)
    }

    fn with_owner(dir: Option<PathBuf>, owner: u32) -> Self {
        #[cfg(test)]
        if let Some(dir) = &dir {
            let scratch = crate::test_support::scratch_root();
            assert!(
                dir.starts_with(&scratch),
                "a test asked for the real catalog icons {}; tests read a sandbox under {}",
                dir.display(),
                scratch.display()
            );
        }
        Self {
            dir,
            owner,
            opened: Mutex::new(Opened {
                generation: None,
                root: None,
            }),
            source: None,
            #[cfg(feature = "net")]
            flatpak: None,
            counts: Default::default(),
            logged: Default::default(),
            logged_unsupported: AtomicBool::new(false),
        }
    }

    /// The same, the icons of the cache's tree as `source` gives them.
    pub fn following(self, source: Arc<AppStreamSource>) -> Self {
        Self {
            source: Some(source),
            ..self
        }
    }

    /// The same, the icons of the Flatpak remotes' trees as `source` gives
    /// them.
    #[cfg(feature = "net")]
    pub fn following_flatpak(self, source: Arc<FlatpakAppStream>) -> Self {
        Self {
            flatpak: Some(source),
            ..self
        }
    }

    /// The file for `icons` drawn `side` pixels a side, read and checked,
    /// in the service's `generation`; `None` when there is none or it was
    /// refused (counted).
    pub fn resolve(&self, icons: &CachedIcons, side: u32, generation: u64) -> Option<ResolvedIcon> {
        let (root, owner) = match icons.tree {
            IconTree::System => (self.root(generation)?, self.owner),
            IconTree::Cache(read) => self.source.as_ref()?.cache_icons(read)?,
            #[cfg(feature = "net")]
            IconTree::Flatpak(read) => self.flatpak.as_ref()?.icons(read)?,
            // The Flatpak source is a `net` build's alone.
            #[cfg(not(feature = "net"))]
            IconTree::Flatpak(_) => return None,
        };
        // A Flatpak remote's size folders are directly under its `icons/`.
        let below_origin;
        let origin: &OwnedFd = if matches!(icons.tree, IconTree::Flatpak(_)) {
            &root
        } else {
            below_origin =
                self.step(generation, open_folder(&root, icons.origin.as_str(), owner))?;
            &below_origin
        };
        for (folder, pixels, icon) in pick(icons, side) {
            let name = icon.name.as_str();
            let jxl = if name.ends_with(".jxl") {
                true
            } else if name.ends_with(".png") {
                false
            } else {
                self.refuse(Refusal::BadExtension);
                return None;
            };
            let size = match open_folder(origin, folder, owner) {
                Err(Step::Absent) => continue,
                opened => self.step(generation, opened)?,
            };
            let bytes: Arc<[u8]> = match read_file(&size, name, owner) {
                Err(Step::Absent) => continue,
                read => self.step(generation, read)?.into(),
            };
            let file = if jxl {
                JxlIcon::new(bytes, pixels).map(ResolvedIcon::Jxl)
            } else {
                bytes
                    .starts_with(PNG_SIGNATURE)
                    .then_some(ResolvedIcon::Png(bytes))
            };
            if file.is_none() {
                self.refuse(Refusal::BadSignature);
            }
            return file;
        }
        None
    }

    /// Counts a drawing's refusal of a catalog icon (a JPEG XL whose
    /// header or data was refused).
    pub fn drawing_refused(&self, refusal: JxlRefusal) {
        self.refuse(match refusal {
            JxlRefusal::BadHeader => Refusal::BadHeader,
            JxlRefusal::Decode => Refusal::Decode,
        });
    }

    /// The refusals so far, by reason; only the reasons that happened.
    pub fn refusals(&self) -> Vec<(Refusal, u64)> {
        Refusal::ALL
            .into_iter()
            .map(|reason| (reason, self.counts[reason.index()].load(Ordering::Relaxed)))
            .filter(|(_, count)| *count > 0)
            .collect()
    }

    /// The trust root for `generation`, opened and checked once for it.
    fn root(&self, generation: u64) -> Option<Arc<OwnedFd>> {
        let mut opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        if opened.generation != Some(generation) {
            opened.generation = Some(generation);
            opened.root = self.open_root().map(Arc::new);
        }
        opened.root.clone()
    }

    fn open_root(&self) -> Option<OwnedFd> {
        let dir = self.dir.as_ref()?;
        let opened = rustix::fs::open(
            dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|errno| folder_step(errno, rustix::fs::lstat(dir)))
        .and_then(|fd| checked_folder(fd, self.owner));
        match opened {
            Ok(fd) => Some(fd),
            Err(Step::Refused(reason)) => {
                self.refuse(reason);
                None
            }
            Err(_) => None,
        }
    }

    /// The descriptor of one step, or `None` with its refusal counted, or
    /// catalog icons turned off for the generation when `openat2` is
    /// missing.
    fn step<T>(&self, generation: u64, opened: Result<T, Step>) -> Option<T> {
        match opened {
            Ok(value) => Some(value),
            Err(Step::Refused(reason)) => {
                self.refuse(reason);
                None
            }
            Err(Step::Unsupported) => {
                let mut opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
                if opened.generation == Some(generation) {
                    opened.root = None;
                }
                if !self.logged_unsupported.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "hyprnux-store: this kernel has no openat2; catalog icons are not shown"
                    );
                }
                None
            }
            Err(Step::Absent | Step::Unreadable) => None,
        }
    }

    fn refuse(&self, reason: Refusal) {
        self.counts[reason.index()].fetch_add(1, Ordering::Relaxed);
        if !self.logged[reason.index()].swap(true, Ordering::Relaxed) {
            eprintln!(
                "hyprnux-store: a catalog icon was refused ({}); the next ones refused for \
                 this reason are not logged",
                reason.word()
            );
        }
    }
}

/// The declared sizes of `icons` to try for `side`, in order: those at or
/// above it from the smallest, then those below from the largest (at one
/// pixel side, scale 1 first). Each size folder once, with the first icon
/// that names it; a size outside [`SIZES`] or not square is not tried.
fn pick(icons: &CachedIcons, side: u32) -> Vec<(&'static str, u32, &CachedIcon)> {
    let mut sizes: Vec<(&'static str, u32, u32, &CachedIcon)> = Vec::new();
    for icon in &icons.icons {
        let square = icon.width == icon.height;
        let Some(&(folder, width, scale)) = SIZES
            .iter()
            .find(|(_, width, scale)| square && icon.width == *width && icon.scale == *scale)
        else {
            continue;
        };
        if sizes.iter().all(|(seen, ..)| *seen != folder) {
            sizes.push((folder, width * scale, scale, icon));
        }
    }
    sizes.sort_by_key(|(_, pixels, scale, _)| {
        let below = *pixels < side;
        let distance = if below { side - pixels } else { pixels - side };
        (below, distance, *scale)
    });
    sizes
        .into_iter()
        .map(|(folder, pixels, _, icon)| (folder, pixels, icon))
        .collect()
}

/// The resolve flags of every step below the trust root.
fn beneath() -> ResolveFlags {
    ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS
}

fn step_of(errno: Errno) -> Step {
    match errno {
        Errno::NOENT => Step::Absent,
        // A link refused by `O_NOFOLLOW` or `RESOLVE_NO_SYMLINKS`, or a
        // path out of the folder (none can be: each name is one part).
        Errno::LOOP | Errno::XDEV => Step::Refused(Refusal::Link),
        Errno::NOTDIR => Step::Refused(Refusal::NotRegularFile),
        Errno::NOSYS => Step::Unsupported,
        _ => Step::Unreadable,
    }
}

/// The store's owner and write-bit rule, which every folder and file
/// passes, as this module's refusals.
fn trusted(stat: &Stat, owner: u32) -> Result<(), Step> {
    owned_and_not_writable(stat, owner).map_err(|why| {
        Step::Refused(match why {
            Untrusted::Owner => Refusal::NotOwner,
            Untrusted::Writable => Refusal::Writable,
        })
    })
}

fn checked_folder(fd: OwnedFd, owner: u32) -> Result<OwnedFd, Step> {
    let stat = rustix::fs::fstat(&fd).map_err(|_| Step::Unreadable)?;
    trusted(&stat, owner)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Err(Step::Refused(Refusal::NotRegularFile));
    }
    Ok(fd)
}

/// Folder `name` of `parent`, opened beneath it and checked.
fn open_folder(parent: &OwnedFd, name: &str, owner: u32) -> Result<OwnedFd, Step> {
    let fd = rustix::fs::openat2(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        beneath(),
    )
    .map_err(|errno| {
        folder_step(
            errno,
            rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW),
        )
    })?;
    checked_folder(fd, owner)
}

/// Why a folder did not open. `O_DIRECTORY` with `O_NOFOLLOW` says
/// `ENOTDIR` for a link as for a file: `lstat`, the link itself, tells
/// which, for the count only (nothing is opened by it).
fn folder_step(errno: Errno, lstat: rustix::io::Result<Stat>) -> Step {
    match (errno, lstat) {
        (Errno::NOTDIR, Ok(stat)) if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink => {
            Step::Refused(Refusal::Link)
        }
        (errno, _) => step_of(errno),
    }
}

/// File `name` of `folder`, opened beneath it, checked and read whole.
fn read_file(folder: &OwnedFd, name: &str, owner: u32) -> Result<Vec<u8>, Step> {
    let fd = rustix::fs::openat2(
        folder,
        name,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
        beneath(),
    )
    .map_err(step_of)?;
    let stat = rustix::fs::fstat(&fd).map_err(|_| Step::Unreadable)?;
    trusted(&stat, owner)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(Step::Refused(Refusal::NotRegularFile));
    }
    if stat.st_size < 0 || stat.st_size as u64 > MAX_FILE_BYTES {
        return Err(Step::Refused(Refusal::TooLarge));
    }
    // Read with a cap again: the file may grow after the check.
    let mut bytes = Vec::with_capacity(stat.st_size as usize);
    File::from(fd)
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Step::Unreadable)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(Step::Refused(Refusal::TooLarge));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
