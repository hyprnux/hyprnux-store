//! The wait for the notification's « Open », on a private `dbus-daemon`
//! reached by its explicit address only (never the session's): a fake
//! notification server and the store's own `org.freedesktop.Application`
//! object ([`application::start`]) on it. Without the daemon a test says
//! why and stops; it never falls back to another bus.

use std::path::Path;
use std::time::Instant;

use super::*;
use crate::bus::application::{Served, Startup};
use crate::bus::test_bus::{emit_from, FakeNotifications, TestBus};
use crate::bus::Bus;
use crate::link::{Incoming, OpenRequest};
use crate::process::Program;
use crate::sources::updates::notify::{self, Content, Outcome};

/// Long enough for a signal already sent to be read; the tests that end
/// on it never sleep longer.
const SHORT: Duration = Duration::from_millis(300);
/// For the tests that end on an answer: never reached.
const LONG: Duration = Duration::from_secs(20);

fn private_bus(label: &str) -> Option<TestBus> {
    let daemon = Program::TestDbusDaemon.path();
    if !Path::new(daemon).exists() {
        eprintln!("skipped: {daemon} is missing, and these tests never use another bus");
        return None;
    }
    Some(TestBus::start(label))
}

fn content() -> Content {
    Content {
        app_name: "Store".into(),
        summary: "An update is ready".into(),
        body: "Open the Store to install it.".into(),
        open: "Open".into(),
    }
}

/// The notification posted on `bus` by `server`: its id and the wait.
fn posted(bus: &TestBus) -> (u32, Watch) {
    let (outcome, watch) = notify::send(&bus.bus(), &content(), None, true);
    let Outcome::Sent(sent) = outcome else {
        panic!("the fake server takes it: {outcome:?}");
    };
    (sent.id, watch.expect("posted with its action"))
}

/// The store on `bus`, as a running window serves it.
fn store(bus: &TestBus) -> Served {
    match application::start(&bus.bus(), None, None) {
        Startup::Window(Some(served)) => served,
        _ => panic!("the store owns its name"),
    }
}

fn received(store: &mut Served) -> Vec<Incoming> {
    std::iter::from_fn(|| store.requests.try_recv().ok()).collect()
}

fn updates(token: Option<&str>) -> Incoming {
    Incoming {
        request: Some(OpenRequest::Updates),
        token: token.map(|token| ActivationToken::parse(token).expect("valid")),
    }
}

#[test]
fn open_and_default_ask_the_store_for_the_updates_once() {
    for key in [ACTION_OPEN, ACTION_DEFAULT] {
        let Some(bus) = private_bus("action-open") else {
            return;
        };
        let server = FakeNotifications::serve(&bus, 21);
        let mut store = store(&bus);
        let (id, watch) = posted(&bus);
        assert_eq!(
            server.calls()[0].actions,
            ["default", "Open", "open", "Open"]
        );
        server.emit("ActionInvoked", &(id, key));
        assert_eq!(wait(watch, LONG), Ending::Opened { reached: true }, "{key}");
        assert_eq!(received(&mut store), vec![updates(None)], "{key}");
        assert!(server.closed().is_empty());
    }
}

#[test]
fn an_answer_for_another_id_or_action_is_ignored() {
    let Some(bus) = private_bus("action-other-id") else {
        return;
    };
    let server = FakeNotifications::serve(&bus, 30);
    let mut store = store(&bus);
    let (id, watch) = posted(&bus);
    server.emit("ActionInvoked", &(id + 1, ACTION_OPEN));
    server.emit("ActionInvoked", &(id, "install"));
    server.emit("NotificationClosed", &(id + 1, 2u32));
    assert_eq!(wait(watch, SHORT), Ending::TimedOut);
    assert!(received(&mut store).is_empty());
    assert_eq!(server.closed(), [id]);
}

#[test]
fn an_answer_from_another_sender_is_ignored() {
    let Some(bus) = private_bus("action-other-sender") else {
        return;
    };
    let server = FakeNotifications::serve(&bus, 40);
    let mut store = store(&bus);
    let (id, watch) = posted(&bus);
    // Any client may send a signal with the server's path and our id.
    let Bus::Address(address) = bus.bus() else {
        unreachable!("a test bus has an address")
    };
    let other = futures_lite::future::block_on(async {
        zbus::connection::Builder::address(address.as_str())?
            .build()
            .await
    })
    .expect("another client connects");
    emit_from(&other, "ActivationToken", &(id, "forged"));
    emit_from(&other, "ActionInvoked", &(id, ACTION_OPEN));
    emit_from(&other, "NotificationClosed", &(id, 2u32));
    assert_eq!(wait(watch, SHORT), Ending::TimedOut);
    assert!(received(&mut store).is_empty());
    assert_eq!(server.closed(), [id]);
}

#[test]
fn a_closed_notification_ends_the_wait_with_no_call() {
    let Some(bus) = private_bus("action-closed") else {
        return;
    };
    let server = FakeNotifications::serve(&bus, 50);
    let mut store = store(&bus);
    let (id, watch) = posted(&bus);
    server.emit("NotificationClosed", &(id, 2u32));
    // The answer after it is never read.
    server.emit("ActionInvoked", &(id, ACTION_OPEN));
    assert_eq!(wait(watch, LONG), Ending::Closed);
    assert!(received(&mut store).is_empty());
    assert!(server.closed().is_empty(), "the server closed it already");
}

#[test]
fn no_answer_ends_the_wait_at_its_bound_and_closes_the_notification() {
    let Some(bus) = private_bus("action-timeout") else {
        return;
    };
    let server = FakeNotifications::serve(&bus, 60);
    let mut store = store(&bus);
    let (id, watch) = posted(&bus);
    let start = Instant::now();
    assert_eq!(wait(watch, SHORT), Ending::TimedOut);
    let took = start.elapsed();
    assert!(took >= SHORT && took < Duration::from_secs(5), "{took:?}");
    assert!(received(&mut store).is_empty());
    assert_eq!(server.closed(), [id]);
}

#[test]
fn no_store_on_the_bus_is_one_failed_call_and_an_end() {
    let Some(bus) = private_bus("action-no-store") else {
        return;
    };
    // The test bus has no service folder: nothing can be started.
    let server = FakeNotifications::serve(&bus, 70);
    let (id, watch) = posted(&bus);
    server.emit("ActionInvoked", &(id, ACTION_OPEN));
    let start = Instant::now();
    assert_eq!(wait(watch, LONG), Ending::Opened { reached: false });
    assert!(start.elapsed() < Duration::from_secs(5), "never retried");
}

#[test]
fn only_a_valid_activation_token_for_our_id_is_passed_on() {
    for (token, given) in [
        ("tok-9_A:1", Some("tok-9_A:1")),
        ("bad token", None),
        ("", None),
    ] {
        let Some(bus) = private_bus("action-token") else {
            return;
        };
        let server = FakeNotifications::serve(&bus, 80);
        let mut store = store(&bus);
        let (id, watch) = posted(&bus);
        server.emit("ActivationToken", &(id + 1, "other-id"));
        server.emit("ActivationToken", &(id, token));
        server.emit("ActionInvoked", &(id, ACTION_OPEN));
        assert_eq!(wait(watch, LONG), Ending::Opened { reached: true });
        assert_eq!(received(&mut store), vec![updates(given)], "{token:?}");
    }
}

fn signal<B>(sender: &str, path: &str, member: &str, body: &B) -> Message
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    Message::signal(path, SERVICE, member)
        .unwrap()
        .sender(sender)
        .unwrap()
        .build(body)
        .unwrap()
}

#[test]
fn a_signal_counts_only_from_the_server_for_our_id() {
    let server = ":1.7";
    let read = |message: &Message| read_signal(message, server, 4);
    assert_eq!(
        read(&signal(server, PATH, "ActionInvoked", &(4u32, "open"))),
        Signal::Open
    );
    assert_eq!(
        read(&signal(server, PATH, "ActionInvoked", &(4u32, "default"))),
        Signal::Open
    );
    assert_eq!(
        read(&signal(server, PATH, "NotificationClosed", &(4u32, 1u32))),
        Signal::Closed
    );
    assert_eq!(
        read(&signal(server, PATH, "ActivationToken", &(4u32, "t"))),
        Signal::Token(ActivationToken::parse("t").unwrap())
    );
    for message in [
        // Another sender, path or id.
        signal(":1.8", PATH, "ActionInvoked", &(4u32, "open")),
        signal(":1.8", PATH, "NotificationClosed", &(4u32, 1u32)),
        signal(server, "/org/evil", "ActionInvoked", &(4u32, "open")),
        signal(server, PATH, "ActionInvoked", &(5u32, "open")),
        signal(server, PATH, "NotificationClosed", &(5u32, 1u32)),
        // Another action, shape or member.
        signal(server, PATH, "ActionInvoked", &(4u32, "install")),
        signal(server, PATH, "ActionInvoked", &(4u32, 1u32)),
        signal(server, PATH, "ActivationToken", &(4u32, "a b")),
        signal(server, PATH, "NotificationReplied", &(4u32, "open")),
    ] {
        assert_eq!(read(&message), Signal::Other, "{message:?}");
    }
}

#[test]
fn the_wait_is_a_working_day_and_the_queue_is_bounded() {
    assert_eq!(ACTION_WAIT_MAX, Duration::from_secs(8 * 3600));
    assert_eq!(QUEUE, 64);
    assert_eq!(actions("Ouvrir"), ["default", "Ouvrir", "open", "Ouvrir"]);
}
