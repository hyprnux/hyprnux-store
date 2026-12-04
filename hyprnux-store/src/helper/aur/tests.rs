use std::cell::Cell;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use hyprnux_policy::Locks;
use serde_json::json;

use super::*;
use crate::helper::protocol::RemoveMode;
use crate::helper::protocol::{self as one, ClientHello, ClientMessage, HelperMessage, Reason};
use protocol::{
    AurClientHello, RequestBuild, RequestBuilt, RequestBuiltFile, RequestNode, RequestRecipeFile,
};

const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ID: &str = "0123456789abcdef";

type ReadLocks = Result<Option<Locks>, hyprnux_policy::Error>;

thread_local! {
    /// The body `run` handed to `install_aur`, in this test's thread.
    static ADMITTED: std::cell::RefCell<Option<ValidBody>> = const { std::cell::RefCell::new(None) };
}

/// The body the last `run` of this thread handed to `install_aur`, taken.
fn admitted() -> Option<ValidBody> {
    ADMITTED.with(|admitted| admitted.take())
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn line<T: serde::Serialize>(message: &T) -> Vec<u8> {
    one::to_line(message)
}

fn hello() -> Vec<u8> {
    line(&AurClientMessage::Hello(AurClientHello::current()))
}

fn lines_of(out: &[u8]) -> Vec<AurHelperMessage> {
    out.split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| one::parse::<AurHelperMessage>(line).unwrap())
        .collect()
}

/// `run` for `family` on what the app wrote, its end then closed, the
/// locks read by `read_locks`: the exit and the helper's lines.
fn run_on(
    family: Family,
    app: &[u8],
    read_locks: impl FnOnce() -> ReadLocks,
) -> (Exit, Vec<AurHelperMessage>) {
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    theirs.write_all(app).unwrap();
    theirs.shutdown(std::net::Shutdown::Write).unwrap();
    let mut lines = LineReader::new(ours);
    let mut out = Vec::new();
    let exit = run(
        family,
        &mut lines,
        &mut out,
        soon(),
        read_locks,
        |_, out, _, valid| match valid {
            ValidBody::Build(_) => not_yet(out),
            install @ (ValidBody::InstallAur { .. } | ValidBody::InstallLocal(_)) => {
                ADMITTED.with(|admitted| admitted.replace(Some(install)));
                Exit::Done
            }
        },
    );
    drop(theirs);
    (exit, lines_of(&out))
}

/// `run` on the app's `hello` and `request`.
fn run_request(
    family: Family,
    request: &AurRequest,
    read_locks: impl FnOnce() -> ReadLocks,
) -> (Exit, Vec<AurHelperMessage>) {
    let mut app = hello();
    app.extend(line(&AurClientMessage::Request(request.clone())));
    run_on(family, &app, read_locks)
}

fn no_locks() -> ReadLocks {
    Ok(None)
}

fn locks(values: serde_json::Value) -> impl FnOnce() -> ReadLocks {
    move || {
        Ok(Some(Locks {
            source: PathBuf::from("/etc/hyprnux/store-locks.json"),
            values: values.as_object().unwrap().clone().into_iter().collect(),
        }))
    }
}

fn unusable() -> ReadLocks {
    Err(hyprnux_policy::Error::PathNotAbsolute {
        path: PathBuf::from("store-locks.json"),
    })
}

fn assumed(pacman: Option<bool>, aur: Option<bool>, network: Option<bool>) -> AurAssumed {
    AurAssumed {
        pacman_enabled: pacman,
        aur_enabled: aur,
        aur_build_network: network,
    }
}

fn build_request(network: bool, assumed: AurAssumed) -> AurRequest {
    AurRequest {
        verb: "build".into(),
        scope: "system".into(),
        build: Some(RequestBuild {
            nodes: vec![RequestNode {
                base: "foo".into(),
                aur_deps: vec![],
                network,
                ignore_arch: false,
                files: ["PKGBUILD", ".SRCINFO"]
                    .map(|name| RequestRecipeFile {
                        name: name.into(),
                        size: 10,
                        sha256: SHA.into(),
                    })
                    .into(),
            }],
        }),
        built: None,
        local: None,
        assumed,
    }
}

fn install_aur_request(assumed: AurAssumed) -> AurRequest {
    AurRequest {
        verb: "install_aur".into(),
        scope: "system".into(),
        build: None,
        built: Some(RequestBuilt {
            build: ID.into(),
            files: vec![RequestBuiltFile {
                name: "foo-1.0-1-x86_64.pkg.tar.zst".into(),
                sha256: SHA.into(),
            }],
        }),
        local: None,
        assumed,
    }
}

fn helper_hello() -> AurHelperMessage {
    AurHelperMessage::Hello(AurHelperHello::current())
}

fn refused(code: AurRefusalCode, detail: AurDetail) -> AurHelperMessage {
    AurHelperMessage::Refused(AurRefusal { code, detail })
}

fn policy(reason: AurReason, key: AurLockKey) -> AurHelperMessage {
    refused(
        AurRefusalCode::Policy,
        AurDetail {
            reason: Some(reason),
            key: Some(key),
            ..AurDetail::default()
        },
    )
}

fn not_implemented() -> AurHelperMessage {
    refused(
        AurRefusalCode::BuildCheck,
        because(AurReason::NotImplemented),
    )
}

/// `build` is not there yet: an allowed request is refused
/// `not_implemented` (exit 6), and nothing is run.
#[test]
fn an_allowed_request_is_refused_as_not_implemented_yet() {
    let cases = [
        build_request(false, assumed(None, Some(true), None)),
        build_request(false, assumed(None, Some(true), Some(false))),
    ];
    for request in cases {
        let (exit, sent) = run_request(Family::Build, &request, no_locks);
        assert_eq!(exit, Exit::Refused, "{request:?}");
        assert_eq!(exit.code(), 6);
        assert_eq!(sent, [helper_hello(), not_implemented()]);
        assert!(admitted().is_none(), "the install ran");
        // Locks that agree change nothing.
        let (exit, sent) = run_request(
            Family::Build,
            &request,
            locks(json!({
                "sources.pacman.enabled": true,
                "sources.aur.enabled": true,
            })),
        );
        assert_eq!(exit, Exit::Refused);
        assert_eq!(sent, [helper_hello(), not_implemented()]);
        assert!(admitted().is_none(), "the install ran");
    }
}

/// An allowed `install_aur` goes to the install with its checked body, and
/// nothing is sent before it.
#[test]
fn an_allowed_install_aur_goes_to_the_install_checked() {
    let request = install_aur_request(assumed(Some(true), Some(true), None));
    for read in [
        Box::new(no_locks) as Box<dyn FnOnce() -> ReadLocks>,
        Box::new(locks(json!({
            "sources.pacman.enabled": true,
            "sources.aur.enabled": true,
        }))),
    ] {
        let (exit, sent) = run_request(Family::InstallAur, &request, read);
        assert_eq!(exit, Exit::Done);
        assert_eq!(sent, [helper_hello()]);
        match admitted().expect("the install ran") {
            ValidBody::InstallAur { build, files } => {
                assert_eq!(build.as_str(), ID);
                assert_eq!(files.len(), 1);
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn the_aur_must_be_assumed_on() {
    for aur in [None, Some(false)] {
        let request = build_request(false, assumed(Some(true), aur, Some(true)));
        let (exit, sent) = run_request(Family::Build, &request, no_locks);
        assert_eq!(exit, Exit::Policy);
        assert_eq!(exit.code(), 4);
        assert_eq!(
            sent,
            [
                helper_hello(),
                policy(AurReason::NotAssumed, AurLockKey::AurEnabled)
            ]
        );
    }
}

#[test]
fn install_aur_needs_pacman_assumed_on_too() {
    for pacman in [None, Some(false)] {
        let request = install_aur_request(assumed(pacman, Some(true), None));
        let (exit, sent) = run_request(Family::InstallAur, &request, no_locks);
        assert_eq!(exit, Exit::Policy);
        assert_eq!(
            sent,
            [
                helper_hello(),
                policy(AurReason::NotAssumed, AurLockKey::PacmanEnabled)
            ]
        );
    }
}

#[test]
fn a_node_asking_for_the_network_needs_the_build_network_assumed_on() {
    for network in [None, Some(false)] {
        let request = build_request(true, assumed(None, Some(true), network));
        let (exit, sent) = run_request(Family::Build, &request, no_locks);
        assert_eq!(exit, Exit::Policy);
        assert_eq!(
            sent,
            [
                helper_hello(),
                policy(AurReason::NotAssumed, AurLockKey::AurBuildNetwork)
            ]
        );
    }
}

/// The build network is refused whole: a node that asks for it with the
/// network assumed on, or `assumed` that says it is on, is refused
/// `policy`, `source_off` on `sources.aur.buildNetwork` (exit 4), whatever
/// usable locks say, even one that would allow it. The verb never runs: no
/// build without the network instead.
#[test]
fn a_request_asking_for_the_build_network_is_refused() {
    let requests = [
        (
            Family::Build,
            build_request(true, assumed(None, Some(true), Some(true))),
        ),
        (
            Family::Build,
            build_request(false, assumed(None, Some(true), Some(true))),
        ),
        (
            Family::InstallAur,
            install_aur_request(assumed(Some(true), Some(true), Some(true))),
        ),
    ];
    let refusal = policy(AurReason::SourceOff, AurLockKey::AurBuildNetwork);
    for (family, request) in &requests {
        let (exit, sent) = run_verb(*family, request, |_, _, _, _| panic!("the verb ran"));
        assert_eq!(exit, Exit::Policy, "{request:?}");
        assert_eq!(exit.code(), 4);
        assert_eq!(sent, [helper_hello(), refusal.clone()], "{request:?}");
        for read in [
            Box::new(locks(json!({"sources.aur.buildNetwork": true})))
                as Box<dyn FnOnce() -> ReadLocks>,
            Box::new(locks(json!({"sources.aur.buildNetwork": false}))),
            Box::new(locks(json!({
                "sources.pacman.enabled": true,
                "sources.aur.enabled": true,
            }))),
        ] {
            let (exit, sent) = run_request(*family, request, read);
            assert_eq!(exit, Exit::Policy, "{request:?}");
            assert_eq!(sent, [helper_hello(), refusal.clone()], "{request:?}");
            assert!(admitted().is_none(), "the install ran");
        }
    }
}

#[test]
fn a_lock_that_says_otherwise_refuses() {
    // The AUR locked off: the app's assumed value contradicts it.
    let request = build_request(false, assumed(None, Some(true), None));
    let (exit, sent) = run_request(
        Family::Build,
        &request,
        locks(json!({"sources.aur.enabled": false})),
    );
    assert_eq!(exit, Exit::Policy);
    assert_eq!(
        sent,
        [
            helper_hello(),
            policy(AurReason::Contradiction, AurLockKey::AurEnabled)
        ]
    );
    // pacman locked off, for the install that needs it and for an assumed
    // value the build does not need.
    for (family, request) in [
        (
            Family::InstallAur,
            install_aur_request(assumed(Some(true), Some(true), None)),
        ),
        (
            Family::Build,
            build_request(false, assumed(Some(true), Some(true), None)),
        ),
    ] {
        let (exit, sent) = run_request(
            family,
            &request,
            locks(json!({"sources.pacman.enabled": false})),
        );
        assert_eq!(exit, Exit::Policy);
        assert_eq!(
            sent,
            [
                helper_hello(),
                policy(AurReason::Contradiction, AurLockKey::PacmanEnabled)
            ]
        );
    }
    // The build network assumed off, which a lock fixes on (the schema
    // does not have that lock yet: once it does, this is the refusal).
    let request = build_request(false, assumed(None, Some(true), Some(false)));
    let (exit, sent) = run_request(
        Family::Build,
        &request,
        locks(json!({"sources.aur.buildNetwork": true})),
    );
    assert_eq!(exit, Exit::Policy);
    assert_eq!(
        sent,
        [
            helper_hello(),
            policy(AurReason::Contradiction, AurLockKey::AurBuildNetwork)
        ]
    );
}

/// `build` does not read pacman's switch; `install_aur` does, and its
/// needed values come first: a source locked off contradicts them.
#[test]
fn each_verb_reads_its_own_sources() {
    let off = || locks(json!({"sources.pacman.enabled": false}))();
    let nodes = RequestBuild { nodes: vec![] };
    assert_eq!(
        admit(
            Family::Build,
            &assumed(None, Some(true), None),
            Body::Build(&nodes),
            off(),
        ),
        Ok(())
    );
    let built = RequestBuilt {
        build: ID.into(),
        files: vec![],
    };
    assert_eq!(
        admit(
            Family::InstallAur,
            &assumed(Some(true), Some(true), None),
            Body::InstallAur(&built),
            off(),
        ),
        Err(Box::new(AurRefusal {
            code: AurRefusalCode::Policy,
            detail: AurDetail {
                reason: Some(AurReason::Contradiction),
                key: Some(AurLockKey::PacmanEnabled),
                ..AurDetail::default()
            },
        }))
    );
}

#[test]
fn unusable_locks_refuse() {
    for (family, request) in [
        (
            Family::Build,
            build_request(false, assumed(None, Some(true), None)),
        ),
        (
            Family::InstallAur,
            install_aur_request(assumed(Some(true), Some(true), None)),
        ),
    ] {
        let (exit, sent) = run_request(family, &request, unusable);
        assert_eq!(exit, Exit::Policy);
        assert_eq!(
            sent,
            [
                helper_hello(),
                refused(AurRefusalCode::LocksUnusable, AurDetail::default())
            ]
        );
    }
}

#[test]
fn the_locks_are_read_only_after_the_entry_checks() {
    let read = Cell::new(false);
    let reading = || -> ReadLocks {
        read.set(true);
        Ok(None)
    };
    let mut request = build_request(false, assumed(None, Some(true), None));
    request.scope = "user".into();
    let (exit, sent) = run_request(Family::Build, &request, reading);
    assert_eq!(exit, Exit::Request);
    assert_eq!(
        sent,
        [
            helper_hello(),
            refused(AurRefusalCode::Scope, AurDetail::default())
        ]
    );
    assert!(!read.get());
    // A wrong verb or body: not read either.
    let request = install_aur_request(assumed(Some(true), Some(true), None));
    let (exit, sent) = run_request(Family::Build, &request, || -> ReadLocks {
        panic!("the locks were read")
    });
    assert_eq!(exit, Exit::Request);
    assert_eq!(
        sent,
        [
            helper_hello(),
            refused(AurRefusalCode::Request, because(AurReason::WrongVerb))
        ]
    );
    let mut request = build_request(false, assumed(None, Some(true), None));
    request.built = install_aur_request(AurAssumed::default()).built;
    let (exit, sent) = run_request(Family::Build, &request, || -> ReadLocks {
        panic!("the locks were read")
    });
    assert_eq!(exit, Exit::Request);
    assert_eq!(
        sent,
        [
            helper_hello(),
            refused(AurRefusalCode::Request, because(AurReason::WrongBody))
        ]
    );
}

#[test]
fn the_body_is_checked_after_the_policy() {
    // A bad base with the AUR not assumed: `policy` first.
    let mut request = build_request(false, assumed(None, None, None));
    request.build.as_mut().unwrap().nodes[0].base = "../etc".into();
    let (exit, _) = run_request(Family::Build, &request, no_locks);
    assert_eq!(exit, Exit::Policy);
    // The same with the AUR assumed: the base.
    request.assumed = assumed(None, Some(true), None);
    let (exit, sent) = run_request(Family::Build, &request, no_locks);
    assert_eq!(exit, Exit::Request);
    assert_eq!(
        sent,
        [
            helper_hello(),
            refused(
                AurRefusalCode::Request,
                AurDetail {
                    reason: Some(AurReason::BadBase),
                    node: Some(0),
                    ..AurDetail::default()
                }
            )
        ]
    );
}

#[test]
fn the_handshake_is_aur_1_and_nothing_else() {
    let request = line(&AurClientMessage::Request(build_request(
        false,
        assumed(None, Some(true), None),
    )));
    let protocol_refusal = |reason| {
        refused(
            AurRefusalCode::Protocol,
            AurDetail {
                helper_protocol: Some(ProtocolId::Aur1),
                reason,
                ..AurDetail::default()
            },
        )
    };
    // Protocol 1's hello, another id, another first line, a broken line.
    let cases = [
        (
            line(&ClientMessage::Hello(ClientHello::current())),
            Some(AurReason::BadMessage),
        ),
        (
            line(&AurClientMessage::Hello(AurClientHello {
                protocol: "aur.2".into(),
            })),
            None,
        ),
        (
            line(&AurClientMessage::Hello(AurClientHello {
                protocol: "1".into(),
            })),
            None,
        ),
        (request.clone(), Some(AurReason::UnexpectedMessage)),
        (b"{\"t\":\"hello\"\n".to_vec(), Some(AurReason::BadMessage)),
    ];
    for (first, reason) in cases {
        let mut app = first.clone();
        app.extend(&request);
        let (exit, sent) = run_on(Family::Build, &app, || -> ReadLocks {
            panic!("the locks were read")
        });
        assert_eq!(exit, Exit::Protocol, "{}", String::from_utf8_lossy(&first));
        assert_eq!(exit.code(), 3);
        assert_eq!(sent, [helper_hello(), protocol_refusal(reason)]);
    }
}

#[test]
fn the_second_line_is_an_aur_request() {
    let protocol_1_request = line(&ClientMessage::Request(one::Request {
        verb: "build".into(),
        scope: "system".into(),
        targets: vec!["foo".into()],
        assumed: one::Assumed::default(),
        remove_mode: RemoveMode::default(),
    }));
    let cases = [
        (protocol_1_request, AurReason::BadMessage),
        (
            line(&AurClientMessage::Hello(AurClientHello::current())),
            AurReason::UnexpectedMessage,
        ),
        (
            line(&AurClientMessage::Confirm(one::HashAnswer {
                hash: SHA.into(),
            })),
            AurReason::UnexpectedMessage,
        ),
        (b"[]\n".to_vec(), AurReason::BadMessage),
    ];
    for (second, reason) in cases {
        let mut app = hello();
        app.extend(&second);
        let (exit, sent) = run_on(Family::Build, &app, || -> ReadLocks {
            panic!("the locks were read")
        });
        assert_eq!(exit, Exit::Request);
        assert_eq!(
            sent,
            [
                helper_hello(),
                refused(AurRefusalCode::Request, because(reason))
            ]
        );
    }
}

#[test]
fn a_cancel_or_a_closed_pipe_ends_cancelled() {
    let cancel = line(&AurClientMessage::Cancel(NoFields {}));
    let mut cancelled_request = hello();
    cancelled_request.extend(&cancel);
    for app in [Vec::new(), hello(), cancelled_request] {
        let (exit, sent) = run_on(Family::InstallAur, &app, || -> ReadLocks {
            panic!("the locks were read")
        });
        assert_eq!(exit, Exit::Cancelled);
        assert_eq!(exit.code(), 8);
        assert_eq!(
            sent,
            [helper_hello(), AurHelperMessage::Cancelled(NoFields {})]
        );
    }
}

#[test]
fn a_protocol_1_family_is_never_served_here() {
    let mut app = hello();
    app.extend(line(&AurClientMessage::Request(build_request(
        false,
        assumed(None, Some(true), None),
    ))));
    for family in Family::PROTOCOL_1 {
        let (exit, sent) = run_on(family, &app, || -> ReadLocks {
            panic!("the locks were read")
        });
        assert_eq!(exit, Exit::Internal, "{family:?}");
        assert!(sent.is_empty());
    }
}

/// MUST g: protocol 1's entry points refuse every AUR line, whatever its
/// hello said.
#[test]
fn protocol_1_refuses_the_aur_lines() {
    let serve_one = |app: &[u8]| {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(app).unwrap();
        theirs.shutdown(std::net::Shutdown::Write).unwrap();
        let mut lines = LineReader::new(ours);
        let mut out = Vec::new();
        let served = crate::helper::serve(&mut lines, &mut out, soon());
        let sent: Vec<HelperMessage> = out
            .split(|&byte| byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| one::parse::<HelperMessage>(line).unwrap())
            .collect();
        (served, sent)
    };
    let request_refusal = HelperMessage::Refused(one::Refusal {
        code: one::RefusalCode::Request,
        detail: one::Detail {
            reason: Some(Reason::BadMessage),
            ..one::Detail::default()
        },
    });
    let protocol_1_hello = line(&ClientMessage::Hello(ClientHello::current()));
    let mut install_with_built = serde_json::to_value(ClientMessage::Request(one::Request {
        verb: "install".into(),
        scope: "system".into(),
        targets: vec!["extra/vlc".into()],
        assumed: one::Assumed {
            pacman_enabled: Some(true),
        },
        remove_mode: RemoveMode::default(),
    }))
    .unwrap();
    install_with_built["built"] = json!({"build": ID, "files": []});
    let mut install_with_built = serde_json::to_vec(&install_with_built).unwrap();
    install_with_built.push(b'\n');
    for request in [
        line(&AurClientMessage::Request(install_aur_request(assumed(
            Some(true),
            Some(true),
            None,
        )))),
        line(&AurClientMessage::Request(build_request(
            true,
            assumed(None, Some(true), Some(true)),
        ))),
        install_with_built,
    ] {
        let mut app = protocol_1_hello.clone();
        app.extend(&request);
        let (served, sent) = serve_one(&app);
        assert_eq!(served, crate::helper::Served::Ended(Exit::Request));
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1], request_refusal);
    }
    // `aur.1`'s hello is a protocol refusal there.
    let (served, sent) = serve_one(&hello());
    assert_eq!(served, crate::helper::Served::Ended(Exit::Protocol));
    assert!(matches!(
        &sent[1],
        HelperMessage::Refused(one::Refusal {
            code: one::RefusalCode::Protocol,
            ..
        })
    ));
}

/// The AUR entry points' handshake, request and policy start nothing: no
/// process, no command, no other entry point. Only the verbs' own modules
/// do.
#[test]
fn the_aur_entry_points_start_nothing() {
    for (name, text) in [
        ("mod.rs", include_str!("mod.rs")),
        ("request.rs", include_str!("request.rs")),
        ("protocol.rs", include_str!("protocol.rs")),
    ] {
        for word in [
            "Command",
            "std::process",
            "crate::process",
            "super::super::process",
            "Exec",
            "spawn",
            "super::super::run",
            "super::super::main",
            "super::main",
        ] {
            assert!(!text.contains(word), "{name} names {word}");
        }
    }
}

/// `run` on the app's `hello` and `request`, its verb the given one.
fn run_verb(
    family: Family,
    request: &AurRequest,
    verb: impl FnOnce(&mut LineReader<UnixStream>, &mut Vec<u8>, &AurRequest, ValidBody) -> Exit,
) -> (Exit, Vec<AurHelperMessage>) {
    let mut app = hello();
    app.extend(line(&AurClientMessage::Request(request.clone())));
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    theirs.write_all(&app).unwrap();
    theirs.shutdown(std::net::Shutdown::Write).unwrap();
    let mut lines = LineReader::new(ours);
    let mut out = Vec::new();
    let exit = run(family, &mut lines, &mut out, soon(), no_locks, verb);
    (exit, lines_of(&out))
}

/// The verb gets the body only once every entry check passed, and gets
/// the checked one; a request refused before never reaches it.
#[test]
fn the_checked_body_and_nothing_else_reaches_the_verb() {
    let got = Cell::new(None);
    let (exit, sent) = run_verb(
        Family::Build,
        &build_request(false, assumed(None, Some(true), None)),
        |_, _, _, valid| {
            got.set(Some(
                matches!(valid, ValidBody::Build(ref nodes) if nodes.len() == 1),
            ));
            Exit::Done
        },
    );
    assert_eq!((exit, got.take()), (Exit::Done, Some(true)));
    assert_eq!(sent, [helper_hello()]);

    let (exit, _) = run_verb(
        Family::InstallAur,
        &install_aur_request(assumed(Some(true), Some(true), None)),
        |_, _, _, valid| {
            got.set(Some(
                matches!(valid, ValidBody::InstallAur { ref files, .. } if files.len() == 1),
            ));
            Exit::Done
        },
    );
    assert_eq!((exit, got.take()), (Exit::Done, Some(true)));

    // The AUR not assumed on: refused before the verb.
    let (exit, _) = run_verb(
        Family::Build,
        &build_request(false, assumed(None, None, None)),
        |_, _, _, _| panic!("the verb ran"),
    );
    assert_eq!(exit, Exit::Policy);
}

/// How the build's end is answered: `refused` with its code, `cancelled`,
/// or nothing for an internal failure; `built` was the build's own line.
#[test]
fn the_build_s_end_is_answered_once() {
    let answer = |ended: Result<(), build::Stop>| {
        let mut out = Vec::new();
        let exit = answer_build(&mut out, ended);
        (exit, out)
    };
    assert_eq!(answer(Ok(())), (Exit::Done, vec![]));
    let (exit, out) = answer(Err(build::Stop::check(AurReason::NotImplemented)));
    assert_eq!((exit, exit.code()), (Exit::Refused, 6));
    assert_eq!(lines_of(&out), [not_implemented()]);
    let mut want = Vec::new();
    assert_eq!(cancelled(&mut want), Exit::Cancelled);
    assert_eq!(answer(Err(build::Stop::Cancelled)), (Exit::Cancelled, want));
    assert_eq!(
        answer(Err(build::Stop::Internal("x".into()))),
        (Exit::Internal, vec![])
    );
}

/// A recipe file named twice in a node refuses `duplicate_file` at the
/// second, with its node and file, before the verb runs.
#[test]
fn a_file_named_twice_refuses_duplicate_file() {
    let mut request = build_request(false, assumed(None, Some(true), None));
    let node = &mut request.build.as_mut().unwrap().nodes[0];
    let again = node.files[0].clone();
    node.files.push(again);
    let (exit, sent) = run_request(Family::Build, &request, no_locks);
    assert_eq!(exit, Exit::Request);
    assert_eq!(
        sent,
        [
            helper_hello(),
            refused(
                AurRefusalCode::Request,
                AurDetail {
                    reason: Some(AurReason::DuplicateFile),
                    node: Some(0),
                    file: Some(2),
                    ..AurDetail::default()
                }
            )
        ]
    );
}

/// A line past its bound (more than 64 KiB before its newline) refuses
/// `line_too_long`: as the handshake `protocol`, as the request `request`.
#[test]
fn a_line_past_its_bound_refuses_line_too_long() {
    let long = vec![b'a'; one::LINE_MAX + 1];
    let (exit, sent) = run_on(Family::Build, &long, || -> ReadLocks {
        panic!("the locks were read")
    });
    assert_eq!(exit, Exit::Protocol);
    assert_eq!(
        sent,
        [
            helper_hello(),
            refused(AurRefusalCode::Protocol, because(AurReason::LineTooLong))
        ]
    );
    let mut app = hello();
    app.extend(&long);
    let (exit, sent) = run_on(Family::InstallAur, &app, || -> ReadLocks {
        panic!("the locks were read")
    });
    assert_eq!(exit, Exit::Request);
    assert_eq!(
        sent,
        [
            helper_hello(),
            refused(AurRefusalCode::Request, because(AurReason::LineTooLong))
        ]
    );
}

/// An app that says nothing in time, before or after its `hello`, is
/// refused `timeout` at the deadline (here 50 ms, the seam of the real
/// [`START_WAIT`]); the verb never runs.
#[test]
fn no_line_in_time_refuses_timeout() {
    for app in [Vec::new(), hello()] {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(&app).unwrap();
        let mut lines = LineReader::new(ours);
        let mut out = Vec::new();
        let exit = run(
            Family::Build,
            &mut lines,
            &mut out,
            Instant::now() + Duration::from_millis(50),
            || -> ReadLocks { panic!("the locks were read") },
            |_, _, _, _| -> Exit { panic!("the verb ran") },
        );
        drop(theirs);
        assert_eq!(exit, Exit::Cancelled);
        assert_eq!(
            lines_of(&out),
            [
                helper_hello(),
                refused(AurRefusalCode::Timeout, AurDetail::default())
            ]
        );
    }
}

/// `install_aur`'s refusal at the entry point: `request`, `unavailable`,
/// exit 2, and one line, nothing else.
#[test]
fn install_aur_is_refused_as_unavailable() {
    let mut out = Vec::new();
    assert_eq!(unavailable(&mut out), Exit::Request);
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text).unwrap(),
        json!({"t": "refused", "code": "request", "detail": {"reason": "unavailable"}})
    );
}
