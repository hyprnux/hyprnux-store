//! The container argvs (`docs/privileged-helper.md` section 9.3): every
//! step runs as `systemd-run --scope … systemd-nspawn … /hyprnux/stage`,
//! built here from fixed text, the [`BuildId`], the step's name and the
//! machine's [`Limits`] only. No catalogue string, package name, URL or
//! recipe text reaches one: binds name nodes by index.
//!
//! The two kinds of step have their own builders (MUST e):
//!
//! - [`signed`] (`Init`, `Prep`): `--private-users=no --private-network`,
//!   and no parameter that could bind a recipe, a source, a bundle or a
//!   built package: those binds do not exist in its signature.
//! - [`fetch`], [`evaluate`] and [`build`]: always `--private-users=pick
//!   --private-users-ownership=chown`, and exactly one network form, which
//!   each builder takes as a proof value:
//!   - `Fetch(n)` only with the [`FetchNetns`] (MUST b): it has no form on
//!     the host network or a private one;
//!   - `Evaluate(n)` only with a [`NetworkCut`], on `--private-network`;
//!   - `Build(n)` only with a [`NetworkCut`], on `--private-network`, or in
//!     the [`OptinNetns`] made for that node (MUST h).

use super::limits::Limits;
use super::paths;
use super::step::{BuildId, Kind, Step};
use crate::helper::aur::net::resolv::ResolvConf;
use crate::helper::aur::net::token::{FetchNetns, NetworkCut, OptinNetns};
use crate::helper::aur::protocol::NodeIndex;

/// `systemd-run`, which starts the scope, then execs nspawn in it.
pub const SYSTEMD_RUN: &str = "/usr/bin/systemd-run";
/// nspawn, only ever inside `systemd-run --scope`.
pub const SYSTEMD_NSPAWN: &str = "/usr/bin/systemd-nspawn";
/// What systemd gives the processes left in a step's scope after
/// `SIGTERM` before `SIGKILL`, when the runner stops it
/// (`TimeoutStopSec`).
pub const STOP_TIMEOUT_SECS: u64 = 15;

/// The capabilities container root keeps.
pub const KEPT_CAPABILITIES: [&str; 9] = [
    "CAP_CHOWN",
    "CAP_DAC_OVERRIDE",
    "CAP_FOWNER",
    "CAP_FSETID",
    "CAP_KILL",
    "CAP_SETUID",
    "CAP_SETGID",
    "CAP_SYS_CHROOT",
    "CAP_SYS_ADMIN",
];

/// Every other capability of the kernel's list, dropped by name, so a
/// default nspawn adds later stays dropped (frozen against systemd 262's
/// defaults by a test).
pub const DROPPED_CAPABILITIES: [&str; 32] = [
    "CAP_DAC_READ_SEARCH",
    "CAP_SETPCAP",
    "CAP_LINUX_IMMUTABLE",
    "CAP_NET_BIND_SERVICE",
    "CAP_NET_BROADCAST",
    "CAP_NET_ADMIN",
    "CAP_NET_RAW",
    "CAP_IPC_LOCK",
    "CAP_IPC_OWNER",
    "CAP_SYS_MODULE",
    "CAP_SYS_RAWIO",
    "CAP_SYS_PTRACE",
    "CAP_SYS_PACCT",
    "CAP_SYS_BOOT",
    "CAP_SYS_NICE",
    "CAP_SYS_RESOURCE",
    "CAP_SYS_TIME",
    "CAP_SYS_TTY_CONFIG",
    "CAP_MKNOD",
    "CAP_LEASE",
    "CAP_AUDIT_WRITE",
    "CAP_AUDIT_CONTROL",
    "CAP_SETFCAP",
    "CAP_MAC_OVERRIDE",
    "CAP_MAC_ADMIN",
    "CAP_SYSLOG",
    "CAP_WAKE_ALARM",
    "CAP_BLOCK_SUSPEND",
    "CAP_AUDIT_READ",
    "CAP_PERFMON",
    "CAP_BPF",
    "CAP_CHECKPOINT_RESTORE",
];

/// The system-call groups added to nspawn's own filter, refused.
pub const SYSCALL_FILTER: &str =
    "~@clock @cpu-emergency @debug @module @obsolete @raw-io @reboot @swap";

/// The tmpfs mounts of every container: scratch space in memory, counted
/// in `MemoryMax` (DEBT D2).
pub const TMPFS: [&str; 3] = [
    "/build:mode=0755,size=12G,nr_inodes=2000000",
    "/tmp:mode=1777,size=1G",
    "/var/tmp:mode=1777,size=1G",
];

/// A signed step: the only ones that run without a user namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignedStep {
    Init,
    Prep(NodeIndex),
}

impl SignedStep {
    pub fn step(self) -> Step {
        match self {
            Self::Init => Step::Init,
            Self::Prep(n) => Step::Prep(n),
        }
    }
}

/// The network of a `Build(n)`.
#[derive(Debug, Clone, Copy)]
pub enum BuildNetwork<'a> {
    /// Unticked: `--private-network`, `lo` only.
    Offline,
    /// Ticked: the namespace made for this node after `Prep(n)`.
    Optin(&'a OptinNetns),
}

/// A builder was handed proofs of another build or node: a bug, never run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ArgvRefused {
    #[error("a network proof of another build")]
    OtherBuild,
    #[error("an opt-in namespace of another node")]
    OtherNode,
}

/// One container's argv, `systemd-run` first: made by the builders of
/// this module only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerArgv {
    id: BuildId,
    step: Step,
    args: Vec<String>,
}

impl ContainerArgv {
    pub fn id(&self) -> &BuildId {
        &self.id
    }

    pub fn step(&self) -> Step {
        self.step
    }

    /// The arguments after the program ([`SYSTEMD_RUN`]).
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The whole argv, the program first: for the tests and a log.
    pub fn to_vec(&self) -> Vec<String> {
        let mut argv = vec![SYSTEMD_RUN.to_string()];
        argv.extend(self.args.iter().cloned());
        argv
    }
}

/// A bind the container may get, each a fixed pair of paths; the
/// resolvers' the file root wrote, as its proof names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bind<'a> {
    Cache,
    Recipe(NodeIndex),
    Src(NodeIndex),
    AurDeps,
    Resolv(&'a ResolvConf),
}

impl Bind<'_> {
    fn arg(self, id: &BuildId) -> String {
        let (host, inside) = match self {
            Self::Cache => (paths::run_cache(id), "/var/cache/pacman/pkg"),
            Self::Recipe(n) => (paths::recipe(id, n), paths::RECIPE_IN_CONTAINER),
            Self::Src(n) => (paths::src(id, n), paths::SRC_IN_CONTAINER),
            Self::AurDeps => (paths::built(id), paths::AURDEPS_IN_CONTAINER),
            Self::Resolv(resolv) => (resolv.path().to_string(), "/etc/resolv.conf"),
        };
        format!("--bind-ro={host}:{inside}")
    }
}

/// The network form of a container.
enum Network<'a> {
    Private,
    Namespace(&'a str),
}

/// The common argv of every step, around its kind's and network's parts.
fn argv(
    id: &BuildId,
    step: Step,
    limits: Limits,
    network: Network<'_>,
    binds: &[Bind<'_>],
) -> ContainerArgv {
    let mut args: Vec<String> = vec![
        "--scope".into(),
        "--quiet".into(),
        "--collect".into(),
        format!("--unit={}", paths::unit(id, step)),
        "-p".into(),
        format!("MemoryMax={}", limits.memory_max()),
        "-p".into(),
        "MemorySwapMax=4G".into(),
        "-p".into(),
        "TasksMax=512".into(),
        "-p".into(),
        format!("CPUQuota={}%", limits.cpu_quota_percent()),
        "-p".into(),
        "CPUWeight=20".into(),
        "-p".into(),
        "IOWeight=20".into(),
        "-p".into(),
        format!("RuntimeMaxSec={}", step.runtime_max().as_secs()),
        "-p".into(),
        format!("TimeoutStopSec={STOP_TIMEOUT_SECS}s"),
        SYSTEMD_NSPAWN.into(),
        "--quiet".into(),
        "--settings=no".into(),
        "--register=no".into(),
        "--keep-unit".into(),
    ];
    // `Init` writes the base itself; `Build(n)` reuses `Prep(n)`'s tree.
    if !matches!(step, Step::Init | Step::Build(_)) {
        args.push(format!("--template={}", paths::BASE_TREE));
    }
    args.extend([
        format!("--directory={}", paths::tree(id, step)),
        format!("--machine={}", paths::machine(id, step)),
        "--hostname=aurbuild".into(),
        "--as-pid2".into(),
        "--console=pipe".into(),
        "--no-new-privileges=yes".into(),
        "--link-journal=no".into(),
        "--resolv-conf=off".into(),
        "--timezone=off".into(),
        format!("--drop-capability={}", DROPPED_CAPABILITIES.join(",")),
        format!("--system-call-filter={SYSCALL_FILTER}"),
    ]);
    match step.kind() {
        Kind::Signed => args.push("--private-users=no".into()),
        Kind::Contained => args.extend([
            "--private-users=pick".into(),
            "--private-users-ownership=chown".into(),
        ]),
    }
    match network {
        Network::Private => args.push("--private-network".into()),
        Network::Namespace(path) => args.push(format!("--network-namespace-path={path}")),
    }
    args.extend(TMPFS.iter().map(|tmpfs| format!("--tmpfs={tmpfs}")));
    args.push(format!(
        "--bind-ro={}:{}",
        paths::STAGE_PROGRAM,
        paths::STAGE_IN_CONTAINER
    ));
    args.push(format!(
        "--bind-ro={}:{}",
        paths::stage_plan(id, step),
        paths::PLAN_IN_CONTAINER
    ));
    args.extend(binds.iter().map(|bind| bind.arg(id)));
    args.push(paths::STAGE_IN_CONTAINER.into());
    ContainerArgv {
        id: id.clone(),
        step,
        args,
    }
}

/// `Init` or `Prep(n)`: no user namespace, `--private-network`, and only
/// the run cache bound (for `Prep`).
pub fn signed(id: &BuildId, step: SignedStep, limits: Limits) -> ContainerArgv {
    let binds: &[Bind<'_>] = match step {
        SignedStep::Init => &[],
        SignedStep::Prep(_) => &[Bind::Cache],
    };
    argv(id, step.step(), limits, Network::Private, binds)
}

/// `Fetch(n)`, in the fetch namespace: no recipe bound, the fixed
/// resolvers on `/etc/resolv.conf`.
pub fn fetch(netns: &FetchNetns, node: NodeIndex, limits: Limits) -> ContainerArgv {
    let id = netns.id();
    let path = paths::fetch_netns(id);
    argv(
        id,
        Step::Fetch(node),
        limits,
        Network::Namespace(&path),
        &[Bind::Resolv(netns.resolv())],
    )
}

/// `Evaluate(n)`, after the cut, on `--private-network`, the reviewed
/// recipe bound.
pub fn evaluate(cut: &NetworkCut, node: NodeIndex, limits: Limits) -> ContainerArgv {
    argv(
        cut.id(),
        Step::Evaluate(node),
        limits,
        Network::Private,
        &[Bind::Recipe(node)],
    )
}

/// `Build(n)`, after the cut: the recipe, the node's checked sources, its
/// AUR dependencies' packages when it has some, and either
/// `--private-network` or its own opt-in namespace with the fixed
/// resolvers.
pub fn build(
    cut: &NetworkCut,
    node: NodeIndex,
    limits: Limits,
    network: BuildNetwork<'_>,
    with_aur_deps: bool,
) -> Result<ContainerArgv, ArgvRefused> {
    let id = cut.id();
    let mut binds = vec![Bind::Recipe(node), Bind::Src(node)];
    if with_aur_deps {
        binds.push(Bind::AurDeps);
    }
    let path;
    let form = match network {
        BuildNetwork::Offline => Network::Private,
        BuildNetwork::Optin(optin) => {
            if optin.id() != id {
                return Err(ArgvRefused::OtherBuild);
            }
            if optin.node() != node {
                return Err(ArgvRefused::OtherNode);
            }
            binds.push(Bind::Resolv(optin.resolv()));
            path = paths::optin_netns(id, node);
            Network::Namespace(&path)
        }
    };
    Ok(argv(id, Step::Build(node), limits, form, &binds))
}

#[cfg(test)]
mod tests;
