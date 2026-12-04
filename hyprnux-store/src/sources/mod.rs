//! The sources of this system: the one place that builds the real backends,
//! the [`Registry`] the app keeps, and how it follows the settings. Free of
//! iced, above `backend/` and `config/` (design: `docs/architecture.md`
//! section 2a, "Startup and detection").
//!
//! **One pairing, built once.** [`System::real`] is the only code that puts
//! the real system root and the real process runner together; the app's
//! startup, `--check-sources` and `--check-updates` are its only callers, and a test that
//! reaches it panics before either half exists. Tests build a
//! [`System::sandboxed`] from a sandbox root and a fixture runner.
//!
//! **What detection does.** [`Sources::detect`] walks `sources.order`. A
//! source switched off is [`Detection::Disabled`], kept at its place in the
//! order (the Sources screen shows a card per manager, detected, absent or
//! off), by the policy when its `enabled` key is locked, else by the person,
//! and nothing is looked for behind it. pacman goes through its own
//! detection (file checks only; its index is built, and followed, on the
//! first call that needs it). Flatpak (`net` builds) goes through its own
//! too: `flatpak remotes --user` and a read of the system installation, run
//! only for a source that is on, and only by a runner that may start
//! Flatpak ([`System::real`]: a release build). Every other source is
//! [`Detection::NotSupportedYet`]: this build has no backend for it, and says
//! so rather than claim the manager is there or not.
//!
//! **A rebuild keeps what runs.** When the settings change the sources'
//! order or switches, the registry is built again, and a source that was
//! present and stays on keeps its backend's `Arc` (its index, its watcher):
//! only what changed is detected again. Any other change of the settings
//! keeps the registry as it is.

pub mod check;
#[cfg(feature = "net")]
pub mod flathub_offer;
mod follow;
pub mod updates;

#[cfg(test)]
mod tests;

#[cfg(feature = "net")]
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use follow::{follow, SourcesUpdate};

#[cfg(feature = "net")]
use crate::backend::flatpak::{FlatpakBackend, FlatpakUserDir};
use crate::backend::pacman::backend::{probe as probe_pacman, PacmanBackend};
use crate::backend::registry::{Registry, RegistryError};
#[cfg(feature = "net")]
use crate::backend::traits::Backend;
use crate::backend::traits::{Detection, DisabledBy};
use crate::backend::SystemRoot;
use crate::config::{ConfigSource, EffectiveConfig};
use crate::ident::SourceId;
use crate::private_dir::{RuntimeDir, RuntimeDirError};
use crate::process::Exec;
#[cfg(feature = "net")]
use crate::process::FlatpakEnv;
#[cfg(feature = "net")]
use crate::seam::{real_decision, RealDecision};

/// Opens the runtime folder the private copy of pacman's databases lives in,
/// at each detection (the folder is held open by the backend).
type RuntimeFn = Arc<dyn Fn() -> Result<RuntimeDir, RuntimeDirError> + Send + Sync>;

/// What detection reads and runs: a system root, the process runner that
/// goes with it, and the runtime folder.
pub struct Probe {
    root: SystemRoot,
    exec: Arc<Exec>,
    runtime: RuntimeFn,
    /// The runner of Flatpak's runs as the person: its own, with the
    /// person's folders (`Exec::with_flatpak_env`).
    #[cfg(feature = "net")]
    flatpak_exec: Arc<Exec>,
    /// The person's Flatpak installation, when their folders give one.
    #[cfg(feature = "net")]
    flatpak_user: Option<FlatpakUserDir>,
}

impl Probe {
    /// The system root it detects on.
    pub fn root(&self) -> &SystemRoot {
        &self.root
    }

    /// pacman's backend alone, as detection makes it: the headless install
    /// (`src/headless/`) plans and runs nothing else, so it detects nothing
    /// else.
    pub fn pacman(&self) -> Result<Arc<PacmanBackend>, Detection> {
        detect_pacman(self)
    }

    /// What Flatpak's detection reads and runs, for the window to detect it
    /// again on its own (once the Flatpak card installed it).
    #[cfg(feature = "net")]
    pub fn flatpak(&self) -> FlatpakProbe {
        FlatpakProbe {
            exec: Arc::clone(&self.flatpak_exec),
            root: self.root.clone(),
            user: self.flatpak_user.clone(),
        }
    }
}

/// What Flatpak's detection reads and runs: the runner of its runs as the
/// person, the system root, and the person's installation. The same as the
/// sources' own detection, so a detection made from it is the one they
/// would make.
#[cfg(feature = "net")]
#[derive(Debug, Clone)]
pub struct FlatpakProbe {
    exec: Arc<Exec>,
    root: SystemRoot,
    user: Option<FlatpakUserDir>,
}

#[cfg(feature = "net")]
impl FlatpakProbe {
    /// Detects Flatpak now ([`FlatpakBackend::detect`]): reads the person's
    /// remotes and the system installation, never the network. Blocks.
    pub fn detect(&self) -> Result<Arc<FlatpakBackend>, Detection> {
        FlatpakBackend::detect(Arc::clone(&self.exec), self.root.clone(), self.user.clone())
    }
}

impl std::fmt::Debug for Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Probe")
            .field("root", &self.root)
            .field("exec", &self.exec.kind())
            .finish_non_exhaustive()
    }
}

/// A system to detect sources on, and where its settings come from.
#[derive(Debug)]
pub struct System {
    pub probe: Probe,
    pub config: ConfigSource,
}

impl System {
    /// The real system: `/`, the real process runner, `$XDG_RUNTIME_DIR`,
    /// and `store.json` in the configuration folder (`$XDG_CONFIG_HOME`, else
    /// `$HOME/.config`) with the system's lock files. The only
    /// place the real root and the real runner meet. A test that asks for it
    /// fails here, before either is made.
    pub fn real() -> Self {
        if cfg!(test) {
            panic!("a test asked for the real system; tests build a System::sandboxed");
        }
        let root = SystemRoot::real();
        let config = ConfigSource::for_config_home(
            &root,
            crate::i18n::language::user_config_home().as_deref(),
        );
        #[cfg(feature = "net")]
        let home = hyprnux_appearance::xdg::home_dir();
        #[cfg(feature = "net")]
        let (flatpak_exec, flatpak_user) = real_flatpak(
            real_decision(cfg!(test), cfg!(debug_assertions)),
            home.as_deref(),
            std::env::var_os(hyprnux_appearance::xdg::DATA_HOME_ENV).map(PathBuf::from),
        );
        Self {
            probe: Probe {
                root,
                exec: Arc::new(Exec::real()),
                runtime: Arc::new(RuntimeDir::from_env),
                #[cfg(feature = "net")]
                flatpak_exec: Arc::new(flatpak_exec),
                #[cfg(feature = "net")]
                flatpak_user,
            },
            config,
        }
    }

    /// A sandbox root with a fixture (or refusing) runner, the runtime folder
    /// `runtime` (0700, the caller's), and the settings of `config`.
    #[cfg(test)]
    pub fn sandboxed(
        root: SystemRoot,
        exec: Exec,
        runtime: std::path::PathBuf,
        config: ConfigSource,
    ) -> Self {
        assert!(
            crate::backend::pacman::backend::pairing_allowed(root.is_real(), exec.kind()),
            "a sandbox goes with a fixture or a refusing runner"
        );
        let uid = rustix::process::geteuid().as_raw();
        Self {
            probe: Probe {
                root,
                exec: Arc::new(exec),
                runtime: Arc::new(move || RuntimeDir::from_value(Some(runtime.as_os_str()), uid)),
                #[cfg(feature = "net")]
                flatpak_exec: Arc::new(Exec::Refuse),
                #[cfg(feature = "net")]
                flatpak_user: None,
            },
            config,
        }
    }

    /// This sandbox, Flatpak's runs going through `flatpak_exec` (a fixture
    /// or a refusing runner) and the person's installation at
    /// `flatpak_user` (absolute, without `..`, else none).
    #[cfg(all(test, feature = "net"))]
    pub fn with_flatpak(
        mut self,
        flatpak_exec: Exec,
        flatpak_user: Option<std::path::PathBuf>,
    ) -> Self {
        assert!(
            crate::backend::pacman::backend::pairing_allowed(
                self.probe.root.is_real(),
                flatpak_exec.kind()
            ),
            "a sandbox goes with a fixture or a refusing runner"
        );
        self.probe.flatpak_exec = Arc::new(flatpak_exec);
        self.probe.flatpak_user = flatpak_user.and_then(FlatpakUserDir::at);
        self
    }
}

/// What the settings ask of each source, in their order: `None` when it is
/// on, else who turned it off (the policy when its `enabled` key is locked).
pub fn wanted(config: &EffectiveConfig) -> Vec<(SourceId, Option<DisabledBy>)> {
    let sources = &config.config.sources;
    sources
        .order
        .as_slice()
        .iter()
        .map(|&source| {
            let off = (!sources.enabled(source)).then(|| {
                if config.locked_by(&enabled_key(source)).is_some() {
                    DisabledBy::Policy
                } else {
                    DisabledBy::User
                }
            });
            (source, off)
        })
        .collect()
}

/// `sources.<id>.enabled`, the key that switches `source`.
pub fn enabled_key(source: SourceId) -> String {
    format!("sources.{source}.enabled")
}

/// The sources as detected, in the settings' order.
#[derive(Debug, Clone)]
pub struct Sources {
    registry: Registry,
    /// The pacman backend as itself, when it is present: what only pacman
    /// tells (its repositories, its index) is read from it. The registry
    /// holds the same `Arc`.
    pacman: Option<Arc<PacmanBackend>>,
    /// The Flatpak backend as itself, when it is present: what only it
    /// tells (Flathub's state, the system installation, each remote's
    /// planner) is read from it. The registry holds the same `Arc`.
    #[cfg(feature = "net")]
    flatpak: Option<Arc<FlatpakBackend>>,
    /// What the registry was built for.
    wanted: Vec<(SourceId, Option<DisabledBy>)>,
}

impl Sources {
    /// Detects every source `config` asks for. With `previous`, a source
    /// present there that stays on keeps its backend; when the order and the
    /// switches are what `previous` was built for, it is `previous` itself.
    pub fn detect(
        probe: &Probe,
        config: &EffectiveConfig,
        previous: Option<&Sources>,
    ) -> Result<Self, RegistryError> {
        let wanted = wanted(config);
        if let Some(previous) = previous.filter(|previous| previous.wanted == wanted) {
            return Ok(previous.clone());
        }
        let mut pacman = None;
        #[cfg(feature = "net")]
        let mut flatpak = None;
        let mut detections = Vec::with_capacity(wanted.len());
        for &(source, off) in &wanted {
            let detection = match (off, source) {
                (Some(by), _) => Detection::Disabled(by),
                (None, SourceId::Pacman) => {
                    let kept = previous.and_then(|previous| previous.pacman.clone());
                    match kept.map_or_else(|| detect_pacman(probe), Ok) {
                        Ok(backend) => {
                            pacman = Some(Arc::clone(&backend));
                            Detection::Present(backend)
                        }
                        Err(why) => why,
                    }
                }
                #[cfg(feature = "net")]
                (None, SourceId::Flatpak) => {
                    let kept = previous.and_then(|previous| previous.flatpak.clone());
                    match detect_flatpak(probe, kept) {
                        Ok(backend) => {
                            flatpak = Some(Arc::clone(&backend));
                            Detection::Present(backend)
                        }
                        Err(why) => why,
                    }
                }
                (None, _) => Detection::NotSupportedYet,
            };
            detections.push((source, detection));
        }
        Ok(Self {
            registry: Registry::new(detections)?,
            pacman,
            #[cfg(feature = "net")]
            flatpak,
            wanted,
        })
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub fn pacman(&self) -> Option<&Arc<PacmanBackend>> {
        self.pacman.as_ref()
    }

    #[cfg(feature = "net")]
    pub fn flatpak(&self) -> Option<&Arc<FlatpakBackend>> {
        self.flatpak.as_ref()
    }

    /// These sources with Flatpak present as `backend`, when they detected
    /// it absent (no `flatpak` program): what the window holds once the
    /// Flatpak card installed it and detected it again. `None`
    /// for any other detection: a source switched off, broken or present is
    /// never replaced.
    #[cfg(feature = "net")]
    pub fn with_installed_flatpak(&self, backend: &Arc<FlatpakBackend>) -> Option<Self> {
        let absent = matches!(
            self.registry.detection(SourceId::Flatpak),
            Some(Detection::Absent(_))
        );
        if !absent {
            return None;
        }
        let present = Detection::Present(Arc::clone(backend) as Arc<dyn Backend>);
        let registry = self.registry.replaced(SourceId::Flatpak, present).ok()?;
        Some(Self {
            registry,
            pacman: self.pacman.clone(),
            flatpak: Some(Arc::clone(backend)),
            wanted: self.wanted.clone(),
        })
    }
}

/// The person's Flatpak installation folder, from their `HOME` and
/// `XDG_DATA_HOME` as the real system's detection takes them: the folder the
/// catalog reads the AppStream data from.
#[cfg(feature = "net")]
pub fn real_flatpak_user_dir() -> Option<FlatpakUserDir> {
    let home = hyprnux_appearance::xdg::home_dir();
    let data_home = std::env::var_os(hyprnux_appearance::xdg::DATA_HOME_ENV).map(PathBuf::from);
    flatpak_folders(home.as_deref(), data_home).1
}

/// The folders a Flatpak run is given ([`FlatpakEnv::sanitized`]) and the
/// installation the store reads, both from those same cleaned values: a path
/// the run would not be given (too long, with a NUL) never decides which
/// folder the store reads, so the store reads the folder Flatpak uses.
#[cfg(feature = "net")]
fn flatpak_folders(
    home: Option<&Path>,
    data_home: Option<PathBuf>,
) -> (FlatpakEnv, Option<FlatpakUserDir>) {
    let env = FlatpakEnv {
        home: home.map(Path::to_path_buf),
        xdg_data_home: data_home,
    }
    .sanitized();
    let user = FlatpakUserDir::resolve(env.home.as_deref(), env.xdg_data_home.as_deref());
    (env, user)
}

/// The Flatpak runner and the person's installation of the real system.
/// `decision` is [`real_decision`]'s for the build: a test never gets here
/// (`System::real` refuses first), a debug build gets the refusing runner
/// (so Flatpak is `NotSupportedYet` there, and no run of a development
/// build touches the person's installation), and only a release build gets
/// the real runner, given the person's `home` and `data_home`
/// (`$XDG_DATA_HOME` as it is set; Flatpak's own rule picks between them).
/// Both the run's folders and the installation the store reads come from the
/// cleaned values ([`flatpak_folders`]), so they are the same folder.
#[cfg(feature = "net")]
fn real_flatpak(
    decision: RealDecision,
    home: Option<&Path>,
    data_home: Option<PathBuf>,
) -> (Exec, Option<FlatpakUserDir>) {
    let (env, user) = flatpak_folders(home, data_home);
    let exec = match decision {
        RealDecision::Panic => {
            panic!("a test asked for the real Flatpak runner; tests use a fixture Exec")
        }
        RealDecision::Refuse => Exec::Refuse,
        RealDecision::Real => Exec::real().with_flatpak_env(env),
    };
    (exec, user)
}

/// `kept` when there is one, else the Flatpak backend of `probe`: the
/// person's remotes read through Flatpak (`flatpak remotes --user`) and the
/// system installation read without running it. When there is none, the
/// detection says why: a runner that starts nothing is `NotSupportedYet`, no
/// `flatpak` program is `Absent` (not an error: a store without Flatpak is a
/// normal system), remotes that cannot be read are `Broken`.
#[cfg(feature = "net")]
fn detect_flatpak(
    probe: &Probe,
    kept: Option<Arc<FlatpakBackend>>,
) -> Result<Arc<FlatpakBackend>, Detection> {
    match kept {
        Some(backend) => Ok(backend),
        None => FlatpakBackend::detect(
            Arc::clone(&probe.flatpak_exec),
            probe.root.clone(),
            probe.flatpak_user.clone(),
        ),
    }
}

fn detect_pacman(probe: &Probe) -> Result<Arc<PacmanBackend>, Detection> {
    probe_pacman(
        probe.root.clone(),
        (probe.runtime)(),
        Arc::clone(&probe.exec),
    )
}
