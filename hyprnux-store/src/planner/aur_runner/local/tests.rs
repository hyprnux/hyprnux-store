use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::super::client::{
    local_outcome_matches, Action, Client, Event, LocalExpect, Run, LOCAL_UNSHOWN_PACKAGES,
};
use super::super::AskId;
use super::*;
use crate::elevation::Elevation;
use crate::helper::aur::protocol::AurOutcome;
use crate::hex::hex;
use crate::planner::Progress;
use crate::process::ExitKind;
use crate::test_support::Scratch;

const HELLO: &str = r#"{"t":"hello","protocol":"aur.1","helper":"test"}"#;
const ID: &str = "7d2e3f4a5b6c7d8e9fa0b1c2d3e4f5a6";
const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const CANCEL: &str = r#"write {"t":"cancel"}"#;

fn id() -> TransactionId {
    ID.parse().unwrap()
}

/// The install of `foo` 1.2-1, with an `.INSTALL` when `has_install`, at
/// the run [`ID`].
fn install(has_install: bool) -> LocalInstall {
    LocalInstall {
        id: id(),
        name: "foo".parse().unwrap(),
        version: "1.2-1".parse().unwrap(),
        sha256: SHA.parse().unwrap(),
        size: 4,
        has_install,
    }
}

fn client(has_install: bool) -> Client {
    Client::new(
        Run::Local(install(has_install).expect()),
        b"REQ\n".to_vec(),
        AskId(0),
    )
}

/// The outcome root sends for `install(has_install)`: its one package, its
/// repository dependencies installed before it was built.
fn outcome(has_install: bool) -> Value {
    let script = has_install.then_some(SHA);
    json!({
        "t": "outcome",
        "id": ID,
        "verb": "install_local",
        "files": ["package.pkg.tar.zst"],
        "plan": [
            {"source": "built", "name": "foo", "version": "1.2-1", "action": "install",
             "file": "package.pkg.tar.zst",
             "summary": {"install_script": script, "setid_entries": 0, "outside_usr": 0,
                         "systemd_units": 0, "pacman_hooks": 0, "entries": 3}}
        ],
        "replacements": [],
        "removals": [],
        "download_bytes": 100,
        "commit_argv": [argv_strings(&shown_command(&id()))],
    })
}

fn show(actions: Vec<Action>) -> Vec<String> {
    let text = |line: &[u8]| String::from_utf8_lossy(line).trim_end().to_string();
    actions
        .into_iter()
        .map(|action| match action {
            Action::Write(line) => format!("write {}", text(&line)),
            Action::WriteRecipe => "recipe".into(),
            Action::WritePackage => "package".into(),
            Action::Confirm(line) => format!("confirm {}", text(&line)),
            Action::Report(Progress::Line(line)) => format!("line {line}"),
            Action::Report(progress) => format!("report {progress:?}"),
            Action::Authorized => "authorized".into(),
            Action::Interrupt => "interrupt".into(),
            Action::CloseStdin => "close".into(),
            Action::CheckCancel => "check".into(),
            Action::Ask { .. } => "ask".into(),
            Action::Finish(end) => format!("finish {end:?}"),
        })
        .collect()
}

fn line(client: &mut Client, text: &str) -> Vec<String> {
    show(client.on(Event::Line(text.as_bytes().to_vec())))
}

/// A client past `hello` and `accepted`, its package written.
fn at_outcome(has_install: bool) -> Client {
    let mut client = client(has_install);
    client.on(Event::Started);
    line(&mut client, HELLO);
    line(&mut client, &format!(r#"{{"t":"accepted","id":"{ID}"}}"#));
    client
}

#[test]
fn the_package_follows_the_request_after_hello() {
    let mut client = client(false);
    client.on(Event::Started);
    let actions = line(&mut client, HELLO);
    assert_eq!(&actions[actions.len() - 2..], ["write REQ", "package"]);
}

#[test]
fn an_outcome_as_confirmed_crosses_with_no_second_question() {
    for has_install in [false, true] {
        let mut client = at_outcome(has_install);
        let outcome = outcome(has_install).to_string();
        let hash = hex(&Sha256::digest(outcome.as_bytes()));
        assert_eq!(
            line(&mut client, &outcome),
            [format!("line plan sha256 {hash}"), "check".into()]
        );
        assert!(!client.asking());
        assert_eq!(
            show(client.on(Event::CancelChecked { cancelled: false })),
            [
                "report Cancellable(false)".to_string(),
                format!(r#"confirm {{"t":"confirm","hash":"{hash}"}}"#),
            ]
        );
        assert!(show(client.on(Event::Confirmed)).is_empty());
        line(
            &mut client,
            r#"{"t":"result","status":"done","changed":["foo"],"pacnew":[],"hook_failures":[],"store_updated":false}"#,
        );
        let [end] = &show(client.on(Event::Exited(ExitKind::Code(0))))[..] else {
            panic!()
        };
        assert!(end.starts_with("finish Ok(Installed("), "{end}");
    }
}

#[test]
fn a_cancel_at_the_check_cancels_the_helper() {
    let mut client = at_outcome(false);
    line(&mut client, &outcome(false).to_string());
    assert_eq!(
        show(client.on(Event::CancelChecked { cancelled: true })),
        [CANCEL, "close"]
    );
    assert_eq!(
        show(client.on(Event::Exited(ExitKind::Code(8)))),
        ["finish Err(Cancelled)"]
    );
}

/// Every difference from what the person confirmed is refused before
/// `confirm`, in both directions of the install script.
#[test]
fn an_outcome_other_than_the_confirmed_is_refused() {
    type Change = fn(&mut Value);
    let changes: [(&str, Change); 13] = [
        ("id", |o| {
            o["id"] = json!("8d2e3f4a5b6c7d8e9fa0b1c2d3e4f5a6")
        }),
        ("verb", |o| o["verb"] = json!("install_aur")),
        ("files", |o| {
            o["files"] = json!(["foo-1.2-1-x86_64.pkg.tar.zst"])
        }),
        ("name", |o| o["plan"][0]["name"] = json!("bar")),
        ("version", |o| o["plan"][0]["version"] = json!("1.2-2")),
        ("script added", |o| {
            o["plan"][0]["summary"]["install_script"] = json!(SHA)
        }),
        ("built file", |o| {
            o["plan"][0]["file"] = json!("foo-1.2-1-x86_64.pkg.tar.zst")
        }),
        ("no built line", |o| {
            o["plan"].as_array_mut().unwrap().remove(0);
        }),
        ("two built lines", |o| {
            let built = o["plan"][0].clone();
            o["plan"].as_array_mut().unwrap().push(built);
        }),
        ("removal", |o| {
            o["removals"] = json!([{"name": "glibc", "version": "2.40-1"}])
        }),
        (
            "replacement",
            |o| {
                o["replacements"] =
                    json!([{"old": "foo-git", "new": {"repo": "core", "name": "foo"}}])
            },
        ),
        ("argv", |o| {
            o["commit_argv"][0]
                .as_array_mut()
                .unwrap()
                .insert(2, json!("--overwrite"))
        }),
        ("two commands", |o| {
            let argv = o["commit_argv"][0].clone();
            o["commit_argv"].as_array_mut().unwrap().push(argv);
        }),
    ];
    for (what, change) in changes {
        let mut changed = outcome(false);
        change(&mut changed);
        let mut client = at_outcome(false);
        assert_eq!(
            line(&mut client, &changed.to_string()),
            [CANCEL, "close"],
            "{what}"
        );
    }
    // An `.INSTALL` confirmed that the copy lacks.
    let mut client = at_outcome(true);
    assert_eq!(
        line(&mut client, &outcome(false).to_string()),
        [CANCEL, "close"]
    );
}

/// A package from the repositories in root's plan was never shown to the
/// person: refused before `confirm`, in words of its own, wherever the
/// line is and whether or not the package has an `.INSTALL`.
#[test]
fn a_repository_package_in_root_s_plan_is_refused_before_confirm() {
    let repo = json!({"source": "repo", "repo": "core", "name": "zlib",
                      "version": "1:1.3.1-2", "action": "install", "third_party": null});
    for has_install in [false, true] {
        for at in [0, 1] {
            let mut added = outcome(has_install);
            added["plan"]
                .as_array_mut()
                .unwrap()
                .insert(at, repo.clone());
            let mut body = added.clone();
            body.as_object_mut().unwrap().remove("t");
            let parsed: AurOutcome = serde_json::from_value(body).unwrap();
            assert!(!local_outcome_matches(
                &parsed,
                &install(has_install).expect()
            ));
            let mut client = at_outcome(has_install);
            assert_eq!(line(&mut client, &added.to_string()), [CANCEL, "close"]);
            assert!(!client.asking());
            let [end] = &show(client.on(Event::Exited(ExitKind::Code(8))))[..] else {
                panic!()
            };
            assert_eq!(
                end,
                &format!("finish Err(Refused({LOCAL_UNSHOWN_PACKAGES:?}))"),
                "{at}"
            );
        }
    }
}

#[test]
fn a_package_stopped_before_its_last_byte_closes_stdin_and_ends_so() {
    let mut client = at_outcome(false);
    assert_eq!(
        show(client.on(Event::PackageStopped(StoreError::Cancelled))),
        ["close"]
    );
    // Root's refusal of the short package changes nothing of the end.
    line(
        &mut client,
        r#"{"t":"refused","code":"changed","detail":{"reason":"package_short"}}"#,
    );
    assert_eq!(
        show(client.on(Event::Exited(ExitKind::Code(4)))),
        ["finish Err(Cancelled)"]
    );
}

#[test]
fn a_write_that_fails_while_the_package_goes_waits_for_root_s_word() {
    let mut client = at_outcome(false);
    assert_eq!(show(client.on(Event::WriteFailed)), ["close"]);
    let refused = r#"{"t":"refused","code":"changed","detail":{"reason":"package_checksum"}}"#;
    assert_eq!(line(&mut client, refused).len(), 1);
    let [end] = &show(
        client.on(Event::Exited(ExitKind::Code(i32::from(
            crate::helper::exit::Exit::for_aur_refusal(
                crate::helper::aur::protocol::AurRefusalCode::Changed,
            )
            .code(),
        )))),
    )[..] else {
        panic!()
    };
    assert!(end.starts_with("finish Err("), "{end}");
    assert!(!end.contains("Protocol"), "{end}");
}

#[test]
fn the_shown_command_is_root_s_u_of_its_copy() {
    assert_eq!(
        install(false).shown_command_line(),
        format!("/usr/bin/pacman --noprogressbar -U -- /var/cache/hyprnux-store/built/{ID}/package.pkg.tar.zst")
    );
    assert_eq!(
        install(false).expect(),
        LocalExpect {
            id: id(),
            name: "foo".parse().unwrap(),
            version: "1.2-1".parse().unwrap(),
            has_install: false,
            commit_argv: argv_strings(&shown_command(&id())),
        }
    );
}

#[test]
fn the_request_carries_the_header_on_one_line() {
    let line = install(true).request().unwrap();
    assert_eq!(line.iter().filter(|&&byte| byte == b'\n').count(), 1);
    let value: Value = serde_json::from_slice(&line).unwrap();
    assert_eq!(
        value,
        json!({
            "t": "request",
            "verb": "install_local",
            "scope": "system",
            "local": {"id": ID, "name": "foo", "version": "1.2-1", "sha256": SHA,
                      "size": 4, "has_install": true},
            "assumed": {"sources.pacman.enabled": true, "sources.aur.enabled": true},
        })
    );
}

#[test]
fn an_empty_or_oversized_package_is_refused_before_anything_starts() {
    for size in [0, LOCAL_PACKAGE_MAX_BYTES + 1] {
        let made = LocalInstall::new(
            "foo".parse().unwrap(),
            "1.2-1".parse().unwrap(),
            SHA.parse().unwrap(),
            size,
            false,
        );
        assert!(matches!(made, Err(StoreError::Refused(_))), "{size}");
    }
    let made = LocalInstall::new(
        "foo".parse().unwrap(),
        "1.2-1".parse().unwrap(),
        SHA.parse().unwrap(),
        4,
        false,
    )
    .unwrap();
    assert!(crate::helper::run_dir::is_run_name(
        made.id().as_str().as_bytes()
    ));
}

/// A file that is not the one confirmed is refused before any launch: the
/// elevation here refuses every launch, so reaching it says so.
#[test]
fn a_file_that_is_not_the_confirmed_one_is_refused_before_any_launch() {
    let scratch = Scratch::new("local-install-file");
    let runner = AurRunner::new(Elevation::Refuse);
    let context = JobContext::detached();
    let path = scratch.path().join("pkg");
    std::fs::write(&path, b"12345").unwrap();
    let not_its_size = runner.install_local(&install(false), File::open(&path).unwrap(), &context);
    assert!(
        matches!(&not_its_size, Err(StoreError::Refused(why)) if why.contains("not the file confirmed")),
        "{not_its_size:?}"
    );
    let dir = runner.install_local(
        &install(false),
        File::open(scratch.path()).unwrap(),
        &context,
    );
    assert!(
        matches!(&dir, Err(StoreError::Refused(why)) if why.contains("not the file confirmed")),
        "{dir:?}"
    );
    std::fs::write(&path, b"1234").unwrap();
    let launched = runner.install_local(&install(false), File::open(&path).unwrap(), &context);
    assert!(
        matches!(&launched, Err(StoreError::Refused(why)) if !why.contains("not the file confirmed")),
        "{launched:?}"
    );
}
