//! A scripted runner for the steps' tests: each run must be the next
//! scripted step, else it refuses (it never falls back to the system's).
//! It records each argv and plan (scripted or not), relays the scripted lines, writes the
//! scripted files into the export's folder (`Init`'s below the base tree
//! of [`FakeContainers::with_base`]) and ends as scripted.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rustix::fs::{Mode, OFlags};

use super::{Containers, Export, StepIo, StepRun};
use crate::helper::aur::build::export::Collected;
use crate::helper::aur::build::folders::Folders;
use crate::helper::aur::build::step::Step;
use crate::helper::aur::build::Stop;
use crate::helper::aur::stage::plan::StagePlan;
use crate::helper::protocol::{LineStream, RelayedLine};

/// One scripted step.
#[derive(Debug, Clone)]
pub struct Scripted {
    pub step: Step,
    /// Relayed in order, before the end.
    pub lines: Vec<String>,
    /// Written (0644, `O_EXCL`) into the export's folder: what a `Fetch`
    /// or a `Build` copied, for the steps after it. `Init`'s, relative
    /// paths, are written below the base tree, as its calls would.
    pub files: Vec<(String, Vec<u8>)>,
    pub ended: Result<Option<Collected>, Stop>,
}

impl Scripted {
    /// `step` ends with `ended`, no line, no file.
    pub fn ends(step: Step, ended: Result<Option<Collected>, Stop>) -> Self {
        Self {
            step,
            lines: Vec::new(),
            files: Vec::new(),
            ended,
        }
    }
}

/// What a run was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub step: Step,
    pub argv: Vec<String>,
    pub plan: StagePlan,
}

/// The runs asked so far, shared with the test once the runner is boxed.
pub type RanLog = Rc<RefCell<Vec<Ran>>>;

#[derive(Debug, Default)]
pub struct FakeContainers {
    script: VecDeque<Scripted>,
    ran: RanLog,
    base: Option<PathBuf>,
}

impl FakeContainers {
    pub fn new(script: impl IntoIterator<Item = Scripted>) -> Self {
        Self {
            script: script.into_iter().collect(),
            ran: RanLog::default(),
            base: None,
        }
    }

    /// Where `Init`'s scripted files go: the base tree.
    pub fn with_base(mut self, base: PathBuf) -> Self {
        self.base = Some(base);
        self
    }

    /// Where every run is recorded, in order, scripted or not.
    pub fn log(&self) -> RanLog {
        Rc::clone(&self.ran)
    }
}

fn refused(why: String) -> Stop {
    Stop::Internal(format!("fake runner: {why}"))
}

impl Containers for FakeContainers {
    fn run(
        &mut self,
        _: &Folders,
        io: &mut dyn StepIo,
        run: StepRun<'_>,
    ) -> Result<Option<Collected>, Stop> {
        io.cancelled()?;
        let step = run.argv.step();
        self.ran.borrow_mut().push(Ran {
            step,
            argv: run.argv.to_vec(),
            plan: run.plan,
        });
        let next = self
            .script
            .pop_front()
            .ok_or_else(|| refused(format!("{} was not scripted", step.name())))?;
        if next.step != step {
            return Err(refused(format!(
                "{} ran, {} was scripted",
                step.name(),
                next.step.name()
            )));
        }
        for text in next.lines {
            io.relay(RelayedLine {
                stream: LineStream::Stdout,
                text,
            })?;
        }
        let dest = match run.export {
            Export::Fetch { dest, .. } | Export::Build { dest, .. } => Some(dest),
            Export::Nothing | Export::Evaluate => None,
        };
        if step == Step::Init && !next.files.is_empty() {
            let base = self
                .base
                .as_ref()
                .ok_or_else(|| refused("no base tree".into()))?;
            for (name, bytes) in next.files {
                write_below(base, &name, &bytes)
                    .map_err(|why| refused(format!("{name}: {why}")))?;
            }
        } else if !next.files.is_empty() {
            let dest = dest.ok_or_else(|| refused(format!("{} exports no file", step.name())))?;
            for (name, bytes) in next.files {
                let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW;
                let fd = rustix::fs::openat(dest, name.as_str(), flags, Mode::from_raw_mode(0o644))
                    .map_err(|errno| refused(format!("{name}: {errno}")))?;
                std::fs::File::from(fd)
                    .write_all(&bytes)
                    .map_err(|why| refused(format!("{name}: {why}")))?;
            }
        }
        next.ended
    }
}

/// `bytes` at `rel` below `base`, 0644, its missing folders 0755.
fn write_below(base: &Path, rel: &str, bytes: &[u8]) -> std::io::Result<()> {
    let path = base.join(rel);
    let parent = path.parent().unwrap_or(base);
    fs::create_dir_all(parent)?;
    fs::set_permissions(parent, fs::Permissions::from_mode(0o755))?;
    fs::write(&path, bytes)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))
}
