//! The AUR dependency plan of a build: which needs the repositories meet,
//! which other AUR recipes must be built first, and the rule that keeps the
//! graph small (section 9.6).
//!
//! From the requested recipe (node 0, depth 0), each need of a build
//! ([`Srcinfo::build_needs`]: `depends` of the base and of every package,
//! and `makedepends`) is, in this order:
//!
//! 1. met by a node already in the plan, by a package name or a `provides`
//!    at that node's version: an edge to that node. A recipe's own runtime
//!    need of one of its packages is no edge; a build need of itself is a
//!    cycle;
//! 2. met by the repositories (the caller's [`RepoDeps`]): a repository
//!    need;
//! 3. met by an AUR recipe the caller's [`AurRecipes`] finds: a new node,
//!    one level deeper.
//!
//! Anything else is an error. The plan is **fail-closed**: a node deeper
//! than [`MAX_AUR_DEPTH`] (the chain is named), a cycle (named), more than
//! [`MAX_PLAN_NODES`] nodes or [`MAX_REPO_NEEDS`] repository needs, or a
//! need nobody meets refuses the whole plan. It is never cut, never
//! extended. The depth is checked again on the finished graph, on every
//! path, so an edge between two nodes cannot make a chain longer than the
//! rule.

use crate::backend::pacman::vercmp::Depend;
use crate::i18n::keys::{self, Key};
use crate::ident::{AurBase, PackageName};

use super::srcinfo::{DepKind, Srcinfo};
use super::BUILD_ARCH;

/// Deepest AUR dependency: node 0 is depth 0, its AUR dependencies depth 1,
/// theirs depth 2.
pub const MAX_AUR_DEPTH: usize = 2;
/// Most recipes in one build, node 0 included.
pub const MAX_PLAN_NODES: usize = 8;
/// Most repository needs in one build (the deps plan's operand cap).
pub const MAX_REPO_NEEDS: usize = 256;

/// The repositories, as the caller resolves them.
pub trait RepoDeps {
    /// Whether a package of the enabled repositories (by name or provides)
    /// meets `dep`.
    fn satisfies(&self, dep: &Depend) -> bool;

    /// The package that stands for `dep` when it is installed: the one of
    /// that name when it accepts the version, else the first that provides
    /// the name. `None` when the repositories know no such package (a
    /// caller then names the need itself).
    fn provider(&self, dep: &Depend) -> Option<PackageName> {
        let _ = dep;
        None
    }
}

/// The AUR, as the caller knows it (the metadata index, then each
/// snapshot's `.SRCINFO`).
pub trait AurRecipes {
    /// The recipe whose packages meet `dep`, if there is one.
    fn find(&self, dep: &Depend) -> Option<&Srcinfo>;
}

/// One recipe of the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanNode {
    pub base: AurBase,
    pub version: String,
    /// The depth it was first reached at (the finished graph's longest
    /// path is checked against [`MAX_AUR_DEPTH`] too).
    pub depth: usize,
    /// Indexes of the nodes it needs built first.
    pub aur_deps: Vec<usize>,
    /// What the repositories provide for it.
    pub repo_deps: Vec<Depend>,
}

/// A plan that passed every rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepPlan {
    nodes: Vec<PlanNode>,
}

impl DepPlan {
    /// Node 0 is the requested recipe.
    pub fn nodes(&self) -> &[PlanNode] {
        &self.nodes
    }

    /// The order to build in: every node after the nodes it needs.
    pub fn build_order(&self) -> Vec<usize> {
        fn visit(plan: &DepPlan, node: usize, done: &mut Vec<usize>) {
            if done.contains(&node) {
                return;
            }
            for &dep in &plan.nodes[node].aur_deps {
                visit(plan, dep, done);
            }
            done.push(node);
        }
        let mut done = Vec::with_capacity(self.nodes.len());
        visit(self, 0, &mut done);
        done
    }
}

/// Why there is no plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// A chain of recipes deeper than [`MAX_AUR_DEPTH`], from node 0.
    TooDeep {
        chain: Vec<AurBase>,
    },
    /// Recipes that need each other; the chain starts and ends with the
    /// same base.
    Cycle {
        chain: Vec<AurBase>,
    },
    TooManyNodes,
    TooManyRepoNeeds,
    /// A need neither the repositories nor the AUR meet; `chain` leads from
    /// node 0 to the recipe that has it.
    Unresolved {
        dep: Depend,
        chain: Vec<AurBase>,
    },
}

impl PlanError {
    pub fn basic_key(&self) -> Key {
        match self {
            Self::TooDeep { .. } => keys::RECIPE_PLAN_TOO_DEEP_BASIC,
            Self::Cycle { .. } => keys::RECIPE_PLAN_CYCLE_BASIC,
            Self::TooManyNodes => keys::RECIPE_PLAN_TOO_MANY_BASIC,
            Self::TooManyRepoNeeds => keys::RECIPE_PLAN_TOO_MANY_NEEDS_BASIC,
            Self::Unresolved { .. } => keys::RECIPE_PLAN_UNRESOLVED_BASIC,
        }
    }

    pub fn detail_key(&self) -> Key {
        match self {
            Self::TooDeep { .. } => keys::RECIPE_PLAN_TOO_DEEP_DETAIL,
            Self::Cycle { .. } => keys::RECIPE_PLAN_CYCLE_DETAIL,
            Self::TooManyNodes => keys::RECIPE_PLAN_TOO_MANY_DETAIL,
            Self::TooManyRepoNeeds => keys::RECIPE_PLAN_TOO_MANY_NEEDS_DETAIL,
            Self::Unresolved { .. } => keys::RECIPE_PLAN_UNRESOLVED_DETAIL,
        }
    }

    pub fn detail_args(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::TooDeep { chain } | Self::Cycle { chain } => {
                vec![("chain", chain_text(chain))]
            }
            Self::TooManyNodes => vec![("max", MAX_PLAN_NODES.to_string())],
            Self::TooManyRepoNeeds => vec![("max", MAX_REPO_NEEDS.to_string())],
            Self::Unresolved { dep, chain } => {
                vec![("dep", dep.to_string()), ("chain", chain_text(chain))]
            }
        }
    }

    /// The exact reason in English, for logs and reports.
    pub fn technical(&self) -> String {
        match self {
            Self::TooDeep { chain } => format!(
                "AUR chain deeper than {MAX_AUR_DEPTH}: {}",
                chain_text(chain)
            ),
            Self::Cycle { chain } => format!("AUR cycle: {}", chain_text(chain)),
            Self::TooManyNodes => format!("more than {MAX_PLAN_NODES} AUR recipes"),
            Self::TooManyRepoNeeds => format!("more than {MAX_REPO_NEEDS} repository needs"),
            Self::Unresolved { dep, chain } => {
                format!("{dep} (needed by {}) is not found", chain_text(chain))
            }
        }
    }
}

fn chain_text(chain: &[AurBase]) -> String {
    chain
        .iter()
        .map(AurBase::as_str)
        .collect::<Vec<_>>()
        .join(" → ")
}

/// Builds and checks the plan of `root` (see the module docs).
pub fn plan(
    root: &Srcinfo,
    repo: &dyn RepoDeps,
    aur: &dyn AurRecipes,
) -> Result<DepPlan, PlanError> {
    let mut recipes: Vec<Srcinfo> = vec![root.clone()];
    let mut parents: Vec<Option<usize>> = vec![None];
    let mut nodes = vec![PlanNode {
        base: root.base.clone(),
        version: root.version.to_string(),
        depth: 0,
        aur_deps: Vec::new(),
        repo_deps: Vec::new(),
    }];
    let mut repo_needs = 0usize;
    let mut current = 0;
    while current < nodes.len() {
        let chain_to = |parents: &[Option<usize>], nodes: &[PlanNode], node: usize| {
            let mut chain = vec![nodes[node].base.clone()];
            let mut at = node;
            while let Some(parent) = parents[at] {
                chain.push(nodes[parent].base.clone());
                at = parent;
            }
            chain.reverse();
            chain
        };
        for (dep, kind) in recipes[current].build_needs(BUILD_ARCH) {
            if let Some(provider) = recipes
                .iter()
                .position(|recipe| recipe.meets(&dep, BUILD_ARCH))
            {
                if provider == current {
                    if kind == DepKind::Makedepends {
                        let base = nodes[current].base.clone();
                        return Err(PlanError::Cycle {
                            chain: vec![base.clone(), base],
                        });
                    }
                } else if !nodes[current].aur_deps.contains(&provider) {
                    nodes[current].aur_deps.push(provider);
                }
                continue;
            }
            if repo.satisfies(&dep) {
                repo_needs += 1;
                if repo_needs > MAX_REPO_NEEDS {
                    return Err(PlanError::TooManyRepoNeeds);
                }
                nodes[current].repo_deps.push(dep);
                continue;
            }
            let found = aur
                .find(&dep)
                .filter(|recipe| recipe.meets(&dep, BUILD_ARCH))
                .filter(|recipe| recipes.iter().all(|known| known.base != recipe.base));
            let Some(found) = found else {
                return Err(PlanError::Unresolved {
                    dep,
                    chain: chain_to(&parents, &nodes, current),
                });
            };
            let depth = nodes[current].depth + 1;
            if depth > MAX_AUR_DEPTH {
                let mut chain = chain_to(&parents, &nodes, current);
                chain.push(found.base.clone());
                return Err(PlanError::TooDeep { chain });
            }
            if nodes.len() == MAX_PLAN_NODES {
                return Err(PlanError::TooManyNodes);
            }
            let index = nodes.len();
            nodes.push(PlanNode {
                base: found.base.clone(),
                version: found.version.to_string(),
                depth,
                aur_deps: Vec::new(),
                repo_deps: Vec::new(),
            });
            recipes.push(found.clone());
            parents.push(Some(current));
            nodes[current].aur_deps.push(index);
        }
        current += 1;
    }
    let plan = DepPlan { nodes };
    check_paths(&plan, &mut vec![0])?;
    Ok(plan)
}

/// Every path from node 0: no node twice on a path (a cycle), no path
/// longer than [`MAX_AUR_DEPTH`] edges.
fn check_paths(plan: &DepPlan, path: &mut Vec<usize>) -> Result<(), PlanError> {
    let names = |indexes: &[usize]| -> Vec<AurBase> {
        indexes
            .iter()
            .map(|&index| plan.nodes[index].base.clone())
            .collect()
    };
    let last = *path.last().unwrap_or(&0);
    for &next in &plan.nodes[last].aur_deps {
        if let Some(start) = path.iter().position(|&seen| seen == next) {
            let mut chain = names(&path[start..]);
            chain.push(plan.nodes[next].base.clone());
            return Err(PlanError::Cycle { chain });
        }
        path.push(next);
        if path.len() - 1 > MAX_AUR_DEPTH {
            return Err(PlanError::TooDeep { chain: names(path) });
        }
        check_paths(plan, path)?;
        path.pop();
    }
    Ok(())
}
