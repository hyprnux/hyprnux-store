//! What the network steps prove, as values only they make
//! (`docs/privileged-helper.md` section 9.5, MUSTs b and h).
//!
//! - [`FetchNetns`]: the fetch namespace exists, its table was loaded and
//!   read back. Only [`super::netns`] makes one, after that check; the
//!   `Fetch` argv builder takes it, so a `Fetch` container has no form on
//!   the host network or another namespace (MUST b).
//! - [`NetworkCut`]: the cut succeeded (pasta gone, `lo` only, the holder
//!   removed), or no fetch namespace was ever made and its holder is
//!   absent. The `Evaluate` and `Build` builders take it, so no
//!   recipe-code argv can be made before the cut (MUST h).
//! - [`OptinNetns`]: a fresh namespace for one ticked node, its cookie
//!   unlike the fetch namespace's and every earlier one's.
//!
//! [`FetchNetns`] and [`OptinNetns`] carry the [`ResolvConf`] root wrote
//! for them: the only path their argv binds on `/etc/resolv.conf`.
//!
//! Each carries its namespace's [`NetnsCookie`], never its inode (which a
//! later namespace can get once this one is gone).

use super::netlink::NetnsCookie;
use super::resolv::ResolvConf;
use crate::helper::aur::build::step::BuildId;
use crate::helper::aur::protocol::NodeIndex;

/// The fetch namespace, set up and checked.
#[derive(Debug, PartialEq, Eq)]
pub struct FetchNetns {
    id: BuildId,
    cookie: NetnsCookie,
    resolv: ResolvConf,
}

/// The fetch namespace is gone, or never was.
#[derive(Debug, PartialEq, Eq)]
pub struct NetworkCut {
    id: BuildId,
    /// The fetch namespace's cookie, recorded at the cut: every later plan
    /// carries it, and the stage refuses to run in it.
    dead: Option<NetnsCookie>,
}

/// One ticked node's namespace, set up and checked.
#[derive(Debug, PartialEq, Eq)]
pub struct OptinNetns {
    id: BuildId,
    node: NodeIndex,
    cookie: NetnsCookie,
    resolv: ResolvConf,
}

impl FetchNetns {
    pub(in crate::helper::aur) fn checked(
        id: BuildId,
        cookie: NetnsCookie,
        resolv: ResolvConf,
    ) -> Self {
        Self { id, cookie, resolv }
    }

    pub fn id(&self) -> &BuildId {
        &self.id
    }

    pub fn cookie(&self) -> NetnsCookie {
        self.cookie
    }

    pub fn resolv(&self) -> &ResolvConf {
        &self.resolv
    }
}

impl NetworkCut {
    /// After a cut that passed: `dead` is the fetch namespace's cookie.
    pub(in crate::helper::aur) fn after_cut(fetch: FetchNetns) -> Self {
        Self {
            id: fetch.id,
            dead: Some(fetch.cookie),
        }
    }

    /// No node fetched anything, and the holder file was checked absent.
    pub(in crate::helper::aur) fn never_made(id: BuildId) -> Self {
        Self { id, dead: None }
    }

    pub fn id(&self) -> &BuildId {
        &self.id
    }

    pub fn dead_cookie(&self) -> Option<NetnsCookie> {
        self.dead
    }
}

impl OptinNetns {
    pub(in crate::helper::aur) fn checked(
        id: BuildId,
        node: NodeIndex,
        cookie: NetnsCookie,
        resolv: ResolvConf,
    ) -> Self {
        Self {
            id,
            node,
            cookie,
            resolv,
        }
    }

    pub fn id(&self) -> &BuildId {
        &self.id
    }

    pub fn node(&self) -> NodeIndex {
        self.node
    }

    pub fn cookie(&self) -> NetnsCookie {
        self.cookie
    }

    pub fn resolv(&self) -> &ResolvConf {
        &self.resolv
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ident::TransactionId;

    #[test]
    fn each_proof_keeps_what_it_was_made_from() {
        let id = BuildId::new(
            "0123456789abcdef0123456789abcdef"
                .parse::<TransactionId>()
                .unwrap(),
        )
        .unwrap();
        let node = NodeIndex::new(2).unwrap();
        let (seven, nine) = (NetnsCookie::of(7), NetnsCookie::of(9));
        let resolv = ResolvConf::written("/run/resolv.conf".into());
        let fetch = FetchNetns::checked(id.clone(), seven, resolv.clone());
        assert_eq!(
            (fetch.id(), fetch.cookie(), fetch.resolv()),
            (&id, seven, &resolv)
        );
        let cut = NetworkCut::after_cut(fetch);
        assert_eq!((cut.id(), cut.dead_cookie()), (&id, Some(seven)));
        assert_eq!(NetworkCut::never_made(id.clone()).dead_cookie(), None);
        let optin = OptinNetns::checked(id.clone(), node, nine, resolv.clone());
        assert_eq!(optin.resolv(), &resolv);
        assert_eq!(
            (optin.id(), optin.node(), optin.cookie()),
            (&id, node, nine)
        );
    }
}
