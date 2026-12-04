//! The app's side of `install_local` (`docs/privileged-helper.md` section
//! 9bis): one package built under the person's own account, installed by
//! the root helper's `install-aur` entry point from the bytes the app
//! writes on its stdin. The app never hands root a path: root copies the
//! bytes, hashes and reads its copy, and refuses anything that is not what
//! the person confirmed.
//!
//! The caller, before the password: opens the package it built
//! (`O_NOFOLLOW`, a regular file), hashes it and reads its name, version
//! and whether it has an `.INSTALL`, shows them with
//! [`LocalInstall::shown_command_line`] in Details, and asks the person.
//! Then [`AurRunner::install_local`] with that open file: the request, the
//! bytes, root's `outcome` checked against the same values
//! ([`local_outcome_matches`](super::client::local_outcome_matches)), and `confirm` with no second
//! question.

use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};

use super::answers::Answers;
use super::client::{Client, Event, LocalExpect, Run, RunEnd};
use super::{drive, request_line, AskId, AurRunner, Payload};
use crate::backend::pacman::argv::{display_for_reading, Argv, BuiltInstall};
use crate::helper::aur::protocol::{
    AurAssumed, AurRequest, RequestLocal, LOCAL_PACKAGE_FILE, LOCAL_PACKAGE_MAX_BYTES, LOCAL_VERB,
};
use crate::helper::run_dir::new_id;
use crate::helper::transaction::argv_strings;
use crate::helper::Family;
use crate::ident::{PackageName, PackageVersion, Sha256Hex, TransactionId};
use crate::planner::job::JobContext;
use crate::planner::pacman_runner::{launch_refused, HelperFailure};
use crate::planner::{StepEnd, StoreError};
use crate::process::{start_helper, ExecError, HelperProcess, Written};

/// The most bytes read from the package and written at once.
const PACKAGE_CHUNK: usize = 1 << 20;

/// One `install_local`: the package the person confirmed, by the values
/// shown to them, and the run's id, which names root's copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalInstall {
    id: TransactionId,
    name: PackageName,
    version: PackageVersion,
    sha256: Sha256Hex,
    size: u64,
    has_install: bool,
}

impl LocalInstall {
    /// The install of the package whose `.PKGINFO` says `name` and
    /// `version`, whose bytes hash to `sha256` and number `size`, and which
    /// has an `.INSTALL` when `has_install`: the values the person is
    /// shown before the password. Draws the run's id (as the helper draws
    /// its own). Refused, nothing started: an empty package, or one larger
    /// than root copies.
    pub fn new(
        name: PackageName,
        version: PackageVersion,
        sha256: Sha256Hex,
        size: u64,
        has_install: bool,
    ) -> Result<Self, StoreError> {
        if !(1..=LOCAL_PACKAGE_MAX_BYTES).contains(&size) {
            return Err(StoreError::Refused(format!(
                "a package of {size} bytes; the helper takes 1 to {LOCAL_PACKAGE_MAX_BYTES}"
            )));
        }
        let id = new_id().map_err(|why| StoreError::Refused(format!("a run id: {why}")))?;
        Ok(Self {
            id,
            name,
            version,
            sha256,
            size,
            has_install,
        })
    }

    pub fn id(&self) -> &TransactionId {
        &self.id
    }

    /// The one command root runs for this install, for Details: pacman's
    /// `-U` of root's copy, exactly as the helper's guard checks it.
    pub fn shown_command(&self) -> Argv {
        shown_command(&self.id)
    }

    /// [`Self::shown_command`] as one line to read (never run):
    /// `/usr/bin/pacman --noprogressbar -U -- /var/cache/hyprnux-store/built/<id>/package.pkg.tar.zst`.
    pub fn shown_command_line(&self) -> String {
        display_for_reading(&self.shown_command())
    }

    /// The `install_local` request line.
    fn request(&self) -> Result<Vec<u8>, StoreError> {
        request_line(AurRequest {
            verb: LOCAL_VERB.into(),
            scope: "system".into(),
            build: None,
            built: None,
            local: Some(Box::new(RequestLocal {
                id: self.id.as_str().to_string(),
                name: self.name.as_str().to_string(),
                version: self.version.as_str().to_string(),
                sha256: self.sha256.to_hex(),
                size: self.size,
                has_install: self.has_install,
            })),
            // Both sources on: what the AUR offers its install with.
            assumed: AurAssumed {
                pacman_enabled: Some(true),
                aur_enabled: Some(true),
                aur_build_network: None,
            },
        })
    }

    /// What root's `outcome` must say.
    fn expect(&self) -> LocalExpect {
        LocalExpect {
            id: self.id.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            has_install: self.has_install,
            commit_argv: argv_strings(&self.shown_command()),
        }
    }
}

/// pacman's `-U` of root's copy for the run `id`: the commit unit's command
/// (`BuiltInstall::install_step`) for the copy's fixed name.
pub fn shown_command(id: &TransactionId) -> Argv {
    let copy = LOCAL_PACKAGE_FILE
        .parse()
        .expect("the copy's fixed name is a package file name");
    BuiltInstall::new(vec![copy], Vec::new()).install_step(id)
}

/// The package on its way to root: the open file, from its start, and how
/// many bytes go.
pub(super) struct Outgoing<'a> {
    file: &'a mut File,
    size: u64,
}

impl AurRunner {
    /// Installs `install`'s package as root through `install_local`:
    /// pkexec and its password, the request, then `file`'s bytes on the
    /// helper's stdin, then root's `outcome`, which must be exactly what
    /// was confirmed ([`local_outcome_matches`](super::client::local_outcome_matches)), then the
    /// crossing and `confirm`. Reports the password, `accepted`, the
    /// phases, the lines and the point of no return through `context`,
    /// as a root step does.
    ///
    /// `file` is the package the caller opened (`O_NOFOLLOW`, a regular
    /// file) and hashed; it is read again from its start, `install`'s size
    /// exactly. Refused, nothing started: a file that is not regular or
    /// whose size is not the confirmed one. The entry point ships with the
    /// root helper: missing, the run is [`HelperFailure::NotInstalled`].
    pub fn install_local(
        &self,
        install: &LocalInstall,
        mut file: File,
        context: &JobContext,
    ) -> Result<StepEnd, StoreError> {
        let changed = || StoreError::Refused("the package is not the file confirmed".into());
        let meta = file.metadata().map_err(|_| changed())?;
        if !meta.file_type().is_file() || meta.len() != install.size {
            return Err(changed());
        }
        file.seek(SeekFrom::Start(0)).map_err(|_| changed())?;
        let client = Client::new(Run::Local(install.expect()), install.request()?, AskId(0));
        let launch = self
            .elevation
            .launch(Family::InstallAur)
            .map_err(launch_refused)?;
        let launch = self.faked(Family::InstallAur, launch);
        // No question is asked: its answers stay closed.
        let answers = Answers::new()?;
        let process = start_helper(&launch).map_err(|why| match why {
            ExecError::Refused(why) => StoreError::Refused(why),
            _ => StoreError::Helper(HelperFailure::Launch),
        })?;
        let payload = Payload::Package(Outgoing {
            file: &mut file,
            size: install.size,
        });
        match drive(process, client, payload, &answers, context)? {
            RunEnd::Installed(step) => Ok(step),
            RunEnd::Built(_) => Err(StoreError::Helper(HelperFailure::Protocol)),
        }
    }
}

/// Writes `out.size` bytes of `out.file` to the helper, in bounded chunks,
/// the action's cancel looked at before each. `None` once every byte is
/// written, or when the helper stopped reading (its refusal or its end
/// tells why); [`Event::PackageStopped`] when the cancel came or the file
/// gave fewer bytes than confirmed; [`Event::WriteFailed`] when the pipe
/// failed.
pub(super) fn stream(
    process: &mut HelperProcess,
    out: &mut Outgoing<'_>,
    context: &JobContext,
) -> Option<Event> {
    let mut chunk = vec![0u8; PACKAGE_CHUNK];
    let mut left = out.size;
    while left > 0 {
        if let Err(error) = context.check_cancel() {
            return Some(Event::PackageStopped(error));
        }
        let want = usize::try_from(left).map_or(chunk.len(), |left| left.min(chunk.len()));
        let read = match out.file.read(&mut chunk[..want]) {
            Ok(0) => {
                return Some(Event::PackageStopped(StoreError::Refused(
                    "the package is shorter than the file confirmed".into(),
                )))
            }
            Ok(read) => read,
            Err(why) if why.kind() == ErrorKind::Interrupted => continue,
            Err(_) => {
                return Some(Event::PackageStopped(StoreError::Refused(
                    "the package could not be read".into(),
                )))
            }
        };
        match process.write_bytes(&chunk[..read]) {
            Ok(Written::Sent) => left -= read as u64,
            Ok(Written::Gone) => return None,
            Err(_) => {
                process.close_stdin();
                return Some(Event::WriteFailed);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
