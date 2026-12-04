//! The runner of an AUR build and its install: two runs of the AUR entry
//! points, each through pkexec and its own password prompt
//! (`docs/privileged-helper.md` section 9). The build (`build`) ends with
//! the packages it made; the install (`install_aur`) installs them. Each run
//! stops at its plan and waits for the person's answer ([`AurAnswer`],
//! through [`Engine::answer_aur`](super::engine::Engine::answer_aur)), and
//! talks `aur.1` through its [`client::Client`], with no I/O of its own.
//!
//! As the pacman runner: no shell, the entry point's fixed path through
//! [`start_helper`], the request and the recipe on stdin only, and every
//! read bounded by [`HelperProcess`]. What is sent is checked against the
//! helper's own bounds before anything starts: a request it would refuse
//! unread is refused here.

pub mod answers;
pub mod client;
pub mod local;

#[cfg(test)]
use std::ffi::OsString;

use answers::{Answers, Reply};
use client::{Action, Client, Event, Run, RunEnd};

use super::engine::Ended;
use super::job::JobContext;
use super::pacman_runner::{launch_refused, HelperFailure};
use super::StoreError;
use crate::elevation::{Elevation, Launch};
use crate::helper::aur::protocol::{
    AurAssumed, AurClientMessage, AurOutcome, AurPhaseMessage, AurRequest, BuildPlan, Built,
    RequestBuild, RequestBuilt, RequestBuiltFile, BUILT_FILES_MAX,
};
use crate::helper::protocol::{self, LINE_MAX};
use crate::helper::Family;
use crate::ident::PackageName;
use crate::process::{start_helper, ExecError, HelperEvent, HelperProcess, HELPER_BYTES_MAX};

/// What the review handed over for one build and its install: the request,
/// the recipe bytes it names, node by node in its order, and what the app
/// shows and records of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurJob {
    build: RequestBuild,
    recipe: Vec<u8>,
    packages: Vec<PackageName>,
    network: bool,
    assumed: AurAssumed,
}

impl AurJob {
    /// `build` and the bytes of its files, back to back in its order;
    /// `packages`, node 0's package names (the action's install); `network`,
    /// whether a node has its network ticked; `assumed`, the settings the
    /// decision relied on.
    pub fn new(
        build: RequestBuild,
        recipe_bytes: Vec<u8>,
        packages: Vec<PackageName>,
        network: bool,
        assumed: AurAssumed,
    ) -> Self {
        Self {
            build,
            recipe: recipe_bytes,
            packages,
            network,
            assumed,
        }
    }

    /// Node 0's package names: what the action installs.
    pub fn packages(&self) -> &[PackageName] {
        &self.packages
    }

    /// Whether a node builds with the network.
    pub fn network(&self) -> bool {
        self.network
    }
}

/// Starts both runs of an AUR build on the action's thread, through
/// `elevation` (the real pkexec, or a test stand-in).
pub struct AurRunner {
    elevation: Elevation,
    /// Test builds: `fake-pkexec`'s inputs, per entry point.
    #[cfg(test)]
    fakes: Vec<(Family, &'static str, OsString)>,
}

impl AurRunner {
    pub fn new(elevation: Elevation) -> Self {
        Self {
            elevation,
            #[cfg(test)]
            fakes: Vec::new(),
        }
    }

    /// Debug test builds: hands `fake-pkexec` an input for `family`'s
    /// launches only ([`Launch::with_fake`]), so the build and the install
    /// can each have their own mode.
    #[cfg(all(test, debug_assertions))]
    pub fn with_fake(
        mut self,
        family: Family,
        name: &'static str,
        value: impl Into<OsString>,
    ) -> Self {
        self.fakes.push((family, name, value.into()));
        self
    }

    /// The build, then the install of what it made: the action's one step.
    /// A cancel between the two runs stops before the second password.
    pub fn run(
        &self,
        job: &AurJob,
        answers: &Answers,
        context: &JobContext,
    ) -> Result<Ended, StoreError> {
        let request = build_request(job)?;
        let build = Client::new(Run::Build(job.build.clone()), request, AskId(0));
        let RunEnd::Built(built) =
            self.run_once(Family::Build, build, &job.recipe, answers, context)?
        else {
            return Err(StoreError::Helper(HelperFailure::Protocol));
        };
        context.check_cancel()?;
        let (files, request) = install_request(job, &built)?;
        let install = Client::new(Run::Install { files }, request, AskId(1));
        let RunEnd::Installed(step) =
            self.run_once(Family::InstallAur, install, &[], answers, context)?
        else {
            return Err(StoreError::Helper(HelperFailure::Protocol));
        };
        Ok(Ended {
            problems: step.problems.is_some(),
            steps: vec![step],
        })
    }

    /// One run of `family`'s entry point, followed by `client`.
    fn run_once(
        &self,
        family: Family,
        client: Client,
        recipe: &[u8],
        answers: &Answers,
        context: &JobContext,
    ) -> Result<RunEnd, StoreError> {
        let launch = self.launch(family)?;
        let process = start_helper(&launch).map_err(|why| match why {
            ExecError::Refused(why) => StoreError::Refused(why),
            _ => StoreError::Helper(HelperFailure::Launch),
        })?;
        drive(process, client, Payload::Recipe(recipe), answers, context)
    }

    /// How to start `family`'s entry point, through the elevation's own
    /// checks (the pacman runner's [`launch_refused`] words). AUR building
    /// is an optional package: while an AUR entry point is missing, the run
    /// is [`HelperFailure::AurNotInstalled`] before any launch, and nothing
    /// starts, no pkexec and nothing in its place.
    fn launch(&self, family: Family) -> Result<Launch, StoreError> {
        if self.elevation.aur_build_missing() {
            return Err(StoreError::Helper(HelperFailure::AurNotInstalled));
        }
        let launch = self.elevation.launch(family).map_err(|why| {
            if why.is_not_installed() {
                StoreError::Helper(HelperFailure::AurNotInstalled)
            } else {
                launch_refused(why)
            }
        })?;
        Ok(self.faked(family, launch))
    }

    /// Test builds: `family`'s `fake-pkexec` inputs on `launch`.
    fn faked(&self, family: Family, launch: Launch) -> Launch {
        #[cfg(test)]
        let launch = self
            .fakes
            .iter()
            .filter(|(fake_family, ..)| *fake_family == family)
            .fold(launch, |launch, (_, name, value)| {
                launch.with_fake(name, value.clone())
            });
        #[cfg(not(test))]
        let _ = family;
        launch
    }
}

/// The `build` request line for `job`. Refused, nothing started: recipe
/// bytes that are not exactly the request's files, more than the helper
/// reads after a request, or a line longer than it reads.
fn build_request(job: &AurJob) -> Result<Vec<u8>, StoreError> {
    let named = job
        .build
        .nodes
        .iter()
        .flat_map(|node| &node.files)
        .try_fold(0u64, |total, file| total.checked_add(file.size));
    if named != Some(job.recipe.len() as u64) {
        return Err(StoreError::Refused(
            "the recipe's bytes are not the request's files".into(),
        ));
    }
    if job.recipe.len() as u64 > HELPER_BYTES_MAX {
        return Err(StoreError::Refused(format!(
            "a recipe of {} bytes, more than the helper reads",
            job.recipe.len()
        )));
    }
    request_line(AurRequest {
        verb: "build".into(),
        scope: "system".into(),
        build: Some(job.build.clone()),
        built: None,
        local: None,
        assumed: job.assumed,
    })
}

/// The `install_aur` request for what `built` made, and its files' names
/// (what the outcome must name): node 0's packages the action installs,
/// and every package of its AUR dependencies. Refused, nothing started:
/// none, or more than the helper takes.
fn install_request(job: &AurJob, built: &Built) -> Result<(Vec<String>, Vec<u8>), StoreError> {
    let files: Vec<RequestBuiltFile> = built
        .packages
        .as_slice()
        .iter()
        .filter(|package| package.node.get() != 0 || job.packages.contains(&package.name))
        .map(|package| RequestBuiltFile {
            name: package.file.as_str().to_string(),
            sha256: package.sha256.to_hex(),
        })
        .collect();
    if files.is_empty() || files.len() > BUILT_FILES_MAX {
        return Err(StoreError::Refused(format!(
            "{} built packages to install, the helper takes 1 to {BUILT_FILES_MAX}",
            files.len()
        )));
    }
    let names = files.iter().map(|file| file.name.clone()).collect();
    let line = request_line(AurRequest {
        verb: "install_aur".into(),
        scope: "system".into(),
        build: None,
        built: Some(RequestBuilt {
            build: built.id.as_str().to_string(),
            files,
        }),
        local: None,
        assumed: AurAssumed {
            pacman_enabled: Some(true),
            aur_enabled: job.assumed.aur_enabled,
            aur_build_network: None,
        },
    })?;
    Ok((names, line))
}

/// `request` as the line to write: never longer than the helper reads.
fn request_line(request: AurRequest) -> Result<Vec<u8>, StoreError> {
    let line = protocol::to_line(&AurClientMessage::Request(request));
    if line.len() - 1 > LINE_MAX {
        return Err(StoreError::Refused(format!(
            "a request line of {} bytes, longer than the helper reads ({LINE_MAX})",
            line.len() - 1
        )));
    }
    Ok(line)
}

/// Follows one run to its end, as the pacman runner's `drive`: each event
/// to the client, each action done in order; an action that answers ends
/// its batch, and its answer goes to the client.
fn drive(
    mut process: HelperProcess,
    mut client: Client,
    mut payload: Payload<'_>,
    answers: &Answers,
    context: &JobContext,
) -> Result<RunEnd, StoreError> {
    let mut queue: std::collections::VecDeque<Action> = client.on(Event::Started).into();
    loop {
        while let Some(action) = queue.pop_front() {
            let answer = match action {
                Action::Finish(end) => return end,
                Action::Write(line) => written(&mut process, |process| process.write_line(&line)),
                Action::WriteRecipe => match &payload {
                    Payload::Recipe(recipe) => {
                        written(&mut process, |process| process.write_bytes(recipe))
                    }
                    Payload::Package(_) => Some(Event::WriteFailed),
                },
                Action::WritePackage => match &mut payload {
                    Payload::Package(package) => local::stream(&mut process, package, context),
                    Payload::Recipe(_) => Some(Event::WriteFailed),
                },
                Action::Confirm(line) => Some(
                    written(&mut process, |process| process.write_line(&line))
                        .unwrap_or(Event::Confirmed),
                ),
                Action::Report(progress) => {
                    context.progress(progress).err().map(Event::ReportFailed)
                }
                Action::Authorized => {
                    process.authorized();
                    None
                }
                Action::Interrupt => Some(Event::Interrupted(process.interrupt())),
                Action::CloseStdin => {
                    process.close_stdin();
                    None
                }
                Action::CheckCancel => Some(Event::CancelChecked {
                    cancelled: context.check_cancel().is_err(),
                }),
                Action::Ask { ask, report } => ask_person(answers, ask, report, context),
            };
            if let Some(event) = answer {
                queue.clear();
                queue.extend(client.on(event));
            }
        }
        // While the question is open, its answer and the action's cancel
        // are watched with the helper, which may stop on its own meanwhile.
        let asking = client.asking();
        let mut watch = Vec::with_capacity(2);
        if asking {
            watch.push(answers.wake());
        }
        if asking || client.wants_cancel() {
            watch.extend(context.cancel_fd());
        }
        let event = match process.next_watching(&watch) {
            Ok(HelperEvent::CancelRequested) if asking => match answers.take() {
                Some(reply) => Event::Answered(reply),
                // An answer given with the cancel is taken first.
                None if context.check_cancel().is_err() => Event::Answered(Reply::Cancelled),
                None => continue,
            },
            Ok(HelperEvent::Line(line)) => Event::Line(line),
            Ok(HelperEvent::Stderr(text)) => Event::Stderr(text),
            Ok(HelperEvent::Broken(broken)) => Event::Broken(broken),
            Ok(HelperEvent::CancelRequested) => Event::CancelRequested,
            Ok(HelperEvent::Exited(exit)) => Event::Exited(exit),
            // The descriptors failed: the end is waited for, and nothing
            // more is read from it.
            Err(_) => {
                let settled_unknown = client.settled_unknown();
                let _ = process.end();
                return Err(StoreError::Helper(if settled_unknown {
                    HelperFailure::Unsettled
                } else {
                    HelperFailure::Protocol
                }));
            }
        };
        queue.extend(client.on(event));
        if asking && !client.asking() {
            // Answered, or the helper stopped first: a later answer is
            // refused.
            answers.close();
        }
    }
}

/// What a run writes after its request: a build's recipe bytes (none for
/// `install_aur`), or the package `install_local` copies.
enum Payload<'a> {
    Recipe(&'a [u8]),
    Package(local::Outgoing<'a>),
}

/// Opens `ask` before it is reported, so an answer given at once is taken;
/// [`drive`] then waits for it, the action's cancel and the helper at once.
fn ask_person(
    answers: &Answers,
    ask: AskId,
    report: super::Progress,
    context: &JobContext,
) -> Option<Event> {
    answers.open(ask);
    let error = context.progress(report).err()?;
    answers.close();
    Some(Event::ReportFailed(error))
}

/// Writes through `write`; a failure closes stdin, so nothing after it is
/// tried, and says so to the client.
fn written(
    process: &mut HelperProcess,
    write: impl FnOnce(&mut HelperProcess) -> Result<crate::process::Written, ExecError>,
) -> Option<Event> {
    match write(process) {
        Ok(_) => None,
        Err(_) => {
            process.close_stdin();
            Some(Event::WriteFailed)
        }
    }
}

/// One question a run waits on: its confirm. Each question of an action
/// has its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AskId(pub u32);

/// What an AUR action reports beside the shared reports (the password,
/// `Accepted`, `Cancellable`, the lines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AurProgress {
    /// Where the build or the install is, and at which node.
    Phase(AurPhaseMessage),
    /// The build's plan, fetched and checked: the run waits for an answer
    /// to `ask`.
    ConfirmBuild { ask: AskId, plan: Box<BuildPlan> },
    /// What the build made.
    Built(Box<Built>),
    /// The install's plan: the run waits for an answer to `ask`.
    ConfirmInstall {
        ask: AskId,
        outcome: Box<AurOutcome>,
    },
}

/// The person's answer to a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AurAnswer {
    Confirm(AskId),
    Cancel(AskId),
}

#[cfg(test)]
mod tests;

#[cfg(all(test, debug_assertions))]
mod e2e_tests;
