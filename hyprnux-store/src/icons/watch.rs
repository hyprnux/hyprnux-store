//! The thread that follows the icon folders by inotify, never by a timer:
//! it waits on the watch and on a control socket together, without a
//! timeout.
//!
//! **A change clears the cache.** After a wake the loop drains the events,
//! lets the burst settle ([`COALESCE`]: installing a theme writes thousands
//! of files) and tells the host once. Clearing everything, not the entries
//! the event touched, is the choice: an event names a folder, not an icon,
//! and one new file can change the answer for any name (an icon found
//! where `Missing` was cached, a file of a theme earlier in the chain, an
//! edited `index.theme` reordering sizes). What it costs is one render for
//! each icon on screen, which the view asks for again at once; the rest
//! come back when scrolled to.
//!
//! **The folders follow the theme and the sizes.** The control socket
//! carries one byte, "look again": the host sends it when a new size is
//! first asked for or the theme changed. The loop then asks the host for
//! the folders it should follow now and rebuilds the watch only when they
//! differ. A folder armed is armed *first* and the folders asked for again
//! after: a theme installed between the host naming the folders and the
//! watch being armed raises no event, but it changes what the host names,
//! so the loop sees the lists differ, follows the new one and counts it as
//! a change. That rule can also fire at startup, when the first size is
//! asked for while the first watch is armed: the icons already drawn are
//! drawn once more, a cost accepted for never missing a theme. The events
//! the replaced watch still held count as well. An
//! icon installed in the instant a new size's folder is armed is seen with
//! the next change.
//!
//! **A watch that cannot be built keeps what works.** The first watch that
//! fails leaves the host not following (the cache keeps answering, only
//! as fresh as it is); a later "look again" tries once more. A rebuild that
//! fails keeps the old watch, which still wakes for the folders it had, and
//! leaves the host not following until a rebuild succeeds. A watch that
//! errors while draining ends the thread, with the host not following.
//! Hanging up the control socket ends the thread.

use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use hyprnux_appearance::file_watch::{TargetsWatch, COALESCE};
use rustix::event::{poll, PollFd, PollFlags};
use rustix::io::Errno;

/// What the loop needs from the service it follows the folders for.
pub trait Host: Send + Sync + 'static {
    /// The folders to follow now. Reads the theme chain: blocking, so it
    /// runs here and never on a caller's thread.
    fn folders(&self) -> Vec<PathBuf>;
    /// A change was seen: forget what was cached.
    fn invalidate(&self);
    /// Whether every folder icons are read from is followed.
    fn set_following(&self, following: bool);
    /// A watch was armed (a test waits for it).
    #[cfg(test)]
    fn armed(&self);
}

/// Builds the watch over a folder list.
pub type MakeWatch = fn(Vec<PathBuf>) -> io::Result<TargetsWatch>;

/// The real one: the shared inotify watch over folders (each followed down
/// until it exists).
pub fn real_watch(folders: Vec<PathBuf>) -> io::Result<TargetsWatch> {
    TargetsWatch::with_folders(Vec::new(), folders)
}

/// Starts the loop, which ends when `control`'s other end hangs up.
pub fn spawn(
    host: Arc<dyn Host>,
    make: MakeWatch,
    control: UnixStream,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("hyprnux-store-icon-watch".to_string())
        .spawn(move || run(host.as_ref(), make, &control))
}

struct Ready {
    control: bool,
    watch: bool,
}

/// Blocks until the control socket or the watch (when there is one) is
/// readable.
fn wait_ready(watch: Option<&TargetsWatch>, control: &UnixStream) -> io::Result<Ready> {
    loop {
        let mut fds = vec![PollFd::new(control, PollFlags::IN)];
        if let Some(watch) = watch {
            fds.push(PollFd::new(watch, PollFlags::IN));
        }
        match poll(&mut fds, None) {
            Ok(0) | Err(Errno::INTR) => continue,
            Ok(_) => {}
            Err(errno) => return Err(errno.into()),
        }
        return Ok(Ready {
            control: !fds[0].revents().is_empty(),
            watch: fds.get(1).is_some_and(|fd| !fd.revents().is_empty()),
        });
    }
}

enum Wake {
    LookAgain,
    Stop,
}

/// Reads what the control socket holds: bytes mean "look again", a hang up
/// means stop.
fn read_control(mut control: &UnixStream) -> Wake {
    let mut buffer = [0u8; 16];
    loop {
        match control.read(&mut buffer) {
            Ok(0) => return Wake::Stop,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Wake::LookAgain,
            Err(_) => return Wake::Stop,
        }
    }
}

/// How many times in a row [`follow`] follows a list that changed under its
/// feet before it stops there (a theme being installed folder by folder
/// settles in a pass or two; this only bounds a pathological churn). Past
/// it the watch stays on the last list read, and the next event or request
/// looks again; waking itself instead would spin on a churn that never ends.
const MAX_PASSES: usize = 8;

/// Follows the folders the host names now: builds a watch when there is
/// none or the folders changed, keeps the old one when that fails.
///
/// Returns `true` when something changed that no watch could have told:
/// the old watch held events when it was replaced, or the host names other
/// folders once the new watch is armed (what it named was read before the
/// arming, so a folder made in between raised nothing).
fn follow(
    host: &dyn Host,
    make: MakeWatch,
    watch: &mut Option<TargetsWatch>,
    current: &mut Vec<PathBuf>,
) -> bool {
    let mut missed = false;
    for pass in 0..MAX_PASSES {
        let folders = host.folders();
        if watch.is_some() && folders == *current {
            host.set_following(true);
            return missed;
        }
        // Naming other folders a pass after arming is the signal; the
        // first pass differing from the current ones is only the host
        // asking for a new size or theme.
        missed |= pass > 0;
        match make(folders.clone()) {
            Ok(armed) => {
                if let Some(old) = watch.as_mut() {
                    // Dropped with its events unread otherwise. A watch
                    // that fails to read lost some.
                    missed |= old.drain().unwrap_or(true);
                }
                *watch = Some(armed);
                *current = folders;
                host.set_following(true);
                #[cfg(test)]
                host.armed();
            }
            Err(error) => {
                host.set_following(false);
                eprintln!(
                    "hyprnux-store: can't follow the icon folders ({error}); \
                     icons shown stay as they are until the store restarts"
                );
                return missed;
            }
        }
    }
    missed
}

fn run(host: &dyn Host, make: MakeWatch, control: &UnixStream) {
    let mut watch = None;
    let mut current = Vec::new();
    if follow(host, make, &mut watch, &mut current) {
        host.invalidate();
    }
    loop {
        let ready = match wait_ready(watch.as_ref(), control) {
            Ok(ready) => ready,
            Err(error) => {
                eprintln!("hyprnux-store: the icon folders are no longer followed: {error}");
                host.set_following(false);
                return;
            }
        };
        let mut look_again = false;
        if ready.control {
            match read_control(control) {
                Wake::Stop => return,
                Wake::LookAgain => look_again = true,
            }
        }
        let mut changed = false;
        if let (true, Some(armed)) = (ready.watch, watch.as_mut()) {
            let drained = armed.drain().and_then(|changed| {
                if changed {
                    armed.settle(COALESCE)?;
                }
                Ok(changed)
            });
            match drained {
                Ok(any) => changed = any,
                Err(error) => {
                    eprintln!("hyprnux-store: the icon folders are no longer followed: {error}");
                    host.set_following(false);
                    return;
                }
            }
        }
        let missed = (changed || look_again) && follow(host, make, &mut watch, &mut current);
        if changed || missed {
            host.invalidate();
        }
    }
}
