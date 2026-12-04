//! What an app may reach, as a review shows it, from its metadata
//! (`autoupdate::flatpak::Metadata::permissions`): bounded, cleaned of
//! control characters.
//!
//! Only what the app is granted is listed: a negation (`!home`,
//! `!network`) takes access away and is no line of the summary. The flags
//! (`network`, `unrestricted_home`, `host_filesystem` and the ones below)
//! are read from everything the metadata says, before any bound, so a long
//! list never hides the home folder or a way out of the app's own space:
//!
//! - `escapes_sandbox`: a bus name that lets the app act outside its own
//!   space (`org.freedesktop.Flatpak`, `org.freedesktop.systemd1`, the
//!   portal's permission store, any name of the system bus), or a whole
//!   bus (`session-bus`, `system-bus`);
//! - `devel`: `features=devel`;
//! - `secrets_sockets`: the SSH agent, the GPG agent, smart cards;
//! - `printing`: the print service;
//! - `starts_with_session`: a place the app may write that runs when the
//!   person signs in or starts a program (`autostart`, `~/.bashrc`, the
//!   user services, Flatpak's own folder, `~/.local/bin`, the launchers).
//!   The whole home folder and the whole computer have their own flags and
//!   are not repeated here.
//!
//! A filesystem grant is read as Flatpak 1.18 reads it: cut at the first
//! `:` (only a mode of exactly `ro` leaves it read only; any other suffix
//! leaves the write), `home/<path>` is `~/<path>`, and `home/`, `home/.`,
//! `~/` are the home, `host`, `host/`, `host-root` the computer.
//!
//! What the summary does not read (a `[Policy …]`, `[USB Devices]` or
//! `[X-DConf]` section, an unknown `[Context]` key) is not described, only
//! said: `unlisted`.

use std::collections::BTreeSet;

use crate::invisible::is_invisible;

/// The most entries one list of the summary holds.
pub const LIST_MAX: usize = 32;
/// The most characters one entry holds.
pub const ENTRY_MAX: usize = 128;

/// The `[Context] features` Flatpak knows.
const FEATURES: [&str; 5] = [
    "devel",
    "multiarch",
    "bluetooth",
    "canbus",
    "per-app-dev-shm",
];

/// Bus names that, talked to or owned, let an app act outside its own
/// space: `flatpak-spawn --host`, the system manager, the permission store.
/// `org.freedesktop.Flatpak.*` (every name under the first one) counts too.
const ESCAPE_NAMES: [&str; 3] = [
    "org.freedesktop.Flatpak",
    "org.freedesktop.systemd1",
    "org.freedesktop.impl.portal.PermissionStore",
];

/// Places, from the home folder, that run when the person signs in or
/// starts a program. A write to one of them, or to a folder that holds one,
/// outlives the app.
const SESSION_START: &[&[&str]] = &[
    &[".config", "autostart"],
    &[".config", "systemd"],
    &[".config", "environment.d"],
    &[".bashrc"],
    &[".bash_profile"],
    &[".bash_login"],
    &[".profile"],
    &[".zshrc"],
    &[".zprofile"],
    &[".zshenv"],
    &[".xprofile"],
    &[".local", "share", "flatpak"],
    &[".local", "bin"],
    &[".local", "share", "applications"],
];

/// An app's permissions, in the few words a review shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionSummary {
    /// `shared=network`.
    pub network: bool,
    /// `filesystems=`, each grant as given (its `:ro` or `:create` too).
    pub filesystems: Vec<String>,
    /// `devices=`.
    pub devices: Vec<String>,
    /// `sockets=`.
    pub sockets: Vec<String>,
    /// `features=`, the ones granted (`devel`, `bluetooth`, `canbus`,
    /// `multiarch`, `per-app-dev-shm`); a word Flatpak does not know is left
    /// out and says `truncated`.
    pub features: Vec<String>,
    /// `persistent=`: the folders of the home folder the app keeps.
    pub persistent: Vec<String>,
    /// The session bus names it may talk to or own, bounded and cleaned.
    pub session_bus_names: Vec<String>,
    /// The system bus names it may talk to or own, bounded and cleaned.
    pub system_bus_names: Vec<String>,
    /// How many session bus names it may talk to or own (all of them, not
    /// only the ones in `session_bus_names`).
    pub session_bus_talk: usize,
    /// How many system bus names it may talk to or own.
    pub system_bus_talk: usize,
    /// `filesystems` holds `home`: the whole home folder.
    pub unrestricted_home: bool,
    /// `filesystems` holds `host` or `host-root`: the whole computer's files.
    pub host_filesystem: bool,
    /// It can act outside its own space: see the module's words.
    pub escapes_sandbox: bool,
    /// `features=devel`.
    pub devel: bool,
    /// `sockets` holds `ssh-auth`, `gpg-agent` or `pcsc`.
    pub secrets_sockets: bool,
    /// `sockets` holds `cups`.
    pub printing: bool,
    /// It may write a place that runs when a session or a program starts.
    pub starts_with_session: bool,
    /// A list or an entry was cut or left out to stay within the bounds
    /// ([`LIST_MAX`], [`ENTRY_MAX`]): the review says there is more.
    pub truncated: bool,
    /// The metadata asks for something this summary does not read: a key
    /// of `[Context]` other than the six above (and `unset-environment`,
    /// which only takes away), or a section that is neither `[Context]`, a
    /// bus policy, `[Environment]` (the app's own variables, inside its own
    /// space) nor one that describes the app: `[Policy …]`, `[USB Devices]`,
    /// `[X-DConf]` (host settings copied in), `[Accessibility Bus Policy]`,
    /// one Flatpak adds later. Set by
    /// `autoupdate::flatpak::Metadata::permissions`; the review never says
    /// « nothing » then.
    pub unlisted: bool,
}

/// A grant without its mode: `home:ro` is `home`. Cut at the first `:`, as
/// Flatpak cuts a grant (a later one belongs to the mode).
fn base(entry: &str) -> &str {
    entry.split_once(':').map_or(entry, |(base, _)| base)
}

/// The name a grant is about: without its mode (`home:ro`), and a
/// conditional one (`if:x11:has-wayland`) by the name it is conditional on:
/// a grant that may apply counts as one.
fn grant_name(entry: &str) -> &str {
    match entry.strip_prefix("if:") {
        Some(rest) => rest.split(':').next().unwrap_or(rest),
        None => base(entry),
    }
}

/// `entry` without the characters a person could be misled by in a name
/// shown as text ([`is_invisible`]).
fn clean(entry: &str) -> String {
    entry.chars().filter(|c| !is_invisible(*c)).collect()
}

/// The grants of `values` (a negation, an empty part grants nothing), in
/// the set's order, cleaned and cut to the bounds. `true` when anything
/// was left out or shortened.
fn bounded(values: &BTreeSet<String>) -> (Vec<String>, bool) {
    let mut out: Vec<String> = Vec::new();
    let mut cut = false;
    for entry in granted(values) {
        let clean = clean(entry);
        if clean.is_empty() {
            cut = true;
            continue;
        }
        let shown: String = if clean.chars().count() > ENTRY_MAX {
            cut = true;
            clean.chars().take(ENTRY_MAX).collect()
        } else {
            clean
        };
        if out.contains(&shown) {
            continue;
        }
        if out.len() == LIST_MAX {
            return (out, true);
        }
        out.push(shown);
    }
    (out, cut)
}

/// The entries of `values` that grant something: not empty, not a negation.
fn granted(values: &BTreeSet<String>) -> impl Iterator<Item = &str> {
    values
        .iter()
        .map(String::as_str)
        .filter(|entry| !entry.is_empty() && !entry.starts_with('!'))
}

/// Whether `values` grants `word` or one of `words` (a mode after a `:`, or
/// a condition, does not matter).
fn grants_any(values: &BTreeSet<String>, words: &[&str]) -> bool {
    granted(values).any(|entry| words.contains(&grant_name(entry)))
}

/// The features `values` grants, once each, and `true` when a word that is
/// not one of Flatpak's was left out.
fn known_features(values: &BTreeSet<String>) -> (Vec<String>, bool) {
    let mut known = BTreeSet::new();
    let mut unknown = false;
    for entry in granted(values) {
        let name = grant_name(entry);
        if FEATURES.contains(&name) {
            known.insert(name.to_string());
        } else {
            unknown = true;
        }
    }
    (known.into_iter().collect(), unknown)
}

/// Whether a bus name it may talk to or own lets the app act outside its
/// own space. A wildcard (`org.freedesktop.*`) counts when it covers one of
/// the names; `*` covers every name.
fn name_escapes(name: &str) -> bool {
    if name == "*" {
        return true;
    }
    if name.starts_with("org.freedesktop.Flatpak.") {
        return true;
    }
    let prefix = name.strip_suffix(".*");
    ESCAPE_NAMES.iter().any(|target| {
        *target == name
            || prefix.is_some_and(|prefix| {
                *target == prefix
                    || target
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with('.'))
            })
    })
}

/// A filesystem grant cut the way Flatpak cuts it (`parse_filesystem_flags`):
/// the path, with its backslash escapes undone, up to the FIRST `:` that is
/// not escaped, and what follows that `:` (the mode) as it is. `home:x:y` is
/// the path `home` and the mode `x:y`. The entry is a list item with the key
/// file's own escapes already undone (`autoupdate::flatpak::list_items`):
/// Flatpak undoes both levels, one after the other.
fn split_entry(entry: &str) -> (String, Option<&str>) {
    let mut path = String::new();
    let mut chars = entry.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            ':' => return (path, Some(&entry[at + 1..])),
            '\\' => {
                if let Some((_, escaped)) = chars.next() {
                    path.push(escaped);
                }
            }
            other => path.push(other),
        }
    }
    (path, None)
}

/// Whether a mode (what follows the first `:`) leaves the grant read only.
/// Only `ro`, exactly: any other suffix (`rw`, `create`, an empty one, an
/// unknown or doubled one such as `ro:` or `x:create`) is at best a
/// warning for Flatpak and the access stays a write.
fn is_read_only(mode: Option<&str>) -> bool {
    mode == Some("ro")
}

/// Where a filesystem path reaches, as far as its words say.
#[derive(Debug, PartialEq, Eq)]
enum Place<'a> {
    /// The whole home folder: `home`, `~`, `~/`, `home/`, `home/.`, the
    /// user's own folder as an absolute path.
    Home,
    /// The whole computer's files: `host`, `host/`, `host-root`, `/`.
    Host,
    /// Inside the home folder, from the home folder (`xdg-config/autostart`
    /// is `.config`, `autostart`); never empty.
    InHome(Vec<&'a str>),
    /// Anything else (including the forms Flatpak refuses).
    Elsewhere,
}

/// `kept` followed by the parts of `tail`, resolved the way Flatpak does
/// (`//`, `/./` and a trailing `/` or `/.` are nothing); `..` goes one back
/// and, past the start, stays at the start (Flatpak refuses `..`; here the
/// path reads as wide as it can).
fn resolve<'a>(mut kept: Vec<&'a str>, tail: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    for part in tail {
        match part {
            "" | "." => {}
            ".." => {
                kept.pop();
            }
            other => kept.push(other),
        }
    }
    kept
}

/// The place a path (a grant without its mode, escapes undone) reaches,
/// from Flatpak's `flatpak_context_parse_filesystem`: the special words
/// (`home`, `host`, `host-root`, `host-os` and `host-etc`; only `host` and
/// `host-root` reach the computer's files), `~` and `~/<path>`, `home/<path>`
/// (the same as `~/<path>`), `xdg-config`, `xdg-data` and `xdg-cache` with
/// a path, and an absolute path (the user's folder under `home` or `var/home`:
/// the user's own folder, whoever it is; `/`: Flatpak refuses it, and it is
/// read as the whole computer).
fn place(path: &str) -> Place<'_> {
    if path.is_empty() {
        return Place::Elsewhere;
    }
    let mut parts = path.split('/');
    let head = parts.next().unwrap_or("");
    let tail = parts;
    let base: Vec<&str> = match head {
        "" => {
            let absolute = resolve(Vec::new(), tail);
            let user_folder = match absolute.as_slice() {
                ["home", rest @ ..] | ["var", "home", rest @ ..] => Some(rest),
                [] => return Place::Host,
                _ => None,
            };
            return match user_folder {
                Some([]) | Some([_]) => Place::Home,
                Some([_, inside @ ..]) => Place::InHome(inside.to_vec()),
                None => Place::Elsewhere,
            };
        }
        "~" | "home" => Vec::new(),
        "xdg-config" => vec![".config"],
        "xdg-data" => vec![".local", "share"],
        "xdg-cache" => vec![".cache"],
        "host" | "host-root" => {
            // Only the bare word (`host/` and `host/.` too) is a grant.
            return if resolve(Vec::new(), tail).is_empty() {
                Place::Host
            } else {
                Place::Elsewhere
            };
        }
        _ => return Place::Elsewhere,
    };
    let kept = resolve(base, tail);
    if kept.is_empty() {
        Place::Home
    } else {
        Place::InHome(kept)
    }
}

/// Whether `place` is `target`, holds it or is held by it.
fn touches(place: &[&str], target: &[&str]) -> bool {
    place.iter().zip(target).all(|(a, b)| a == b)
}

impl PermissionSummary {
    /// The summary of `[Context]` (`context` reads one key as its parts:
    /// `shared`, `sockets`, `devices`, `filesystems`, `features`,
    /// `persistent`) and of the bus names the app may talk to or own on
    /// each bus.
    pub fn from_reaches(
        context: impl Fn(&str) -> BTreeSet<String>,
        session_bus: &BTreeSet<String>,
        system_bus: &BTreeSet<String>,
    ) -> Self {
        let (shared, sockets, devices) =
            (context("shared"), context("sockets"), context("devices"));
        let (filesystems, features, persistent) = (
            context("filesystems"),
            context("features"),
            context("persistent"),
        );

        let (filesystem_list, cut_filesystems) = bounded(&filesystems);
        let (device_list, cut_devices) = bounded(&devices);
        let (socket_list, cut_sockets) = bounded(&sockets);
        let (persistent_list, cut_persistent) = bounded(&persistent);
        let (session_names, cut_session) = bounded(session_bus);
        let (system_names, cut_system) = bounded(system_bus);
        let (feature_list, unknown_features) = known_features(&features);

        // The files: read from every entry, before the bound.
        let mut unrestricted_home = false;
        let mut host_filesystem = false;
        let mut starts_with_session = false;
        for entry in granted(&filesystems) {
            let cleaned = clean(entry);
            // A conditional grant (`if:…`) may apply: it counts as one.
            let entry = cleaned.strip_prefix("if:").unwrap_or(cleaned.as_str());
            let (path, mode) = split_entry(entry);
            match place(&path) {
                Place::Home => unrestricted_home = true,
                Place::Host => host_filesystem = true,
                Place::InHome(inside) if !is_read_only(mode) => {
                    starts_with_session |=
                        SESSION_START.iter().any(|target| touches(&inside, target));
                }
                Place::InHome(_) | Place::Elsewhere => {}
            }
        }
        let escapes_sandbox = session_bus
            .iter()
            .chain(system_bus)
            .any(|name| name_escapes(&clean(name)))
            || grants_any(&sockets, &["session-bus", "system-bus"]);

        Self {
            network: grants_any(&shared, &["network"]),
            filesystems: filesystem_list,
            devices: device_list,
            sockets: socket_list,
            features: feature_list,
            persistent: persistent_list,
            session_bus_names: session_names,
            system_bus_names: system_names,
            session_bus_talk: session_bus.len(),
            system_bus_talk: system_bus.len(),
            unrestricted_home,
            host_filesystem,
            escapes_sandbox,
            devel: grants_any(&features, &["devel"]),
            secrets_sockets: grants_any(&sockets, &["ssh-auth", "gpg-agent", "pcsc"]),
            printing: grants_any(&sockets, &["cups"]),
            starts_with_session,
            truncated: cut_filesystems
                || cut_devices
                || cut_sockets
                || cut_persistent
                || cut_session
                || cut_system
                || unknown_features,
            unlisted: false,
        }
    }
}
