//! Who may run an action the window starts, decided once at startup.
//!
//! [`Runners`] is the app's whole answer to "may a confirmed plan run
//! here?": [`Runners::Real`] when the build has a way to ask for root
//! (an [`Elevation`] that is not [`Elevation::Refuse`]) and, for the real
//! pkexec, the root helper is installed; [`Runners::NoHelper`] when it is
//! not; [`Runners::Refuse`] otherwise. The last two refuse every step that
//! needs administrator rights, and only those: the review's confirm button
//! of such a plan reads [`Runners::can_confirm`] and is off, with its
//! reason; nothing else in the window decides it. A Flatpak plan needs no
//! such right and runs in all three (below), by design.
//!
//! A release build without the `pkexec` feature has no way to ask for
//! root ([`Elevation::from_env`]), so it is [`Runners::Refuse`] there: the
//! review of a plan that needs root opens, shows the plan, and starts
//! nothing; a Flatpak plan still runs, as the person. With it (the
//! packaged build), and in a debug build with no test override (the latest
//! build run from the checkout, as the package), the real pkexec is used
//! only when the root helper is installed: without it the run is
//! [`Runners::NoHelper`], which runs nothing either and says why. There is
//! no fallback.
//!
//! A confirmed plan gets its runner from [`Runners::runner_for`], from the
//! same answer: the pacman runner with this elevation for a root plan, and
//! [`planner::Refuse`] for everything else, so even an action forced past
//! the disabled button ends refused, having started nothing.
//!
//! A Flatpak plan runs as the person and needs no root runner: the confirm
//! asks [`Runners::can_confirm_in`] for its lane, which is always allowed
//! for the Flatpak lane (outside a simulation, whose script decides), and
//! its runner is [`Runners::flatpak_runner`], over the Flatpak backend's
//! own process runner.
//!
//! A debug build started with `--qa-sim <fixture.json>` is
//! [`Runners::Sim`] instead ([`sim_script`]): every plan is the sim's and
//! every run the script's, in every lane. It holds no [`Elevation`], and
//! [`Elevation::from_env`] is never called for it, so no pacman runner can be
//! built. A fixture that cannot be used refuses the run
//! ([`Runners::from_startup`] fails): nothing runs in its place.

#[cfg(debug_assertions)]
pub mod sim_script;

use std::sync::Arc;

use crate::actions::Planner;
use crate::backend::pacman::backend::PacmanBackend;
use crate::backend::traits::Backend;
use crate::backend::transaction::Step;
use crate::cli::Options;
use crate::elevation::{helper_installed, install_aur_installed, Elevation};
use crate::ident::SourceId;
use crate::planner::action::{Intent, Lane};
#[cfg(feature = "net")]
use crate::planner::flatpak_runner::FlatpakRunner;
use crate::planner::job::JobContext;
use crate::planner::pacman_runner::PacmanRunner;
use crate::planner::{self, HelperFailure, StepEnd, StepRunner, StoreError};
#[cfg(debug_assertions)]
use sim_script::{FixtureError, SimKit};

/// What the window may run.
#[derive(Clone)]
pub enum Runners {
    /// A plan may be confirmed: the build can run a root step through this
    /// elevation (a test stand-in in a debug build given one; else the real
    /// `pkexec`, in a debug build or a release build with the `pkexec`
    /// feature, with the helper installed).
    Real(Elevation),
    /// No step that needs administrator rights may run: planning is
    /// read-only and still shows the plan. A Flatpak plan is not one: it
    /// runs as the person (`--user`, no elevation), through
    /// [`Self::flatpak_runner`], in this build too, by design (design.md,
    /// the Flatpak lane).
    Refuse,
    /// The build would ask for root through the real `pkexec`, but the root
    /// helper is not installed: no step that needs administrator rights may
    /// run, as for [`Self::Refuse`], and the review says the helper is
    /// missing. A Flatpak plan runs, as there.
    NoHelper,
    /// Debug builds, `--qa-sim`: the sim plans and the script runs, in
    /// every lane. No elevation: nothing here can reach pacman or pkexec.
    #[cfg(debug_assertions)]
    Sim(SimKit),
    /// Tests: every plan runs through this runner (a scripted one).
    #[cfg(test)]
    Test(Arc<dyn StepRunner>),
}

impl std::fmt::Debug for Runners {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Real(elevation) => f.debug_tuple("Real").field(elevation).finish(),
            Self::Refuse => f.write_str("Refuse"),
            Self::NoHelper => f.write_str("NoHelper"),
            #[cfg(debug_assertions)]
            Self::Sim(kit) => f.debug_tuple("Sim").field(&kit.path()).finish(),
            #[cfg(test)]
            Self::Test(_) => f.write_str("Test"),
        }
    }
}

impl PartialEq for Runners {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Real(one), Self::Real(other)) => one == other,
            (Self::Refuse, Self::Refuse) | (Self::NoHelper, Self::NoHelper) => true,
            #[cfg(debug_assertions)]
            (Self::Sim(one), Self::Sim(other)) => one.same(other),
            #[cfg(test)]
            (Self::Test(one), Self::Test(other)) => Arc::ptr_eq(one, other),
            _ => false,
        }
    }
}

/// Why the confirm button is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConfirmBlocked {
    /// No runner may run a root step in this build.
    #[error("no runner may start an installation in this build")]
    NoRunner,
    /// The root helper is not installed.
    #[error("the root helper is not installed")]
    NoHelper,
}

/// Why this run refuses to start.
#[derive(Debug, thiserror::Error)]
pub enum StartupRefused {
    /// `--qa-sim`'s fixture cannot be used.
    #[cfg(debug_assertions)]
    #[error("--qa-sim: {0}; nothing runs instead")]
    Fixture(#[from] FixtureError),
}

impl Runners {
    /// The runners of this run, before any window: the simulation
    /// `--qa-sim` scripts (debug builds), or a refusal when its fixture
    /// cannot be used; else what [`Elevation::from_env`] allows (it says on
    /// stderr why a test override was not honoured), once
    /// [`helper_installed`] says the real pkexec has a helper to start.
    pub fn from_startup(options: &Options) -> Result<Self, StartupRefused> {
        #[cfg(debug_assertions)]
        if let Some(path) = &options.qa_sim {
            let kit = SimKit::load(path, crate::private_dir::RuntimeDir::from_env)?;
            return Ok(Self::Sim(kit));
        }
        let _ = options;
        Ok(Self::with_helper(Elevation::from_env(), helper_installed))
    }

    /// The runners of `elevation` ([`Self::of`]), but [`Self::NoHelper`]
    /// for the real pkexec when `installed` says the root helper is not
    /// there. `installed` is asked for the real pkexec only.
    pub fn with_helper(elevation: Elevation, installed: impl FnOnce() -> bool) -> Self {
        match elevation {
            Elevation::Pkexec if !installed() => Self::NoHelper,
            other => Self::of(other),
        }
    }

    /// The simulation, when this run is one.
    #[cfg(debug_assertions)]
    pub fn simulation(&self) -> Option<&SimKit> {
        match self {
            Self::Sim(kit) => Some(kit),
            _ => None,
        }
    }

    /// The runners `elevation` gives: [`Elevation::Refuse`] runs nothing,
    /// every other elevation is a way to run a root step.
    pub fn of(elevation: Elevation) -> Self {
        match elevation {
            Elevation::Refuse => Self::Refuse,
            other => Self::Real(other),
        }
    }

    /// Whether a reviewed plan may be confirmed here.
    pub fn can_confirm(&self) -> Result<(), ConfirmBlocked> {
        match self {
            Self::Real(_) => Ok(()),
            Self::Refuse => Err(ConfirmBlocked::NoRunner),
            Self::NoHelper => Err(ConfirmBlocked::NoHelper),
            #[cfg(debug_assertions)]
            Self::Sim(_) => Ok(()),
            #[cfg(test)]
            Self::Test(_) => Ok(()),
        }
    }

    /// Whether a reviewed plan of `lane` may be confirmed here: a plan run
    /// as the person needs no root runner, so a Flatpak plan may be
    /// confirmed in a build that may run nothing as root (or whose root
    /// helper is missing); its own runner starts nothing else
    /// ([`Self::flatpak_runner`]). Every other lane is [`Self::can_confirm`]'s
    /// answer, and so is a simulation's or a test's, in every lane.
    pub fn can_confirm_in(&self, lane: Lane) -> Result<(), ConfirmBlocked> {
        match (self, lane) {
            (Self::Real(_) | Self::Refuse | Self::NoHelper, Lane::User(SourceId::Flatpak)) => {
                Ok(())
            }
            _ => self.can_confirm(),
        }
    }

    /// The runner of a confirmed Flatpak plan of `intent`, through `exec`:
    /// the Flatpak runner in a real build (`exec` is the process runner of
    /// the Flatpak backend, which a debug build holds as
    /// [`Exec::Refuse`](crate::process::Exec::Refuse) unless a test says
    /// otherwise), a simulation's script in a simulation, a test's runner in
    /// a test. An install reads its download in the person's installation
    /// `user_dir` (none: every install is refused) and, when the app changed
    /// since the review, has `planner` make the plan of `intent` again. A
    /// run for everyone needs `everyone` (none: every one is refused).
    #[cfg(feature = "net")]
    pub fn flatpak_runner(
        &self,
        exec: Arc<crate::process::Exec>,
        user_dir: Option<crate::backend::flatpak::FlatpakUserDir>,
        everyone: Option<crate::planner::flatpak_runner::ForEveryone>,
        planner: Arc<dyn Backend>,
        intent: &Intent,
    ) -> Arc<dyn StepRunner> {
        match self {
            Self::Real(_) | Self::Refuse | Self::NoHelper => Arc::new(
                FlatpakRunner::new(exec, user_dir, planner, intent.clone()).for_everyone(everyone),
            ),
            #[cfg(debug_assertions)]
            Self::Sim(kit) => kit.runner(intent),
            #[cfg(test)]
            Self::Test(runner) => Arc::clone(runner),
        }
    }

    /// Whether the root helper's `install-aur` entry point is installed
    /// for this run: where a real elevation would start it (the system's,
    /// or a test stand-in's sandbox), else the system's
    /// ([`install_aur_installed`]). Without it the AUR offers no install,
    /// whatever else may run here; tests' scripted runners install nothing
    /// and say it is there. Nothing is started.
    pub fn install_aur_installed(&self) -> bool {
        match self {
            Self::Real(elevation) => !elevation.install_aur_missing(),
            #[cfg(test)]
            Self::Test(_) => true,
            _ => install_aur_installed(),
        }
    }

    /// What plans an action over `pacman`: pacman itself, or the sim of a
    /// simulation.
    pub fn planner_for(&self, pacman: &Arc<PacmanBackend>) -> Planner {
        match self {
            #[cfg(debug_assertions)]
            Self::Sim(kit) => kit.planner(),
            _ => Planner {
                backend: Arc::clone(pacman) as Arc<dyn Backend>,
                pacman: Some(Arc::clone(pacman)),
            },
        }
    }

    /// The runner of a confirmed plan of `intent` in `lane`, planned by
    /// `pacman` when it is pacman's: the pacman runner with this build's
    /// elevation for a root plan of pacman's, [`planner::Refuse`] for any
    /// other (no other source runs yet, and a build that may run nothing
    /// runs nothing); a simulation's script in every lane.
    #[cfg_attr(not(debug_assertions), allow(unused_variables))]
    pub fn runner_for(
        &self,
        lane: Lane,
        pacman: Option<&Arc<PacmanBackend>>,
        intent: &Intent,
    ) -> Arc<dyn StepRunner> {
        match (self, lane, pacman) {
            (Self::Real(elevation), Lane::Root, Some(backend)) => Arc::new(RootLaneRunner::new(
                Arc::clone(backend),
                Arc::new(PacmanRunner::new(Arc::clone(backend), elevation.clone())),
            )),
            (Self::Real(_) | Self::Refuse | Self::NoHelper, _, _) => Arc::new(planner::Refuse),
            #[cfg(debug_assertions)]
            (Self::Sim(kit), _, _) => kit.runner(intent),
            #[cfg(test)]
            (Self::Test(runner), _, _) => Arc::clone(runner),
        }
    }
}

/// A root step of the window, run inside the root lane
/// (`docs/headless-install.md` section 12): the per-user `flock` a
/// headless run holds too ([`crate::root_lane`]), taken before the step's
/// runner starts (so before any password) and let go when it returns. Held
/// by another Store transaction, the step ends at once as the helper's
/// `locked` would ([`HelperFailure::Busy`]), nothing started; a lane
/// folder that cannot be trusted refuses the step.
pub struct RootLaneRunner {
    backend: Arc<PacmanBackend>,
    inner: Arc<dyn StepRunner>,
}

impl RootLaneRunner {
    pub fn new(backend: Arc<PacmanBackend>, inner: Arc<dyn StepRunner>) -> Self {
        Self { backend, inner }
    }
}

impl StepRunner for RootLaneRunner {
    fn run(&self, step: &Step, context: &JobContext) -> Result<StepEnd, StoreError> {
        let _held = match crate::root_lane::try_take(self.backend.runtime()) {
            Ok(Some(held)) => held,
            Ok(None) => return Err(StoreError::Helper(HelperFailure::Busy)),
            Err(why) => {
                return Err(StoreError::Refused(format!(
                    "the root lane cannot be used: {why}"
                )))
            }
        };
        self.inner.run(step, context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A runner that counts its runs and looks at the root lane during
    /// each: whether another take of it found it held.
    struct Watching {
        runtime: std::path::PathBuf,
        held_during: std::sync::Mutex<Vec<bool>>,
    }

    impl StepRunner for Watching {
        fn run(
            &self,
            _: &crate::backend::transaction::Step,
            _: &planner::job::JobContext,
        ) -> Result<planner::StepEnd, planner::StoreError> {
            let again = crate::private_dir::RuntimeDir::from_value(
                Some(self.runtime.as_os_str()),
                rustix::process::geteuid().as_raw(),
            )
            .unwrap();
            let held = crate::root_lane::try_take(&again).unwrap().is_none();
            self.held_during.lock().unwrap().push(held);
            Ok(planner::StepEnd::default())
        }
    }

    /// A root step of the window takes the root lane around its run, as a
    /// headless run does: held by another Store transaction, the step ends
    /// busy before its runner starts (so before any password); let go, the
    /// step runs holding it, and lets it go after. `runner_for` gives a
    /// root plan of pacman's that runner. Fails while the window ignores
    /// the lane.
    #[test]
    fn a_root_step_holds_the_root_lane_and_a_held_lane_is_busy_before_the_runner() {
        use crate::backend::pacman::backend::probe;
        use crate::planner::{HelperFailure, StoreError};
        use crate::test_support::{conf_dump_all, pacman_sandbox};

        let sandbox = pacman_sandbox("runner-root-lane", &[], &[]);
        let pacman = probe(
            sandbox.root.clone(),
            Ok(sandbox.runtime()),
            conf_dump_all(&[]),
        )
        .unwrap();
        let watching = Arc::new(Watching {
            runtime: sandbox.runtime().path().to_owned(),
            held_during: std::sync::Mutex::default(),
        });
        let locked = RootLaneRunner::new(
            Arc::clone(&pacman),
            Arc::clone(&watching) as Arc<dyn StepRunner>,
        );
        let context = crate::planner::job::JobContext::detached();

        let held = crate::root_lane::try_take(&sandbox.runtime())
            .unwrap()
            .expect("free");
        let end = locked.run(&sim_step(), &context);
        assert!(
            matches!(end, Err(StoreError::Helper(HelperFailure::Busy))),
            "{end:?}"
        );
        assert!(watching.held_during.lock().unwrap().is_empty());
        // The window's own runner for a root plan says the same, before
        // the pacman runner looks at the step.
        let real = Runners::of(Elevation::Helper {
            program: "/nonexistent/fake-pkexec".into(),
            sandbox: "/nonexistent/root".into(),
        });
        let intent = Intent::Install(vec![crate::backend::sim::fixtures::name("vlc")]);
        let root = real.runner_for(Lane::Root, Some(&pacman), &intent);
        let end = root.run(&sim_step(), &context);
        assert!(
            matches!(end, Err(StoreError::Helper(HelperFailure::Busy))),
            "{end:?}"
        );
        drop(held);

        // Within a bound, not a single try: a child another test forks right
        // then may share the lock until its exec ([`crate::flock::comes_free`]).
        let lane = sandbox
            .runtime()
            .path()
            .join("hyprnux-store/root-lane.lock");
        let free = rustix::fs::FlockOperation::NonBlockingLockExclusive;
        crate::flock::comes_free(&lane, free);
        locked.run(&sim_step(), &context).unwrap();
        assert_eq!(*watching.held_during.lock().unwrap(), [true]);
        crate::flock::comes_free(&lane, free);
    }

    #[test]
    fn no_elevation_means_no_confirm() {
        assert_eq!(Runners::of(Elevation::Refuse), Runners::Refuse);
        assert_eq!(
            Runners::of(Elevation::Refuse).can_confirm(),
            Err(ConfirmBlocked::NoRunner)
        );
    }

    /// The real pkexec without its helper runs nothing and says why; with
    /// it, it may run. The helper is looked for only for the real pkexec.
    /// Fails while a missing helper still allows the confirm.
    #[test]
    fn the_real_pkexec_without_its_helper_runs_nothing() {
        let without = Runners::with_helper(Elevation::Pkexec, || false);
        assert_eq!(without, Runners::NoHelper);
        assert_eq!(without.can_confirm(), Err(ConfirmBlocked::NoHelper));
        assert_eq!(
            Runners::with_helper(Elevation::Pkexec, || true),
            Runners::Real(Elevation::Pkexec)
        );
        let stand_in = Elevation::Helper {
            program: "/nonexistent/fake-pkexec".into(),
            sandbox: "/nonexistent/root".into(),
        };
        for elevation in [Elevation::Refuse, stand_in] {
            let runners =
                Runners::with_helper(elevation.clone(), || panic!("looked for the helper"));
            assert_eq!(runners, Runners::of(elevation));
        }
    }

    #[test]
    fn a_way_to_elevate_allows_the_confirm() {
        let stand_in = Elevation::Helper {
            program: "/nonexistent/fake-pkexec".into(),
            sandbox: "/nonexistent/root".into(),
        };
        let runners = Runners::of(stand_in.clone());
        assert_eq!(runners, Runners::Real(stand_in));
        assert_eq!(runners.can_confirm(), Ok(()));
        assert_eq!(Runners::of(Elevation::Pkexec).can_confirm(), Ok(()));
    }

    /// The step a runner is asked for here: a sim step, which no pacman
    /// runner runs, so nothing is started whoever gets it.
    fn sim_step() -> crate::backend::transaction::Step {
        use crate::backend::sim::fixtures::{name, pacman_like};
        use crate::backend::sim::SimCapabilities;
        use crate::backend::traits::Installer;
        use crate::backend::types::CancelToken;

        pacman_like(SimCapabilities::ALL)
            .plan_install(&[name("vlc")], &CancelToken::new())
            .unwrap()
            .steps()[0]
            .clone()
    }

    /// What `runner` answers a step: its refusal's words.
    fn refusal(runner: &Arc<dyn StepRunner>) -> String {
        let context = crate::planner::job::JobContext::detached();
        match runner.run(&sim_step(), &context) {
            Err(crate::planner::StoreError::Refused(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    /// The build's elevation reaches the runner: a root plan of pacman's
    /// gets the pacman runner (whose own refusal of a step it does not run
    /// tells it apart, and starts nothing), never the refusing one. Fails
    /// while the elevation is not read.
    #[test]
    fn a_root_plan_runs_with_the_elevation_of_the_build() {
        use crate::backend::pacman::backend::probe;
        use crate::test_support::{conf_dump_all, pacman_sandbox};

        let sandbox = pacman_sandbox("runner-for", &[], &[]);
        let pacman = probe(
            sandbox.root.clone(),
            Ok(sandbox.runtime()),
            conf_dump_all(&[]),
        )
        .unwrap();
        // A stand-in that does not exist: whatever reached it, nothing
        // would start.
        let real = Runners::of(Elevation::Helper {
            program: "/nonexistent/fake-pkexec".into(),
            sandbox: "/nonexistent/root".into(),
        });
        let intent = Intent::Install(vec![crate::backend::sim::fixtures::name("vlc")]);
        let root = real.runner_for(Lane::Root, Some(&pacman), &intent);
        assert!(
            refusal(&root).starts_with("the pacman runner does not run"),
            "{}",
            refusal(&root)
        );

        // No pacman, another lane, or a build that runs nothing: refused.
        // A build without its helper refuses the system update too.
        let user = Lane::User(crate::ident::SourceId::Flatpak);
        let update = Intent::Update(crate::backend::traits::UpdateScope::All);
        for runner in [
            real.runner_for(Lane::Root, None, &intent),
            real.runner_for(user, Some(&pacman), &intent),
            Runners::Refuse.runner_for(Lane::Root, Some(&pacman), &intent),
            Runners::NoHelper.runner_for(Lane::Root, Some(&pacman), &intent),
            Runners::Refuse.runner_for(Lane::Root, Some(&pacman), &update),
            Runners::NoHelper.runner_for(Lane::Root, Some(&pacman), &update),
        ] {
            assert!(
                refusal(&runner).starts_with("no runner may run"),
                "{}",
                refusal(&runner)
            );
        }
    }

    /// A debug build with no override runs as the package: the real
    /// pkexec once its helper is installed, and nothing, saying why,
    /// without it. Fails while a debug build refuses.
    #[cfg(debug_assertions)]
    #[test]
    fn a_debug_build_runs_as_the_package() {
        let (elevation, _) = Elevation::from_vars(None, None);
        assert_eq!(
            Runners::with_helper(elevation.clone(), || true),
            Runners::Real(Elevation::Pkexec)
        );
        assert_eq!(Runners::with_helper(elevation, || false), Runners::NoHelper);
    }

    #[test]
    fn a_test_run_starts_with_nothing_allowed() {
        // `Elevation::from_env` reads nothing in a test build.
        let runners = Runners::from_startup(&Options::default()).unwrap();
        assert_eq!(runners, Runners::Refuse);
    }

    /// A plan run as the person needs no root runner: a Flatpak plan may be
    /// confirmed whatever the build can elevate. Fails while the Flatpak
    /// lane waits for the root runner or the helper.
    #[test]
    fn a_flatpak_plan_may_be_confirmed_without_a_root_runner() {
        let flatpak = Lane::User(SourceId::Flatpak);
        let stand_in = Elevation::Helper {
            program: "/nonexistent/fake-pkexec".into(),
            sandbox: "/nonexistent/root".into(),
        };
        for runners in [
            Runners::Refuse,
            Runners::NoHelper,
            Runners::of(stand_in),
            Runners::of(Elevation::Pkexec),
        ] {
            assert_eq!(runners.can_confirm_in(flatpak), Ok(()), "{runners:?}");
        }
    }

    /// Every other lane keeps the global answer: a root plan is still
    /// refused without a runner or without the helper, and another source's
    /// plan as the person is no Flatpak plan. Fails if the Flatpak lane's
    /// answer leaks to the others.
    #[test]
    fn every_other_lane_keeps_the_global_answer() {
        let root = Lane::Root;
        assert_eq!(
            Runners::Refuse.can_confirm_in(root),
            Err(ConfirmBlocked::NoRunner)
        );
        assert_eq!(
            Runners::NoHelper.can_confirm_in(root),
            Err(ConfirmBlocked::NoHelper)
        );
        assert_eq!(Runners::of(Elevation::Pkexec).can_confirm_in(root), Ok(()));

        let stand_in = Elevation::Helper {
            program: "/nonexistent/fake-pkexec".into(),
            sandbox: "/nonexistent/root".into(),
        };
        let others = [
            Lane::Root,
            Lane::User(SourceId::Pacman),
            Lane::User(SourceId::Aur),
            Lane::User(SourceId::Snap),
            Lane::User(SourceId::AppImage),
            Lane::User(SourceId::Apt),
        ];
        let test: Arc<dyn StepRunner> = Arc::new(planner::Refuse);
        for runners in [
            Runners::Refuse,
            Runners::NoHelper,
            Runners::of(stand_in),
            Runners::Test(test),
        ] {
            for lane in others {
                assert_eq!(runners.can_confirm_in(lane), runners.can_confirm());
            }
        }
        // A test's runner runs every lane, the Flatpak one too.
        let test = Runners::Test(Arc::new(planner::Refuse));
        assert_eq!(test.can_confirm_in(Lane::User(SourceId::Flatpak)), Ok(()));
    }

    /// The Flatpak update of the app Maps, as a runner is given it.
    #[cfg(feature = "net")]
    fn flatpak_update() -> crate::flatpak_argv::FlatpakArgv {
        crate::flatpak_argv::FlatpakArgv::Update {
            reference: "app/org.gnome.Maps/x86_64/stable".parse().unwrap(),
            commit: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .parse()
                .unwrap(),
        }
    }

    #[cfg(feature = "net")]
    fn flatpak_step(run: crate::flatpak_argv::FlatpakArgv) -> crate::backend::transaction::Step {
        use crate::backend::transaction::{FlatpakStep, Step, StepCommand};

        Step::for_runner_tests(StepCommand::Flatpak(FlatpakStep::for_runner_tests(run)))
    }

    /// What plans a Flatpak action again in these tests: the sim.
    #[cfg(feature = "net")]
    fn sim_planner() -> Arc<dyn Backend> {
        use crate::backend::sim::fixtures::pacman_like;
        use crate::backend::sim::SimCapabilities;

        Arc::new(pacman_like(SimCapabilities::ALL))
    }

    /// A fixture process runner that ends `run` cleanly, and no other run.
    #[cfg(feature = "net")]
    fn ends_cleanly(run: &crate::flatpak_argv::FlatpakArgv) -> Arc<crate::process::FixtureExec> {
        use crate::process::{ExitKind, FixtureAnswer, FixtureExec};

        let argv = run
            .argv()
            .into_iter()
            .map(std::ffi::OsString::from)
            .collect();
        FixtureExec::new()
            .answering_query(
                argv,
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                },
            )
            .into_shared()
    }

    /// A real build's Flatpak plan gets the Flatpak runner over the exec it
    /// is given, whether or not the build can run anything as root: it
    /// runs a Flatpak step through that exec, and no other step. Fails if
    /// the runner is the refusing one or the pacman one, or ignores `exec`.
    #[cfg(feature = "net")]
    #[test]
    fn a_flatpak_plan_gets_the_flatpak_runner_over_the_given_exec() {
        use crate::process::Exec;

        let stand_in = Elevation::Helper {
            program: "/nonexistent/fake-pkexec".into(),
            sandbox: "/nonexistent/root".into(),
        };
        let run = flatpak_update();
        let intent = Intent::Update(crate::backend::traits::UpdateScope::All);
        for runners in [Runners::Refuse, Runners::NoHelper, Runners::of(stand_in)] {
            let fixture = ends_cleanly(&run);
            let exec = Arc::new(Exec::Fixture(Arc::clone(&fixture)));
            let runner = runners.flatpak_runner(exec, None, None, sim_planner(), &intent);
            let context = crate::planner::job::JobContext::detached();

            runner.run(&flatpak_step(run.clone()), &context).unwrap();
            assert_eq!(fixture.runs(), 1, "{runners:?}");

            match runner.run(&sim_step(), &context) {
                Err(crate::planner::StoreError::Refused(why)) => {
                    assert!(why.starts_with("the Flatpak runner runs only"), "{why}");
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(fixture.runs(), 1, "a step that is not Flatpak's started");
        }
    }

    /// A build that may run nothing as root (`Refuse`) refuses
    /// every step that needs administrator rights, and only those: a pacman
    /// step, whatever runner the lane gives it, is refused and starts
    /// nothing; a Flatpak step, run as the person, goes to the Flatpak
    /// runner and runs. Fails if `Refuse` lets a root step through, or if it
    /// stops the Flatpak lane (which the design keeps open).
    #[cfg(feature = "net")]
    #[test]
    fn refuse_refuses_the_root_steps_and_keeps_the_flatpak_lane() {
        use crate::backend::sim::fixtures::{name, pacman_step};
        use crate::process::Exec;

        let context = crate::planner::job::JobContext::detached();
        let install = Intent::Install(vec![name("vlc")]);
        for lane in [Lane::Root, Lane::User(SourceId::Flatpak)] {
            let runner = Runners::Refuse.runner_for(lane, None, &install);
            match runner.run(&pacman_step(), &context) {
                Err(crate::planner::StoreError::Refused(why)) => {
                    assert!(why.starts_with("no runner may run"), "{why}");
                }
                other => panic!("{other:?}"),
            }
        }
        // The Flatpak runner, over the exec it is given, refuses the pacman
        // step too: it runs Flatpak steps only.
        let run = flatpak_update();
        let fixture = ends_cleanly(&run);
        let exec = Arc::new(Exec::Fixture(Arc::clone(&fixture)));
        let update = Intent::Update(crate::backend::traits::UpdateScope::All);
        let runner = Runners::Refuse.flatpak_runner(exec, None, None, sim_planner(), &update);
        assert!(matches!(
            runner.run(&pacman_step(), &context),
            Err(crate::planner::StoreError::Refused(_))
        ));
        assert_eq!(fixture.runs(), 0);
        // And runs the Flatpak step, as the person.
        assert_eq!(Runners::Refuse.can_confirm(), Err(ConfirmBlocked::NoRunner));
        assert_eq!(
            Runners::Refuse.can_confirm_in(Lane::User(SourceId::Flatpak)),
            Ok(())
        );
        runner.run(&flatpak_step(run.clone()), &context).unwrap();
        assert_eq!(
            fixture.queries(),
            [run.argv()
                .into_iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()]
        );
    }

    /// A test's runner runs the Flatpak plan too, whatever exec is given:
    /// the one the test scripted, itself. Fails if the test's runner is
    /// replaced by the real one.
    #[cfg(feature = "net")]
    #[test]
    fn a_test_run_gives_the_flatpak_plan_its_own_runner() {
        use crate::process::Exec;

        let scripted: Arc<dyn StepRunner> = Arc::new(planner::Refuse);
        let runners = Runners::Test(Arc::clone(&scripted));
        let intent = Intent::Update(crate::backend::traits::UpdateScope::All);
        let runner =
            runners.flatpak_runner(Arc::new(Exec::Refuse), None, None, sim_planner(), &intent);
        assert!(Arc::ptr_eq(&runner, &scripted));
    }

    /// A simulation scripts the Flatpak plan's run too, and never starts the
    /// exec it is given: a Flatpak step is not one of its own. Fails if the
    /// Sim arm falls through to the real runner.
    #[cfg(all(debug_assertions, feature = "net"))]
    #[test]
    fn sim_scripts_the_flatpak_plan_and_never_starts_the_exec() {
        use crate::process::Exec;

        let runners = Runners::from_startup(&sim_options(fixture("stale.json"))).unwrap();
        let run = flatpak_update();
        let fixture = ends_cleanly(&run);
        let exec = Arc::new(Exec::Fixture(Arc::clone(&fixture)));
        let intent = Intent::Update(crate::backend::traits::UpdateScope::All);
        let runner = runners.flatpak_runner(exec, None, None, sim_planner(), &intent);
        let context = crate::planner::job::JobContext::detached();
        match runner.run(&flatpak_step(run), &context) {
            Err(crate::planner::StoreError::Refused(why)) => {
                assert!(why.starts_with("the simulation runs only"), "{why}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(fixture.runs(), 0);
    }

    /// A fixture of the simulation's tests.
    #[cfg(debug_assertions)]
    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/sim")
            .join(name)
    }

    #[cfg(debug_assertions)]
    fn sim_options(path: std::path::PathBuf) -> Options {
        Options {
            qa_sim: Some(path),
            ..Options::default()
        }
    }

    /// `--qa-sim` gives the simulation in every lane, with or without
    /// pacman, and never asks [`Elevation::from_env`]: no pacman runner can
    /// be built from it. Fails if the Sim arm falls through to a real one,
    /// or if the startup reads the elevation first.
    #[cfg(debug_assertions)]
    #[test]
    fn sim_never_builds_real() {
        use crate::backend::pacman::backend::probe;
        use crate::backend::sim::fixtures::pacman_step;
        use crate::test_support::{conf_dump_all, pacman_sandbox};

        let before = Elevation::from_env_calls();
        let runners = Runners::from_startup(&sim_options(fixture("stale.json"))).unwrap();
        assert_eq!(Elevation::from_env_calls(), before);
        assert!(runners.simulation().is_some());
        assert_eq!(runners.can_confirm(), Ok(()));

        let sandbox = pacman_sandbox("runner-sim", &[], &[]);
        let pacman = probe(
            sandbox.root.clone(),
            Ok(sandbox.runtime()),
            conf_dump_all(&[]),
        )
        .unwrap();
        // The planner is the sim's, never pacman's.
        let planner = runners.planner_for(&pacman);
        assert!(planner.pacman.is_none());
        assert_eq!(
            planner.backend.source(),
            crate::ident::SourceId::Pacman,
            "the sim plans as pacman"
        );

        let intent = Intent::Install(vec![crate::backend::sim::fixtures::name("vlc")]);
        let lanes = [
            Lane::Root,
            Lane::User(crate::ident::SourceId::Flatpak),
            Lane::User(crate::ident::SourceId::Pacman),
        ];
        for lane in lanes {
            for pacman in [Some(&pacman), None] {
                let runner = runners.runner_for(lane, pacman, &intent);
                // A real step reaches the script's own refusal: the
                // simulation's runner, not pacman's and not the refusing one.
                let context = crate::planner::job::JobContext::detached();
                match runner.run(&pacman_step(), &context) {
                    Err(crate::planner::StoreError::Refused(why)) => {
                        assert!(why.starts_with("the simulation runs only"), "{why}");
                    }
                    other => panic!("{other:?}"),
                }
            }
        }
    }

    /// A fixture that cannot be used refuses the run: no runners at all,
    /// never the real ones in its place. Fails if a fixture error falls
    /// back to `Real` or `Refuse`.
    #[cfg(debug_assertions)]
    #[test]
    fn a_bad_fixture_refuses_the_run() {
        let before = Elevation::from_env_calls();
        for name in [
            "missing.json",
            "bad/unknown_failure.json",
            "bad/unknown_field.json",
        ] {
            let got = Runners::from_startup(&sim_options(fixture(name)));
            assert!(
                matches!(got, Err(StartupRefused::Fixture(_))),
                "{name}: {got:?}"
            );
        }
        assert_eq!(Elevation::from_env_calls(), before);
    }
}
