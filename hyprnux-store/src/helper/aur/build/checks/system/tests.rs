use serde_json::json;

use super::*;
use crate::aurcheck::answer::{Capped, Relation};
use crate::ident::{GitRef, SourceSum};
use crate::test_support::Scratch;
use crate::url::PublicUrl;

fn url(text: &str) -> PublicUrl {
    PublicUrl::try_from(text.to_string()).unwrap()
}

fn local(name: &str) -> SourceAnswer {
    SourceAnswer::Local {
        name: name.parse().unwrap(),
    }
}

fn https(name: &str, sum: Option<SourceSum>) -> SourceAnswer {
    SourceAnswer::Https {
        name: name.parse().unwrap(),
        url: url(&format!("https://example.org/{name}")),
        sum,
    }
}

fn git(name: &str, signed: bool) -> SourceAnswer {
    SourceAnswer::Git {
        name: name.parse().unwrap(),
        url: url(&format!("https://example.org/{name}.git")),
        fragment: GitRef::Tag("v1".parse().unwrap()),
        signed,
    }
}

fn unsupported(why: UnsupportedSource) -> SourceAnswer {
    SourceAnswer::Unsupported { why }
}

fn answer(arch: &[&str], sources: Vec<SourceAnswer>, needs: &[&str]) -> SrcinfoAnswer {
    SrcinfoAnswer {
        pkgbase: "foo".parse().unwrap(),
        version: "1:1.2-3".parse().unwrap(),
        pkgnames: Capped::new(vec!["foo".parse().unwrap(), "foo-docs".parse().unwrap()]).unwrap(),
        arch: Capped::new(arch.iter().map(|a| a.parse().unwrap()).collect()).unwrap(),
        sources: Capped::new(sources).unwrap(),
        needs: Capped::new(needs.iter().map(|n| Relation::parse(n).unwrap()).collect()).unwrap(),
        validpgpkeys: false,
        installs: Capped::new(vec![]).unwrap(),
    }
}

fn refusal(got: Result<Announced, Stop>) -> (AurRefusalCode, Option<AurReason>, Option<u32>) {
    match got {
        Err(Stop::Refused(refusal)) => (refusal.code, refusal.detail.reason, refusal.detail.source),
        other => panic!("{other:?}"),
    }
}

fn check(
    reason: AurReason,
    source: Option<u32>,
) -> (AurRefusalCode, Option<AurReason>, Option<u32>) {
    (AurRefusalCode::BuildCheck, Some(reason), source)
}

#[test]
fn an_answer_becomes_the_announced_sources_in_their_order() {
    let sum = Some(SourceSum::Sha256([7; 32]));
    let got = announced_of(answer(
        &["x86_64"],
        vec![
            local("fix.patch"),
            https("a.tar.gz", sum),
            https("b.tar.gz", None),
            git("foo", false),
        ],
        &["glibc>=2.40", "cargo", "nodejs", "cargo-edit"],
    ))
    .unwrap();
    assert_eq!(got.base.as_str(), "foo");
    assert_eq!(got.version.as_str(), "1:1.2-3");
    assert_eq!(got.pkgnames.len(), 2);
    assert!(got.builds_here);
    let kinds: Vec<_> = got
        .sources
        .iter()
        .map(|s| (s.index, s.kind.clone()))
        .collect();
    assert_eq!(
        kinds,
        [
            (
                0,
                AnnouncedKind::Local {
                    name: "fix.patch".parse().unwrap()
                }
            ),
            (
                1,
                AnnouncedKind::File {
                    name: "a.tar.gz".parse().unwrap(),
                    url: url("https://example.org/a.tar.gz"),
                    sum,
                }
            ),
            (
                2,
                AnnouncedKind::File {
                    name: "b.tar.gz".parse().unwrap(),
                    url: url("https://example.org/b.tar.gz"),
                    sum: None,
                }
            ),
            (
                3,
                AnnouncedKind::Git {
                    name: "foo".parse().unwrap(),
                    url: url("https://example.org/foo.git"),
                    fragment: GitRef::Tag("v1".parse().unwrap()),
                }
            ),
        ]
    );
    assert_eq!(got.needs.len(), 4);
    // By exact package name: `cargo-edit` is not cargo.
    assert_eq!(got.fetchers, [Fetcher::Cargo, Fetcher::Nodejs]);
}

#[test]
fn it_builds_here_only_for_x86_64_or_any() {
    for (arch, here) in [
        (&["x86_64"][..], true),
        (&["any"], true),
        (&["aarch64", "x86_64"], true),
        (&["aarch64"], false),
        (&["armv7h", "i686"], false),
    ] {
        let got = announced_of(answer(arch, vec![], &[])).unwrap();
        assert_eq!(got.builds_here, here, "{arch:?}");
    }
}

#[test]
fn each_source_rule_refuses_at_its_source() {
    use UnsupportedSource::{FileName, Fragment, Scheme, Url};
    for (bad, reason) in [
        (unsupported(Scheme), AurReason::UnsupportedSource),
        (unsupported(Url), AurReason::UnsupportedSource),
        (unsupported(FileName), AurReason::UnsupportedSource),
        (unsupported(Fragment), AurReason::GitFragment),
        (git("bar", true), AurReason::SignedSource),
    ] {
        let got = announced_of(answer(
            &["x86_64"],
            vec![local("ok.patch"), bad.clone()],
            &[],
        ));
        assert_eq!(refusal(got), check(reason, Some(1)), "{bad:?}");
    }
}

#[test]
fn validpgpkeys_refuses_whatever_the_sources() {
    let mut signed = answer(&["x86_64"], vec![local("ok.patch")], &[]);
    signed.validpgpkeys = true;
    assert_eq!(
        refusal(announced_of(signed)),
        check(AurReason::SignedSource, None)
    );
}

/// makepkg saves each source under its name: two of one name would leave
/// one, so the second refuses.
#[test]
fn two_sources_of_one_name_refuse_at_the_second() {
    for twice in [
        vec![local("a"), https("b", None), https("a", None)],
        vec![https("b", None), git("c", false), git("b", false)],
    ] {
        assert_eq!(
            refusal(announced_of(answer(&["x86_64"], twice, &[]))),
            check(AurReason::UnsupportedSource, Some(2))
        );
    }
}

#[test]
fn at_most_32_remote_sources_a_node() {
    let remote = |count: usize| {
        let mut sources: Vec<_> = (0..count)
            .map(|i| https(&format!("f{i}.tar.gz"), None))
            .collect();
        // Local files do not count.
        sources.push(local("a.patch"));
        sources.push(local("b.patch"));
        answer(&["x86_64"], sources, &[])
    };
    assert_eq!(
        announced_of(remote(REMOTE_SOURCES_MAX))
            .unwrap()
            .remote()
            .count(),
        REMOTE_SOURCES_MAX
    );
    assert_eq!(
        refusal(announced_of(remote(REMOTE_SOURCES_MAX + 1))),
        check(AurReason::TooManySources, None)
    );
}

// --- through fake-systemd-run --pipe -----------------------------------------

/// A sandbox with `fake-systemd-run` as its `systemd-run`, `fake-systemctl`
/// as its `systemctl` (each run's service is settled), and `fake/`.
/// The sandbox `base` as the helper's root.
fn root(base: &std::path::Path) -> HelperRoot {
    HelperRoot::sandbox(base, rustix::process::geteuid().as_raw()).unwrap()
}

fn build_id() -> BuildId {
    BuildId::new("0123456789abcdef0123456789abcdef".parse().unwrap()).unwrap()
}

fn node(n: usize) -> NodeIndex {
    NodeIndex::new(n).unwrap()
}

fn stand_in() -> Scratch {
    let base = Scratch::new("aur-system-checks");
    let bin = base.path().join("usr/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    // Hard links, so no test holds a stand-in open for writing.
    for (fake, program) in [
        ("fake-systemd-run", "systemd-run"),
        ("fake-systemctl", "systemctl"),
    ] {
        crate::test_support::place_fixture(fixtures.join(fake), bin.join(program));
    }
    std::fs::create_dir(base.path().join("fake")).unwrap();
    base
}

fn line(answer: &SrcinfoAnswer) -> Vec<u8> {
    let mut line = serde_json::to_vec(answer).unwrap();
    line.push(b'\n');
    line
}

/// Run k prints `stdout` and exits with `status`, in the checker's place.
fn script(base: &Scratch, k: u32, stdout: &[u8], status: i32) {
    let fake = base.path().join("fake");
    std::fs::write(fake.join(format!("check-{k}.stdout")), stdout).unwrap();
    std::fs::write(fake.join(format!("check-{k}.status")), status.to_string()).unwrap();
}

#[test]
fn srcinfo_runs_the_checker_and_reads_its_answer_again() {
    let base = stand_in();
    let good = answer(
        &["x86_64"],
        vec![local("a.patch"), https("b.tar.gz", None)],
        &[],
    );
    script(&base, 0, &line(&good), 0);
    // A lying checker: a source rule still applies to what it answered.
    let mut lying = good.clone();
    lying.validpgpkeys = true;
    script(&base, 1, &line(&lying), 0);
    // A failing one, and one whose answer does not read.
    script(&base, 2, &line(&good), 3);
    let mut value: serde_json::Value = serde_json::from_slice(&line(&good)).unwrap();
    value["more"] = json!(1);
    script(&base, 3, &serde_json::to_vec(&value).unwrap(), 0);
    value = serde_json::from_slice(&line(&good)).unwrap();
    value["sources"][1]["url"] = json!("http://example.org/b.tar.gz");
    script(&base, 4, &serde_json::to_vec(&value).unwrap(), 0);

    // The checker's sandbox exit.
    script(&base, 5, b"", 7);

    let exec = Exec::stand_in(base.path());
    let root = root(base.path());
    let mut checks = SystemChecks::new(&exec, &root, build_id());
    let got = checks.srcinfo(node(0), b"pkgbase = foo\n").unwrap();
    assert_eq!(got, announced_of(good).unwrap());
    assert_eq!(
        refusal(checks.srcinfo(node(0), b"x")),
        check(AurReason::SignedSource, None)
    );
    for k in 2..=4 {
        assert_eq!(
            refusal(checks.srcinfo(node(0), b"x")),
            check(AurReason::Checker, None),
            "run {k}"
        );
    }
    assert_eq!(
        refusal(checks.srcinfo(node(0), b"x")),
        check(AurReason::CheckerSandbox, None)
    );
}

/// A run without an answer keeps its stderr, cut and stripped, in the
/// one diagnosis file under its closed header (the build, the node, the
/// unit, how it ended); the refusal holds none of it.
#[test]
fn a_failed_run_keeps_its_stderr_for_diagnosis_only() {
    use std::os::unix::fs::PermissionsExt;
    let base = stand_in();
    let folder = base.path().join("var/lib/hyprnux-store/aurbuild");
    std::fs::create_dir_all(&folder).unwrap();
    for dir in ["var", "var/lib", "var/lib/hyprnux-store"] {
        let path = base.path().join(dir);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let fake = base.path().join("fake");
    std::fs::write(fake.join("check-0.status"), "1").unwrap();
    std::fs::write(
        fake.join("check-0.stderr"),
        b"Failed to start transient service unit: \x1b[31mInvalid\x1b[0m\x07 \xff\n",
    )
    .unwrap();

    let exec = Exec::stand_in(base.path());
    let root = root(base.path());
    let mut checks = SystemChecks::new(&exec, &root, build_id());
    let refused = checks.srcinfo(node(2), b"x");
    let Err(Stop::Refused(refusal)) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(
        *refusal,
        AurRefusal {
            code: AurRefusalCode::BuildCheck,
            detail: AurDetail {
                reason: Some(AurReason::Checker),
                ..AurDetail::default()
            },
        }
    );
    let wire = serde_json::to_string(&refusal).unwrap();
    assert!(
        !wire.contains("Invalid") && !wire.contains("transient"),
        "{wire}"
    );

    let kept = folder.join("checker-last.stderr");
    let meta = std::fs::symlink_metadata(&kept).unwrap();
    assert!(meta.is_file());
    assert_eq!(meta.permissions().mode() & 0o7777, 0o600);
    let text = std::fs::read_to_string(&kept).unwrap();
    let unit = checks.id.clone().unwrap();
    assert_eq!(
        text,
        format!(
            "hyprnux-store: a checker run without an answer\n\
             build: 0123456789abcdef0123456789abcdef\nnode: 2\n\
             unit: hyprnux-store-check-{unit}-0.service\nmode: srcinfo\n\
             ended: systemd-run refused the unit (rc 1)\ntime: {}\n\
             --- its stderr (untrusted) ---\n\
             Failed to start transient service unit: [31mInvalid[0m \u{fffd}\n",
            text.lines().nth(6).unwrap().strip_prefix("time: ").unwrap(),
        )
    );
    // Only the file: no temporary one left.
    let names: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["checker-last.stderr"]);
}

/// A runner that starts nothing refuses the check: it never answers in
/// the checker's place.
#[test]
fn no_checker_no_answer() {
    for exec in [
        Exec::Refuse,
        Exec::stand_in(Scratch::new("aur-no-checker").path()),
    ] {
        let root = root(Scratch::new("aur-no-checker-root").path());
        let mut checks = SystemChecks::new(&exec, &root, build_id());
        assert_eq!(
            refusal(checks.srcinfo(node(0), b"pkgbase = foo\n")),
            check(AurReason::Checker, None)
        );
    }
}

/// Each run is a unit of its own: a new number, and a new id once the
/// numbers of one are used up.
#[test]
fn runs_take_new_unit_names() {
    let exec = Exec::Refuse;
    let sandbox = Scratch::new("aur-checks-root");
    let root = root(sandbox.path());
    let mut checks = SystemChecks::new(&exec, &root, build_id());
    let (first, k0) = checks.next_run().unwrap();
    let (same, k1) = checks.next_run().unwrap();
    assert_eq!((k0, k1), (0, 1));
    assert_eq!(first, same);
    checks.k = CHECKER_RUNS_MAX - 1;
    assert_eq!(
        checks.next_run().unwrap(),
        (first.clone(), CHECKER_RUNS_MAX - 1)
    );
    let (next, k) = checks.next_run().unwrap();
    assert_eq!(k, 0);
    assert_ne!(next, first);
}

/// `package` opens the file itself, never through a link, and refuses
/// before any run when it cannot.
#[test]
fn package_never_follows_a_link() {
    let dir = Scratch::new("aur-package-link");
    std::fs::write(dir.path().join("real"), b"x").unwrap();
    std::os::unix::fs::symlink("real", dir.path().join("foo-1-1-x86_64.pkg.tar.zst")).unwrap();
    let built = std::fs::File::open(dir.path()).unwrap();
    let exec = Exec::Refuse;
    let sandbox = Scratch::new("aur-checks-root");
    let root = root(sandbox.path());
    let mut checks = SystemChecks::new(&exec, &root, build_id());
    let file: PackageFileName = "foo-1-1-x86_64.pkg.tar.zst".parse().unwrap();
    use std::os::fd::AsFd;
    assert!(matches!(
        checks.package(node(0), built.as_fd(), &file),
        Err(Stop::Internal(_))
    ));
    assert_eq!(checks.k, 0, "no run was taken");
}
