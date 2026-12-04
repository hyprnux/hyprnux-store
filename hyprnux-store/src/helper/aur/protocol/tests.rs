use std::fmt::Debug;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::*;
use crate::aur_recipe::deps::{MAX_AUR_DEPTH, MAX_PLAN_NODES, MAX_REPO_NEEDS};
use crate::aur_recipe::policy::{MAX_GIT_SOURCES, MAX_REMOTE_SOURCES};
use crate::aur_recipe::srcinfo::{SRCINFO_MAX_BYTES, SRCINFO_MAX_PACKAGES};
use crate::config::schema::known_key;
use crate::helper::protocol::{
    self as one, Assumed, ClientMessage, HelperMessage, LockKey, Reason, Request, LINES_MAX,
    LINE_MAX, PROTOCOL_MAJOR,
};

const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ID: &str = "0123456789abcdef";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const PACKAGE_FILE: &str = "foo-1.0-1-x86_64.pkg.tar.zst";

fn read<T: DeserializeOwned>(value: &Value) -> Result<T, serde_json::Error> {
    serde_json::from_value(value.clone())
}

/// `value` read as `T`, written again: the same JSON.
fn same<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &Value) -> T {
    let read: T = read(value).unwrap_or_else(|why| panic!("{why}: {value}"));
    assert_eq!(&serde_json::to_value(&read).unwrap(), value);
    let line = one::to_line(&read);
    assert_eq!(one::parse::<T>(&line).unwrap(), read);
    read
}

fn with(mut value: Value, field: &str, new: Value) -> Value {
    value[field] = new;
    value
}

fn without(mut value: Value, field: &str) -> Value {
    value.as_object_mut().unwrap().remove(field);
    value
}

/// `field` of `base` with `n` copies of `item`, for `n` around `MIN` and
/// `MAX`: refused short of `MIN` and past `MAX`, read at both.
fn caps<T: DeserializeOwned + Debug>(
    base: &Value,
    field: &str,
    item: Value,
    min: usize,
    max: usize,
) {
    let at = |n: usize| {
        read::<T>(&with(
            base.clone(),
            field,
            Value::Array(vec![item.clone(); n]),
        ))
    };
    assert!(at(min).is_ok(), "{field} at {min}: {:?}", at(min));
    assert!(at(max).is_ok(), "{field} at {max}: {:?}", at(max));
    assert!(at(max + 1).is_err(), "{field} past {max}");
    if min > 0 {
        assert!(at(min - 1).is_err(), "{field} short of {min}");
    }
}

fn sum() -> Value {
    json!({"algo": "sha256", "hex": SHA})
}

fn source() -> Value {
    json!({
        "file": "foo-1.0.tar.gz",
        "url": "https://example.org/foo-1.0.tar.gz",
        "sum": sum(),
        "bytes": 10,
        "pinned": false,
    })
}

fn git() -> Value {
    json!({
        "name": "foo",
        "url": "https://example.org/foo.git",
        "ref": {"kind": "tag", "value": "v1.0"},
        "commit": COMMIT,
        "tree": COMMIT,
        "bundle_bytes": 100,
    })
}

fn repo_dep() -> Value {
    json!({"repo": "extra", "name": "zlib", "version": "1:1.3.1-2"})
}

fn planned_node() -> Value {
    json!({
        "base": "foo",
        "version": "1.0-1",
        "pkgnames": ["foo", "foo-docs"],
        "repo_deps": [repo_dep()],
        "aur_deps": [1],
        "sources": [source()],
        "git": [git()],
        "network": true,
        "ignore_arch": false,
        "fetchers": ["cargo", "npm"],
    })
}

fn build_plan() -> Value {
    json!({
        "id": ID,
        "nodes": [planned_node()],
        "fetched_bytes": 110,
        "download_bytes": 2000,
        "base_tree": "updated",
        "resolvers": ["9.9.9.9", "2620:fe::fe"],
    })
}

fn summary() -> Value {
    json!({
        "install_script": SHA,
        "setid_entries": 0,
        "outside_usr": 1,
        "systemd_units": 2,
        "pacman_hooks": 0,
        "entries": 40,
    })
}

fn built_package() -> Value {
    json!({
        "node": 0,
        "name": "foo",
        "version": "1.0-1",
        "file": PACKAGE_FILE,
        "sha256": SHA,
        "size": 1000,
        "summary": summary(),
    })
}

fn built() -> Value {
    json!({"id": ID, "packages": [built_package()]})
}

fn outcome() -> Value {
    json!({
        "id": ID,
        "verb": "install_aur",
        "files": [PACKAGE_FILE],
        "plan": [
            {"source": "repo", "repo": "extra", "name": "zlib", "version": "1.3-1",
             "action": "install", "third_party": null},
            {"source": "built", "name": "foo", "version": "1.0-1", "action": "upgrade",
             "file": PACKAGE_FILE, "summary": summary()},
        ],
        "replacements": [],
        "removals": [{"name": "old", "version": "1-1"}],
        "download_bytes": 5,
        "commit_argv": [["pacman", "-U", "--", "/run/x"]],
    })
}

fn request_node() -> Value {
    json!({
        "base": "foo",
        "aur_deps": [],
        "network": false,
        "ignore_arch": false,
        "files": [{"name": "PKGBUILD", "size": 10, "sha256": SHA}],
    })
}

fn build_request() -> Value {
    json!({
        "t": "request",
        "verb": "build",
        "scope": "system",
        "build": {"nodes": [request_node()]},
        "assumed": {"sources.aur.enabled": true},
    })
}

fn install_aur_request() -> Value {
    json!({
        "t": "request",
        "verb": "install_aur",
        "scope": "system",
        "built": {"build": ID, "files": [{"name": PACKAGE_FILE, "sha256": SHA}]},
        "assumed": {"sources.pacman.enabled": true, "sources.aur.enabled": true},
    })
}

fn tagged(t: &str, mut value: Value) -> Value {
    value["t"] = json!(t);
    value
}

fn word<T: Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn the_protocol_id_and_its_caps() {
    assert_eq!(PROTOCOL_ID, "aur.1");
    assert_eq!(word(ProtocolId::Aur1), PROTOCOL_ID);
    assert_eq!(AurClientHello::current().protocol, PROTOCOL_ID);
    assert_eq!(AurHelperHello::current().protocol, ProtocolId::Aur1);
    assert_eq!(
        (MAX_NODES, MAX_DEPTH, RECIPE_FILES_MAX, BUILT_FILES_MAX),
        (8, 2, 32, 8)
    );
    assert_eq!(
        (RECIPE_FILE_MAX_BYTES, RECIPE_NODE_MAX_BYTES),
        (256 * 1024, 2 * 1024 * 1024)
    );
    assert_eq!((EXPORT_FILES_MAX, BUILT_PACKAGES_MAX), (16, 128));
    assert_eq!((RESOLVERS_MAX, DETAIL_TEXT_MAX), (8, 4096));
    assert_eq!(
        (FETCHED_FILE_MAX_BYTES, FETCHED_MAX_BYTES),
        (2 << 30, 4 << 30)
    );
    assert_eq!(
        (OUTPUT_FILE_MAX_BYTES, OUTPUT_MAX_BYTES),
        (2 << 30, 4 << 30)
    );
}

#[test]
fn the_caps_are_the_recipe_layers_own() {
    assert_eq!(MAX_NODES, MAX_PLAN_NODES);
    assert_eq!(MAX_DEPTH, MAX_AUR_DEPTH);
    assert_eq!(SOURCES_MAX, MAX_REMOTE_SOURCES);
    assert_eq!(GIT_SOURCES_MAX, MAX_GIT_SOURCES);
    assert_eq!(REPO_DEPS_MAX, MAX_REPO_NEEDS);
    assert_eq!(PKGNAMES_MAX, SRCINFO_MAX_PACKAGES);
    assert_eq!(RECIPE_FILE_MAX_BYTES, SRCINFO_MAX_BYTES as u64);
}

#[test]
fn a_bounded_list_holds_min_to_max_items() {
    type List = Bounded<u8, 1, 3>;
    assert_eq!(
        List::new(vec![]),
        Err(BoundsError {
            len: 0,
            min: 1,
            max: 3
        })
    );
    assert!(List::new(vec![1, 2, 3, 4]).is_err());
    let list = List::new(vec![1, 2]).unwrap();
    assert_eq!(list.as_slice(), &[1, 2]);
    assert_eq!(serde_json::to_string(&list).unwrap(), "[1,2]");
    assert_eq!(list.into_vec(), vec![1, 2]);
    assert!(serde_json::from_str::<List>("[]").is_err());
    assert!(serde_json::from_str::<List>("[1,2,3,4]").is_err());
    assert!(serde_json::from_str::<List>("[1,\"2\"]").is_err());
    assert!(serde_json::from_str::<List>("{}").is_err());
    assert_eq!(
        serde_json::from_str::<List>("[1,2,3]").unwrap().into_vec(),
        [1, 2, 3]
    );
}

#[test]
fn a_node_index_is_below_the_node_cap() {
    for index in 0..MAX_NODES as u64 {
        let node: NodeIndex = serde_json::from_value(json!(index)).unwrap();
        assert_eq!(node.get() as u64, index);
        assert_eq!(serde_json::to_value(node).unwrap(), json!(index));
    }
    for bad in [json!(8), json!(u64::MAX), json!(-1), json!(1.5), json!("1")] {
        assert!(
            serde_json::from_value::<NodeIndex>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    assert_eq!(NodeIndex::new(MAX_NODES), None);
}

#[test]
fn the_apps_lines_read_and_write_again() {
    same::<AurClientMessage>(&json!({"t": "hello", "protocol": "aur.1"}));
    same::<AurClientMessage>(&build_request());
    same::<AurClientMessage>(&install_aur_request());
    same::<AurClientMessage>(&json!({"t": "confirm", "hash": SHA}));
    same::<AurClientMessage>(&json!({"t": "cancel"}));
    // Every assumed key, and none.
    same::<AurClientMessage>(&with(
        build_request(),
        "assumed",
        json!({
            "sources.pacman.enabled": false,
            "sources.aur.enabled": true,
            "sources.aur.buildNetwork": true,
        }),
    ));
    same::<AurClientMessage>(&with(build_request(), "assumed", json!({})));
}

#[test]
fn the_apps_lines_take_no_unknown_or_missing_field() {
    let bad = [
        json!({"t": "hello", "protocol": "aur.1", "x": 1}),
        json!({"t": "cancel", "x": 1}),
        json!({"t": "confirm", "hash": SHA, "x": 1}),
        json!({"t": "keyring_consent", "hash": SHA}),
        json!({"t": "sideload"}),
        with(build_request(), "x", json!(1)),
        without(build_request(), "assumed"),
        without(build_request(), "scope"),
        with(
            build_request(),
            "assumed",
            json!({"sources.flatpak.enabled": true}),
        ),
        with(
            build_request(),
            "assumed",
            json!({"sources.aur.enabled": "true"}),
        ),
        with(build_request(), "build", json!({"nodes": [], "x": 1})),
        with(
            build_request(),
            "build",
            json!({"nodes": [with(request_node(), "x", json!(1))]}),
        ),
        // `network` is required: no default says "no network".
        with(
            build_request(),
            "build",
            json!({"nodes": [without(request_node(), "network")]}),
        ),
        with(
            build_request(),
            "build",
            json!({"nodes": [with(request_node(), "network", json!(null))]}),
        ),
        // So is `ignore_arch`.
        with(
            build_request(),
            "build",
            json!({"nodes": [without(request_node(), "ignore_arch")]}),
        ),
        with(
            build_request(),
            "build",
            json!({"nodes": [with(request_node(), "ignore_arch", json!("yes"))]}),
        ),
        with(
            build_request(),
            "build",
            json!({"nodes": [with(request_node(), "files",
                json!([{"name": "PKGBUILD", "size": 1, "sha256": SHA, "mode": 493}]))]}),
        ),
        with(
            build_request(),
            "build",
            json!({"nodes": [with(request_node(), "aur_deps", json!([-1]))]}),
        ),
        with(
            install_aur_request(),
            "built",
            json!({"build": ID, "files": [], "x": 1}),
        ),
        with(
            install_aur_request(),
            "built",
            json!({"build": ID, "files": [{"name": PACKAGE_FILE}]}),
        ),
        // Protocol 1's request and hello are not this protocol's.
        json!({"t": "request", "verb": "install", "scope": "system",
               "targets": ["extra/vlc"], "assumed": {}}),
        json!({"t": "hello", "protocol": 1}),
    ];
    for line in bad {
        assert!(read::<AurClientMessage>(&line).is_err(), "{line}");
    }
}

#[test]
fn the_assumed_keys_are_the_three_dotted_ones() {
    let assumed: AurAssumed = read(&json!({
        "sources.pacman.enabled": true,
        "sources.aur.enabled": false,
        "sources.aur.buildNetwork": true,
    }))
    .unwrap();
    assert_eq!(
        assumed,
        AurAssumed {
            pacman_enabled: Some(true),
            aur_enabled: Some(false),
            aur_build_network: Some(true),
        }
    );
    assert_eq!(
        read::<AurAssumed>(&json!({})).unwrap(),
        AurAssumed::default()
    );
    // Protocol 1's `assumed` still knows pacman's switch only.
    assert!(read::<Assumed>(&json!({"sources.aur.enabled": true})).is_err());
}

/// MUST g: a line of `aur.1` is never protocol 1's, whichever entry point
/// reads it.
#[test]
fn protocol_1_reads_no_aur_request() {
    for line in [
        build_request(),
        install_aur_request(),
        json!({"t": "hello", "protocol": "aur.1"}),
        // An install with a `built` body, or AUR assumed values.
        json!({"t": "request", "verb": "install", "scope": "system",
               "targets": ["extra/vlc"], "assumed": {},
               "built": {"build": ID, "files": []}}),
        json!({"t": "request", "verb": "install", "scope": "system",
               "targets": ["extra/vlc"], "assumed": {"sources.aur.enabled": true}}),
    ] {
        assert!(read::<ClientMessage>(&line).is_err(), "{line}");
    }
    // An `install_aur` verb in protocol 1's shape reads, and its entry
    // point refuses the verb (`helper::request`'s test).
    let request: ClientMessage = read(&json!({
        "t": "request", "verb": "install_aur", "scope": "system",
        "targets": [PACKAGE_FILE], "assumed": {},
    }))
    .unwrap();
    assert!(
        matches!(request, ClientMessage::Request(Request { ref verb, .. }) if verb == "install_aur")
    );
}

#[test]
fn the_helpers_lines_read_and_write_again() {
    same::<AurHelperMessage>(&json!({"t": "hello", "protocol": "aur.1", "helper": "1.2.3"}));
    same::<AurHelperMessage>(&json!({"t": "accepted", "id": ID}));
    same::<AurHelperMessage>(&json!({"t": "phase", "phase": "fetching", "node": 3}));
    same::<AurHelperMessage>(&json!({"t": "phase", "phase": "committing"}));
    same::<AurHelperMessage>(&json!({"t": "line", "stream": "stdout", "text": "==> Making"}));
    same::<AurHelperMessage>(&json!({"t": "cancellable", "value": true}));
    same::<AurHelperMessage>(&tagged("build_plan", build_plan()));
    same::<AurHelperMessage>(&tagged("built", built()));
    same::<AurHelperMessage>(&tagged("outcome", outcome()));
    same::<AurHelperMessage>(&json!({
        "t": "result", "status": "done", "changed": ["foo"], "pacnew": [],
        "hook_failures": [], "store_updated": false,
    }));
    same::<AurHelperMessage>(&json!({"t": "cancelled"}));
    same::<AurHelperMessage>(&json!({
        "t": "refused",
        "code": "build_check",
        "detail": {
            "helper_protocol": "aur.1",
            "reason": "sources_mismatch",
            "key": "sources.aur.buildNetwork",
            "node": 1,
            "file": 2,
            "source": 3,
            "chain": [0, 1, 0],
            "base": "foo",
            "name": "zlib",
            "route": "dependency",
            "step": "evaluate",
            "field": "url",
            "text": "https://example.org/a.tar.gz",
        },
    }));
    same::<AurHelperMessage>(&json!({"t": "refused", "code": "build_failed", "detail": {}}));
    // Every value of the closed sets.
    for phase in [
        "preparing",
        "fetching",
        "evaluating",
        "building",
        "syncing",
        "downloading",
        "checking",
        "committing",
        "finishing",
    ] {
        same::<AurPhaseMessage>(&json!({"phase": phase}));
    }
    for tree in ["current", "updated", "created"] {
        same::<BaseTree>(&json!(tree));
    }
    for fetcher in Fetcher::ALL {
        same::<Fetcher>(&serde_json::to_value(fetcher).unwrap());
    }
    for step in ["init", "prep", "fetch", "evaluate", "build"] {
        same::<BuildStep>(&json!(step));
    }
    for field in [
        "entry",
        "order",
        "name",
        "url",
        "fragment",
        "sum",
        "validpgpkeys",
    ] {
        same::<SourceField>(&json!(field));
    }
    for git_ref in [
        json!({"kind": "default"}),
        json!({"kind": "commit", "value": COMMIT}),
        json!({"kind": "branch", "value": "main"}),
    ] {
        same::<PlannedGit>(&with(git(), "ref", git_ref));
    }
    same::<PackageSummary>(&with(summary(), "install_script", json!(null)));
}

#[test]
fn the_helpers_lines_take_no_unknown_field_or_bad_value() {
    let message = |t: &str, value: Value| tagged(t, value);
    let node = |field: &str, new: Value| {
        message(
            "build_plan",
            with(
                build_plan(),
                "nodes",
                json!([with(planned_node(), field, new)]),
            ),
        )
    };
    let bad = [
        json!({"t": "hello", "protocol": 1, "helper": "1"}),
        json!({"t": "hello", "protocol": "aur.2", "helper": "1"}),
        json!({"t": "keyring_offer"}),
        json!({"t": "phase", "phase": "fetching", "node": 8}),
        json!({"t": "phase", "phase": "pacing"}),
        message("build_plan", with(build_plan(), "x", json!(1))),
        message("build_plan", with(build_plan(), "id", json!("../x"))),
        message("build_plan", with(build_plan(), "base_tree", json!("old"))),
        message(
            "build_plan",
            with(build_plan(), "resolvers", json!(["dns.example"])),
        ),
        node("x", json!(1)),
        node("base", json!("../foo")),
        node("version", json!("1.0")),
        node("pkgnames", json!(["foo bar"])),
        node("aur_deps", json!([8])),
        node("fetchers", json!(["make"])),
        node("repo_deps", json!([with(repo_dep(), "name", json!("-x"))])),
        node(
            "sources",
            json!([with(source(), "url", json!("http://example.org/a"))]),
        ),
        node(
            "sources",
            json!([with(source(), "url", json!("https://127.0.0.1/a"))]),
        ),
        node("sources", json!([with(source(), "file", json!(".hidden"))])),
        // `pinned` is required: a plan line without it is refused.
        node("sources", json!([without(source(), "pinned")])),
        node("sources", json!([with(source(), "pinned", json!("yes"))])),
        // So is `ignore_arch`.
        node("ignore_arch", json!(null)),
        node("ignore_arch", json!("no")),
        message(
            "build_plan",
            with(
                build_plan(),
                "nodes",
                json!([without(planned_node(), "ignore_arch")]),
            ),
        ),
        node("sources", json!([with(source(), "file", json!("a/b"))])),
        node(
            "sources",
            json!([with(source(), "sum", json!({"algo": "md5", "hex": SHA}))]),
        ),
        node(
            "sources",
            json!([with(source(), "sum", json!({"algo": "sha512", "hex": SHA}))]),
        ),
        node("git", json!([with(git(), "commit", json!("abc"))])),
        node(
            "git",
            json!([with(git(), "tree", json!(COMMIT.to_uppercase()))]),
        ),
        node(
            "git",
            json!([with(git(), "ref", json!({"kind": "tag", "value": "-x"}))]),
        ),
        node("git", json!([with(git(), "ref", json!({"kind": "head"}))])),
        message("built", with(built(), "x", json!(1))),
        message(
            "built",
            with(
                built(),
                "packages",
                json!([with(built_package(), "file", json!("foo.tar"))]),
            ),
        ),
        message(
            "built",
            with(
                built(),
                "packages",
                json!([with(built_package(), "sha256", json!("AB"))]),
            ),
        ),
        message(
            "built",
            with(
                built(),
                "packages",
                json!([with(
                    built_package(),
                    "summary",
                    with(summary(), "x", json!(1))
                )]),
            ),
        ),
        message(
            "outcome",
            with(outcome(), "files", json!(["../foo.pkg.tar.zst"])),
        ),
        message(
            "outcome",
            with(outcome(), "plan", json!([{"source": "aur", "name": "foo"}])),
        ),
        json!({"t": "refused", "code": "keyring_fallback", "detail": {}}),
        json!({"t": "refused", "code": "build_check", "detail": {"reason": "be_nice"}}),
        json!({"t": "refused", "code": "policy", "detail": {"key": "sources.flatpak.enabled"}}),
        json!({"t": "refused", "code": "policy", "detail": {"app_protocol": 1}}),
        json!({"t": "refused", "code": "build_check", "detail": {"base": "a b"}}),
        json!({"t": "refused", "code": "build_check", "detail": {"text": "a\nb"}}),
    ];
    for line in bad {
        assert!(read::<AurHelperMessage>(&line).is_err(), "{line}");
    }
}

#[test]
fn every_list_of_the_helpers_lines_has_its_caps() {
    let node = planned_node();
    caps::<PlannedNode>(&node, "pkgnames", json!("foo"), 1, PKGNAMES_MAX);
    caps::<PlannedNode>(&node, "repo_deps", repo_dep(), 0, REPO_DEPS_MAX);
    caps::<PlannedNode>(&node, "aur_deps", json!(1), 0, MAX_NODES - 1);
    caps::<PlannedNode>(&node, "sources", source(), 0, SOURCES_MAX);
    caps::<PlannedNode>(&node, "git", git(), 0, GIT_SOURCES_MAX);
    caps::<PlannedNode>(&node, "fetchers", json!("go"), 0, Fetcher::ALL.len());
    caps::<BuildPlan>(&build_plan(), "nodes", planned_node(), 1, MAX_NODES);
    caps::<BuildPlan>(&build_plan(), "resolvers", json!("::1"), 0, RESOLVERS_MAX);
    caps::<Built>(&built(), "packages", built_package(), 1, BUILT_PACKAGES_MAX);
    caps::<AurOutcome>(&outcome(), "files", json!(PACKAGE_FILE), 1, BUILT_FILES_MAX);
    caps::<AurDetail>(&json!({}), "chain", json!(0), 1, MAX_NODES + 1);
}

#[test]
fn a_detail_text_is_short_and_has_no_control_character() {
    let longest = "a".repeat(DETAIL_TEXT_MAX);
    assert_eq!(DetailText::new(&longest).unwrap().as_str(), longest);
    assert_eq!(
        DetailText::new(&"a".repeat(DETAIL_TEXT_MAX + 1)),
        Err(DetailTextError)
    );
    for bad in ["a\nb", "a\rb", "\u{1b}[31m", "a\0", "\u{85}"] {
        assert_eq!(DetailText::new(bad), Err(DetailTextError), "{bad:?}");
    }
    assert!(DetailText::new("é https://x/y?z=1 ~").is_ok());
    let detail = |text: String| read::<AurDetail>(&json!({"text": text}));
    assert!(detail(longest).is_ok());
    assert!(detail("a".repeat(DETAIL_TEXT_MAX + 1)).is_err());
}

#[test]
fn the_shared_codes_are_spelled_as_protocol_1s() {
    let mut own = 0;
    for code in AurRefusalCode::ALL {
        let read: AurRefusalCode = serde_json::from_value(json!(word(code))).unwrap();
        assert_eq!(read, code);
        assert_eq!(code.as_str(), word(code));
        match code.shared() {
            Some(shared) => assert_eq!(word(shared), word(code), "{code:?}"),
            None => own += 1,
        }
    }
    assert_eq!(own, 1);
    assert_eq!(word(AurRefusalCode::BuildFailed), "build_failed");
    // Protocol 1's keyring codes are not this protocol's.
    for code in [
        "keyring_fallback",
        "keyring_changed",
        "keyring_uncertain",
        "keyring_files",
    ] {
        assert!(serde_json::from_value::<AurRefusalCode>(json!(code)).is_err());
    }
}

#[test]
fn the_lock_keys_are_the_assumed_ones() {
    for key in AurLockKey::ALL {
        assert_eq!(word(key), key.as_str());
        assert_eq!(AurLockKey::from_name(key.as_str()), Some(key));
        // The store's table and protocol 1 name the same key the same way;
        // the build network is an administrator lock the table gets with
        // the builder.
        match known_key(key.as_str()) {
            Some(known) => assert_eq!(LockKey::new(known).unwrap().as_str(), key.as_str()),
            None => assert_eq!(key, AurLockKey::AurBuildNetwork),
        }
    }
    let assumed = AurAssumed {
        pacman_enabled: Some(true),
        aur_enabled: Some(true),
        aur_build_network: Some(true),
    };
    let names: Vec<String> = serde_json::to_value(assumed)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let mut keys: Vec<String> = AurLockKey::ALL.map(|key| key.as_str().to_string()).into();
    keys.sort();
    let mut names = names;
    names.sort();
    assert_eq!(names, keys);
    assert_eq!(AurLockKey::from_name("sources.flatpak.enabled"), None);
}

/// Protocol 2, frozen: its lines, codes and words as the installed apps and
/// helpers speak them. Protocol 1's lines stay byte for byte but `hello`'s
/// major (2 added `keyring_repair_offer`). `aur.1` adds entry points, never
/// a byte here.
#[test]
fn protocol_2_stays_byte_for_byte() {
    assert_eq!((PROTOCOL_MAJOR, LINE_MAX, LINES_MAX), (2, 64 * 1024, 16));
    let app = [
        r#"{"t":"hello","protocol":2}"#.to_string(),
        r#"{"t":"request","verb":"install","scope":"system","targets":["extra/vlc"],"assumed":{"sources.pacman.enabled":true}}"#.to_string(),
        r#"{"t":"request","verb":"sysupgrade","scope":"system","targets":[],"assumed":{}}"#.to_string(),
        format!(r#"{{"t":"keyring_consent","hash":"{SHA}"}}"#),
        format!(r#"{{"t":"confirm","hash":"{SHA}"}}"#),
        r#"{"t":"cancel"}"#.to_string(),
    ];
    for line in app {
        let read: ClientMessage = one::parse(line.as_bytes()).unwrap();
        assert_eq!(
            one::to_line(&read),
            format!("{line}\n").into_bytes(),
            "{line}"
        );
    }
    let helper = [
        format!(
            r#"{{"t":"hello","protocol":2,"helper":"{}"}}"#,
            env!("CARGO_PKG_VERSION")
        ),
        format!(r#"{{"t":"accepted","id":"{ID}"}}"#),
        r#"{"t":"phase","phase":"downloading"}"#.to_string(),
        r#"{"t":"line","stream":"stderr","text":"warning: x"}"#.to_string(),
        r#"{"t":"cancellable","value":false}"#.to_string(),
        format!(
            r#"{{"t":"keyring_offer","id":"{ID}","key":{{"id":"ABCD","uid":null}},"commands":[["pacman-key","--lsign-key","ABCD"]],"package":{{"version":"1-1","sha256":"{SHA}"}}}}"#
        ),
        format!(
            r#"{{"t":"keyring_repair_offer","id":"{ID}","key":{{"id":"ABCD","uid":null}},"keyrings":[{{"name":"archlinux","package":"archlinux-keyring","version":"1-1","files":{{"gpg":"{SHA}","trusted":"{SHA}","revoked":"{SHA}"}},"trusted":["BF3FA18AE63F226028A83A2E3DA59F85B9821E2C"]}}],"commands":[["/usr/bin/pacman-key","--populate","archlinux","hyprnux"]]}}"#
        ),
        format!(
            r#"{{"t":"outcome","id":"{ID}","verb":"install","targets":["extra/vlc"],"plan":[{{"repo":"extra","name":"vlc","version":"3.0-1","action":"install","third_party":null}},{{"repo":"extra","name":"x","version":"1-1","action":"upgrade","third_party":"chaotic-aur"}}],"replacements":[{{"old":"a","new":"extra/b"}}],"removals":[{{"name":"c","version":"1-1"}}],"download_bytes":7,"commit_argv":[["pacman","-S","--","extra/vlc"]]}}"#
        ),
        r#"{"t":"result","status":"done_with_problems","changed":["vlc"],"pacnew":["/etc/a.pacnew"],"hook_failures":[2],"store_updated":true}"#.to_string(),
        r#"{"t":"refused","code":"policy","detail":{"helper_protocol":1,"app_protocol":2,"reason":"source_off","target":0,"name":"vlc","repo":"extra","route":"other_repository","key":"sources.pacman.enabled"}}"#.to_string(),
        r#"{"t":"refused","code":"keyring_uncertain","detail":{}}"#.to_string(),
        r#"{"t":"refused","code":"keyring_files","detail":{}}"#.to_string(),
        r#"{"t":"cancelled"}"#.to_string(),
    ];
    for line in helper {
        let read: HelperMessage = one::parse(line.as_bytes()).unwrap();
        assert_eq!(
            one::to_line(&read),
            format!("{line}\n").into_bytes(),
            "{line}"
        );
    }
    let codes: Vec<String> = one::RefusalCode::ALL.into_iter().map(word).collect();
    assert_eq!(
        codes,
        [
            "protocol",
            "request",
            "scope",
            "policy",
            "locks_unusable",
            "protected",
            "locked",
            "question",
            "key",
            "keyring_fallback",
            "keyring_changed",
            "keyring_uncertain",
            "keyring_files",
            "hash",
            "timeout",
            "unsafe_install",
            "changed",
            "build_check",
            "failed",
        ]
    );
    for reason in [
        "bad_message",
        "unexpected_message",
        "line_too_long",
        "too_many_lines",
        "wrong_verb",
        "target_count",
        "bad_target",
        "duplicate",
        "unknown_repository",
        "protected_list",
        "contradiction",
        "source_off",
        "run_folder",
        "group",
        "unknown_target",
        "not_for_install",
        "unreadable",
        "sync_database",
        "local_database",
        "third_party_repositories",
        "unsigned_repository",
    ] {
        let read: Reason = serde_json::from_value(json!(reason)).unwrap();
        assert_eq!(word(read), reason);
    }
    // No AUR word reached protocol 1.
    for word in [
        "build_failed",
        "not_assumed",
        "not_implemented",
        "wrong_body",
    ] {
        assert!(serde_json::from_value::<one::RefusalCode>(json!(word)).is_err());
        assert!(serde_json::from_value::<Reason>(json!(word)).is_err());
    }
}
