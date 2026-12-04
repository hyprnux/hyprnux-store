//! The notification's rules on their own: when it is due, which id it
//! replaces, its texts, and one call to a fake server on a private bus.

use super::*;
use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
use crate::bus::test_bus::{FakeNotifications, TestBus};
use crate::ident::SourceId;
use crate::sources::updates::file::{CheckState, Found};
use crate::sources::updates::ready::NoLaunchers;

fn file(entries: &[(&str, &str)], seen_at: u64, notified_at: Option<u64>) -> UpdatesFile {
    let updates = entries
        .iter()
        .map(|(name, to)| AvailableUpdate {
            name: name.parse().unwrap(),
            source: SourceId::Pacman,
            from: "1-1".into(),
            to: (*to).into(),
            kind: PackageKind::Unknown,
            origin: Origin::Repo("core".parse().unwrap()),
        })
        .collect();
    let found = Found {
        state: CheckState::Ok,
        cause: None,
        copy_as_of: None,
        repos: Vec::new(),
        updates: Some(updates),
    };
    let mut file = UpdatesFile::next(None, found, seen_at, &NoLaunchers);
    file.notified_at = notified_at;
    file
}

fn en() -> I18n {
    I18n::builtin_for("en")
}

#[test]
fn due_only_for_an_update_seen_after_the_last_notification() {
    // Never told: any list is due, an empty one never.
    let now = 1000;
    assert!(is_due(&file(&[("zqxtool", "2-1")], 100, None), now));
    assert!(!is_due(&file(&[], 100, None), now));
    // Told at or after it was seen: nothing new.
    assert!(!is_due(&file(&[("zqxtool", "2-1")], 100, Some(100)), now));
    assert!(!is_due(&file(&[("zqxtool", "2-1")], 100, Some(200)), now));
    // Seen after the last one.
    assert!(is_due(&file(&[("zqxtool", "2-1")], 201, Some(200)), now));
    // A list that only shrank: told before, nothing new.
    assert!(!is_due(&file(&[], 300, Some(200)), now));
    // Told "later than now" (a clock that was ahead): as never told.
    assert!(is_due(&file(&[("zqxtool", "2-1")], 100, Some(5000)), now));
    assert!(!is_due(&file(&[], 100, Some(5000)), now));
}

#[test]
fn an_id_is_replaced_only_on_the_server_that_gave_it() {
    let previous = Previous {
        id: 9,
        server: "abc/:1.4",
    };
    assert_eq!(replaces_id(Some(previous), "abc/:1.4"), 9);
    assert_eq!(replaces_id(Some(previous), "abc/:1.5"), 0);
    // Another bus with the same unique name.
    assert_eq!(replaces_id(Some(previous), "abd/:1.4"), 0);
    assert_eq!(replaces_id(None, "abc/:1.4"), 0);

    let mut told = file(&[("zqxtool", "2-1")], 100, Some(100));
    assert_eq!(Previous::of(&told), None);
    told.notification_id = Some(9);
    assert_eq!(Previous::of(&told), None);
    told.notification_server = Some("abc/:1.4".into());
    assert_eq!(Previous::of(&told), Some(previous));
}

#[test]
fn the_texts_are_a_count_and_a_fixed_body_escaped() {
    let one = Content::new(&en(), 1);
    assert_eq!(one.app_name, "Store");
    assert_eq!(one.summary, "An update is ready");
    assert_eq!(one.body, "Open the Store to install it.");
    assert_eq!(one.open, "Open");
    assert_eq!(Content::new(&I18n::builtin_for("fr"), 2).open, "Ouvrir");
    let many = Content::new(&en(), 4096);
    assert_eq!(many.summary, "4,096 updates are ready");
    assert_eq!(escape_markup("a<b>&c"), "a&lt;b&gt;&amp;c");
    assert_eq!(escape_markup("l’app"), "l’app");
}

#[test]
fn the_refusing_seam_sends_nothing() {
    let content = Content::new(&en(), 1);
    assert_eq!(send(&Bus::Refuse, &content, None, true).0, Outcome::Refuse);
}

#[test]
fn one_call_reaches_the_owner_of_the_name_and_its_identity_is_kept() {
    let bus = TestBus::start("notify-send-bus");
    let content = Content {
        app_name: "Store".into(),
        summary: "An update is ready".into(),
        body: escape_markup("<i>&</i>"),
        open: "Open".into(),
    };
    // No owner yet: no server, nothing started.
    assert_eq!(send(&bus.bus(), &content, None, true).0, Outcome::NoServer);

    let server = FakeNotifications::serve(&bus, 40);
    let (Outcome::Sent(sent), Some(_)) = send(&bus.bus(), &content, None, true) else {
        panic!("a server owns the name");
    };
    assert_eq!(sent.id, 40);
    let identity = sent.server.clone().unwrap();
    assert!(server_text(&identity));
    assert!(
        identity.ends_with(&format!("/{}", server.unique_name())),
        "{identity}"
    );
    let calls = server.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].body, "&lt;i&gt;&amp;&lt;/i&gt;");
    assert_eq!(calls[0].replaces_id, 0);

    // The same server: in place.
    let previous = Previous {
        id: sent.id,
        server: &identity,
    };
    let (Outcome::Sent(again), _) = send(&bus.bus(), &content, Some(previous), true) else {
        panic!("the server is still there");
    };
    assert_eq!(again.id, 40);
    assert_eq!(server.calls()[1].replaces_id, 40);
}

#[test]
fn the_action_and_its_subscription_come_only_with_await_open() {
    let bus = TestBus::start("notify-await-bus");
    let server = FakeNotifications::serve(&bus, 50);
    let content = Content::new(&en(), 1);
    // Not waited for: no subscription (so no wait comes back) and no
    // action, a button nobody would follow.
    let (Outcome::Sent(_), watch) = send(&bus.bus(), &content, None, false) else {
        panic!("a server owns the name");
    };
    assert!(watch.is_none());
    assert!(server.calls()[0].actions.is_empty());
    // Waited for: subscribed before the call, and « Open » offered.
    let (Outcome::Sent(_), watch) = send(&bus.bus(), &content, None, true) else {
        panic!("a server owns the name");
    };
    assert!(watch.is_some());
    assert_eq!(
        server.calls()[1].actions,
        ["default", "Open", "open", "Open"]
    );
}
