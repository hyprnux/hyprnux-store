//! Installs and removals for everyone, on a fixture process
//! runner and a system installation laid out by hand under a sandbox root
//! (`SystemRoot::sandbox`, read as the effective user's). No test needs
//! root: an owner that is not the trusted one is shown through the
//! runner's [`Inspect`] seam, by the path of the folder or file under the
//! sandbox's base; the mode bits and links are real.

use super::*;
use crate::admin::tests::accounts;
use crate::backend::transaction::flatpak_everyone_plan_for_tests;
use crate::ident::FlatpakInstallation;

/// `run` for everyone.
fn sys(run: FlatpakArgv) -> FlatpakArgv {
    run.in_scope(FlatpakInstallation::System).unwrap()
}

/// The reviewed install step, for everyone.
fn everyone_step() -> Step {
    flatpak_everyone_plan_for_tests(Some(
        Metadata::parse(SHOWN.as_bytes()).unwrap().permissions(),
    ))
    .steps()[0]
        .clone()
}

/// The system installation's Flathub, as Flatpak adds it.
const CONFIG_FLATHUB: &str = "[core]\nrepo_version=1\nmode=bare-user-only\n\n\
    [remote \"flathub\"]\nurl=https://dl.flathub.org/repo/\ngpg-verify=true\n";

/// A remote named `flathub` that is not Flathub.
const CONFIG_FOREIGN: &str = "[core]\nrepo_version=1\n\n\
    [remote \"flathub\"]\nurl=https://example.org/repo/\ngpg-verify=true\n";

/// The store's Flathub file, as it ships (its key shortened).
const FLATHUB_FILE_TEXT: &str = "[Flatpak Repo]\nTitle=Flathub\n\
    Url=https://dl.flathub.org/repo/\nHomepage=https://flathub.org/\n\
    GPGKey=mQINBFlD2sABEADsiUZUOYBg1UdD+/AAAAAAkQ==\n";

/// The path of Firefox's ref under the base, and its folders.
const REF_LEVELS: [&str; 11] = [
    "",
    "var",
    "var/lib",
    "var/lib/flatpak",
    "var/lib/flatpak/repo",
    "var/lib/flatpak/repo/refs",
    "var/lib/flatpak/repo/refs/remotes",
    "var/lib/flatpak/repo/refs/remotes/flathub",
    "var/lib/flatpak/repo/refs/remotes/flathub/app",
    "var/lib/flatpak/repo/refs/remotes/flathub/app/org.mozilla.firefox",
    "var/lib/flatpak/repo/refs/remotes/flathub/app/org.mozilla.firefox/x86_64",
];
const REF_FILE: &str =
    "var/lib/flatpak/repo/refs/remotes/flathub/app/org.mozilla.firefox/x86_64/stable";

/// The system's runs of an install as reviewed, in their order.
fn everyone_runs() -> [FlatpakArgv; 5] {
    [
        sys(list_remote()),
        sys(remote_commit()),
        sys(remote_metadata()),
        sys(pull()),
        sys(deploy()),
    ]
}

/// A fixture where the system's remote is as reviewed, the add of Flathub
/// and both install runs end cleanly; `stderr` is what a failed run says.
fn everyone_remote(code: ExitKind, stderr: &str) -> FixtureExec {
    let mut fixture = FixtureExec::new()
        .answering_query(argv_of(&sys(list_remote())), printed(FOLLOWED))
        .answering_query(
            argv_of(&sys(remote_commit())),
            printed(&format!("{REVIEWED}\n")),
        )
        .answering_query(argv_of(&sys(remote_metadata())), printed(SHOWN))
        .answering_query(argv_of(&sys(FlatpakArgv::AddFlathub)), printed(""));
    for run in [sys(pull()), sys(deploy())] {
        fixture = fixture.answering_query(argv_of(&run), ended(code, stderr));
    }
    fixture
}

/// The system installation in a sandbox root, and the store's Flathub file
/// under a root of its own.
struct System {
    scratch: Scratch,
}

impl System {
    fn new(label: &str) -> Self {
        let system = Self::bare(label);
        folder(&system.flatpak());
        system
    }

    /// The sandbox's base and the Flathub file, with no installation.
    fn bare(label: &str) -> Self {
        let system = Self {
            scratch: Scratch::new(label),
        };
        folder(&system.base());
        folder(&system.scratch.path().join("files/usr/share/hyprnux-store"));
        file(
            &system
                .scratch
                .path()
                .join("files/usr/share/hyprnux-store/flathub.flatpakrepo"),
            FLATHUB_FILE_TEXT,
        );
        system
    }

    fn base(&self) -> PathBuf {
        self.scratch.path().join("root")
    }

    fn flatpak(&self) -> PathBuf {
        self.base().join("var/lib/flatpak")
    }

    fn at(&self, here: &str) -> PathBuf {
        self.base().join(here)
    }

    /// The system's `repo/config`.
    fn config(&self, text: &str) -> &Self {
        folder(&self.flatpak().join("repo"));
        file(&self.flatpak().join("repo/config"), text);
        self
    }

    fn ref_folder(&self) -> PathBuf {
        self.flatpak()
            .join("repo/refs/remotes/flathub/app/org.mozilla.firefox/x86_64")
    }

    /// The download left `content` as Firefox's ref.
    fn pulled(&self, content: &str) -> &Self {
        folder(&self.ref_folder());
        file(&self.ref_folder().join("stable"), content);
        self
    }

    fn branch(&self) -> PathBuf {
        self.flatpak().join("app/org.mozilla.firefox/x86_64/stable")
    }

    /// Flatpak deployed `commit`, with `metadata`, and made it active.
    fn deployed(&self, commit: &str, metadata: &str) -> &Self {
        folder(&self.branch().join(commit));
        file(&self.branch().join(commit).join("metadata"), metadata);
        symlink(commit, self.branch().join("active")).unwrap();
        self
    }

    fn everyone(&self, admin: bool, file_root: Option<FileRoot>) -> ForEveryone {
        let files = self.scratch.path().join("files");
        ForEveryone {
            accounts: accounts(admin),
            root: SystemRoot::sandbox(self.base()).unwrap(),
            file_root: file_root.unwrap_or_else(|| FileRoot {
                owner: rustix::process::geteuid().as_raw(),
                root: files,
            }),
        }
    }

    /// The runner of an administrator (or not), seeing through `inspect`.
    fn runner(
        &self,
        fixture: FixtureExec,
        admin: bool,
        inspect: Inspect,
    ) -> (FlatpakRunner, Arc<FixtureExec>) {
        let fixture = fixture.into_shared();
        let runner = runner_over(Exec::Fixture(Arc::clone(&fixture)), None)
            .for_everyone(Some(self.everyone(admin, None)))
            .inspecting(inspect);
        (runner, fixture)
    }

    /// The runner of an administrator, seeing what is there.
    fn admin(&self, fixture: FixtureExec) -> (FlatpakRunner, Arc<FixtureExec>) {
        self.runner(fixture, true, Inspect::default())
    }
}

/// An administrator's install for everyone as reviewed: the review read
/// again in the system installation, the download, the commit read under
/// `/var/lib/flatpak`, the deployment, and nothing to say. Fails if any run
/// is the person's, or if the order changes.
#[test]
fn an_install_for_everyone_as_reviewed_runs_in_the_system_installation_only() {
    let system = System::new("everyone-clean");
    system
        .config(CONFIG_FLATHUB)
        .pulled(&format!("{REVIEWED}\n"))
        .deployed(REVIEWED, SHOWN);
    let (runner, fixture) = system.admin(everyone_remote(ExitKind::Code(0), ""));
    let (context, reports) = collecting();
    let end = runner.run(&everyone_step(), &context).unwrap();
    assert_eq!(end, StepEnd::default());
    let runs: Vec<_> = everyone_runs().iter().map(argv_of).collect();
    assert_eq!(asked(&fixture), runs);
    assert_eq!(*reports.lock().unwrap(), crossed_and_released());
}

/// An account outside `wheel` gets no run for everyone: each step for
/// everyone is refused before anything starts, with the fixed phrase; and a
/// runner given nothing for everyone refuses even an administrator's. Fails
/// if the check comes after any run, or is skipped for one form.
#[test]
fn a_standard_account_is_refused_before_any_run() {
    let system = System::new("everyone-standard");
    system.config(CONFIG_FLATHUB).pulled(REVIEWED);
    let uninstall = flatpak_step(sys(FlatpakArgv::Uninstall {
        reference: firefox(),
    }));
    for step in [everyone_step(), uninstall] {
        let (runner, fixture) = system.runner(
            everyone_remote(ExitKind::Code(0), ""),
            false,
            Inspect::default(),
        );
        let (context, reports) = collecting();
        assert_eq!(words(runner.run(&step, &context)), EVERYONE_REFUSED);
        assert_eq!(fixture.runs(), 0);
        assert!(asked(&fixture).is_empty());
        assert!(reports.lock().unwrap().is_empty());

        let fixture = everyone_remote(ExitKind::Code(0), "").into_shared();
        let runner = runner_over(Exec::Fixture(Arc::clone(&fixture)), None);
        assert_eq!(
            words(runner.run(&step, &JobContext::detached())),
            EVERYONE_REFUSED
        );
        assert!(asked(&fixture).is_empty());
    }
}

/// Polkit decides again. A run for everyone it refuses ends with the
/// same fixed phrase, never Flatpak's words; the same words from a run of
/// the person's are just an error. Fails if the refusal is shown as a
/// plain failure, or if the person's runs read it as polkit's.
#[test]
fn a_polkit_refusal_is_the_fixed_phrase() {
    let refusals = [
        "error: Flatpak system operation Uninstall not allowed for user\n",
        "error: Authorization error: Not authorized\n",
    ];
    for said in refusals {
        let system = System::new("everyone-polkit");
        let uninstall = sys(FlatpakArgv::Uninstall {
            reference: firefox(),
        });
        let fixture =
            FixtureExec::new().answering_query(argv_of(&uninstall), ended(ExitKind::Code(1), said));
        let (runner, _) = system.admin(fixture);
        let result = runner.run(&flatpak_step(uninstall), &JobContext::detached());
        assert_eq!(words(result), EVERYONE_REFUSED, "{said:?}");

        let mine = FlatpakArgv::Uninstall {
            reference: firefox(),
        };
        let (runner, _) = answering(&mine, ended(ExitKind::Code(1), said));
        let result = runner.run(&flatpak_step(mine), &JobContext::detached());
        assert_eq!(words(result), "flatpak ended with an error", "{said:?}");
    }
    // An install's download refused by polkit too.
    let system = System::new("everyone-polkit-pull");
    system.config(CONFIG_FLATHUB);
    let (runner, fixture) = system.admin(everyone_remote(ExitKind::Code(1), refusals[0]));
    let result = runner.run(&everyone_step(), &JobContext::detached());
    assert_eq!(words(result), EVERYONE_REFUSED);
    assert!(!asked(&fixture).contains(&argv_of(&sys(deploy()))));
}

/// A system with no Flathub gets it from the store's checked file
/// and nowhere else: the one run is `remote-add` of that file, for
/// everyone; a file that is missing adds nothing and runs nothing; what is
/// there after the add must be Flathub, or nothing is installed. Fails if
/// any other source is added or the add is not checked.
#[test]
fn flathub_for_everyone_comes_from_the_checked_file_only() {
    // Added, but the system still has no Flathub after it: refused, and
    // nothing downloaded.
    let system = System::new("everyone-add");
    let (runner, fixture) = system.admin(everyone_remote(ExitKind::Code(0), ""));
    let result = runner.run(&everyone_step(), &JobContext::detached());
    assert_eq!(words(result), NO_SYSTEM_FLATHUB);
    assert_eq!(asked(&fixture), [argv_of(&sys(FlatpakArgv::AddFlathub))]);
    let added = sys(FlatpakArgv::AddFlathub).argv();
    assert_eq!(
        added[added.len() - 3..],
        [
            "--",
            "flathub",
            "/usr/share/hyprnux-store/flathub.flatpakrepo"
        ]
    );

    // The file is not there: nothing runs.
    let system = System::new("everyone-add-no-file");
    let fixture = everyone_remote(ExitKind::Code(0), "").into_shared();
    let missing = FileRoot {
        owner: rustix::process::geteuid().as_raw(),
        root: system.scratch.path().join("nowhere"),
    };
    let runner = runner_over(Exec::Fixture(Arc::clone(&fixture)), None)
        .for_everyone(Some(system.everyone(true, Some(missing))));
    let result = runner.run(&everyone_step(), &JobContext::detached());
    assert_eq!(words(result), FLATHUB_FILE_REFUSED);
    assert!(asked(&fixture).is_empty());

    // A system remote named `flathub` that is not Flathub: never repaired,
    // never used, nothing runs.
    let system = System::new("everyone-foreign");
    system.config(CONFIG_FOREIGN);
    let (runner, fixture) = system.admin(everyone_remote(ExitKind::Code(0), ""));
    let result = runner.run(&everyone_step(), &JobContext::detached());
    assert_eq!(words(result), NO_SYSTEM_FLATHUB);
    assert!(asked(&fixture).is_empty());
}

/// Condition (c): every folder from the base down to the ref, and the ref
/// file, must be root's (the sandbox's owner) and closed to the group's and
/// others' writes. One level seen as another owner's, or with a group or
/// other write bit, and the download is not read, nothing is deployed.
/// Fails if any level, the base and `/var` included, is not checked.
#[test]
fn every_level_down_to_the_download_is_roots_and_closed() {
    let someone = rustix::process::geteuid().as_raw() + 1;
    let mut levels: Vec<&str> = REF_LEVELS.to_vec();
    levels.push(REF_FILE);
    for here in levels {
        for altered in [
            Altered::Owner(someone),
            Altered::Mode(0o020),
            Altered::Mode(0o002),
        ] {
            let system = System::new("everyone-levels");
            system.config(CONFIG_FLATHUB).pulled(REVIEWED);
            let inspect = Inspect::default().altered(here, altered);
            let (runner, fixture) =
                system.runner(everyone_remote(ExitKind::Code(0), ""), true, inspect);
            let result = runner.run(&everyone_step(), &JobContext::detached());
            assert_eq!(words(result), DOWNLOAD_UNREAD, "{here} {altered:?}");
            assert!(
                !asked(&fixture).contains(&argv_of(&sys(deploy()))),
                "{here} {altered:?}"
            );
        }
    }
    // The same tree, as it is: read, and deployed.
    let system = System::new("everyone-levels-clean");
    system
        .config(CONFIG_FLATHUB)
        .pulled(REVIEWED)
        .deployed(REVIEWED, SHOWN);
    let (runner, _) = system.admin(everyone_remote(ExitKind::Code(0), ""));
    assert!(runner
        .run(&everyone_step(), &JobContext::detached())
        .is_ok());
}

/// Condition (c): the real mode bits and links too. A folder others can
/// write, or a link at any level below the installation, and nothing is
/// deployed. Fails if a link is followed or a mode is not read.
#[test]
fn a_link_or_an_open_folder_is_never_read_through() {
    type Lay = Box<dyn Fn(&System)>;
    let cases: Vec<(&str, Lay)> = vec![
        (
            "the ref, a link",
            Box::new(|s| {
                folder(&s.ref_folder());
                file(&s.base().join("elsewhere"), REVIEWED);
                symlink(s.base().join("elsewhere"), s.ref_folder().join("stable")).unwrap();
            }),
        ),
        (
            "a folder, a link",
            Box::new(|s| {
                let real = s.base().join("other/x86_64");
                folder(&real);
                file(&real.join("stable"), REVIEWED);
                folder(&s.at("var/lib/flatpak/repo/refs/remotes/flathub/app/org.mozilla.firefox"));
                symlink(&real, s.ref_folder()).unwrap();
            }),
        ),
        (
            "refs open to others",
            Box::new(|s| {
                s.pulled(REVIEWED);
                fs::set_permissions(
                    s.at("var/lib/flatpak/repo/refs"),
                    fs::Permissions::from_mode(0o777),
                )
                .unwrap();
            }),
        ),
        (
            "the ref open to others",
            Box::new(|s| {
                s.pulled(REVIEWED);
                fs::set_permissions(
                    s.ref_folder().join("stable"),
                    fs::Permissions::from_mode(0o666),
                )
                .unwrap();
            }),
        ),
    ];
    for (what, lay) in cases {
        let system = System::new("everyone-links");
        system.config(CONFIG_FLATHUB);
        lay(&system);
        let (runner, fixture) = system.admin(everyone_remote(ExitKind::Code(0), ""));
        let result = runner.run(&everyone_step(), &JobContext::detached());
        assert_eq!(words(result), DOWNLOAD_UNREAD, "{what}");
        assert!(
            !asked(&fixture).contains(&argv_of(&sys(deploy()))),
            "{what}"
        );
    }
    // `/var/lib` itself a link: the installation is not reached at all, so
    // the system has no Flathub the store may use, and nothing downloads.
    let system = System::bare("everyone-var-lib-link");
    let real = system.base().join("real-lib");
    folder(&real.join("flatpak/repo"));
    file(&real.join("flatpak/repo/config"), CONFIG_FLATHUB);
    folder(&system.at("var"));
    symlink(&real, system.at("var/lib")).unwrap();
    let (runner, fixture) = system.admin(everyone_remote(ExitKind::Code(0), ""));
    assert!(runner
        .run(&everyone_step(), &JobContext::detached())
        .is_err());
    assert!(!asked(&fixture).contains(&argv_of(&sys(pull()))));
}

/// Condition (c): the commit downloaded is read just before the
/// deployment; another than the reviewed one (any account may move the
/// system's ref without a password) and nothing is deployed: the plan is
/// made again, for a new review and a new confirmation. Fails if the
/// deployment starts on a ref that moved.
#[test]
fn a_ref_moved_before_the_deployment_plans_again() {
    let system = System::new("everyone-moved");
    system.config(CONFIG_FLATHUB).pulled(&format!("{OTHER}\n"));
    let (runner, fixture) = system.admin(everyone_remote(ExitKind::Code(0), ""));
    let plan = plan_changed(runner.run(&everyone_step(), &JobContext::detached()));
    assert_eq!(plan.source(), SourceId::Pacman);
    let asked = asked(&fixture);
    assert_eq!(asked.last(), Some(&argv_of(&sys(pull()))));
    assert!(!asked.contains(&argv_of(&sys(deploy()))));
}

/// Condition (c): after the deployment, the active commit must be the
/// reviewed one. Another, even one that asks for nothing more, is said in
/// Basic, with what is installed, and offered for removal; the store removes
/// nothing itself. The person's own install of such a commit keeps its
/// line in Advanced. Fails if a system app in another version passes as
/// installed.
#[test]
fn another_active_commit_for_everyone_is_said_and_offered_for_removal() {
    let system = System::new("everyone-other-active");
    system
        .config(CONFIG_FLATHUB)
        .pulled(REVIEWED)
        .deployed(OTHER, ASKS_NOTHING_MORE);
    let (runner, fixture) = system.admin(everyone_remote(ExitKind::Code(0), ""));
    let end = runner
        .run(&everyone_step(), &JobContext::detached())
        .unwrap();
    let note = NotAsReviewed {
        reference: firefox(),
        reviewed: hex(REVIEWED),
        deployed: Deployed::Other(hex(OTHER)),
        installation: FlatpakInstallation::System,
    };
    assert_eq!(
        end.notes,
        [StepNote::FlatpakNotAsReviewed(Box::new(note.clone()))]
    );
    assert!(note.offers_removal());
    assert_eq!(note.text(), keys::ACTION_FLATPAK_INSTALLED_MISMATCH);
    assert_eq!(note.deployed_commit(), Some(hex(OTHER)));
    // Nothing was removed: the deployment was the last run.
    assert_eq!(asked(&fixture).last(), Some(&argv_of(&sys(deploy()))));
    let mine = NotAsReviewed {
        installation: FlatpakInstallation::User,
        ..note
    };
    assert!(!mine.offers_removal());
    assert_eq!(mine.text(), keys::ACTION_FLATPAK_ADVANCED_INSTALLED_NEWER);
}
