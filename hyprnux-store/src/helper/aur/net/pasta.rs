//! pasta's argv (`docs/privileged-helper.md` section 9.5, step 3): the one
//! link of a fetch or opt-in namespace to the host's network, as the host
//! account `hyprnux-aurnet`.
//!
//! pasta joins the user namespace that owns the network namespace
//! (`--userns`, which `hyprnux-aurnet` owns), then the network namespace
//! (`--netns`), and runs as `hyprnux-aurnet` (`--runas`): it holds its
//! capabilities in that user namespace only. Given a network namespace
//! that root's user namespace owns, pasta dropped to an account with no
//! capability there and could not join it.
//!
//! Built from fixed text and the namespace's holder paths (fixed text, the
//! [`BuildId`] and a node's digit) only. Two choices beyond the section's
//! text, each fixed here and in the report to security:
//!
//! - `--foreground`: pasta given `--netns` and no command forks into the
//!   background, and the helper would lose the pidfd it stops it with at
//!   the cut (B7). In the foreground it stays the child the helper
//!   started, its output relayed like a container's.
//! - `--no-map-gw`, the spelling the section names: newer `passt`
//!   releases also take `--map-host-loopback none`, which means the same.

use super::super::build::paths;
use super::super::build::step::BuildId;
use crate::helper::aur::account::NET_ACCOUNT;
use crate::helper::aur::protocol::NodeIndex;

/// Which namespace a pasta links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linked {
    Fetch,
    Optin(NodeIndex),
}

impl Linked {
    /// The namespace's holder file.
    pub fn holder(self, id: &BuildId) -> String {
        match self {
            Self::Fetch => paths::fetch_netns(id),
            Self::Optin(node) => paths::optin_netns(id, node),
        }
    }

    /// The holder file of the user namespace that owns the namespace.
    pub fn userns_holder(self, id: &BuildId) -> String {
        match self {
            Self::Fetch => paths::fetch_userns(id),
            Self::Optin(node) => paths::optin_userns(id, node),
        }
    }
}

/// pasta's arguments, made by [`argv`] only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastaArgv {
    args: Vec<String>,
}

impl PastaArgv {
    /// The arguments after the program ([`crate::process::Program::Pasta`]).
    pub fn args(&self) -> &[String] {
        &self.args
    }
}

/// The argv of the pasta that links `linked` of build `id`.
pub fn argv(id: &BuildId, linked: Linked) -> PastaArgv {
    let mut args: Vec<String> = vec![
        "--userns".into(),
        linked.userns_holder(id),
        "--netns".into(),
        linked.holder(id),
    ];
    args.extend(
        [
            "--runas",
            // The host account pasta drops to once it joined both
            // namespaces: the user namespace's owner.
            NET_ACCOUNT,
            "--config-net",
            "--no-map-gw",
            "-t",
            "none",
            "-u",
            "none",
            "-T",
            "none",
            "-U",
            "none",
            "--quiet",
            "--foreground",
        ]
        .map(String::from),
    );
    PastaArgv { args }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ident::TransactionId;

    #[test]
    fn the_pasta_argv_is_frozen() {
        let id = BuildId::new(
            "0123456789abcdef0123456789abcdef"
                .parse::<TransactionId>()
                .unwrap(),
        )
        .unwrap();
        // pasta joins the user namespace hyprnux-aurnet owns, then the
        // network namespace, and runs as hyprnux-aurnet.
        let tail = "--runas hyprnux-aurnet --config-net --no-map-gw -t none -u none -T none \
                    -U none --quiet --foreground";
        let run = format!("/run/hyprnux-store/{id}");
        assert_eq!(
            argv(&id, Linked::Fetch).args().join(" "),
            format!("--userns {run}/fetch.userns --netns {run}/fetch.netns {tail}")
        );
        assert_eq!(
            argv(&id, Linked::Optin(NodeIndex::new(5).unwrap()))
                .args()
                .join(" "),
            format!("--userns {run}/optin-5.userns --netns {run}/optin-5.netns {tail}")
        );
        // Never the checker's account.
        for linked in [Linked::Fetch, Linked::Optin(NodeIndex::new(5).unwrap())] {
            let args = argv(&id, linked);
            assert!(!args.args().iter().any(|arg| arg == "hyprnux-aurbuild"));
        }
        // No DNS forwarding, no port forwarding, no map of the host.
        for linked in [Linked::Fetch, Linked::Optin(NodeIndex::new(5).unwrap())] {
            let args = argv(&id, linked);
            assert!(!args.args().iter().any(|arg| arg.starts_with("--dns")));
            assert!(!args.args().iter().any(|arg| arg == "--map-gw"));
        }
    }
}
