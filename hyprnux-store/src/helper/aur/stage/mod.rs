//! The stage program, `hyprnux-store-aurbuild-stage`
//! (`docs/privileged-helper.md` section 9.3): what runs as container root
//! in every build container, from the helper's source, under its own
//! `[[bin]]`. Not a pkexec target, no polkit action, no network, UI or bus
//! code: it reads rtnetlink for the namespace check only, and drives `curl`
//! and `git` only in `Fetch`.
//!
//! It reads `/hyprnux/plan.json` (typed, at most 64 KiB), checks the
//! step's user-namespace rule (MUST e) and, in every recipe-code step, the
//! network rule (MUST h) before anything else, then runs the step's closed
//! list of calls ([`argv`]). It reports through its exit code
//! ([`StageExit`]) and the fixed-name export files only: root reads no
//! record or JSON from a container.
//!
//! The system calls that cannot run in a unit test (the drop to the build
//! account, the seccomp filter, the remounts, killing the container's
//! other processes, rtnetlink) are behind [`steps::Sys`]; the program's
//! own `main` (`src/bin/hyprnux-store-aurbuild-stage.rs`) gives the real
//! ones. The remounts are [`mounts`], which a host test also runs in a
//! user namespace.

pub mod argv;
pub mod export;
pub mod gitpin;
pub mod mounts;
pub mod netcheck;
pub mod plan;
pub mod seccomp;
pub mod steps;
pub mod tree;
pub mod userns;

/// The build account in the container: `aurbuild`, made by `Init`.
pub const BUILD_UID: u32 = 1000;
/// Where the plan is bound.
pub const PLAN: &str = "/hyprnux/plan.json";

/// How the stage ended: its exit status, the only thing root reads from it
/// besides the export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StageExit {
    Done = 0,
    /// The plan, a path or a file is not what this program expects.
    Setup = 80,
    /// MUST e: the user-namespace rule.
    UserNamespace = 81,
    /// MUST h: the network rule (`build_check`, `network_cut`).
    Network = 82,
    /// A recipe file is not its reviewed sum (`recipe_changed`).
    RecipeChanged = 83,
    /// MUST a (`git_pin_mismatch`).
    GitPin = 84,
    /// MUST i: a declared source is not in `SRCDEST`.
    MissingSource = 85,
    /// `curl` failed (`fetch_failed`).
    FetchFailed = 86,
    /// A git call of `Fetch` failed (`git_fetch_failed`).
    GitFetchFailed = 87,
    /// A file over its cap (`source_too_large`).
    TooLarge = 88,
    /// pacman-key, sysusers, pacman or makepkg failed (`step_failed`).
    StepFailed = 89,
    /// The output is not what a step exports (`export`).
    Export = 90,
    /// Another process outlived the kill.
    Processes = 91,
    /// Anything else.
    Internal = 92,
    /// A source copied out of `Fetch` is not the one root checked.
    SourceChanged = 93,
}

/// Why the stage stopped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StageError {
    #[error("{0}")]
    Plan(#[from] plan::PlanError),
    #[error("{0}")]
    Userns(#[from] userns::UsernsError),
    #[error("a signed step finds {0}")]
    UntrustedBind(String),
    #[error("{0}")]
    Network(#[from] netcheck::NetCheckError),
    #[error("{0} is not its reviewed sum")]
    RecipeChanged(String),
    #[error("{0}")]
    GitPin(#[from] gitpin::PinError),
    #[error("{0} is not the source root checked")]
    SourceChanged(String),
    #[error("{0} is not in SRCDEST")]
    MissingSource(String),
    #[error("curl failed on source {0}")]
    FetchFailed(u32),
    #[error("git failed on source {0}")]
    GitFetchFailed(u32),
    #[error("{0} is over its cap")]
    TooLarge(String),
    #[error("{0} failed")]
    StepFailed(String),
    #[error("{0} is not what a step exports")]
    Export(String),
    #[error("{0} is not as laid out")]
    Layout(String),
    #[error("processes left: {0}")]
    Processes(usize),
    #[error("{0}")]
    Io(String),
}

impl StageError {
    pub fn io(what: &str, why: std::io::Error) -> Self {
        Self::Io(format!("{what}: {why}"))
    }

    pub fn exit(&self) -> StageExit {
        match self {
            Self::Plan(_) | Self::Layout(_) => StageExit::Setup,
            Self::Userns(_) | Self::UntrustedBind(_) => StageExit::UserNamespace,
            Self::Network(_) => StageExit::Network,
            Self::RecipeChanged(_) => StageExit::RecipeChanged,
            Self::GitPin(_) => StageExit::GitPin,
            Self::MissingSource(_) => StageExit::MissingSource,
            Self::FetchFailed(_) => StageExit::FetchFailed,
            Self::GitFetchFailed(_) => StageExit::GitFetchFailed,
            Self::TooLarge(_) => StageExit::TooLarge,
            Self::StepFailed(_) => StageExit::StepFailed,
            Self::Export(_) => StageExit::Export,
            Self::Processes(_) => StageExit::Processes,
            Self::SourceChanged(_) => StageExit::SourceChanged,
            Self::Io(_) => StageExit::Internal,
        }
    }
}

#[cfg(test)]
mod tests {
    /// The stage program reads its plan and nothing else: no argument, no
    /// variable. It is one `[[bin]]`, under the name root binds.
    #[test]
    fn the_program_reads_no_argument_or_variable() {
        let shim = include_str!("../../../bin/hyprnux-store-aurbuild-stage.rs");
        let system = include_str!("../../../bin/aurbuild-stage/system.rs");
        for source in [shim, system] {
            assert!(!source.contains("std::env"));
            assert!(!source.contains("env::var"));
            assert!(!source.contains("args_os"));
        }
        assert!(!shim.contains("args"));
        let manifest = include_str!("../../../../Cargo.toml");
        let entry = "[[bin]]\nname = \"hyprnux-store-aurbuild-stage\"\n\
                     path = \"src/bin/hyprnux-store-aurbuild-stage.rs\"\ntest = false\n";
        assert_eq!(manifest.matches(entry).count(), 1);
        assert_eq!(
            crate::helper::aur::build::paths::STAGE_PROGRAM,
            "/usr/lib/hyprnux-store/hyprnux-store-aurbuild-stage"
        );
    }
}
