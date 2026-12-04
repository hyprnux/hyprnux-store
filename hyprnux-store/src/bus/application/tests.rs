//! Every bus test runs on a private `dbus-daemon` ([`TestBus`]) reached by
//! its explicit address, never the session's. Without the daemon the test
//! says why and stops: it never falls back to another bus.

use std::collections::HashMap;
use std::path::Path;

use zbus::zvariant::{OwnedValue, Value};

use super::*;
use crate::bus::test_bus::TestBus;
use crate::process::Program;

/// A private bus, or `None` (with the reason printed) when this machine has
/// no `dbus-daemon`.
fn private_bus(label: &str) -> Option<TestBus> {
    let daemon = Program::TestDbusDaemon.path();
    if !Path::new(daemon).exists() {
        eprintln!("skipped: {daemon} is missing, and these tests never use another bus");
        return None;
    }
    Some(TestBus::start(label))
}

fn first(bus: &TestBus) -> Served {
    match start(&bus.bus(), None, None) {
        Startup::Window(Some(served)) => served,
        Startup::Window(None) => panic!("the first launch did not get the name"),
        Startup::Forwarded => panic!("the first launch forwarded"),
    }
}

/// How long a test call waits for the store's reply: past it the call fails
/// with zbus's timeout and the test says so, never a run that hangs.
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// A plain client on the private bus, for calls `forward` never makes.
fn client(bus: &TestBus) -> zbus::Connection {
    let Bus::Address(address) = bus.bus() else {
        unreachable!("a test bus has an address")
    };
    futures_lite::future::block_on(async {
        zbus::connection::Builder::address(address.as_str())?
            .method_timeout(CALL_TIMEOUT)
            .build()
            .await
    })
    .expect("a client connects to the test bus")
}

fn call<B>(connection: &zbus::Connection, method: &str, body: &B)
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    futures_lite::future::block_on(connection.call_method(
        Some(NAME),
        PATH,
        Some(INTERFACE),
        method,
        body,
    ))
    .expect("the store answers");
}

fn no_data() -> HashMap<&'static str, Value<'static>> {
    HashMap::new()
}

/// Everything the window has received so far.
fn received(served: &mut Served) -> Vec<Incoming> {
    std::iter::from_fn(|| served.requests.try_recv().ok()).collect()
}

fn app(id: &str) -> OpenRequest {
    OpenRequest::App(id.parse().expect("a valid id"))
}

#[test]
fn the_first_launch_owns_the_name_and_a_second_forwards_its_link() {
    let Some(bus) = private_bus("app-bus-forward") else {
        return;
    };
    let mut served = first(&bus);
    assert!(received(&mut served).is_empty());

    let token = ActivationToken::parse("token-1").expect("token");
    let second = start(&bus.bus(), Some(&app("org.gimp.GIMP")), Some(&token));
    assert!(
        matches!(second, Startup::Forwarded),
        "the second launch exits"
    );
    assert_eq!(
        received(&mut served),
        vec![Incoming {
            request: Some(app("org.gimp.GIMP")),
            token: Some(token),
        }]
    );

    // No request: the window only (Activate).
    assert!(matches!(start(&bus.bus(), None, None), Startup::Forwarded));
    assert_eq!(
        received(&mut served),
        vec![Incoming {
            request: None,
            token: None,
        }]
    );
}

#[test]
fn a_second_launch_with_a_search_opens_it_in_the_first() {
    let Some(bus) = private_bus("app-bus-search") else {
        return;
    };
    let mut served = first(&bus);
    let search = link::search("foo").expect("search");
    assert!(matches!(
        start(&bus.bus(), Some(&search), None),
        Startup::Forwarded
    ));
    assert_eq!(
        received(&mut served),
        vec![Incoming {
            request: Some(OpenRequest::Search("foo".into())),
            token: None,
        }]
    );

    // The same, called by hand as any client would.
    let client = client(&bus);
    let parameter = vec![Value::from("foo")];
    call(&client, "ActivateAction", &("search", parameter, no_data()));
    assert_eq!(
        received(&mut served)
            .into_iter()
            .map(|incoming| incoming.request)
            .collect::<Vec<_>>(),
        vec![Some(OpenRequest::Search("foo".into()))]
    );
}

#[test]
fn reserved_and_unknown_actions_open_nothing() {
    let Some(bus) = private_bus("app-bus-actions") else {
        return;
    };
    let mut served = first(&bus);
    let client = client(&bus);
    for name in ["toolbox", "install", "remove", "launch", "quit", ""] {
        let parameter = vec![Value::from("org.gimp.GIMP")];
        call(&client, "ActivateAction", &(name, parameter, no_data()));
        call(
            &client,
            "ActivateAction",
            &(name, Vec::<Value>::new(), no_data()),
        );
    }
    // `updates` and `sources` take no parameter.
    for name in ["updates", "sources"] {
        let parameter = vec![Value::from("org.gimp.GIMP")];
        call(&client, "ActivateAction", &(name, parameter, no_data()));
    }
    // `search` with no text, two texts, or a number.
    call(
        &client,
        "ActivateAction",
        &("search", Vec::<Value>::new(), no_data()),
    );
    let two = vec![Value::from("a"), Value::from("b")];
    call(&client, "ActivateAction", &("search", two, no_data()));
    call(
        &client,
        "ActivateAction",
        &("search", vec![Value::from(7u32)], no_data()),
    );
    assert!(received(&mut served).is_empty());
}

#[test]
fn an_open_call_opens_its_last_valid_link_only() {
    let Some(bus) = private_bus("app-bus-open") else {
        return;
    };
    let mut served = first(&bus);
    let client = client(&bus);
    let uris = vec![
        "hyprnux-store://app/org.first.App".to_string(),
        "hyprnux-store://app/org.second.App".to_string(),
        "hyprnux-store://app/bad?install=1".to_string(),
    ];
    call(&client, "Open", &(uris, no_data()));
    assert_eq!(
        received(&mut served)
            .into_iter()
            .map(|incoming| incoming.request)
            .collect::<Vec<_>>(),
        vec![Some(app("org.second.App"))],
        "one page per call: the last link that parses"
    );
}

#[test]
fn hostile_links_over_the_bus_open_nothing() {
    let Some(bus) = private_bus("app-bus-hostile") else {
        return;
    };
    let mut served = first(&bus);
    let client = client(&bus);
    let hostile = [
        "hyprnux-store://install/org.gimp.GIMP",
        "hyprnux-store://app/org.gimp.GIMP?action=install",
        "hyprnux-store://app/org.gimp.GIMP#install",
        "hyprnux-store://app/%2e%2e",
        "hyprnux-store://app/../../etc/passwd",
        "file://evil.example/app.flatpakref",
        "file:///home/me/%2e%2e/app.flatpakref",
        "file:///home/app%00.flatpakref",
        "file:///etc/passwd",
        "https://dl.flathub.org/repo/appstream/org.gimp.GIMP.flatpakref",
        "javascript:alert(1)",
        "",
    ];
    let long = format!("hyprnux-store://app/org.{}", "a".repeat(link::INPUT_MAX));
    let uris: Vec<String> = hostile
        .iter()
        .map(|uri| uri.to_string())
        .chain([long])
        .collect();
    call(&client, "Open", &(uris.clone(), no_data()));
    // One at a time too.
    for uri in uris {
        call(&client, "Open", &(vec![uri], no_data()));
    }
    // Too many links in one call: none is read, valid or not.
    let many = vec!["hyprnux-store://app/org.gimp.GIMP".to_string(); URIS_MAX + 1];
    call(&client, "Open", &(many, no_data()));
    call(&client, "Open", &(Vec::<String>::new(), no_data()));
    assert!(received(&mut served).is_empty());
}

#[test]
fn only_a_valid_activation_token_is_kept() {
    let Some(bus) = private_bus("app-bus-token") else {
        return;
    };
    let mut served = first(&bus);
    let client = client(&bus);
    let mut data = no_data();
    data.insert("activation-token", Value::from("abc 123"));
    data.insert("desktop-startup-id", Value::from("other"));
    call(&client, "Activate", &(data,));
    let mut data = no_data();
    data.insert("activation-token", Value::from(7u32));
    call(&client, "Activate", &(data,));
    let mut data = no_data();
    data.insert("activation-token", Value::from("good-token"));
    call(&client, "Activate", &(data,));
    let tokens: Vec<_> = received(&mut served)
        .into_iter()
        .map(|incoming| incoming.token.map(|token| token.as_str().to_string()))
        .collect();
    assert_eq!(tokens, vec![None, None, Some("good-token".to_string())]);
}

#[test]
fn requests_past_the_queue_are_dropped() {
    let Some(bus) = private_bus("app-bus-queue") else {
        return;
    };
    let mut served = first(&bus);
    let client = client(&bus);
    for _ in 0..QUEUE + 10 {
        call(&client, "Activate", &(no_data(),));
    }
    // The bound, plus the one slot the channel gives its single sender.
    assert_eq!(received(&mut served).len(), QUEUE + 1);
    // Room again once the window has read them.
    call(&client, "Activate", &(no_data(),));
    assert_eq!(received(&mut served).len(), 1);
}

#[test]
fn no_bus_opens_the_window_here() {
    assert!(matches!(
        start(&Bus::Refuse, None, None),
        Startup::Window(None)
    ));
    let nowhere = Bus::Address("unix:abstract=hyprnux-store-test-bus-nowhere-0".into());
    assert!(matches!(
        start(&nowhere, Some(&app("org.gimp.GIMP")), None),
        Startup::Window(None)
    ));
}

#[test]
fn a_name_owner_that_does_not_answer_opens_the_window_here() {
    let Some(bus) = private_bus("app-bus-squatter") else {
        return;
    };
    // Something else holds the name and serves no store object.
    let squatter = client(&bus);
    futures_lite::future::block_on(squatter.request_name(NAME)).expect("the name");
    assert!(matches!(
        start(&bus.bus(), Some(&app("org.gimp.GIMP")), None),
        Startup::Window(None)
    ));
}

#[test]
fn the_pure_readers_take_one_shape_only() {
    let text = |value: Value<'static>| OwnedValue::try_from(value).expect("owned");
    assert_eq!(
        acted("search", &[text(Value::from("foo"))]),
        Some(OpenRequest::Search("foo".into()))
    );
    assert_eq!(acted("search", &[text(Value::from(1u8))]), None);
    assert_eq!(acted("updates", &[]), Some(OpenRequest::Updates));
    assert_eq!(acted("updates", &[text(Value::from("x"))]), None);
    assert_eq!(acted("sources", &[]), Some(OpenRequest::Sources));
    assert_eq!(acted("sources", &[text(Value::from("x"))]), None);
    assert_eq!(acted("toolbox", &[]), None);
    assert_eq!(
        opened(&["appstream:org.a.b".into(), "nope".into()]),
        Some(app("org.a.b"))
    );
    let mut data = HashMap::new();
    data.insert("activation-token".to_string(), text(Value::from("t")));
    assert_eq!(
        token_of(&data).map(|token| token.as_str().to_string()),
        Some("t".into())
    );
    data.insert(
        "activation-token".to_string(),
        text(Value::from("a".repeat(link::TOKEN_MAX + 1))),
    );
    assert_eq!(token_of(&data), None);
}

/// The keys of a key file's one group, in order.
fn entries(text: &str) -> Vec<(&str, &str)> {
    text.lines()
        .filter(|line| !line.is_empty() && !line.starts_with(['#', '[']))
        .map(|line| line.split_once('=').expect("key=value"))
        .collect()
}

#[test]
fn the_bus_service_starts_the_store_binary_and_nothing_else() {
    let service = include_str!("../../../data/org.hyprnux.Store.service");
    assert!(service.starts_with("[D-BUS Service]\n"));
    assert_eq!(
        entries(service),
        [("Name", NAME), ("Exec", "/usr/bin/hyprnux-store")],
        "no environment, no shell, no argument"
    );
}

#[test]
fn the_launcher_entry_names_the_bus_and_the_links() {
    let desktop = include_str!("../../../data/org.hyprnux.Store.desktop");
    let entries = entries(desktop);
    let value = |key: &str| {
        let found: Vec<_> = entries.iter().filter(|(k, _)| *k == key).collect();
        assert_eq!(found.len(), 1, "{key} once");
        found[0].1
    };
    assert_eq!(value("Exec"), "/usr/bin/hyprnux-store %U");
    assert_eq!(value("DBusActivatable"), "true");
    let mime: Vec<_> = value("MimeType").split_terminator(';').collect();
    assert_eq!(
        mime,
        [
            "x-scheme-handler/hyprnux-store",
            "x-scheme-handler/appstream",
            "application/vnd.flatpak.ref"
        ]
    );
    // The Wayland app id stays the window's own.
    assert_eq!(value("StartupWMClass"), crate::app::APP_ID);
}

#[test]
fn the_updates_action_asks_for_the_updates() {
    let Some(bus) = private_bus("app-bus-updates") else {
        return;
    };
    let mut served = first(&bus);
    let client = client(&bus);
    let token = ActivationToken::parse("tok-1").expect("token");
    futures_lite::future::block_on(activate_updates(&client, Some(&token)))
        .expect("the store answers");
    assert_eq!(
        received(&mut served),
        vec![Incoming {
            request: Some(OpenRequest::Updates),
            token: Some(token),
        }]
    );
    // A second launch asking for them forwards the same action.
    assert!(matches!(
        start(&bus.bus(), Some(&OpenRequest::Updates), None),
        Startup::Forwarded
    ));
    assert_eq!(
        received(&mut served)
            .into_iter()
            .map(|incoming| incoming.request)
            .collect::<Vec<_>>(),
        vec![Some(OpenRequest::Updates)]
    );
    // And one asking for the Sources screen, the `sources` action.
    assert!(matches!(
        start(&bus.bus(), Some(&OpenRequest::Sources), None),
        Startup::Forwarded
    ));
    assert_eq!(
        received(&mut served)
            .into_iter()
            .map(|incoming| incoming.request)
            .collect::<Vec<_>>(),
        vec![Some(OpenRequest::Sources)]
    );
}
