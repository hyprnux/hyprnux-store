//! The system installation (`/var/lib/flatpak`), read directly and never
//! through Flatpak: each level opened by descriptor without following a
//! link, each folder and file the trusted owner's and writable by nobody
//! else, `active` resolved by one `readlinkat` to one hexadecimal
//! component. Its content is not trusted: what is not as expected is left
//! out and counted, never an error.
//!
//! What is read:
//!
//! - `repo/config` (an ostree key file): the `[remote "name"]` groups, and
//!   of each its `url`, `gpg-verify` and `xa.disable`; no other key;
//! - `app/<id>/<arch>/<branch>/active`: an app is deployed when that link
//!   points to one commit folder (64 hexadecimal digits) that opens as a
//!   trusted folder. Its origin is the one remote whose
//!   `repo/refs/remotes/<remote>/app/<id>/<arch>/<branch>` is a small
//!   regular file; none, or several, leave the app out.
//!
//! Every list is bounded (see the `MAX_` constants): a folder past its
//! bound is read up to it and counted once as `TooMany`.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{Dir, FileType, Mode, OFlags};
use rustix::io::Errno;

use super::{SystemApp, SystemFlatpak, SystemRemote, SystemSkip};
use crate::backend::SystemRoot;
use crate::helper::root::{check_dir, open_dir_at, DirRefused, HelperRoot};
use crate::ident::{FlatpakRef, RemoteName, Sha256Hex};

/// The installation's folder as it is on the system: the trusted root
/// ([`SystemRoot::trust`]) puts it under its own base, so a sandbox reads
/// its own copy and never the real one.
const SYSTEM_DIR: &str = "/var/lib/flatpak";

/// The most entries read in `app/`.
pub const MAX_APP_IDS: usize = 4096;
/// The most arches, and the most branches, read for one app.
pub const MAX_ARCHES: usize = 8;
pub const MAX_BRANCHES: usize = 8;
/// The most apps kept.
pub const MAX_APPS: usize = 2048;
/// The most remotes read, in `repo/config` and in `repo/refs/remotes`.
pub const MAX_REMOTES: usize = 64;
/// The biggest `repo/config` read.
pub const MAX_CONFIG_BYTES: u64 = 64 * 1024;
/// The most lines of one `[remote]` group, and the longest line.
pub const MAX_GROUP_LINES: usize = 512;
pub const MAX_LINE_BYTES: usize = 4096;
/// The biggest ref file (a commit's checksum and a newline) looked at.
pub const MAX_REF_FILE_BYTES: u64 = 128;

/// How a file is opened: never through a link, never waiting on a pipe or
/// a device, never inherited by a child.
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// The system installation under `root`: its remotes and its apps; empty
/// when it is not there. A sandbox root is read as its own user's, and a
/// root that cannot be trusted ([`SystemRoot::trust`] is `None`) reads
/// nothing.
pub fn read(root: &SystemRoot) -> SystemFlatpak {
    let Some(trust) = root.trust() else {
        return SystemFlatpak::default();
    };
    let mut skips = Skips::default();
    let (remotes, apps) = read_installation(&trust, &mut skips);
    SystemFlatpak {
        remotes,
        apps,
        skipped: skips.0,
    }
}

/// Each reason an entry was left out, with how many were, in the order the
/// reasons first came up.
#[derive(Default)]
struct Skips(Vec<(SystemSkip, usize)>);

impl Skips {
    fn add(&mut self, skip: SystemSkip) {
        match self.0.iter_mut().find(|(known, _)| *known == skip) {
            Some((_, count)) => *count += 1,
            None => self.0.push((skip, 1)),
        }
    }

    /// Counts why a folder was refused. One that is not there is no skip.
    fn refused(&mut self, why: &DirRefused) {
        if let Some(skip) = skip_of(why) {
            self.add(skip);
        }
    }
}

/// What a refused folder is counted as; `None` for one that is not there.
fn skip_of(why: &DirRefused) -> Option<SystemSkip> {
    match why {
        DirRefused::Missing(_) => None,
        DirRefused::Symlink(_) => Some(SystemSkip::Link),
        DirRefused::NotADirectory(_) | DirRefused::BadPath(_) => Some(SystemSkip::BadName),
        DirRefused::Untrusted(..) => Some(SystemSkip::NotOwned),
        DirRefused::Io(..) => Some(SystemSkip::Unreadable),
    }
}

fn read_installation(trust: &HelperRoot, skips: &mut Skips) -> (Vec<SystemRemote>, Vec<SystemApp>) {
    let top = match trust.open_dir(Path::new(SYSTEM_DIR)) {
        Ok(top) => top,
        Err(why) => {
            skips.refused(&why);
            return (Vec::new(), Vec::new());
        }
    };
    let owner = trust.owner();
    let repo = open_trusted(&top, OsStr::new("repo"), owner, skips);
    let remotes = repo
        .as_ref()
        .map(|repo| read_config(repo, owner, skips))
        .unwrap_or_default();
    let mut apps = Vec::new();
    if let Some(app) = open_trusted(&top, OsStr::new("app"), owner, skips) {
        let origins = Origins::open(repo.as_ref(), owner, skips);
        let mut reader = Reader {
            owner,
            origins,
            apps: Vec::new(),
            skips,
        };
        reader.read_ids(&app);
        apps = reader.apps;
    }
    (remotes, apps)
}

/// `name` in `parent`, opened without following a link and held to the
/// owner and write-bit rule; the reason it was refused is counted.
fn open_trusted(parent: &OwnedFd, name: &OsStr, owner: u32, skips: &mut Skips) -> Option<OwnedFd> {
    match open_checked(parent, name, owner) {
        Ok(fd) => Some(fd),
        Err(why) => {
            skips.refused(&why);
            None
        }
    }
}

fn open_checked(parent: &OwnedFd, name: &OsStr, owner: u32) -> Result<OwnedFd, DirRefused> {
    let here = Path::new(name);
    let fd = open_dir_at(parent, name, here)?;
    check_dir(&fd, here, owner)?;
    Ok(fd)
}

/// The names in `dir` but `.` and `..`, sorted, at most `max`; the flag
/// says there were more.
fn list(dir: &OwnedFd, max: usize) -> Result<(Vec<Vec<u8>>, bool), Errno> {
    let mut entries = Dir::read_from(dir)?;
    let mut names = Vec::new();
    while let Some(entry) = entries.read() {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        if names.len() == max {
            names.sort();
            return Ok((names, true));
        }
        names.push(name.to_vec());
    }
    names.sort();
    Ok((names, false))
}

/// `app/<id>/<arch>/<branch>` as a ref, when the three are valid together.
fn app_ref(id: &str, arch: &str, branch: &str) -> Option<FlatpakRef> {
    format!("app/{id}/{arch}/{branch}").parse().ok()
}

/// Whether each part is one a ref takes, tried in a ref whose other parts
/// are good, so a folder with a bad name is never opened.
fn id_ok(id: &str) -> bool {
    app_ref(id, "x86_64", "stable").is_some()
}

fn arch_ok(arch: &str) -> bool {
    app_ref("org.example.App", arch, "stable").is_some()
}

fn branch_ok(branch: &str) -> bool {
    app_ref("org.example.App", "x86_64", branch).is_some()
}

/// The remotes `repo/refs/remotes` holds, each with its `app/` folder
/// open: where an app's origin is looked for.
struct Origins {
    remotes: Vec<(RemoteName, OwnedFd)>,
}

impl Origins {
    fn open(repo: Option<&OwnedFd>, owner: u32, skips: &mut Skips) -> Self {
        let mut origins = Self {
            remotes: Vec::new(),
        };
        let Some(repo) = repo else {
            return origins;
        };
        let Some(refs) = open_trusted(repo, OsStr::new("refs"), owner, skips) else {
            return origins;
        };
        let Some(remotes) = open_trusted(&refs, OsStr::new("remotes"), owner, skips) else {
            return origins;
        };
        let (names, more) = match list(&remotes, MAX_REMOTES) {
            Ok(listed) => listed,
            Err(_) => {
                skips.add(SystemSkip::Unreadable);
                return origins;
            }
        };
        if more {
            skips.add(SystemSkip::TooMany);
        }
        for name in names {
            let Some(remote) = std::str::from_utf8(&name)
                .ok()
                .and_then(|name| name.parse::<RemoteName>().ok())
            else {
                skips.add(SystemSkip::BadName);
                continue;
            };
            let Some(folder) = open_trusted(&remotes, OsStr::from_bytes(&name), owner, skips)
            else {
                continue;
            };
            // A remote that offers runtimes only has no `app/`: not a skip.
            if let Ok(apps) = open_checked(&folder, OsStr::new("app"), owner) {
                origins.remotes.push((remote, apps));
            }
        }
        origins
    }

    /// The remotes that hold `reference`'s ref file. A ref folder or file
    /// that is a link, not the owner's, writable by others, not a regular
    /// file or too big is the reason this lookup gave nothing.
    fn holding(
        &self,
        id: &str,
        arch: &str,
        branch: &str,
        owner: u32,
    ) -> Result<Vec<&RemoteName>, SystemSkip> {
        let mut holding = Vec::new();
        for (remote, apps) in &self.remotes {
            if has_ref_file(apps, id, arch, branch, owner)? {
                holding.push(remote);
            }
        }
        Ok(holding)
    }
}

/// Whether `<apps>/<id>/<arch>/<branch>` is a small regular file of the
/// owner's.
fn has_ref_file(
    apps: &OwnedFd,
    id: &str,
    arch: &str,
    branch: &str,
    owner: u32,
) -> Result<bool, SystemSkip> {
    let step = |parent: &OwnedFd, name: &str| match open_checked(parent, OsStr::new(name), owner) {
        Ok(fd) => Ok(Some(fd)),
        Err(DirRefused::Missing(_)) => Ok(None),
        Err(why) => Err(skip_of(&why).unwrap_or(SystemSkip::Unreadable)),
    };
    let Some(id_dir) = step(apps, id)? else {
        return Ok(false);
    };
    let Some(arch_dir) = step(&id_dir, arch)? else {
        return Ok(false);
    };
    let fd = match rustix::fs::openat(&arch_dir, branch, FILE_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(false),
        Err(Errno::LOOP) => return Err(SystemSkip::Link),
        Err(_) => return Err(SystemSkip::Unreadable),
    };
    let stat = rustix::fs::fstat(&fd).map_err(|_| SystemSkip::Unreadable)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(SystemSkip::BadName);
    }
    owned_and_not_writable(&stat, owner).map_err(|_| SystemSkip::NotOwned)?;
    if u64::try_from(stat.st_size).unwrap_or(u64::MAX) > MAX_REF_FILE_BYTES {
        return Err(SystemSkip::TooLarge);
    }
    Ok(true)
}

/// The walk of `app/`.
struct Reader<'a> {
    owner: u32,
    origins: Origins,
    apps: Vec<SystemApp>,
    skips: &'a mut Skips,
}

impl Reader<'_> {
    /// The valid names in `dir` (at most `max`), sorted; a name that is not
    /// UTF-8 or that `valid` refuses is counted and left out.
    fn names(&mut self, dir: &OwnedFd, max: usize, valid: fn(&str) -> bool) -> Vec<String> {
        let (listed, more) = match list(dir, max) {
            Ok(listed) => listed,
            Err(_) => {
                self.skips.add(SystemSkip::Unreadable);
                return Vec::new();
            }
        };
        if more {
            self.skips.add(SystemSkip::TooMany);
        }
        let mut names = Vec::new();
        for name in listed {
            match String::from_utf8(name) {
                Ok(name) if valid(&name) => names.push(name),
                _ => self.skips.add(SystemSkip::BadName),
            }
        }
        names
    }

    fn read_ids(&mut self, app: &OwnedFd) {
        for id in self.names(app, MAX_APP_IDS, id_ok) {
            if self.apps.len() == MAX_APPS {
                self.skips.add(SystemSkip::TooMany);
                return;
            }
            let Some(id_dir) = open_trusted(app, OsStr::new(&id), self.owner, self.skips) else {
                continue;
            };
            self.read_arches(&id_dir, &id);
        }
    }

    fn read_arches(&mut self, id_dir: &OwnedFd, id: &str) {
        for arch in self.names(id_dir, MAX_ARCHES, arch_ok) {
            let Some(arch_dir) = open_trusted(id_dir, OsStr::new(&arch), self.owner, self.skips)
            else {
                continue;
            };
            self.read_branches(&arch_dir, id, &arch);
        }
    }

    fn read_branches(&mut self, arch_dir: &OwnedFd, id: &str, arch: &str) {
        for branch in self.names(arch_dir, MAX_BRANCHES, branch_ok) {
            let Some(branch_dir) =
                open_trusted(arch_dir, OsStr::new(&branch), self.owner, self.skips)
            else {
                continue;
            };
            self.read_deployment(&branch_dir, id, arch, &branch);
        }
    }

    /// One `<id>/<arch>/<branch>`: kept when `active` resolves and one
    /// remote is its origin.
    fn read_deployment(&mut self, branch_dir: &OwnedFd, id: &str, arch: &str, branch: &str) {
        if self.apps.len() == MAX_APPS {
            self.skips.add(SystemSkip::TooMany);
            return;
        }
        if !self.deployed(branch_dir) {
            return;
        }
        let Some(reference) = app_ref(id, arch, branch) else {
            self.skips.add(SystemSkip::BadName);
            return;
        };
        let holding = match self.origins.holding(id, arch, branch, self.owner) {
            Ok(holding) => holding,
            Err(skip) => {
                self.skips.add(skip);
                return;
            }
        };
        match holding[..] {
            [origin] => self.apps.push(SystemApp {
                reference,
                origin: origin.clone(),
            }),
            _ => self.skips.add(SystemSkip::OriginUnknown),
        }
    }

    /// Whether `active` is a link to one commit folder that opens: the
    /// link is read, never followed; its target must be exactly one
    /// component of 64 lowercase hexadecimal digits, and is then opened
    /// relative to the folder holding the link.
    fn deployed(&mut self, branch_dir: &OwnedFd) -> bool {
        let target = match rustix::fs::readlinkat(branch_dir, "active", Vec::new()) {
            Ok(target) => target,
            // No deployment (an install that did not finish).
            Err(Errno::NOENT) => {
                self.skips.add(SystemSkip::Unreadable);
                return false;
            }
            // `active` is not a link.
            Err(Errno::INVAL) => {
                self.skips.add(SystemSkip::BadName);
                return false;
            }
            Err(_) => {
                self.skips.add(SystemSkip::Unreadable);
                return false;
            }
        };
        let commit = target
            .to_str()
            .ok()
            .filter(|target| target.parse::<Sha256Hex>().is_ok());
        let Some(commit) = commit else {
            self.skips.add(SystemSkip::BadName);
            return false;
        };
        match open_checked(branch_dir, OsStr::new(commit), self.owner) {
            Ok(_) => true,
            // A link to a folder that is not there.
            Err(DirRefused::Missing(_)) => {
                self.skips.add(SystemSkip::Unreadable);
                false
            }
            Err(why) => {
                self.skips.refused(&why);
                false
            }
        }
    }
}

/// `repo/config`, read whole (never past [`MAX_CONFIG_BYTES`]) from the open
/// folder: its remotes.
fn read_config(repo: &OwnedFd, owner: u32, skips: &mut Skips) -> Vec<SystemRemote> {
    let fd = match rustix::fs::openat(repo, "config", FILE_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Vec::new(),
        Err(Errno::LOOP) => {
            skips.add(SystemSkip::Link);
            return Vec::new();
        }
        Err(_) => {
            skips.add(SystemSkip::Unreadable);
            return Vec::new();
        }
    };
    let Ok(stat) = rustix::fs::fstat(&fd) else {
        skips.add(SystemSkip::Unreadable);
        return Vec::new();
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        skips.add(SystemSkip::BadName);
        return Vec::new();
    }
    if owned_and_not_writable(&stat, owner).is_err() {
        skips.add(SystemSkip::NotOwned);
        return Vec::new();
    }
    if u64::try_from(stat.st_size).unwrap_or(u64::MAX) > MAX_CONFIG_BYTES {
        skips.add(SystemSkip::TooLarge);
        return Vec::new();
    }
    // The file may grow after the check: the cap holds anyway.
    let mut bytes = Vec::new();
    if File::from(fd)
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        skips.add(SystemSkip::Unreadable);
        return Vec::new();
    }
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        skips.add(SystemSkip::TooLarge);
        return Vec::new();
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        skips.add(SystemSkip::Unreadable);
        return Vec::new();
    };
    parse_config(text, skips)
}

/// What one `[remote "name"]` group says of the three keys read.
struct RawRemote {
    name: RemoteName,
    url: Option<String>,
    gpg_verify: Option<String>,
    disabled: Option<String>,
    lines: usize,
}

/// Which group the lines being read belong to.
enum Group {
    /// None yet, or one that is not a remote's.
    Other,
    /// A remote's, by its place in the list.
    Remote(usize),
    /// A remote's that is left out (a bad or repeated name, too many).
    Ignored,
}

/// The remotes of an ostree `config`: `[remote "name"]` groups, read the
/// way GLib's key files are (a later key replaces an earlier one, spaces
/// around `=` do not count). A remote named in two groups is left out
/// whole, as are those past [`MAX_REMOTES`], one whose group is longer than
/// [`MAX_GROUP_LINES`] and, with the whole file, a line past
/// [`MAX_LINE_BYTES`].
fn parse_config(text: &str, skips: &mut Skips) -> Vec<SystemRemote> {
    let mut raw: Vec<RawRemote> = Vec::new();
    let mut dropped: BTreeSet<RemoteName> = BTreeSet::new();
    let mut group = Group::Other;
    for line in text.lines() {
        if line.len() > MAX_LINE_BYTES {
            skips.add(SystemSkip::TooLarge);
            return Vec::new();
        }
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = match remote_group_name(header) {
                None => Group::Other,
                Some(name) => open_group(name, &mut raw, &mut dropped, skips),
            };
            continue;
        }
        // Every line under a remote's header counts toward its bound, blank
        // and comment lines included.
        if let Group::Remote(at) = group {
            raw[at].lines += 1;
            if raw[at].lines > MAX_GROUP_LINES {
                let name = raw.remove(at).name;
                dropped.insert(name);
                skips.add(SystemSkip::TooLarge);
                group = Group::Ignored;
            }
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Group::Remote(at) = group else {
            continue;
        };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = Some(value.trim().to_string());
        match key.trim() {
            "url" => raw[at].url = value,
            "gpg-verify" => raw[at].gpg_verify = value,
            "xa.disable" => raw[at].disabled = value,
            _ => {}
        }
    }
    raw.into_iter()
        .map(|remote| SystemRemote {
            is_flathub: remote
                .url
                .as_deref()
                .is_some_and(hyprnux_flathub_file::is_flathub_url),
            // ostree's default is to check; a value counts as checked only
            // when GLib reads it as true (`true` or `1`), so any other value
            // is unverified.
            verified: remote.gpg_verify.as_deref().is_none_or(key_file_true),
            // `xa.disable` is read with `g_key_file_get_boolean`: `true` or
            // `1` disables the remote, as for Flatpak itself.
            disabled: remote.disabled.as_deref().is_some_and(key_file_true),
            name: remote.name,
        })
        .collect()
}

/// Whether a key file's boolean reads as true the way GLib's
/// `g_key_file_get_boolean` reads it: `true` or `1`, nothing else.
fn key_file_true(value: &str) -> bool {
    value == "true" || value == "1"
}

/// The name in `remote "name"` when `header` is that of a remote's group
/// (a bad name is judged by [`open_group`]); `None` for any other group.
fn remote_group_name(header: &str) -> Option<&str> {
    header
        .strip_prefix("remote \"")
        .and_then(|rest| rest.strip_suffix('"'))
}

/// The group of a remote named `name` as the file opens it.
fn open_group(
    name: &str,
    raw: &mut Vec<RawRemote>,
    dropped: &mut BTreeSet<RemoteName>,
    skips: &mut Skips,
) -> Group {
    let Ok(name) = name.parse::<RemoteName>() else {
        skips.add(SystemSkip::BadName);
        return Group::Ignored;
    };
    if dropped.contains(&name) {
        skips.add(SystemSkip::BadName);
        return Group::Ignored;
    }
    if let Some(at) = raw.iter().position(|known| known.name == name) {
        // Two groups for one remote: GLib would merge them, so what the
        // remote is cannot be told from either.
        raw.remove(at);
        dropped.insert(name);
        skips.add(SystemSkip::BadName);
        return Group::Ignored;
    }
    if raw.len() == MAX_REMOTES {
        skips.add(SystemSkip::TooMany);
        return Group::Ignored;
    }
    raw.push(RawRemote {
        name,
        url: None,
        gpg_verify: None,
        disabled: None,
        lines: 0,
    });
    Group::Remote(raw.len() - 1)
}
