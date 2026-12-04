use super::*;
use crate::helper::aur::net::netlink::NetnsCookie;
use crate::helper::aur::net::resolv::ResolvConf;
use crate::ident::TransactionId;

const I: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";

fn id_of(text: &str) -> BuildId {
    BuildId::new(text.parse::<TransactionId>().unwrap()).unwrap()
}

fn id() -> BuildId {
    id_of(I)
}

fn n(index: usize) -> NodeIndex {
    NodeIndex::new(index).unwrap()
}

fn limits() -> Limits {
    Limits::compute(16 << 30, 8).unwrap()
}

fn fetch_ns() -> FetchNetns {
    FetchNetns::checked(id(), NetnsCookie::of(4026532001), ResolvConf::of(&id()))
}

fn cut() -> NetworkCut {
    NetworkCut::after_cut(fetch_ns())
}

/// The part every argv shares up to the network, for `step` with its
/// template line (`None` for `Init` and `Build`).
fn head(step: &str, template: bool, tree: &str, secs: u64) -> Vec<String> {
    let mut argv: Vec<String> = ["/usr/bin/systemd-run", "--scope", "--quiet", "--collect"]
        .map(String::from)
        .to_vec();
    argv.push(format!("--unit=hyprnux-store-build-{I}-{step}"));
    argv.extend(
        [
            "-p",
            "MemoryMax=8589934592",
            "-p",
            "MemorySwapMax=4G",
            "-p",
            "TasksMax=512",
            "-p",
            "CPUQuota=700%",
            "-p",
            "CPUWeight=20",
            "-p",
            "IOWeight=20",
            "-p",
        ]
        .map(String::from),
    );
    argv.push(format!("RuntimeMaxSec={secs}"));
    argv.extend(
        [
            "-p",
            "TimeoutStopSec=15s",
            "/usr/bin/systemd-nspawn",
            "--quiet",
            "--settings=no",
            "--register=no",
            "--keep-unit",
        ]
        .map(String::from),
    );
    if template {
        argv.push("--template=/var/lib/hyprnux-store/aurbuild/base".into());
    }
    argv.push(format!("--directory={tree}"));
    argv.push(format!("--machine=hyprnux-aurbuild-{I}-{step}"));
    argv.extend(
        [
            "--hostname=aurbuild",
            "--as-pid2",
            "--console=pipe",
            "--no-new-privileges=yes",
            "--link-journal=no",
            "--resolv-conf=off",
            "--timezone=off",
            "--drop-capability=CAP_DAC_READ_SEARCH,CAP_SETPCAP,CAP_LINUX_IMMUTABLE,\
             CAP_NET_BIND_SERVICE,CAP_NET_BROADCAST,CAP_NET_ADMIN,CAP_NET_RAW,CAP_IPC_LOCK,\
             CAP_IPC_OWNER,CAP_SYS_MODULE,CAP_SYS_RAWIO,CAP_SYS_PTRACE,CAP_SYS_PACCT,\
             CAP_SYS_BOOT,CAP_SYS_NICE,CAP_SYS_RESOURCE,CAP_SYS_TIME,CAP_SYS_TTY_CONFIG,\
             CAP_MKNOD,CAP_LEASE,CAP_AUDIT_WRITE,CAP_AUDIT_CONTROL,CAP_SETFCAP,\
             CAP_MAC_OVERRIDE,CAP_MAC_ADMIN,CAP_SYSLOG,CAP_WAKE_ALARM,CAP_BLOCK_SUSPEND,\
             CAP_AUDIT_READ,CAP_PERFMON,CAP_BPF,CAP_CHECKPOINT_RESTORE",
            "--system-call-filter=~@clock @cpu-emergency @debug @module @obsolete @raw-io \
             @reboot @swap",
        ]
        .map(String::from),
    );
    argv
}

fn tail(step: &str, binds: &[String]) -> Vec<String> {
    let mut argv: Vec<String> = [
        "--tmpfs=/build:mode=0755,size=12G,nr_inodes=2000000",
        "--tmpfs=/tmp:mode=1777,size=1G",
        "--tmpfs=/var/tmp:mode=1777,size=1G",
        "--bind-ro=/usr/lib/hyprnux-store/hyprnux-store-aurbuild-stage:/hyprnux/stage",
    ]
    .map(String::from)
    .to_vec();
    argv.push(format!(
        "--bind-ro=/run/hyprnux-store/{I}/stage/{step}.json:/hyprnux/plan.json"
    ));
    argv.extend(binds.iter().cloned());
    argv.push("/hyprnux/stage".into());
    argv
}

fn trees(name: &str) -> String {
    format!("/var/lib/hyprnux-store/aurbuild/trees/{I}/{name}")
}

#[test]
fn the_init_argv_is_frozen() {
    let mut want = head("init", false, "/var/lib/hyprnux-store/aurbuild/base", 300);
    want.extend(["--private-users=no", "--private-network"].map(String::from));
    want.extend(tail("init", &[]));
    let argv = signed(&id(), SignedStep::Init, limits());
    assert_eq!(argv.to_vec(), want);
    assert_eq!((argv.id(), argv.step()), (&id(), Step::Init));
}

#[test]
fn the_prep_argv_is_frozen() {
    let mut want = head("prep-1", true, &trees("prep-1"), 600);
    want.extend(["--private-users=no", "--private-network"].map(String::from));
    want.extend(tail(
        "prep-1",
        &[format!(
            "--bind-ro=/run/hyprnux-store/{I}/cache:/var/cache/pacman/pkg"
        )],
    ));
    assert_eq!(
        signed(&id(), SignedStep::Prep(n(1)), limits()).to_vec(),
        want
    );
}

#[test]
fn the_fetch_argv_is_frozen() {
    let mut want = head("fetch-2", true, &trees("fetch-2"), 600);
    want.extend([
        "--private-users=pick".to_string(),
        "--private-users-ownership=chown".to_string(),
        format!("--network-namespace-path=/run/hyprnux-store/{I}/fetch.netns"),
    ]);
    want.extend(tail(
        "fetch-2",
        &[format!(
            "--bind-ro=/run/hyprnux-store/{I}/resolv.conf:/etc/resolv.conf"
        )],
    ));
    assert_eq!(fetch(&fetch_ns(), n(2), limits()).to_vec(), want);
}

#[test]
fn the_evaluate_argv_is_frozen() {
    let mut want = head("evaluate-0", true, &trees("evaluate-0"), 120);
    want.extend(
        [
            "--private-users=pick",
            "--private-users-ownership=chown",
            "--private-network",
        ]
        .map(String::from),
    );
    want.extend(tail(
        "evaluate-0",
        &[format!(
            "--bind-ro=/var/cache/hyprnux-store/build/{I}/recipe/0:/hyprnux/recipe"
        )],
    ));
    assert_eq!(evaluate(&cut(), n(0), limits()).to_vec(), want);
}

#[test]
fn the_build_argvs_are_frozen() {
    let mut offline = head("build-3", false, &trees("prep-3"), 7200);
    offline.extend(
        [
            "--private-users=pick",
            "--private-users-ownership=chown",
            "--private-network",
        ]
        .map(String::from),
    );
    offline.extend(tail(
        "build-3",
        &[
            format!("--bind-ro=/var/cache/hyprnux-store/build/{I}/recipe/3:/hyprnux/recipe"),
            format!("--bind-ro=/var/cache/hyprnux-store/build/{I}/src/3:/hyprnux/src"),
        ],
    ));
    assert_eq!(
        build(&cut(), n(3), limits(), BuildNetwork::Offline, false)
            .unwrap()
            .to_vec(),
        offline
    );

    let optin = OptinNetns::checked(
        id(),
        n(0),
        NetnsCookie::of(4026532002),
        ResolvConf::of(&id()),
    );
    let mut ticked = head("build-0", false, &trees("prep-0"), 7200);
    ticked.extend([
        "--private-users=pick".to_string(),
        "--private-users-ownership=chown".to_string(),
        format!("--network-namespace-path=/run/hyprnux-store/{I}/optin-0.netns"),
    ]);
    ticked.extend(tail(
        "build-0",
        &[
            format!("--bind-ro=/var/cache/hyprnux-store/build/{I}/recipe/0:/hyprnux/recipe"),
            format!("--bind-ro=/var/cache/hyprnux-store/build/{I}/src/0:/hyprnux/src"),
            format!("--bind-ro=/var/cache/hyprnux-store/built/{I}:/hyprnux/aurdeps"),
            format!("--bind-ro=/run/hyprnux-store/{I}/resolv.conf:/etc/resolv.conf"),
        ],
    ));
    assert_eq!(
        build(&cut(), n(0), limits(), BuildNetwork::Optin(&optin), true)
            .unwrap()
            .to_vec(),
        ticked
    );
}

#[test]
fn a_build_refuses_another_builds_or_nodes_namespace() {
    let other_node = OptinNetns::checked(id(), n(1), NetnsCookie::of(7), ResolvConf::of(&id()));
    assert_eq!(
        build(
            &cut(),
            n(0),
            limits(),
            BuildNetwork::Optin(&other_node),
            false
        ),
        Err(ArgvRefused::OtherNode)
    );
    let other_build = OptinNetns::checked(
        id_of(OTHER),
        n(0),
        NetnsCookie::of(7),
        ResolvConf::of(&id_of(OTHER)),
    );
    assert_eq!(
        build(
            &cut(),
            n(0),
            limits(),
            BuildNetwork::Optin(&other_build),
            false
        ),
        Err(ArgvRefused::OtherBuild)
    );
}

/// Every argv a build of eight nodes can make, with every network form.
fn every_argv() -> Vec<ContainerArgv> {
    let mut all = vec![signed(&id(), SignedStep::Init, limits())];
    let cut = cut();
    for node in (0..8).map(n) {
        all.push(signed(&id(), SignedStep::Prep(node), limits()));
        all.push(fetch(&fetch_ns(), node, limits()));
        all.push(evaluate(&cut, node, limits()));
        let optin = OptinNetns::checked(id(), node, NetnsCookie::of(9), ResolvConf::of(&id()));
        for with_deps in [false, true] {
            all.push(build(&cut, node, limits(), BuildNetwork::Offline, with_deps).unwrap());
            all.push(build(&cut, node, limits(), BuildNetwork::Optin(&optin), with_deps).unwrap());
        }
    }
    all.push(evaluate(&NetworkCut::never_made(id()), n(0), limits()));
    all
}

fn has(argv: &ContainerArgv, arg: &str) -> bool {
    argv.args().iter().any(|a| a == arg)
}

fn binds(argv: &ContainerArgv) -> Vec<&str> {
    argv.args()
        .iter()
        .filter_map(|a| a.strip_prefix("--bind-ro="))
        .collect()
}

/// MUST e: every contained argv is in a user namespace; no signed argv
/// binds a recipe, a source, a built package or the resolvers.
#[test]
fn contained_argvs_pick_a_user_namespace_and_signed_ones_bind_nothing_untrusted() {
    for argv in every_argv() {
        match argv.step().kind() {
            Kind::Contained => {
                assert!(has(&argv, "--private-users=pick"), "{argv:?}");
                assert!(has(&argv, "--private-users-ownership=chown"), "{argv:?}");
                assert!(!has(&argv, "--private-users=no"), "{argv:?}");
            }
            Kind::Signed => {
                assert!(has(&argv, "--private-users=no"), "{argv:?}");
                assert!(has(&argv, "--private-network"), "{argv:?}");
                for bind in binds(&argv) {
                    let inside = bind.rsplit(':').next().unwrap();
                    assert!(
                        [
                            "/hyprnux/stage",
                            "/hyprnux/plan.json",
                            "/var/cache/pacman/pkg"
                        ]
                        .contains(&inside),
                        "{bind}"
                    );
                }
                assert!(!argv
                    .args()
                    .iter()
                    .any(|a| a.contains("/var/cache/hyprnux-store/")));
            }
        }
    }
}

/// MUSTs b and h: every fetch argv names the fetch namespace and nothing
/// else; no evaluate or build argv names it; no fetch argv binds the
/// recipe; a ticked build names its own namespace only.
#[test]
fn only_fetch_names_the_fetch_namespace() {
    let fetch_path = format!("--network-namespace-path=/run/hyprnux-store/{I}/fetch.netns");
    for argv in every_argv() {
        let names_fetch = argv.args().iter().any(|a| a.contains("fetch.netns"));
        let networks: Vec<&String> = argv
            .args()
            .iter()
            .filter(|a| a.starts_with("--network-namespace-path=") || *a == "--private-network")
            .collect();
        assert_eq!(networks.len(), 1, "one network form: {argv:?}");
        match argv.step() {
            Step::Fetch(_) => {
                assert!(has(&argv, &fetch_path), "{argv:?}");
                assert!(!has(&argv, "--private-network"));
                assert!(!binds(&argv).iter().any(|b| b.ends_with(":/hyprnux/recipe")));
                assert!(!binds(&argv).iter().any(|b| b.ends_with(":/hyprnux/src")));
            }
            Step::Build(node) => {
                assert!(!names_fetch, "{argv:?}");
                if let Some(path) = networks[0].strip_prefix("--network-namespace-path=") {
                    assert_eq!(
                        path,
                        format!("/run/hyprnux-store/{I}/optin-{}.netns", node.get())
                    );
                }
            }
            _ => assert!(!names_fetch, "{argv:?}"),
        }
    }
}

/// No argv holds anything but fixed text, the id, the step and the
/// limits: every argument is in a closed alphabet, and with the id and the
/// node digits taken out, a closed set of texts.
#[test]
fn no_argv_holds_anything_from_a_request_or_a_recipe() {
    let mut texts = std::collections::BTreeSet::new();
    for argv in every_argv() {
        for arg in argv.to_vec() {
            assert!(
                arg.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b" _=./:,%@~+-".contains(&b)),
                "{arg}"
            );
            let general: String = arg
                .replace(I, "<id>")
                .chars()
                .map(|c| if c.is_ascii_digit() { '#' } else { c })
                .collect();
            texts.insert(general);
        }
    }
    // A closed set: a new argument shows up here first.
    assert_eq!(texts.len(), 63, "{texts:#?}");
}

#[test]
fn the_capability_lists_split_the_kernels_whole_list() {
    // linux/capability.h, 0 to CAP_LAST_CAP (40).
    const ALL: [&str; 41] = [
        "CAP_CHOWN",
        "CAP_DAC_OVERRIDE",
        "CAP_DAC_READ_SEARCH",
        "CAP_FOWNER",
        "CAP_FSETID",
        "CAP_KILL",
        "CAP_SETGID",
        "CAP_SETUID",
        "CAP_SETPCAP",
        "CAP_LINUX_IMMUTABLE",
        "CAP_NET_BIND_SERVICE",
        "CAP_NET_BROADCAST",
        "CAP_NET_ADMIN",
        "CAP_NET_RAW",
        "CAP_IPC_LOCK",
        "CAP_IPC_OWNER",
        "CAP_SYS_MODULE",
        "CAP_SYS_RAWIO",
        "CAP_SYS_CHROOT",
        "CAP_SYS_PTRACE",
        "CAP_SYS_PACCT",
        "CAP_SYS_ADMIN",
        "CAP_SYS_BOOT",
        "CAP_SYS_NICE",
        "CAP_SYS_RESOURCE",
        "CAP_SYS_TIME",
        "CAP_SYS_TTY_CONFIG",
        "CAP_MKNOD",
        "CAP_LEASE",
        "CAP_AUDIT_WRITE",
        "CAP_AUDIT_CONTROL",
        "CAP_SETFCAP",
        "CAP_MAC_OVERRIDE",
        "CAP_MAC_ADMIN",
        "CAP_SYSLOG",
        "CAP_WAKE_ALARM",
        "CAP_BLOCK_SUSPEND",
        "CAP_AUDIT_READ",
        "CAP_PERFMON",
        "CAP_BPF",
        "CAP_CHECKPOINT_RESTORE",
    ];
    // systemd 262's nspawn default set (src/nspawn/nspawn.c,
    // `arg_caps_retain`), and the one it adds with a private network.
    const NSPAWN_DEFAULT: [&str; 27] = [
        "CAP_AUDIT_CONTROL",
        "CAP_AUDIT_WRITE",
        "CAP_CHOWN",
        "CAP_DAC_OVERRIDE",
        "CAP_DAC_READ_SEARCH",
        "CAP_FOWNER",
        "CAP_FSETID",
        "CAP_IPC_OWNER",
        "CAP_KILL",
        "CAP_LEASE",
        "CAP_LINUX_IMMUTABLE",
        "CAP_MKNOD",
        "CAP_NET_BIND_SERVICE",
        "CAP_NET_BROADCAST",
        "CAP_NET_RAW",
        "CAP_SETFCAP",
        "CAP_SETGID",
        "CAP_SETPCAP",
        "CAP_SETUID",
        "CAP_SYS_ADMIN",
        "CAP_SYS_BOOT",
        "CAP_SYS_CHROOT",
        "CAP_SYS_NICE",
        "CAP_SYS_PTRACE",
        "CAP_SYS_RESOURCE",
        "CAP_SYS_TTY_CONFIG",
        "CAP_NET_ADMIN",
    ];
    for cap in ALL {
        let kept = KEPT_CAPABILITIES.contains(&cap);
        let dropped = DROPPED_CAPABILITIES.contains(&cap);
        assert!(kept != dropped, "{cap}: kept {kept}, dropped {dropped}");
    }
    assert_eq!(
        KEPT_CAPABILITIES.len() + DROPPED_CAPABILITIES.len(),
        ALL.len()
    );
    for cap in NSPAWN_DEFAULT {
        assert!(
            KEPT_CAPABILITIES.contains(&cap) || DROPPED_CAPABILITIES.contains(&cap),
            "{cap}"
        );
    }
    for never in [
        "CAP_NET_ADMIN",
        "CAP_NET_RAW",
        "CAP_MKNOD",
        "CAP_SYS_PTRACE",
    ] {
        assert!(DROPPED_CAPABILITIES.contains(&never), "{never}");
    }
}

#[test]
fn the_system_call_filter_adds_the_frozen_groups() {
    assert_eq!(
        SYSCALL_FILTER,
        "~@clock @cpu-emergency @debug @module @obsolete @raw-io @reboot @swap"
    );
}

// --- through the stand-ins --------------------------------------------------

/// A sandbox with `fake-systemd-run` and `fake-systemd-nspawn` as its
/// programs, and `fake/`, the scenario folder.
fn stand_ins() -> crate::test_support::Scratch {
    let base = crate::test_support::Scratch::new("aur-container");
    for (fake, program) in [
        ("fake-systemd-run", "usr/bin/systemd-run"),
        ("fake-systemd-nspawn", "usr/bin/systemd-nspawn"),
    ] {
        let to = base.path().join(program);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        // Through `write_executable`: a copy made here could still be open
        // for writing in another test's child when the runner starts it.
        let bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(fake),
        )
        .unwrap();
        crate::test_support::write_executable(&to, &bytes, 0o755);
    }
    std::fs::create_dir(base.path().join("fake")).unwrap();
    base
}

/// Starts `argv` through the stand-in runner and reads it to its end.
fn run_container(base: &std::path::Path, argv: &ContainerArgv) -> crate::process::ExitKind {
    use crate::process::{Exec, MutationEvent};
    let exec = Exec::stand_in(base);
    let mut running = exec.start_container(argv).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match running.next(&[], Some(deadline)).unwrap() {
            MutationEvent::Finished { status, .. } => return status,
            MutationEvent::Deadline => panic!("the container's stand-in did not end"),
            _ => {}
        }
    }
}

/// Every argv the build makes starts `systemd-run --scope`, which runs
/// nspawn with the rest: the stand-ins take each one whole.
#[test]
fn the_stand_ins_take_every_argv() {
    use crate::process::ExitKind;
    let base = stand_ins();
    let all = every_argv();
    for argv in &all {
        assert_eq!(
            run_container(base.path(), argv),
            ExitKind::Code(0),
            "{argv:?}"
        );
    }
    let log = std::fs::read_to_string(base.path().join("fake/nspawn.log")).unwrap();
    assert_eq!(log.lines().count(), all.len());
    // The stage program's status is the container's.
    std::fs::write(base.path().join("fake/stage.exit"), "85").unwrap();
    assert_eq!(run_container(base.path(), &all[0]), ExitKind::Code(85));
}

/// The stand-ins refuse an argv that breaks MUST b, e or h, or binds what
/// a build never binds: a test seam that cannot apply runs nothing.
#[test]
fn the_stand_ins_refuse_a_broken_argv() {
    use crate::process::ExitKind;
    let base = stand_ins();
    let cut = cut();
    let with = |argv: ContainerArgv, edit: &dyn Fn(&mut Vec<String>)| {
        let mut args = argv.args.clone();
        edit(&mut args);
        ContainerArgv { args, ..argv }
    };
    let swap = |from: &'static str, to: String| {
        move |args: &mut Vec<String>| {
            let at = args.iter().position(|arg| arg == from).unwrap();
            args[at] = to.clone();
        }
    };
    let before_stage = |extra: String| {
        move |args: &mut Vec<String>| {
            let at = args.len() - 1;
            args.insert(at, extra.clone());
        }
    };
    let recipe = format!("--bind-ro={}:/hyprnux/recipe", paths::recipe(&id(), n(0)));
    let broken = [
        // MUST e: a contained step without its user namespace.
        with(evaluate(&cut, n(0), limits()), &|args| {
            let at = args
                .iter()
                .position(|a| a == "--private-users=pick")
                .unwrap();
            args.remove(at + 1);
            args[at] = "--private-users=no".into();
        }),
        // MUST e: a signed step binding the recipe.
        with(
            signed(&id(), SignedStep::Prep(n(0)), limits()),
            &before_stage(recipe),
        ),
        // MUSTs b and h: a recipe step in the fetch namespace.
        with(
            evaluate(&cut, n(0), limits()),
            &swap(
                "--private-network",
                format!("--network-namespace-path={}", paths::fetch_netns(&id())),
            ),
        ),
        // A fetch outside it.
        with(fetch(&fetch_ns(), n(0), limits()), &|args| {
            let at = args
                .iter()
                .position(|a| a.starts_with("--network-namespace-path="))
                .unwrap();
            args[at] = "--private-network".into();
        }),
        // A bind no step makes.
        with(
            fetch(&fetch_ns(), n(0), limits()),
            &before_stage("--bind-ro=/home:/hyprnux/home".into()),
        ),
        // Another program than the stage.
        with(evaluate(&cut, n(0), limits()), &|args| {
            *args.last_mut().unwrap() = "/bin/sh".into()
        }),
        // A scope without its limits.
        with(evaluate(&cut, n(0), limits()), &|args| {
            args.remove(4);
            args.remove(4);
        }),
        // A scope whose stop waits longer before its `SIGKILL`.
        with(
            evaluate(&cut, n(0), limits()),
            &swap("TimeoutStopSec=15s", "TimeoutStopSec=90s".into()),
        ),
        // Or as long as systemd's default.
        with(evaluate(&cut, n(0), limits()), &|args| {
            let at = args.iter().position(|a| a == "TimeoutStopSec=15s").unwrap();
            args.drain(at - 1..=at);
        }),
    ];
    for argv in &broken {
        assert_eq!(
            run_container(base.path(), argv),
            ExitKind::Code(64),
            "{argv:?}"
        );
    }
    let log = std::fs::read_to_string(base.path().join("fake/nspawn.log")).unwrap_or_default();
    assert_eq!(
        log.lines().count(),
        broken.len() - 3,
        "a scope without its limits never reaches nspawn"
    );
}
