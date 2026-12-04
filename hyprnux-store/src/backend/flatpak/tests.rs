//! The Flatpak backend's tests, through a fixture runner and a sandbox
//! root: detection, the Flathub state, the parsers, the system read and the
//! plans. No real Flatpak is ever started.
//!
//! The outputs a fixture answers with are written by hand, in the shape
//! Flatpak prints them (marked where they are): the three `remotes` ones
//! below are copies of the files recorded for Settings
//! (`hyprnux-settings/tests/fixtures/flatpak/`), the `list --json` one and
//! the system installation's `repo/config` are hand-written. The real
//! recordings are made later, on the bench, and replace them.
//!
//! - `parsers`: every `Malformed` case of the two JSON readers;
//! - `system`: the direct read of `/var/lib/flatpak` under a sandbox root;
//! - `matrix`: detection and the state of Flathub;
//! - `adding`: Flathub's addition and the AppStream refresh;
//! - `listing`: the person's apps, the system's apart, the fingerprint;
//! - `guards`: nothing runs `--system`, nothing runs outside the seam.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hyprnux_flathub_file::{ContentRefusal, FileRefusal, FileRoot, FLATHUB_FILE, FLATHUB_URL};

use super::installed::{parse_user_apps, MAX_APPS as MAX_USER_APPS, MAX_APPS_BYTES};
use super::remotes::{parse_user_remotes, MAX_REMOTES as MAX_USER_REMOTES, MAX_REMOTES_BYTES};
use super::system_read::{
    self, MAX_APPS as MAX_SYSTEM_APPS, MAX_APP_IDS, MAX_ARCHES, MAX_BRANCHES, MAX_CONFIG_BYTES,
    MAX_GROUP_LINES, MAX_LINE_BYTES, MAX_REF_FILE_BYTES, MAX_REMOTES as MAX_SYSTEM_REMOTES,
};
use super::{
    flathub_state, AddFlathubError, CommitPrefix, FlathubState, FlatpakBackend, FlatpakReadError,
    SystemApp, SystemFlatpak, SystemRemote, SystemSkip, UserApp, UserRemote,
};
use crate::backend::traits::{Backend, Detection, HowToAdd, Missing};
use crate::backend::types::{BackendError, InstallReason, Origin, PackageKind};
use crate::backend::SystemRoot;
use crate::flatpak_argv::FlatpakArgv;
use crate::ident::{FlatpakRef, PackageName, RemoteName, SourceId};
use crate::process::{
    Call, CallClass, Exec, ExecError, ExitKind, FixtureAnswer, FixtureExec, Limits, Program,
};
use crate::test_support::Scratch;

// What Flatpak prints and writes, by hand where it says so.

/// A deployed commit: 64 lowercase hexadecimal digits.
const COMMIT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Settings' recording of `flatpak remotes --user --json`: the person's
/// remotes (Flathub, a local one, a disabled one with credentials in its
/// address, one whose title forges a row).
const REMOTES_USER_JSON: &str = r#"[
  {
    "name" : "flathub",
    "title" : "Flathub",
    "url" : "https://dl.flathub.org/repo/",
    "options" : ""
  },
  {
    "name" : "local",
    "title" : "-",
    "url" : "file:///srv/repo",
    "options" : ""
  },
  {
    "name" : "off",
    "title" : "Café",
    "url" : "https://user:secret@mirror.example:8443/repo/",
    "options" : "disabled,no-gpg-verify"
  },
  {
    "name" : "plain",
    "title" : "Plain\nforged\t-\thttps://dl.flathub.org/repo/\t",
    "url" : "https://plain.example/repo/",
    "options" : "no-gpg-verify"
  }
]
"#;

/// Settings' recording of the same run on the system installation (never
/// asked by the store: only the parser reads it here).
const REMOTES_SYSTEM_JSON: &str = r#"[
  {
    "name" : "fedora-test",
    "title" : "-",
    "url" : "https://registry.example.org/repo/",
    "options" : "no-gpg-verify"
  },
  {
    "name" : "flathub",
    "title" : "Flathub",
    "url" : "https://dl.flathub.org/repo/",
    "options" : ""
  }
]
"#;

/// Settings' recording of `flatpak remotes` with no remote.
const REMOTES_EMPTY_JSON: &str = "[]\n";

/// Hand-written in the exact shape of `flatpak list --user --app
/// --columns=application,arch,branch,origin,version,active --json` (flatpak
/// 1.18.4): each key is the column's title, lower case, spaces as `_`
/// (`app/flatpak-table-printer.c:740-747`, titles in
/// `app/flatpak-builtins-list.c:58-74`, English under `LC_ALL=C`), never the
/// `--columns` name; each value a string, an empty version `""`; the active
/// commit cut to 12 digits (`app/flatpak-builtins-list.c:298-301`); pretty
/// `json_to_string`, then a newline.
const LIST_JSON: &str = r#"[
  {
    "application_id" : "org.gnome.Calculator",
    "arch" : "x86_64",
    "branch" : "stable",
    "origin" : "flathub",
    "version" : "47.2",
    "active_commit" : "4c0f6a1b9e27"
  },
  {
    "application_id" : "org.mozilla.firefox",
    "arch" : "x86_64",
    "branch" : "stable",
    "origin" : "flathub",
    "version" : "132.0.2",
    "active_commit" : "a81d03c5e4f9"
  },
  {
    "application_id" : "com.example.Local",
    "arch" : "x86_64",
    "branch" : "devel",
    "origin" : "local",
    "version" : "",
    "active_commit" : "0123456789ab"
  }
]
"#;

/// Hand-written after the `repo/config` the system installation keeps (an
/// ostree key file): Flathub as Flatpak adds it, another remote checked
/// off, one disabled.
const CONFIG_REALISTIC: &str = r#"[core]
repo_version=1
mode=bare-user-only
min-free-space-size=500MB

[remote "flathub"]
url=https://dl.flathub.org/repo/
gpg-verify=true
gpg-verify-summary=true
xa.title=Flathub
xa.noenumerate=false
xa.prio=1
collection-id=org.flathub.Stable

[remote "flathub-beta"]
url=https://dl.flathub.org/beta-repo/
gpg-verify=true
xa.title=Flathub Beta
xa.noenumerate=true

[remote "fedora-test"]
url=https://registry.example.org/repo/
gpg-verify=false
xa.title=Fedora

[remote "paused"]
url=https://dl.flathub.org/repo/
xa.disable=true
"#;

/// The system installation with Flathub only.
const CONFIG_FLATHUB: &str = r#"[core]
repo_version=1
mode=bare-user-only

[remote "flathub"]
url=https://dl.flathub.org/repo/
gpg-verify=true
xa.title=Flathub
"#;

/// The store's own file, as it ships (its key shortened).
const FLATHUB_FILE_TEXT: &str = "[Flatpak Repo]
Title=Flathub
Url=https://dl.flathub.org/repo/
Homepage=https://flathub.org/
Comment=Central repository of Flatpak applications
Description=Central repository of Flatpak applications
Icon=https://dl.flathub.org/repo/logo.svg
GPGKey=mQINBFlD2sABEADsiUZUOYBg1UdD+/AAAAAAkQ==
";

// The fixture runner.

fn name_of(text: &str) -> RemoteName {
    text.parse().unwrap()
}

fn reference(text: &str) -> FlatpakRef {
    text.parse().unwrap()
}

/// One element of the `list --json` array, under the keys Flatpak writes
/// (see `LIST_JSON`).
fn app_object(application: &str, arch: &str, branch: &str, origin: &str) -> String {
    format!(
        r#"{{"application_id":"{application}","arch":"{arch}","branch":"{branch}","origin":"{origin}","version":"1","active_commit":""}}"#
    )
}

fn argv_of(run: &FlatpakArgv) -> Vec<OsString> {
    run.argv().into_iter().map(OsString::from).collect()
}

fn printed(text: &str) -> FixtureAnswer {
    FixtureAnswer::Output {
        status: ExitKind::Code(0),
        stdout: text.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

fn exited(code: i32) -> FixtureAnswer {
    FixtureAnswer::Output {
        status: ExitKind::Code(code),
        stdout: Vec::new(),
        stderr: b"error: something went wrong\n".to_vec(),
    }
}

/// The call a fixture is given `Missing` for, so that Flatpak is not there.
const NO_FLATPAK: Call = Call {
    program: Program::Flatpak,
    args: &[],
    class: CallClass::LocalRead,
    limits: Limits {
        timeout: Duration::from_secs(1),
        stdout_max: 1,
        stderr_max: 1,
    },
};

/// A runner that answers each run in `answers` by its whole argv, and
/// refuses every other.
fn runner(answers: &[(FlatpakArgv, FixtureAnswer)]) -> Arc<FixtureExec> {
    let mut fixture = FixtureExec::new();
    for (run, answer) in answers {
        fixture = fixture.answering_query(argv_of(run), answer.clone());
    }
    fixture.into_shared()
}

fn exec_of(fixture: &Arc<FixtureExec>) -> Arc<Exec> {
    Arc::new(Exec::Fixture(Arc::clone(fixture)))
}

/// Every run the fixture was asked, in order.
fn asked(fixture: &FixtureExec) -> Vec<Vec<String>> {
    fixture
        .queries()
        .into_iter()
        .map(|argv| {
            argv.into_iter()
                .map(|word| word.to_string_lossy().into_owned())
                .collect()
        })
        .collect()
}

fn argvs(runs: &[FlatpakArgv]) -> Vec<Vec<String>> {
    runs.iter().map(FlatpakArgv::argv).collect()
}

/// No run was without `--user`, and none names the system installation.
fn assert_user_only(fixture: &FixtureExec) {
    for argv in asked(fixture) {
        assert_eq!(
            argv.first().map(String::as_str),
            Some(Program::Flatpak.path()),
            "{argv:?}"
        );
        assert!(
            argv.iter().any(|word| word == "--user"),
            "no --user in {argv:?}"
        );
        assert!(
            !argv
                .iter()
                .any(|word| word == "--system" || word.starts_with("--installation")),
            "the system installation in {argv:?}"
        );
    }
}

// The sandbox root.

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// The folders from `base` down to `dir` that are not there yet, each
/// `0755` whatever the umask.
fn make_dirs(base: &Path, dir: &Path) {
    let below = dir.strip_prefix(base).unwrap();
    let mut here = base.to_path_buf();
    for part in below.components() {
        here.push(part);
        if fs::symlink_metadata(&here).is_err() {
            fs::create_dir(&here).unwrap();
            chmod(&here, 0o755);
        }
    }
}

/// A path under the system installation, relative to the sandbox root.
fn sys(relative: &str) -> String {
    format!("var/lib/flatpak/{relative}")
}

/// A sandbox standing in for `/`: every folder `0755`, every file `0644`,
/// all this user's (what the read trusts under a sandbox root).
struct Tree {
    scratch: Scratch,
    root: SystemRoot,
}

impl Tree {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        chmod(scratch.path(), 0o755);
        let root = SystemRoot::sandbox(scratch.path()).unwrap();
        Self { scratch, root }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.scratch.path().join(relative)
    }

    fn folder(&self, relative: &str) -> PathBuf {
        let path = self.path(relative);
        make_dirs(self.scratch.path(), &path);
        path
    }

    fn file(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path(relative);
        make_dirs(self.scratch.path(), path.parent().unwrap());
        fs::write(&path, bytes).unwrap();
        chmod(&path, 0o644);
        path
    }

    fn link(&self, relative: &str, target: &str) -> PathBuf {
        let path = self.path(relative);
        make_dirs(self.scratch.path(), path.parent().unwrap());
        symlink(target, &path).unwrap();
        path
    }

    fn config(&self, text: &str) {
        self.file(&sys("repo/config"), text.as_bytes());
    }

    /// `app/<id>/<arch>/<branch>`, deployed: its commit folder and the
    /// `active` link to it.
    fn deploy(&self, id: &str, arch: &str, branch: &str) {
        self.folder(&sys(&format!("app/{id}/{arch}/{branch}/{COMMIT}")));
        self.link(&sys(&format!("app/{id}/{arch}/{branch}/active")), COMMIT);
    }

    /// The ref file `remote` keeps for the app.
    fn offer(&self, remote: &str, id: &str, arch: &str, branch: &str) {
        let relative = sys(&format!(
            "repo/refs/remotes/{remote}/app/{id}/{arch}/{branch}"
        ));
        self.file(&relative, format!("{COMMIT}\n").as_bytes());
    }

    /// The app, deployed for `x86_64` `stable` and offered by `remote`.
    fn install(&self, remote: &str, id: &str) {
        self.deploy(id, "x86_64", "stable");
        self.offer(remote, id, "x86_64", "stable");
    }

    fn read(&self) -> SystemFlatpak {
        system_read::read(&self.root)
    }
}

/// A tree with Flathub's config and Calculator installed from it.
fn calculator_tree(label: &str) -> Tree {
    let tree = Tree::new(label);
    tree.config(CONFIG_FLATHUB);
    tree.install("flathub", "org.gnome.Calculator");
    tree
}

fn system_remote(name: &str, is_flathub: bool, verified: bool, disabled: bool) -> SystemRemote {
    SystemRemote {
        name: name_of(name),
        is_flathub,
        verified,
        disabled,
    }
}

fn user_remote(name: &str, url: &str, disabled: bool, verified: bool) -> UserRemote {
    UserRemote {
        name: name_of(name),
        title: None,
        url: url.to_string(),
        disabled,
        verified,
    }
}

fn calculator() -> SystemApp {
    SystemApp {
        reference: reference("app/org.gnome.Calculator/x86_64/stable"),
        origin: name_of("flathub"),
    }
}

/// The JSON `flatpak remotes --json` prints for these rows (name, title,
/// address, options).
fn remotes_json(rows: &[(&str, &str, &str, &str)]) -> String {
    if rows.is_empty() {
        return REMOTES_EMPTY_JSON.to_string();
    }
    let rows: Vec<String> = rows
        .iter()
        .map(|(name, title, url, options)| {
            format!(
                "  {{\n    \"name\" : \"{name}\",\n    \"title\" : \"{title}\",\n    \"url\" : \"{url}\",\n    \"options\" : \"{options}\"\n  }}"
            )
        })
        .collect();
    format!("[\n{}\n]\n", rows.join(",\n"))
}

fn flathub_row() -> (&'static str, &'static str, &'static str, &'static str) {
    ("flathub", "Flathub", FLATHUB_URL, "")
}

// Detection, as a backend over a fixture and a tree.

struct Detected {
    backend: Arc<FlatpakBackend>,
    fixture: Arc<FixtureExec>,
    // Kept so the sandbox lives as long as the backend.
    _tree: Tree,
}

/// The backend detected on `tree`, the runner answering `answers`.
fn detected(answers: &[(FlatpakArgv, FixtureAnswer)], tree: Tree) -> Detected {
    let fixture = runner(answers);
    let backend = FlatpakBackend::detect(exec_of(&fixture), tree.root.clone(), None).unwrap();
    Detected {
        backend,
        fixture,
        _tree: tree,
    }
}

/// The same, the person's remotes printing `remotes`.
fn detect_with(remotes: &str, tree: Tree) -> Detected {
    detected(&[(FlatpakArgv::Remotes, printed(remotes))], tree)
}

/// What detection says when it refuses, over a fresh sandbox.
fn refusal(fixture: &Arc<FixtureExec>) -> Detection {
    let tree = Tree::new("refusal");
    FlatpakBackend::detect(exec_of(fixture), tree.root.clone(), None).unwrap_err()
}

/// The backend `backend` read, run through another runner from now on:
/// what a later run answers differently.
fn again(backend: &FlatpakBackend, fixture: &Arc<FixtureExec>) -> FlatpakBackend {
    FlatpakBackend {
        exec: exec_of(fixture),
        root: backend.root.clone(),
        user_dir: backend.user_dir.clone(),
        remotes: backend.remotes.clone(),
        system: backend.system.clone(),
        flathub: backend.flathub.clone(),
    }
}

/// A root for the Flathub file, with `text` in place when given.
fn file_root(label: &str, text: Option<&str>) -> (Scratch, FileRoot) {
    let scratch = Scratch::new(label);
    chmod(scratch.path(), 0o755);
    let root = FileRoot {
        root: scratch.path().to_path_buf(),
        owner: rustix::process::geteuid().as_raw(),
    };
    if let Some(text) = text {
        let file = root.file();
        make_dirs(scratch.path(), file.parent().unwrap());
        fs::write(&file, text).unwrap();
        chmod(&file, 0o644);
    }
    (scratch, root)
}

mod parsers {
    use super::*;

    fn malformed(label: &str, result: Result<Vec<UserRemote>, FlatpakReadError>) {
        assert!(
            matches!(result, Err(FlatpakReadError::Malformed)),
            "{label}: {result:?}"
        );
    }

    fn malformed_apps(label: &str, result: Result<Vec<UserApp>, FlatpakReadError>) {
        assert!(
            matches!(result, Err(FlatpakReadError::Malformed)),
            "{label}: {result:?}"
        );
    }

    fn row(name: &str, options: &str, url: &str) -> String {
        format!(r#"[{{"name":"{name}","title":"-","url":"{url}","options":"{options}"}}]"#)
    }

    #[test]
    fn the_recorded_user_remotes_are_read() {
        let remotes = parse_user_remotes(REMOTES_USER_JSON.as_bytes()).unwrap();
        let expected = vec![
            UserRemote {
                name: name_of("flathub"),
                title: Some("Flathub".to_string()),
                url: FLATHUB_URL.to_string(),
                disabled: false,
                verified: true,
            },
            UserRemote {
                name: name_of("local"),
                title: None,
                url: "file:///srv/repo".to_string(),
                disabled: false,
                verified: true,
            },
            UserRemote {
                name: name_of("off"),
                title: Some("Café".to_string()),
                // Kept whole: it is never shown as it is.
                url: "https://user:secret@mirror.example:8443/repo/".to_string(),
                disabled: true,
                verified: false,
            },
            UserRemote {
                name: name_of("plain"),
                // Newlines and tabs in a title: none, not a forged row.
                title: None,
                url: "https://plain.example/repo/".to_string(),
                disabled: false,
                verified: false,
            },
        ];
        assert_eq!(remotes, expected);
    }

    #[test]
    fn the_other_recorded_remotes_are_read() {
        assert_eq!(
            parse_user_remotes(REMOTES_EMPTY_JSON.as_bytes()).unwrap(),
            Vec::new()
        );
        let system = parse_user_remotes(REMOTES_SYSTEM_JSON.as_bytes()).unwrap();
        assert_eq!(system.len(), 2);
        assert!(!system[0].verified, "fedora-test checks nothing");
        assert!(system[1].verified);
    }

    #[test]
    fn remotes_that_are_not_the_shape_are_malformed() {
        let long_option = "a".repeat(33);
        let long_url = format!("https://{}", "a".repeat(2041));
        let duplicate = remotes_json(&[flathub_row(), flathub_row()]);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty output", Vec::new()),
            ("not JSON", b"not json".to_vec()),
            ("an object", b"{}".to_vec()),
            ("trailing text", b"[] x".to_vec()),
            (
                "a field too many",
                br#"[{"name":"a","title":"-","url":"https://a.example/","options":"","extra":"x"}]"#
                    .to_vec(),
            ),
            (
                "a field missing",
                br#"[{"name":"a","title":"-","url":"https://a.example/"}]"#.to_vec(),
            ),
            (
                "a name that is no string",
                br#"[{"name":1,"title":"-","url":"https://a.example/","options":""}]"#.to_vec(),
            ),
            ("a name starting with -", row("-x", "", "https://a.example/").into_bytes()),
            ("a name with a space", row("a b", "", "https://a.example/").into_bytes()),
            ("a name with a slash", row("a/b", "", "https://a.example/").into_bytes()),
            ("an empty name", row("", "", "https://a.example/").into_bytes()),
            ("a name twice", duplicate.into_bytes()),
            (
                "the system's option",
                row("a", "system", "https://a.example/").into_bytes(),
            ),
            (
                "the system's option among others",
                row("a", "disabled,system", "https://a.example/").into_bytes(),
            ),
            (
                "an option in capitals",
                row("a", "Disabled", "https://a.example/").into_bytes(),
            ),
            (
                "an option with a space",
                row("a", "disabled, no-gpg-verify", "https://a.example/").into_bytes(),
            ),
            (
                "an empty option",
                row("a", "disabled,", "https://a.example/").into_bytes(),
            ),
            (
                "an option that is too long",
                row("a", &long_option, "https://a.example/").into_bytes(),
            ),
            ("an empty address", row("a", "", "").into_bytes()),
            ("no scheme", row("a", "", "dl.flathub.org/repo").into_bytes()),
            ("a space in the address", row("a", "", "https://exa mple/").into_bytes()),
            ("a newline in the address", row("a", "", "https://a.example/\\n").into_bytes()),
            ("a scheme in capitals", row("a", "", "HTTPS://a.example/").into_bytes()),
            ("a scheme with a digit first", row("a", "", "1http://a.example/").into_bytes()),
            ("an address that is too long", row("a", "", &long_url).into_bytes()),
        ];
        for (label, bytes) in cases {
            malformed(label, parse_user_remotes(&bytes));
        }
    }

    #[test]
    fn remotes_are_bounded_in_number_and_bytes() {
        let many = |count: usize| {
            let names: Vec<String> = (0..count).map(|i| format!("r{i}")).collect();
            let rows: Vec<(&str, &str, &str, &str)> = names
                .iter()
                .map(|name| (name.as_str(), "-", "https://a.example/", ""))
                .collect();
            remotes_json(&rows)
        };
        assert_eq!(MAX_USER_REMOTES, 64);
        assert_eq!(
            parse_user_remotes(many(MAX_USER_REMOTES).as_bytes())
                .unwrap()
                .len(),
            64
        );
        malformed(
            "65 remotes",
            parse_user_remotes(many(MAX_USER_REMOTES + 1).as_bytes()),
        );
        assert_eq!(MAX_REMOTES_BYTES, 256 * 1024);
        malformed(
            "past the bytes",
            parse_user_remotes(&vec![b' '; MAX_REMOTES_BYTES + 1]),
        );
    }

    #[test]
    fn options_that_change_nothing_are_allowed() {
        let json = row(
            "a",
            "user,no-enumerate,no-use-for-deps,disabled",
            "https://a.example/",
        );
        let remotes = parse_user_remotes(json.as_bytes()).unwrap();
        assert!(remotes[0].disabled);
        assert!(remotes[0].verified);
    }

    #[test]
    fn a_title_is_shown_only_when_it_is_plain() {
        let title = |text: &str| {
            let json = format!(
                r#"[{{"name":"a","title":"{text}","url":"https://a.example/","options":""}}]"#
            );
            parse_user_remotes(json.as_bytes()).unwrap().remove(0).title
        };
        assert_eq!(title("Flathub"), Some("Flathub".to_string()));
        assert_eq!(title("-"), None);
        assert_eq!(title(""), None);
        assert_eq!(title(&"t".repeat(128)), Some("t".repeat(128)));
        assert_eq!(title(&"t".repeat(129)), None);
        assert_eq!(title("a\\tb"), None);
        assert_eq!(title("a\\u0007b"), None);
    }

    #[test]
    fn the_recorded_shape_of_the_apps_is_read() {
        let apps = parse_user_apps(LIST_JSON.as_bytes()).unwrap();
        assert_eq!(apps.len(), 3);
        assert_eq!(
            apps[0].reference,
            reference("app/org.gnome.Calculator/x86_64/stable")
        );
        assert_eq!(apps[0].origin, name_of("flathub"));
        assert_eq!(apps[0].version.as_deref(), Some("47.2"));
        assert_eq!(apps[2].reference.branch(), "devel");
        assert_eq!(apps[2].origin, name_of("local"));
        assert_eq!(apps[2].version, None, "an empty version is none");
        // Flatpak prints the first 12 digits of the commit: kept as such.
        assert_eq!(apps[0].active, Some(prefix("4c0f6a1b9e27")));
        assert_eq!(apps[2].active, Some(prefix("0123456789ab")));
        assert!(apps[2].active.unwrap().starts(COMMIT.parse().unwrap()));
    }

    fn prefix(text: &str) -> CommitPrefix {
        text.parse().unwrap()
    }

    #[test]
    fn twelve_digits_are_a_prefix_and_nothing_else_is() {
        let json = |active: &str| {
            format!(
                r#"[{{"application_id":"org.gnome.Calculator","arch":"x86_64","branch":"stable","origin":"flathub","version":"1","active_commit":"{active}"}}]"#
            )
        };
        let apps = parse_user_apps(json(&COMMIT[..12]).as_bytes()).unwrap();
        assert_eq!(apps[0].active, Some(prefix(&COMMIT[..12])));
        let upper = COMMIT[..12].to_uppercase();
        // A whole commit is not what Flatpak prints, and never a prefix.
        for not_a_prefix in ["", "-", COMMIT, &COMMIT[..11], &COMMIT[..13], &upper, "xyz"] {
            let apps = parse_user_apps(json(not_a_prefix).as_bytes()).unwrap();
            assert_eq!(apps[0].active, None, "{not_a_prefix}");
        }
    }

    #[test]
    fn a_prefix_matches_only_the_commits_it_starts() {
        let active = prefix(&COMMIT[..12]);
        assert!(active.starts(COMMIT.parse().unwrap()));
        // The same 12 digits, another commit: a match, the limit of what
        // `flatpak list` says.
        let same_start = format!("{}{}", &COMMIT[..12], "f".repeat(52));
        assert!(active.starts(same_start.parse().unwrap()));
        let other = format!("f{}", &COMMIT[1..]);
        assert!(!active.starts(other.parse().unwrap()));
        assert_eq!(active.to_string(), &COMMIT[..12]);
    }

    #[test]
    fn a_version_is_shown_only_when_it_is_plain() {
        let version = |text: &str| {
            let json = format!(
                r#"[{{"application_id":"org.gnome.Calculator","arch":"x86_64","branch":"stable","origin":"flathub","version":"{text}","active_commit":""}}]"#
            );
            parse_user_apps(json.as_bytes()).unwrap().remove(0).version
        };
        assert_eq!(version("1.2.3-beta"), Some("1.2.3-beta".to_string()));
        assert_eq!(version("-"), None);
        assert_eq!(version(""), None);
        assert_eq!(version(&"1".repeat(128)), Some("1".repeat(128)));
        assert_eq!(version(&"1".repeat(129)), None);
        assert_eq!(version("1\\n2"), None);
    }

    #[test]
    fn no_app_is_an_empty_list() {
        assert_eq!(parse_user_apps(b"").unwrap(), Vec::new());
        assert_eq!(parse_user_apps(b"[]").unwrap(), Vec::new());
        assert_eq!(parse_user_apps(b"[]\n").unwrap(), Vec::new());
    }

    fn app_json(application: &str, arch: &str, branch: &str, origin: &str) -> String {
        format!("[{}]", app_object(application, arch, branch, origin))
    }

    #[test]
    fn apps_that_are_not_the_shape_are_malformed() {
        let twice = format!(
            "[{},{}]",
            app_object("org.gnome.Calculator", "x86_64", "stable", "flathub"),
            app_object("org.gnome.Calculator", "x86_64", "stable", "other")
        );
        let cases: Vec<(&str, String)> = vec![
            ("not JSON", "not json".to_string()),
            ("an object", "{}".to_string()),
            ("trailing text", "[] x".to_string()),
            (
                "a field too many",
                r#"[{"application_id":"org.gnome.Calculator","arch":"x86_64","branch":"stable","origin":"flathub","version":"1","active_commit":"","installed_size":"3"}]"#
                    .to_string(),
            ),
            (
                "a field missing",
                r#"[{"application_id":"org.gnome.Calculator","arch":"x86_64","branch":"stable","version":"1","active_commit":""}]"#
                    .to_string(),
            ),
            (
                "no version",
                r#"[{"application_id":"org.gnome.Calculator","arch":"x86_64","branch":"stable","origin":"flathub","active_commit":""}]"#
                    .to_string(),
            ),
            (
                "no active commit",
                r#"[{"application_id":"org.gnome.Calculator","arch":"x86_64","branch":"stable","origin":"flathub","version":"1"}]"#
                    .to_string(),
            ),
            (
                "the --columns names as keys",
                r#"[{"application":"org.gnome.Calculator","arch":"x86_64","branch":"stable","origin":"flathub","version":"1","active":"0123456789ab"}]"#
                    .to_string(),
            ),
            (
                "a wrong type",
                r#"[{"application_id":3,"arch":"x86_64","branch":"stable","origin":"flathub","version":"1","active_commit":""}]"#
                    .to_string(),
            ),
            ("an id of two elements", app_json("org.gnome", "x86_64", "stable", "flathub")),
            ("an id with a slash", app_json("org.gnome.Calc/../x", "x86_64", "stable", "flathub")),
            ("an empty id", app_json("", "x86_64", "stable", "flathub")),
            ("an arch with a slash", app_json("org.gnome.Calculator", "x86/64", "stable", "flathub")),
            ("an arch with a dash", app_json("org.gnome.Calculator", "x86-64", "stable", "flathub")),
            ("a branch starting with -", app_json("org.gnome.Calculator", "x86_64", "-x", "flathub")),
            ("an origin with a space", app_json("org.gnome.Calculator", "x86_64", "stable", "bad origin")),
            ("an empty origin", app_json("org.gnome.Calculator", "x86_64", "stable", "")),
            ("an app twice", twice),
        ];
        for (label, json) in cases {
            malformed_apps(label, parse_user_apps(json.as_bytes()));
        }
    }

    fn many_apps(count: usize) -> String {
        let rows: Vec<String> = (0..count)
            .map(|i| {
                format!(
                    r#"{{"application_id":"org.example.A{i}","arch":"x86_64","branch":"stable","origin":"flathub","version":"1.0","active_commit":""}}"#
                )
            })
            .collect();
        format!("[{}]", rows.join(","))
    }

    #[test]
    fn apps_are_bounded_in_number_and_bytes() {
        assert_eq!(MAX_USER_APPS, 4096);
        assert_eq!(
            parse_user_apps(many_apps(MAX_USER_APPS).as_bytes())
                .unwrap()
                .len(),
            4096
        );
        malformed_apps(
            "4097 apps",
            parse_user_apps(many_apps(MAX_USER_APPS + 1).as_bytes()),
        );
        assert_eq!(MAX_APPS_BYTES, 1024 * 1024);
        malformed_apps(
            "past the bytes",
            parse_user_apps(&vec![b' '; MAX_APPS_BYTES + 1]),
        );
    }

    #[test]
    fn the_same_id_on_two_branches_is_two_apps() {
        let json = format!(
            "[{},{}]",
            app_object("org.gnome.Calculator", "x86_64", "stable", "flathub"),
            app_object("org.gnome.Calculator", "x86_64", "beta", "flathub"),
        );
        let apps = parse_user_apps(json.as_bytes()).unwrap();
        assert_eq!(apps.len(), 2);
        assert_ne!(apps[0].reference, apps[1].reference);
    }
}

mod system {
    use super::*;

    /// A tree with `active` pointing to `target`, and the ref file of the
    /// app, read.
    fn read_with_active(target: &str) -> SystemFlatpak {
        let tree = Tree::new("active");
        tree.config(CONFIG_FLATHUB);
        tree.folder(&sys("app/org.gnome.Calculator/x86_64/stable"));
        tree.link(
            &sys("app/org.gnome.Calculator/x86_64/stable/active"),
            target,
        );
        tree.offer("flathub", "org.gnome.Calculator", "x86_64", "stable");
        tree.read()
    }

    #[test]
    fn a_deployed_app_and_its_remote_are_read() {
        let tree = calculator_tree("sys-good");
        let system = tree.read();
        assert_eq!(system.apps, vec![calculator()]);
        assert_eq!(
            system.remotes,
            vec![system_remote("flathub", true, true, false)]
        );
        assert!(system.skipped.is_empty(), "{:?}", system.skipped);
    }

    #[test]
    fn a_missing_installation_is_empty_and_no_skip() {
        let tree = Tree::new("sys-absent");
        assert_eq!(tree.read(), SystemFlatpak::default());
        // The folders above it are there, it is not.
        tree.folder("var/lib");
        assert_eq!(tree.read(), SystemFlatpak::default());
        // Only its folder: nothing in it.
        tree.folder(&sys(""));
        assert_eq!(tree.read(), SystemFlatpak::default());
    }

    #[test]
    fn the_config_is_read_without_apps_and_apps_without_the_config() {
        let tree = Tree::new("sys-half");
        tree.config(CONFIG_FLATHUB);
        let system = tree.read();
        assert_eq!(system.remotes.len(), 1);
        assert!(system.apps.is_empty());
        assert!(system.skipped.is_empty());

        // No `repo` at all: an app has no remote to come from.
        let tree = Tree::new("sys-no-repo");
        tree.deploy("org.gnome.Calculator", "x86_64", "stable");
        let system = tree.read();
        assert!(system.remotes.is_empty());
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::OriginUnknown, 1)]);
    }

    #[test]
    fn active_is_one_hexadecimal_component() {
        let upper = COMMIT.to_uppercase();
        let two = format!("{COMMIT}/{COMMIT}");
        let slash = format!("{COMMIT}/");
        let dot = format!("./{COMMIT}");
        let absolute = format!("/{COMMIT}");
        for target in [
            "../x",
            "..",
            ".",
            "a/b",
            "/etc",
            two.as_str(),
            slash.as_str(),
            dot.as_str(),
            absolute.as_str(),
            upper.as_str(),
            &COMMIT[..12],
            "not-a-commit",
        ] {
            let system = read_with_active(target);
            assert!(system.apps.is_empty(), "{target}: {:?}", system.apps);
            assert_eq!(system.skipped, vec![(SystemSkip::BadName, 1)], "{target}");
        }
    }

    #[test]
    fn active_that_is_not_a_link_or_leads_nowhere_is_left_out() {
        // A folder where the link should be.
        let tree = Tree::new("active-dir");
        tree.config(CONFIG_FLATHUB);
        tree.folder(&sys("app/org.gnome.Calculator/x86_64/stable/active"));
        tree.offer("flathub", "org.gnome.Calculator", "x86_64", "stable");
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::BadName, 1)]);

        // A good name for a commit folder that is not there.
        let system = read_with_active(COMMIT);
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::Unreadable, 1)]);

        // No `active` at all: an install that did not finish.
        let tree = Tree::new("active-none");
        tree.config(CONFIG_FLATHUB);
        tree.folder(&sys("app/org.gnome.Calculator/x86_64/stable"));
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::Unreadable, 1)]);
    }

    /// A good tree with one link put in it: the link's own place is left
    /// out, and everything else is read as before.
    fn assert_link_left_out(label: &str, path: &str, target: &str) {
        let tree = calculator_tree("link");
        tree.link(&sys(path), target);
        let system = tree.read();
        assert_eq!(system.apps, vec![calculator()], "{label}");
        assert_eq!(system.remotes.len(), 1, "{label}");
        assert_eq!(system.skipped, vec![(SystemSkip::Link, 1)], "{label}");
    }

    #[test]
    fn a_link_is_never_followed() {
        assert_link_left_out("an id folder", "app/org.evil.App", "org.gnome.Calculator");
        assert_link_left_out(
            "an arch folder",
            "app/org.gnome.Calculator/aarch64",
            "x86_64",
        );
        assert_link_left_out(
            "a branch folder",
            "app/org.gnome.Calculator/x86_64/beta",
            "stable",
        );
    }

    #[test]
    fn a_link_in_place_of_a_folder_or_a_file_leaves_it_out() {
        // The commit folder `active` leads to.
        let tree = Tree::new("link-commit");
        tree.config(CONFIG_FLATHUB);
        tree.folder(&sys("elsewhere"));
        let elsewhere = tree.path(&sys("elsewhere"));
        tree.link(
            &sys(&format!("app/org.gnome.Calculator/x86_64/stable/{COMMIT}")),
            elsewhere.to_str().unwrap(),
        );
        tree.link(
            &sys("app/org.gnome.Calculator/x86_64/stable/active"),
            COMMIT,
        );
        tree.offer("flathub", "org.gnome.Calculator", "x86_64", "stable");
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::Link, 1)]);

        // `app` itself.
        let tree = Tree::new("link-app");
        tree.config(CONFIG_FLATHUB);
        tree.link(&sys("app"), "repo");
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.remotes.len(), 1);
        assert_eq!(system.skipped, vec![(SystemSkip::Link, 1)]);

        // `repo`, with a good config behind the link.
        let tree = Tree::new("link-repo");
        tree.file(&sys("elsewhere/config"), CONFIG_FLATHUB.as_bytes());
        tree.link(&sys("repo"), "elsewhere");
        let system = tree.read();
        assert!(system.remotes.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::Link, 1)]);

        // `repo/config`.
        let tree = Tree::new("link-config");
        tree.file("elsewhere.conf", CONFIG_FLATHUB.as_bytes());
        tree.folder(&sys("repo"));
        tree.link(&sys("repo/config"), "../../../../elsewhere.conf");
        let system = tree.read();
        assert!(system.remotes.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::Link, 1)]);

        // The ref file, even to nowhere.
        let tree = Tree::new("link-ref");
        tree.config(CONFIG_FLATHUB);
        tree.deploy("org.gnome.Calculator", "x86_64", "stable");
        tree.folder(&sys(
            "repo/refs/remotes/flathub/app/org.gnome.Calculator/x86_64",
        ));
        tree.link(
            &sys("repo/refs/remotes/flathub/app/org.gnome.Calculator/x86_64/stable"),
            "nowhere",
        );
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::Link, 1)]);

        // The installation's own folder, with a good tree behind the link.
        let tree = Tree::new("link-installation");
        tree.file("var/lib/real/repo/config", CONFIG_FLATHUB.as_bytes());
        tree.link("var/lib/flatpak", "real");
        assert_eq!(tree.read().remotes, Vec::new());
        assert_eq!(tree.read().skipped, vec![(SystemSkip::Link, 1)]);
    }

    #[test]
    fn what_others_can_write_is_refused() {
        type Skipped = Vec<(SystemSkip, usize)>;
        type Case = (&'static str, String, u32, usize, usize, Skipped);
        let ref_file = "repo/refs/remotes/flathub/app/org.gnome.Calculator/x86_64/stable";
        let commit = format!("app/org.gnome.Calculator/x86_64/stable/{COMMIT}");
        let cases: Vec<Case> = vec![
            (
                "the installation",
                "var/lib/flatpak".to_string(),
                0o775,
                0,
                0,
                vec![(SystemSkip::NotOwned, 1)],
            ),
            (
                "app",
                sys("app"),
                0o775,
                0,
                1,
                vec![(SystemSkip::NotOwned, 1)],
            ),
            (
                "an id folder",
                sys("app/org.gnome.Calculator"),
                0o775,
                0,
                1,
                vec![(SystemSkip::NotOwned, 1)],
            ),
            (
                "an arch folder",
                sys("app/org.gnome.Calculator/x86_64"),
                0o757,
                0,
                1,
                vec![(SystemSkip::NotOwned, 1)],
            ),
            (
                "a branch folder",
                sys("app/org.gnome.Calculator/x86_64/stable"),
                0o775,
                0,
                1,
                vec![(SystemSkip::NotOwned, 1)],
            ),
            (
                "the commit folder",
                sys(&commit),
                0o777,
                0,
                1,
                vec![(SystemSkip::NotOwned, 1)],
            ),
            (
                "the ref file",
                sys(ref_file),
                0o666,
                0,
                1,
                vec![(SystemSkip::NotOwned, 1)],
            ),
            (
                "the ref's id folder",
                sys("repo/refs/remotes/flathub/app/org.gnome.Calculator"),
                0o775,
                0,
                1,
                vec![(SystemSkip::NotOwned, 1)],
            ),
            (
                "the config file",
                sys("repo/config"),
                0o664,
                1,
                0,
                vec![(SystemSkip::NotOwned, 1)],
            ),
            (
                "a remote's refs folder",
                sys("repo/refs/remotes/flathub"),
                0o775,
                0,
                1,
                vec![(SystemSkip::NotOwned, 1), (SystemSkip::OriginUnknown, 1)],
            ),
            (
                "repo",
                sys("repo"),
                0o775,
                0,
                0,
                vec![(SystemSkip::NotOwned, 1), (SystemSkip::OriginUnknown, 1)],
            ),
        ];
        for (label, path, mode, apps, remotes, skipped) in cases {
            let tree = calculator_tree("writable");
            chmod(&tree.path(&path), mode);
            let system = tree.read();
            assert_eq!(system.apps.len(), apps, "{label}: apps");
            assert_eq!(system.remotes.len(), remotes, "{label}: remotes");
            assert_eq!(system.skipped, skipped, "{label}: skipped");
        }
    }

    #[test]
    fn an_app_nobody_or_everybody_offers_has_no_origin() {
        // Two remotes offer it.
        let tree = Tree::new("two-origins");
        tree.config(CONFIG_FLATHUB);
        tree.deploy("org.gnome.Calculator", "x86_64", "stable");
        tree.offer("flathub", "org.gnome.Calculator", "x86_64", "stable");
        tree.offer("mirror", "org.gnome.Calculator", "x86_64", "stable");
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::OriginUnknown, 1)]);

        // None does (another app's ref is there, the folder is too).
        let tree = Tree::new("no-origin");
        tree.config(CONFIG_FLATHUB);
        tree.deploy("org.gnome.Calculator", "x86_64", "stable");
        tree.offer("flathub", "org.gnome.Maps", "x86_64", "stable");
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::OriginUnknown, 1)]);

        // Another branch's ref is not this one's.
        let tree = Tree::new("other-branch");
        tree.config(CONFIG_FLATHUB);
        tree.deploy("org.gnome.Calculator", "x86_64", "stable");
        tree.offer("flathub", "org.gnome.Calculator", "x86_64", "beta");
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::OriginUnknown, 1)]);
    }

    #[test]
    fn the_one_remote_that_offers_the_app_is_its_origin() {
        let tree = Tree::new("one-origin");
        tree.config(CONFIG_FLATHUB);
        tree.deploy("org.gnome.Calculator", "x86_64", "stable");
        tree.offer("flathub", "org.gnome.Maps", "x86_64", "stable");
        tree.offer("mirror", "org.gnome.Calculator", "x86_64", "stable");
        let system = tree.read();
        assert_eq!(
            system.apps,
            vec![SystemApp {
                reference: reference("app/org.gnome.Calculator/x86_64/stable"),
                origin: name_of("mirror"),
            }]
        );
        assert!(system.skipped.is_empty());
    }

    #[test]
    fn a_ref_file_that_is_not_a_small_regular_file_is_refused() {
        let tree = Tree::new("ref-big");
        tree.config(CONFIG_FLATHUB);
        tree.deploy("org.gnome.Calculator", "x86_64", "stable");
        let big = vec![b'a'; MAX_REF_FILE_BYTES as usize + 1];
        tree.file(
            &sys("repo/refs/remotes/flathub/app/org.gnome.Calculator/x86_64/stable"),
            &big,
        );
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::TooLarge, 1)]);

        // Exactly the bound is fine.
        let tree = Tree::new("ref-bound");
        tree.config(CONFIG_FLATHUB);
        tree.deploy("org.gnome.Calculator", "x86_64", "stable");
        tree.file(
            &sys("repo/refs/remotes/flathub/app/org.gnome.Calculator/x86_64/stable"),
            &vec![b'a'; MAX_REF_FILE_BYTES as usize],
        );
        assert_eq!(tree.read().apps.len(), 1);

        // A folder where the file is.
        let tree = Tree::new("ref-dir");
        tree.config(CONFIG_FLATHUB);
        tree.deploy("org.gnome.Calculator", "x86_64", "stable");
        tree.folder(&sys(
            "repo/refs/remotes/flathub/app/org.gnome.Calculator/x86_64/stable",
        ));
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::BadName, 1)]);
    }

    #[test]
    fn names_that_are_not_ids_arches_or_branches_are_never_opened() {
        let tree = calculator_tree("bad-names");
        // Not an id: two elements, a leading digit, a space, a dot start.
        for bad in [
            "org.gnome",
            "org.1gnome.App",
            "org.gnome.A b",
            ".org.gnome.App",
        ] {
            tree.folder(&sys(&format!("app/{bad}")));
        }
        tree.folder(&sys("app/org.gnome.Calculator/x86-64"));
        tree.folder(&sys("app/org.gnome.Calculator/x86_64/-beta"));
        let system = tree.read();
        assert_eq!(system.apps, vec![calculator()]);
        assert_eq!(system.skipped, vec![(SystemSkip::BadName, 6)]);
    }

    #[test]
    fn the_bounds_are_the_designs() {
        assert_eq!(MAX_APP_IDS, 4096);
        assert_eq!(MAX_ARCHES, 8);
        assert_eq!(MAX_BRANCHES, 8);
        assert_eq!(MAX_SYSTEM_APPS, 2048);
        assert_eq!(MAX_SYSTEM_REMOTES, 64);
        assert_eq!(MAX_CONFIG_BYTES, 64 * 1024);
        assert_eq!(MAX_GROUP_LINES, 512);
        assert_eq!(MAX_LINE_BYTES, 4096);
        assert_eq!(MAX_REF_FILE_BYTES, 128);
    }

    #[test]
    fn past_4096_ids_the_rest_is_not_read() {
        let tree = Tree::new("too-many-ids");
        tree.config(CONFIG_FLATHUB);
        for i in 0..=MAX_APP_IDS {
            tree.folder(&sys(&format!("app/org.example.A{i:05}")));
        }
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::TooMany, 1)]);
    }

    #[test]
    fn past_8_arches_or_8_branches_the_rest_is_not_read() {
        let tree = Tree::new("too-many-arches");
        tree.config(CONFIG_FLATHUB);
        for i in 0..=MAX_ARCHES {
            tree.folder(&sys(&format!("app/org.gnome.Calculator/a{i}")));
        }
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::TooMany, 1)]);

        let tree = Tree::new("too-many-branches");
        tree.config(CONFIG_FLATHUB);
        for i in 0..=MAX_BRANCHES {
            tree.folder(&sys(&format!("app/org.gnome.Calculator/x86_64/b{i}")));
        }
        let system = tree.read();
        assert!(system.apps.is_empty());
        assert!(system.skipped.contains(&(SystemSkip::TooMany, 1)));
    }

    #[test]
    fn past_2048_apps_the_rest_is_not_kept() {
        let tree = Tree::new("too-many-apps");
        tree.config(CONFIG_FLATHUB);
        for i in 0..=MAX_SYSTEM_APPS {
            tree.install("flathub", &format!("org.example.A{i:05}"));
        }
        let system = tree.read();
        assert_eq!(system.apps.len(), MAX_SYSTEM_APPS);
        assert_eq!(system.skipped, vec![(SystemSkip::TooMany, 1)]);
    }

    fn read_config_bytes(bytes: &[u8]) -> SystemFlatpak {
        let tree = Tree::new("config");
        tree.file(&sys("repo/config"), bytes);
        tree.read()
    }

    fn read_config_text(text: &str) -> SystemFlatpak {
        read_config_bytes(text.as_bytes())
    }

    fn group(name: &str, lines: &[&str]) -> String {
        let mut text = format!("[remote \"{name}\"]\n");
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        text
    }

    #[test]
    fn a_realistic_config_gives_each_remote_its_three_facts() {
        let system = read_config_text(CONFIG_REALISTIC);
        assert!(system.skipped.is_empty());
        assert_eq!(
            system.remotes,
            vec![
                system_remote("flathub", true, true, false),
                system_remote("flathub-beta", false, true, false),
                system_remote("fedora-test", false, false, false),
                system_remote("paused", true, true, true),
            ]
        );
    }

    #[test]
    fn only_a_true_or_a_one_checks_signatures_and_disables() {
        let url = "url=https://dl.flathub.org/repo/";
        let read = |lines: &[&str]| read_config_text(&group("a", lines)).remotes.remove(0);
        // The default is to check.
        assert!(read(&[url]).verified);
        assert!(read(&[url, "gpg-verify=true"]).verified);
        assert!(read(&[url, "gpg-verify = true"]).verified);
        assert!(!read(&[url, "gpg-verify=false"]).verified);
        assert!(!read(&[url, "gpg-verify=maybe"]).verified);
        assert!(!read(&[url, "gpg-verify="]).verified);
        // GLib's `g_key_file_get_boolean` takes `1` as true, and `0` as false.
        assert!(read(&[url, "gpg-verify=1"]).verified);
        assert!(read(&[url, "gpg-verify = 1"]).verified);
        assert!(!read(&[url, "gpg-verify=0"]).verified);
        assert!(!read(&[url, "gpg-verify=True"]).verified);
        assert!(!read(&[url]).disabled);
        assert!(read(&[url, "xa.disable=true"]).disabled);
        assert!(read(&[url, "xa.disable=1"]).disabled);
        assert!(read(&[url, "xa.disable = 1"]).disabled);
        assert!(!read(&[url, "xa.disable=false"]).disabled);
        assert!(!read(&[url, "xa.disable=0"]).disabled);
        assert!(!read(&[url, "xa.disable=yes"]).disabled);
        assert!(!read(&[url, "xa.disable="]).disabled);
    }

    #[test]
    fn the_address_is_flathubs_only_when_it_is_exactly() {
        let read = |url: &str| {
            let line = format!("url={url}");
            read_config_text(&group("a", &[&line]))
                .remotes
                .remove(0)
                .is_flathub
        };
        assert!(read("https://dl.flathub.org/repo/"));
        assert!(read("https://dl.flathub.org/repo"));
        for other in [
            "http://dl.flathub.org/repo/",
            "https://dl.flathub.org:8443/repo/",
            "https://DL.FLATHUB.ORG/repo/",
            "https://dl.flathub.org/repo/x",
            "https://flathub.example/repo/",
            "https://user@dl.flathub.org/repo/",
            "",
        ] {
            assert!(!read(other), "{other}");
        }
        // No address at all.
        let system = read_config_text(&group("a", &["gpg-verify=true"]));
        assert!(!system.remotes[0].is_flathub);
    }

    #[test]
    fn a_later_key_replaces_an_earlier_one() {
        let other = "url=https://registry.example.org/repo/";
        let flathub = "url=https://dl.flathub.org/repo/";
        let last_is_flathub = read_config_text(&group("a", &[other, flathub]));
        assert!(last_is_flathub.remotes[0].is_flathub);
        let last_is_other = read_config_text(&group("a", &[flathub, other]));
        assert!(!last_is_other.remotes[0].is_flathub);
    }

    #[test]
    fn lines_outside_a_remote_or_commented_say_nothing() {
        let system = read_config_text(
            "[core]\nurl=https://dl.flathub.org/repo/\ngpg-verify=false\n\n[remote \"a\"]\nurl=https://dl.flathub.org/repo/\n# gpg-verify=false\n\n[other]\ngpg-verify=false\n",
        );
        assert_eq!(system.remotes, vec![system_remote("a", true, true, false)]);
        assert!(system.skipped.is_empty());
    }

    #[test]
    fn a_remote_named_twice_is_left_out_whole() {
        let flathub = group("flathub", &["url=https://dl.flathub.org/repo/"]);
        let other = group("other", &["url=https://registry.example.org/repo/"]);
        let twice = format!("{flathub}{other}{flathub}");
        let system = read_config_text(&twice);
        assert_eq!(
            system.remotes,
            vec![system_remote("other", false, true, false)]
        );
        assert_eq!(system.skipped, vec![(SystemSkip::BadName, 1)]);

        let thrice = format!("{flathub}{other}{flathub}{flathub}");
        let system = read_config_text(&thrice);
        assert_eq!(system.remotes.len(), 1);
        assert_eq!(system.skipped, vec![(SystemSkip::BadName, 2)]);
    }

    #[test]
    fn a_remote_with_a_bad_name_is_left_out() {
        let text = format!(
            "{}{}{}{}",
            group("bad name", &["url=https://dl.flathub.org/repo/"]),
            group("", &["url=https://dl.flathub.org/repo/"]),
            group("-x", &["url=https://dl.flathub.org/repo/"]),
            group("good", &["url=https://dl.flathub.org/repo/"]),
        );
        let system = read_config_text(&text);
        assert_eq!(
            system.remotes,
            vec![system_remote("good", true, true, false)]
        );
        assert_eq!(system.skipped, vec![(SystemSkip::BadName, 3)]);
    }

    #[test]
    fn a_group_of_more_than_512_lines_is_left_out() {
        let build = |body: usize| {
            let mut lines = vec!["url=https://dl.flathub.org/repo/"];
            lines.resize(body, "xa.x=1");
            format!(
                "{}{}{}",
                group("first", &["url=https://dl.flathub.org/repo/"]),
                group("big", &lines),
                group("tail", &["url=https://dl.flathub.org/repo/"]),
            )
        };
        // 512 lines under the header: kept.
        let system = read_config_text(&build(MAX_GROUP_LINES));
        assert_eq!(system.remotes.len(), 3);
        assert!(system.skipped.is_empty());
        // One more: that remote only is left out.
        let system = read_config_text(&build(MAX_GROUP_LINES + 1));
        let names: Vec<&str> = system.remotes.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["first", "tail"]);
        assert_eq!(system.skipped, vec![(SystemSkip::TooLarge, 1)]);
    }

    #[test]
    fn past_64_remotes_the_rest_is_left_out() {
        let mut text = String::new();
        for i in 0..=MAX_SYSTEM_REMOTES {
            text.push_str(&group(&format!("r{i}"), &["url=https://a.example/"]));
        }
        let system = read_config_text(&text);
        assert_eq!(system.remotes.len(), MAX_SYSTEM_REMOTES);
        assert_eq!(system.skipped, vec![(SystemSkip::TooMany, 1)]);
    }

    #[test]
    fn a_config_past_64_kib_or_with_a_long_line_is_not_read() {
        let text = group("flathub", &["url=https://dl.flathub.org/repo/"]);
        // Blank lines first, so the file is exactly the bound.
        let pad = |total: usize| format!("{}{text}", "\n".repeat(total - text.len()));
        let at_bound = read_config_text(&pad(MAX_CONFIG_BYTES as usize));
        assert_eq!(at_bound.remotes.len(), 1);
        assert!(at_bound.skipped.is_empty());
        let over = read_config_text(&pad(MAX_CONFIG_BYTES as usize + 1));
        assert!(over.remotes.is_empty());
        assert_eq!(over.skipped, vec![(SystemSkip::TooLarge, 1)]);

        let long = format!(
            "[remote \"flathub\"]\nurl={}\n",
            "a".repeat(MAX_LINE_BYTES + 1)
        );
        let system = read_config_text(&long);
        assert!(system.remotes.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::TooLarge, 1)]);
    }

    #[test]
    fn a_config_that_is_not_text_is_not_read() {
        let system = read_config_bytes(b"[remote \"flathub\"]\nurl=\xff\xfe\n");
        assert!(system.remotes.is_empty());
        assert_eq!(system.skipped, vec![(SystemSkip::Unreadable, 1)]);
        assert_eq!(read_config_text(""), SystemFlatpak::default());
    }

    #[test]
    fn the_same_app_in_the_users_and_the_systems_installation_stays_apart() {
        // The system's copy is read from the files, the user's is Flatpak's
        // own answer: two lists, never one.
        let tree = calculator_tree("both");
        let answers = [
            (
                FlatpakArgv::Remotes,
                printed(&remotes_json(&[flathub_row()])),
            ),
            (FlatpakArgv::ListInstalledApps, printed(LIST_JSON)),
        ];
        let case = detected(&answers, tree);
        let (user, system) = case.backend.installed_split().unwrap();
        assert!(user
            .iter()
            .any(|app| app.reference.id() == "org.gnome.Calculator"));
        assert_eq!(system, [calculator()].as_slice());
        // What the plans touch is the person's installation only.
        let names: Vec<String> = case
            .backend
            .installed()
            .unwrap()
            .into_iter()
            .map(|package| package.name.to_string())
            .collect();
        assert_eq!(
            names
                .iter()
                .filter(|n| *n == "org.gnome.Calculator")
                .count(),
            1
        );
        assert_user_only(&case.fixture);
    }
}

mod matrix {
    use super::*;

    /// The state detection finds for these remotes and this system config,
    /// and what it asked on the way: only the person's remotes.
    fn state_of(remotes: &str, system: Option<&str>) -> FlathubState {
        let tree = Tree::new("matrix");
        if let Some(config) = system {
            tree.config(config);
        }
        let case = detect_with(remotes, tree);
        assert_eq!(
            asked(&case.fixture),
            argvs(&[FlatpakArgv::Remotes]),
            "detection runs the person's remotes and nothing else"
        );
        assert_user_only(&case.fixture);
        case.backend.flathub().clone()
    }

    fn user(name: &str, also_system: bool) -> FlathubState {
        FlathubState::User {
            name: name_of(name),
            also_system,
        }
    }

    fn assert_broken(detection: Detection) {
        match detection {
            Detection::Broken(Missing::Program(path)) => {
                assert_eq!(path, Program::Flatpak.path());
            }
            other => panic!("expected Broken, got {other:?}"),
        }
    }

    #[test]
    fn without_the_program_the_source_is_absent_and_nothing_runs() {
        let fixture = FixtureExec::new()
            .answering(
                NO_FLATPAK,
                FixtureAnswer::Error(ExecError::Missing(Program::Flatpak)),
            )
            .answering_query(argv_of(&FlatpakArgv::Remotes), printed(REMOTES_EMPTY_JSON))
            .into_shared();
        // Even with the system's installation there.
        let tree = calculator_tree("absent");
        let err = FlatpakBackend::detect(exec_of(&fixture), tree.root.clone(), None).unwrap_err();
        match err {
            Detection::Absent(info) => {
                assert_eq!(
                    info.how_to_add,
                    HowToAdd::InstallPackage("flatpak".parse::<PackageName>().unwrap())
                );
                assert!(info.link.is_none());
            }
            other => panic!("expected Absent, got {other:?}"),
        }
        assert!(fixture.queries().is_empty(), "no run before the check");
        assert_eq!(fixture.runs(), 0);
    }

    #[test]
    fn a_refusing_runner_is_not_supported_yet() {
        let tree = Tree::new("refuse");
        let err =
            FlatpakBackend::detect(Arc::new(Exec::Refuse), tree.root.clone(), None).unwrap_err();
        assert!(matches!(err, Detection::NotSupportedYet), "{err:?}");
    }

    #[test]
    fn remotes_that_cannot_be_read_make_it_broken() {
        let failing = runner(&[(FlatpakArgv::Remotes, exited(1))]);
        assert_broken(refusal(&failing));
        let garbled = runner(&[(FlatpakArgv::Remotes, printed("not json"))]);
        assert_broken(refusal(&garbled));
        let empty = runner(&[(FlatpakArgv::Remotes, printed(""))]);
        assert_broken(refusal(&empty));
        let unanswered = runner(&[]);
        assert_broken(refusal(&unanswered));
        let too_big = runner(&[(
            FlatpakArgv::Remotes,
            FixtureAnswer::Error(ExecError::StdoutTooLarge(Program::Flatpak)),
        )]);
        assert_broken(refusal(&too_big));
    }

    #[test]
    fn the_state_of_flathub_follows_the_remotes_and_the_system() {
        let other_url = "https://flathub.example/repo/";
        let cases: Vec<(&str, String, Option<&str>, FlathubState)> = vec![
            ("nowhere", remotes_json(&[]), None, FlathubState::Nowhere),
            (
                "the person's",
                remotes_json(&[flathub_row()]),
                None,
                user("flathub", false),
            ),
            (
                "the system's only",
                remotes_json(&[]),
                Some(CONFIG_FLATHUB),
                FlathubState::SystemOnly {
                    name: name_of("flathub"),
                },
            ),
            (
                "both",
                remotes_json(&[flathub_row()]),
                Some(CONFIG_FLATHUB),
                user("flathub", true),
            ),
            (
                "named flathub, another address",
                remotes_json(&[("flathub", "Flathub", other_url, "")]),
                None,
                FlathubState::Foreign,
            ),
            (
                "named flathub, signatures off",
                remotes_json(&[("flathub", "Flathub", FLATHUB_URL, "no-gpg-verify")]),
                None,
                FlathubState::Foreign,
            ),
            (
                "disabled",
                remotes_json(&[("flathub", "Flathub", FLATHUB_URL, "disabled")]),
                None,
                FlathubState::UserDisabled {
                    name: name_of("flathub"),
                    also_system: false,
                },
            ),
            (
                "disabled, and the system's",
                remotes_json(&[("flathub", "Flathub", FLATHUB_URL, "disabled")]),
                Some(CONFIG_FLATHUB),
                FlathubState::UserDisabled {
                    name: name_of("flathub"),
                    also_system: true,
                },
            ),
            (
                "under another name",
                remotes_json(&[("my-flathub", "Mine", FLATHUB_URL, "")]),
                None,
                user("my-flathub", false),
            ),
            (
                "under another name, without the final slash",
                remotes_json(&[("my-flathub", "Mine", "https://dl.flathub.org/repo", "")]),
                None,
                user("my-flathub", false),
            ),
            (
                "a foreign flathub and a real one under another name",
                remotes_json(&[
                    ("flathub", "Flathub", other_url, ""),
                    ("real", "Real", FLATHUB_URL, ""),
                ]),
                None,
                user("real", false),
            ),
            (
                "a foreign flathub is not mended by the system's",
                remotes_json(&[("flathub", "Flathub", other_url, "")]),
                Some(CONFIG_FLATHUB),
                FlathubState::Foreign,
            ),
            (
                "another remote only",
                remotes_json(&[("local", "-", "file:///srv/repo", "")]),
                None,
                FlathubState::Nowhere,
            ),
            (
                "the recorded remotes",
                REMOTES_USER_JSON.to_string(),
                None,
                user("flathub", false),
            ),
        ];
        for (label, remotes, system, expected) in cases {
            assert_eq!(state_of(&remotes, system), expected, "{label}");
        }
    }

    #[test]
    fn a_system_remote_that_is_not_usable_is_no_flathub() {
        let disabled = r#"[remote "flathub"]
url=https://dl.flathub.org/repo/
gpg-verify=true
xa.disable=true
"#;
        let unchecked = r#"[remote "flathub"]
url=https://dl.flathub.org/repo/
gpg-verify=false
"#;
        let elsewhere = r#"[remote "flathub"]
url=https://flathub.example/repo/
gpg-verify=true
"#;
        for (label, config) in [
            ("disabled", disabled),
            ("signatures off", unchecked),
            ("another address", elsewhere),
        ] {
            let state = state_of(&remotes_json(&[]), Some(config));
            assert_eq!(state, FlathubState::Nowhere, "{label}");
        }
        // Under another name it is Flathub all the same.
        let renamed = CONFIG_FLATHUB.replace("remote \"flathub\"", "remote \"flathub-system\"");
        assert_eq!(
            state_of(&remotes_json(&[]), Some(renamed.as_str())),
            FlathubState::SystemOnly {
                name: name_of("flathub-system")
            }
        );
    }

    #[test]
    fn the_system_installation_does_not_need_flatpak_to_be_read() {
        // Detection read the config and the apps from the files: its only
        // run was the person's remotes.
        let tree = calculator_tree("no-run");
        let case = detect_with(&remotes_json(&[]), tree);
        assert_eq!(case.backend.system().apps, vec![calculator()]);
        assert_eq!(case.backend.system().remotes.len(), 1);
        assert_eq!(asked(&case.fixture), argvs(&[FlatpakArgv::Remotes]));
    }

    #[test]
    fn a_flathub_named_remote_that_is_not_flathub_is_never_taken_for_it() {
        let remote = |url: &str, verified: bool| user_remote("flathub", url, false, verified);
        let system = SystemFlatpak::default();
        for (label, remotes) in [
            (
                "another address",
                vec![remote("https://flathub.example/repo/", true)],
            ),
            ("http", vec![remote("http://dl.flathub.org/repo/", true)]),
            (
                "a port",
                vec![remote("https://dl.flathub.org:8443/repo/", true)],
            ),
            (
                "capitals",
                vec![remote("https://DL.FLATHUB.ORG/repo/", true)],
            ),
            (
                "credentials",
                vec![remote("https://u:p@dl.flathub.org/repo/", true)],
            ),
            ("signatures off", vec![remote(FLATHUB_URL, false)]),
        ] {
            assert_eq!(
                flathub_state(&remotes, &system),
                FlathubState::Foreign,
                "{label}"
            );
        }
    }

    /// Every order of `count` places.
    fn permutations(count: usize) -> Vec<Vec<usize>> {
        if count == 0 {
            return vec![Vec::new()];
        }
        let mut all = Vec::new();
        for tail in permutations(count - 1) {
            for at in 0..=tail.len() {
                let mut order = tail.clone();
                order.insert(at, count - 1);
                all.push(order);
            }
        }
        all
    }

    #[test]
    fn the_state_does_not_depend_on_the_order_of_the_remotes() {
        let user_remotes = [
            user_remote("zeta-hub", FLATHUB_URL, false, true),
            user_remote("alpha-hub", FLATHUB_URL, false, true),
            user_remote("flathub", "https://flathub.example/repo/", false, true),
            user_remote("beta", "https://beta.example/repo/", false, true),
        ];
        let system_remotes = vec![
            system_remote("sys-z", true, true, false),
            system_remote("sys-a", true, true, false),
            system_remote("sys-off", true, true, true),
        ];
        let expected = user("alpha-hub", true);
        for user_order in permutations(user_remotes.len()) {
            for system_order in permutations(system_remotes.len()) {
                let users: Vec<UserRemote> = user_order
                    .iter()
                    .map(|&i| user_remotes[i].clone())
                    .collect();
                let systems: Vec<SystemRemote> = system_order
                    .iter()
                    .map(|&i| system_remotes[i].clone())
                    .collect();
                let system = SystemFlatpak {
                    remotes: systems,
                    ..SystemFlatpak::default()
                };
                assert_eq!(flathub_state(&users, &system), expected, "{user_order:?}");
            }
        }
        // The same for the system's remotes alone: the first by name.
        let system = SystemFlatpak {
            remotes: system_remotes.clone(),
            ..SystemFlatpak::default()
        };
        assert_eq!(
            flathub_state(&[], &system),
            FlathubState::SystemOnly {
                name: name_of("sys-a")
            }
        );
        let reversed = SystemFlatpak {
            remotes: system_remotes.into_iter().rev().collect(),
            ..SystemFlatpak::default()
        };
        assert_eq!(flathub_state(&[], &reversed), flathub_state(&[], &system));
    }

    #[test]
    fn a_remote_named_flathub_comes_first_among_several() {
        let remotes = vec![
            user_remote("aaa", FLATHUB_URL, false, true),
            user_remote("flathub", FLATHUB_URL, false, true),
        ];
        assert_eq!(
            flathub_state(&remotes, &SystemFlatpak::default()),
            user("flathub", false)
        );
    }
}

mod adding {
    use super::*;

    struct Adding {
        case: Detected,
        backend: FlatpakBackend,
        action: Arc<FixtureExec>,
    }

    /// A backend detected over `before`, then run through a runner that
    /// answers the addition with `add` and the next read of the remotes with
    /// `after`.
    fn adding(before: &str, system: Option<&str>, add: FixtureAnswer, after: &str) -> Adding {
        let tree = Tree::new("adding");
        if let Some(config) = system {
            tree.config(config);
        }
        let case = detect_with(before, tree);
        let action = runner(&[
            (FlatpakArgv::AddFlathub, add),
            (FlatpakArgv::Remotes, printed(after)),
        ]);
        let backend = again(&case.backend, &action);
        Adding {
            case,
            backend,
            action,
        }
    }

    fn after_flathub() -> String {
        remotes_json(&[flathub_row()])
    }

    #[test]
    fn with_flathub_nowhere_one_addition_then_one_read() {
        let case = adding("[]", None, printed(""), &after_flathub());
        assert_eq!(*case.case.backend.flathub(), FlathubState::Nowhere);
        let (_files, root) = file_root("add-nowhere", Some(FLATHUB_FILE_TEXT));
        let state = case.backend.add_flathub(&root).unwrap();
        assert_eq!(
            state,
            FlathubState::User {
                name: name_of("flathub"),
                also_system: false
            }
        );
        assert_eq!(
            asked(&case.action),
            argvs(&[FlatpakArgv::AddFlathub, FlatpakArgv::Remotes])
        );
        assert_user_only(&case.action);
    }

    #[test]
    fn the_addition_is_the_one_fixed_shape() {
        let case = adding("[]", None, printed(""), &after_flathub());
        let (_files, root) = file_root("add-shape", Some(FLATHUB_FILE_TEXT));
        case.backend.add_flathub(&root).unwrap();
        assert_eq!(
            asked(&case.action)[0],
            vec![
                Program::Flatpak.path().to_string(),
                "remote-add".to_string(),
                "--user".to_string(),
                "--if-not-exists".to_string(),
                "--from".to_string(),
                "--".to_string(),
                "flathub".to_string(),
                FLATHUB_FILE.to_string(),
            ]
        );
    }

    #[test]
    fn with_flathub_in_the_system_only_the_person_still_gets_their_own() {
        let case = adding("[]", Some(CONFIG_FLATHUB), printed(""), &after_flathub());
        assert_eq!(
            *case.case.backend.flathub(),
            FlathubState::SystemOnly {
                name: name_of("flathub")
            }
        );
        let (_files, root) = file_root("add-system", Some(FLATHUB_FILE_TEXT));
        let state = case.backend.add_flathub(&root).unwrap();
        assert_eq!(
            state,
            FlathubState::User {
                name: name_of("flathub"),
                also_system: true
            }
        );
        // One addition, and it is `--user`: the system's remote is no
        // reason to add nothing, and is never the one written to.
        assert_eq!(
            asked(&case.action),
            argvs(&[FlatpakArgv::AddFlathub, FlatpakArgv::Remotes])
        );
        assert_user_only(&case.action);
    }

    #[test]
    fn a_remote_that_is_there_means_no_run_at_all() {
        let cases = [
            (
                "enabled",
                remotes_json(&[flathub_row()]),
                FlathubState::User {
                    name: name_of("flathub"),
                    also_system: false,
                },
            ),
            (
                "disabled",
                remotes_json(&[("flathub", "Flathub", FLATHUB_URL, "disabled")]),
                FlathubState::UserDisabled {
                    name: name_of("flathub"),
                    also_system: false,
                },
            ),
            (
                "another address",
                remotes_json(&[("flathub", "Flathub", "https://flathub.example/repo/", "")]),
                FlathubState::Foreign,
            ),
            (
                "signatures off",
                remotes_json(&[("flathub", "Flathub", FLATHUB_URL, "no-gpg-verify")]),
                FlathubState::Foreign,
            ),
        ];
        for (label, before, state) in cases {
            let case = adding(&before, None, printed(""), &after_flathub());
            assert_eq!(*case.case.backend.flathub(), state, "{label}");
            let (_files, root) = file_root("add-there", Some(FLATHUB_FILE_TEXT));
            let err = case.backend.add_flathub(&root).unwrap_err();
            assert!(matches!(err, AddFlathubError::Off), "{label}: {err:?}");
            assert!(case.action.queries().is_empty(), "{label}: a run was made");
        }
    }

    #[test]
    fn a_file_that_is_refused_means_no_run() {
        // Not there.
        let case = adding("[]", None, printed(""), &after_flathub());
        let (_files, root) = file_root("add-no-file", None);
        let err = case.backend.add_flathub(&root).unwrap_err();
        assert!(
            matches!(err, AddFlathubError::File(FileRefusal::Missing)),
            "{err:?}"
        );
        assert!(case.action.queries().is_empty());

        // Another address.
        let other = FLATHUB_FILE_TEXT.replace("dl.flathub.org", "flathub.example");
        let (_files, root) = file_root("add-other-url", Some(other.as_str()));
        let err = case.backend.add_flathub(&root).unwrap_err();
        assert!(
            matches!(
                err,
                AddFlathubError::File(FileRefusal::Content(ContentRefusal::OtherUrl))
            ),
            "{err:?}"
        );
        assert!(case.action.queries().is_empty());

        // Writable by the group.
        let (_files, root) = file_root("add-writable", Some(FLATHUB_FILE_TEXT));
        chmod(&root.file(), 0o664);
        let err = case.backend.add_flathub(&root).unwrap_err();
        assert!(
            matches!(err, AddFlathubError::File(FileRefusal::Unsafe(_))),
            "{err:?}"
        );
        assert!(case.action.queries().is_empty());
    }

    #[test]
    fn a_run_that_fails_stops_before_the_second_read() {
        let case = adding("[]", None, exited(1), &after_flathub());
        let (_files, root) = file_root("add-fails", Some(FLATHUB_FILE_TEXT));
        let err = case.backend.add_flathub(&root).unwrap_err();
        assert!(
            matches!(err, AddFlathubError::Run(FlatpakReadError::Failed)),
            "{err:?}"
        );
        assert_eq!(asked(&case.action), argvs(&[FlatpakArgv::AddFlathub]));

        let gone = adding(
            "[]",
            None,
            FixtureAnswer::Error(ExecError::Missing(Program::Flatpak)),
            &after_flathub(),
        );
        let err = gone.backend.add_flathub(&root).unwrap_err();
        assert!(
            matches!(
                err,
                AddFlathubError::Run(FlatpakReadError::Exec(ExecError::Missing(Program::Flatpak)))
            ),
            "{err:?}"
        );
    }

    #[test]
    fn what_is_there_after_the_addition_must_be_flathub() {
        let cases = [
            ("nothing was added", "[]".to_string()),
            (
                "a flathub of another address",
                remotes_json(&[("flathub", "Flathub", "https://flathub.example/repo/", "")]),
            ),
            (
                "a flathub with signatures off",
                remotes_json(&[("flathub", "Flathub", FLATHUB_URL, "no-gpg-verify")]),
            ),
            (
                "a flathub that is disabled",
                remotes_json(&[("flathub", "Flathub", FLATHUB_URL, "disabled")]),
            ),
        ];
        for (label, after) in cases {
            let case = adding("[]", None, printed(""), &after);
            let (_files, root) = file_root("add-after", Some(FLATHUB_FILE_TEXT));
            let err = case.backend.add_flathub(&root).unwrap_err();
            assert!(
                matches!(err, AddFlathubError::NotFlathub),
                "{label}: {err:?}"
            );
            // The addition was made once, the remotes read once: nothing
            // is repaired or tried again.
            assert_eq!(
                asked(&case.action),
                argvs(&[FlatpakArgv::AddFlathub, FlatpakArgv::Remotes]),
                "{label}"
            );
        }
    }

    #[test]
    fn remotes_that_cannot_be_read_after_the_addition_are_an_error() {
        let case = adding("[]", None, printed(""), "not json");
        let (_files, root) = file_root("add-garbled", Some(FLATHUB_FILE_TEXT));
        let err = case.backend.add_flathub(&root).unwrap_err();
        assert!(
            matches!(err, AddFlathubError::Run(FlatpakReadError::Malformed)),
            "{err:?}"
        );
    }

    fn refreshing(remotes: &str) -> (Detected, FlatpakBackend, Arc<FixtureExec>) {
        let case = detect_with(remotes, Tree::new("refresh"));
        let action = runner(&[
            (
                FlatpakArgv::UpdateAppstream {
                    origin: name_of("flathub"),
                },
                printed(""),
            ),
            (
                FlatpakArgv::UpdateAppstream {
                    origin: name_of("local"),
                },
                printed(""),
            ),
        ]);
        let backend = again(&case.backend, &action);
        (case, backend, action)
    }

    #[test]
    fn the_appstream_of_an_enabled_checked_remote_is_refreshed() {
        let (_case, backend, action) = refreshing(REMOTES_USER_JSON);
        backend.refresh_appstream(&name_of("flathub")).unwrap();
        backend.refresh_appstream(&name_of("local")).unwrap();
        assert_eq!(
            asked(&action),
            argvs(&[
                FlatpakArgv::UpdateAppstream {
                    origin: name_of("flathub")
                },
                FlatpakArgv::UpdateAppstream {
                    origin: name_of("local")
                },
            ])
        );
        assert_user_only(&action);
        assert!(asked(&action)[0].contains(&"--appstream".to_string()));
    }

    #[test]
    fn the_appstream_of_any_other_remote_is_refused_before_a_run() {
        let (_case, backend, action) = refreshing(REMOTES_USER_JSON);
        // Disabled, signatures off, not the person's at all.
        for (label, remote) in [
            ("disabled", "off"),
            ("unchecked", "plain"),
            ("unknown", "ghost"),
        ] {
            let err = backend.refresh_appstream(&name_of(remote)).unwrap_err();
            assert!(
                matches!(err, FlatpakReadError::Exec(ExecError::Refused(_))),
                "{label}: {err:?}"
            );
        }
        // The system's remote is not the person's.
        let tree = calculator_tree("refresh-system");
        let case = detect_with(&remotes_json(&[]), tree);
        let err = again(&case.backend, &action)
            .refresh_appstream(&name_of("flathub"))
            .unwrap_err();
        assert!(matches!(err, FlatpakReadError::Exec(ExecError::Refused(_))));
        assert!(action.queries().is_empty(), "a refusal makes no run");
    }
}

mod listing {
    use super::*;

    fn with_list(list: FixtureAnswer, remotes: &str) -> Detected {
        detected(
            &[
                (FlatpakArgv::Remotes, printed(remotes)),
                (FlatpakArgv::ListInstalledApps, list),
            ],
            Tree::new("listing"),
        )
    }

    #[test]
    fn the_source_is_flatpak() {
        let case = with_list(printed(LIST_JSON), REMOTES_EMPTY_JSON);
        assert_eq!(case.backend.source(), SourceId::Flatpak);
    }

    #[test]
    fn the_installed_list_is_the_persons_apps() {
        let case = with_list(printed(LIST_JSON), REMOTES_EMPTY_JSON);
        let packages = case.backend.installed().unwrap();
        let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "org.gnome.Calculator",
                "org.mozilla.firefox",
                "com.example.Local"
            ]
        );
        assert_eq!(packages[0].version, "47.2");
        assert_eq!(packages[2].version, "", "none is shown as nothing");
        for package in &packages {
            assert_eq!(package.source, SourceId::Flatpak);
            assert_eq!(package.kind, PackageKind::App);
            assert_eq!(package.reason, InstallReason::Explicit);
            assert_eq!(package.origin, Origin::None);
        }
        assert_user_only(&case.fixture);
    }

    #[test]
    fn no_app_is_an_empty_list() {
        let case = with_list(printed(""), REMOTES_EMPTY_JSON);
        assert!(case.backend.installed().unwrap().is_empty());
        assert!(case.backend.installed_user().unwrap().is_empty());
    }

    #[test]
    fn a_list_that_cannot_be_read_is_an_error_never_an_empty_list() {
        let failing = with_list(exited(1), REMOTES_EMPTY_JSON);
        assert!(matches!(
            failing.backend.installed(),
            Err(BackendError::Refused(_))
        ));
        let garbled = with_list(printed("not json"), REMOTES_EMPTY_JSON);
        assert!(matches!(
            garbled.backend.installed(),
            Err(BackendError::Malformed { .. })
        ));
        let gone = with_list(
            FixtureAnswer::Error(ExecError::Missing(Program::Flatpak)),
            REMOTES_EMPTY_JSON,
        );
        assert!(matches!(
            gone.backend.installed(),
            Err(BackendError::Refused(_))
        ));
        let one = app_object("org.gnome.Calculator", "x86_64", "stable", "flathub");
        let twice = with_list(printed(&format!("[{one},{one}]")), REMOTES_EMPTY_JSON);
        assert!(matches!(
            twice.backend.installed(),
            Err(BackendError::Malformed { .. })
        ));
    }

    #[test]
    fn the_fingerprint_follows_what_flatpak_prints() {
        let remotes = remotes_json(&[flathub_row()]);
        let base = with_list(printed(LIST_JSON), &remotes);
        let same = with_list(printed(LIST_JSON), &remotes);
        let fingerprint = base.backend.fingerprint().unwrap();
        assert_eq!(fingerprint, same.backend.fingerprint().unwrap());
        assert_eq!(fingerprint, base.backend.fingerprint().unwrap(), "stable");

        // An app removed.
        let fewer = LIST_JSON.replace("com.example.Local", "com.example.Other");
        let changed = with_list(printed(&fewer), &remotes);
        assert_ne!(fingerprint, changed.backend.fingerprint().unwrap());
        // An app updated.
        let updated = LIST_JSON.replace("47.2", "47.3");
        let changed = with_list(printed(&updated), &remotes);
        assert_ne!(fingerprint, changed.backend.fingerprint().unwrap());
        // A remote added.
        let more = remotes_json(&[flathub_row(), ("local", "-", "file:///srv/repo", "")]);
        let changed = with_list(printed(LIST_JSON), &more);
        assert_ne!(fingerprint, changed.backend.fingerprint().unwrap());
        // A remote disabled.
        let disabled = remotes_json(&[("flathub", "Flathub", FLATHUB_URL, "disabled")]);
        let changed = with_list(printed(LIST_JSON), &disabled);
        assert_ne!(fingerprint, changed.backend.fingerprint().unwrap());
        assert_user_only(&base.fixture);
    }

    #[test]
    fn a_read_that_fails_gives_no_fingerprint() {
        let remotes = remotes_json(&[flathub_row()]);
        let case = with_list(printed(LIST_JSON), &remotes);
        let later = |answers: &[(FlatpakArgv, FixtureAnswer)]| {
            again(&case.backend, &runner(answers)).fingerprint()
        };
        let list_fails = later(&[
            (FlatpakArgv::ListInstalledApps, exited(1)),
            (FlatpakArgv::Remotes, printed(&remotes)),
        ]);
        assert!(matches!(list_fails, Err(BackendError::Refused(_))));
        let remotes_fail = later(&[
            (FlatpakArgv::ListInstalledApps, printed(LIST_JSON)),
            (FlatpakArgv::Remotes, exited(1)),
        ]);
        assert!(matches!(remotes_fail, Err(BackendError::Refused(_))));
        let list_garbled = later(&[
            (FlatpakArgv::ListInstalledApps, printed("not json")),
            (FlatpakArgv::Remotes, printed(&remotes)),
        ]);
        assert!(matches!(list_garbled, Err(BackendError::Malformed { .. })));
        let remotes_garbled = later(&[
            (FlatpakArgv::ListInstalledApps, printed(LIST_JSON)),
            (FlatpakArgv::Remotes, printed("not json")),
        ]);
        assert!(matches!(
            remotes_garbled,
            Err(BackendError::Malformed { .. })
        ));
        let nothing_answered = later(&[]);
        assert!(nothing_answered.is_err());
    }
}

mod guards {
    use super::*;

    /// The runs this part makes, and the shape of each.
    fn reads() -> Vec<FlatpakArgv> {
        vec![
            FlatpakArgv::Remotes,
            FlatpakArgv::ListInstalledApps,
            FlatpakArgv::AddFlathub,
            FlatpakArgv::UpdateAppstream {
                origin: name_of("flathub"),
            },
        ]
    }

    #[test]
    fn every_run_is_the_persons_and_names_nothing_of_the_systems() {
        for run in reads() {
            let argv = run.argv();
            assert_eq!(argv[0], Program::Flatpak.path());
            assert!(argv.iter().any(|word| word == "--user"), "{argv:?}");
            assert!(
                !argv
                    .iter()
                    .any(|word| word == "--system" || word.starts_with("--installation")),
                "{argv:?}"
            );
            // A name comes after `--`, never before.
            if let Some(names) = argv.iter().position(|word| word == "--") {
                assert!(
                    argv[names + 1..].iter().any(|word| word == "flathub"),
                    "{argv:?}"
                );
                assert!(
                    argv[..names].iter().all(|word| word != "flathub"),
                    "{argv:?}"
                );
            }
        }
    }

    #[test]
    fn every_branch_runs_user_only() {
        // All the paths of the backend over one runner: detection with the
        // system's installation there, the lists, an addition that the
        // re-read refuses, a refresh that is refused.
        let fixture = runner(&[
            (FlatpakArgv::Remotes, printed(REMOTES_EMPTY_JSON)),
            (FlatpakArgv::ListInstalledApps, printed(LIST_JSON)),
            (FlatpakArgv::AddFlathub, printed("")),
            (
                FlatpakArgv::UpdateAppstream {
                    origin: name_of("flathub"),
                },
                printed(""),
            ),
        ]);
        let tree = calculator_tree("guard");
        let backend = FlatpakBackend::detect(exec_of(&fixture), tree.root.clone(), None).unwrap();
        assert_eq!(
            *backend.flathub(),
            FlathubState::SystemOnly {
                name: name_of("flathub")
            }
        );
        backend.installed().unwrap();
        backend.installed_split().unwrap();
        backend.fingerprint().unwrap();
        let (_files, root) = file_root("guard-add", Some(FLATHUB_FILE_TEXT));
        // The re-read still shows no Flathub of the person's.
        assert!(matches!(
            backend.add_flathub(&root),
            Err(AddFlathubError::NotFlathub)
        ));
        assert!(backend.refresh_appstream(&name_of("flathub")).is_err());
        assert!(!fixture.queries().is_empty());
        assert_user_only(&fixture);
    }

    /// This part starts nothing itself: every run goes through the seam, and
    /// the system installation is read from files.
    #[test]
    fn the_readers_name_no_process_api_and_no_system_run() {
        let sources = [
            ("detect.rs", include_str!("detect.rs")),
            ("installed.rs", include_str!("installed.rs")),
            ("remotes.rs", include_str!("remotes.rs")),
            ("system_read.rs", include_str!("system_read.rs")),
        ];
        for (file, source) in sources {
            for word in ["std::process", "Command", "--system", "pkexec", "sudo"] {
                assert!(!source.contains(word), "{file} names {word}");
            }
        }
    }
}
