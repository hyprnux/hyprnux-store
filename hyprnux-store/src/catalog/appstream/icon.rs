//! A component's icons, typed so that catalog data can never name a free
//! path. The parser touches no file; these types are what it hands the
//! icon resolver, and each says what the resolver must still check.
//!
//! - **Stock**: an [`IconName`], one plain path component (no `/`), looked
//!   up by name in the icon theme, never opened as a path.
//! - **Cached**: an [`IconName`] and a size, relative to the catalog's icons
//!   folder ([`CachedIcon::relative_path`], `<width>x<height>[@<scale>]/
//!   <name>`). The folder is the caller's: Arch's is
//!   `/usr/share/swcatalog/icons/<origin>/`, with `<origin>` the
//!   collection's [`OriginName`](super::OriginName) (one plain name too),
//!   Flatpak's is the remote's `active/icons/`. [`CachedIcons`] carries a
//!   component's cached icons with that origin.
//! - **Remote**: a [`RawUrl`](super::RawUrl), kept and never fetched here.
//! - **Local**: an absolute path is kept only when, after normalization
//!   (`//` and `.` dropped; any `..` refuses it, since resolving it by text
//!   is wrong across links), it lies under one of the folders the caller
//!   trusts for this catalog ([`Origin`]). It becomes that folder plus a
//!   [`RelativeIconPath`] of plain components; anything else is dropped.
//!
//! **The resolver's contract** for a local icon: open [`LocalIcon::dir`]
//! as a directory, then the relative path beneath it without following any
//! link (`openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS`, or one
//! `openat(O_NOFOLLOW)` per component), and read only a regular file, with
//! the image bounds of `docs/architecture.md` (Media). Never join the two
//! into one string and `open` it: a link inside the cache folder would
//! escape it, and only the filesystem can tell.

use std::fmt;
use std::path::{Path, PathBuf};

use super::component::{OriginName, RawUrl};

/// Longest [`IconName`] and each part of a local path: the file name limit.
pub const ICON_NAME_MAX: usize = 255;
/// Most parts of a local icon's path below its folder (`64x64/apps/x.png`
/// is 3).
pub const LOCAL_PARTS_MAX: usize = 8;

/// Why a name or path is not a safe one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathRefusal {
    Empty,
    TooLong,
    /// `.` or `..`.
    Dots,
    /// A `/` in what must be one component.
    Slash,
    /// A NUL or another control character.
    BadChar,
    /// A local path or folder that does not start with `/`.
    NotAbsolute,
    /// A local path under none of the origin's folders.
    Outside,
    /// More parts than [`LOCAL_PARTS_MAX`].
    TooDeep,
}

/// Whether `text` is one plain path component of at most `max` bytes.
pub(super) fn plain_component(text: &str, max: usize) -> Result<(), PathRefusal> {
    if text.is_empty() {
        return Err(PathRefusal::Empty);
    }
    if text.len() > max {
        return Err(PathRefusal::TooLong);
    }
    if text == "." || text == ".." {
        return Err(PathRefusal::Dots);
    }
    if text.contains('/') {
        return Err(PathRefusal::Slash);
    }
    if text.chars().any(char::is_control) {
        return Err(PathRefusal::BadChar);
    }
    Ok(())
}

/// One plain path component: a theme icon name (`firefox`) or a cached
/// icon's file name (`firefox_firefox.jxl`). See [`plain_component`]'s
/// rule: not empty, not `.` or `..`, no `/`, no control character, at most
/// [`ICON_NAME_MAX`] bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IconName(String);

impl IconName {
    pub fn new(text: &str) -> Result<Self, PathRefusal> {
        plain_component(text, ICON_NAME_MAX)?;
        Ok(Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for IconName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An absolute folder the caller trusts for a catalog's local icons, in
/// plain form: starts with `/`, then at least one plain component (no `.`,
/// `..` or empty part; one trailing `/` is allowed). `/` itself is refused:
/// it would let any path through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconDir {
    path: PathBuf,
    parts: Vec<String>,
}

impl IconDir {
    pub fn new(path: &str) -> Result<Self, PathRefusal> {
        let rest = path.strip_prefix('/').ok_or(PathRefusal::NotAbsolute)?;
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        let parts: Vec<String> = rest.split('/').map(str::to_string).collect();
        for part in &parts {
            plain_component(part, ICON_NAME_MAX)?;
        }
        Ok(Self {
            path: PathBuf::from(path),
            parts,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Which tree a collection, and so its cached icons, was read from: the
/// system's folder, or one read of the user's AppStream cache, numbered so
/// an icon drawn from one read is never kept for another. The icon
/// resolver looks a cached icon up in its own tree only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum IconTree {
    #[default]
    System,
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    Cache(u64),
    /// One remote's AppStream data in one read of the person's Flatpak
    /// installation, numbered as each is (`catalog::flatpak_source`): its
    /// cached icons are the size folders straight under that read's
    /// `active/icons/` (no folder of the collection's origin between), never
    /// another remote's or an older read's.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    Flatpak(u64),
}

/// What the caller knows of a collection, never read from it: the folders
/// its local icons may be in, the tree it is read from, and whether its
/// `<provides><id>` are read (Flathub's data and the distribution's
/// catalog; never another remote's).
/// [`Origin::default`] trusts no folder, so every local icon is dropped,
/// is the system's tree and reads no `<provides>`.
#[derive(Debug, Clone, Default)]
pub struct Origin {
    icon_dirs: Vec<IconDir>,
    tree: IconTree,
    provides: bool,
}

impl Origin {
    pub fn new(icon_dirs: impl IntoIterator<Item = IconDir>) -> Self {
        Self {
            icon_dirs: icon_dirs.into_iter().collect(),
            tree: IconTree::System,
            provides: false,
        }
    }

    /// The same, reading each component's `<provides><id>`: the ids the app
    /// was known by, which only the Flathub link compares.
    pub fn with_provides(self) -> Self {
        Self {
            provides: true,
            ..self
        }
    }

    pub(super) fn reads_provides(&self) -> bool {
        self.provides
    }

    /// The same, read from `tree`.
    pub fn in_tree(self, tree: IconTree) -> Self {
        Self { tree, ..self }
    }

    pub fn tree(&self) -> IconTree {
        self.tree
    }

    /// `text`, a local icon's path, as a folder of this origin and a plain
    /// relative path under it.
    pub(super) fn local(&self, text: &str) -> Result<(IconDir, RelativeIconPath), PathRefusal> {
        let rest = text.strip_prefix('/').ok_or(PathRefusal::NotAbsolute)?;
        let mut parts = Vec::new();
        for part in rest.split('/') {
            match part {
                "" | "." => {}
                ".." => return Err(PathRefusal::Dots),
                part => {
                    plain_component(part, ICON_NAME_MAX)?;
                    parts.push(part);
                }
            }
        }
        let dir = self
            .icon_dirs
            .iter()
            .filter(|dir| parts.len() > dir.parts.len())
            .find(|dir| dir.parts.iter().zip(&parts).all(|(a, b)| a == b))
            .ok_or(PathRefusal::Outside)?;
        let relative = &parts[dir.parts.len()..];
        if relative.len() > LOCAL_PARTS_MAX {
            return Err(PathRefusal::TooDeep);
        }
        Ok((dir.clone(), RelativeIconPath(relative.join("/"))))
    }
}

/// A path below a trusted folder: one to [`LOCAL_PARTS_MAX`] plain
/// components joined by `/`, never absolute, never `..`. Resolve it as the
/// module's contract says, never by joining strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelativeIconPath(String);

impl RelativeIconPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn parts(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }
}

/// An icon of the catalog's own cache.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CachedIcon {
    pub name: IconName,
    pub width: u32,
    pub height: u32,
    /// 1 unless the data says otherwise.
    pub scale: u32,
}

impl CachedIcon {
    /// The icon's path relative to the catalog's icons folder:
    /// `48x48/firefox_firefox.jxl`, `128x128@2/…` for a scale of 2. Made of
    /// numbers and an [`IconName`], so it is always two plain components.
    pub fn relative_path(&self) -> String {
        let size = match self.scale {
            1 => format!("{}x{}", self.width, self.height),
            scale => format!("{}x{}@{scale}", self.width, self.height),
        };
        format!("{size}/{}", self.name)
    }
}

/// A component's cached icons and its collection's origin, the folder they
/// are in (`/usr/share/swcatalog/icons/<origin>/`): what the catalog icon
/// resolver is handed, never a path. It stays with its component through
/// the merge, so a cached icon is only ever looked for under its own
/// collection's folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CachedIcons {
    /// The tree the collection was read from.
    pub tree: IconTree,
    pub origin: OriginName,
    /// In the catalog's order; never empty.
    pub icons: Vec<CachedIcon>,
}

impl CachedIcons {
    /// The cached ones of `icons`, under `origin` in `tree`; `None` when
    /// the collection has no valid origin or the component no cached icon.
    pub fn of(tree: IconTree, origin: Option<&OriginName>, icons: &[Icon]) -> Option<Self> {
        let origin = origin?.clone();
        let icons: Vec<CachedIcon> = icons
            .iter()
            .filter_map(|icon| match icon {
                Icon::Cached(cached) => Some(cached.clone()),
                _ => None,
            })
            .collect();
        (!icons.is_empty()).then_some(Self {
            tree,
            origin,
            icons,
        })
    }
}

/// An icon on a server, never fetched by the catalog reader (the store
/// ignores remote icons: `docs/architecture.md`, Media).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteIcon {
    pub url: RawUrl,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// A local icon, under a folder the caller trusts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalIcon {
    pub dir: IconDir,
    pub path: RelativeIconPath,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// One `<icon>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Icon {
    Stock(IconName),
    Cached(CachedIcon),
    Remote(RemoteIcon),
    Local(LocalIcon),
}
