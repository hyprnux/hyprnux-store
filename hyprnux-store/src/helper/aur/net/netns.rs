//! The build's fetch and opt-in namespaces, and the cut
//! (`docs/privileged-helper.md` section 9.5, MUSTs b and h).
//!
//! [`Networks`] is the only maker of the network proofs ([`FetchNetns`],
//! [`NetworkCut`], [`OptinNetns`]): it hands one out only once its steps
//! passed, in this order.
//!
//! **Making a namespace** ([`Networks::make_fetch`],
//! [`Networks::make_optin`]):
//!
//! 1. the holders: two empty root 0600 files, a new user namespace that
//!    `hyprnux-aurnet` owns bound on the first and a new network namespace
//!    it owns on the second, their ownership checked
//!    ([`super::userns`]); its cookie must be none the build made before
//!    (an opt-in namespace is always new);
//! 2. the rules: `lo` up, the fixed table plus the host's networks
//!    loaded, then read back and compared ([`Ruleset::check_listing`]);
//! 3. the link: pasta, only once the table is there; then its link waited
//!    for, at most [`PASTA_READY_WAIT`]: up, addressed and routed
//!    ([`link_ready`]), each dump after a change of the namespace or
//!    pasta's end ([`NetPrims::wait`]), and pasta alive after it
//!    ([`NetPrims::alive`]). pasta gone or the time out refuses: no
//!    container ever joins a namespace pasta did not link;
//! 4. the resolvers: the run folder's `resolv.conf` written
//!    ([`NetPrims::write_resolv`]), or found as written; its path goes
//!    into the proof, the only one the argv binds.
//!
//! Any failure refuses (`network_setup`); what was made is undone at once.
//!
//! **The table read again** ([`Networks::refresh`]), before each
//! `Fetch(n)`: pasta still alive, the host's networks read again and, when
//! they changed, the
//! table replaced in one transaction and read back. An opt-in namespace is
//! made right before its `Build(n)`, so its table is read then.
//!
//! **The cut** ([`Networks::cut`]), after the last `Fetch` scope ended:
//! pasta stopped (`SIGTERM`, then `SIGKILL` after 10 s, and it must be
//! gone), the namespace's links, addresses and routes dumped and held to
//! `lo` alone ([`check_lo_only`]), the holder unmounted and removed. Any
//! failure refuses (`network_cut`). With no fetch namespace, the holder is
//! checked absent ([`Networks::never_made`]).
//!
//! The system calls are behind [`NetPrims`]: [`system::SystemPrims`] for
//! the helper, a recording fake for the tests.
//!
//! A namespace is known by its [`NetnsCookie`], never its nsfs inode: after
//! the cut nothing holds the fetch namespace, and its inode (the lowest free
//! number) goes to the next namespace made. A cookie is never given twice,
//! and needs no descriptor kept open to the end to stay unique.

use std::time::{Duration, Instant};

use super::netlink::{check_lo_only, link_ready, Dump, HostDump, NetnsCookie};
use super::pasta::{self, Linked, PastaArgv};
use super::resolv::ResolvConf;
use super::table::Ruleset;
use super::token::{FetchNetns, NetworkCut, OptinNetns};
use crate::helper::aur::build::paths;
use crate::helper::aur::build::step::BuildId;
use crate::helper::aur::protocol::{AurReason, NodeIndex};

pub mod system;

/// Why a namespace could not be made or cut. The text is for the helper's
/// log only; the app gets the reason word.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NetError {
    #[error("setting up a build namespace: {0}")]
    Setup(String),
    #[error("cutting the fetch namespace: {0}")]
    Cut(String),
}

impl NetError {
    /// The `build_check` reason the app gets.
    pub fn reason(&self) -> AurReason {
        match self {
            Self::Setup(_) => AurReason::NetworkSetup,
            Self::Cut(_) => AurReason::NetworkCut,
        }
    }
}

/// How long pasta's link gets to be up (step 3): pasta 2026_09_25 links
/// in some 20 ms.
pub const PASTA_READY_WAIT: Duration = Duration::from_secs(5);

/// What ended one [`NetPrims::wait`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wake {
    /// The namespace's links, addresses or routes changed.
    Changed,
    /// pasta ended: its status and what it said, for the log.
    Ended(String),
    /// The deadline passed.
    Deadline,
}

/// The system calls of the namespaces, each on a holder path made from
/// fixed text and the build's id only.
pub trait NetPrims {
    /// A running pasta.
    type Pasta;
    /// What wakes a wait on a namespace's changes.
    type Watch;

    /// The host's addresses and routes, read in the host's namespace.
    fn host_networks(&mut self) -> Result<HostDump, String>;
    /// Creates the holder file and its user namespace's (neither may
    /// exist), binds on them a new user namespace `hyprnux-aurnet` owns and
    /// a new network namespace it owns, and checks that ownership; the
    /// network namespace's cookie.
    fn make_holder(&mut self, holder: &str) -> Result<NetnsCookie, String>;
    /// In the namespace held at `holder`: `lo` up, `ruleset` loaded with
    /// `nft -f -`, then `nft -j list table inet hyprnux_aurbuild`'s output.
    fn load_rules(&mut self, holder: &str, ruleset: &str) -> Result<Vec<u8>, String>;
    fn start_pasta(&mut self, argv: &PastaArgv) -> Result<Self::Pasta, String>;
    /// `SIGTERM`, at most 10 s, then `SIGKILL` and as long again: an error
    /// when it is still there.
    fn stop_pasta(&mut self, pasta: Self::Pasta) -> Result<(), String>;
    /// The links, addresses and routes of the namespace held at `holder`.
    fn dump(&mut self, holder: &str) -> Result<Dump, String>;
    /// What wakes [`wait`](Self::wait) on each change of the links,
    /// addresses or routes of the namespace held at `holder`, opened
    /// before the dump it follows.
    fn watch(&mut self, holder: &str) -> Result<Self::Watch, String>;
    /// Waits for a change `watch` sees, `pasta`'s end, or `deadline`.
    fn wait(
        &mut self,
        pasta: &mut Self::Pasta,
        watch: &mut Self::Watch,
        deadline: Instant,
    ) -> Result<Wake, String>;
    /// Whether `pasta` is still running, read with no wait.
    fn alive(&mut self, pasta: &mut Self::Pasta) -> Result<bool, String>;
    /// Unmounts both holders (never lazily) and removes the files.
    fn remove_holder(&mut self, holder: &str) -> Result<(), String>;
    fn holder_exists(&mut self, holder: &str) -> Result<bool, String>;
    /// [`resolv::write`](super::resolv::write) in the build's run folder.
    fn write_resolv(&mut self) -> Result<(), String>;
}

/// A namespace the build made and has not removed yet.
struct Live<P> {
    linked: Linked,
    pasta: Option<P>,
    /// The table loaded and read back.
    ruleset: Option<Ruleset>,
}

/// The namespaces of one build.
pub struct Networks<P: NetPrims> {
    prims: P,
    id: BuildId,
    /// Every cookie the build's namespaces had, the fetch one first.
    made: Vec<NetnsCookie>,
    live: Vec<Live<P::Pasta>>,
}

impl<P: NetPrims> Networks<P> {
    pub fn new(prims: P, id: BuildId) -> Self {
        Self {
            prims,
            id,
            made: Vec::new(),
            live: Vec::new(),
        }
    }

    /// The fetch namespace, its table checked and pasta started (MUST b).
    pub fn make_fetch(&mut self) -> Result<FetchNetns, NetError> {
        if !self.made.is_empty() {
            return Err(NetError::Setup("a second fetch namespace".into()));
        }
        let (cookie, resolv) = self.make(Linked::Fetch)?;
        Ok(FetchNetns::checked(self.id.clone(), cookie, resolv))
    }

    /// Before each `Fetch(n)`: pasta still alive; the host's networks read
    /// again; when their table is not the loaded one, it replaces it
    /// ([`Ruleset::reload_text`]) and is read back. Any failure refuses
    /// (`network_setup`), and the transaction leaves the old table whole.
    pub fn refresh(&mut self, fetch: &FetchNetns) -> Result<(), NetError> {
        if fetch.id() != &self.id {
            return Err(NetError::Setup(
                "the fetch namespace of another build".into(),
            ));
        }
        self.check_alive(Linked::Fetch).map_err(NetError::Setup)?;
        let ruleset = self.host_table()?;
        let live = self
            .live
            .iter()
            .find(|live| live.linked == Linked::Fetch)
            .ok_or_else(|| NetError::Setup("no fetch namespace".into()))?;
        if live.ruleset.as_ref() == Some(&ruleset) {
            return Ok(());
        }
        let holder = Linked::Fetch.holder(&self.id);
        self.load(Linked::Fetch, &holder, ruleset, true)
    }

    /// The cut (B7, MUST h): pasta gone, `lo` alone, the holder removed.
    /// The fetch namespace's cookie goes into the proof.
    pub fn cut(&mut self, fetch: FetchNetns) -> Result<NetworkCut, NetError> {
        if fetch.id() != &self.id {
            return Err(NetError::Cut("the fetch namespace of another build".into()));
        }
        let holder = Linked::Fetch.holder(&self.id);
        self.unlink(Linked::Fetch).map_err(NetError::Cut)?;
        let dump = self.prims.dump(&holder).map_err(NetError::Cut)?;
        check_lo_only(&dump).map_err(|why| NetError::Cut(format!("{why:?}")))?;
        self.remove(Linked::Fetch).map_err(NetError::Cut)?;
        Ok(NetworkCut::after_cut(fetch))
    }

    /// No node fetched anything: no fetch namespace was made, and its
    /// holder file must not exist.
    pub fn never_made(&mut self) -> Result<NetworkCut, NetError> {
        if !self.made.is_empty() {
            return Err(NetError::Cut("a fetch namespace was made".into()));
        }
        let holder = Linked::Fetch.holder(&self.id);
        match self.prims.holder_exists(&holder) {
            Ok(false) => Ok(NetworkCut::never_made(self.id.clone())),
            Ok(true) => Err(NetError::Cut("the fetch holder exists".into())),
            Err(why) => Err(NetError::Cut(why)),
        }
    }

    /// A ticked node's own namespace, after the cut: its cookie unlike
    /// every namespace's the build made before.
    pub fn make_optin(
        &mut self,
        cut: &NetworkCut,
        node: NodeIndex,
    ) -> Result<OptinNetns, NetError> {
        if cut.id() != &self.id {
            return Err(NetError::Setup("the cut of another build".into()));
        }
        if self.live.iter().any(|live| live.linked == Linked::Fetch) {
            return Err(NetError::Setup("the fetch namespace is still there".into()));
        }
        let (cookie, resolv) = self.make(Linked::Optin(node))?;
        Ok(OptinNetns::checked(self.id.clone(), node, cookie, resolv))
    }

    /// Removes a ticked node's namespace once its `Build` scope ended.
    pub fn end_optin(&mut self, optin: OptinNetns) -> Result<(), NetError> {
        let linked = Linked::Optin(optin.node());
        self.unlink(linked).map_err(NetError::Setup)?;
        self.remove(linked).map_err(NetError::Setup)
    }

    /// B13: every pasta stopped, every holder removed, whatever failed
    /// before. What could not be undone is in the list (for the log).
    pub fn clean(&mut self) -> Vec<String> {
        let mut failed = Vec::new();
        let linked: Vec<Linked> = self.live.iter().map(|live| live.linked).collect();
        for linked in linked {
            if let Err(why) = self.unlink(linked) {
                failed.push(why);
            }
            if let Err(why) = self.remove(linked) {
                failed.push(why);
            }
        }
        failed
    }

    /// Steps 1 to 4 for `linked`; on a failure, what was made is undone.
    fn make(&mut self, linked: Linked) -> Result<(NetnsCookie, ResolvConf), NetError> {
        let holder = linked.holder(&self.id);
        let cookie = self.prims.make_holder(&holder).map_err(NetError::Setup)?;
        self.live.push(Live {
            linked,
            pasta: None,
            ruleset: None,
        });
        let fresh = !self.made.contains(&cookie);
        self.made.push(cookie);
        let made = if fresh {
            self.link(linked, &holder).and_then(|()| {
                self.prims
                    .write_resolv()
                    .map_err(|why| NetError::Setup(format!("the resolvers: {why}")))
            })
        } else {
            Err(NetError::Setup("a namespace the build had before".into()))
        };
        if let Err(why) = made {
            let _ = self.unlink(linked);
            let _ = self.remove(linked);
            return Err(why);
        }
        Ok((cookie, ResolvConf::written(paths::resolv_conf(&self.id))))
    }

    /// The table of the host's networks, read now.
    fn host_table(&mut self) -> Result<Ruleset, NetError> {
        let host = self.prims.host_networks().map_err(NetError::Setup)?;
        Ruleset::of_host(&host).map_err(|why| NetError::Setup(format!("the table: {why}")))
    }

    /// Loads `ruleset` in `linked`'s namespace (in place of the loaded one
    /// when `reload`), reads it back, and keeps it as `linked`'s.
    fn load(
        &mut self,
        linked: Linked,
        holder: &str,
        ruleset: Ruleset,
        reload: bool,
    ) -> Result<(), NetError> {
        let text = if reload {
            ruleset.reload_text()
        } else {
            ruleset.text()
        };
        let listing = self
            .prims
            .load_rules(holder, &text)
            .map_err(NetError::Setup)?;
        ruleset
            .check_listing(&listing)
            .map_err(|why| NetError::Setup(format!("the table read back: {why}")))?;
        if let Some(live) = self.live.iter_mut().find(|live| live.linked == linked) {
            live.ruleset = Some(ruleset);
        }
        Ok(())
    }

    /// Steps 2 and 3.
    fn link(&mut self, linked: Linked, holder: &str) -> Result<(), NetError> {
        let ruleset = self.host_table()?;
        self.load(linked, holder, ruleset, false)?;
        let pasta = self
            .prims
            .start_pasta(&pasta::argv(&self.id, linked))
            .map_err(NetError::Setup)?;
        match self.live.iter_mut().find(|live| live.linked == linked) {
            Some(live) => live.pasta = Some(pasta),
            None => {
                let _ = self.prims.stop_pasta(pasta);
                return Err(NetError::Setup("no such namespace".into()));
            }
        }
        self.ready(linked, holder).map_err(NetError::Setup)
    }

    /// Step 3's wait: pasta's link up ([`link_ready`]) within
    /// [`PASTA_READY_WAIT`], then pasta alive.
    fn ready(&mut self, linked: Linked, holder: &str) -> Result<(), String> {
        let deadline = Instant::now() + PASTA_READY_WAIT;
        let mut watch = self.prims.watch(holder)?;
        loop {
            if link_ready(&self.prims.dump(holder)?) {
                break;
            }
            let Some(pasta) = self
                .live
                .iter_mut()
                .find(|live| live.linked == linked)
                .and_then(|live| live.pasta.as_mut())
            else {
                return Err("no pasta".into());
            };
            match self.prims.wait(pasta, &mut watch, deadline)? {
                Wake::Changed => {}
                Wake::Ended(why) => return Err(format!("pasta ended before its link: {why}")),
                Wake::Deadline => {
                    return Err(format!(
                        "pasta's link not up within {} s",
                        PASTA_READY_WAIT.as_secs()
                    ))
                }
            }
        }
        self.check_alive(linked)
    }

    /// `linked`'s pasta still running.
    fn check_alive(&mut self, linked: Linked) -> Result<(), String> {
        let Some(pasta) = self
            .live
            .iter_mut()
            .find(|live| live.linked == linked)
            .and_then(|live| live.pasta.as_mut())
        else {
            return Err("no pasta".into());
        };
        if self.prims.alive(pasta)? {
            Ok(())
        } else {
            Err("pasta is gone".into())
        }
    }

    /// Stops `linked`'s pasta, if it has one.
    fn unlink(&mut self, linked: Linked) -> Result<(), String> {
        let Some(live) = self.live.iter_mut().find(|live| live.linked == linked) else {
            return Err("no such namespace".into());
        };
        match live.pasta.take() {
            Some(pasta) => self.prims.stop_pasta(pasta),
            None => Ok(()),
        }
    }

    /// Removes `linked`'s holder; it is forgotten only once removed.
    fn remove(&mut self, linked: Linked) -> Result<(), String> {
        let holder = linked.holder(&self.id);
        self.prims.remove_holder(&holder)?;
        self.live.retain(|live| live.linked != linked);
        Ok(())
    }

    #[cfg(test)]
    pub fn prims(&self) -> &P {
        &self.prims
    }
}

#[cfg(test)]
mod tests;
