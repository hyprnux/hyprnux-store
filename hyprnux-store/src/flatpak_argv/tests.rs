//! Each run's whole argv fixed, and [`check`] holding an argv to them.
//!
//! The argv of the first forms (remotes, installed apps, install,
//! uninstall, AppStream refresh, Flathub addition) are pinned word for word
//! here. The outputs a fixture answers with in `seam` are written by hand,
//! in the shape Flatpak prints them: the real ones are recorded on the
//! bench later and replace them.

use super::*;

const COMMIT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn app() -> FlatpakRef {
    "app/org.gnome.Maps/x86_64/stable".parse().unwrap()
}

fn runtime() -> FlatpakRef {
    "runtime/org.gnome.Platform/x86_64/47".parse().unwrap()
}

fn flathub() -> RemoteName {
    "flathub".parse().unwrap()
}

fn commit() -> Sha256Hex {
    COMMIT.parse().unwrap()
}

fn all() -> Vec<FlatpakArgv> {
    vec![
        FlatpakArgv::ListUpdates,
        FlatpakArgv::ListRemote { origin: flathub() },
        FlatpakArgv::RemoteCommit {
            origin: flathub(),
            reference: app(),
        },
        FlatpakArgv::RemoteMetadata {
            origin: flathub(),
            reference: app(),
            commit: commit(),
        },
        FlatpakArgv::InstalledMetadata { reference: app() },
        FlatpakArgv::Update {
            reference: app(),
            commit: commit(),
        },
        FlatpakArgv::Remotes,
        FlatpakArgv::ListInstalledApps,
        FlatpakArgv::Install {
            origin: flathub(),
            reference: app(),
            commit: commit(),
        },
        FlatpakArgv::Uninstall { reference: app() },
        FlatpakArgv::UpdateAppstream { origin: flathub() },
        FlatpakArgv::AddFlathub,
        FlatpakArgv::InstallPull {
            origin: flathub(),
            reference: app(),
        },
        FlatpakArgv::InstallDeploy {
            origin: flathub(),
            reference: app(),
        },
        FlatpakArgv::ListUpdatesOf { origin: flathub() },
    ]
}

/// The place of each form's example in [`all`]. Written with no wildcard: a
/// form added to [`FlatpakArgv`] does not compile here until it has a place,
/// and [`every_form_has_one_example_in_all`] then asks for its example.
fn place(run: &FlatpakArgv) -> usize {
    match run {
        FlatpakArgv::ListUpdates => 0,
        FlatpakArgv::ListRemote { .. } => 1,
        FlatpakArgv::RemoteCommit { .. } => 2,
        FlatpakArgv::RemoteMetadata { .. } => 3,
        FlatpakArgv::InstalledMetadata { .. } => 4,
        FlatpakArgv::Update { .. } => 5,
        FlatpakArgv::Remotes => 6,
        FlatpakArgv::ListInstalledApps => 7,
        FlatpakArgv::Install { .. } => 8,
        FlatpakArgv::Uninstall { .. } => 9,
        FlatpakArgv::UpdateAppstream { .. } => 10,
        FlatpakArgv::AddFlathub => 11,
        FlatpakArgv::InstallPull { .. } => 12,
        FlatpakArgv::InstallDeploy { .. } => 13,
        FlatpakArgv::ListUpdatesOf { .. } => 14,
        // A system run is its form's, in the other installation: its
        // examples are the system goldens below.
        FlatpakArgv::System(run) => place(run.user()),
    }
}

fn update() -> FlatpakArgv {
    FlatpakArgv::Update {
        reference: app(),
        commit: commit(),
    }
}

/// The plan's install: a value, never one run.
fn install() -> FlatpakArgv {
    FlatpakArgv::Install {
        origin: flathub(),
        reference: app(),
        commit: commit(),
    }
}

fn install_pull() -> FlatpakArgv {
    FlatpakArgv::InstallPull {
        origin: flathub(),
        reference: app(),
    }
}

fn install_deploy() -> FlatpakArgv {
    FlatpakArgv::InstallDeploy {
        origin: flathub(),
        reference: app(),
    }
}

/// Every run the store starts: every form but the plan's install.
fn runs() -> Vec<FlatpakArgv> {
    all()
        .into_iter()
        .filter(|run| !matches!(run, FlatpakArgv::Install { .. }))
        .collect()
}

/// The words of `argv` after Flatpak's own path: its verb, its options, its
/// names (what `systemd-inhibit` wraps, for an install and an update).
fn flatpak_words(argv: &[String]) -> &[String] {
    let at = argv
        .iter()
        .position(|word| word == "/usr/bin/flatpak")
        .expect("every run starts Flatpak by its absolute path");
    &argv[at + 1..]
}

#[test]
fn every_form_has_one_example_in_all() {
    let places: Vec<usize> = all().iter().map(place).collect();
    assert_eq!(places, (0..15).collect::<Vec<_>>());
}

#[test]
fn every_argv_is_fixed_but_its_typed_values() {
    let argvs: Vec<String> = all().iter().map(|run| run.argv().join(" ")).collect();
    let pin = format!("--commit={COMMIT}");
    assert_eq!(
        argvs,
        [
            "/usr/bin/flatpak remote-ls --user --updates --app --columns=ref,origin".to_string(),
            "/usr/bin/flatpak remote-ls --user --columns=ref,options -- flathub".to_string(),
            "/usr/bin/flatpak remote-info --user --show-commit -- flathub \
             app/org.gnome.Maps/x86_64/stable"
                .to_string(),
            format!(
                "/usr/bin/flatpak remote-info --user {pin} --show-metadata -- flathub \
                 app/org.gnome.Maps/x86_64/stable"
            ),
            "/usr/bin/flatpak info --user --show-metadata -- app/org.gnome.Maps/x86_64/stable"
                .to_string(),
            format!(
                "/usr/bin/systemd-inhibit --what=sleep:shutdown --mode=block \
                 --who=Hyprnux Store --why=Updating apps -- /usr/bin/flatpak update --user \
                 --noninteractive --assumeyes {pin} -- app/org.gnome.Maps/x86_64/stable"
            ),
            "/usr/bin/flatpak remotes --user --show-disabled \
             --columns=name,title,url,options --json"
                .to_string(),
            "/usr/bin/flatpak list --user --app \
             --columns=application,arch,branch,origin,version,active --json"
                .to_string(),
            "/usr/bin/systemd-inhibit --what=sleep:shutdown --mode=block \
             --who=Hyprnux Store --why=Installing apps -- /usr/bin/flatpak install --user \
             --noninteractive --assumeyes -- flathub app/org.gnome.Maps/x86_64/stable"
                .to_string(),
            "/usr/bin/flatpak uninstall --user --noninteractive --assumeyes -- \
             app/org.gnome.Maps/x86_64/stable"
                .to_string(),
            "/usr/bin/flatpak update --user --appstream --noninteractive -- flathub".to_string(),
            "/usr/bin/flatpak remote-add --user --if-not-exists --from -- flathub \
             /usr/share/hyprnux-store/flathub.flatpakrepo"
                .to_string(),
            "/usr/bin/systemd-inhibit --what=sleep:shutdown --mode=block \
             --who=Hyprnux Store --why=Installing apps -- /usr/bin/flatpak install --user \
             --noninteractive --assumeyes --no-deploy -- flathub \
             app/org.gnome.Maps/x86_64/stable"
                .to_string(),
            "/usr/bin/systemd-inhibit --what=sleep:shutdown --mode=block \
             --who=Hyprnux Store --why=Installing apps -- /usr/bin/flatpak install --user \
             --noninteractive --assumeyes --no-pull -- flathub \
             app/org.gnome.Maps/x86_64/stable"
                .to_string(),
            "/usr/bin/flatpak remote-ls --user --updates --app --columns=ref,origin -- flathub"
                .to_string(),
        ]
    );
    // The two words with a space are one argument each.
    let update = update().argv();
    assert!(update.contains(&"--who=Hyprnux Store".to_string()));
    assert_eq!(update.len(), 14);
    let install = install().argv();
    assert!(install.contains(&"--who=Hyprnux Store".to_string()));
    assert_eq!(install.len(), 14);
    for run in [install_pull(), install_deploy()] {
        assert_eq!(run.argv().len(), 15, "{run:?}");
    }
}

/// The first forms, word for word: a word that moves, goes or joins
/// fails here, where the joined text above could hide a split.
#[test]
fn the_new_forms_are_exactly_these_words() {
    assert_eq!(
        FlatpakArgv::Remotes.argv(),
        [
            "/usr/bin/flatpak",
            "remotes",
            "--user",
            "--show-disabled",
            "--columns=name,title,url,options",
            "--json"
        ]
    );
    assert_eq!(
        FlatpakArgv::ListInstalledApps.argv(),
        [
            "/usr/bin/flatpak",
            "list",
            "--user",
            "--app",
            "--columns=application,arch,branch,origin,version,active",
            "--json"
        ]
    );
    assert_eq!(
        install().argv(),
        [
            "/usr/bin/systemd-inhibit",
            "--what=sleep:shutdown",
            "--mode=block",
            "--who=Hyprnux Store",
            "--why=Installing apps",
            "--",
            "/usr/bin/flatpak",
            "install",
            "--user",
            "--noninteractive",
            "--assumeyes",
            "--",
            "flathub",
            "app/org.gnome.Maps/x86_64/stable"
        ]
    );
    for (run, own) in [
        (install_pull(), "--no-deploy"),
        (install_deploy(), "--no-pull"),
    ] {
        assert_eq!(
            run.argv(),
            [
                "/usr/bin/systemd-inhibit",
                "--what=sleep:shutdown",
                "--mode=block",
                "--who=Hyprnux Store",
                "--why=Installing apps",
                "--",
                "/usr/bin/flatpak",
                "install",
                "--user",
                "--noninteractive",
                "--assumeyes",
                own,
                "--",
                "flathub",
                "app/org.gnome.Maps/x86_64/stable"
            ]
        );
    }
    assert_eq!(
        FlatpakArgv::Uninstall { reference: app() }.argv(),
        [
            "/usr/bin/flatpak",
            "uninstall",
            "--user",
            "--noninteractive",
            "--assumeyes",
            "--",
            "app/org.gnome.Maps/x86_64/stable"
        ]
    );
    assert_eq!(
        FlatpakArgv::UpdateAppstream { origin: flathub() }.argv(),
        [
            "/usr/bin/flatpak",
            "update",
            "--user",
            "--appstream",
            "--noninteractive",
            "--",
            "flathub"
        ]
    );
    assert_eq!(
        FlatpakArgv::AddFlathub.argv(),
        [
            "/usr/bin/flatpak",
            "remote-add",
            "--user",
            "--if-not-exists",
            "--from",
            "--",
            "flathub",
            "/usr/share/hyprnux-store/flathub.flatpakrepo"
        ]
    );
}

/// The file the store adds Flathub from, and its name, are the shared
/// crate's constants (the one reader Settings has too), never a literal of
/// this module.
#[test]
fn the_flathub_addition_names_the_shared_file_and_name() {
    assert_eq!(FLATHUB_FILE, "/usr/share/hyprnux-store/flathub.flatpakrepo");
    assert_eq!(FLATHUB_REMOTE_NAME, "flathub");
    let argv = FlatpakArgv::AddFlathub.argv();
    assert_eq!(argv[argv.len() - 2], FLATHUB_REMOTE_NAME);
    assert_eq!(argv[argv.len() - 1], FLATHUB_FILE);
    // Flathub is added from that file, never from Arch's own copy.
    assert!(!argv.iter().any(|word| word.contains("/remotes.d/")));
}

#[test]
fn only_an_install_and_an_update_run_under_the_inhibitor() {
    for run in all() {
        let argv = run.argv();
        let inhibited = matches!(
            run,
            FlatpakArgv::Update { .. }
                | FlatpakArgv::Install { .. }
                | FlatpakArgv::InstallPull { .. }
                | FlatpakArgv::InstallDeploy { .. }
        );
        assert_eq!(
            run.program() == Program::SystemdInhibit,
            inhibited,
            "{argv:?}"
        );
        assert_eq!(argv[0], run.program().path());
        if inhibited {
            // The inhibitor wraps Flatpak itself, by its absolute path.
            let at = argv.iter().position(|a| a == "/usr/bin/flatpak").unwrap();
            assert_eq!(at, 6);
            assert_eq!(argv[at - 1], "--");
            assert_eq!(argv[1], "--what=sleep:shutdown");
            assert_eq!(argv[2], "--mode=block");
            assert_eq!(argv[3], "--who=Hyprnux Store");
            let why = match &run {
                FlatpakArgv::Update { .. } => "--why=Updating apps",
                FlatpakArgv::Install { .. }
                | FlatpakArgv::InstallPull { .. }
                | FlatpakArgv::InstallDeploy { .. } => "--why=Installing apps",
                other => panic!("not under the inhibitor: {other:?}"),
            };
            assert_eq!(argv[4], why);
            assert_eq!(run.limits(), UPDATE_LIMITS);
        }
    }
}

/// Each form under the inhibitor says its own reason, a fixed text chosen by
/// the form: an install is not "Updating apps". The forms that do not run
/// under the inhibitor carry no reason at all.
#[test]
fn each_inhibited_form_says_its_own_reason() {
    assert_eq!(INHIBIT_WHY, "Updating apps");
    assert_eq!(INHIBIT_WHY_INSTALL, "Installing apps");
    assert_ne!(INHIBIT_WHY, INHIBIT_WHY_INSTALL);
    for (run, why) in [
        (update(), "--why=Updating apps"),
        (install(), "--why=Installing apps"),
        (install_pull(), "--why=Installing apps"),
        (install_deploy(), "--why=Installing apps"),
    ] {
        let argv = run.argv();
        // The one word, whole, in its place before the `--`.
        assert_eq!(argv[4], why, "{argv:?}");
        assert_eq!(argv.iter().filter(|w| w.starts_with("--why")).count(), 1);
        assert_eq!(argv.iter().filter(|w| w.as_str() == why).count(), 1);
    }
    for run in all() {
        if run.program() != Program::SystemdInhibit {
            let argv = run.argv();
            assert!(!argv.iter().any(|w| w.starts_with("--why")), "{argv:?}");
        }
    }
}

/// The reason is the form's own, word for word: an install saying it
/// updates, an update saying it installs, another text, another spelling,
/// or none, are all refused by the check.
#[test]
fn a_reason_that_is_not_the_forms_own_is_refused() {
    let texts = [
        "--why=Updating apps",
        "--why=Installing apps",
        "--why=Removing apps",
        "--why=updating apps",
        "--why=Installing apps ",
        "--why=Installing apps; reboot",
        "--why=",
        "--why",
        "Installing apps",
        "--who=Installing apps",
    ];
    for (run, own) in [
        (update(), "--why=Updating apps"),
        (install_pull(), "--why=Installing apps"),
        (install_deploy(), "--why=Installing apps"),
    ] {
        let base = run.argv();
        assert_eq!(base[4], own);
        for text in texts {
            let mut argv = base.clone();
            argv[4] = text.to_string();
            let expected = if text == own {
                Ok(run.clone())
            } else {
                Err(NotAFlatpakRun)
            };
            assert_eq!(check(&argv), expected, "{argv:?}");
        }
        // No reason at all: the word gone.
        let mut argv = base.clone();
        argv.remove(4);
        assert_eq!(check(&argv), Err(NotAFlatpakRun), "{argv:?}");
    }
}

/// Security: no form is the system's. Every run is `--user`, once, right
/// after Flatpak's verb and before any name; none says `--system` or
/// `--installation`, in any spelling.
#[test]
fn every_form_is_user_only() {
    for run in all() {
        let argv = run.argv();
        let own = flatpak_words(&argv);
        assert_eq!(own[1], "--user", "{argv:?}");
        assert_eq!(own.iter().filter(|w| *w == "--user").count(), 1, "{argv:?}");
        if let Some(names) = own.iter().position(|w| w == "--") {
            assert!(names > 1, "--user before the names: {argv:?}");
        }
        for word in &argv {
            assert!(!word.starts_with("--system"), "{word} in {argv:?}");
            assert!(!word.starts_with("--installation"), "{word} in {argv:?}");
            assert!(!word.starts_with("--sideload"), "{word} in {argv:?}");
            assert_ne!(word, "-s");
        }
    }
}

/// The options a run may carry, with the value of a `--name=value` cut off.
/// A form that gains any other option fails [`no_weakening_option`].
const OPTIONS: [&str; 20] = [
    "--user",
    "--noninteractive",
    "--assumeyes",
    "--commit",
    "--no-deploy",
    "--no-pull",
    "--appstream",
    "--updates",
    "--app",
    "--columns",
    "--show-commit",
    "--show-metadata",
    "--show-disabled",
    "--json",
    "--if-not-exists",
    "--from",
    "--what",
    "--mode",
    "--who",
    "--why",
];

/// Security: no option that loosens a check, no address, no bundle, no
/// reference file; `--from` only in the Flathub addition, with the shared
/// constant; `--commit=` only on an update (and the read of a commit's
/// metadata), before the names, never on an install; `--no-deploy` only on
/// an install's download and `--no-pull` only on its deployment, which
/// split one install in two and loosen no check.
#[test]
fn no_weakening_option() {
    let denied = [
        "--no-gpg-verify",
        "--gpg-import",
        "--gpg-file",
        "--force",
        "--no-related",
        "--no-deps",
        "--no-static-deltas",
        "--bundle",
        "--reinstall",
        "--or-update",
        "--sideload-repo",
        "--from=",
        "--system",
        "--installation",
    ];
    for run in all() {
        let argv = run.argv();
        for word in &argv {
            for bad in denied {
                assert!(!word.starts_with(bad), "{bad} in {argv:?}");
            }
            assert!(!word.contains("://"), "an address in {argv:?}");
            assert!(!word.ends_with(".flatpakref"), "a ref file in {argv:?}");
            assert!(!word.ends_with(".flatpak"), "a bundle in {argv:?}");
            if word.starts_with('-') && word != "--" {
                let name = word.split('=').next().unwrap();
                assert!(
                    OPTIONS.contains(&name),
                    "{word} is no known option: {argv:?}"
                );
            }
        }
        // `--from` only with the Flathub addition, `--` then the shared
        // name and file closing the argv.
        let from = argv.iter().position(|w| w == "--from");
        match (&run, from) {
            (FlatpakArgv::AddFlathub, Some(at)) => {
                assert_eq!(
                    &argv[at..],
                    ["--from", "--", FLATHUB_REMOTE_NAME, FLATHUB_FILE]
                );
            }
            (FlatpakArgv::AddFlathub, None) => panic!("the addition reads its file: {argv:?}"),
            (_, from) => assert_eq!(from, None, "{argv:?}"),
        }
        // `--commit=` pins an update, before the names; an install has
        // none (`flatpak install` takes no such option).
        let pinned = argv.iter().position(|w| w.starts_with("--commit="));
        match (&run, pinned) {
            (FlatpakArgv::Update { .. }, Some(at)) => {
                assert_eq!(argv[at + 1], "--");
            }
            (FlatpakArgv::RemoteMetadata { .. }, Some(_)) => {}
            (FlatpakArgv::Update { .. }, None) => {
                panic!("an update is pinned to its commit: {argv:?}")
            }
            (_, pinned) => assert_eq!(pinned, None, "{argv:?}"),
        }
        // `--no-deploy` and `--no-pull`: each on its half of an install
        // only, right before the names.
        for (half, word) in [("pull", "--no-deploy"), ("deploy", "--no-pull")] {
            let at = argv.iter().position(|w| w == word);
            match (&run, half, at) {
                (FlatpakArgv::InstallPull { .. }, "pull", Some(at))
                | (FlatpakArgv::InstallDeploy { .. }, "deploy", Some(at)) => {
                    assert_eq!(argv[at + 1], "--", "{argv:?}");
                    assert_eq!(argv.iter().filter(|w| *w == word).count(), 1);
                }
                (FlatpakArgv::InstallPull { .. }, "pull", None)
                | (FlatpakArgv::InstallDeploy { .. }, "deploy", None) => {
                    panic!("{word} missing from {argv:?}")
                }
                (_, _, at) => assert_eq!(at, None, "{word} in {argv:?}"),
            }
        }
        // What follows the last `--` is a name or the shared file, nothing
        // else: no option can be read from a name.
        if let Some(at) = argv.iter().rposition(|w| w == "--") {
            for name in &argv[at + 1..] {
                assert!(
                    [
                        FLATHUB_REMOTE_NAME,
                        FLATHUB_FILE,
                        "app/org.gnome.Maps/x86_64/stable"
                    ]
                    .contains(&name.as_str()),
                    "{name} in {argv:?}"
                );
            }
        }
    }
}

#[test]
fn every_run_is_bounded_and_the_new_forms_have_their_own_bounds() {
    for run in all() {
        let limits = run.limits();
        assert!(limits.timeout > Duration::ZERO, "{run:?}");
        assert!(limits.timeout <= Duration::from_secs(30 * 60), "{run:?}");
        assert!(limits.stdout_max <= 8 * 1024 * 1024, "{run:?}");
        assert!(limits.stderr_max <= 64 * 1024, "{run:?}");
    }
    // The remotes: a small list, a small cap.
    let remotes = FlatpakArgv::Remotes.limits();
    assert_eq!(remotes.stdout_max, 256 * 1024);
    assert_eq!(remotes.timeout, READ_LIMITS.timeout);
    assert_eq!(FlatpakArgv::ListInstalledApps.limits(), READ_LIMITS);
    assert_eq!(FlatpakArgv::AddFlathub.limits(), READ_LIMITS);
    // An install, both its halves, is bounded like an update.
    for run in [install(), install_pull(), install_deploy()] {
        assert_eq!(run.limits(), update().limits(), "{run:?}");
    }
    // A removal: ten minutes, 1 MiB of output, 64 KiB of errors.
    assert_eq!(
        FlatpakArgv::Uninstall { reference: app() }.limits(),
        Limits {
            timeout: Duration::from_secs(10 * 60),
            stdout_max: 1024 * 1024,
            stderr_max: 64 * 1024,
        }
    );
    // An AppStream refresh: five minutes, 1 MiB.
    let appstream = FlatpakArgv::UpdateAppstream { origin: flathub() }.limits();
    assert_eq!(appstream.timeout, Duration::from_secs(5 * 60));
    assert_eq!(appstream.stdout_max, 1024 * 1024);
}

#[test]
fn each_built_argv_passes_the_check_as_itself() {
    for run in runs() {
        assert_eq!(check(&run.argv()), Ok(run.clone()), "{run:?}");
    }
}

/// The plan's install is never one run: its argv, what Advanced shows, is
/// refused by the check, so no runner starts it; only its two halves pass.
/// Fails if the one-command install (which would deploy whatever commit the
/// remote has then) becomes a shape again.
#[test]
fn the_plans_install_is_never_started_whole() {
    assert_eq!(check(&install().argv()), Err(NotAFlatpakRun));
    assert_eq!(check(&install_pull().argv()), Ok(install_pull()));
    assert_eq!(check(&install_deploy().argv()), Ok(install_deploy()));
}

/// `flatpak install` has no `--commit`. Flatpak 1.18.4's own list of its
/// options (app/flatpak-builtins-install.c:66-90) holds no `commit` entry; it
/// begins
///
/// ```c
/// static GOptionEntry options[] = {
///   { "arch", 0, 0, G_OPTION_ARG_STRING, &opt_arch, N_("Arch to install for"), N_("ARCH") },
///   { "no-pull", 0, 0, G_OPTION_ARG_NONE, &opt_no_pull, N_("Don't pull, only install from local cache"), NULL },
///   { "no-deploy", 0, 0, G_OPTION_ARG_NONE, &opt_no_deploy, N_("Don't deploy, only download to local cache"), NULL },
/// ```
///
/// while `flatpak update`'s has one (app/flatpak-builtins-update.c:57):
///
/// ```c
///   { "commit", 0, 0, G_OPTION_ARG_STRING, &opt_commit, N_("Commit to deploy"), N_("COMMIT") },
/// ```
///
/// An install that said `--commit=` ended in "Unknown option" and never
/// installed anything. Fails if any install form carries it again.
#[test]
fn no_install_form_carries_a_commit() {
    for run in [install(), install_pull(), install_deploy()] {
        let argv = run.argv();
        assert_eq!(argv[7], "install", "{argv:?}");
        assert!(
            !argv.iter().any(|word| word.starts_with("--commit")),
            "{argv:?}"
        );
    }
    // The update keeps its pin: `flatpak update` takes it.
    assert!(update().argv().contains(&format!("--commit={COMMIT}")));
}

/// A remote named like one of Flatpak's files is
/// never named. `flatpak install` reads a first name ending in `.flatpakref`
/// as a reference file and one ending in `.flatpak` as a bundle, even after
/// `--` (app/flatpak-builtins-install.c:356-366). Every form that names a
/// remote refuses such a name, in any case; a name that only holds the
/// word passes. Fails while the check takes the remote's name on its
/// shape alone.
#[test]
fn a_remote_named_like_a_file_is_refused_in_every_form() {
    let named = |origin: RemoteName| -> Vec<FlatpakArgv> {
        vec![
            FlatpakArgv::ListRemote {
                origin: origin.clone(),
            },
            FlatpakArgv::RemoteCommit {
                origin: origin.clone(),
                reference: app(),
            },
            FlatpakArgv::RemoteMetadata {
                origin: origin.clone(),
                reference: app(),
                commit: commit(),
            },
            FlatpakArgv::InstallPull {
                origin: origin.clone(),
                reference: app(),
            },
            FlatpakArgv::InstallDeploy {
                origin: origin.clone(),
                reference: app(),
            },
            FlatpakArgv::UpdateAppstream { origin },
        ]
    };
    for name in [
        "evil.flatpakref",
        "evil.flatpak",
        "evil.flatpakrepo",
        "EVIL.FLATPAK",
        "x.FlatpakRef",
    ] {
        let origin: RemoteName = name.parse().expect("a remote's name by its shape");
        assert!(names_a_file(&origin), "{name}");
        for run in named(origin) {
            assert_eq!(check(&run.argv()), Err(NotAFlatpakRun), "{run:?}");
        }
    }
    for name in ["flathub", "flatpak", "my.flatpak-beta", "flatpakref.org"] {
        let origin: RemoteName = name.parse().unwrap();
        assert!(!names_a_file(&origin), "{name}");
        for run in named(origin) {
            assert_eq!(check(&run.argv()), Ok(run.clone()), "{run:?}");
        }
    }
}

#[test]
fn an_argv_off_its_shape_is_refused() {
    let base = update().argv();
    type Edit = Box<dyn Fn(&mut Vec<String>)>;
    let edits: Vec<Edit> = vec![
        Box::new(|a| a.push("--no-gpg-verify".into())),
        Box::new(|a| a.insert(9, "--no-related".into())),
        Box::new(|a| a[1] = "--what=idle".into()),
        Box::new(|a| a[2] = "--mode=delay".into()),
        Box::new(|a| a[6] = "/usr/bin/sh".into()),
        // `--system` here is the system run of the update,
        // held word for word in `every_system_run_is_exactly_these_words`.
        Box::new(|a| a[8] = "--installation=default".into()),
        Box::new(|a| a[11] = "--commit=0123".into()),
        Box::new(|a| a[13] = "runtime/org.gnome.Platform/x86_64/47".into()),
        Box::new(|a| a[13] = "app/org.gnome.Maps/x86_64/stable --system".into()),
        Box::new(|a| {
            a.remove(12);
        }),
        Box::new(|a| a.push("app/org.gnome.Weather/x86_64/stable".into())),
        Box::new(|a| a.truncate(6)),
        // An update is the inhibitor's, never Flatpak's alone.
        Box::new(|a| {
            a.drain(..6);
        }),
    ];
    for edit in edits {
        let mut argv = base.clone();
        edit(&mut argv);
        assert_eq!(check(&argv), Err(NotAFlatpakRun), "{argv:?}");
    }
    for argv in [
        vec![],
        vec!["/usr/bin/flatpak".to_string()],
        vec![
            "/usr/bin/flatpak".into(),
            "run".into(),
            "org.gnome.Maps".into(),
        ],
        vec![
            "/usr/bin/flatpak".into(),
            "remote-ls".into(),
            "--user".into(),
            "--columns=ref,options".into(),
            "--".into(),
            "-flathub".into(),
        ],
        vec![
            "/usr/bin/flatpak".into(),
            "uninstall".into(),
            "--user".into(),
            "--noninteractive".into(),
            "--".into(),
            "app/org.gnome.Maps/x86_64/stable".into(),
        ],
    ] {
        assert_eq!(check(&argv), Err(NotAFlatpakRun), "{argv:?}");
    }
}

/// Every form, changed in the ways a hostile or buggy caller would: a word
/// more, a word less, the installation named otherwise, an option that
/// loosens, the program by its bare name (a `PATH` lookup). All refused,
/// whichever form. `--system` in the place of `--user` is the other
/// installation's run, never this one:
/// [`the_installation_word_swapped_is_never_the_same_run`].
#[test]
fn no_form_survives_a_change_of_its_words() {
    type Change = (&'static str, fn(&[String]) -> Vec<String>);
    // The index of the first word after Flatpak's verb.
    fn after_verb(argv: &[String]) -> usize {
        argv.iter().position(|w| w == "/usr/bin/flatpak").unwrap() + 2
    }
    let changes: [Change; 9] = [
        ("a loosening option last", |a| {
            let mut changed = a.to_vec();
            changed.push("--no-gpg-verify".to_string());
            changed
        }),
        ("a word more", |a| {
            let mut changed = a.to_vec();
            changed.push("extra".to_string());
            changed
        }),
        ("the last word less", |a| a[..a.len() - 1].to_vec()),
        ("the program less", |a| a[1..].to_vec()),
        ("--installation for --user", |a| {
            let swap = |w: &String| match w.as_str() {
                "--user" => "--installation=other".to_string(),
                _ => w.clone(),
            };
            a.iter().map(swap).collect()
        }),
        ("no --user", |a| {
            a.iter().filter(|w| *w != "--user").cloned().collect()
        }),
        ("--force after the verb", |a| {
            let mut changed = a.to_vec();
            changed.insert(after_verb(a), "--force".to_string());
            changed
        }),
        ("flatpak by a bare name", |a| {
            let swap = |w: &String| match w.as_str() {
                "/usr/bin/flatpak" => "flatpak".to_string(),
                _ => w.clone(),
            };
            a.iter().map(swap).collect()
        }),
        ("--no-related among the names", |a| {
            let mut changed = a.to_vec();
            changed.insert(a.len() - 1, "--no-related".to_string());
            changed
        }),
    ];
    for run in all() {
        let base = run.argv();
        for (what, change) in changes {
            let changed = change(&base);
            assert_eq!(
                check(&changed),
                Err(NotAFlatpakRun),
                "{run:?} with {what}: {changed:?}"
            );
        }
    }
}

#[test]
fn an_install_off_its_shape_is_refused() {
    let pin = format!("--commit={COMMIT}");
    for (base, own) in [
        (install_pull().argv(), "--no-deploy"),
        (install_deploy().argv(), "--no-pull"),
    ] {
        assert_eq!(base.len(), 15);
        assert_eq!(base[11], own);
        let pin = pin.clone();
        type Edit = Box<dyn Fn(&mut Vec<String>)>;
        let edits: Vec<Edit> = vec![
            // A pin, which `flatpak install` does not take, in place of the
            // half's own word or beside it.
            Box::new(move |a| a[11] = pin.clone()),
            Box::new(|a| a.insert(11, format!("--commit={COMMIT}"))),
            // Neither half: the whole install in one run.
            Box::new(|a| {
                a.remove(11);
            }),
            // Both halves at once, or another option in their place.
            Box::new(|a| a.insert(11, "--no-pull".into())),
            Box::new(|a| a.insert(11, "--no-deploy".into())),
            Box::new(|a| a[11] = "--no-related".into()),
            Box::new(|a| a[11] = "--reinstall".into()),
            Box::new(|a| a[11] = "--no-deps".into()),
            // A runtime is not an app.
            Box::new(|a| a[14] = "runtime/org.gnome.Platform/x86_64/47".into()),
            // Not a remote, not a ref.
            Box::new(|a| a[13] = "-flathub".into()),
            Box::new(|a| a[13] = "https://dl.flathub.org/repo/".into()),
            Box::new(|a| a[13] = "app/org.gnome.Maps/x86_64/stable".into()),
            // A remote named like a file, read by Flatpak as one.
            Box::new(|a| a[13] = "evil.flatpakref".into()),
            Box::new(|a| a[13] = "evil.flatpak".into()),
            Box::new(|a| a[13] = "evil.flatpakrepo".into()),
            Box::new(|a| a[14] = "org.gnome.Maps".into()),
            Box::new(|a| a[14] = "/tmp/maps.flatpak".into()),
            Box::new(|a| a[14] = "app/org.gnome.Maps/x86_64/stable --system".into()),
            // Another verb, the question asked, no `--` before the names.
            Box::new(|a| a[7] = "update".into()),
            Box::new(|a| a[7] = "install --from".into()),
            Box::new(|a| a[10] = "--or-update".into()),
            Box::new(|a| a[9] = "--no-deps".into()),
            Box::new(|a| a[12] = "-x".into()),
            // Its installation named any other way than its one word.
            Box::new(|a| a[8] = "--installation=default".into()),
            Box::new(|a| a.insert(9, "--system".into())),
            // Not under the inhibitor, or under another.
            Box::new(|a| a[6] = "/usr/bin/sh".into()),
            Box::new(|a| a[0] = "/usr/bin/flatpak".into()),
            Box::new(|a| {
                a.drain(..6);
            }),
            // Two refs at once.
            Box::new(|a| a.push("app/org.gnome.Weather/x86_64/stable".into())),
        ];
        for edit in edits {
            let mut argv = base.clone();
            edit(&mut argv);
            assert_eq!(check(&argv), Err(NotAFlatpakRun), "{argv:?}");
        }
    }
}

#[test]
fn an_uninstall_off_its_shape_is_refused() {
    let base = FlatpakArgv::Uninstall { reference: app() }.argv();
    assert_eq!(base.len(), 7);
    type Edit = Box<dyn Fn(&mut Vec<String>)>;
    let edits: Vec<Edit> = vec![
        Box::new(|a| a[6] = "runtime/org.gnome.Platform/x86_64/47".into()),
        Box::new(|a| a[6] = "org.gnome.Maps".into()),
        Box::new(|a| a[6] = "app/org.gnome.Maps".into()),
        Box::new(|a| a[6] = "flathub".into()),
        Box::new(|a| a.insert(3, "--system".into())),
        Box::new(|a| a[2] = "--installation=default".into()),
        Box::new(|a| a[4] = "--force".into()),
        Box::new(|a| a[3] = "--delete-data".into()),
        Box::new(|a| a[5] = "-x".into()),
        Box::new(|a| {
            a.remove(5);
        }),
        Box::new(|a| a.push("app/org.gnome.Weather/x86_64/stable".into())),
        Box::new(|a| a.insert(2, "--all".into())),
    ];
    for edit in edits {
        let mut argv = base.clone();
        edit(&mut argv);
        assert_eq!(check(&argv), Err(NotAFlatpakRun), "{argv:?}");
    }
}

#[test]
fn an_appstream_refresh_off_its_shape_is_refused() {
    let base = FlatpakArgv::UpdateAppstream { origin: flathub() }.argv();
    assert_eq!(base.len(), 7);
    type Edit = Box<dyn Fn(&mut Vec<String>)>;
    let edits: Vec<Edit> = vec![
        Box::new(|a| a[6] = "-flathub".into()),
        Box::new(|a| a[6] = "https://dl.flathub.org/repo/".into()),
        Box::new(|a| a[6] = "app/org.gnome.Maps/x86_64/stable".into()),
        Box::new(|a| a[2] = "--system".into()),
        Box::new(|a| a[3] = "--sideload-repo=/mnt".into()),
        // Without `--appstream` it would update apps: not this form.
        Box::new(|a| a[3] = "--assumeyes".into()),
        Box::new(|a| {
            a.remove(3);
        }),
        Box::new(|a| a[4] = "--assumeyes".into()),
        Box::new(|a| a.push("extra".into())),
        // An update of an app is the inhibitor's, with its pin.
        Box::new(|a| {
            a.pop();
            a.push("app/org.gnome.Maps/x86_64/stable".into());
        }),
    ];
    for edit in edits {
        let mut argv = base.clone();
        edit(&mut argv);
        assert_eq!(check(&argv), Err(NotAFlatpakRun), "{argv:?}");
    }
}

/// The Flathub addition is the same word for word, and nothing else: another
/// file, an address, another name, a missing guard, a loosening option.
#[test]
fn the_flathub_addition_off_its_shape_is_refused() {
    let base = FlatpakArgv::AddFlathub.argv();
    assert_eq!(base.len(), 8);
    type Edit = Box<dyn Fn(&mut Vec<String>)>;
    let edits: Vec<Edit> = vec![
        // Another file: a temporary one, Arch's own, a relative one.
        Box::new(|a| a[7] = "/tmp/evil.flatpakrepo".into()),
        Box::new(|a| a[7] = "/usr/share/flatpak/remotes.d/flathub.flatpakrepo".into()),
        Box::new(|a| a[7] = "flathub.flatpakrepo".into()),
        Box::new(|a| a[7] = "/usr/share/hyprnux-store/flathub.flatpakrepo/".into()),
        Box::new(|a| a[7] = "/usr/share/hyprnux-store/../hyprnux-store/flathub.flatpakrepo".into()),
        // An address, never a file.
        Box::new(|a| a[7] = "https://dl.flathub.org/repo/flathub.flatpakrepo".into()),
        Box::new(|a| a[7] = "https://dl.flathub.org/repo/".into()),
        // Another name for the remote.
        Box::new(|a| a[6] = "evil".into()),
        Box::new(|a| a[6] = "Flathub".into()),
        Box::new(|a| a[6] = "-flathub".into()),
        // `--from` as an option's value, no `--`.
        Box::new(|a| a[4] = "--from=/tmp/evil.flatpakrepo".into()),
        Box::new(|a| a[5] = "-x".into()),
        // The guard, the installation, the checks.
        Box::new(|a| a[3] = "--no-gpg-verify".into()),
        Box::new(|a| a[3] = "--gpg-import=/tmp/key.gpg".into()),
        Box::new(|a| a[3] = "--force".into()),
        Box::new(|a| {
            a.remove(3);
        }),
        Box::new(|a| a.insert(3, "--system".into())),
        Box::new(|a| a[2] = "--installation=default".into()),
        Box::new(|a| a.push("--no-gpg-verify".into())),
        Box::new(|a| a.insert(3, "--gpg-import=/tmp/key.gpg".into())),
        Box::new(|a| a.push("extra".into())),
    ];
    for edit in edits {
        let mut argv = base.clone();
        edit(&mut argv);
        assert_eq!(check(&argv), Err(NotAFlatpakRun), "{argv:?}");
    }
}

#[test]
fn the_reads_off_their_shape_are_refused() {
    type Edit = fn(&mut Vec<String>);
    let cases: [(FlatpakArgv, Edit); 6] = [
        // Without the disabled ones, in the system's, with more columns.
        (FlatpakArgv::Remotes, |a| a[3] = "--columns=name".into()),
        (FlatpakArgv::Remotes, |a| a[2] = "--system".into()),
        (FlatpakArgv::Remotes, |a| {
            a[4] = "--columns=name,title,url,options,filter".into()
        }),
        // Runtimes too, in the system's, with other columns.
        (FlatpakArgv::ListInstalledApps, |a| {
            a[3] = "--runtime".into()
        }),
        (FlatpakArgv::ListInstalledApps, |a| a[2] = "--system".into()),
        (FlatpakArgv::ListInstalledApps, |a| {
            a[4] = "--columns=application".into()
        }),
    ];
    for (run, edit) in cases {
        let mut argv = run.argv();
        edit(&mut argv);
        assert_eq!(check(&argv), Err(NotAFlatpakRun), "{argv:?}");
    }
}

#[test]
fn a_runtimes_ref_is_never_read_installed_removed_or_updated_by_these_runs() {
    for run in [
        FlatpakArgv::InstalledMetadata {
            reference: runtime(),
        },
        FlatpakArgv::RemoteCommit {
            origin: flathub(),
            reference: runtime(),
        },
        FlatpakArgv::RemoteMetadata {
            origin: flathub(),
            reference: runtime(),
            commit: commit(),
        },
        FlatpakArgv::Update {
            reference: runtime(),
            commit: commit(),
        },
        FlatpakArgv::Install {
            origin: flathub(),
            reference: runtime(),
            commit: commit(),
        },
        FlatpakArgv::InstallPull {
            origin: flathub(),
            reference: runtime(),
        },
        FlatpakArgv::InstallDeploy {
            origin: flathub(),
            reference: runtime(),
        },
        FlatpakArgv::Uninstall {
            reference: runtime(),
        },
    ] {
        assert_eq!(check(&run.argv()), Err(NotAFlatpakRun), "{run:?}");
    }
}

/// The runs through the process seam: held to their shape, answered by a
/// fixture by their whole argv, refused by the refusing runner, and started
/// as their program's stand-in with the seam's cleared environment.
mod seam {
    use std::ffi::OsString;
    use std::fs;

    use super::*;
    use crate::process::{Exec, ExecError, ExitKind, FixtureAnswer, FixtureExec, FlatpakEnv};
    use crate::test_support::Scratch;

    #[test]
    fn a_fixture_answers_the_exact_argv_and_nothing_else() {
        let argv: Vec<OsString> = update().argv().into_iter().map(OsString::from).collect();
        let fixture = FixtureExec::new()
            .answering_query(
                argv.clone(),
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: b"done\n".to_vec(),
                    stderr: Vec::new(),
                },
            )
            .into_shared();
        let exec = Exec::Fixture(fixture.clone());
        let output = exec.flatpak(&update()).unwrap();
        assert_eq!(output.stdout, b"done\n");
        // Another run has no answer: refused, never run.
        let other = FlatpakArgv::InstalledMetadata { reference: app() };
        assert!(matches!(exec.flatpak(&other), Err(ExecError::Refused(_))));
        assert_eq!(fixture.queries().len(), 2);
        assert_eq!(fixture.queries()[0], argv);
    }

    #[test]
    fn a_runtime_is_refused_before_any_runner_and_refuse_starts_nothing() {
        let runtime = FlatpakArgv::Update {
            reference: "runtime/org.gnome.Platform/x86_64/47".parse().unwrap(),
            commit: commit(),
        };
        let fixture = FixtureExec::new().into_shared();
        let exec = Exec::Fixture(fixture.clone());
        assert!(matches!(exec.flatpak(&runtime), Err(ExecError::Refused(_))));
        assert!(fixture.queries().is_empty(), "checked before the runner");
        assert!(matches!(
            Exec::Refuse.flatpak(&update()),
            Err(ExecError::Refused(_))
        ));
    }

    #[test]
    fn the_update_starts_the_inhibitor_with_its_argv_and_a_cleared_environment() {
        let scratch = Scratch::new("flatpak-inhibit-stand-in");
        let bin = scratch.path().join("usr/bin");
        fs::create_dir_all(&bin).unwrap();
        let fake = bin.join("systemd-inhibit");
        // Prints what it was given: each argument on its line, then the
        // environment it got. It starts nothing.
        crate::test_support::write_executable(&fake, "#!/bin/sh\nprintf '%s\\n' \"$@\"\necho \"env:PATH=$PATH LC_ALL=$LC_ALL HOME=${HOME-unset}\"\n".as_bytes(), 0o755);
        let output = Exec::stand_in(scratch.path()).flatpak(&update()).unwrap();
        assert_eq!(output.status, ExitKind::Code(0));
        let text = String::from_utf8(output.stdout).unwrap();
        let mut expected: Vec<String> = update().argv()[1..].to_vec();
        expected.push("env:PATH=/usr/bin LC_ALL=C HOME=unset".to_string());
        assert_eq!(text.lines().collect::<Vec<_>>(), expected);
        // Flatpak's own stand-in is missing: a read is refused, never the
        // real program.
        assert!(matches!(
            Exec::stand_in(scratch.path()).flatpak(&FlatpakArgv::ListUpdates),
            Err(ExecError::Refused(_))
        ));
    }

    /// Past the update's stdout cap the inhibitor is killed with its whole
    /// group: the `flatpak update` it started (here a `sleep`) never goes
    /// on without the inhibitor. The 30-minute deadline kills the same way
    /// (`process::tests::a_run_in_its_own_group_is_killed_whole_on_timeout`).
    #[test]
    fn past_its_cap_the_update_is_killed_with_what_the_inhibitor_started() {
        let scratch = Scratch::new("flatpak-inhibit-group");
        let bin = scratch.path().join("usr/bin");
        fs::create_dir_all(&bin).unwrap();
        let fake = bin.join("systemd-inhibit");
        // Starts a child that outlives it unless its group is killed, writes
        // that child's pid down, then floods stdout past the cap.
        crate::test_support::write_executable(&fake, "#!/bin/sh\n/usr/bin/sleep 30 &\necho $! > \"${0%/usr/bin/systemd-inhibit}/grandchild\"\nexec /usr/bin/head -c 8388608 /dev/zero\n".as_bytes(), 0o755);
        assert!(matches!(
            Exec::stand_in(scratch.path()).flatpak(&update()),
            Err(ExecError::StdoutTooLarge(_))
        ));
        assert!(
            crate::test_support::has_ended(&scratch.path().join("grandchild")),
            "the inhibitor's child was killed with it"
        );
    }

    fn exit_ok(stdout: &[u8]) -> FixtureAnswer {
        FixtureAnswer::Output {
            status: ExitKind::Code(0),
            stdout: stdout.to_vec(),
            stderr: Vec::new(),
        }
    }

    fn os(argv: Vec<String>) -> Vec<OsString> {
        argv.into_iter().map(OsString::from).collect()
    }

    /// Written by hand, in the shape Flatpak prints them (a JSON array, one
    /// object per row, the columns asked for): the real outputs are
    /// recorded on the bench later and replace these.
    const REMOTES_JSON: &[u8] = br#"[{"name":"flathub","title":"Flathub","url":"https://dl.flathub.org/repo/","options":"user"}]"#;
    /// `ListInstalledApps`' answer in the exact shape of flatpak 1.18.4: each
    /// key the column's title, lower case, spaces as `_`
    /// (`app/flatpak-table-printer.c:740-747`; titles in
    /// `app/flatpak-builtins-list.c:58-74`), never the `--columns` name; the
    /// active commit cut to 12 digits (`app/flatpak-builtins-list.c:298-301`);
    /// pretty `json_to_string`, then a newline.
    const INSTALLED_JSON: &[u8] = br#"[
  {
    "application_id" : "org.gnome.Maps",
    "arch" : "x86_64",
    "branch" : "stable",
    "origin" : "flathub",
    "version" : "47.1",
    "active_commit" : "9b1c0e5d6a2f"
  }
]
"#;

    #[test]
    fn a_fixture_answers_each_new_form_by_its_exact_argv_whatever_the_environment() {
        let runs = [
            (FlatpakArgv::Remotes, REMOTES_JSON),
            (FlatpakArgv::ListInstalledApps, INSTALLED_JSON),
            (install_pull(), b"Installing org.gnome.Maps\n".as_slice()),
            (install_deploy(), b"Installing org.gnome.Maps\n".as_slice()),
            (
                FlatpakArgv::Uninstall { reference: app() },
                b"Uninstalling org.gnome.Maps\n".as_slice(),
            ),
            (
                FlatpakArgv::UpdateAppstream { origin: flathub() },
                b"Updating appstream data for user remote flathub\n".as_slice(),
            ),
            (FlatpakArgv::AddFlathub, b"".as_slice()),
        ];
        let mut fixture = FixtureExec::new();
        for (run, stdout) in &runs {
            fixture = fixture.answering_query(os(run.argv()), exit_ok(stdout));
        }
        let fixture = fixture.into_shared();
        // The environment given to a fixture is ignored: it starts nothing.
        let exec = Exec::Fixture(fixture.clone()).with_flatpak_env(FlatpakEnv {
            home: Some("/home/user".into()),
            xdg_data_home: Some("/home/user/.local/share".into()),
        });
        for (run, stdout) in &runs {
            let output = exec.flatpak(run).unwrap();
            assert_eq!(output.status, ExitKind::Code(0), "{run:?}");
            assert_eq!(&output.stdout, stdout, "{run:?}");
        }
        let asked: Vec<Vec<OsString>> = runs.iter().map(|(run, _)| os(run.argv())).collect();
        assert_eq!(fixture.queries(), asked);
    }

    #[test]
    fn a_fixture_refuses_a_form_with_no_answer_and_a_runtime_before_any_runner() {
        let fixture = FixtureExec::new().into_shared();
        let exec = Exec::Fixture(fixture.clone());
        // No answer: refused, never run.
        assert!(matches!(
            exec.flatpak(&FlatpakArgv::AddFlathub),
            Err(ExecError::Refused(_))
        ));
        assert_eq!(fixture.queries().len(), 1);
        // A runtime, and the plan's install, which is never one run, are
        // held off by the check, before the fixture is asked.
        for run in [
            install(),
            FlatpakArgv::Install {
                origin: flathub(),
                reference: runtime(),
                commit: commit(),
            },
            FlatpakArgv::Uninstall {
                reference: runtime(),
            },
        ] {
            assert!(matches!(exec.flatpak(&run), Err(ExecError::Refused(_))));
        }
        assert_eq!(fixture.queries().len(), 1, "checked before the runner");
        for run in all() {
            assert!(matches!(
                Exec::Refuse.flatpak(&run),
                Err(ExecError::Refused(_))
            ));
        }
    }

    /// The same bounds as the real runner: the remotes' answer past 256 KiB
    /// is refused, at the cap it is read.
    #[test]
    fn the_remotes_answer_is_read_up_to_256_kib_and_not_a_byte_more() {
        let at_cap = vec![b' '; 256 * 1024];
        let over = vec![b' '; 256 * 1024 + 1];
        for (stdout, ok) in [(at_cap, true), (over, false)] {
            let fixture = FixtureExec::new()
                .answering_query(os(FlatpakArgv::Remotes.argv()), exit_ok(&stdout));
            let result = Exec::Fixture(fixture.into_shared()).flatpak(&FlatpakArgv::Remotes);
            match (ok, result) {
                (true, Ok(output)) => assert_eq!(output.stdout.len(), 256 * 1024),
                (false, Err(ExecError::StdoutTooLarge(Program::Flatpak))) => {}
                (_, other) => panic!("unexpected: {other:?}"),
            }
        }
    }

    /// The child of a Flatpak run is given the person's `HOME` and
    /// `XDG_DATA_HOME` and the two variables every child has, nothing else:
    /// not the parent's environment, never a `FLATPAK_*`, bus, display or
    /// session variable. A folder that is relative, climbs with `..` or is
    /// not given is no variable at all.
    #[test]
    fn a_stand_in_run_is_given_the_home_and_data_folders_and_nothing_else() {
        let scratch = Scratch::new("flatpak-env-stand-in");
        let bin = scratch.path().join("usr/bin");
        fs::create_dir_all(&bin).unwrap();
        // Prints the whole environment it got; a shell adds a few variables
        // of its own, which are left out below.
        crate::test_support::write_executable(
            &bin.join("flatpak"),
            b"#!/bin/sh\nexec /usr/bin/env\n",
            0o755,
        );
        let read = FlatpakArgv::ListInstalledApps;
        let env_of = |env: FlatpakEnv| -> Vec<String> {
            let exec = Exec::stand_in(scratch.path()).with_flatpak_env(env);
            let output = exec.flatpak(&read).unwrap();
            assert_eq!(output.status, ExitKind::Code(0));
            let mut lines: Vec<String> = String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .filter(|line| {
                    !["PWD=", "OLDPWD=", "SHLVL=", "_="]
                        .iter()
                        .any(|noise| line.starts_with(noise))
                })
                .map(str::to_string)
                .collect();
            lines.sort();
            lines
        };
        let given = |home: Option<&str>, data: Option<&str>| FlatpakEnv {
            home: home.map(Into::into),
            xdg_data_home: data.map(Into::into),
        };
        let own = ["LC_ALL=C", "PATH=/usr/bin"];
        // Nothing given: the two every child has.
        assert_eq!(env_of(FlatpakEnv::default()), own);
        // Both.
        assert_eq!(
            env_of(given(Some("/home/user"), Some("/home/user/.local/share"))),
            [
                "HOME=/home/user",
                "LC_ALL=C",
                "PATH=/usr/bin",
                "XDG_DATA_HOME=/home/user/.local/share"
            ]
        );
        // One alone.
        assert_eq!(
            env_of(given(Some("/home/user"), None)),
            ["HOME=/home/user", "LC_ALL=C", "PATH=/usr/bin"]
        );
        assert_eq!(
            env_of(given(None, Some("/data"))),
            ["LC_ALL=C", "PATH=/usr/bin", "XDG_DATA_HOME=/data"]
        );
        // A relative folder, a `..` one: dropped, the good one kept.
        assert_eq!(env_of(given(Some("home/alice"), Some("./share"))), own);
        assert_eq!(env_of(given(Some("/home/../etc"), Some("/a/b/.."))), own);
        assert_eq!(
            env_of(given(Some("/home/../etc"), Some("/data"))),
            ["LC_ALL=C", "PATH=/usr/bin", "XDG_DATA_HOME=/data"]
        );
    }

    /// An install runs under the inhibitor, which hands the person's folders
    /// to Flatpak, and still none of the variables a Flatpak child could
    /// use to look elsewhere.
    #[test]
    fn an_install_starts_the_inhibitor_with_the_folders_and_none_of_flatpaks_variables() {
        let scratch = Scratch::new("flatpak-install-stand-in");
        let bin = scratch.path().join("usr/bin");
        fs::create_dir_all(&bin).unwrap();
        crate::test_support::write_executable(
            &bin.join("systemd-inhibit"),
            "#!/bin/sh\nprintf '%s\\n' \"$@\"\necho \"env:HOME=${HOME-unset} XDG_DATA_HOME=${XDG_DATA_HOME-unset} FLATPAK_USER_DIR=${FLATPAK_USER_DIR-unset} FLATPAK_SYSTEM_DIR=${FLATPAK_SYSTEM_DIR-unset} DBUS_SESSION_BUS_ADDRESS=${DBUS_SESSION_BUS_ADDRESS-unset} DISPLAY=${DISPLAY-unset} WAYLAND_DISPLAY=${WAYLAND_DISPLAY-unset}\"\n"
                .as_bytes(),
            0o755,
        );
        let exec = Exec::stand_in(scratch.path()).with_flatpak_env(FlatpakEnv {
            home: Some("/home/user".into()),
            xdg_data_home: Some("/home/user/.local/share".into()),
        });
        let output = exec.flatpak(&install_pull()).unwrap();
        assert_eq!(output.status, ExitKind::Code(0));
        let text = String::from_utf8(output.stdout).unwrap();
        let mut expected: Vec<String> = install_pull().argv()[1..].to_vec();
        expected.push(
            "env:HOME=/home/user XDG_DATA_HOME=/home/user/.local/share \
             FLATPAK_USER_DIR=unset FLATPAK_SYSTEM_DIR=unset DBUS_SESSION_BUS_ADDRESS=unset \
             DISPLAY=unset WAYLAND_DISPLAY=unset"
                .to_string(),
        );
        assert_eq!(text.lines().collect::<Vec<_>>(), expected);
        // A removal, a read and the addition of Flathub start Flatpak's
        // stand-in, which is missing here: refused, never the real program.
        for run in [
            FlatpakArgv::Uninstall { reference: app() },
            FlatpakArgv::Remotes,
            FlatpakArgv::UpdateAppstream { origin: flathub() },
            FlatpakArgv::AddFlathub,
        ] {
            assert!(
                matches!(exec.flatpak(&run), Err(ExecError::Refused(_))),
                "{run:?}"
            );
        }
    }
}

// --- The system installation ---

/// Each form in the system installation, when it has a run there.
fn system(run: FlatpakArgv) -> Option<FlatpakArgv> {
    run.in_scope(FlatpakInstallation::System)
}

/// The forms that have a system run, as runs (the plan's install apart).
fn system_runs() -> Vec<FlatpakArgv> {
    runs().into_iter().filter_map(system).collect()
}

/// Security: each system run, word for word. Its argv is its user
/// form's with `--system` in the one place `--user` was, nothing else moved
/// or added, and never `--installation`. Fails if a word of a system run
/// changes, or if a form gains or loses its system run.
#[test]
fn every_system_run_is_exactly_these_words() {
    let pin = format!("--commit={COMMIT}");
    let inhibited = |own: Option<&str>| {
        let mut argv: Vec<String> = [
            "/usr/bin/systemd-inhibit",
            "--what=sleep:shutdown",
            "--mode=block",
            "--who=Hyprnux Store",
            "--why=Installing apps",
            "--",
            "/usr/bin/flatpak",
            "install",
            "--system",
            "--noninteractive",
            "--assumeyes",
        ]
        .map(String::from)
        .to_vec();
        argv.extend(own.map(String::from));
        argv.extend(["--", "flathub", "app/org.gnome.Maps/x86_64/stable"].map(String::from));
        argv
    };
    let words = |list: &[&str]| list.iter().map(|w| (*w).to_string()).collect::<Vec<_>>();
    let goldens: Vec<(FlatpakArgv, Vec<String>)> = vec![
        (
            FlatpakArgv::ListRemote { origin: flathub() },
            words(&[
                "/usr/bin/flatpak",
                "remote-ls",
                "--system",
                "--columns=ref,options",
                "--",
                "flathub",
            ]),
        ),
        (
            FlatpakArgv::RemoteCommit {
                origin: flathub(),
                reference: app(),
            },
            words(&[
                "/usr/bin/flatpak",
                "remote-info",
                "--system",
                "--show-commit",
                "--",
                "flathub",
                "app/org.gnome.Maps/x86_64/stable",
            ]),
        ),
        (
            FlatpakArgv::RemoteMetadata {
                origin: flathub(),
                reference: app(),
                commit: commit(),
            },
            words(&[
                "/usr/bin/flatpak",
                "remote-info",
                "--system",
                pin.as_str(),
                "--show-metadata",
                "--",
                "flathub",
                "app/org.gnome.Maps/x86_64/stable",
            ]),
        ),
        (install(), inhibited(None)),
        (install_pull(), inhibited(Some("--no-deploy"))),
        (install_deploy(), inhibited(Some("--no-pull"))),
        (
            FlatpakArgv::Uninstall { reference: app() },
            words(&[
                "/usr/bin/flatpak",
                "uninstall",
                "--system",
                "--noninteractive",
                "--assumeyes",
                "--",
                "app/org.gnome.Maps/x86_64/stable",
            ]),
        ),
        // The reviewed update for everyone and its two reads.
        (
            FlatpakArgv::ListUpdatesOf { origin: flathub() },
            words(&[
                "/usr/bin/flatpak",
                "remote-ls",
                "--system",
                "--updates",
                "--app",
                "--columns=ref,origin",
                "--",
                "flathub",
            ]),
        ),
        (
            FlatpakArgv::InstalledMetadata { reference: app() },
            words(&[
                "/usr/bin/flatpak",
                "info",
                "--system",
                "--show-metadata",
                "--",
                "app/org.gnome.Maps/x86_64/stable",
            ]),
        ),
        (
            update(),
            words(&[
                "/usr/bin/systemd-inhibit",
                "--what=sleep:shutdown",
                "--mode=block",
                "--who=Hyprnux Store",
                "--why=Updating apps",
                "--",
                "/usr/bin/flatpak",
                "update",
                "--system",
                "--noninteractive",
                "--assumeyes",
                pin.as_str(),
                "--",
                "app/org.gnome.Maps/x86_64/stable",
            ]),
        ),
        (
            FlatpakArgv::AddFlathub,
            words(&[
                "/usr/bin/flatpak",
                "remote-add",
                "--system",
                "--if-not-exists",
                "--from",
                "--",
                "flathub",
                "/usr/share/hyprnux-store/flathub.flatpakrepo",
            ]),
        ),
    ];
    for (user, golden) in &goldens {
        let run = system(user.clone()).expect("a system run");
        assert_eq!(run.argv(), *golden, "{user:?}");
        assert_eq!(run.scope(), FlatpakInstallation::System);
        assert_eq!(run.unscoped(), user);
        // The user form's argv but for its one word.
        let mut swapped = user.argv();
        let at = swapped.iter().position(|w| w == "--user").unwrap();
        swapped[at] = "--system".to_string();
        assert_eq!(run.argv(), swapped, "{user:?}");
    }
    // Exactly the forms that have one: every other is in the next test.
    let with_one: Vec<usize> = all()
        .into_iter()
        .filter(|run| system(run.clone()).is_some())
        .map(|run| place(&run))
        .collect();
    let mut golden_places: Vec<usize> = goldens.iter().map(|(run, _)| place(run)).collect();
    golden_places.sort_unstable();
    assert_eq!(with_one, golden_places);
}

/// Security: the list of every remote's updates,
/// the AppStream refresh and the reads of the person's own lists have no
/// system run, and the check refuses each one's argv with `--system`.
/// Fails if the catalog could ever reach the system installation through
/// these forms, or the system's updates be listed from every remote of its
/// own. (The reviewed update has a system run, with the
/// list of ONE remote's updates and the installed metadata: the automatic
/// updates refuse every system run, `autoupdate::install`.)
#[test]
fn the_forms_without_a_system_run_have_none_and_their_system_argv_is_refused() {
    let without = [
        FlatpakArgv::ListUpdates,
        FlatpakArgv::UpdateAppstream { origin: flathub() },
        FlatpakArgv::Remotes,
        FlatpakArgv::ListInstalledApps,
    ];
    for run in without {
        assert_eq!(SystemRun::of(run.clone()), None, "{run:?}");
        assert_eq!(system(run.clone()), None, "{run:?}");
        let mut argv = run.argv();
        let at = argv.iter().position(|w| w == "--user").unwrap();
        argv[at] = "--system".to_string();
        assert_eq!(check(&argv), Err(NotAFlatpakRun), "{argv:?}");
    }
    // A system run is never one again, and has no run of the person's.
    let run = system(FlatpakArgv::Uninstall { reference: app() }).unwrap();
    assert_eq!(SystemRun::of(run.clone()), None);
    assert_eq!(run.clone().in_scope(FlatpakInstallation::User), None);
    assert_eq!(
        run.clone().in_scope(FlatpakInstallation::System),
        None,
        "a system run is not wrapped twice"
    );
}

/// Security: the check reads a system argv as the system run and a
/// user argv as the person's, never one for the other. So a run typed for
/// the person's installation can never reach the system's through its argv,
/// and the other way round. Fails if `read_back` drops the word, or reads
/// the two installations as the same run.
#[test]
fn the_installation_word_swapped_is_never_the_same_run() {
    for run in runs() {
        let user = run.argv();
        assert_eq!(check(&user), Ok(run.clone()), "{run:?}");
        let at = user.iter().position(|w| w == "--user").unwrap();
        let mut swapped = user.clone();
        swapped[at] = "--system".to_string();
        match check(&swapped) {
            Err(NotAFlatpakRun) => assert_eq!(system(run.clone()), None, "{run:?}"),
            Ok(read) => {
                assert_ne!(read, run, "{swapped:?}");
                assert_eq!(read.scope(), FlatpakInstallation::System);
                assert_eq!(read.unscoped(), &run);
                assert_eq!(Some(read), system(run.clone()));
            }
        }
    }
    for run in system_runs() {
        let argv = run.argv();
        assert_eq!(check(&argv), Ok(run.clone()), "{run:?}");
        // Back to `--user`: the person's run, never the system's.
        let at = argv.iter().position(|w| w == "--system").unwrap();
        let mut back = argv.clone();
        back[at] = "--user".to_string();
        let read = check(&back).unwrap();
        assert_eq!(read.scope(), FlatpakInstallation::User);
        assert_eq!(&read, run.unscoped());
    }
}

/// Security: a system run says its installation once, in `--user`'s
/// place, and never `--installation`, `--user` or `-s`; and every other
/// way of naming it (the word twice, both words, another place, another
/// spelling) is refused.
#[test]
fn a_system_run_names_its_installation_once_and_only_so() {
    for run in system_runs() {
        let argv = run.argv();
        let own = flatpak_words(&argv);
        assert_eq!(own[1], "--system", "{argv:?}");
        assert_eq!(argv.iter().filter(|w| *w == "--system").count(), 1);
        for word in &argv {
            assert_ne!(word, "--user", "{argv:?}");
            assert!(!word.starts_with("--installation"), "{argv:?}");
            assert_ne!(word, "-s");
        }
        let at = argv.iter().position(|w| w == "--system").unwrap();
        type Edit = Box<dyn Fn(&mut Vec<String>, usize)>;
        let edits: Vec<Edit> = vec![
            Box::new(|a, at| a.insert(at, "--system".into())),
            Box::new(|a, at| a.insert(at, "--user".into())),
            Box::new(|a, at| a.insert(at + 1, "--user".into())),
            Box::new(|a, at| a[at] = "--installation=default".into()),
            Box::new(|a, at| a[at] = "--system=yes".into()),
            Box::new(|a, at| a[at] = "-s".into()),
            Box::new(|a, at| {
                a.remove(at);
            }),
            Box::new(|a, _| a.push("--installation=default".into())),
            Box::new(|a, _| a.push("--no-gpg-verify".into())),
        ];
        for edit in edits {
            let mut changed = argv.clone();
            edit(&mut changed, at);
            assert_eq!(check(&changed), Err(NotAFlatpakRun), "{changed:?}");
        }
    }
}

/// The plan's install for everyone is no more one run than the person's:
/// its two halves are, in the system installation. And the addition of
/// Flathub for everyone names the store's checked file only.
#[test]
fn the_install_for_everyone_is_two_runs_and_flathub_comes_from_the_checked_file() {
    let whole = system(install()).unwrap();
    assert_eq!(check(&whole.argv()), Err(NotAFlatpakRun));
    let [pull, deploy] = whole.install_runs().unwrap();
    assert_eq!(pull, system(install_pull()).unwrap());
    assert_eq!(deploy, system(install_deploy()).unwrap());
    assert_eq!(check(&pull.argv()), Ok(pull.clone()));
    assert_eq!(check(&deploy.argv()), Ok(deploy.clone()));
    assert_eq!(
        install().install_runs(),
        Some([install_pull(), install_deploy()])
    );
    assert_eq!(update().install_runs(), None);

    let add = system(FlatpakArgv::AddFlathub).unwrap();
    let argv = add.argv();
    assert_eq!(argv[argv.len() - 2], FLATHUB_REMOTE_NAME);
    assert_eq!(argv[argv.len() - 1], FLATHUB_FILE);
    assert_eq!(argv.iter().filter(|w| *w == "--from").count(), 1);
    for other in [
        "/tmp/evil.flatpakrepo",
        "/usr/share/flatpak/remotes.d/flathub.flatpakrepo",
        "https://dl.flathub.org/repo/flathub.flatpakrepo",
    ] {
        let mut changed = argv.clone();
        let last = changed.len() - 1;
        changed[last] = other.to_string();
        assert_eq!(check(&changed), Err(NotAFlatpakRun), "{changed:?}");
    }
}

/// A system run keeps its form's program, bounds, ref and remote: only the
/// installation differs.
#[test]
fn a_system_run_keeps_its_forms_program_bounds_and_names() {
    for run in system_runs() {
        let user = run.unscoped();
        assert_eq!(run.program(), user.program(), "{run:?}");
        assert_eq!(run.limits(), user.limits(), "{run:?}");
        assert_eq!(run.reference(), user.reference(), "{run:?}");
        assert_eq!(run.origin(), user.origin(), "{run:?}");
    }
    // A runtime's ref and a remote named like a file are refused there too.
    let runtime_removal = system(FlatpakArgv::Uninstall {
        reference: runtime(),
    })
    .unwrap();
    assert_eq!(check(&runtime_removal.argv()), Err(NotAFlatpakRun));
    let file_named = system(FlatpakArgv::ListRemote {
        origin: "evil.flatpakref".parse().unwrap(),
    })
    .unwrap();
    assert_eq!(check(&file_named.argv()), Err(NotAFlatpakRun));
}
