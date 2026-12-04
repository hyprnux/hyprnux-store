//! The review's preparation: snapshots from a fake fetch (and, with the
//! `net` feature, from the fixture network), a sandbox cache, an index and
//! repositories of the tests. Nothing real is fetched or built.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;

use sha2::Digest;

use super::*;
use crate::aur::snapshot::SnapshotFile;
use crate::aur_recipe::Fetcher;
use crate::backend::types::CancelToken;
use crate::test_support::Scratch;
use crate::ui::review::aur::model::FileBody;

const SHA256: &str = "62fd2fb43efc0d0c062a3fcfb858f75a1d1fa00456d7a36b73d7fe8031a4100b";

fn base(name: &str) -> AurBase {
    name.parse().unwrap()
}

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

/// A `.SRCINFO`: `base` makes `packages` (itself when empty) and needs
/// `depends`, with `extra` lines in its base section.
fn srcinfo(base: &str, packages: &[&str], depends: &[&str], extra: &[&str]) -> String {
    let mut text = format!("pkgbase = {base}\n\tpkgver = 1.0\n\tpkgrel = 1\n\tarch = x86_64\n");
    for dep in depends {
        text.push_str(&format!("\tdepends = {dep}\n"));
    }
    for line in extra {
        text.push_str(&format!("\t{line}\n"));
    }
    let packages = if packages.is_empty() {
        vec![base]
    } else {
        packages.to_vec()
    };
    for package in packages {
        text.push_str(&format!("\npkgname = {package}\n"));
    }
    text
}

fn snapshot(srcinfo: &str, extra: &[(&str, &[u8])]) -> Snapshot {
    let mut files = vec![
        SnapshotFile::new(".SRCINFO".parse().unwrap(), srcinfo.as_bytes().to_vec()),
        SnapshotFile::new("PKGBUILD".parse().unwrap(), b"pkgname=x\n".to_vec()),
    ];
    for (name, bytes) in extra {
        files.push(SnapshotFile::new(name.parse().unwrap(), bytes.to_vec()));
    }
    Snapshot::of_files(files)
}

/// The AUR of the tests: snapshots by base, the bases fetched in order.
#[derive(Default)]
struct Aur {
    snapshots: HashMap<String, Snapshot>,
    fetched: RefCell<Vec<String>>,
}

impl Aur {
    fn with(mut self, base: &str, snapshot: Snapshot) -> Self {
        self.snapshots.insert(base.to_string(), snapshot);
        self
    }

    fn fetch(&self, base: &AurBase) -> Result<Snapshot, PrepareError> {
        self.fetched.borrow_mut().push(base.as_str().to_string());
        self.snapshots
            .get(base.as_str())
            .cloned()
            .ok_or(PrepareError::Snapshot {
                base: base.clone(),
                why: SnapshotRefusal::Missing,
            })
    }

    fn fetched(&self) -> Vec<String> {
        self.fetched.borrow().clone()
    }
}

/// The index of the tests: package name to its entry.
#[derive(Default)]
struct Index(HashMap<String, IndexEntry>);

impl Index {
    fn with(mut self, package: &str, base_name: &str) -> Self {
        self.0.insert(
            package.to_string(),
            IndexEntry {
                base: base(base_name),
                maintainer: Some("alice".into()),
                votes: 7,
                out_of_date: false,
                last_modified: Some(1_700_000_000),
            },
        );
        self
    }
}

impl AurIndex for Index {
    fn package(&self, name: &PackageName) -> Option<IndexEntry> {
        self.0.get(name.as_str()).cloned()
    }
}

/// Repositories that have these names, at any version.
struct Repo(HashSet<&'static str>);

fn repo(names: &[&'static str]) -> Repo {
    Repo(names.iter().copied().collect())
}

impl RepoDeps for Repo {
    fn satisfies(&self, dep: &Depend) -> bool {
        self.0.contains(dep.name.as_str())
    }
}

struct Bench {
    _scratch: Scratch,
    cache: CacheDir,
}

fn bench(tag: &str) -> Bench {
    let scratch = Scratch::new(tag);
    let cache = CacheDir::Sandbox(scratch.path().join("cache"));
    Bench {
        _scratch: scratch,
        cache,
    }
}

fn prepare(
    aur: &Aur,
    index: &Index,
    repo: &Repo,
    cache: &CacheDir,
    asked: &str,
) -> Result<PreparedReview, PrepareError> {
    prepare_with(
        &mut |base| aur.fetch(base),
        index,
        repo,
        cache,
        &base(asked),
        &CancelToken::new(),
    )
}

fn kept_file(cache: &CacheDir, base_name: &str, file: &str) -> std::path::PathBuf {
    let folder = cache.open().unwrap().unwrap();
    recipes::folder_path(&folder, &base(base_name)).join(file)
}

fn tree(node: &AurNode) -> String {
    if node.deps.is_empty() {
        return node.name.clone();
    }
    let deps: Vec<String> = node.deps.iter().map(tree).collect();
    format!("{}[{}]", node.name, deps.join(","))
}

#[test]
fn a_lone_recipe_gives_one_node_and_its_build_input_reads_the_kept_files() {
    let bench = bench("aur-recipe-lone");
    let info = srcinfo("demo", &[], &["glibc"], &[]);
    let aur = Aur::default().with(
        "demo",
        snapshot(&info, &[("demo.install", b"post_install() { :; }\n")]),
    );
    let prepared = prepare(
        &aur,
        &Index::default(),
        &repo(&["glibc"]),
        &bench.cache,
        "demo",
    )
    .unwrap();
    assert_eq!(aur.fetched(), ["demo"]);
    let root = prepared.review().root();
    assert_eq!(root.name, "demo");
    assert_eq!(root.version, "1.0-1");
    let shown: Vec<&str> = root.files.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(shown, ["PKGBUILD", ".SRCINFO", "demo.install"]);
    assert_eq!(prepared.bases(), [base("demo")]);

    let input = prepared
        .build_input(&BTreeSet::new(), &BTreeSet::new())
        .unwrap();
    assert!(!input.network);
    assert_eq!(input.packages, [name("demo")]);
    assert_eq!(input.request.nodes.len(), 1);
    let node = &input.request.nodes[0];
    assert_eq!(node.base, "demo");
    assert!(node.aur_deps.is_empty());
    assert!(!node.network);
    assert!(!node.ignore_arch);
    let names: Vec<&str> = node.files.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(names, ["PKGBUILD", ".SRCINFO", "demo.install"]);
    let mut expected = b"pkgname=x\n".to_vec();
    expected.extend_from_slice(info.as_bytes());
    expected.extend_from_slice(b"post_install() { :; }\n");
    assert_eq!(input.bytes, expected);
    assert_eq!(node.files[1].size, info.len() as u64);

    let kept = kept_file(&bench.cache, "demo", "PKGBUILD");
    let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let folder_mode = std::fs::metadata(kept.parent().unwrap())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(folder_mode & 0o777, 0o700);
}

#[test]
fn aur_needs_are_fetched_once_each_and_shown_under_the_node_that_first_needs_them() {
    let bench = bench("aur-recipe-tree");
    let aur = Aur::default()
        .with(
            "demo",
            snapshot(&srcinfo("demo", &[], &["a", "b", "glibc"], &[]), &[]),
        )
        .with("a", snapshot(&srcinfo("a", &[], &["c"], &[]), &[]))
        .with("b", snapshot(&srcinfo("b", &[], &["c"], &[]), &[]))
        .with("c", snapshot(&srcinfo("c", &[], &[], &[]), &[]));
    let index = Index::default()
        .with("a", "a")
        .with("b", "b")
        .with("c", "c");
    let prepared = prepare(&aur, &index, &repo(&["glibc"]), &bench.cache, "demo").unwrap();
    assert_eq!(aur.fetched(), ["demo", "a", "b", "c"]);
    assert_eq!(tree(prepared.review().root()), "demo[a[c],b]");
    let bases: Vec<&str> = prepared.bases().iter().map(AurBase::as_str).collect();
    assert_eq!(bases, ["demo", "a", "c", "b"]);

    // Request node i is the review's NodeId(i), its needs as indexes.
    let input = prepared
        .build_input(&BTreeSet::from([NodeId(2)]), &BTreeSet::new())
        .unwrap();
    let deps: Vec<(&str, BTreeSet<u64>, bool)> = input
        .request
        .nodes
        .iter()
        .map(|node| {
            (
                node.base.as_str(),
                node.aur_deps.iter().copied().collect(),
                node.network,
            )
        })
        .collect();
    assert_eq!(
        deps,
        [
            ("demo", BTreeSet::from([1, 3]), false),
            ("a", BTreeSet::from([2]), false),
            ("c", BTreeSet::new(), true),
            ("b", BTreeSet::from([2]), false),
        ]
    );
    assert!(input.network);
    let ids: Vec<String> = prepared
        .review()
        .nodes()
        .iter()
        .map(|(id, _, node)| format!("{}={}", id.0, node.name))
        .collect();
    assert_eq!(ids, ["0=demo", "1=a", "2=c", "3=b"]);
}

/// The commit each snapshot said goes on with its node, as data: a node
/// whose snapshot said none has none, and the review is the same.
#[test]
fn each_nodes_snapshot_commit_goes_on_to_its_local_node() {
    let bench = bench("aur-recipe-commits");
    let commit: CommitId = "0123456789abcdef0123456789abcdef01234567".parse().unwrap();
    let aur = Aur::default()
        .with(
            "demo",
            snapshot(&srcinfo("demo", &[], &["a", "glibc"], &[]), &[]).at_commit(commit),
        )
        .with("a", snapshot(&srcinfo("a", &[], &[], &[]), &[]));
    let index = Index::default().with("a", "a");
    let prepared = prepare(&aur, &index, &repo(&["glibc"]), &bench.cache, "demo").unwrap();
    let input = prepared.local_input(&[name("demo")]).unwrap();
    let commits: Vec<(&str, Option<CommitId>)> = input
        .nodes()
        .iter()
        .map(|node| (node.base.as_str(), node.commit))
        .collect();
    assert_eq!(commits, [("a", None), ("demo", Some(commit))]);
}

#[test]
fn a_need_is_looked_up_by_package_name_and_fetched_by_its_base() {
    let bench = bench("aur-recipe-split");
    let aur = Aur::default()
        .with(
            "demo",
            snapshot(&srcinfo("demo", &[], &["libfoo"], &[]), &[]),
        )
        .with(
            "foo",
            snapshot(&srcinfo("foo", &["libfoo", "foo-tools"], &[], &[]), &[]),
        );
    let index = Index::default().with("libfoo", "foo");
    let prepared = prepare(&aur, &index, &repo(&[]), &bench.cache, "demo").unwrap();
    assert_eq!(aur.fetched(), ["demo", "foo"]);
    assert_eq!(tree(prepared.review().root()), "demo[foo]");
    // The index's facts are shown on the node it names.
    let foo = &prepared.review().root().deps[0];
    assert_eq!(foo.maintainer.as_deref(), Some("alice"));
    assert_eq!(foo.votes, 7);
    assert_eq!(foo.last_updated, Some(1_700_000_000));
}

#[test]
fn a_need_the_repositories_meet_is_not_fetched() {
    let bench = bench("aur-recipe-repo");
    let aur = Aur::default().with("demo", snapshot(&srcinfo("demo", &[], &["a"], &[]), &[]));
    let index = Index::default().with("a", "a");
    prepare(&aur, &index, &repo(&["a"]), &bench.cache, "demo").unwrap();
    assert_eq!(aur.fetched(), ["demo"]);
}

#[test]
fn a_need_nobody_meets_is_the_plans_refusal() {
    let bench = bench("aur-recipe-unresolved");
    let aur = Aur::default().with(
        "demo",
        snapshot(&srcinfo("demo", &[], &["nowhere"], &[]), &[]),
    );
    let error = prepare(&aur, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap_err();
    assert!(
        matches!(error, PrepareError::Plan(PlanError::Unresolved { .. })),
        "{error:?}"
    );
}

#[test]
fn no_more_snapshots_are_fetched_than_a_plan_may_hold_plus_one() {
    let bench = bench("aur-recipe-many");
    let deps: Vec<String> = (0..MAX_PLAN_NODES + 3).map(|n| format!("d{n}")).collect();
    let dep_names: Vec<&str> = deps.iter().map(String::as_str).collect();
    let mut aur = Aur::default().with(
        "demo",
        snapshot(&srcinfo("demo", &[], &dep_names, &[]), &[]),
    );
    let mut index = Index::default();
    for dep in &deps {
        aur = aur.with(dep, snapshot(&srcinfo(dep, &[], &[], &[]), &[]));
        index = index.with(dep, dep);
    }
    let error = prepare(&aur, &index, &repo(&[]), &bench.cache, "demo").unwrap_err();
    assert!(matches!(error, PrepareError::Plan(_)), "{error:?}");
    assert_eq!(aur.fetched().len(), MAX_PLAN_NODES + 1);
}

#[test]
fn a_snapshot_of_another_base_is_refused() {
    let bench = bench("aur-recipe-wrong");
    let aur = Aur::default().with("demo", snapshot(&srcinfo("other", &[], &[], &[]), &[]));
    let error = prepare(&aur, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap_err();
    assert!(
        matches!(&error, PrepareError::WrongBase { asked, found }
            if asked.as_str() == "demo" && found.as_str() == "other"),
        "{error:?}"
    );
}

#[test]
fn a_broken_srcinfo_or_a_refused_snapshot_stops_the_review() {
    let bench = bench("aur-recipe-broken");
    let aur = Aur::default().with("demo", snapshot("not a srcinfo", &[]));
    let error = prepare(&aur, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap_err();
    assert!(matches!(error, PrepareError::Srcinfo { .. }), "{error:?}");
    let error = prepare(
        &Aur::default(),
        &Index::default(),
        &repo(&[]),
        &bench.cache,
        "demo",
    )
    .unwrap_err();
    assert!(
        matches!(
            error,
            PrepareError::Snapshot {
                why: SnapshotRefusal::Missing,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn a_cancelled_review_or_a_refused_cache_fetches_nothing() {
    let bench = bench("aur-recipe-cancel");
    let aur = Aur::default().with("demo", snapshot(&srcinfo("demo", &[], &[], &[]), &[]));
    let cancel = CancelToken::new();
    cancel.cancel();
    let error = prepare_with(
        &mut |base| aur.fetch(base),
        &Index::default(),
        &repo(&[]),
        &bench.cache,
        &base("demo"),
        &cancel,
    )
    .unwrap_err();
    assert!(matches!(error, PrepareError::Cancelled), "{error:?}");
    let error = prepare(
        &aur,
        &Index::default(),
        &repo(&[]),
        &CacheDir::Refuse,
        "demo",
    )
    .unwrap_err();
    assert!(matches!(error, PrepareError::NoCache), "{error:?}");
    assert!(aur.fetched().is_empty());
}

#[test]
fn a_kept_file_changed_gone_or_writable_by_others_sends_nothing() {
    let bench = bench("aur-recipe-changed");
    let aur = Aur::default().with("demo", snapshot(&srcinfo("demo", &[], &[], &[]), &[]));
    let prepared = prepare(&aur, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap();
    let pkgbuild = kept_file(&bench.cache, "demo", "PKGBUILD");
    let changed = RecipeChanged {
        base: base("demo"),
        file: "PKGBUILD".parse().unwrap(),
    };

    std::fs::write(&pkgbuild, b"pkgname=y\n").unwrap();
    assert_eq!(
        prepared.build_input(&BTreeSet::new(), &BTreeSet::new()),
        Err(changed.clone())
    );

    std::fs::write(&pkgbuild, b"pkgname=x\n").unwrap();
    assert!(prepared
        .build_input(&BTreeSet::new(), &BTreeSet::new())
        .is_ok());
    std::fs::set_permissions(&pkgbuild, std::fs::Permissions::from_mode(0o620)).unwrap();
    assert_eq!(
        prepared.build_input(&BTreeSet::new(), &BTreeSet::new()),
        Err(changed.clone())
    );

    std::fs::remove_file(&pkgbuild).unwrap();
    std::os::unix::fs::symlink(kept_file(&bench.cache, "demo", ".SRCINFO"), &pkgbuild).unwrap();
    assert_eq!(
        prepared.build_input(&BTreeSet::new(), &BTreeSet::new()),
        Err(changed.clone())
    );

    std::fs::remove_file(&pkgbuild).unwrap();
    assert_eq!(
        prepared.build_input(&BTreeSet::new(), &BTreeSet::new()),
        Err(changed)
    );
}

#[test]
fn a_new_review_removes_the_files_the_earlier_one_kept_and_it_no_longer_has() {
    let bench = bench("aur-recipe-stale");
    let info = srcinfo("demo", &[], &[], &[]);
    let first = Aur::default().with("demo", snapshot(&info, &[("old.patch", b"-a\n+b\n")]));
    prepare(&first, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap();
    assert!(kept_file(&bench.cache, "demo", "old.patch").exists());
    let second = Aur::default().with("demo", snapshot(&info, &[]));
    prepare(&second, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap();
    assert!(!kept_file(&bench.cache, "demo", "old.patch").exists());
    assert!(kept_file(&bench.cache, "demo", "PKGBUILD").exists());
}

#[test]
fn sources_show_their_kind_sum_and_status() {
    let bench = bench("aur-recipe-sources");
    let info = srcinfo(
        "demo",
        &[],
        &[],
        &[
            "makedepends = cargo",
            "source = demo-1.0.tar.gz::https://example.org/demo-1.0.tar.gz",
            "source = git+https://example.org/tool.git#tag=v1.2",
            "source = http://example.org/plain.txt",
            &format!("sha256sums = {SHA256}"),
            "sha256sums = SKIP",
            &format!("sha256sums = {SHA256}"),
        ],
    );
    let aur = Aur::default().with("demo", snapshot(&info, &[]));
    let prepared = prepare(
        &aur,
        &Index::default(),
        &repo(&["cargo"]),
        &bench.cache,
        "demo",
    )
    .unwrap();
    let root = prepared.review().root();
    let shown: Vec<(SourceKind, SourceStatus)> = root
        .sources
        .iter()
        .map(|source| (source.kind, source.status.clone()))
        .collect();
    assert_eq!(
        shown,
        [
            (SourceKind::Archive, SourceStatus::Allowed),
            (
                SourceKind::Git,
                SourceStatus::Pinned {
                    reference: Some(GitRefShown::Tag("v1.2".into()))
                }
            ),
            (SourceKind::Other, SourceStatus::Refused(Refusal::Insecure)),
        ]
    );
    let sum = root.sources[0].sum.as_ref().unwrap();
    assert_eq!((sum.algo.as_str(), sum.hex.as_str()), ("sha256", SHA256));
    assert_eq!(root.refused(), Some((Some(2), Refusal::Insecure)));
    assert_eq!(root.fetchers, [Fetcher::Cargo]);
}

#[test]
fn a_recipe_for_another_architecture_is_built_only_with_ignore_arch_on_its_node() {
    let bench = bench("aur-recipe-arch");
    let info = srcinfo("demo", &[], &[], &[]).replace("arch = x86_64", "arch = aarch64");
    let aur = Aur::default().with("demo", snapshot(&info, &[]));
    let prepared = prepare(&aur, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap();
    let root = prepared.review().root();
    assert!(root.other_arch);
    assert_eq!(root.refused(), None);

    let off = prepared
        .build_input(&BTreeSet::new(), &BTreeSet::new())
        .unwrap();
    assert!(!off.request.nodes[0].ignore_arch);
    let on = prepared
        .build_input(&BTreeSet::new(), &BTreeSet::from([NodeId(0)]))
        .unwrap();
    assert!(on.request.nodes[0].ignore_arch);
    assert!(!on.request.nodes[0].network);
}

#[test]
fn a_recipe_that_builds_here_is_not_another_architecture() {
    let bench = bench("aur-recipe-arch-any");
    for arch in ["arch = any", "arch = x86_64\n\tarch = aarch64"] {
        let info = srcinfo("demo", &[], &[], &[]).replace("arch = x86_64", arch);
        let aur = Aur::default().with("demo", snapshot(&info, &[]));
        let prepared = prepare(&aur, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap();
        assert!(!prepared.review().root().other_arch, "{arch}");
    }
}

#[test]
fn another_architecture_does_not_hide_a_refusal_no_tick_lifts() {
    let bench = bench("aur-recipe-arch-signed");
    let key = format!("validpgpkeys = {}", "A".repeat(40));
    let info = srcinfo("demo", &[], &[], &[&key]).replace("arch = x86_64", "arch = aarch64");
    let aur = Aur::default().with("demo", snapshot(&info, &[]));
    let prepared = prepare(&aur, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap();
    let root = prepared.review().root();
    assert!(root.other_arch);
    assert_eq!(root.refused(), Some((None, Refusal::Signed)));
}

#[test]
fn a_file_that_is_not_text_is_shown_by_its_size_and_sum() {
    let bench = bench("aur-recipe-binary");
    let aur = Aur::default().with(
        "demo",
        snapshot(
            &srcinfo("demo", &[], &[], &[]),
            &[("icon.png", b"\x89PNG\0\x01")],
        ),
    );
    let prepared = prepare(&aur, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap();
    let icon = prepared
        .review()
        .root()
        .files
        .iter()
        .find(|file| file.name == "icon.png")
        .unwrap();
    assert_eq!(icon.size, 6);
    let sum = Sha256Hex::from_bytes(sha2::Sha256::digest(b"\x89PNG\0\x01").into());
    assert_eq!(
        icon.body,
        FileBody::Binary {
            sha256: sum.to_hex()
        }
    );
}

#[test]
fn the_sync_repositories_meet_a_need_by_an_accepted_version_or_a_provides() {
    use crate::backend::pacman::questions::ShownText;
    use crate::backend::pacman::syncdb::PackageRecord;
    let record = |name_: &str, version: &str, provides: &[&str]| PackageRecord {
        name: name(name_),
        version: ShownText::new(version),
        provides: provides.iter().map(|text| name(text)).collect(),
        conflicts: Vec::new(),
        replaces: Vec::new(),
    };
    let records = [
        record("glibc", "2.40-1", &[]),
        record("pacman", "7.1.0-1", &["libalpm.so"]),
    ];
    let repos = SyncRepos::of(records.iter());
    let need = |text: &str| Depend::parse(text).unwrap();
    assert!(repos.satisfies(&need("glibc")));
    assert!(repos.satisfies(&need("glibc>=2.39")));
    assert!(!repos.satisfies(&need("glibc>=3")));
    assert!(repos.satisfies(&need("libalpm.so>=14")));
    assert!(!repos.satisfies(&need("nowhere")));
}

#[test]
fn the_community_index_gives_a_package_its_base_and_facts() {
    let community = crate::aur::fixture::community();
    let entry = AurIndex::package(&community, &name("aurpaint")).unwrap();
    assert_eq!(entry.base, base("aurpaint"));
    assert_eq!(entry.maintainer.as_deref(), Some("alice"));
    assert_eq!(entry.votes, 42);
    assert!(!entry.out_of_date);
    assert_eq!(entry.last_modified, Some(1_700_000_000));
    assert!(AurIndex::package(&community, &name("nowhere")).is_none());
}

#[test]
fn a_package_of_a_grouped_item_is_indexed_by_its_own_facts() {
    use crate::aur::fixture::{archive, entry};
    let bin = entry("foo-bin", "Prebuilt")
        .replace("https://example.org/foo-bin", "https://example.org/foo")
        .replace(
            r#""PackageBase":"foo-bin""#,
            r#""PackageBase":"foo-binaries""#,
        )
        .replace(r#""Maintainer":"alice""#, r#""Maintainer":"carol""#)
        .replace(r#""NumVotes":42"#, r#""NumVotes":7"#)
        .replace(r#""OutOfDate":null"#, r#""OutOfDate":1705000000"#)
        .replace(
            r#""LastModified":1700000000"#,
            r#""LastModified":1710000000"#,
        );
    let community = crate::catalog::community::Community::build(
        crate::aur::archive::read(&archive(&[entry("foo", "Foo"), bin])).unwrap(),
        &"en".parse().unwrap(),
    );
    assert_eq!(community.items.len(), 1, "one item holds both variants");
    let foo = AurIndex::package(&community, &name("foo")).unwrap();
    assert_eq!(foo.base, base("foo"));
    assert_eq!(foo.maintainer.as_deref(), Some("alice"));
    let bin = AurIndex::package(&community, &name("foo-bin")).unwrap();
    assert_eq!(bin.base, base("foo-binaries"));
    assert_eq!(bin.maintainer.as_deref(), Some("carol"));
    assert_eq!(bin.votes, 7);
    assert!(bin.out_of_date);
    assert_eq!(bin.last_modified, Some(1_710_000_000));
}

#[cfg(feature = "net")]
mod net {
    use std::sync::Arc;

    use super::*;
    use crate::config::{EffectiveConfig, LockState, Problems, StoreConfig};
    use crate::net::consent::ConsentCells;
    use crate::net::error::{FetchError, Refusal as NetRefusal};
    use crate::net::fixture::{FixtureNet, Reply};
    use crate::net::request::CallKind;
    use crate::net::Net;

    const PARU: &[u8] = include_bytes!("../../../tests/fixtures/aur/snapshot/paru.tar.gz");
    const URL: &str = "https://aur.archlinux.org/cgit/aur.git/snapshot/paru.tar.gz";

    fn config(aur: bool) -> EffectiveConfig {
        let mut config = StoreConfig::default();
        config.sources.aur.enabled = aur;
        EffectiveConfig {
            config,
            locks: LockState::Free,
            problems: Problems::default(),
        }
    }

    fn fixture_net() -> Arc<FixtureNet> {
        Arc::new(
            FixtureNet::new()
                .resolve("aur.archlinux.org", &["93.184.215.14"])
                .reply(CallKind::AurSnapshot, URL, Reply::ok(PARU)),
        )
    }

    #[test]
    fn the_recorded_snapshot_is_fetched_from_the_aur_and_reviewed() {
        let bench = bench("aur-recipe-net");
        let cells = ConsentCells::new();
        cells.update(&config(true), None);
        let aur = cells.aur_enabled().unwrap();
        let fixture = fixture_net();
        let net = Net::Fixture(fixture.clone());
        let prepared = prepare_review(
            &net,
            &aur,
            &Index::default(),
            &repo(&["git", "pacman", "libalpm.so", "cargo"]),
            &bench.cache,
            &base("paru"),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(fixture.calls(), 1);
        let root = prepared.review().root();
        assert_eq!(root.name, "paru");
        assert_eq!(root.files[0].name, "PKGBUILD");
        assert_eq!(root.fetchers, [Fetcher::Cargo]);
        assert!(prepared
            .build_input(&BTreeSet::new(), &BTreeSet::new())
            .is_ok());
    }

    #[test]
    fn the_aur_switched_off_since_fetches_nothing() {
        let bench = bench("aur-recipe-net-off");
        let cells = ConsentCells::new();
        cells.update(&config(true), None);
        let aur = cells.aur_enabled().unwrap();
        cells.update(&config(false), None);
        let fixture = fixture_net();
        let error = prepare_review(
            &Net::Fixture(fixture.clone()),
            &aur,
            &Index::default(),
            &repo(&[]),
            &bench.cache,
            &base("paru"),
            &CancelToken::new(),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                PrepareError::Net {
                    error: FetchError::Refused(NetRefusal::SourceOff),
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(fixture.calls(), 0);
    }
}

#[test]
fn the_sync_repositories_are_read_from_the_users_copy() {
    use crate::backend::pacman::dbcopy::RuntimeDbCopy;
    use crate::test_support::{runtime_fixture, syncdb_root};
    let scratch = Scratch::new("aur-recipe-syncdb");
    let runtime = runtime_fixture(&scratch);
    let copy = RuntimeDbCopy::prepare(&runtime, &syncdb_root()).unwrap();
    let repos = SyncRepos::read(&copy).unwrap();
    assert!(repos.satisfies(&Depend::parse("man-db").unwrap()));
    assert!(!repos.satisfies(&Depend::parse("nowhere").unwrap()));
}

/// The review labels as the install script the file `install` names,
/// whatever its name (`foo.sh`), and no file for its name alone (an
/// unnamed `demo.install` runs nowhere).
#[test]
fn the_file_install_names_is_the_install_script_whatever_its_name() {
    use crate::ui::review::aur::model::FileKind;
    let bench = bench("aur-recipe-install-named");
    let info = srcinfo("demo", &[], &[], &["install = foo.sh"]);
    let aur = Aur::default().with(
        "demo",
        snapshot(
            &info,
            &[
                ("foo.sh", b"post_install() { :; }\n"),
                ("demo.install", b"post_install() { :; }\n"),
            ],
        ),
    );
    let prepared = prepare(&aur, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap();
    let root = prepared.review().root();
    let kinds: Vec<(&str, FileKind)> = root
        .files
        .iter()
        .map(|file| (file.name.as_str(), file.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("PKGBUILD", FileKind::Pkgbuild),
            (".SRCINFO", FileKind::Other),
            ("demo.install", FileKind::Other),
            ("foo.sh", FileKind::Install),
        ]
    );
    assert_eq!(root.recipe_refused, None);
}

/// An install script that is not text (a byte that is not UTF-8 in a
/// comment) cannot be read: its recipe is refused, whatever its name.
#[test]
fn an_install_script_that_is_not_text_refuses_its_recipe() {
    use crate::ui::review::aur::model::FileKind;
    let bench = bench("aur-recipe-install-binary");
    let info = srcinfo("demo", &[], &[], &["install = foo.dat"]);
    let aur = Aur::default().with(
        "demo",
        snapshot(
            &info,
            &[(
                "foo.dat",
                b"#!/bin/bash\n# caf\xe9\npost_install() { :; }\n",
            )],
        ),
    );
    let prepared = prepare(&aur, &Index::default(), &repo(&[]), &bench.cache, "demo").unwrap();
    let root = prepared.review().root();
    let script = root
        .files
        .iter()
        .find(|file| file.name == "foo.dat")
        .unwrap();
    assert_eq!(script.kind, FileKind::Install);
    assert!(matches!(script.body, FileBody::Binary { .. }));
    assert_eq!(root.recipe_refused, Some(Refusal::InstallNotText));
}
