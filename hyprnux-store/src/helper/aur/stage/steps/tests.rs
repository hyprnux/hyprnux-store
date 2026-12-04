use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use sha2::{Digest, Sha256};

use super::*;
use crate::helper::aur::net::netlink::{Addr, Link, Route};
use crate::helper::aur::stage::argv::{Output, Program, User};
use crate::helper::aur::stage::StageExit;
use crate::ident::Sha256Hex;
use crate::test_support::Scratch;

const COMMIT: &str = "1111111111111111111111111111111111111111";
const TREE: &str = "2222222222222222222222222222222222222222";
const PICKED: &str = "0 524288 65536\n";
const IDENTITY: &str = "0 0 4294967295\n";
const PACKAGE: &str = "foo-1-1-x86_64.pkg.tar.zst";

fn sum(bytes: &[u8]) -> String {
    Sha256Hex::from_bytes(Sha256::digest(bytes).into()).to_hex()
}

fn lo_only() -> Dump {
    Dump {
        links: vec![Link {
            index: 1,
            name: "lo".into(),
            flags: 1,
        }],
        addrs: vec![Addr {
            family: 2,
            prefix_len: 8,
            index: 1,
            address: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            local: None,
        }],
        routes: vec![Route {
            family: 2,
            kind: 2,
            table: 255,
            dst: Some((IpAddr::V4(Ipv4Addr::LOCALHOST), 8)),
            oifs: vec![1],
        }],
    }
}

/// Records every system call of the stage; answers each program as a
/// well-behaved one would, writing the files it would write. `fail` makes
/// every call whose argv holds one of its words exit 1; `answers`
/// replaces the output of a call whose argv holds the word.
struct Fake {
    tree: Tree,
    uid_map: String,
    cookie: NetnsCookie,
    dump: Dump,
    events: Vec<String>,
    fail: Vec<String>,
    answers: Vec<(String, String)>,
    /// `git init` of a mirror makes no folder.
    lose_mirror: bool,
    /// Run on the tree when `SRCDEST` is remounted, once it is filled.
    on_noexec: Option<fn(&Path)>,
}

impl Fake {
    fn new(tree: &Tree, uid_map: &str) -> Self {
        Self {
            tree: tree.clone(),
            uid_map: uid_map.into(),
            cookie: NetnsCookie::of(41),
            dump: lo_only(),
            events: Vec::new(),
            fail: Vec::new(),
            answers: Vec::new(),
            lose_mirror: false,
            on_noexec: None,
        }
    }

    fn runs(&self) -> Vec<String> {
        self.events
            .iter()
            .filter(|event| event.starts_with("run "))
            .cloned()
            .collect()
    }

    fn ran(&self, word: &str) -> bool {
        self.runs().iter().any(|run| run.contains(word))
    }

    fn write(&self, path: &str, bytes: &[u8]) {
        fs::write(self.tree.path(path), bytes).unwrap();
    }
}

impl Sys for Fake {
    fn uid_map(&mut self) -> Result<String, StageError> {
        Ok(self.uid_map.clone())
    }

    fn network(&mut self) -> Result<(NetnsCookie, Dump), StageError> {
        self.events.push("network".into());
        Ok((self.cookie, self.dump.clone()))
    }

    fn run(&mut self, call: &Call) -> Result<Ran, StageError> {
        let line = call.argv().join(" ");
        self.events.push(format!("run {line}"));
        if self.fail.iter().any(|word| line.contains(word.as_str())) {
            return Ok(Ran {
                ok: false,
                stdout: Vec::new(),
            });
        }
        if let Some((_, answer)) = self.answers.iter().find(|(word, _)| line.contains(word)) {
            return Ok(Ran {
                ok: true,
                stdout: answer.clone().into_bytes(),
            });
        }
        let arg_after = |flag: &str| {
            let at = call.args.iter().position(|arg| arg == flag).unwrap();
            call.args[at + 1].clone()
        };
        let mut stdout = String::new();
        match call.program {
            Program::Curl => self.write(&arg_after("--output"), b"tarball"),
            Program::Git if call.args.contains(&"bundle".to_string()) => {
                self.write(&arg_after("--quiet"), b"bundle")
            }
            Program::Git if line.ends_with("^{commit}") => stdout = format!("{COMMIT}\n"),
            Program::Git if line.ends_with("^{tree}") => stdout = format!("{TREE}\n"),
            Program::Git if line.contains("--merged=") => {
                stdout = "refs/tags/v1\nrefs/tags/odd~name\n".into()
            }
            Program::Git if line.contains("--no-merged=") => {}
            Program::Git if line.contains("for-each-ref") => {
                stdout = "refs/heads/main\nrefs/tags/v1\n".into()
            }
            Program::Git if line.ends_with("symbolic-ref HEAD") => {
                stdout = "refs/heads/main\n".into()
            }
            Program::Git if line.contains("init --quiet --bare /build/srcdest/") => {
                if !self.lose_mirror {
                    let dir = call.args.last().unwrap();
                    fs::create_dir(self.tree.path(dir)).unwrap();
                }
            }
            Program::Makepkg if call.args == ["--printsrcinfo"] => {
                stdout = "pkgbase = foo\n".into()
            }
            Program::Makepkg => self.write(&format!("{PKGDEST}/{PACKAGE}"), b"package"),
            _ => {}
        }
        if let Output::Capture(max) = call.output {
            assert!(stdout.len() as u64 <= max);
        } else {
            assert!(stdout.is_empty(), "{line}");
        }
        Ok(Ran {
            ok: true,
            stdout: stdout.into_bytes(),
        })
    }

    fn chown_build(&mut self, path: &str) -> Result<(), StageError> {
        self.events.push(format!("chown {path}"));
        Ok(())
    }

    fn kill_others(&mut self) -> Result<(), StageError> {
        self.events.push("kill".into());
        Ok(())
    }

    fn bind_self(&mut self, path: &str) -> Result<(), StageError> {
        self.events.push(format!("bind {path}"));
        Ok(())
    }

    fn remount_ro(&mut self, path: &str) -> Result<(), StageError> {
        self.events.push(format!("ro {path}"));
        Ok(())
    }

    fn remount_noexec(&mut self, path: &str) -> Result<(), StageError> {
        self.events.push(format!("noexec {path}"));
        if let Some(spoil) = self.on_noexec {
            spoil(&self.tree.path("/"));
        }
        Ok(())
    }
}

/// A container's root: `/hyprnux` with the plan, `/build`, `/etc`.
fn sandbox(label: &str, plan: &str) -> (Scratch, Tree) {
    let scratch = Scratch::new(label);
    let root = scratch.path();
    for dir in ["hyprnux", "build", "etc"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    fs::write(root.join("hyprnux/plan.json"), plan).unwrap();
    let tree = Tree::new(root);
    (scratch, tree)
}

fn read(root: &Path, path: &str) -> Vec<u8> {
    fs::read(root.join(path)).unwrap()
}

// --- the namespace rules -------------------------------------------------

#[test]
fn init_writes_the_account_then_runs_its_three_calls_as_root() {
    let (scratch, tree) = sandbox("stage-init", r#"{"step":"init"}"#);
    let mut sys = Fake::new(&tree, IDENTITY);
    run(&mut sys, &tree).unwrap();
    assert_eq!(
        sys.runs(),
        [
            "run /usr/bin/pacman-key --init",
            "run /usr/bin/pacman-key --populate archlinux",
            "run /usr/bin/systemd-sysusers /etc/sysusers.d/hyprnux-aurbuild.conf",
        ]
    );
    assert_eq!(
        read(scratch.path(), "etc/sysusers.d/hyprnux-aurbuild.conf"),
        b"g aurbuild 1000\n\
          u! aurbuild 1000:aurbuild \"Hyprnux AUR build\" /build/home /usr/bin/nologin\n"
    );
    sys.fail.push("--populate".into());
    let (_scratch, tree) = sandbox("stage-init-fail", r#"{"step":"init"}"#);
    sys.tree = tree.clone();
    assert!(matches!(
        run(&mut sys, &tree),
        Err(StageError::StepFailed(_))
    ));
}

#[test]
fn a_signed_step_refuses_a_user_namespace_or_an_untrusted_bind() {
    let prep = r#"{"step":"prep","packages":["gcc"]}"#;
    let (_scratch, tree) = sandbox("stage-signed-userns", prep);
    let mut sys = Fake::new(&tree, PICKED);
    assert!(matches!(run(&mut sys, &tree), Err(StageError::Userns(_))));
    assert!(sys.runs().is_empty());

    for bind in UNTRUSTED_BINDS {
        let (scratch, tree) = sandbox("stage-signed-bind", prep);
        fs::create_dir(scratch.path().join(bind.trim_start_matches('/'))).unwrap();
        let mut sys = Fake::new(&tree, IDENTITY);
        assert_eq!(
            run(&mut sys, &tree),
            Err(StageError::UntrustedBind(bind.to_string()))
        );
        assert!(sys.runs().is_empty());
    }

    let (_scratch, tree) = sandbox("stage-prep", prep);
    let mut sys = Fake::new(&tree, IDENTITY);
    run(&mut sys, &tree).unwrap();
    assert_eq!(
        sys.runs(),
        ["run /usr/bin/pacman --noconfirm --noprogressbar -S --needed --asdeps -- gcc"]
    );

    // No repository dependency: the tree, and no pacman run.
    let (_scratch, tree) = sandbox("stage-prep-none", r#"{"step":"prep","packages":[]}"#);
    let mut sys = Fake::new(&tree, IDENTITY);
    run(&mut sys, &tree).unwrap();
    assert!(sys.runs().is_empty());
}

#[test]
fn a_contained_step_refuses_without_its_picked_range() {
    let (_scratch, tree) = sandbox("stage-contained", &fetch_plan());
    for map in [IDENTITY, "0 1000 65536\n", "0 524288 65535\n"] {
        let mut sys = Fake::new(&tree, map);
        assert!(
            matches!(run(&mut sys, &tree), Err(StageError::Userns(_))),
            "{map}"
        );
        assert!(sys.events.is_empty());
    }
}

#[test]
fn a_bad_plan_runs_nothing() {
    for plan in ["", "{}", r#"{"step":"init","x":1}"#, "not json"] {
        let (_scratch, tree) = sandbox("stage-plan", plan);
        let mut sys = Fake::new(&tree, IDENTITY);
        assert!(matches!(run(&mut sys, &tree), Err(StageError::Plan(_))));
        assert!(sys.events.is_empty());
    }
    let (scratch, tree) = sandbox("stage-plan-link", "");
    fs::remove_file(scratch.path().join("hyprnux/plan.json")).unwrap();
    fs::write(scratch.path().join("real.json"), r#"{"step":"init"}"#).unwrap();
    std::os::unix::fs::symlink(
        scratch.path().join("real.json"),
        scratch.path().join("hyprnux/plan.json"),
    )
    .unwrap();
    let mut sys = Fake::new(&tree, IDENTITY);
    assert!(run(&mut sys, &tree).is_err());
    assert!(sys.events.is_empty());
}

// --- Fetch ----------------------------------------------------------------

fn fetch_plan() -> String {
    r#"{"step":"fetch","sources":[
        {"index":0,"url":"https://example.org/foo-1.tar.gz","git":null},
        {"index":1,"url":"https://example.org/foo.git","git":{"kind":"tag","value":"v1"}}]}"#
        .into()
}

#[test]
fn fetch_runs_curl_and_the_git_sequence_as_the_build_account_then_exports() {
    let (scratch, tree) = sandbox("stage-fetch", &fetch_plan());
    let mut sys = Fake::new(&tree, PICKED);
    run(&mut sys, &tree).unwrap();
    let git = "run /usr/bin/git -c protocol.allow=never -c protocol.https.allow=always \
               -c http.followRedirects=false -c transfer.fsckObjects=true \
               -c core.hooksPath=/dev/null -c submodule.recurse=false -c credential.helper=";
    let repo = "--git-dir=/build/git/repo-1";
    assert_eq!(
        sys.runs(),
        [
            "run /usr/bin/curl -q --globoff --proto =https --proto-redir =https --tlsv1.2 \
             --fail --location --max-redirs 10 --max-filesize 2147483648 \
             --connect-timeout 30 --speed-limit 1024 --speed-time 120 --no-progress-meter \
             --output /build/fetch/file-0 -- https://example.org/foo-1.tar.gz"
                .to_string(),
            format!("{git} init --quiet --bare /build/git/repo-1"),
            format!(
                "{git} {repo} fetch --quiet --tags --no-recurse-submodules -- \
                 https://example.org/foo.git +refs/tags/v1:refs/hyprnux/fetched"
            ),
            format!(
                "{git} {repo} rev-parse --verify --end-of-options refs/hyprnux/fetched^{{commit}}"
            ),
            format!("{git} {repo} rev-parse --verify --end-of-options {COMMIT}^{{tree}}"),
            format!("{git} {repo} for-each-ref --format=%(refname) --merged={COMMIT} refs/tags"),
            // The tag whose name is not a plain ref name stays out.
            format!(
                "{git} {repo} bundle create --quiet /build/fetch/bundle-1 \
                 refs/hyprnux/fetched refs/tags/v1"
            ),
        ]
    );
    let export = scratch.path().join("hyprnux/export");
    let mut names: Vec<String> = fs::read_dir(&export)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["bundle-1", "commit-1", "file-0", "tree-1"]);
    assert_eq!(read(&export, "commit-1"), COMMIT.as_bytes());
    assert_eq!(read(&export, "tree-1"), TREE.as_bytes());
    assert_eq!(read(&export, "file-0"), b"tarball");
    // The copies are made once nothing of the build account's runs.
    let kill = sys.events.iter().position(|e| e == "kill").unwrap();
    assert!(sys.events[kill + 1..]
        .iter()
        .all(|e| !e.starts_with("run ")));
    for chown in [
        "chown /build/home",
        "chown /build/fetch",
        "chown /build/git",
    ] {
        assert!(sys.events.contains(&chown.to_string()), "{chown}");
    }
}

#[test]
fn every_fetch_call_runs_as_the_build_account_with_its_environment_set_whole() {
    let index = 3;
    let url: super::super::plan::HttpsUrl =
        "https://example.org/x.git".to_string().try_into().unwrap();
    let commit: crate::ident::GitObjectId = COMMIT.parse().unwrap();
    for call in [
        argv::curl(index, &url),
        argv::git_init_fetch_repo(index),
        argv::git_fetch(index, &url, &GitRef::Default),
        argv::git_fetch_rev_parse(index, "x"),
        argv::git_merged_tags(index, &commit),
        argv::git_bundle(index, &[]),
    ] {
        assert_eq!(call.user, User::Build, "{:?}", call.argv());
        assert_eq!(call.env, argv::fetch_env());
        let names: Vec<&str> = call.env.iter().map(|(name, _)| *name).collect();
        for proxy in ["http_proxy", "https_proxy", "HTTPS_PROXY", "ALL_PROXY"] {
            assert!(!names.contains(&proxy));
        }
    }
}

#[test]
fn a_failed_download_clone_or_wrong_commit_refuses() {
    for (word, why) in [
        ("curl", StageError::FetchFailed(0)),
        (
            "init --quiet --bare /build/git",
            StageError::GitFetchFailed(1),
        ),
        (" fetch --quiet", StageError::GitFetchFailed(1)),
        ("bundle create", StageError::GitFetchFailed(1)),
        ("--merged=", StageError::GitFetchFailed(1)),
    ] {
        let (_scratch, tree) = sandbox("stage-fetch-fail", &fetch_plan());
        let mut sys = Fake::new(&tree, PICKED);
        sys.fail.push(word.into());
        assert_eq!(run(&mut sys, &tree), Err(why), "{word}");
    }
    // `commit=` names another commit than the fetched one.
    let other = "3333333333333333333333333333333333333333";
    let plan = fetch_plan().replace(
        r#"{"kind":"tag","value":"v1"}"#,
        &format!(r#"{{"kind":"commit","value":"{other}"}}"#),
    );
    let (_scratch, tree) = sandbox("stage-fetch-commit", &plan);
    let mut sys = Fake::new(&tree, PICKED);
    assert_eq!(run(&mut sys, &tree), Err(StageError::GitFetchFailed(1)));
    assert!(sys.ran(&format!("+{other}:refs/hyprnux/fetched")));
    // An answer that is not an object name.
    let (_scratch, tree) = sandbox("stage-fetch-answer", &fetch_plan());
    let mut sys = Fake::new(&tree, PICKED);
    sys.answers.push(("^{tree}".into(), "abc\n".into()));
    assert_eq!(run(&mut sys, &tree), Err(StageError::GitFetchFailed(1)));
}

// --- Evaluate ---------------------------------------------------------------

const PKGBUILD: &[u8] = b"pkgname=foo\n";

fn evaluate_plan(network: &str) -> String {
    format!(
        r#"{{"step":"evaluate","recipe":[{{"name":"PKGBUILD","sha256":"{}"}}],"network":{network}}}"#,
        sum(PKGBUILD)
    )
}

const OFFLINE: &str = r#"{"fetch_cookie":40,"optin_cookie":null}"#;

fn with_recipe(scratch: &Scratch) {
    let recipe = scratch.path().join("hyprnux/recipe");
    fs::create_dir(&recipe).unwrap();
    fs::write(recipe.join("PKGBUILD"), PKGBUILD).unwrap();
}

#[test]
fn evaluate_checks_the_network_first_then_exports_the_srcinfo() {
    let (scratch, tree) = sandbox("stage-evaluate", &evaluate_plan(OFFLINE));
    with_recipe(&scratch);
    let mut sys = Fake::new(&tree, PICKED);
    run(&mut sys, &tree).unwrap();
    assert_eq!(sys.events[0], "network");
    assert_eq!(sys.runs(), ["run /usr/bin/makepkg --printsrcinfo"]);
    // makepkg checks `SRCDEST` is the build account's even here.
    let chowned = sys.events.iter().position(|e| e == "chown /build/srcdest");
    let makepkg = sys.events.iter().position(|e| e.contains("makepkg"));
    assert!(chowned.is_some() && chowned < makepkg, "{:?}", sys.events);
    let srcdest = fs::symlink_metadata(scratch.path().join("build/srcdest")).unwrap();
    assert!(srcdest.is_dir());
    assert_eq!(srcdest.mode() & 0o7777, 0o755);
    assert_eq!(
        read(scratch.path(), "hyprnux/export/srcinfo"),
        b"pkgbase = foo\n"
    );
    assert_eq!(read(scratch.path(), "build/recipe/PKGBUILD"), PKGBUILD);
    let call = argv::makepkg_printsrcinfo();
    assert_eq!(
        (call.user, call.cwd, call.output),
        (User::Build, "/build/recipe", Output::Capture(256 << 10))
    );
}

#[test]
fn evaluate_in_the_fetch_namespace_or_with_a_link_runs_nothing() {
    let mut extra = lo_only();
    extra.links.push(Link {
        index: 2,
        name: "eth0".into(),
        flags: 1,
    });
    let mut default_route = lo_only();
    default_route.routes.push(Route {
        family: 2,
        kind: 1,
        table: 254,
        dst: None,
        oifs: vec![1],
    });
    for (cookie, dump) in [(40, lo_only()), (41, extra), (41, default_route)] {
        let (scratch, tree) = sandbox("stage-evaluate-net", &evaluate_plan(OFFLINE));
        with_recipe(&scratch);
        let mut sys = Fake::new(&tree, PICKED);
        sys.cookie = NetnsCookie::of(cookie);
        sys.dump = dump;
        assert!(matches!(run(&mut sys, &tree), Err(StageError::Network(_))));
        assert_eq!(sys.events, ["network"]);
        assert!(!scratch.path().join("hyprnux/export").exists());
    }
}

#[test]
fn a_recipe_that_is_not_the_reviewed_one_never_reaches_makepkg() {
    let (scratch, tree) = sandbox("stage-evaluate-changed", &evaluate_plan(OFFLINE));
    with_recipe(&scratch);
    fs::write(scratch.path().join("hyprnux/recipe/PKGBUILD"), b"evil").unwrap();
    let mut sys = Fake::new(&tree, PICKED);
    assert_eq!(
        run(&mut sys, &tree),
        Err(StageError::RecipeChanged("PKGBUILD".into()))
    );
    assert!(sys.runs().is_empty());

    let (scratch, tree) = sandbox("stage-evaluate-extra", &evaluate_plan(OFFLINE));
    with_recipe(&scratch);
    fs::write(scratch.path().join("hyprnux/recipe/extra.sh"), b"x").unwrap();
    let mut sys = Fake::new(&tree, PICKED);
    assert!(matches!(
        run(&mut sys, &tree),
        Err(StageError::RecipeChanged(_))
    ));
    assert!(sys.runs().is_empty());
}

// --- Build ------------------------------------------------------------------

const TARBALL: &[u8] = b"tarball";
const BUNDLE: &[u8] = b"bundle";

fn build_plan(network: &str) -> String {
    format!(
        r#"{{"step":"build","recipe":[{{"name":"PKGBUILD","sha256":"{}"}}],"network":{network},
        "sources":[{{"kind":"file","name":"foo-1.tar.gz","sha256":"{}"}},
          {{"kind":"git","index":1,"dir":"foo","url":"https://example.org/foo.git",
            "fragment":{{"kind":"default"}},"commit":"{COMMIT}","tree":"{TREE}",
            "bundle_sha256":"{}"}}],
        "aur_deps":["libfoo-1-1-x86_64.pkg.tar.zst"],"jobs":3,"ignore_arch":false}}"#,
        sum(PKGBUILD),
        sum(TARBALL),
        sum(BUNDLE)
    )
}

fn build_sandbox(label: &str, network: &str) -> (Scratch, Tree) {
    build_sandbox_of(label, &build_plan(network))
}

fn build_sandbox_of(label: &str, plan: &str) -> (Scratch, Tree) {
    let (scratch, tree) = sandbox(label, plan);
    with_recipe(&scratch);
    let src = scratch.path().join("hyprnux/src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("foo-1.tar.gz"), TARBALL).unwrap();
    fs::write(src.join("bundle-1"), BUNDLE).unwrap();
    (scratch, tree)
}

#[test]
fn build_runs_its_seven_parts_in_order() {
    let (scratch, tree) = build_sandbox("stage-build", OFFLINE);
    let mut sys = Fake::new(&tree, PICKED);
    run(&mut sys, &tree).unwrap();
    let mirror = "run /usr/bin/git --git-dir=/build/srcdest/foo";
    let order: Vec<String> = sys
        .events
        .iter()
        .filter(|event| !event.starts_with("chown "))
        .cloned()
        .collect();
    assert_eq!(
        order,
        [
            "network".to_string(),
            "run /usr/bin/pacman --noconfirm --noprogressbar -U --asdeps -- \
             /hyprnux/aurdeps/libfoo-1-1-x86_64.pkg.tar.zst"
                .into(),
            "kill".into(),
            "run /usr/bin/git init --quiet --bare /build/srcdest/foo".into(),
            format!(
                "{mirror} fetch --quiet --no-recurse-submodules -- /hyprnux/src/bundle-1 \
                 refs/hyprnux/fetched:refs/heads/main refs/tags/*:refs/tags/*"
            ),
            format!("{mirror} symbolic-ref HEAD refs/heads/main"),
            format!("{mirror} config remote.origin.url https://example.org/foo.git"),
            "bind /hyprnux/export".into(),
            "ro /".into(),
            "bind /build/srcdest".into(),
            "noexec /build/srcdest".into(),
            "bind /build/srcdest/foo".into(),
            "ro /build/srcdest/foo".into(),
            format!("{mirror} for-each-ref --format=%(refname)"),
            format!("{mirror} for-each-ref --format=%(refname) --no-merged={COMMIT}"),
            format!("{mirror} symbolic-ref HEAD"),
            format!("{mirror} rev-parse --verify --end-of-options HEAD^{{commit}}"),
            format!("{mirror} rev-parse --verify --end-of-options {COMMIT}^{{tree}}"),
            "run /usr/bin/makepkg --noconfirm --nocheck --noprogressbar --holdver".into(),
            "kill".into(),
        ]
    );
    let root = scratch.path();
    assert_eq!(
        read(root, "etc/gitconfig"),
        argv::BUILD_GITCONFIG.as_bytes()
    );
    assert_eq!(
        read(root, "etc/makepkg.conf.d/hyprnux-nodownload.conf"),
        argv::NODOWNLOAD.as_bytes()
    );
    assert_eq!(
        read(root, "etc/makepkg.conf.d/hyprnux-nodebug.conf"),
        b"OPTIONS+=(!debug)\n"
    );
    assert_eq!(read(root, &format!("hyprnux/export/{PACKAGE}")), b"package");
    assert_eq!(read(root, "build/recipe/PKGBUILD"), PKGBUILD);
    // `SRCDEST`: root's sticky folder, never given to the build account;
    // the tarball root's regular 0644 copy, not a link.
    assert!(!sys.events.contains(&"chown /build/srcdest".to_string()));
    let euid = rustix::process::geteuid().as_raw();
    let srcdest = fs::symlink_metadata(root.join("build/srcdest")).unwrap();
    assert!(srcdest.is_dir());
    assert_eq!((srcdest.uid(), srcdest.mode() & 0o7777), (euid, 0o1777));
    let tarball = fs::symlink_metadata(root.join("build/srcdest/foo-1.tar.gz")).unwrap();
    assert!(tarball.file_type().is_file());
    assert_eq!((tarball.uid(), tarball.mode() & 0o7777), (euid, 0o644));
    assert_eq!(read(root, "build/srcdest/foo-1.tar.gz"), TARBALL);
}

/// MUST i: a source missing, or not as root left it, in `SRCDEST` stops
/// the build at its last check: makepkg never starts.
#[test]
fn a_source_missing_or_not_as_root_left_it_never_reaches_makepkg() {
    const AT: &str = "build/srcdest/foo-1.tar.gz";
    type Case = (&'static str, fn(&Path), StageError);
    let missing = || StageError::MissingSource(format!("/{AT}"));
    let cases: [Case; 6] = [
        (
            "removed",
            |root| fs::remove_file(root.join(AT)).unwrap(),
            missing(),
        ),
        (
            "a link to root's copy",
            |root| {
                fs::remove_file(root.join(AT)).unwrap();
                std::os::unix::fs::symlink("../../hyprnux/src/foo-1.tar.gz", root.join(AT))
                    .unwrap();
            },
            missing(),
        ),
        (
            "writable by others",
            |root| fs::set_permissions(root.join(AT), fs::Permissions::from_mode(0o666)).unwrap(),
            missing(),
        ),
        (
            "a folder",
            |root| {
                fs::remove_file(root.join(AT)).unwrap();
                fs::create_dir(root.join(AT)).unwrap();
            },
            missing(),
        ),
        (
            "the mirror removed",
            |root| fs::remove_dir(root.join("build/srcdest/foo")).unwrap(),
            StageError::MissingSource("/build/srcdest/foo".into()),
        ),
        (
            "SRCDEST not sticky",
            |root| {
                fs::set_permissions(
                    root.join("build/srcdest"),
                    fs::Permissions::from_mode(0o777),
                )
                .unwrap()
            },
            StageError::Layout("/build/srcdest".into()),
        ),
    ];
    for (what, spoil, why) in cases {
        let (_scratch, tree) = build_sandbox("stage-build-present", OFFLINE);
        let mut sys = Fake::new(&tree, PICKED);
        sys.on_noexec = Some(spoil);
        assert_eq!(run(&mut sys, &tree), Err(why), "{what}");
        assert!(!sys.ran("makepkg"), "{what}");
        // The pins were checked: the stop is the presence check's.
        assert!(sys.ran("^{tree}"), "{what}");
    }
}

#[test]
fn an_ignore_arch_plan_builds_with_ignorearch() {
    let plan = build_plan(OFFLINE).replace("\"ignore_arch\":false", "\"ignore_arch\":true");
    let (_scratch, tree) = build_sandbox_of("stage-build-arch", &plan);
    let mut sys = Fake::new(&tree, PICKED);
    run(&mut sys, &tree).unwrap();
    let makepkg: Vec<&String> = sys
        .events
        .iter()
        .filter(|event| event.starts_with("run /usr/bin/makepkg"))
        .collect();
    assert_eq!(
        makepkg,
        ["run /usr/bin/makepkg --noconfirm --nocheck --noprogressbar --holdver --ignorearch"]
    );
}

#[test]
fn makepkg_never_downloads_skips_a_check_or_runs_as_root() {
    let call = argv::makepkg_build(3, false);
    assert!(call.args.contains(&"--holdver".to_string()));
    assert!(!call
        .args
        .iter()
        .any(|arg| arg == "--ignorearch" || arg == "-A"));
    let ignoring = argv::makepkg_build(3, true);
    assert_eq!(
        ignoring.args,
        [
            "--noconfirm",
            "--nocheck",
            "--noprogressbar",
            "--holdver",
            "--ignorearch"
        ]
    );
    for never in [
        "--skipinteg",
        "--skipchecksums",
        "--skippgpcheck",
        "--nodeps",
        "--syncdeps",
        "-s",
        "--install",
        "-i",
        "--rmdeps",
        "-r",
        "--noextract",
        "-e",
        "--verifysource",
    ] {
        assert!(!call.args.contains(&never.to_string()), "{never}");
    }
    assert_eq!((call.user, call.cwd), (User::Build, "/build/recipe"));
    assert_eq!(
        call.env,
        [
            ("PATH", "/usr/bin".to_string()),
            ("HOME", "/build/home".into()),
            ("LC_ALL", "C.UTF-8".into()),
            ("BUILDDIR", "/build/work".into()),
            ("SRCDEST", "/build/srcdest".into()),
            ("PKGDEST", "/build/out".into()),
            ("SRCPKGDEST", "/build/srcpkg".into()),
            ("LOGDEST", "/build/log".into()),
            ("PKGEXT", ".pkg.tar.zst".into()),
            ("GNUPGHOME", "/build/gnupg".into()),
            ("PACKAGER", "Hyprnux Store local build".into()),
            ("MAKEFLAGS", "-j3".into()),
        ]
    );
    for agent in ["file", "ftp", "http", "https", "rsync", "scp"] {
        assert!(
            argv::NODOWNLOAD.contains(&format!("'{agent}::/usr/bin/false'")),
            "{agent}"
        );
    }
    assert!(argv::BUILD_GITCONFIG.contains("[protocol]\n\tallow = never\n"));
}

#[test]
fn a_ticked_build_runs_only_in_its_own_namespace() {
    let ticked = r#"{"fetch_cookie":40,"optin_cookie":50}"#;
    let (_scratch, tree) = build_sandbox("stage-build-optin", ticked);
    let mut sys = Fake::new(&tree, PICKED);
    sys.cookie = NetnsCookie::of(50);
    sys.dump.links.push(Link {
        index: 2,
        name: "tap0".into(),
        flags: 1,
    });
    run(&mut sys, &tree).unwrap();
    for cookie in [40, 51] {
        let (_scratch, tree) = build_sandbox("stage-build-optin-wrong", ticked);
        let mut sys = Fake::new(&tree, PICKED);
        sys.cookie = NetnsCookie::of(cookie);
        assert!(matches!(run(&mut sys, &tree), Err(StageError::Network(_))));
        assert_eq!(sys.events, ["network"]);
    }
}

/// Every pin failure stops the build before makepkg.
#[test]
fn a_pin_that_does_not_hold_never_reaches_makepkg() {
    type Case = (&'static str, fn(&mut Fake), StageError);
    let cases: [Case; 7] = [
        (
            "extra ref",
            |sys| {
                sys.answers.push((
                    "foo for-each-ref --format=%(refname)".into(),
                    "refs/heads/main\nrefs/heads/evil\n".into(),
                ))
            },
            PinError::ExtraRef("refs/heads/evil".into()).into(),
        ),
        (
            "foreign tag",
            |sys| {
                sys.answers
                    .push(("--no-merged=".into(), "refs/tags/foreign\n".into()))
            },
            PinError::Foreign("refs/tags/foreign".into()).into(),
        ),
        (
            "wrong head",
            |sys| {
                sys.answers
                    .push(("foo symbolic-ref HEAD".into(), "refs/heads/x\n".into()))
            },
            PinError::Head.into(),
        ),
        (
            "wrong commit",
            |sys| {
                sys.answers.push((
                    "HEAD^{commit}".into(),
                    "3333333333333333333333333333333333333333\n".into(),
                ))
            },
            PinError::Commit.into(),
        ),
        (
            "wrong tree",
            |sys| {
                sys.answers.push((
                    "^{tree}".into(),
                    "3333333333333333333333333333333333333333\n".into(),
                ))
            },
            PinError::Tree.into(),
        ),
        (
            "mirror",
            |sys| sys.fail.push("refs/heads/main refs/tags".into()),
            PinError::Mirror.into(),
        ),
        (
            "missing",
            |sys| sys.lose_mirror = true,
            StageError::MissingSource("/build/srcdest/foo".into()),
        ),
    ];
    for (what, setup, why) in cases {
        let (_scratch, tree) = build_sandbox("stage-build-pin", OFFLINE);
        let mut sys = Fake::new(&tree, PICKED);
        setup(&mut sys);
        assert_eq!(run(&mut sys, &tree), Err(why), "{what}");
        assert!(!sys.ran("makepkg"), "{what}");
    }
}

// `SRCDEST` for real, without root. The test runs a fresh process of
// this test binary (`ns_srcdest`) under `unshare --user --map-root-user
// --mount`: root of a user namespace of its own, it mounts a tmpfs as
// nspawn mounts `/build` (`nodev` only), runs the build's own
// `make_srcdest`, `mount_srcdest` (the stage's real mounts) and
// `check_present` on a scratch root, reads back what the build account
// would find, and runs the real makepkg on it. As root of the namespace,
// makepkg stops at its root check (exit 10), right after its folder
// checks, and builds nothing; a read-only `SRCDEST` fails those (exit 11).
// Only the build account's `git init` is a stand-in (a folder), and its
// `chown`s are left out: a single-id namespace has no build account.

/// Tells `ns_srcdest` where its scratch is.
const NS_SCRATCH_VAR: &str = "HYPRNUX_STORE_TEST_SRCDEST_SCRATCH";
/// What `ns_srcdest` prints once every check held.
const NS_CHECKED: &str = "srcdest-checked";

/// The real mounts, on the scratch root's paths.
struct Host {
    tree: Tree,
}

impl Host {
    fn at(&self, path: &str) -> String {
        self.tree.path(path).to_str().unwrap().to_string()
    }
}

impl Sys for Host {
    fn uid_map(&mut self) -> Result<String, StageError> {
        unreachable!("not in this test")
    }
    fn network(&mut self) -> Result<(NetnsCookie, Dump), StageError> {
        unreachable!("not in this test")
    }
    fn run(&mut self, call: &Call) -> Result<Ran, StageError> {
        let argv = call.argv();
        if argv.iter().any(|arg| arg == "init") {
            fs::create_dir(self.tree.path(argv.last().unwrap())).unwrap();
        }
        Ok(Ran {
            ok: true,
            stdout: Vec::new(),
        })
    }
    fn chown_build(&mut self, _: &str) -> Result<(), StageError> {
        Ok(())
    }
    fn kill_others(&mut self) -> Result<(), StageError> {
        unreachable!("not in this test")
    }
    fn bind_self(&mut self, path: &str) -> Result<(), StageError> {
        super::super::mounts::bind_self(&self.at(path))
    }
    fn remount_ro(&mut self, path: &str) -> Result<(), StageError> {
        super::super::mounts::remount_ro(&self.at(path))
    }
    fn remount_noexec(&mut self, path: &str) -> Result<(), StageError> {
        super::super::mounts::remount_noexec(&self.at(path))
    }
}

/// The mounts at `at` in `/proc/self/mountinfo`: their per-mount options
/// and file system type.
fn mounts_at(at: &Path) -> Vec<(Vec<String>, String)> {
    let info = fs::read_to_string("/proc/self/mountinfo").unwrap();
    info.lines()
        .filter_map(|line| {
            let (mount, fs) = line.split_once(" - ")?;
            let fields: Vec<&str> = mount.split(' ').collect();
            (Path::new(fields[4]) == at).then(|| {
                let options = fields[5].split(',').map(str::to_string).collect();
                (options, fs.split(' ').next().unwrap().to_string())
            })
        })
        .collect()
}

/// The real makepkg's exit code, as `Build` runs it (no PKGBUILD needed
/// to reach its root check).
fn makepkg_exit(tree: &Tree) -> Option<i32> {
    #[allow(clippy::disallowed_methods)] // a fixed test program, run directly
    let status = std::process::Command::new("/usr/bin/makepkg")
        .current_dir(tree.path(RECIPE_DIR))
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .env("HOME", tree.path(HOME))
        .env("BUILDDIR", tree.path(WORK_DIR))
        .env("PKGDEST", tree.path(PKGDEST))
        .env("SRCDEST", tree.path(SRCDEST))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    status.code()
}

/// `SRCDEST` made and mounted for real: run only by the test below, in a
/// process of its own under `unshare --user --mount`.
#[test]
#[ignore = "run by the SRCDEST host test only"]
fn ns_srcdest() {
    use rustix::mount::MountFlags;
    let Some(scratch) = std::env::var_os(NS_SCRATCH_VAR) else {
        return;
    };
    let tree = Tree::new(Path::new(&scratch).join("root"));
    // nspawn's `--tmpfs=/build:mode=0755,…`: `nodev`, nothing else.
    rustix::mount::mount(
        "tmpfs",
        tree.path("/build"),
        "tmpfs",
        MountFlags::NODEV,
        c"mode=0755,size=16m",
    )
    .unwrap();
    let StagePlan::Build(plan) = serde_json::from_str(&build_plan(OFFLINE)).unwrap() else {
        unreachable!()
    };
    let mut sys = Host { tree: tree.clone() };
    build_dirs(&mut sys, &tree, &MAKEPKG_DIRS).unwrap();
    make_srcdest(&mut sys, &tree, &plan.sources).unwrap();
    mount_srcdest(&mut sys, &plan.sources).unwrap();
    assert_eq!(check_present(&tree, &plan.sources), Ok(()));

    // `SRCDEST`: one mount of its own, the `/build` tmpfs, writable, no
    // exec, setuid or device; root's, mode exactly 1777.
    let srcdest = tree.path(SRCDEST);
    let mounted = mounts_at(&srcdest);
    assert_eq!(mounted.len(), 1, "{mounted:?}");
    let (options, fstype) = &mounted[0];
    assert_eq!(fstype, "tmpfs");
    for option in ["rw", "nosuid", "nodev", "noexec"] {
        assert!(
            options.iter().any(|it| it == option),
            "{option}: {options:?}"
        );
    }
    let meta = fs::symlink_metadata(&srcdest).unwrap();
    assert!(meta.file_type().is_dir());
    assert_eq!((meta.uid(), meta.mode() & 0o7777), (0, SRCDEST_MODE));
    assert_eq!(SRCDEST_MODE, 0o1777);

    // The tarball: a regular file, root's, mode exactly 0644, the bytes
    // root checked.
    let tarball = tree.path(&format!("{SRCDEST}/foo-1.tar.gz"));
    let meta = fs::symlink_metadata(&tarball).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!((meta.uid(), meta.mode() & 0o7777), (0, SRCDEST_FILE_MODE));
    assert_eq!(SRCDEST_FILE_MODE, 0o644);
    assert_eq!(fs::read(&tarball).unwrap(), TARBALL);

    // The mirror: a read-only mount of its own.
    let mirror = tree.path(&argv::mirror("foo"));
    let mounted = mounts_at(&mirror);
    assert_eq!(mounted.len(), 1, "{mounted:?}");
    assert!(mounted[0].0.iter().any(|it| it == "ro"), "{mounted:?}");
    let refused = fs::write(mirror.join("x"), b"x").unwrap_err();
    assert_eq!(refused.raw_os_error(), Some(libc::EROFS));

    // makepkg passes its `SRCDEST` check (10, the root check after it),
    // and fails it once `SRCDEST` is read-only (11).
    assert_eq!(makepkg_exit(&tree), Some(10));
    super::super::mounts::remount_ro(srcdest.to_str().unwrap()).unwrap();
    assert_eq!(makepkg_exit(&tree), Some(11));
    // On a line of its own, after libtest's `test … ` prefix.
    println!("\n{NS_CHECKED}");
}

/// `SRCDEST` as `Build` makes and mounts it, read back for real (see
/// `ns_srcdest`).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "needs unprivileged user namespaces and makepkg, which a package build may lack: \
              run by the gate's host tools step"
)]
fn host_tools_srcdest_is_a_sticky_noexec_mount_of_root_copies_makepkg_can_use() {
    let scratch = Scratch::new("stage-srcdest");
    let root = scratch.path().join("root");
    fs::create_dir_all(root.join("build")).unwrap();
    let src = root.join("hyprnux/src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("foo-1.tar.gz"), TARBALL).unwrap();
    fs::write(src.join("bundle-1"), BUNDLE).unwrap();
    let module = module_path!().split_once("::").unwrap().1;
    #[allow(clippy::disallowed_methods)] // a fixed test program, run directly
    let out = std::process::Command::new("/usr/bin/unshare")
        .args(["--user", "--map-root-user", "--mount", "--"])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            &format!("{module}::ns_srcdest"),
            "--nocapture",
            "--test-threads=1",
        ])
        .env(NS_SCRATCH_VAR, scratch.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.lines().any(|line| line == NS_CHECKED),
        "{out:?}"
    );
}

#[test]
fn a_bundle_or_tarball_that_root_did_not_check_never_reaches_makepkg() {
    let (scratch, tree) = build_sandbox("stage-build-bundle", OFFLINE);
    fs::write(scratch.path().join("hyprnux/src/bundle-1"), b"other").unwrap();
    let mut sys = Fake::new(&tree, PICKED);
    assert_eq!(run(&mut sys, &tree), Err(PinError::Bundle.into()));
    assert!(!sys.ran("makepkg") && !sys.ran("srcdest/foo"));

    let (scratch, tree) = build_sandbox("stage-build-tarball", OFFLINE);
    fs::write(scratch.path().join("hyprnux/src/foo-1.tar.gz"), b"other").unwrap();
    let mut sys = Fake::new(&tree, PICKED);
    assert_eq!(
        run(&mut sys, &tree),
        Err(StageError::SourceChanged(
            "/hyprnux/src/foo-1.tar.gz".into()
        ))
    );
    assert!(!sys.ran("makepkg"));
}

#[test]
fn a_failed_makepkg_or_aur_dependency_exports_nothing() {
    for word in ["makepkg", "-U --asdeps"] {
        let (scratch, tree) = build_sandbox("stage-build-fail", OFFLINE);
        let mut sys = Fake::new(&tree, PICKED);
        sys.fail.push(word.into());
        assert!(matches!(
            run(&mut sys, &tree),
            Err(StageError::StepFailed(_))
        ));
        assert_eq!(
            fs::read_dir(scratch.path().join("hyprnux/export"))
                .unwrap()
                .count(),
            0
        );
    }
}

#[test]
fn the_exit_codes_are_frozen() {
    let table = [
        (StageExit::Done, 0),
        (StageExit::Setup, 80),
        (StageExit::UserNamespace, 81),
        (StageExit::Network, 82),
        (StageExit::RecipeChanged, 83),
        (StageExit::GitPin, 84),
        (StageExit::MissingSource, 85),
        (StageExit::FetchFailed, 86),
        (StageExit::GitFetchFailed, 87),
        (StageExit::TooLarge, 88),
        (StageExit::StepFailed, 89),
        (StageExit::Export, 90),
        (StageExit::Processes, 91),
        (StageExit::Internal, 92),
        (StageExit::SourceChanged, 93),
    ];
    for (exit, code) in table {
        assert_eq!(exit as u8, code, "{exit:?}");
    }
    assert_eq!(StageError::Processes(1).exit(), StageExit::Processes);
    assert_eq!(
        StageError::UntrustedBind("x".into()).exit(),
        StageExit::UserNamespace
    );
}

// --- the contract with root's reader ---------------------------------------

/// What each step exports is what root's reader collects
/// (`build/export.rs`): the same names, modes and owner, read back whole.
#[test]
fn root_collects_what_each_step_exports() {
    use crate::helper::aur::build::export::{
        collect, Collected, Expect, FetchKind, FetchSource, Fetched,
    };
    use crate::helper::root::DIR_FLAGS;
    use crate::ident::{GitObjectId, SourceSum};
    use rustix::fs::Mode;
    use std::os::fd::AsFd;

    let owner = rustix::process::geteuid().as_raw();
    let open = |path: &Path| rustix::fs::open(path, DIR_FLAGS, Mode::empty()).unwrap();
    let collect_from = |scratch: &Scratch, expect: Expect<'_>| {
        let dest = scratch.path().join("dest");
        fs::create_dir(&dest).unwrap();
        collect(
            open(scratch.path()).as_fd(),
            owner,
            expect,
            open(&dest).as_fd(),
            &mut (8 << 30),
        )
        .unwrap()
    };

    let (scratch, tree) = sandbox("stage-contract-fetch", &fetch_plan());
    run(&mut Fake::new(&tree, PICKED), &tree).unwrap();
    let sources = [
        FetchSource {
            index: 0,
            kind: FetchKind::File {
                name: "foo-1.tar.gz".parse().unwrap(),
                sum: Some(SourceSum::Sha256(Sha256::digest(b"tarball").into())),
            },
        },
        FetchSource {
            index: 1,
            kind: FetchKind::Git,
        },
    ];
    let commit: GitObjectId = COMMIT.parse().unwrap();
    let git_tree: GitObjectId = TREE.parse().unwrap();
    assert_eq!(
        collect_from(&scratch, Expect::Fetch(&sources)),
        Collected::Fetch(vec![
            Fetched::File {
                index: 0,
                bytes: 7,
                sha256: sum(b"tarball").parse().unwrap(),
            },
            Fetched::Git {
                index: 1,
                bundle_sha256: sum(b"bundle").parse().unwrap(),
                bundle_bytes: 6,
                commit,
                tree: git_tree,
            },
        ])
    );

    let (scratch, tree) = sandbox("stage-contract-evaluate", &evaluate_plan(OFFLINE));
    with_recipe(&scratch);
    run(&mut Fake::new(&tree, PICKED), &tree).unwrap();
    assert_eq!(
        collect_from(&scratch, Expect::Evaluate),
        Collected::Evaluate(b"pkgbase = foo\n".to_vec())
    );

    let (scratch, tree) = build_sandbox("stage-contract-build", OFFLINE);
    run(&mut Fake::new(&tree, PICKED), &tree).unwrap();
    match collect_from(&scratch, Expect::Build) {
        Collected::Build(packages) => {
            assert_eq!(packages.len(), 1);
            assert_eq!(packages[0].file.as_str(), PACKAGE);
            assert_eq!(packages[0].size, 7);
            assert_eq!(packages[0].sha256.to_hex(), sum(b"package"));
        }
        other => panic!("{other:?}"),
    }
}

/// The stage's paths are the ones root binds.
#[test]
fn the_stage_reads_where_root_binds() {
    use crate::helper::aur::build::paths;
    use crate::helper::aur::stage::{export, PLAN};
    assert_eq!(PLAN, paths::PLAN_IN_CONTAINER);
    assert_eq!(RECIPE, paths::RECIPE_IN_CONTAINER);
    assert_eq!(SRC, paths::SRC_IN_CONTAINER);
    assert_eq!(argv::AURDEPS, paths::AURDEPS_IN_CONTAINER);
    assert_eq!(export::EXPORT, paths::EXPORT_IN_CONTAINER);
    assert_eq!(
        UNTRUSTED_BINDS,
        [
            paths::RECIPE_IN_CONTAINER,
            paths::SRC_IN_CONTAINER,
            paths::AURDEPS_IN_CONTAINER
        ]
    );
    assert_eq!(
        paths::STAGE_PROGRAM.rsplit('/').next(),
        Some("hyprnux-store-aurbuild-stage")
    );
}
