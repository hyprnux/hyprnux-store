//! The debug simulation (`--qa-sim <fixture.json>`): every end of an
//! action, scripted, for the benches. Debug builds only
//! (`cfg(debug_assertions)` in `runners/mod.rs`): a release build has no
//! such flag, and `scripts/check-release-no-sim.sh` proves none of this
//! reaches its bytes.
//!
//! With the flag every plan is a [`SimBackend`]'s and every run a
//! [`ScriptedSim`]'s, whatever its lane: [`Runners::Sim`](super::Runners::Sim)
//! holds a [`SimKit`] and no elevation, so no pacman runner can be built
//! from it. Nothing is ever installed.
//!
//! # The fixture
//!
//! At most [`FIXTURE_MAX_BYTES`], read without following a link, a regular
//! file, JSON with no unknown field. Anything else refuses the run before
//! the window opens: nothing runs in its place.
//!
//! ```json
//! {"seed": "snapshot",
//!  "overrides": {"installed": ["foo"], "offered": {"foo": "2.0-1"}},
//!  "per_intent": {"install": [{"hold": "download"}, {"end": "done"}],
//!                 "remove": [], "update": []}}
//! ```
//!
//! - `seed`: `snapshot` plans over the catalog the window built (its pacman
//!   packages, offered and installed), `empty` over the overrides alone.
//! - `overrides`: `installed` packages (at the version the seed has, else
//!   `1.0-1`), and the version `offered` for a package: one installed at
//!   another version has an update.
//! - `per_intent`: what a run of each kind of action does, in order, at most
//!   [`EVENTS_MAX`] events ending with exactly one `end`. A kind with no
//!   events refuses its runs.
//!
//! The events: `{"password": "given" | "dismiss" | "hold"}`,
//! `{"wait_for_lock": true}`, `{"bytes": [done, total]}`, `{"line": "…"}`,
//! `{"hold": "<label>"}`, `{"cancellable": false | true}` and `{"end": …}`
//! with `done`, `done_with_pacnew`, `done_with_problems`, `incomplete`,
//! `failure:<name>` (one of
//! the root helper's failure words), `plan_changed` (alone in its list),
//! `stale`, `lost_partial`, `not_recorded` or `cancelled_partial`.
//!
//! # Holds
//!
//! A `hold` (and a password `hold`) waits on the FIFO
//! `$XDG_RUNTIME_DIR/hyprnux-store/qa-sim-step` and on the action's cancel,
//! in one `poll` with no timeout (`fifo_wait`); `printf n > …/qa-sim-step`
//! releases one hold. Any other byte refuses the run. A cancel wakes a hold
//! until the run crosses its point of no return.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustix::fs::{FileType, Mode, OFlags};
use rustix::io::Errno;
use serde::Deserialize;

use crate::actions::Planner;
use crate::backend::sim::{SimBackend, SimCapabilities, SimStep};
use crate::backend::traits::{Backend, UpdateScope, Updater};
use crate::backend::transaction::{Step, StepCommand};
use crate::backend::types::{
    AvailableUpdate, BackendError, CancelToken, CatalogEntry, InstallReason, InstalledPackage,
    Origin, PackageKind,
};
use crate::catalog::key::PackageKey;
use crate::catalog::model::Status;
use crate::catalog::snapshot::Snapshot;
use crate::fifo_wait::{self, Woken};
use crate::helper::protocol::PacnewPath;
use crate::ident::{PackageName, SourceId};
use crate::planner::action::Intent;
use crate::planner::job::JobContext;
use crate::planner::{
    HelperFailure, PasswordStep, Phase, Problems, Progress, StepEnd, StepRunner, StoreError,
};
use crate::private_dir::{RuntimeDir, RuntimeDirError};

/// The largest fixture read.
pub const FIXTURE_MAX_BYTES: u64 = 64 * 1024;
/// The most events one kind of action runs.
pub const EVENTS_MAX: usize = 64;
/// The hold FIFO, in the store's folder of the runtime folder.
pub const HOLD_FIFO: &str = "qa-sim-step";
/// The byte that releases a hold.
const RELEASE: u8 = b'n';
/// The words every line the simulation logs starts with.
pub const LOG: &str = "hyprnux-store: simulation";
/// What a hold says in the run's output (Advanced) once it waits.
pub const HOLD_LINE: &str = "simulation: waiting at ";
/// The version of an installed override the seed does not have.
const DEFAULT_VERSION: &str = "1.0-1";
const LABEL_MAX: usize = 64;
const LINE_MAX: usize = 512;
const VERSION_MAX: usize = 64;

/// Why a fixture refuses the run.
#[derive(Debug, thiserror::Error)]
pub enum FixtureError {
    #[error("{0} does not exist")]
    Missing(PathBuf),
    #[error("{0} is a symbolic link")]
    Link(PathBuf),
    #[error("{0} is not a regular file")]
    NotRegular(PathBuf),
    #[error("{0} is larger than 64 KiB")]
    TooLarge(PathBuf),
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path} is not a scenario: {why}")]
    Invalid { path: PathBuf, why: String },
    /// The scenario holds, and the hold's FIFO cannot be set up.
    #[error("the scenario's holds cannot wait: {0}")]
    Hold(String),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFixture {
    seed: Seed,
    #[serde(default)]
    overrides: RawOverrides,
    #[serde(default)]
    per_intent: RawPerIntent,
}

/// What the sim plans over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Seed {
    /// The catalog the window built, then the overrides.
    Snapshot,
    /// The overrides alone.
    Empty,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOverrides {
    #[serde(default)]
    installed: Vec<PackageName>,
    #[serde(default)]
    offered: BTreeMap<PackageName, String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPerIntent {
    #[serde(default)]
    install: Vec<RawEvent>,
    #[serde(default)]
    remove: Vec<RawEvent>,
    #[serde(default)]
    update: Vec<RawEvent>,
}

/// One event as written: an object with exactly one key.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum RawEvent {
    Password(Answer),
    WaitForLock(bool),
    Bytes([u64; 2]),
    Line(String),
    Hold(String),
    Cancellable(bool),
    End(String),
}

/// How a scripted password prompt is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Given,
    Dismiss,
    /// Given once a hold is released.
    Hold,
}

/// One event of a run, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Password(Answer),
    WaitForLock,
    Bytes { done: u64, total: u64 },
    Line(String),
    Hold(String),
    Cancellable(bool),
    End(End),
}

/// How a run ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The change is made.
    Done,
    /// The change is made cleanly, leaving a `.pacnew` file to look at.
    DoneWithPacnew,
    /// The change is made, with a failed hook and a `.pacnew` file.
    DoneWithProblems,
    /// Past its point of no return, the run fails part-way.
    Incomplete,
    /// The root helper's run ends with this failure word.
    Failure(HelperFailure),
    /// The plan made again at the head of the queue is another one: the
    /// engine's own « the plan changed ». The run is never reached.
    PlanChanged,
    /// The plan is out of date, with no new plan to show.
    Stale,
    /// Past its point of no return, the worker is lost.
    LostPartial,
    /// The journal could not record the point of no return.
    NotRecorded,
    /// Cancelled after part of it was done.
    CancelledPartial,
}

impl End {
    fn parse(text: &str) -> Result<Self, String> {
        Ok(match text {
            "done" => Self::Done,
            "done_with_pacnew" => Self::DoneWithPacnew,
            "done_with_problems" => Self::DoneWithProblems,
            "incomplete" => Self::Incomplete,
            "plan_changed" => Self::PlanChanged,
            "stale" => Self::Stale,
            "lost_partial" => Self::LostPartial,
            "not_recorded" => Self::NotRecorded,
            "cancelled_partial" => Self::CancelledPartial,
            other => match other.strip_prefix("failure:") {
                Some(name) => Self::Failure(
                    serde_json::from_value(serde_json::Value::String(name.to_string()))
                        .map_err(|_| format!("unknown failure `{name}`"))?,
                ),
                None => return Err(format!("unknown end `{other}`")),
            },
        })
    }
}

/// A fixture, checked: what the sim plans over and how each kind of action
/// runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimScript {
    pub seed: Seed,
    installed: Vec<PackageName>,
    offered: BTreeMap<PackageName, String>,
    install: Vec<Event>,
    remove: Vec<Event>,
    update: Vec<Event>,
}

impl SimScript {
    /// The fixture `bytes`, refused when it is not valid JSON, has an
    /// unknown field, or breaks a rule of the module docs.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let raw: RawFixture = serde_json::from_slice(bytes).map_err(|why| why.to_string())?;
        for version in raw.overrides.offered.values() {
            check_version(version)?;
        }
        Ok(Self {
            seed: raw.seed,
            installed: raw.overrides.installed,
            offered: raw.overrides.offered,
            install: events("install", raw.per_intent.install)?,
            remove: events("remove", raw.per_intent.remove)?,
            update: events("update", raw.per_intent.update)?,
        })
    }

    /// The events a run of `intent` plays.
    pub fn events(&self, intent: &Intent) -> &[Event] {
        match intent {
            Intent::Install(_) => &self.install,
            Intent::Remove(..) => &self.remove,
            Intent::Update(_) => &self.update,
        }
    }

    /// Whether a run waits on the hold FIFO.
    fn holds(&self) -> bool {
        [&self.install, &self.remove, &self.update]
            .into_iter()
            .flatten()
            .any(|event| matches!(event, Event::Hold(_) | Event::Password(Answer::Hold)))
    }
}

fn check_version(version: &str) -> Result<(), String> {
    let plain = !version.is_empty()
        && version.len() <= VERSION_MAX
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".:_+~-".contains(&b));
    plain
        .then_some(())
        .ok_or_else(|| format!("bad version `{version}`"))
}

/// A text of at most `max` bytes with no control character.
fn check_text(what: &str, text: &str, min: usize, max: usize) -> Result<(), String> {
    if text.len() < min || text.len() > max || text.chars().any(char::is_control) {
        return Err(format!("bad {what} `{}`", text.escape_debug()));
    }
    Ok(())
}

/// One kind's events, checked: none, or at most [`EVENTS_MAX`] ending with
/// their one `end`.
fn events(kind: &str, raw: Vec<RawEvent>) -> Result<Vec<Event>, String> {
    if raw.len() > EVENTS_MAX {
        return Err(format!("{kind}: more than {EVENTS_MAX} events"));
    }
    let mut checked = Vec::with_capacity(raw.len());
    for event in raw {
        checked.push(match event {
            RawEvent::Password(answer) => Event::Password(answer),
            RawEvent::WaitForLock(true) => Event::WaitForLock,
            RawEvent::WaitForLock(false) => {
                return Err(format!("{kind}: wait_for_lock is only ever true"))
            }
            RawEvent::Bytes([done, total]) if total > 0 && done <= total => {
                Event::Bytes { done, total }
            }
            RawEvent::Bytes([done, total]) => {
                return Err(format!("{kind}: bad bytes [{done}, {total}]"))
            }
            RawEvent::Line(line) => {
                check_text("line", &line, 0, LINE_MAX).map_err(|why| format!("{kind}: {why}"))?;
                Event::Line(line)
            }
            RawEvent::Hold(label) => {
                check_text("hold label", &label, 1, LABEL_MAX)
                    .map_err(|why| format!("{kind}: {why}"))?;
                Event::Hold(label)
            }
            RawEvent::Cancellable(can) => Event::Cancellable(can),
            RawEvent::End(end) => {
                Event::End(End::parse(&end).map_err(|why| format!("{kind}: {why}"))?)
            }
        });
    }
    let ends = checked
        .iter()
        .filter(|event| matches!(event, Event::End(_)))
        .count();
    let last_is_end = matches!(checked.last(), Some(Event::End(_)));
    if !checked.is_empty() && (ends != 1 || !last_is_end) {
        return Err(format!("{kind}: the events end with their one end"));
    }
    if checked.contains(&Event::End(End::PlanChanged)) && checked.len() != 1 {
        return Err(format!("{kind}: plan_changed is alone"));
    }
    Ok(checked)
}

/// Reads the fixture at `path`: opened without following a link (and
/// without blocking, should it be a FIFO), a regular file by `fstat` on
/// what was opened, and refused past [`FIXTURE_MAX_BYTES`] by the read
/// itself.
pub fn read_fixture(path: &Path) -> Result<Vec<u8>, FixtureError> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    let read_error = |errno: Errno| FixtureError::Read {
        path: path.to_path_buf(),
        source: errno.into(),
    };
    let fd = rustix::fs::open(path, flags, Mode::empty()).map_err(|errno| match errno {
        Errno::LOOP => FixtureError::Link(path.to_path_buf()),
        Errno::NOENT => FixtureError::Missing(path.to_path_buf()),
        other => read_error(other),
    })?;
    let stat = rustix::fs::fstat(&fd).map_err(read_error)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(FixtureError::NotRegular(path.to_path_buf()));
    }
    let mut bytes = Vec::new();
    std::fs::File::from(fd)
        .take(FIXTURE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| FixtureError::Read {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() as u64 > FIXTURE_MAX_BYTES {
        return Err(FixtureError::TooLarge(path.to_path_buf()));
    }
    Ok(bytes)
}

/// The simulation of a run: its script, the sim it plans over and the
/// runtime folder its holds wait in. Cheap to clone.
#[derive(Debug, Clone)]
pub struct SimKit {
    inner: Arc<Kit>,
}

#[derive(Debug)]
struct Kit {
    path: PathBuf,
    script: SimScript,
    backend: Arc<SimBackend>,
    /// Set when the script holds.
    runtime: Option<RuntimeDir>,
}

impl SimKit {
    /// The simulation the fixture at `path` scripts. A script that holds
    /// needs `runtime` (`RuntimeDir::from_env` in the app), where the hold
    /// FIFO is made now, so a hold that cannot wait refuses the run before
    /// the window, not at the hold.
    pub fn load(
        path: &Path,
        runtime: impl FnOnce() -> Result<RuntimeDir, RuntimeDirError>,
    ) -> Result<Self, FixtureError> {
        let bytes = read_fixture(path)?;
        let script = SimScript::parse(&bytes).map_err(|why| FixtureError::Invalid {
            path: path.to_path_buf(),
            why,
        })?;
        let runtime = if script.holds() {
            let runtime = runtime().map_err(|why| FixtureError::Hold(why.to_string()))?;
            fifo_wait::open(&runtime, HOLD_FIFO).map_err(FixtureError::Hold)?;
            Some(runtime)
        } else {
            None
        };
        let kit = Self {
            inner: Arc::new(Kit {
                path: path.to_path_buf(),
                script,
                backend: Arc::new(SimBackend::new(SourceId::Pacman, SimCapabilities::ALL)),
                runtime,
            }),
        };
        kit.seed(None);
        Ok(kit)
    }

    /// Whether `other` is this same simulation.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// The fixture's path, for the banner (Advanced).
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Where the holds wait, when the script holds.
    pub fn hold_fifo(&self) -> Option<PathBuf> {
        self.inner
            .runtime
            .as_ref()
            .map(|runtime| runtime.path().join(fifo_wait::FOLDER).join(HOLD_FIFO))
    }

    /// What plans every action: the sim, which no pacman runner runs.
    pub fn planner(&self) -> Planner {
        Planner {
            backend: Arc::clone(&self.inner.backend) as Arc<dyn Backend>,
            pacman: None,
        }
    }

    /// The installed packages the sim does not offer: the community apps
    /// of the Updates screen under the simulation.
    pub fn foreign(&self) -> Vec<InstalledPackage> {
        self.inner.backend.foreign()
    }

    /// Plans over `snapshot`'s pacman packages (a `snapshot` seed), then
    /// the overrides. Plans made before are stale.
    pub fn seed(&self, snapshot: Option<&Snapshot>) {
        let script = &self.inner.script;
        let mut catalog: BTreeMap<PackageName, CatalogEntry> = BTreeMap::new();
        let mut installed: BTreeMap<PackageName, InstalledPackage> = BTreeMap::new();
        if let (Seed::Snapshot, Some(snapshot)) = (script.seed, snapshot) {
            for item in &snapshot.items {
                let kind = if item.kind.is_system() {
                    PackageKind::System
                } else {
                    PackageKind::App
                };
                for offering in item.entry.offerings() {
                    // An AUR package installed is a local one to pacman.
                    let (repo, name) = match &offering.key {
                        PackageKey::Pacman { repo, name } => (repo.clone(), name),
                        PackageKey::Aur { name } if offering.is_installed() => (None, name),
                        _ => continue,
                    };
                    let origin = repo.map_or(Origin::Local, Origin::Repo);
                    let offered = match &offering.status {
                        Status::Available { version } => Some(version),
                        Status::Installed {
                            version,
                            reason,
                            offered,
                            ..
                        } => {
                            installed
                                .entry(name.clone())
                                .or_insert_with(|| InstalledPackage {
                                    name: name.clone(),
                                    version: version.clone(),
                                    source: SourceId::Pacman,
                                    kind,
                                    reason: *reason,
                                    origin: origin.clone(),
                                });
                            offered.as_ref()
                        }
                    };
                    if let Some(version) = offered {
                        catalog.entry(name.clone()).or_insert_with(|| CatalogEntry {
                            name: name.clone(),
                            source: SourceId::Pacman,
                            version: version.clone(),
                            summary: item.summary.clone(),
                            app_id: None,
                            origin: origin.clone(),
                        });
                    }
                }
            }
        }
        for (name, version) in &script.offered {
            let entry = catalog.entry(name.clone()).or_insert_with(|| CatalogEntry {
                name: name.clone(),
                source: SourceId::Pacman,
                version: version.clone(),
                summary: String::new(),
                app_id: None,
                origin: Origin::Unknown,
            });
            entry.version = version.clone();
        }
        for name in &script.installed {
            installed
                .entry(name.clone())
                .or_insert_with(|| InstalledPackage {
                    name: name.clone(),
                    version: DEFAULT_VERSION.to_string(),
                    source: SourceId::Pacman,
                    kind: PackageKind::Unknown,
                    reason: InstallReason::Explicit,
                    origin: Origin::Unknown,
                });
        }
        let updates = installed
            .values()
            .filter_map(|package| {
                let entry = catalog.get(&package.name)?;
                (entry.version != package.version).then(|| AvailableUpdate {
                    name: package.name.clone(),
                    source: SourceId::Pacman,
                    from: package.version.clone(),
                    to: entry.version.clone(),
                    kind: package.kind,
                    origin: package.origin.clone(),
                })
            })
            .collect();
        self.inner.backend.reseed(
            catalog.into_values().collect(),
            installed.into_values().collect(),
            updates,
        );
    }

    /// The runner of a confirmed plan of `intent`, whatever its lane: the
    /// script's run. A `plan_changed` script gives the plan's packages
    /// another version now, so the plan made again at the head of the queue
    /// is another one and the engine ends the action with it.
    pub fn runner(&self, intent: &Intent) -> Arc<dyn StepRunner> {
        let events = self.inner.script.events(intent).to_vec();
        if events == [Event::End(End::PlanChanged)] {
            self.inner.backend.vary(&self.targets(intent));
        }
        Arc::new(ScriptedSim {
            kit: Arc::clone(&self.inner),
            events,
        })
    }

    /// The packages a plan of `intent` changes.
    fn targets(&self, intent: &Intent) -> Vec<PackageName> {
        match intent {
            Intent::Install(names)
            | Intent::Remove(names, _)
            | Intent::Update(UpdateScope::Only(names)) => names.clone(),
            Intent::Update(UpdateScope::All) => self
                .inner
                .backend
                .check_updates(&CancelToken::new())
                .map(|updates| updates.into_iter().map(|update| update.name).collect())
                .unwrap_or_default(),
        }
    }
}

/// The run of a script: [`StepRunner`]'s contract kept (the password
/// reported, a cancel checked before the point of no return, nothing
/// waited on but a `poll`), with nothing but the sim's memory changed.
pub struct ScriptedSim {
    kit: Arc<Kit>,
    events: Vec<Event>,
}

/// Where a run is.
struct Run<'a> {
    context: &'a JobContext,
    critical: bool,
    downloading: bool,
}

impl Run<'_> {
    /// Past the point of no return, as a real runner gets there: a cancel
    /// checked, then the report.
    fn cross(&mut self) -> Result<(), StoreError> {
        if !self.critical {
            self.context.check_cancel()?;
            self.context.progress(Progress::Cancellable(false))?;
            self.context.progress(Progress::Phase(Phase::Applying))?;
            self.critical = true;
        }
        Ok(())
    }
}

impl ScriptedSim {
    /// Waits on the hold FIFO and the cancel (while there is one), with no
    /// timeout. The FIFO is opened again for each hold, so a writer that
    /// went never leaves it ready.
    ///
    /// A writer that leaves without a byte neither releases nor refuses the
    /// hold: the last hold's `printf` may close only after this hold opened
    /// the FIFO. The FIFO is then opened again, before the old descriptor
    /// closes (a writer always finds a reader), and the wait goes on.
    fn hold(&self, label: &str, context: &JobContext) -> Result<(), StoreError> {
        let refused = |why: String| StoreError::Refused(format!("the simulation's hold: {why}"));
        let Some(runtime) = &self.kit.runtime else {
            return Err(refused("no folder to wait in".into()));
        };
        let mut fifo = fifo_wait::open(runtime, HOLD_FIFO).map_err(refused)?;
        eprintln!(
            "{LOG}: holding at `{}`: printf {} > {}",
            label.escape_debug(),
            char::from(RELEASE),
            runtime
                .path()
                .join(fifo_wait::FOLDER)
                .join(HOLD_FIFO)
                .display()
        );
        // Said once the FIFO is open: a writer that sees it reaches this hold.
        context.progress(Progress::Line(format!("{HOLD_LINE}{label}")))?;
        loop {
            return match fifo_wait::wait_byte(&fifo, context.cancel_fd()) {
                Woken::Byte(RELEASE) => Ok(()),
                Woken::Cancelled => Err(StoreError::Cancelled),
                Woken::Closed => {
                    fifo = fifo_wait::open(runtime, HOLD_FIFO).map_err(refused)?;
                    continue;
                }
                Woken::Byte(other) => Err(refused(format!("byte {other} is not `n`"))),
                Woken::PollFailed(errno) => Err(refused(format!("cannot wait: {errno}"))),
                Woken::ReadFailed(errno) => Err(refused(format!("cannot read: {errno}"))),
            };
        }
    }

    /// The change made, in the sim's memory only.
    fn made(
        &self,
        sim: &SimStep,
        run: &mut Run<'_>,
        problems: Option<Problems>,
        pacnew: Vec<PacnewPath>,
    ) -> Result<StepEnd, StoreError> {
        run.cross()?;
        self.kit.backend.apply(sim)?;
        Ok(StepEnd {
            problems,
            changed: sim.targets.clone(),
            pacnew,
            ..StepEnd::default()
        })
    }

    fn end(&self, end: End, sim: &SimStep, run: &mut Run<'_>) -> Result<StepEnd, StoreError> {
        match end {
            End::Done => self.made(sim, run, None, Vec::new()),
            End::DoneWithPacnew => self.made(
                sim,
                run,
                None,
                PacnewPath::new("/etc/pacman.conf.pacnew")
                    .into_iter()
                    .collect(),
            ),
            End::DoneWithProblems => self.made(
                sim,
                run,
                Some(Problems {
                    hook_failures: vec![1],
                    pacnew: PacnewPath::new("/etc/pacman.conf.pacnew")
                        .into_iter()
                        .collect(),
                }),
                Vec::new(),
            ),
            End::Incomplete => {
                run.cross()?;
                Err(StoreError::Backend(BackendError::Refused(
                    "the simulation stopped part-way".into(),
                )))
            }
            End::Failure(failure) => Err(StoreError::Helper(failure)),
            End::PlanChanged => Err(StoreError::Refused(
                "the simulation's plan did not change: nothing to run".into(),
            )),
            End::Stale => Err(StoreError::StalePlan),
            End::LostPartial => {
                run.cross()?;
                Err(StoreError::JobLost)
            }
            End::NotRecorded => Err(StoreError::NotRecorded),
            End::CancelledPartial => {
                run.cross()?;
                run.context.progress(Progress::Cancellable(true))?;
                Err(StoreError::Cancelled)
            }
        }
    }
}

impl StepRunner for ScriptedSim {
    fn run(&self, step: &Step, context: &JobContext) -> Result<StepEnd, StoreError> {
        let StepCommand::Sim(sim) = step.command() else {
            return Err(StoreError::Refused(format!(
                "the simulation runs only its own steps, not `{}`",
                step.display_for_reading()
            )));
        };
        let mut run = Run {
            context,
            critical: false,
            downloading: false,
        };
        for event in &self.events {
            match event {
                Event::Password(answer) => {
                    context.progress(Progress::Password(PasswordStep::Asked))?;
                    match answer {
                        Answer::Given => {}
                        Answer::Dismiss => return Err(StoreError::PasswordDismissed),
                        Answer::Hold => self.hold("password", context)?,
                    }
                    context.progress(Progress::Password(PasswordStep::Given))?;
                }
                Event::WaitForLock => context.progress(Progress::WaitingForLock)?,
                Event::Bytes { done, total } => {
                    if !run.downloading {
                        context.progress(Progress::Phase(Phase::Downloading))?;
                        run.downloading = true;
                    }
                    context.progress(Progress::Bytes {
                        done: *done,
                        total: Some(*total),
                    })?;
                }
                Event::Line(line) => context.progress(Progress::Line(line.clone()))?,
                Event::Hold(label) => self.hold(label, context)?,
                Event::Cancellable(false) => run.cross()?,
                Event::Cancellable(true) => {
                    context.progress(Progress::Cancellable(true))?;
                    run.critical = false;
                }
                Event::End(end) => return self.end(*end, sim, &mut run),
            }
        }
        Err(StoreError::Refused(
            "the scenario scripts nothing for this action".into(),
        ))
    }
}

#[cfg(test)]
mod tests;
