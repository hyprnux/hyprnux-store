//! The person's apps, as `flatpak list --user --app` lists them, and the
//! source's [`Backend`]: its installed list is the person's apps only (what
//! the plans touch); the system's are apart ([`FlatpakBackend::installed_split`]).

use serde::Deserialize;

use super::detect::read_stdout;
use super::{CommitPrefix, FlatpakBackend, FlatpakReadError, SystemApp, UserApp};
use crate::backend::traits::Backend;
use crate::backend::transaction::{DbFingerprint, FingerprintInput};
use crate::backend::types::{BackendError, InstallReason, InstalledPackage, Origin, PackageKind};
use crate::flatpak_argv::FlatpakArgv;
use crate::ident::{FlatpakRef, PackageName, RemoteName, SourceId};

/// The biggest `list` output read (the argv's own stdout cap), and its most
/// apps.
pub const MAX_APPS_BYTES: usize = 1024 * 1024;
pub const MAX_APPS: usize = 4096;
/// The longest version shown, in characters (a longer one is none).
const MAX_VERSION_CHARS: usize = 128;

/// One element of the `list` array: the six columns asked, each under the
/// key Flatpak's JSON printer makes of its title (lower case, each space a
/// `_`: flatpak 1.18.4, `app/flatpak-table-printer.c:740-747`), never under
/// the `--columns` name. The titles (`app/flatpak-builtins-list.c:58-74`)
/// go through gettext, so they are these only in English: every run has
/// `LC_ALL=C` (`crate::process`). Each column asked is printed on every row,
/// an empty one as `""`: a key missing is malformed. Only the columns asked
/// are printed, so a column a later Flatpak adds never comes here; any
/// other key is refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawApp {
    application_id: String,
    arch: String,
    branch: String,
    origin: String,
    version: String,
    active_commit: String,
}

/// The apps of `ListInstalledApps`' JSON: empty output is no app (Flatpak
/// prints nothing, not `[]`, when nothing is installed); else at most
/// [`MAX_APPS_BYTES`] and [`MAX_APPS`] apps, each an app's ref (never a
/// runtime's) from `application_id`, `arch` and `branch`, a remote's name,
/// a short printable version or none, the first digits of its commit or
/// none. A ref twice, or anything else, is [`FlatpakReadError::Malformed`],
/// and nothing of it is kept.
///
/// `active_commit` is only ever 12 digits (Flatpak cuts it there): it is
/// kept as a [`CommitPrefix`], and anything else in it is none.
pub fn parse_user_apps(bytes: &[u8]) -> Result<Vec<UserApp>, FlatpakReadError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() > MAX_APPS_BYTES {
        return Err(FlatpakReadError::Malformed);
    }
    let raw: Vec<RawApp> =
        serde_json::from_slice(bytes).map_err(|_| FlatpakReadError::Malformed)?;
    if raw.len() > MAX_APPS {
        return Err(FlatpakReadError::Malformed);
    }
    let mut apps: Vec<UserApp> = Vec::with_capacity(raw.len());
    for raw in raw {
        let reference: FlatpakRef =
            format!("app/{}/{}/{}", raw.application_id, raw.arch, raw.branch)
                .parse()
                .map_err(|_| FlatpakReadError::Malformed)?;
        let origin: RemoteName = raw
            .origin
            .parse()
            .map_err(|_| FlatpakReadError::Malformed)?;
        if apps.iter().any(|known| known.reference == reference) {
            return Err(FlatpakReadError::Malformed);
        }
        apps.push(UserApp {
            reference,
            origin,
            version: shown_version(&raw.version),
            active: raw.active_commit.parse::<CommitPrefix>().ok(),
        });
    }
    Ok(apps)
}

/// `version` as shown: none for an empty one, Flatpak's `-`, an over-long
/// one or one with a control character.
fn shown_version(version: &str) -> Option<String> {
    let shown = version != "-"
        && !version.is_empty()
        && version.chars().count() <= MAX_VERSION_CHARS
        && !version.chars().any(char::is_control);
    shown.then(|| version.to_owned())
}

impl FlatpakBackend {
    /// The person's apps, read now.
    pub fn installed_user(&self) -> Result<Vec<UserApp>, FlatpakReadError> {
        parse_user_apps(&read_stdout(&self.exec, &FlatpakArgv::ListInstalledApps)?)
    }

    /// The person's apps, read now, and the system's, as detected.
    pub fn installed_split(&self) -> Result<(Vec<UserApp>, &[SystemApp]), FlatpakReadError> {
        Ok((self.installed_user()?, &self.system.apps))
    }
}

/// A read that failed, as the backend's error. Nothing of Flatpak's output
/// is in it.
fn read_failed(what: &str, why: FlatpakReadError) -> BackendError {
    match why {
        FlatpakReadError::Malformed => BackendError::Malformed {
            what: what.to_string(),
            why: "not the shape Flatpak prints".to_string(),
        },
        other => BackendError::Refused(format!("{what} could not be read: {other}")),
    }
}

impl Backend for FlatpakBackend {
    fn source(&self) -> SourceId {
        SourceId::Flatpak
    }

    /// The person's apps only; the system's never are (they have no
    /// installation to say, and no action).
    fn installed(&self) -> Result<Vec<InstalledPackage>, BackendError> {
        let apps = self
            .installed_user()
            .map_err(|why| read_failed("the list of apps", why))?;
        apps.into_iter()
            .map(|app| {
                let name = app.reference.id().parse::<PackageName>().map_err(|_| {
                    BackendError::Malformed {
                        what: "the list of apps".to_string(),
                        why: "an app id is not a name".to_string(),
                    }
                })?;
                Ok(InstalledPackage {
                    name,
                    version: app.version.unwrap_or_default(),
                    source: SourceId::Flatpak,
                    kind: PackageKind::App,
                    reason: InstallReason::Explicit,
                    origin: Origin::None,
                })
            })
            .collect()
    }

    /// A hash of what the person's `ListInstalledApps` and `Remotes` print
    /// now, read in this order: an app installed, removed or updated, or a
    /// remote added, changed or removed, makes another one. A read that
    /// fails is an error, never a fingerprint.
    fn fingerprint(&self) -> Result<DbFingerprint, BackendError> {
        let apps = read_stdout(&self.exec, &FlatpakArgv::ListInstalledApps)
            .map_err(|why| read_failed("the list of apps", why))?;
        let remotes = read_stdout(&self.exec, &FlatpakArgv::Remotes)
            .map_err(|why| read_failed("the list of remotes", why))?;
        // Each is parsed too: a fingerprint of an output that is not read
        // would let a plan go through on a state the store cannot see.
        parse_user_apps(&apps).map_err(|why| read_failed("the list of apps", why))?;
        super::remotes::parse_user_remotes(&remotes)
            .map_err(|why| read_failed("the list of remotes", why))?;
        Ok(DbFingerprint::of(&[
            FingerprintInput::Contents(apps),
            FingerprintInput::Contents(remotes),
        ]))
    }
}
