//! The thread that follows a name by inotify, never by a timer: the cache's
//! AppStream tree, and the editorial file. The update check (in the store,
//! or the timer's run in another process) swaps a new tree in as
//! `appstream/current` with one rename (`renameat2`: `RENAME_EXCHANGE`, or
//! `RENAME_NOREPLACE` the first time), which the folder's watch reports as
//! that name moved in. Nothing is read here: the host is told, and the
//! catalog builder reads the tree the way it always does
//! ([`AppStreamSource::pick`](super::source::AppStreamSource::pick)), with
//! the same checks.
//!
//! **Only the name `current` counts.** The watch is [`TargetsWatch`] on the
//! path of `current/`: it sits on the deepest folder that exists (neither
//! the cache folder nor `appstream/` need exist yet) and moves down as they
//! appear. A staging tree being written, `previous/` removed, or a file
//! inside the tree wakes nothing. A folder of the path appearing wakes the
//! host once: the builder then finds the tree it holds and builds nothing.
//!
//! **One wake per drain, no timer.** A swap is one rename, whose events are
//! all queued before the call returns: one drain reads them and the host
//! is told once. Wakes that come while the builder is busy give it one more
//! pass.
//!
//! The watch is armed before [`NameWatch::spawn`] returns, so a swap during
//! the builder's first read is not missed. A watch that cannot be built or
//! read leaves the tree read at each index publication, as without it.
//! Dropping the handle ends the thread.
//!
//! Settings' Advanced switch (`settings_level`) is followed the same way,
//! on its `preferences.json`, which Settings also saves by a rename.
//!
//! The editorial file (`catalog::editorial`) is followed the same way (the
//! file's own name for `current`), its label naming it in the logs: pacman
//! extracts it to `alpmtmp.*` in its folder and renames it over
//! `editorial.json`, which the folder's watch reports as that name moved in;
//! the temporary name wakes nothing.

use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread;

use hyprnux_appearance::file_watch::TargetsWatch;
use rustix::event::{poll, PollFd, PollFlags};
use rustix::io::Errno;

/// The running watch. Dropping it hangs up the stop socket, and the thread
/// ends.
#[derive(Debug)]
pub struct NameWatch {
    stop: UnixStream,
}

impl NameWatch {
    /// Arms the watch on `current` (the tree's path,
    /// [`AppStreamSource::tree_path`](super::source::AppStreamSource::tree_path),
    /// or the editorial file's), then starts the thread, which calls
    /// `changed` after each drain that saw the name change. `label` names
    /// what is followed in the logs (« the AppStream cache »).
    pub fn spawn(
        current: PathBuf,
        label: &'static str,
        changed: impl FnMut() + Send + 'static,
    ) -> io::Result<Self> {
        let watch = TargetsWatch::new(vec![current])?;
        let (stop, stopped) = UnixStream::pair()?;
        thread::Builder::new()
            .name("hyprnux-store-watch".to_string())
            .spawn(move || run(watch, label, &stopped, changed))?;
        Ok(Self { stop })
    }
}

impl Drop for NameWatch {
    fn drop(&mut self) {
        // The thread sees the other end hang up.
        let _ = self.stop.shutdown(std::net::Shutdown::Both);
    }
}

enum Ready {
    Changes,
    Stop,
}

/// Blocks until the watch has events or the stop socket hangs up.
fn wait_ready(watch: &TargetsWatch, stop: &UnixStream) -> io::Result<Ready> {
    loop {
        let mut fds = [
            PollFd::new(watch, PollFlags::IN),
            PollFd::new(stop, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(errno) => return Err(errno.into()),
        }
        if !fds[1].revents().is_empty() {
            return Ok(Ready::Stop);
        }
        if !fds[0].revents().is_empty() {
            return Ok(Ready::Changes);
        }
    }
}

fn run(mut watch: TargetsWatch, label: &str, stop: &UnixStream, mut changed: impl FnMut()) {
    loop {
        let drained = match wait_ready(&watch, stop) {
            Ok(Ready::Stop) => return,
            Ok(Ready::Changes) => watch.drain(),
            Err(why) => Err(why),
        };
        match drained {
            Ok(true) => changed(),
            Ok(false) => {}
            Err(why) => {
                eprintln!("hyprnux-store: {label} is no longer followed ({why})");
                return;
            }
        }
    }
}

#[cfg(all(test, feature = "net"))]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::backend::pacman::appstream_fetch::{current_path, current_tree, publish_tree};
    use crate::cache_dir::CacheDir;
    use crate::test_support::{catalog_root, Scratch};

    /// A failure guard: each wait ends at the wake it waits for.
    const GUARD: Duration = Duration::from_secs(20);

    /// The watch follows `current` from a cache folder that does not exist
    /// yet, wakes for each swap (the first rename and an exchange), and its
    /// thread ends with the handle. The host reads the tree through the
    /// loader, as the builder does.
    #[test]
    fn each_swap_of_the_tree_wakes_the_host_and_dropping_the_handle_ends_it() {
        let scratch = Scratch::new("appstream-tree-watch");
        let cache = CacheDir::Sandbox(scratch.path().join("cache"));
        let current = current_path(&cache).unwrap();
        assert!(!scratch.path().join("cache").exists());
        let (woke, wakes) = mpsc::channel();
        let read = cache.clone();
        let watch = NameWatch::spawn(current, "the AppStream cache", move || {
            let version = current_tree(&read).map(|tree| tree.manifest().version.clone());
            let _ = woke.send(version);
        })
        .unwrap();
        let wait_for = |version: &str| loop {
            let seen = wakes.recv_timeout(GUARD).expect("a wake for the swap");
            if seen.as_deref() == Some(version) {
                break;
            }
        };
        let xml = catalog_root().swcatalog_xml_dir();
        publish_tree(&cache, "20261001-1", &[&xml.join("extra.xml.gz")]);
        wait_for("20261001-1");
        publish_tree(
            &cache,
            "20261002-1",
            &[&xml.join("extra.xml.gz"), &xml.join("core.xml.gz")],
        );
        wait_for("20261002-1");

        drop(watch);
        // The thread ends and drops `changed`, and with it the sender.
        loop {
            match wakes.recv_timeout(GUARD) {
                Ok(_) => {}
                Err(why) => break assert_eq!(why, mpsc::RecvTimeoutError::Disconnected),
            }
        }
    }
}
