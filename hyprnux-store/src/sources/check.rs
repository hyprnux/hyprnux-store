//! `--check-sources`: the detection the app runs, printed as JSON with no
//! window. Numbers and fixed words only: no package name, and no text a
//! program or a database printed (an error's own sentence can name a
//! package or carry `pacman-conf`'s stderr), so each error is its
//! [`kind`](crate::backend::pacman::index::IndexError::kind).
//!
//! It reads the settings once (no watch), detects, and, when pacman is
//! there, builds its index (which runs `pacman-conf` and writes the private
//! copy of the databases under `$XDG_RUNTIME_DIR`), then takes the files'
//! fingerprint now (`pacman-conf` once more).
//!
//! Its `flatpak` object (`null` unless Flatpak is present, so always in a
//! build without `net`) says where Flathub is, in one fixed word, and
//! counts the person's remotes and the system installation's remotes and
//! apps, with how many of its entries were left out and why: read from the
//! detection, which already ran `flatpak remotes --user` and read the
//! system installation without Flatpak. No remote's name or title, no app's
//! id, and no text of Flatpak's is printed.
//!
//! Its `aur` line says whether the AUR install's entry point (the root
//! helper's `install-aur`) is installed, `"aur": "installed"` or `"aur":
//! "not-installed"`, and `aurMissing` lists its installed path when it is
//! missing: the reading the window's AUR gate makes
//! ([`crate::elevation::install_aur_missing_in`]), which opens folders and
//! files and starts nothing. Whatever it says, the check's exit is the
//! same.

use std::collections::BTreeMap;
use std::time::SystemTime;

use serde::Serialize;

use super::{enabled_key, Sources, System};
#[cfg(feature = "net")]
use crate::backend::flatpak::{FlathubState, SystemSkip};
use crate::backend::pacman::backend::PacmanBackend;
use crate::backend::pacman::index::PacmanStatus;
use crate::backend::registry::RegistryError;
use crate::backend::traits::{Backend, Detection, DisabledBy, HowToAdd, Missing};
use crate::config::{EffectiveConfig, LockState, UserFileProblem};
use crate::helper::root::HelperRoot;
use crate::helper::Family;
use crate::ident::SourceId;
use crate::process::ExitKind;

/// Why no report was printed (exit 1).
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error("the sources cannot be listed: {0}")]
    Registry(#[from] RegistryError),
    #[error("the report cannot be written: {0}")]
    Json(#[from] serde_json::Error),
}

/// Runs the check on `system` and returns the report, a JSON object and a
/// newline.
pub fn check(system: &System) -> Result<String, CheckError> {
    let config = system.config.load();
    let sources = Sources::detect(&system.probe, &config, None)?;
    let (aur, aur_missing) = aur_report(system.probe.root.trust());
    let report = Report {
        config: config_report(&config),
        sources: sources
            .registry()
            .entries()
            .map(|(source, detection)| source_report(source, detection))
            .collect(),
        pacman: sources.pacman().map(|pacman| pacman_report(pacman)),
        flatpak: flatpak_report(&sources),
        aur,
        aur_missing,
    };
    let mut text = serde_json::to_string_pretty(&report)?;
    text.push('\n');
    Ok(text)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    config: ConfigReport,
    /// In the settings' order.
    sources: Vec<SourceReport>,
    /// `null` when pacman is not present.
    pacman: Option<PacmanReport>,
    /// `null` when Flatpak is not present.
    flatpak: FlatpakLine,
    /// Whether the AUR install's entry point is installed.
    aur: AurState,
    /// That entry point's installed path when it is missing: empty when it
    /// is installed.
    aur_missing: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
enum AurState {
    Installed,
    NotInstalled,
}

/// The `aur` line and the entry point missing, read under `trust` (the
/// system's [`HelperRoot`] for the real root). A root whose files cannot be
/// read (a sandbox as uid 0) does not have it.
fn aur_report(trust: Option<HelperRoot>) -> (AurState, Vec<String>) {
    let missing = match trust {
        Some(root) => crate::elevation::install_aur_missing_in(&root),
        None => vec![crate::elevation::entry_point(Family::InstallAur)],
    };
    let state = if missing.is_empty() {
        AurState::Installed
    } else {
        AurState::NotInstalled
    };
    let missing = missing
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    (state, missing)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConfigReport {
    order: Vec<&'static str>,
    locks: LocksReport,
    /// The lock file that fixes `sources.order` and each source's switch,
    /// or `null`.
    locked_by: BTreeMap<String, Option<String>>,
    /// Why `store.json` as a whole was not used, or `null`.
    user_file_problem: Option<&'static str>,
    bad_values: Vec<&'static str>,
}

#[derive(Serialize)]
#[serde(
    tag = "state",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum LocksReport {
    Free,
    Applied { file: String, keys: Vec<String> },
    Unusable { file: String, code: &'static str },
}

fn config_report(config: &EffectiveConfig) -> ConfigReport {
    let order = config.config.sources.order.as_slice();
    let mut keys: Vec<String> = vec!["sources.order".to_string()];
    keys.extend(SourceId::ALL.into_iter().map(enabled_key));
    ConfigReport {
        order: order.iter().map(|source| source.as_str()).collect(),
        locks: match &config.locks {
            LockState::Free => LocksReport::Free,
            LockState::Applied { source, keys } => LocksReport::Applied {
                file: source.display().to_string(),
                keys: keys.iter().cloned().collect(),
            },
            LockState::Unusable(error) => LocksReport::Unusable {
                file: error.path().display().to_string(),
                code: error.code(),
            },
        },
        locked_by: keys
            .into_iter()
            .map(|key| {
                let file = config
                    .locked_by(&key)
                    .map(|file| file.display().to_string());
                (key, file)
            })
            .collect(),
        user_file_problem: config.problems.user_file.map(|problem| match problem {
            UserFileProblem::Unreadable(_) => "unreadable",
            UserFileProblem::TooLarge => "too-large",
            UserFileProblem::NotJson => "not-json",
            UserFileProblem::NotAnObject => "not-an-object",
        }),
        bad_values: config.problems.bad_values.clone(),
    }
}

#[derive(Serialize)]
struct SourceReport {
    id: &'static str,
    #[serde(flatten)]
    state: SourceState,
}

#[derive(Serialize)]
#[serde(
    tag = "state",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum SourceState {
    Present,
    /// `howToAdd` is the kind only: an install names a package.
    Absent {
        how_to_add: &'static str,
    },
    Broken {
        missing: &'static str,
        path: Option<String>,
    },
    Disabled {
        by: &'static str,
    },
    NotSupportedYet,
}

fn source_report(source: SourceId, detection: &Detection) -> SourceReport {
    let state = match detection {
        Detection::Present(_) => SourceState::Present,
        Detection::Absent(info) => SourceState::Absent {
            how_to_add: match info.how_to_add {
                HowToAdd::InstallPackage(_) => "install-package",
                HowToAdd::SystemSetup => "system-setup",
                HowToAdd::NotOnThisSystem => "not-on-this-system",
            },
        },
        Detection::Broken(missing) => {
            let (missing, path) = match missing {
                Missing::Program(path) => ("program", Some((*path).to_string())),
                Missing::Path(path) => ("path", Some(path.display().to_string())),
                Missing::Socket(path) => ("socket", Some(path.display().to_string())),
                Missing::RuntimeDir => ("runtime-dir", None),
            };
            SourceState::Broken { missing, path }
        }
        Detection::Disabled(by) => SourceState::Disabled {
            by: match by {
                DisabledBy::User => "user",
                DisabledBy::Policy => "policy",
            },
        },
        Detection::NotSupportedYet => SourceState::NotSupportedYet,
    };
    SourceReport {
        id: source.as_str(),
        state,
    }
}

#[derive(Serialize)]
#[serde(
    tag = "index",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum PacmanReport {
    Ready(Box<IndexReport>),
    Failed { why: &'static str },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IndexReport {
    repo_order: RepoOrderReport,
    fingerprint: FingerprintReport,
    counts: CountsReport,
    /// Databases of the walk that could not be read.
    unread: Vec<UnreadReport>,
    /// Databases read with entries skipped.
    partial: Vec<String>,
    skipped: SkippedReport,
    /// Why the index is behind the files, or `null`.
    stale: Option<&'static str>,
    /// The pacman lock a rebuild waits for, or `null`.
    lock: Option<LockReport>,
}

#[derive(Serialize)]
#[serde(
    tag = "state",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum RepoOrderReport {
    Known {
        repos: Vec<RepoReport>,
        /// Whether `pacman-conf` warned on its error stream (the text is
        /// not printed).
        warnings: bool,
    },
    Unknown {
        why: &'static str,
        exit_code: Option<i32>,
        signal: Option<i32>,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RepoReport {
    name: String,
    usage: Vec<&'static str>,
    serves_installs: bool,
    serves_upgrades: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FingerprintReport {
    /// The files the index was read from (first 8 bytes, hex).
    index: String,
    /// The files now (`null` if they could not be told).
    files_now: Option<String>,
    /// Whether the two are the same.
    current: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CountsReport {
    sync_entries: Vec<RepoCount>,
    local_entries: usize,
    names: usize,
}

#[derive(Serialize)]
struct RepoCount {
    repo: String,
    entries: usize,
}

#[derive(Serialize)]
struct UnreadReport {
    repo: String,
    why: &'static str,
}

#[derive(Serialize)]
struct SkippedReport {
    entries: usize,
    items: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LockReport {
    age_seconds: Option<u64>,
    may_be_left_over: bool,
}

/// What the `flatpak` line holds: the report of a present Flatpak in a
/// build with `net`, and never anything without it (no Flatpak backend is
/// built there, so the line is `null`).
#[cfg(feature = "net")]
type FlatpakLine = Option<FlatpakReport>;
#[cfg(not(feature = "net"))]
type FlatpakLine = Option<()>;

#[cfg(feature = "net")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FlatpakReport {
    /// Where Flathub is: `user`, `user-disabled`, `system-only`, `nowhere`
    /// or `foreign` (a remote named `flathub` that is not Flathub).
    flathub: &'static str,
    /// Flathub is in the system installation as well as the person's (or
    /// only there).
    flathub_in_system: bool,
    user_remotes: usize,
    user_remotes_disabled: usize,
    system_remotes: usize,
    system_apps: usize,
    /// The entries of the system installation left out, by reason: its
    /// files are read as untrusted, and what does not fit is counted.
    system_skipped: Vec<SkippedWhy>,
}

#[cfg(feature = "net")]
#[derive(Serialize)]
struct SkippedWhy {
    why: &'static str,
    count: usize,
}

#[cfg(feature = "net")]
fn flatpak_report(sources: &Sources) -> FlatpakLine {
    let flatpak = sources.flatpak()?;
    let (flathub, flathub_in_system) = match flatpak.flathub() {
        FlathubState::User { also_system, .. } => ("user", *also_system),
        FlathubState::UserDisabled { also_system, .. } => ("user-disabled", *also_system),
        FlathubState::SystemOnly { .. } => ("system-only", true),
        FlathubState::Nowhere => ("nowhere", false),
        FlathubState::Foreign => ("foreign", false),
    };
    let user = flatpak.user_remotes();
    let system = flatpak.system();
    Some(FlatpakReport {
        flathub,
        flathub_in_system,
        user_remotes: user.len(),
        user_remotes_disabled: user.iter().filter(|remote| remote.disabled).count(),
        system_remotes: system.remotes.len(),
        system_apps: system.apps.len(),
        system_skipped: system
            .skipped
            .iter()
            .map(|&(why, count)| SkippedWhy {
                why: match why {
                    SystemSkip::Link => "link",
                    SystemSkip::NotOwned => "not-owned",
                    SystemSkip::BadName => "bad-name",
                    SystemSkip::OriginUnknown => "origin-unknown",
                    SystemSkip::TooMany => "too-many",
                    SystemSkip::TooLarge => "too-large",
                    SystemSkip::Unreadable => "unreadable",
                },
                count,
            })
            .collect(),
    })
}

#[cfg(not(feature = "net"))]
fn flatpak_report(_sources: &Sources) -> FlatpakLine {
    None
}

fn pacman_report(pacman: &PacmanBackend) -> PacmanReport {
    match pacman.status() {
        Ok(status) => {
            let files_now = pacman.fingerprint().ok();
            ready_report(status, files_now)
        }
        Err(why) => PacmanReport::Failed { why: why.kind() },
    }
}

fn ready_report(
    status: PacmanStatus,
    files_now: Option<crate::backend::transaction::DbFingerprint>,
) -> PacmanReport {
    let now = SystemTime::now();
    let repo_order = match &status.order {
        Ok(order) => RepoOrderReport::Known {
            repos: order
                .repos()
                .filter_map(|repo| {
                    let usage = order.usage(repo)?;
                    Some(RepoReport {
                        name: repo.as_str().to_string(),
                        usage: usage.values().collect(),
                        serves_installs: usage.serves_installs(),
                        serves_upgrades: usage.serves_upgrades(),
                    })
                })
                .collect(),
            warnings: order.warnings().is_some(),
        },
        Err(why) => {
            let (exit_code, signal) = match why {
                crate::backend::pacman::conf::RepoOrderError::Failed { status, .. } => match status
                {
                    ExitKind::Code(code) => (Some(*code), None),
                    ExitKind::Signal(signal) => (None, Some(*signal)),
                },
                _ => (None, None),
            };
            RepoOrderReport::Unknown {
                why: why.kind(),
                exit_code,
                signal,
            }
        }
    };
    PacmanReport::Ready(Box::new(IndexReport {
        repo_order,
        fingerprint: FingerprintReport {
            index: status.fingerprint.short_hex(),
            files_now: files_now.map(|files| files.short_hex()),
            current: files_now == Some(status.fingerprint),
        },
        counts: CountsReport {
            sync_entries: status
                .counts
                .sync_entries
                .iter()
                .map(|(repo, entries)| RepoCount {
                    repo: repo.as_str().to_string(),
                    entries: *entries,
                })
                .collect(),
            local_entries: status.counts.local_entries,
            names: status.counts.names,
        },
        unread: status
            .unread
            .iter()
            .map(|(repo, why)| UnreadReport {
                repo: repo.as_str().to_string(),
                why: why.kind(),
            })
            .collect(),
        partial: status
            .partial
            .iter()
            .map(|repo| repo.as_str().to_string())
            .collect(),
        skipped: SkippedReport {
            entries: status.skipped.entries,
            items: status.skipped.items,
        },
        stale: status.stale.as_deref().map(|why| why.kind()),
        lock: status.lock.as_ref().map(|lock| LockReport {
            age_seconds: lock.age(now).map(|age| age.as_secs()),
            may_be_left_over: lock.looks_orphaned(now),
        }),
    }))
}
