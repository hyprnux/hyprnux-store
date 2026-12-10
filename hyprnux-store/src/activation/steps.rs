//! The three steps that turn an installed entry on, in this order, stopping
//! at the first error (any error is `activate-failed`):
//!
//! 1. the entry's key is written `true` in `<config home>/hyprnux/<file>`
//!    ([`write_key`]);
//! 2. the user's systemd reads its units again (`Reload`);
//! 3. the entry's unit is started (`StartUnit(unit, "replace")`, and the
//!    job's `JobRemoved` must say `done`).
//!
//! No process, no `systemctl`, no shell: the two systemd steps are calls on
//! the session bus behind the [`Systemd`] seam ([`UserManager`] is the real
//! side; the tests hand a fake that records the calls, and a private bus
//! with a fake manager for the real side's own code).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use futures_channel::oneshot;
use futures_lite::{stream, StreamExt};
use serde_json::{Map, Value};
use zbus::message::Type as MessageType;
use zbus::zvariant::OwnedObjectPath;
use zbus::{MatchRule, MessageStream};

use super::entries::{Entry, UnitName};
use crate::bus::Bus;

/// The biggest settings file read: a file that is bigger is not rewritten.
pub const FILE_BYTES_MAX: u64 = 1024 * 1024;

/// Why the key was not written. Nothing of the file's content is kept in a
/// message.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("no usable configuration folder")]
    NoConfigHome,
    #[error("cannot {what} {}: {source}", path.display())]
    Io {
        what: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    #[error("{} is not a regular file", .0.display())]
    NotRegular(PathBuf),
    #[error("{} is larger than {FILE_BYTES_MAX} bytes", .0.display())]
    TooLarge(PathBuf),
    #[error("{} is not a JSON object", .0.display())]
    NotAnObject(PathBuf),
    #[error("{} is pinned at another version: left as it is", .0.display())]
    OtherVersion(PathBuf),
    #[error("{} holds a value where the key's path needs an object", .0.display())]
    PathBlocked(PathBuf),
}

fn io_error<'a>(what: &'static str, path: &'a Path) -> impl FnOnce(io::Error) -> KeyError + 'a {
    move |source| KeyError::Io {
        what,
        path: path.to_path_buf(),
        source,
    }
}

/// Counts the temporary files of this process.
static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// `entry.key` set to `true` in `<config_home>/hyprnux/<entry.file>`.
///
/// - A missing file is made; a missing `version` (or `null`) is set to the
///   entry's; a `version` that is another number leaves the file untouched
///   and is an error.
/// - Anything that is not a JSON object, blank included, is refused: it is
///   the person's and never guessed at.
/// - The key is a dot path: each segment but the last is an object, made
///   when missing, refused when it is a value. Every other key is kept (the
///   keys come out sorted: the parser keeps no order).
/// - Written atomically: a temporary file in the same folder (created
///   exclusively, the target's mode, or `0666 & ~umask` for a new one),
///   flushed, renamed over the target, and the folder flushed. A final
///   symbolic link is followed (dotfile managers), so the link stays.
/// - The key already `true`: the file is written again all the same, and
///   the next steps still run.
pub fn write_key(config_home: Option<&Path>, entry: &Entry) -> Result<(), KeyError> {
    let home = config_home
        .filter(|home| home.is_absolute())
        .ok_or(KeyError::NoConfigHome)?;
    let folder = home.join("hyprnux");
    let named = folder.join(entry.file.as_str());
    let parent = named.parent().ok_or(KeyError::NoConfigHome)?;
    fs::DirBuilder::new()
        .recursive(true)
        .create(parent)
        .map_err(io_error("create", parent))?;
    let target = resolve(&named)?;
    let existing = read_existing(&target)?;
    let mut object = match &existing {
        Some((value, _)) => match value {
            Value::Object(object) => object.clone(),
            _ => return Err(KeyError::NotAnObject(target)),
        },
        None => Map::new(),
    };
    match object.get("version") {
        None | Some(Value::Null) => {
            object.insert("version".to_string(), Value::from(entry.version.get()));
        }
        Some(version) if version.as_u64() == Some(u64::from(entry.version.get())) => {}
        Some(_) => return Err(KeyError::OtherVersion(target)),
    }
    set_path(&mut object, entry.key.as_str(), &target)?;
    let mut bytes =
        serde_json::to_vec_pretty(&Value::Object(object)).expect("a JSON value always serializes");
    bytes.push(b'\n');
    replace(&target, &bytes, existing.map(|(_, mode)| mode))
}

/// The file to write: `named`, or where it links (a link that points
/// nowhere is an error: it is not made).
fn resolve(named: &Path) -> Result<PathBuf, KeyError> {
    match fs::symlink_metadata(named) {
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::canonicalize(named).map_err(io_error("follow", named))
        }
        Ok(_) => Ok(named.to_path_buf()),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(named.to_path_buf()),
        Err(why) => Err(io_error("inspect", named)(why)),
    }
}

/// The JSON in `target` and its mode, `None` when it is not there.
fn read_existing(target: &Path) -> Result<Option<(Value, u32)>, KeyError> {
    let file = match File::open(target) {
        Ok(file) => file,
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(why) => return Err(io_error("open", target)(why)),
    };
    let meta = file.metadata().map_err(io_error("inspect", target))?;
    if !meta.is_file() {
        return Err(KeyError::NotRegular(target.to_path_buf()));
    }
    if meta.len() > FILE_BYTES_MAX {
        return Err(KeyError::TooLarge(target.to_path_buf()));
    }
    let mut bytes = Vec::new();
    file.take(FILE_BYTES_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error("read", target))?;
    if bytes.len() as u64 > FILE_BYTES_MAX {
        return Err(KeyError::TooLarge(target.to_path_buf()));
    }
    let value = serde_json::from_slice::<Value>(&bytes)
        .map_err(|_| KeyError::NotAnObject(target.to_path_buf()))?;
    Ok(Some((value, meta.permissions().mode() & 0o7777)))
}

/// `path` (`a.b.c`) set to `true` in `object`, the objects on the way made.
fn set_path(object: &mut Map<String, Value>, path: &str, target: &Path) -> Result<(), KeyError> {
    let mut here = object;
    let mut segments = path.split('.').peekable();
    while let Some(segment) = segments.next() {
        if segments.peek().is_none() {
            here.insert(segment.to_string(), Value::Bool(true));
            return Ok(());
        }
        let next = here
            .entry(segment.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        here = match next {
            Value::Object(inner) => inner,
            _ => return Err(KeyError::PathBlocked(target.to_path_buf())),
        };
    }
    Ok(())
}

/// `bytes` written to `target` through a temporary file beside it.
fn replace(target: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), KeyError> {
    let parent = target.parent().ok_or(KeyError::NoConfigHome)?;
    let name = target
        .file_name()
        .ok_or(KeyError::NoConfigHome)?
        .to_string_lossy();
    let temp = parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| -> Result<(), KeyError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o666)
            .open(&temp)
            .map_err(io_error("create", &temp))?;
        if let Some(mode) = mode {
            file.set_permissions(fs::Permissions::from_mode(mode))
                .map_err(io_error("set the mode of", &temp))?;
        }
        file.write_all(bytes).map_err(io_error("write", &temp))?;
        file.sync_all().map_err(io_error("flush", &temp))?;
        fs::rename(&temp, target).map_err(io_error("replace", target))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
        return written;
    }
    // Made durable: a failure here leaves the new file in place.
    if let Ok(folder) = File::open(parent) {
        let _ = folder.sync_all();
    }
    Ok(())
}

/// Why a systemd step failed: a word, never the bus's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SystemdError {
    #[error("no session bus")]
    NoBus,
    #[error("{0} was refused")]
    Call(&'static str),
    #[error("the unit's job ended with {0}")]
    Job(&'static str),
    #[error("the unit's job did not end in time")]
    Timeout,
    #[error("the bus went away")]
    Lost,
}

/// The user's systemd manager, for the two steps that need it.
pub trait Systemd {
    /// `Manager.Reload`.
    fn reload(&self) -> Result<(), SystemdError>;
    /// `Manager.StartUnit(unit, "replace")`, and the job's end.
    fn start(&self, unit: &UnitName) -> Result<(), SystemdError>;
}

const SERVICE: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
/// The bound of each method call.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the job of the unit may take to end.
pub const JOB_TIMEOUT: Duration = Duration::from_secs(30);
/// Signals queued at most before the bus drops the oldest.
const QUEUE: usize = 64;

/// The real manager, over the session bus.
pub struct UserManager {
    pub bus: Bus,
    pub job_timeout: Duration,
}

impl UserManager {
    pub fn new(bus: Bus) -> Self {
        Self {
            bus,
            job_timeout: JOB_TIMEOUT,
        }
    }

    async fn connect(&self) -> Result<zbus::Connection, SystemdError> {
        match self.bus.connect_bounded(CALL_TIMEOUT).await {
            None | Some(Err(_)) => Err(SystemdError::NoBus),
            Some(Ok(conn)) => Ok(conn),
        }
    }
}

impl Systemd for UserManager {
    fn reload(&self) -> Result<(), SystemdError> {
        futures_lite::future::block_on(async {
            let conn = self.connect().await?;
            conn.call_method(Some(SERVICE), PATH, Some(MANAGER), "Reload", &())
                .await
                .map(drop)
                .map_err(|_| SystemdError::Call("Reload"))
        })
    }

    fn start(&self, unit: &UnitName) -> Result<(), SystemdError> {
        let (conn, signals, job) = futures_lite::future::block_on(async {
            let conn = self.connect().await?;
            // So that the manager sends the job's end to this connection.
            conn.call_method(Some(SERVICE), PATH, Some(MANAGER), "Subscribe", &())
                .await
                .map_err(|_| SystemdError::Call("Subscribe"))?;
            // Before the call: the end of a quick job is never missed.
            let rule = MatchRule::builder()
                .msg_type(MessageType::Signal)
                .sender(SERVICE)
                .and_then(|rule| rule.path(PATH))
                .and_then(|rule| rule.interface(MANAGER))
                .and_then(|rule| rule.member("JobRemoved"))
                .map(|rule| rule.build())
                .map_err(|_| SystemdError::Call("JobRemoved"))?;
            let signals = MessageStream::for_match_rule(rule, &conn, Some(QUEUE))
                .await
                .map_err(|_| SystemdError::Call("JobRemoved"))?;
            let reply = conn
                .call_method(
                    Some(SERVICE),
                    PATH,
                    Some(MANAGER),
                    "StartUnit",
                    &(unit.as_str(), "replace"),
                )
                .await
                .map_err(|_| SystemdError::Call("StartUnit"))?;
            let job: OwnedObjectPath = reply
                .body()
                .deserialize()
                .map_err(|_| SystemdError::Call("StartUnit"))?;
            Ok::<_, SystemdError>((conn, signals, job))
        })?;
        let (stop, stopped) = oneshot::channel::<()>();
        let (sender, heard) = mpsc::sync_channel(1);
        let listener = std::thread::Builder::new()
            .name("hyprnux-store-job".into())
            .spawn(move || {
                let end = futures_lite::future::block_on(wait_for_job(signals, job, stopped));
                let _ = sender.send(end);
            })
            .map_err(|_| SystemdError::Lost)?;
        let end = heard.recv_timeout(self.job_timeout);
        // Ends the listener if it still waits.
        drop(stop);
        let _ = listener.join();
        drop(conn);
        match end {
            Ok(end) => end,
            Err(RecvTimeoutError::Timeout) => Err(SystemdError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(SystemdError::Lost),
        }
    }
}

/// Reads the signals until the end of `job`, or until `stopped` fires.
async fn wait_for_job(
    signals: MessageStream,
    job: OwnedObjectPath,
    stopped: oneshot::Receiver<()>,
) -> Result<(), SystemdError> {
    let stop = stream::once_future(stopped).map(|_| None);
    let mut inputs = stop.or(signals.map(Some));
    while let Some(input) = inputs.next().await {
        let Some(message) = input else {
            return Err(SystemdError::Timeout);
        };
        let Ok(message) = message else {
            continue;
        };
        if let Some(result) = job_result(&message, &job) {
            return result;
        }
    }
    Err(SystemdError::Lost)
}

/// What `message` says of `job`: `None` for any other signal or job.
fn job_result(message: &zbus::Message, job: &OwnedObjectPath) -> Option<Result<(), SystemdError>> {
    let header = message.header();
    // The sender is the bus's business: the match rule names the manager,
    // and the header holds its unique name, not the well-known one.
    let ours = header.path().map(|path| path.as_str()) == Some(PATH)
        && header.interface().map(|interface| interface.as_str()) == Some(MANAGER)
        && header.member().map(|member| member.as_str()) == Some("JobRemoved");
    if !ours {
        return None;
    }
    let (_, removed, _, result) = message
        .body()
        .deserialize::<(u32, OwnedObjectPath, String, String)>()
        .ok()?;
    if &removed != job {
        return None;
    }
    Some(match result.as_str() {
        "done" => Ok(()),
        "canceled" => Err(SystemdError::Job("canceled")),
        "timeout" => Err(SystemdError::Job("timeout")),
        "failed" => Err(SystemdError::Job("failed")),
        "dependency" => Err(SystemdError::Job("dependency")),
        "skipped" => Err(SystemdError::Job("skipped")),
        _ => Err(SystemdError::Job("an unknown result")),
    })
}

/// Which step failed, and why.
#[derive(Debug, thiserror::Error)]
pub enum StepError {
    #[error("the key was not written: {0}")]
    Key(#[from] KeyError),
    #[error("the user's systemd did not reload: {0}")]
    Reload(SystemdError),
    #[error("the unit did not start: {0}")]
    Start(SystemdError),
}

/// The three steps, stopping at the first error.
pub fn activate(
    entry: &Entry,
    config_home: Option<&Path>,
    systemd: &dyn Systemd,
) -> Result<(), StepError> {
    write_key(config_home, entry)?;
    systemd.reload().map_err(StepError::Reload)?;
    systemd.start(&entry.unit).map_err(StepError::Start)
}

#[cfg(test)]
pub(crate) mod fake {
    //! A systemd that records its calls and fails where it is told to.

    use std::sync::{Mutex, PoisonError};

    use super::{Systemd, SystemdError};
    use crate::activation::entries::UnitName;

    #[derive(Default)]
    pub struct FakeSystemd {
        pub calls: Mutex<Vec<String>>,
        pub reload_fails: bool,
        pub start_fails: bool,
    }

    impl FakeSystemd {
        pub fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn record(&self, call: String) {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(call);
        }
    }

    impl Systemd for FakeSystemd {
        fn reload(&self) -> Result<(), SystemdError> {
            self.record("Reload".to_string());
            if self.reload_fails {
                Err(SystemdError::Call("Reload"))
            } else {
                Ok(())
            }
        }

        fn start(&self, unit: &UnitName) -> Result<(), SystemdError> {
            self.record(format!("StartUnit {} replace", unit.as_str()));
            if self.start_fails {
                Err(SystemdError::Job("failed"))
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests;
