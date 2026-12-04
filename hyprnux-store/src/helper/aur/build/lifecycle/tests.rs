use std::collections::BTreeSet;

use super::*;
use crate::helper::aur::build::step::BuildId;
use crate::helper::aur::net::netlink::NetnsCookie;
use crate::helper::aur::net::resolv::ResolvConf;
use crate::helper::aur::protocol::{AurReason, AurRefusalCode};
use crate::ident::TransactionId;

fn id() -> BuildId {
    BuildId::new(
        "0123456789abcdef0123456789abcdef"
            .parse::<TransactionId>()
            .unwrap(),
    )
    .unwrap()
}

fn n(at: usize) -> NodeIndex {
    NodeIndex::new(at).unwrap()
}

fn node(base: &str, deps: &[usize], network: bool) -> BuildNode {
    BuildNode {
        base: base.parse().unwrap(),
        aur_deps: deps.iter().map(|&d| n(d)).collect(),
        network,
        ignore_arch: false,
        files: vec![],
    }
}

/// Records every step; `fail` names the step that refuses, `cancel_after`
/// the number of `cancelled` checks that pass.
#[derive(Default)]
struct Fake {
    calls: Vec<String>,
    /// The nodes that declare a remote source.
    remote: BTreeSet<usize>,
    fail: Option<String>,
    cancel_after: Option<usize>,
    checks: usize,
    ended: Option<bool>,
}

fn refusal() -> Stop {
    Stop::check(AurReason::Checker)
}

impl Fake {
    fn step(&mut self, call: String) -> Result<(), Stop> {
        let failing = self.fail.as_deref() == Some(call.as_str());
        self.calls.push(call);
        if failing {
            Err(refusal())
        } else {
            Ok(())
        }
    }
}

impl Host for Fake {
    type Sources = bool;
    type Plan = ();

    fn cancelled(&mut self) -> Result<(), Stop> {
        self.checks += 1;
        match self.cancel_after {
            Some(left) if self.checks > left => Err(Stop::Cancelled),
            _ => Ok(()),
        }
    }

    fn phase(&mut self, phase: AurPhase, node: Option<NodeIndex>) -> Result<(), Stop> {
        let node = node.map(|n| format!(" {}", n.get())).unwrap_or_default();
        self.step(format!("phase {phase:?}{node}"))
    }

    fn recipes(&mut self) -> Result<(), Stop> {
        self.step("recipes".into())
    }

    fn folders(&mut self) -> Result<(), Stop> {
        self.step("folders".into())
    }

    fn snapshot(&mut self) -> Result<(), Stop> {
        self.step("snapshot".into())
    }

    fn base_tree(&mut self) -> Result<BaseTree, Stop> {
        self.step("base".into()).map(|()| BaseTree::Current)
    }

    fn announce(&mut self, node: NodeIndex) -> Result<bool, Stop> {
        self.step(format!("announce {}", node.get()))?;
        Ok(self.remote.contains(&node.get()))
    }

    fn fetches(sources: &bool) -> bool {
        *sources
    }

    fn make_fetch(&mut self) -> Result<FetchNetns, Stop> {
        self.step("make_fetch".into())?;
        Ok(FetchNetns::checked(
            id(),
            NetnsCookie::of(7),
            ResolvConf::of(&id()),
        ))
    }

    fn fetch(&mut self, netns: &FetchNetns, node: NodeIndex, sources: &bool) -> Result<(), Stop> {
        assert!(*sources);
        assert_eq!(netns.cookie(), NetnsCookie::of(7));
        self.step(format!("fetch {}", node.get()))
    }

    fn cut(&mut self, netns: FetchNetns) -> Result<NetworkCut, Stop> {
        self.step("cut".into())?;
        Ok(NetworkCut::after_cut(netns))
    }

    fn never_made(&mut self) -> Result<NetworkCut, Stop> {
        self.step("never_made".into())?;
        Ok(NetworkCut::never_made(id()))
    }

    fn evaluate(&mut self, _: &NetworkCut, node: NodeIndex, _: &bool) -> Result<(), Stop> {
        self.step(format!("evaluate {}", node.get()))
    }

    fn resolve(&mut self, _: &NetworkCut, base: BaseTree) -> Result<(), Stop> {
        assert_eq!(base, BaseTree::Current);
        self.step("resolve".into())
    }

    fn confirm(&mut self, (): &()) -> Result<(), Stop> {
        self.step("confirm".into())
    }

    fn prep(&mut self, _: &NetworkCut, node: NodeIndex) -> Result<(), Stop> {
        self.step(format!("prep {}", node.get()))
    }

    fn make_optin(&mut self, cut: &NetworkCut, node: NodeIndex) -> Result<OptinNetns, Stop> {
        self.step(format!("make_optin {}", node.get()))?;
        Ok(OptinNetns::checked(
            cut.id().clone(),
            node,
            NetnsCookie::of(100 + node.get() as u64),
            ResolvConf::of(cut.id()),
        ))
    }

    fn build(
        &mut self,
        _: &NetworkCut,
        node: NodeIndex,
        optin: Option<&OptinNetns>,
    ) -> Result<(), Stop> {
        if let Some(optin) = optin {
            assert_eq!(optin.node(), node);
        }
        let net = if optin.is_some() { " optin" } else { "" };
        self.step(format!("build {}{net}", node.get()))
    }

    fn end_optin(&mut self, optin: OptinNetns) -> Result<(), Stop> {
        self.step(format!("end_optin {}", optin.node().get()))
    }

    fn built(&mut self) -> Result<(), Stop> {
        self.step("built".into())
    }

    fn end(&mut self, built: bool) {
        assert!(self.ended.is_none(), "B13 twice");
        self.ended = Some(built);
        self.calls.push(format!("end {built}"));
    }
}

/// node 0 needs 1 and 2; 1 needs 2.
fn diamond() -> Vec<BuildNode> {
    vec![
        node("app", &[1, 2], false),
        node("libmid", &[2], true),
        node("libbase", &[], false),
    ]
}

fn calls(list: &[&str]) -> Vec<String> {
    list.iter().map(|call| call.to_string()).collect()
}

#[test]
fn the_steps_run_in_order_fetch_cut_evaluate_then_build_deepest_first() {
    let mut host = Fake {
        remote: [0, 2].into(),
        ..Fake::default()
    };
    assert_eq!(run(&mut host, &diamond()), Ok(()));
    assert_eq!(
        host.calls,
        calls(&[
            "recipes",
            "phase Preparing",
            "folders",
            "snapshot",
            "base",
            "announce 0",
            "announce 1",
            "announce 2",
            "make_fetch",
            "phase Fetching 0",
            "fetch 0",
            "phase Fetching 2",
            "fetch 2",
            "cut",
            "phase Evaluating 0",
            "evaluate 0",
            "phase Evaluating 1",
            "evaluate 1",
            "phase Evaluating 2",
            "evaluate 2",
            "resolve",
            "confirm",
            "phase Building 2",
            "prep 2",
            "build 2",
            "phase Building 1",
            "prep 1",
            "make_optin 1",
            "build 1 optin",
            "end_optin 1",
            "phase Building 0",
            "prep 0",
            "build 0",
            "built",
            "end true",
        ])
    );
}

#[test]
fn no_remote_source_makes_no_fetch_namespace() {
    let mut host = Fake::default();
    assert_eq!(run(&mut host, &diamond()), Ok(()));
    assert!(host.calls.contains(&"never_made".to_string()));
    for absent in ["make_fetch", "cut"] {
        assert!(!host.calls.contains(&absent.to_string()));
    }
    assert!(!host.calls.iter().any(|call| call.starts_with("fetch")));
}

/// Every step's failure stops the build there: nothing after it runs but
/// B13, told the build did not end.
#[test]
fn the_first_failure_stops_everything_after_it() {
    let mut full = Fake {
        remote: [0, 2].into(),
        ..Fake::default()
    };
    run(&mut full, &diamond()).unwrap();
    let steps: Vec<String> = full.calls[..full.calls.len() - 1].to_vec();
    for (at, step) in steps.iter().enumerate() {
        let mut host = Fake {
            remote: [0, 2].into(),
            fail: Some(step.clone()),
            ..Fake::default()
        };
        assert_eq!(run(&mut host, &diamond()), Err(refusal()), "{step}");
        let mut want = steps[..=at].to_vec();
        want.push("end false".into());
        assert_eq!(host.calls, want, "{step}");
        assert_eq!(host.ended, Some(false));
    }
}

/// No recipe code before the cut: a failed fetch never reaches an
/// evaluation, and the cut is the step right after the last fetch.
#[test]
fn recipe_code_runs_only_after_the_cut() {
    let mut host = Fake {
        remote: [1].into(),
        ..Fake::default()
    };
    run(&mut host, &diamond()).unwrap();
    let cut = host.calls.iter().position(|call| call == "cut").unwrap();
    let last_fetch = host
        .calls
        .iter()
        .rposition(|call| call.starts_with("fetch"))
        .unwrap();
    assert_eq!(cut, last_fetch + 1);
    for (at, call) in host.calls.iter().enumerate() {
        if call.starts_with("evaluate")
            || call.starts_with("build")
            || call.starts_with("make_optin")
        {
            assert!(at > cut, "{call}");
        }
    }
}

#[test]
fn a_cancel_stops_the_build_at_the_next_step() {
    let mut full = Fake::default();
    run(&mut full, &diamond()).unwrap();
    let checks = full.checks;
    for after in 0..checks {
        let mut host = Fake {
            cancel_after: Some(after),
            ..Fake::default()
        };
        assert_eq!(run(&mut host, &diamond()), Err(Stop::Cancelled), "{after}");
        assert_eq!(host.ended, Some(false));
        assert!(!host.calls.contains(&"built".to_string()));
    }
}

#[test]
fn only_ticked_nodes_get_an_optin_namespace_each_ended_after_its_build() {
    let nodes = vec![node("app", &[1], true), node("lib", &[], true)];
    let mut host = Fake::default();
    run(&mut host, &nodes).unwrap();
    let tail: Vec<&str> = host
        .calls
        .iter()
        .map(String::as_str)
        .filter(|call| call.contains("optin") || call.starts_with("build"))
        .collect();
    assert_eq!(
        tail,
        [
            "make_optin 1",
            "build 1 optin",
            "end_optin 1",
            "make_optin 0",
            "build 0 optin",
            "end_optin 0"
        ]
    );
}

#[test]
fn the_build_order_is_deepest_first() {
    let order = |nodes: &[BuildNode]| -> Vec<usize> {
        build_order(nodes)
            .unwrap()
            .iter()
            .map(|n| n.get())
            .collect()
    };
    assert_eq!(order(&diamond()), [2, 1, 0]);
    assert_eq!(order(&[node("app", &[], false)]), [0]);
    assert_eq!(
        order(&[
            node("app", &[1, 3], false),
            node("a", &[2], false),
            node("b", &[], false),
            node("c", &[], false),
        ]),
        [2, 1, 3, 0]
    );
    let cycle = [node("app", &[1], false), node("lib", &[0], false)];
    assert!(matches!(build_order(&cycle), Err(Stop::Internal(_))));
}

#[test]
fn a_refusal_carries_its_code() {
    assert_eq!(
        Stop::check(AurReason::Busy),
        Stop::refused(AurRefusalCode::BuildCheck, Some(AurReason::Busy))
    );
}
