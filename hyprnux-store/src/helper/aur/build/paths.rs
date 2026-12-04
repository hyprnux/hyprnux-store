//! The build's paths on the system (`docs/privileged-helper.md` sections
//! 9.2 to 9.5): fixed text, the build id and a step's name only. A node
//! and a source are named by index, never by a recipe's text.

use super::step::{BuildId, Step};
use crate::helper::aur::net::resolv::RESOLV_NAME;
use crate::helper::aur::protocol::NodeIndex;

/// The stage program, bound read-only at [`STAGE_IN_CONTAINER`].
pub const STAGE_PROGRAM: &str = "/usr/lib/hyprnux-store/hyprnux-store-aurbuild-stage";
/// Where every container finds the stage program, and runs it.
pub const STAGE_IN_CONTAINER: &str = "/hyprnux/stage";
/// Where every container finds its plan.
pub const PLAN_IN_CONTAINER: &str = "/hyprnux/plan.json";
/// The reviewed recipe, in `Evaluate` and `Build`.
pub const RECIPE_IN_CONTAINER: &str = "/hyprnux/recipe";
/// The node's checked sources, in `Build`.
pub const SRC_IN_CONTAINER: &str = "/hyprnux/src";
/// The node's AUR dependencies' packages, in a `Build` that has some.
pub const AURDEPS_IN_CONTAINER: &str = "/hyprnux/aurdeps";
/// What a container hands back, made by container root.
pub const EXPORT_IN_CONTAINER: &str = "/hyprnux/export";
/// The export below a tree's root, as root opens it.
pub const EXPORT_IN_TREE: &str = "hyprnux/export";

/// The base tree, only ever written by `Signed` steps and base stages.
pub const BASE_TREE: &str = "/var/lib/hyprnux-store/aurbuild/base";
/// The folder of the base, its stamp, the lock and the trees.
pub const AURBUILD_DIR: &str = "/var/lib/hyprnux-store/aurbuild";
/// The machine-wide build lock, below [`AURBUILD_DIR`].
pub const LOCK_NAME: &str = ".lock";
/// The trees of every build, below [`AURBUILD_DIR`].
pub const TREES_NAME: &str = "trees";
/// The work folders (recipes, sources, bundles).
pub const WORK_DIR: &str = "/var/cache/hyprnux-store/build";
/// The output folders.
pub const BUILT_DIR: &str = "/var/cache/hyprnux-store/built";
/// The run folders (section 5.2).
pub const RUN_DIR: &str = "/run/hyprnux-store";

/// `/run/hyprnux-store/<id>`.
pub fn run(id: &BuildId) -> String {
    format!("{RUN_DIR}/{id}")
}

/// `/run/hyprnux-store/<id>/stage/<step>.json`.
pub fn stage_plan(id: &BuildId, step: Step) -> String {
    format!("{}/stage/{}.json", run(id), step.name())
}

/// `/run/hyprnux-store/<id>/fetch.netns`.
pub fn fetch_netns(id: &BuildId) -> String {
    format!("{}/fetch.netns", run(id))
}

/// `/run/hyprnux-store/<id>/optin-<n>.netns`.
pub fn optin_netns(id: &BuildId, node: NodeIndex) -> String {
    format!("{}/optin-{}.netns", run(id), node.get())
}

/// `/run/hyprnux-store/<id>/fetch.userns`: the user namespace that owns
/// the fetch namespace.
pub fn fetch_userns(id: &BuildId) -> String {
    format!("{}/fetch.userns", run(id))
}

/// `/run/hyprnux-store/<id>/optin-<n>.userns`.
pub fn optin_userns(id: &BuildId, node: NodeIndex) -> String {
    format!("{}/optin-{}.userns", run(id), node.get())
}

/// The user namespace holder that goes with the network namespace holder
/// `netns` (`….netns`): `….userns`, in the same folder. `None` for any
/// other path.
pub fn userns_of(netns: &str) -> Option<String> {
    netns
        .strip_suffix(".netns")
        .filter(|stem| !stem.is_empty() && !stem.ends_with('/'))
        .map(|stem| format!("{stem}.userns"))
}

/// `/run/hyprnux-store/<id>/resolv.conf`.
pub fn resolv_conf(id: &BuildId) -> String {
    format!("{}/{RESOLV_NAME}", run(id))
}

/// `/run/hyprnux-store/<id>/cache`: the signed packages `Prep` installs.
pub fn run_cache(id: &BuildId) -> String {
    format!("{}/cache", run(id))
}

/// `/var/cache/hyprnux-store/build/<id>`.
pub fn work(id: &BuildId) -> String {
    format!("{WORK_DIR}/{id}")
}

/// `/var/cache/hyprnux-store/build/<id>/recipe/<n>`.
pub fn recipe(id: &BuildId, node: NodeIndex) -> String {
    format!("{}/recipe/{}", work(id), node.get())
}

/// `/var/cache/hyprnux-store/build/<id>/src/<n>`.
pub fn src(id: &BuildId, node: NodeIndex) -> String {
    format!("{}/src/{}", work(id), node.get())
}

/// `/var/cache/hyprnux-store/built/<id>`.
pub fn built(id: &BuildId) -> String {
    format!("{BUILT_DIR}/{id}")
}

/// `/var/lib/hyprnux-store/aurbuild/trees/<id>`.
pub fn trees(id: &BuildId) -> String {
    format!("{AURBUILD_DIR}/{TREES_NAME}/{id}")
}

/// The tree `step` runs on: the base for `Init`, else its own below
/// [`trees`].
pub fn tree(id: &BuildId, step: Step) -> String {
    match step.tree_name() {
        Some(name) => format!("{}/{name}", trees(id)),
        None => BASE_TREE.to_string(),
    }
}

/// `hyprnux-store-build-<id>-<step>.scope`'s name as `systemd-run` takes
/// it.
pub fn unit(id: &BuildId, step: Step) -> String {
    format!("hyprnux-store-build-{id}-{}", step.name())
}

/// The scope's full unit name, as `systemctl` takes it.
pub fn scope(id: &BuildId, step: Step) -> String {
    format!("{}.scope", unit(id, step))
}

/// `hyprnux-aurbuild-<id>-<step>`: at most 60 bytes (machine names stop
/// at 64).
pub fn machine(id: &BuildId, step: Step) -> String {
    format!("hyprnux-aurbuild-{id}-{}", step.name())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ident::TransactionId;

    fn id() -> BuildId {
        BuildId::new(
            "0123456789abcdef0123456789abcdef"
                .parse::<TransactionId>()
                .unwrap(),
        )
        .unwrap()
    }

    fn n(index: usize) -> NodeIndex {
        NodeIndex::new(index).unwrap()
    }

    #[test]
    fn root_reads_the_export_where_the_stage_writes_it() {
        assert_eq!(EXPORT_IN_CONTAINER.strip_prefix('/'), Some(EXPORT_IN_TREE));
    }

    #[test]
    fn the_paths_are_fixed_text_the_id_and_indexes() {
        let id = id();
        let i = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            stage_plan(&id, Step::Evaluate(n(1))),
            format!("/run/hyprnux-store/{i}/stage/evaluate-1.json")
        );
        assert_eq!(
            fetch_netns(&id),
            format!("/run/hyprnux-store/{i}/fetch.netns")
        );
        assert_eq!(
            optin_netns(&id, n(4)),
            format!("/run/hyprnux-store/{i}/optin-4.netns")
        );
        assert_eq!(
            fetch_userns(&id),
            format!("/run/hyprnux-store/{i}/fetch.userns")
        );
        assert_eq!(
            optin_userns(&id, n(4)),
            format!("/run/hyprnux-store/{i}/optin-4.userns")
        );
        assert_eq!(userns_of(&fetch_netns(&id)), Some(fetch_userns(&id)));
        assert_eq!(
            userns_of(&optin_netns(&id, n(4))),
            Some(optin_userns(&id, n(4)))
        );
        assert_eq!(userns_of(&fetch_userns(&id)), None);
        assert_eq!(userns_of("/run/x/.netns"), None);
        assert_eq!(
            recipe(&id, n(2)),
            format!("/var/cache/hyprnux-store/build/{i}/recipe/2")
        );
        assert_eq!(
            src(&id, n(2)),
            format!("/var/cache/hyprnux-store/build/{i}/src/2")
        );
        assert_eq!(built(&id), format!("/var/cache/hyprnux-store/built/{i}"));
        assert_eq!(tree(&id, Step::Init), BASE_TREE);
        assert_eq!(
            tree(&id, Step::Build(n(3))),
            format!("/var/lib/hyprnux-store/aurbuild/trees/{i}/prep-3")
        );
    }

    #[test]
    fn a_machine_name_fits_64_bytes_for_every_step() {
        for step in Step::all(8) {
            assert!(machine(&id(), step).len() <= 64, "{step:?}");
        }
    }
}
