//! [`NetPrims`] on the system: the helper's own namespaces, as root.
//!
//! - The helper's main thread never leaves the host's network namespace.
//!   Every step inside a build namespace runs on a thread of its own that
//!   joins it (`setns` changes the calling thread only) and
//!   ends with it: rtnetlink's socket and `nft`, a child of that thread,
//!   are then in that namespace.
//! - The holders are two empty root 0600 files the helper made with
//!   `O_EXCL`, `….userns` and `….netns`, on which it binds the user
//!   namespace and the network namespace the maker made as
//!   `hyprnux-aurnet` ([`userns::make`]). Their file system must then be
//!   `nsfs`, and the namespaces owned as [`userns::check`] says: the user
//!   namespace `hyprnux-aurnet`'s, a child of the helper's, the owner of
//!   the network namespace, which is not the host's. The namespace is known
//!   by its cookie, read on a socket a thread that joined it opens.
//! - pasta's link is waited for ([`NetPrims::wait`]) on an rtnetlink
//!   socket subscribed to the namespace's changes ([`EventSocket`]) and on
//!   pasta's pidfd, bounded by the caller's deadline; its liveness is one
//!   `poll` of that pidfd with no wait ([`RunningMutation::has_exited`]).
//! - pasta and `nft` start through `process` ([`Exec::start_pasta`],
//!   [`Exec::nft_load`], [`Exec::nft_list`]). pasta starts from the calling
//!   thread, the helper's main thread, never from a namespace's: it ends
//!   with the thread that started it. While it runs, the build's run
//!   folder holds its record, for the next build's sweep
//!   ([`sweep::record_pasta`]).
//! - The resolvers' file is written in the run folder by its descriptor
//!   ([`resolv::write`]).

use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::{statfs, OFlags};
use rustix::io::Errno;
use rustix::mount::{mount_bind, unmount, UnmountFlags};
use rustix::thread::{move_into_link_name_space, LinkNameSpaceType};

use super::{NetPrims, Wake};
use crate::helper::aur::account::BuildAccount;
use crate::helper::aur::build::{paths, sweep};
use crate::helper::aur::net::netlink::{Dump, EventSocket, HostDump, NetnsCookie, RouteSocket};
use crate::helper::aur::net::pasta::PastaArgv;
use crate::helper::aur::net::{resolv, userns};
use crate::process::{Exec, MutationEvent, RunAs, RunningMutation};

/// `nsfs`'s magic number (`linux/magic.h`).
const NSFS_MAGIC: rustix::fs::FsWord = 0x6e73_6673;

/// How long pasta gets after `SIGTERM`, and again after `SIGKILL`.
const PASTA_STOP_WAIT: Duration = Duration::from_secs(10);

/// The most bytes of pasta's output kept for the log of a failed wait.
const PASTA_SAID_MAX: usize = 512;

/// The system's namespaces, files under `base` (`/` but in a sandbox);
/// `run` is the build's run folder, where each running pasta's record is;
/// `net_account` is `hyprnux-aurnet`, as B2 checked it: the owner of each
/// namespace's user namespace.
pub struct SystemPrims<'a> {
    exec: &'a Exec,
    base: PathBuf,
    run: OwnedFd,
    net_account: BuildAccount,
}

impl<'a> SystemPrims<'a> {
    pub fn new(exec: &'a Exec, base: PathBuf, run: OwnedFd, net_account: BuildAccount) -> Self {
        Self {
            exec,
            base,
            run,
            net_account,
        }
    }

    fn file(&self, path: &str) -> PathBuf {
        self.base.join(path.trim_start_matches('/'))
    }

    /// The user namespace holder that goes with `holder`.
    fn userns_file(&self, holder: &str) -> Result<PathBuf, String> {
        paths::userns_of(holder)
            .map(|userns| self.file(&userns))
            .ok_or_else(|| format!("{holder} is not a namespace holder"))
    }

    /// Steps 1 and 4 of [`userns`] on the two bound holders.
    fn check_owned(&self, userns_file: &Path, netns_file: &Path) -> Result<(), String> {
        for file in [userns_file, netns_file] {
            if statfs(file).map_err(text)?.f_type != NSFS_MAGIC {
                return Err(format!("{} holds no namespace", file.display()));
            }
        }
        let open = |file: &Path| {
            rustix::fs::open(
                file,
                OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                rustix::fs::Mode::empty(),
            )
            .map_err(text)
        };
        let (user, net) = (open(userns_file)?, open(netns_file)?);
        let facts = userns::facts(user.as_fd(), net.as_fd()).map_err(text)?;
        let own = userns::own_userns().map_err(text)?;
        let host = userns::id_at(Path::new("/proc/thread-self/ns/net")).map_err(text)?;
        userns::check(&facts, self.net_account.uid, own, host).map_err(text)
    }
}

/// Removes a holder: unmounted (never lazily), then the file removed.
fn remove_file_holder(file: &Path) -> Result<(), String> {
    match unmount(file, UnmountFlags::NOFOLLOW) {
        // Not a mount point: the bind never happened.
        Ok(()) | Err(Errno::INVAL) | Err(Errno::NOENT) => {}
        Err(why) => return Err(format!("unmounting the holder: {why}")),
    }
    match std::fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(why) => Err(format!("removing the holder: {why}")),
    }
}

/// An empty root 0600 holder file, which must not exist.
fn new_holder_file(file: &Path) -> Result<(), String> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(file)
        .map(drop)
        .map_err(|why| format!("the holder file: {why}"))
}

/// What pasta said, cleaned and bounded, for the log.
fn keep_said(said: &mut String, bytes: &[u8]) {
    for c in String::from_utf8_lossy(bytes).chars() {
        if said.len() >= PASTA_SAID_MAX {
            return;
        }
        said.push(if c.is_control() { ' ' } else { c });
    }
}

fn text(why: impl std::fmt::Display) -> String {
    why.to_string()
}

/// Runs `work` on a thread joined to the namespace held at `holder`.
fn in_namespace<T: Send>(
    holder: &std::path::Path,
    work: impl FnOnce() -> Result<T, String> + Send,
) -> Result<T, String> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let fd = rustix::fs::open(
                    holder,
                    OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    rustix::fs::Mode::empty(),
                )
                .map_err(text)?;
                move_into_link_name_space(fd.as_fd(), Some(LinkNameSpaceType::Network))
                    .map_err(|why| format!("joining the namespace: {why}"))?;
                work()
            })
            .join()
            .unwrap_or_else(|_| Err("the namespace's thread panicked".into()))
    })
}

/// Waits for `running` to end, until `deadline`: whether it ended.
fn ended_by(running: &mut RunningMutation, deadline: Instant) -> Result<bool, String> {
    loop {
        match running.next(&[], Some(deadline)).map_err(text)? {
            MutationEvent::Finished { .. } => return Ok(true),
            MutationEvent::Deadline => return Ok(false),
            // pasta's output (`--quiet`: little) is read and dropped.
            MutationEvent::Output { .. } | MutationEvent::Ready(_) => {}
        }
    }
}

impl NetPrims for SystemPrims<'_> {
    type Pasta = RunningMutation;
    type Watch = EventSocket;

    fn host_networks(&mut self) -> Result<HostDump, String> {
        RouteSocket::open()
            .and_then(|mut socket| socket.host())
            .map_err(text)
    }

    fn make_holder(&mut self, holder: &str) -> Result<NetnsCookie, String> {
        let netns_file = self.file(holder);
        let userns_file = self.userns_file(holder)?;
        new_holder_file(&netns_file)?;
        if let Err(why) = new_holder_file(&userns_file) {
            let _ = std::fs::remove_file(&netns_file);
            return Err(why);
        }
        let account = RunAs {
            uid: self.net_account.uid,
            gid: self.net_account.gid,
        };
        let checked = userns::make(self.exec, account, |pid| {
            for (kind, file) in [("user", &userns_file), ("net", &netns_file)] {
                mount_bind(format!("/proc/{pid}/ns/{kind}"), file)
                    .map_err(|why| format!("binding the {kind} namespace: {why}"))?;
            }
            Ok(())
        })
        .and_then(|()| self.check_owned(&userns_file, &netns_file))
        .and_then(|()| {
            in_namespace(&netns_file, || {
                RouteSocket::open()
                    .and_then(|socket| socket.netns_cookie())
                    .map_err(|why| format!("the namespace's cookie: {why}"))
            })
        });
        if checked.is_err() {
            let _ = self.remove_holder(holder);
        }
        checked
    }

    fn load_rules(&mut self, holder: &str, ruleset: &str) -> Result<Vec<u8>, String> {
        let exec = self.exec;
        in_namespace(&self.file(holder), || {
            let mut socket = RouteSocket::open().map_err(text)?;
            let dump = socket.dump().map_err(text)?;
            let lo = dump
                .links
                .iter()
                .find(|link| link.name == "lo")
                .ok_or("no lo")?;
            socket.set_up(lo.index).map_err(text)?;
            let loaded = exec.nft_load(ruleset).map_err(text)?;
            if !loaded.status.is_success() {
                return Err(format!("nft -f - ended {:?}", loaded.status));
            }
            let listed = exec.nft_list().map_err(text)?;
            if !listed.status.is_success() {
                return Err(format!("nft list ended {:?}", listed.status));
            }
            Ok(listed.stdout)
        })
    }

    fn start_pasta(&mut self, argv: &PastaArgv) -> Result<RunningMutation, String> {
        let pasta = self.exec.start_pasta(argv).map_err(text)?;
        if let Err(why) = sweep::record_pasta(self.run.as_fd(), pasta.pid()) {
            let _ = self.stop_pasta(pasta);
            return Err(format!("recording pasta: {why}"));
        }
        Ok(pasta)
    }

    fn stop_pasta(&mut self, mut pasta: RunningMutation) -> Result<(), String> {
        let pid = pasta.pid();
        pasta.terminate().map_err(text)?;
        if !ended_by(&mut pasta, Instant::now() + PASTA_STOP_WAIT)? {
            pasta.kill().map_err(text)?;
            if !ended_by(&mut pasta, Instant::now() + PASTA_STOP_WAIT)? {
                return Err("pasta is still running".into());
            }
        }
        sweep::forget_pasta(self.run.as_fd(), pid);
        Ok(())
    }

    fn dump(&mut self, holder: &str) -> Result<Dump, String> {
        in_namespace(&self.file(holder), || {
            RouteSocket::open()
                .and_then(|mut socket| socket.dump())
                .map_err(text)
        })
    }

    fn watch(&mut self, holder: &str) -> Result<EventSocket, String> {
        in_namespace(&self.file(holder), || EventSocket::open().map_err(text))
    }

    fn wait(
        &mut self,
        pasta: &mut RunningMutation,
        watch: &mut EventSocket,
        deadline: Instant,
    ) -> Result<Wake, String> {
        let mut said = String::new();
        loop {
            match pasta.next(&[watch.as_fd()], Some(deadline)).map_err(text)? {
                MutationEvent::Ready(_) => {
                    watch.drain().map_err(text)?;
                    return Ok(Wake::Changed);
                }
                MutationEvent::Deadline => return Ok(Wake::Deadline),
                MutationEvent::Finished { status, .. } => {
                    return Ok(Wake::Ended(format!("{status:?}: {}", said.trim())))
                }
                MutationEvent::Output { bytes, .. } => keep_said(&mut said, &bytes),
            }
        }
    }

    fn alive(&mut self, pasta: &mut RunningMutation) -> Result<bool, String> {
        pasta.has_exited().map(|exited| !exited).map_err(text)
    }

    fn remove_holder(&mut self, holder: &str) -> Result<(), String> {
        remove_file_holder(&self.file(holder))?;
        remove_file_holder(&self.userns_file(holder)?)
    }

    fn holder_exists(&mut self, holder: &str) -> Result<bool, String> {
        for file in [self.file(holder), self.userns_file(holder)?] {
            match std::fs::symlink_metadata(file) {
                Ok(_) => return Ok(true),
                Err(why) if why.kind() == io::ErrorKind::NotFound => {}
                Err(why) => return Err(text(why)),
            }
        }
        Ok(false)
    }

    fn write_resolv(&mut self) -> Result<(), String> {
        resolv::write(self.run.as_fd())
    }
}
