//! Flatpak, as the person: their own installation (`--user`), never the
//! system's. Built with `net` only, like the argv shapes it runs
//! ([`FlatpakArgv`](crate::flatpak_argv::FlatpakArgv)).
//!
//! - `detect`: the detection (Flatpak missing, the person's remotes, the
//!   system installation read) and [`FlathubState`], what the Flathub card
//!   and the catalog follow;
//! - `installed`: the person's apps, and the source's
//!   [`Backend`](super::traits::Backend);
//! - `remotes`: the parser of the person's remotes;
//! - `system_read`: the system installation (`/var/lib/flatpak`), read
//!   directly by descriptor, never through Flatpak, never a link followed;
//! - `plan`, `permissions` and `remote_backend`: the plans of one remote's
//!   installs, removals and updates ([`FlatpakRemoteBackend`]), and the
//!   permissions a review shows ([`PermissionSummary`]);
//! - `updates`: the updates of every remote of the person's the store
//!   uses, as one list and one plan ([`FlatpakUpdates`]): the Updates
//!   screen's Flatpak apps.
//!
//! The public types are all here; each submodule holds the `impl` blocks of
//! its own part.

mod detect;
mod installed;
mod permissions;
mod plan;
mod remote_backend;
mod remotes;
pub(crate) mod system_read;
mod updates;

#[cfg(test)]
mod tests;

use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

pub use detect::{flathub_state, EveryoneRefused, FlathubState};
pub use permissions::PermissionSummary;
pub use remote_backend::FlatpakRemoteBackend;
pub use updates::FlatpakUpdates;

use super::SystemRoot;
use crate::ident::{FlatpakRef, HexError, RemoteName, Sha256Hex};
use crate::process::{Exec, ExecError};

/// The user installation Flatpak uses: `$XDG_DATA_HOME/flatpak` when that
/// variable is an absolute path, else `$HOME/.local/share/flatpak`. Always
/// absolute, without `..`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatpakUserDir(PathBuf);

impl FlatpakUserDir {
    /// The folder from the person's `HOME` and `XDG_DATA_HOME`; `None` when
    /// neither gives an absolute path.
    pub fn resolve(home: Option<&Path>, xdg_data_home: Option<&Path>) -> Option<Self> {
        xdg_data_home
            .and_then(|data| Self::at(data.join("flatpak")))
            .or_else(|| Self::at(home?.join(".local/share/flatpak")))
    }

    /// `path` itself, when it is absolute and holds no `..`.
    pub fn at(path: PathBuf) -> Option<Self> {
        let plain = path.is_absolute()
            && path
                .components()
                .all(|part| matches!(part, Component::RootDir | Component::Normal(_)));
        plain.then_some(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// One of the person's remotes, as `flatpak remotes --user` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRemote {
    pub name: RemoteName,
    pub title: Option<String>,
    pub url: String,
    /// `disabled` in its options.
    pub disabled: bool,
    /// GPG checks on (no `no-gpg-verify` in its options).
    pub verified: bool,
}

/// One of the person's apps, as `flatpak list --user --app` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserApp {
    /// An app's ref, never a runtime's.
    pub reference: FlatpakRef,
    pub origin: RemoteName,
    pub version: Option<String>,
    /// The first digits of the deployed commit, when Flatpak gives them:
    /// never the whole commit (see [`CommitPrefix`]).
    pub active: Option<CommitPrefix>,
}

/// The first 12 hex digits of a commit: all `flatpak list` prints of the
/// active one. Flatpak cuts that column to 12 bytes, in JSON as in the
/// table (flatpak 1.18.4, `app/flatpak-builtins-list.c:298-301`, and
/// `g_strndup` in `app/flatpak-table-printer.c:240-249`), so a whole commit
/// is never read from it.
///
/// Never a commit, and never turned into one: it is only compared with one
/// ([`CommitPrefix::starts`]). A match says the commit is the deployed one
/// up to these 48 bits, which is enough to leave an update out of a plan
/// and nothing more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitPrefix([u8; 6]);

impl CommitPrefix {
    /// `commit` starts with these digits.
    pub fn starts(self, commit: Sha256Hex) -> bool {
        commit.as_bytes().starts_with(&self.0)
    }
}

impl FromStr for CommitPrefix {
    type Err = HexError;

    /// Exactly 12 lowercase hex digits, as Flatpak prints them; a whole
    /// commit is not a prefix.
    fn from_str(text: &str) -> Result<Self, HexError> {
        let mut bytes = [0u8; 6];
        if crate::hex::fill_lower_hex(text, &mut bytes) {
            Ok(Self(bytes))
        } else {
            Err(HexError { digits: 12 })
        }
    }
}

impl fmt::Display for CommitPrefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&crate::hex::hex(&self.0))
    }
}

/// A remote of the system installation, read from its `repo/config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemRemote {
    pub name: RemoteName,
    /// Its URL is Flathub's (`hyprnux_flathub_file::is_flathub_url`).
    pub is_flathub: bool,
    /// `gpg-verify` is not `false`.
    pub verified: bool,
    /// `xa.disable` is `true`.
    pub disabled: bool,
}

/// An app of the system installation: shown « for the whole computer »,
/// with no action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemApp {
    pub reference: FlatpakRef,
    pub origin: RemoteName,
}

/// Why an entry of the system installation was left out (counted, never an
/// error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSkip {
    /// A link where a folder or a file was expected.
    Link,
    /// Not the trusted owner's, or writable by someone else.
    NotOwned,
    /// A name that is not a remote's, an id, an arch or a branch.
    BadName,
    /// No remote, or more than one, holds the app's ref.
    OriginUnknown,
    /// Past the bound of entries read.
    TooMany,
    /// A file past its size bound.
    TooLarge,
    /// Could not be opened or read.
    Unreadable,
}

/// What was read of the system installation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemFlatpak {
    pub remotes: Vec<SystemRemote>,
    pub apps: Vec<SystemApp>,
    /// Each reason an entry was left out, with how many were.
    pub skipped: Vec<(SystemSkip, usize)>,
}

/// The one package that brings Flatpak: what a missing
/// `flatpak` program is detected as ([`Detection::Absent`](super::traits::Detection::Absent)),
/// and the one target the Flatpak card asks pacman to install. A constant
/// of the code, never read from a catalog, a remote or a file.
pub const FLATPAK_PACKAGE: &str = "flatpak";

/// Why one of Flatpak's answers could not be read.
#[derive(Debug, thiserror::Error)]
pub enum FlatpakReadError {
    #[error("flatpak could not be run")]
    Exec(#[from] ExecError),
    #[error("flatpak exited with an error")]
    Failed,
    #[error("flatpak's output is not what it prints")]
    Malformed,
}

/// Why Flathub was not added.
#[derive(Debug, thiserror::Error)]
pub enum AddFlathubError {
    #[error("the Flathub file was refused")]
    File(hyprnux_flathub_file::FileRefusal),
    #[error(transparent)]
    Run(FlatpakReadError),
    #[error("the added source is not Flathub")]
    NotFlathub,
    #[error("Flatpak is off here")]
    Off,
}

/// The backend: the person's installation, and what was read of the
/// system's.
#[derive(Debug)]
pub struct FlatpakBackend {
    exec: Arc<Exec>,
    root: SystemRoot,
    user_dir: Option<FlatpakUserDir>,
    remotes: Vec<UserRemote>,
    system: SystemFlatpak,
    flathub: FlathubState,
}

impl FlatpakBackend {
    /// The runner its Flatpak runs go through.
    pub fn exec(&self) -> &Arc<Exec> {
        &self.exec
    }
}
