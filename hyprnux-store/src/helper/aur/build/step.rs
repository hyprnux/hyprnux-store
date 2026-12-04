//! The build's steps and its id (`docs/privileged-helper.md` section 9.3):
//! what each container is, rendered as fixed text only.

use std::fmt;
use std::time::Duration;

use super::super::protocol::NodeIndex;
use crate::ident::TransactionId;

/// The hex digits of a build's id: the helper's own transaction ids
/// (`run_dir::new_id`, 16 random bytes). A shorter or longer one is never
/// a build's, so every name made from it has a known length (a machine
/// name is at most 64 bytes).
pub const BUILD_ID_LEN: usize = 32;

/// A transaction id of exactly [`BUILD_ID_LEN`] lowercase hex digits: the
/// only id a build's unit, machine, folder and namespace names carry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BuildId(TransactionId);

impl BuildId {
    /// `id`, when it has the length the helper's ids have.
    pub fn new(id: TransactionId) -> Option<Self> {
        (id.as_str().len() == BUILD_ID_LEN).then_some(Self(id))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn transaction(&self) -> &TransactionId {
        &self.0
    }
}

impl fmt::Display for BuildId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A container of the build. `Init` and `Prep` only ever see signed
/// packages ([`Kind::Signed`]); `Fetch`, `Evaluate` and `Build` handle
/// untrusted bytes or run recipe code, always in a user namespace
/// ([`Kind::Contained`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Step {
    Init,
    Prep(NodeIndex),
    Fetch(NodeIndex),
    Evaluate(NodeIndex),
    Build(NodeIndex),
}

/// The two kinds of container (MUST e).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// No user namespace, no network, no untrusted byte bound.
    Signed,
    /// `--private-users=pick`: container root is an unprivileged range.
    Contained,
}

impl Step {
    pub fn kind(self) -> Kind {
        match self {
            Self::Init | Self::Prep(_) => Kind::Signed,
            Self::Fetch(_) | Self::Evaluate(_) | Self::Build(_) => Kind::Contained,
        }
    }

    /// Whether recipe code runs in it (MUST h): the network rule applies.
    pub fn runs_recipe_code(self) -> bool {
        matches!(self, Self::Evaluate(_) | Self::Build(_))
    }

    /// The step's name in unit, machine and plan file names: `init`,
    /// `prep-0`, `fetch-0`, `evaluate-0`, `build-0`. Fixed words and one
    /// digit.
    pub fn name(self) -> String {
        match self {
            Self::Init => "init".to_string(),
            Self::Prep(n) => format!("prep-{}", n.get()),
            Self::Fetch(n) => format!("fetch-{}", n.get()),
            Self::Evaluate(n) => format!("evaluate-{}", n.get()),
            Self::Build(n) => format!("build-{}", n.get()),
        }
    }

    /// The name of the tree it runs on, below the build's trees folder:
    /// `Build(n)` reuses the tree `Prep(n)` made; `Init` runs on the base
    /// itself and has none.
    pub fn tree_name(self) -> Option<String> {
        match self {
            Self::Init => None,
            Self::Build(n) => Some(Self::Prep(n).name()),
            step => Some(step.name()),
        }
    }

    /// `RuntimeMaxSec` (section 9.3's limits).
    pub fn runtime_max(self) -> Duration {
        Duration::from_secs(match self {
            Self::Evaluate(_) => 120,
            Self::Init => 300,
            Self::Prep(_) | Self::Fetch(_) => 600,
            Self::Build(_) => 7200,
        })
    }

    /// Every step of a build of `nodes` nodes, for the tables of the
    /// tests.
    #[cfg(test)]
    pub fn all(nodes: usize) -> Vec<Step> {
        let mut steps = vec![Self::Init];
        for n in (0..nodes).filter_map(NodeIndex::new) {
            steps.extend([
                Self::Prep(n),
                Self::Fetch(n),
                Self::Evaluate(n),
                Self::Build(n),
            ]);
        }
        steps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(index: usize) -> NodeIndex {
        NodeIndex::new(index).unwrap()
    }

    #[test]
    fn a_build_id_is_the_helpers_length_only() {
        let id = |text: &str| text.parse::<TransactionId>().unwrap();
        assert!(BuildId::new(id(&"a".repeat(32))).is_some());
        for len in [16, 31, 33, 64] {
            assert!(BuildId::new(id(&"a".repeat(len))).is_none(), "{len}");
        }
    }

    #[test]
    fn the_steps_have_fixed_names_kinds_and_times() {
        let table = [
            (Step::Init, "init", Kind::Signed, None, 300),
            (
                Step::Prep(n(0)),
                "prep-0",
                Kind::Signed,
                Some("prep-0"),
                600,
            ),
            (
                Step::Fetch(n(3)),
                "fetch-3",
                Kind::Contained,
                Some("fetch-3"),
                600,
            ),
            (
                Step::Evaluate(n(7)),
                "evaluate-7",
                Kind::Contained,
                Some("evaluate-7"),
                120,
            ),
            (
                Step::Build(n(2)),
                "build-2",
                Kind::Contained,
                Some("prep-2"),
                7200,
            ),
        ];
        for (step, name, kind, tree, secs) in table {
            assert_eq!(step.name(), name);
            assert_eq!(step.kind(), kind);
            assert_eq!(step.tree_name().as_deref(), tree);
            assert_eq!(step.runtime_max(), Duration::from_secs(secs));
        }
        assert!(Step::Evaluate(n(0)).runs_recipe_code());
        assert!(Step::Build(n(0)).runs_recipe_code());
        assert!(!Step::Fetch(n(0)).runs_recipe_code());
        assert!(!Step::Prep(n(0)).runs_recipe_code());
        assert!(!Step::Init.runs_recipe_code());
    }

    #[test]
    fn every_step_name_is_short_fixed_ascii() {
        for step in Step::all(8) {
            let name = step.name();
            assert!(name.len() <= 10, "{name}");
            assert!(name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
        }
    }
}
