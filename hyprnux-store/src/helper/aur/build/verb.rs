//! The `build` verb on the system: the [`Host`] whose steps are the real
//! ones, and [`serve`], which runs it once the request was admitted.
//!
//! Each step lives in a file of its own below `verb/`, as methods of
//! [`RealHost`] that this file's [`Host`] calls; what a step hands to the
//! ones after it is in [`shared`] ([`Steps`]). Containers run through
//! [`Containers`] and the checker through [`Checks`].
//!
//! Every step runs for real: B1 (the recipe bytes), B2 (the folders, the
//! lock, the space, the build account, the recipes written), B3 (the
//! snapshot: the system update downloaded into the build's own database,
//! then planned), B4 (the base tree), B5 (the announce), B6 (the fetch),
//! B8 (the evaluation), B9 (the dependencies), B10 (the plan and its
//! confirmation), B11 (`Prep` and `Build`), B12 (`built`) and B13, over
//! the real [`Networks`] and [`SystemPrims`].
//!
//! The run folder `/run/hyprnux-store/<id>/` holds the namespaces and the
//! stage plans; it is removed at B13, and no `<id>.json` result is ever
//! written for a build.

use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd};

use rustix::event::{poll, PollFd, PollFlags, Timespec};

use super::checks::system::SystemChecks;
use super::checks::Checks;
use super::export::Collected;
use super::folders::{self, FolderError, Folders};
use super::ingest::{self, Recipe, BYTE_WAIT};
use super::lifecycle::Host;
use super::limits::Limits;
use super::netsign;
use super::runner::system::SystemContainers;
use super::runner::{Containers, StepIo, StepRun};
use super::step::BuildId;
use super::sweep;
use super::Stop;
use crate::helper::aur::account;
use crate::helper::aur::net::netns::system::SystemPrims;
use crate::helper::aur::net::netns::{NetError, Networks};
use crate::helper::aur::net::token::{FetchNetns, NetworkCut, OptinNetns};
use crate::helper::aur::protocol::{
    AurClientMessage, AurHelperMessage, AurPhase, AurPhaseMessage, AurReason, AurRefusalCode,
    BaseTree, BuildPlan, NodeIndex,
};
use crate::helper::aur::request::BuildNode;
use crate::helper::protocol::{self as wire, LineError, LineReader, RelayedLine};
use crate::helper::root::HelperRoot;
use crate::process::Exec;

mod announce;
mod base;
mod build;
mod built;
mod confirm;
mod evaluate;
mod fetch;
mod resolve;
pub mod shared;
mod snapshot;

use shared::{Announced, Steps};

const PROGRAM: &str = "hyprnux-store-helper-build";

/// How B2 measures a file system's free space.
type Free = fn(BorrowedFd<'_>, &std::path::Path) -> Result<u64, FolderError>;

fn net(why: NetError) -> Stop {
    eprintln!("{PROGRAM}: {why}");
    Stop::check(why.reason())
}

/// What the build runs on besides the system's files: the steps' seams.
pub struct Seams<'a> {
    /// B2's free space of a file system: `statvfs` ([`folders::free_space`]).
    pub free: Free,
    /// Every container's limits, from the machine.
    pub limits: Limits,
    pub containers: Box<dyn Containers + 'a>,
    pub checks: Box<dyn Checks + 'a>,
}

/// The system's steps.
pub struct RealHost<'a, F: AsFd, W: Write> {
    pub lines: &'a mut LineReader<F>,
    pub out: &'a mut W,
    pub signals: BorrowedFd<'a>,
    pub root: &'a HelperRoot,
    pub exec: &'a Exec,
    pub id: BuildId,
    pub nodes: &'a [BuildNode],
    /// The uid the build is for (`PKEXEC_UID`): `build.json`'s.
    pub caller: u32,
    free: Free,
    limits: Limits,
    containers: Box<dyn Containers + 'a>,
    checks: Box<dyn Checks + 'a>,
    recipes: Option<Vec<Recipe>>,
    folders: Option<Folders>,
    networks: Option<Networks<SystemPrims<'a>>>,
    #[allow(
        dead_code,
        reason = "what each step hands on; written by the step files' slices"
    )]
    steps: Steps,
}

impl<'a, F: AsFd, W: Write> RealHost<'a, F, W> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        lines: &'a mut LineReader<F>,
        out: &'a mut W,
        signals: BorrowedFd<'a>,
        root: &'a HelperRoot,
        exec: &'a Exec,
        id: BuildId,
        nodes: &'a [BuildNode],
        caller: u32,
        seams: Seams<'a>,
    ) -> Self {
        Self {
            lines,
            out,
            signals,
            root,
            exec,
            id,
            nodes,
            caller,
            free: seams.free,
            limits: seams.limits,
            containers: seams.containers,
            checks: seams.checks,
            recipes: None,
            folders: None,
            networks: None,
            steps: Steps::default(),
        }
    }

    /// The build's folders, made at B2.
    fn folders_made(&self) -> Result<&Folders, Stop> {
        self.folders
            .as_ref()
            .ok_or_else(|| Stop::Internal("no folders before B2".into()))
    }

    /// Runs one container step ([`Containers::run`]), relaying its lines
    /// and stopping it on a cancel.
    fn run_step(&mut self, run: StepRun<'_>) -> Result<Option<Collected>, Stop> {
        self.run_step_watched(run, None)
    }

    /// [`run_step`](Self::run_step), its relayed lines also read by
    /// `signs` when given (an offline `Build`, [`netsign`]).
    fn run_step_watched(
        &mut self,
        run: StepRun<'_>,
        signs: Option<&mut netsign::Signs>,
    ) -> Result<Option<Collected>, Stop> {
        let folders = self
            .folders
            .as_ref()
            .ok_or_else(|| Stop::Internal("no folders before B2".into()))?;
        let mut io = Io {
            lines: &mut *self.lines,
            out: &mut *self.out,
            signals: self.signals,
        };
        match signs {
            None => self.containers.run(folders, &mut io, run),
            Some(signs) => {
                let mut watched = netsign::Watched { io: &mut io, signs };
                self.containers.run(folders, &mut watched, run)
            }
        }
    }

    fn send(&mut self, message: &AurHelperMessage) -> Result<(), Stop> {
        // Nobody reads: the app is gone.
        wire::send(self.out, message).map_err(|_| Stop::Cancelled)
    }

    fn networks(&mut self) -> Result<&mut Networks<SystemPrims<'a>>, Stop> {
        self.networks
            .as_mut()
            .ok_or_else(|| Stop::Internal("no namespaces before B2".into()))
    }
}

/// What the app sent since the last step: `cancel` (or end of file)
/// cancels; anything else breaks the protocol.
fn read_app<F: AsFd>(lines: &mut LineReader<F>) -> Result<(), Stop> {
    let line = match lines.read_ready() {
        Ok(Some(line)) => line,
        Ok(None) => return Ok(()),
        Err(LineError::Eof) => return Err(Stop::Cancelled),
        Err(LineError::TooLong | LineError::TooMany) => {
            return Err(Stop::refused(
                AurRefusalCode::Protocol,
                Some(AurReason::UnexpectedMessage),
            ))
        }
        Err(why) => return Err(Stop::Internal(format!("reading the app: {why:?}"))),
    };
    app_line(&line)
}

/// `Err(Stop::Cancelled)` once `cancel`, end of file or a signal came;
/// the protocol's refusal on any other line. It never waits.
fn cancelled<F: AsFd>(lines: &mut LineReader<F>, signals: BorrowedFd<'_>) -> Result<(), Stop> {
    if let Some(line) = lines
        .pending()
        .map_err(|why| Stop::Internal(format!("{why:?}")))?
    {
        return app_line(&line);
    }
    let mut fds = [
        PollFd::from_borrowed_fd(signals, PollFlags::IN),
        PollFd::from_borrowed_fd(lines.fd(), PollFlags::IN),
    ];
    let now = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    poll(&mut fds, Some(&now)).map_err(|errno| Stop::Internal(errno.to_string()))?;
    let (signal, app) = (!fds[0].revents().is_empty(), !fds[1].revents().is_empty());
    if signal {
        return Err(Stop::Cancelled);
    }
    if app {
        read_app(lines)?;
    }
    Ok(())
}

/// A running step's side of the build: the app's lines and the signals.
struct Io<'h, F: AsFd, W: Write> {
    lines: &'h mut LineReader<F>,
    out: &'h mut W,
    signals: BorrowedFd<'h>,
}

impl<F: AsFd, W: Write> StepIo for Io<'_, F, W> {
    fn watched(&self) -> [BorrowedFd<'_>; 2] {
        [self.signals, self.lines.fd()]
    }

    fn cancelled(&mut self) -> Result<(), Stop> {
        cancelled(self.lines, self.signals)
    }

    fn relay(&mut self, line: RelayedLine) -> Result<(), Stop> {
        // Nobody reads: the app is gone.
        wire::send(self.out, &AurHelperMessage::Line(line)).map_err(|_| Stop::Cancelled)
    }
}

/// A line the app sent between steps.
fn app_line(line: &[u8]) -> Result<(), Stop> {
    match wire::parse::<AurClientMessage>(line) {
        Ok(AurClientMessage::Cancel(_)) => Err(Stop::Cancelled),
        Ok(_) => Err(Stop::refused(
            AurRefusalCode::Protocol,
            Some(AurReason::UnexpectedMessage),
        )),
        Err(_) => Err(Stop::refused(
            AurRefusalCode::Protocol,
            Some(AurReason::BadMessage),
        )),
    }
}

impl<'a, F: AsFd, W: Write> Host for RealHost<'a, F, W> {
    type Sources = Announced;
    type Plan = BuildPlan;

    fn cancelled(&mut self) -> Result<(), Stop> {
        cancelled(self.lines, self.signals)
    }

    fn phase(&mut self, phase: AurPhase, node: Option<NodeIndex>) -> Result<(), Stop> {
        self.send(&AurHelperMessage::Phase(AurPhaseMessage { phase, node }))
    }

    fn recipes(&mut self) -> Result<(), Stop> {
        let recipes = ingest::read_recipes(self.lines, Some(self.signals), self.nodes, BYTE_WAIT)?;
        self.recipes = Some(recipes);
        Ok(())
    }

    fn folders(&mut self) -> Result<(), Stop> {
        let folders = Folders::make_with(self.root, &self.id, self.free).map_err(|why| {
            eprintln!("{PROGRAM}: {why}");
            why.refusal().map_or_else(
                || Stop::Internal(why.to_string()),
                |refusal| Stop::Refused(Box::new(refusal)),
            )
        })?;
        // What a helper killed outright left, now that this build holds the
        // build lock: no other build can be running.
        for said in sweep::sweep(self.exec, self.root, Some(&self.id), sweep::system_unmount) {
            eprintln!("{PROGRAM}: B2 sweep: {said}");
        }
        let work = folders.work();
        let (work_dir, work_here) = (work.dir(), work.path().to_owned());
        // The one check of the checker's account, the install's too, and
        // of pasta's (9.3). Without both, no build namespace is made.
        let net_account = account::check(self.root)
            .map_err(|why| (account::ACCOUNT, why))
            .and_then(|_| account::check_net(self.root).map_err(|why| (account::NET_ACCOUNT, why)))
            .map_err(|(name, why)| {
                eprintln!("{PROGRAM}: the account {name}: {why}");
                Stop::refused(AurRefusalCode::UnsafeInstall, Some(AurReason::BuildAccount))
            });
        let (written, net_account) = match net_account {
            Ok(net_account) => {
                let written = self
                    .recipes
                    .take()
                    .ok_or_else(|| Stop::Internal("no recipes before B2".into()))
                    .and_then(|recipes| {
                        ingest::write_recipes(
                            work_dir,
                            &work_here,
                            self.root.owner(),
                            self.nodes,
                            &recipes,
                        )
                    });
                (written, Some(net_account))
            }
            Err(stop) => (Err(stop), None),
        };
        let networks = net_account.map(|net_account| {
            rustix::io::fcntl_dupfd_cloexec(folders.run().dir(), 0)
                .map(|run| {
                    let prims =
                        SystemPrims::new(self.exec, self.root.base().to_owned(), run, net_account);
                    Networks::new(prims, self.id.clone())
                })
                .map_err(|errno| Stop::Internal(format!("the run folder: {errno}")))
        });
        self.folders = Some(folders);
        match networks {
            Some(Ok(networks)) => {
                self.networks = Some(networks);
                written
            }
            Some(Err(why)) => written.and(Err(why)),
            None => written,
        }
    }

    fn snapshot(&mut self) -> Result<(), Stop> {
        self.snapshot_step()
    }

    fn base_tree(&mut self) -> Result<BaseTree, Stop> {
        self.base_step()
    }

    fn announce(&mut self, node: NodeIndex) -> Result<Announced, Stop> {
        self.announce_step(node)
    }

    fn fetches(sources: &Announced) -> bool {
        sources.fetches()
    }

    fn make_fetch(&mut self) -> Result<FetchNetns, Stop> {
        self.networks()?.make_fetch().map_err(net)
    }

    fn fetch(
        &mut self,
        netns: &FetchNetns,
        node: NodeIndex,
        sources: &Announced,
    ) -> Result<(), Stop> {
        // The host's networks may have changed since the last step.
        self.networks()?.refresh(netns).map_err(net)?;
        self.fetch_step(netns, node, sources)
    }

    fn cut(&mut self, netns: FetchNetns) -> Result<NetworkCut, Stop> {
        self.networks()?.cut(netns).map_err(net)
    }

    fn never_made(&mut self) -> Result<NetworkCut, Stop> {
        self.networks()?.never_made().map_err(net)
    }

    fn evaluate(
        &mut self,
        cut: &NetworkCut,
        node: NodeIndex,
        sources: &Announced,
    ) -> Result<(), Stop> {
        self.evaluate_step(cut, node, sources)
    }

    fn resolve(&mut self, cut: &NetworkCut, base: BaseTree) -> Result<BuildPlan, Stop> {
        self.resolve_step(cut)?;
        self.plan_step(base)
    }

    fn confirm(&mut self, plan: &BuildPlan) -> Result<(), Stop> {
        self.confirm_step(plan)
    }

    fn prep(&mut self, cut: &NetworkCut, node: NodeIndex) -> Result<(), Stop> {
        self.prep_step(cut, node)
    }

    fn make_optin(&mut self, cut: &NetworkCut, node: NodeIndex) -> Result<OptinNetns, Stop> {
        self.networks()?.make_optin(cut, node).map_err(net)
    }

    fn build(
        &mut self,
        cut: &NetworkCut,
        node: NodeIndex,
        optin: Option<&OptinNetns>,
    ) -> Result<(), Stop> {
        self.build_step(cut, node, optin)
    }

    fn end_optin(&mut self, optin: OptinNetns) -> Result<(), Stop> {
        self.networks()?.end_optin(optin).map_err(net)
    }

    fn built(&mut self) -> Result<(), Stop> {
        self.built_step()
    }

    fn end(&mut self, built: bool) {
        if let Some(networks) = self.networks.as_mut() {
            for why in networks.clean() {
                eprintln!("{PROGRAM}: B13: {why}");
            }
        }
        if let Some(folders) = self.folders.take() {
            for why in folders.remove(built) {
                eprintln!("{PROGRAM}: B13: {why}");
            }
        }
    }
}

/// Runs the build of `nodes` for `caller` with a new id; answers its end
/// on `out`.
pub fn serve<F: AsFd, W: Write>(
    lines: &mut LineReader<F>,
    out: &mut W,
    signals: BorrowedFd<'_>,
    root: &HelperRoot,
    exec: &Exec,
    nodes: &[BuildNode],
    caller: u32,
) -> Result<(), Stop> {
    let limits = Limits::of_machine().map_err(|why| {
        eprintln!("{PROGRAM}: {why}");
        match &why {
            super::limits::LimitsError::TooSmall(_) => Stop::check(AurReason::TooSmall),
            super::limits::LimitsError::Meminfo(_) => Stop::Internal(why.to_string()),
        }
    })?;
    let id = new_build_id()?;
    let seams = Seams {
        free: folders::free_space,
        limits,
        containers: Box::new(SystemContainers::new(exec)),
        checks: Box::new(SystemChecks::new(exec, root, id.clone())),
    };
    serve_with(lines, out, signals, root, exec, nodes, caller, id, seams)
}

/// A new build id.
fn new_build_id() -> Result<BuildId, Stop> {
    crate::helper::run_dir::new_id()
        .ok()
        .and_then(BuildId::new)
        .ok_or_else(|| Stop::Internal("no build id".into()))
}

/// [`serve`] as the build `id`, on `seams`.
#[allow(clippy::too_many_arguments)]
fn serve_with<'a, F: AsFd, W: Write>(
    lines: &'a mut LineReader<F>,
    out: &'a mut W,
    signals: BorrowedFd<'a>,
    root: &'a HelperRoot,
    exec: &'a Exec,
    nodes: &'a [BuildNode],
    caller: u32,
    id: BuildId,
    seams: Seams<'a>,
) -> Result<(), Stop> {
    let mut host = RealHost::new(lines, out, signals, root, exec, id, nodes, caller, seams);
    super::lifecycle::run(&mut host, nodes)
}

#[cfg(test)]
pub mod testing;
#[cfg(test)]
mod tests;
