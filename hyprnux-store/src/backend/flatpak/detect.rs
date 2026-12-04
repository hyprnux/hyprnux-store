//! The detection of Flatpak, and the state of Flathub between the person's
//! remotes and the system's: what the Flathub card, the catalog and the
//! Sources screen follow.

use std::sync::Arc;

use hyprnux_flathub_file::FLATHUB_REMOTE_NAME;

use super::remotes::parse_user_remotes;
use super::{
    system_read, AddFlathubError, FlatpakBackend, FlatpakReadError, FlatpakUserDir, SystemFlatpak,
    UserRemote, FLATPAK_PACKAGE,
};
use crate::backend::pacman::backend::pairing_allowed;
use crate::backend::traits::{AbsentInfo, Detection, HowToAdd, Missing};
use crate::backend::SystemRoot;
use crate::flatpak_argv::FlatpakArgv;
use crate::ident::{PackageName, RemoteName};
use crate::process::{Exec, ExecError, ExecKind, Program};

/// Where Flathub is. A remote is Flathub when its URL is Flathub's
/// (`hyprnux_flathub_file::is_flathub_url`) and its GPG checks are on,
/// whatever its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlathubState {
    /// A remote of the person's that is Flathub, enabled.
    User { name: RemoteName, also_system: bool },
    /// The same, disabled.
    UserDisabled { name: RemoteName, also_system: bool },
    /// None of the person's; a remote of the system's is Flathub.
    SystemOnly { name: RemoteName },
    /// None anywhere.
    Nowhere,
    /// A remote of the person's named `flathub` that is not Flathub (another
    /// URL, or its GPG checks off): never repaired, never Flathub.
    Foreign,
}

/// Why an app cannot be installed for everyone: what the
/// review says, in Advanced, when it falls back to the person's own
/// installation. Only what the store can tell apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EveryoneRefused {
    /// The app does not come from Flathub: only Flathub's apps are installed
    /// for everyone.
    NotFlathub,
    /// The system's remote named `flathub` is at another address.
    Elsewhere,
    /// The system's remote named `flathub` has its GPG checks off.
    Unsigned,
    /// The system's remote named `flathub` is switched off.
    Disabled,
}

/// The state from the person's remotes and the system installation's.
/// Pure, and the same whatever the order of the remotes.
///
/// In this order:
/// 1. a remote of the person's that is Flathub and enabled: `User`;
/// 2. else one that is Flathub and disabled: `UserDisabled`;
/// 3. else a remote of the person's named `flathub` that is neither:
///    `Foreign` (the name is taken, so adding Flathub would do nothing or
///    mislead);
/// 4. else a remote of the system's that is Flathub, enabled and checked:
///    `SystemOnly` (a disabled one is as good as none: the card then says
///    what it does, adding Flathub for the person);
/// 5. else `Nowhere`.
///
/// Among several, the one named `flathub` comes first, then the first by
/// name. `also_system` is the same test as 4.
pub fn flathub_state(user: &[UserRemote], system: &SystemFlatpak) -> FlathubState {
    let system_flathub = || {
        system
            .remotes
            .iter()
            .filter(|remote| remote.is_flathub && remote.verified && !remote.disabled)
            .map(|remote| &remote.name)
    };
    let user_flathub = |disabled: bool| {
        user.iter()
            .filter(move |remote| is_flathub(remote) && remote.disabled == disabled)
            .map(|remote| &remote.name)
    };
    let also_system = system_flathub().next().is_some();
    if let Some(name) = first(user_flathub(false)) {
        return FlathubState::User {
            name: name.clone(),
            also_system,
        };
    }
    if let Some(name) = first(user_flathub(true)) {
        return FlathubState::UserDisabled {
            name: name.clone(),
            also_system,
        };
    }
    if user
        .iter()
        .any(|remote| remote.name.as_str() == FLATHUB_REMOTE_NAME)
    {
        return FlathubState::Foreign;
    }
    match first(system_flathub()) {
        Some(name) => FlathubState::SystemOnly { name: name.clone() },
        None => FlathubState::Nowhere,
    }
}

/// Whether `remote` is Flathub: its address, and signatures checked.
fn is_flathub(remote: &UserRemote) -> bool {
    hyprnux_flathub_file::is_flathub_url(&remote.url) && remote.verified
}

/// The name that comes first: `flathub` itself, then by name.
fn first<'a>(names: impl Iterator<Item = &'a RemoteName>) -> Option<&'a RemoteName> {
    names.min_by_key(|name| (name.as_str() != FLATHUB_REMOTE_NAME, name.to_string()))
}

/// What one of Flatpak's reads printed: its stdout, when it ran and
/// exited with 0.
pub(super) fn read_stdout(exec: &Exec, run: &FlatpakArgv) -> Result<Vec<u8>, FlatpakReadError> {
    let output = exec.flatpak(run)?;
    if !output.status.is_success() {
        return Err(FlatpakReadError::Failed);
    }
    Ok(output.stdout)
}

/// The person's remotes, read now.
pub(super) fn read_remotes(exec: &Exec) -> Result<Vec<UserRemote>, FlatpakReadError> {
    parse_user_remotes(&read_stdout(exec, &FlatpakArgv::Remotes)?)
}

impl FlatpakBackend {
    /// Detects Flatpak through `exec`, the system installation under `root`
    /// and the person's installation in `user_dir`, in this order:
    ///
    /// 1. a refusing runner is `NotSupportedYet` (a debug build starts no
    ///    Flatpak; it comes before the program check, which a refusing
    ///    runner passes);
    /// 2. a root and a runner that do not go together (the real system
    ///    read through a stand-in, or a sandbox through the real runner)
    ///    are `Broken`;
    /// 3. a missing program is `Absent`, to be installed as a package: no
    ///    card, no error;
    /// 4. the person's remotes are read (`flatpak remotes --user`): a run
    ///    that fails or an output that is not the shape is `Broken`;
    /// 5. the system installation is read directly ([`system_read`]), and
    ///    the state of Flathub follows ([`flathub_state`]).
    ///
    /// Nothing here touches the network.
    pub fn detect(
        exec: Arc<Exec>,
        root: SystemRoot,
        user_dir: Option<FlatpakUserDir>,
    ) -> Result<Arc<Self>, Detection> {
        if exec.kind() == ExecKind::Refuse {
            return Err(Detection::NotSupportedYet);
        }
        let broken = || Detection::Broken(Missing::Program(Program::Flatpak.path()));
        if !pairing_allowed(root.is_real(), exec.kind()) {
            return Err(broken());
        }
        if !exec.has_program(Program::Flatpak) {
            let package = FLATPAK_PACKAGE
                .parse::<PackageName>()
                .map_err(|_| broken())?;
            return Err(Detection::Absent(AbsentInfo {
                how_to_add: HowToAdd::InstallPackage(package),
                link: None,
            }));
        }
        let remotes = read_remotes(&exec).map_err(|_| broken())?;
        let system = system_read::read(&root);
        let flathub = flathub_state(&remotes, &system);
        Ok(Arc::new(Self {
            exec,
            root,
            user_dir,
            remotes,
            system,
            flathub,
        }))
    }

    /// The backend as it is now: the same runner, root and folder, detected
    /// again. The one that did an add keeps what it read before it
    /// (`add_flathub`), so the caller takes this one to follow the new
    /// remote.
    pub fn redetect(&self) -> Result<Arc<Self>, Detection> {
        Self::detect(
            Arc::clone(&self.exec),
            self.root.clone(),
            self.user_dir.clone(),
        )
    }

    /// Where Flathub was at detection.
    pub fn flathub(&self) -> &FlathubState {
        &self.flathub
    }

    /// The person's remotes, as read at detection.
    pub fn user_remotes(&self) -> &[UserRemote] {
        &self.remotes
    }

    /// The system installation, as read at detection.
    pub fn system(&self) -> &SystemFlatpak {
        &self.system
    }

    /// The person's installation folder, when it is known.
    pub fn user_dir(&self) -> Option<&FlatpakUserDir> {
        self.user_dir.as_ref()
    }

    /// The root the system installation is read under.
    pub fn root(&self) -> &SystemRoot {
        &self.root
    }

    /// The remote of the system installation an app for everyone comes
    /// from: the system's Flathub, enabled and checked (the one
    /// named `flathub` first); else `flathub` itself, when the system has
    /// no remote of that name (the runner adds it from the checked file).
    /// `None` when a remote of that name is there and is not Flathub, or is
    /// off: it is never repaired, and no app is installed for everyone
    /// ([`everyone_refusal`](Self::everyone_refusal) says which).
    pub fn everyone_origin(&self) -> Option<RemoteName> {
        let usable = self
            .system
            .remotes
            .iter()
            .filter(|remote| remote.is_flathub && remote.verified && !remote.disabled)
            .map(|remote| &remote.name);
        if let Some(name) = first(usable) {
            return Some(name.clone());
        }
        if self.system_flathub_refusal().is_some() {
            return None;
        }
        FLATHUB_REMOTE_NAME.parse().ok()
    }

    /// Whether an install for everyone adds Flathub to the whole machine
    /// first: the system has no remote named as
    /// [`everyone_origin`](Self::everyone_origin) says, so the runner adds
    /// it from the checked file before the install. For the review to say
    /// so; what the runner does is its own read of the system when it runs.
    /// `false` when no app is installed for everyone.
    pub fn everyone_adds_flathub(&self) -> bool {
        self.everyone_origin().is_some_and(|origin| {
            self.system
                .remotes
                .iter()
                .all(|remote| remote.name != origin)
        })
    }

    /// Why the system's remote named `flathub` blocks every install for
    /// everyone, when no remote of the system's is Flathub,
    /// enabled and checked, and the name is taken: its address first (it is
    /// not Flathub), then its signature checks (off), then its switch (off).
    /// `None` when a usable remote is there, or the name is free.
    fn system_flathub_refusal(&self) -> Option<EveryoneRefused> {
        let remotes = &self.system.remotes;
        if remotes
            .iter()
            .any(|remote| remote.is_flathub && remote.verified && !remote.disabled)
        {
            return None;
        }
        let taken = remotes
            .iter()
            .find(|remote| remote.name.as_str() == FLATHUB_REMOTE_NAME)?;
        Some(if !taken.is_flathub {
            EveryoneRefused::Elsewhere
        } else if !taken.verified {
            EveryoneRefused::Unsigned
        } else {
            EveryoneRefused::Disabled
        })
    }

    /// Why `remote`'s apps are not installed for everyone
    /// ([`FlatpakBackend::for_everyone`]), when the store can say:
    /// the app does not come from Flathub (the person's remote is not at
    /// Flathub's address), else the system's remote named `flathub` blocks
    /// it. `None` when nothing refuses it here. The review reads it to say
    /// why an install is for the person only; it reads nothing and runs
    /// nothing.
    pub fn everyone_refusal(&self, remote: &RemoteName) -> Option<EveryoneRefused> {
        let flathub = self
            .remotes
            .iter()
            .any(|known| known.name == *remote && hyprnux_flathub_file::is_flathub_url(&known.url));
        if !flathub {
            return Some(EveryoneRefused::NotFlathub);
        }
        self.system_flathub_refusal()
    }

    /// Adds Flathub to the person's installation from the checked file
    /// under `file_root`, then reads the remotes again: the new state, which
    /// must be `User`.
    ///
    /// - Refused (`Off`), and nothing run, when the person already has a
    ///   remote that is Flathub, or one named `flathub` that is not: a
    ///   second `remote-add` is never made, and a foreign `flathub` is
    ///   never repaired. A system Flathub is no reason to refuse: the
    ///   person's installation is another one.
    /// - The file is checked first (`hyprnux_flathub_file::check`, the
    ///   same reader as Settings'); a refusal is `File`, and nothing is
    ///   run.
    /// - Then the one `AddFlathub` run, and `Remotes` again. A state that
    ///   is not `User` after it is `NotFlathub`: the remote that is there
    ///   is not Flathub (its URL or its signature checks are not), and the
    ///   store does not use it.
    ///
    /// The backend keeps what it read at detection: the caller detects
    /// again to follow the new state.
    pub fn add_flathub(
        &self,
        file_root: &hyprnux_flathub_file::FileRoot,
    ) -> Result<FlathubState, AddFlathubError> {
        match self.flathub {
            FlathubState::User { .. }
            | FlathubState::UserDisabled { .. }
            | FlathubState::Foreign => return Err(AddFlathubError::Off),
            FlathubState::SystemOnly { .. } | FlathubState::Nowhere => {}
        }
        hyprnux_flathub_file::check(file_root).map_err(AddFlathubError::File)?;
        read_stdout(&self.exec, &FlatpakArgv::AddFlathub).map_err(AddFlathubError::Run)?;
        let remotes = read_remotes(&self.exec).map_err(AddFlathubError::Run)?;
        match flathub_state(&remotes, &self.system) {
            state @ FlathubState::User { .. } => Ok(state),
            _ => Err(AddFlathubError::NotFlathub),
        }
    }

    /// Adds Flathub to the system installation, for everyone (the
    /// Flatpak card, once Flatpak is installed), from the checked file
    /// under `file_root`, then reads the system installation again: what is
    /// there must be Flathub, enabled and checked. Flatpak runs it and asks
    /// polkit itself (its own rule); the store's root helper takes no part.
    /// Whether the account may ask is the caller's to check first.
    ///
    /// - Refused (`Off`), and nothing run, unless the system has no remote
    ///   of Flathub's name ([`everyone_adds_flathub`](Self::everyone_adds_flathub)):
    ///   a remote that is there is never added twice, never repaired.
    /// - The file is checked first (`hyprnux_flathub_file::check`); a
    ///   refusal is `File`, and nothing is run.
    /// - Then the one `AddFlathub` run for everyone. A system that does not
    ///   read back with Flathub under its name, enabled and checked, is
    ///   `NotFlathub`.
    pub fn add_flathub_for_everyone(
        &self,
        file_root: &hyprnux_flathub_file::FileRoot,
    ) -> Result<(), AddFlathubError> {
        if !self.everyone_adds_flathub() {
            return Err(AddFlathubError::Off);
        }
        let run = FlatpakArgv::AddFlathub
            .in_scope(crate::ident::FlatpakInstallation::System)
            .ok_or(AddFlathubError::Off)?;
        hyprnux_flathub_file::check(file_root).map_err(AddFlathubError::File)?;
        read_stdout(&self.exec, &run).map_err(AddFlathubError::Run)?;
        let usable = system_read::read(&self.root).remotes.iter().any(|remote| {
            remote.name.as_str() == FLATHUB_REMOTE_NAME
                && remote.is_flathub
                && remote.verified
                && !remote.disabled
        });
        if usable {
            Ok(())
        } else {
            Err(AddFlathubError::NotFlathub)
        }
    }

    /// Refreshes `remote`'s AppStream data: only one of the person's
    /// remotes, enabled and checked. Any other is refused before a run
    /// (`ExecError::Refused`).
    pub fn refresh_appstream(&self, remote: &RemoteName) -> Result<(), FlatpakReadError> {
        let usable = self
            .remotes
            .iter()
            .any(|known| known.name == *remote && !known.disabled && known.verified);
        if !usable {
            return Err(FlatpakReadError::Exec(ExecError::Refused(
                "not one of the person's enabled, checked remotes".to_string(),
            )));
        }
        read_stdout(
            &self.exec,
            &FlatpakArgv::UpdateAppstream {
                origin: remote.clone(),
            },
        )
        .map(|_| ())
    }
}
