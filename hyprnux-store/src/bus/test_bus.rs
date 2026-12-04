//! A private session bus for tests, and a fake notification server on it.
//!
//! [`TestBus`] starts a `dbus-daemon` of its own through the execution
//! seam's test-only entry (`process::start_test_dbus_daemon`), with the
//! cleared environment of every call, on a configuration that names no
//! service folder (nothing can be activated on it) and listens on an
//! abstract socket of its own (no file left behind, no path too long). A
//! test reaches it through [`Bus::Address`] only, never through an address
//! inherited from the environment. The daemon is killed and reaped when the
//! bus is dropped.
//!
//! [`FakeNotifications`] owns `org.freedesktop.Notifications` there and
//! records each `Notify` call (the update notification's tests, `net`).

#![cfg_attr(not(feature = "net"), allow(dead_code))]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use zbus::zvariant::OwnedValue;

use super::Bus;
use crate::process::{start_test_dbus_daemon, TestDaemon};
use crate::test_support::Scratch;

/// The daemon's configuration: a session bus with no service folder, open
/// to its own user only (`EXTERNAL`, the daemon's default user rule).
const CONFIG: &str = r#"<busconfig>
  <type>session</type>
  <listen>unix:abstract=@NAME@</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A private bus daemon, alive until dropped.
pub struct TestBus {
    daemon: TestDaemon,
    _scratch: Scratch,
}

impl TestBus {
    pub fn start(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let name = format!(
            "hyprnux-store-test-bus-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let config = scratch.path().join("bus.conf");
        std::fs::write(&config, CONFIG.replace("@NAME@", &name)).unwrap();
        let daemon =
            start_test_dbus_daemon(&config, Duration::from_secs(10)).expect("the test bus starts");
        assert!(
            daemon
                .address()
                .starts_with("unix:abstract=hyprnux-store-test-bus-"),
            "{}",
            daemon.address()
        );
        Self {
            daemon,
            _scratch: scratch,
        }
    }

    pub fn bus(&self) -> Bus {
        Bus::Address(self.daemon.address().to_string())
    }

    pub fn pid(&self) -> u32 {
        self.daemon.pid()
    }
}

/// One `Notify` call, as the fake server received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyCall {
    pub app_name: String,
    pub replaces_id: u32,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<String>,
    /// The hints' names, sorted.
    pub hint_names: Vec<String>,
    pub desktop_entry: Option<String>,
    pub urgency: Option<u8>,
    pub expire_timeout: i32,
    /// The id the server answered.
    pub id: u32,
}

struct Server {
    calls: Arc<Mutex<Vec<NotifyCall>>>,
    closed: Arc<Mutex<Vec<u32>>>,
    next_id: Arc<AtomicU32>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    #[allow(clippy::too_many_arguments)] // the specification's signature
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let id = if replaces_id == 0 {
            self.next_id.fetch_add(1, Ordering::SeqCst)
        } else {
            replaces_id
        };
        let mut hint_names: Vec<String> = hints.keys().cloned().collect();
        hint_names.sort();
        let call = NotifyCall {
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            hint_names,
            desktop_entry: hints
                .get("desktop-entry")
                .and_then(|value| value.downcast_ref::<String>().ok()),
            urgency: hints
                .get("urgency")
                .and_then(|value| value.downcast_ref::<u8>().ok()),
            expire_timeout,
            id,
        };
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
        id
    }

    fn close_notification(&self, id: u32) {
        self.closed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(id);
    }
}

/// `org.freedesktop.Notifications` on a [`TestBus`], recording each
/// `Notify`. A second one takes the name over, as a restarted shell would.
pub struct FakeNotifications {
    conn: zbus::Connection,
    calls: Arc<Mutex<Vec<NotifyCall>>>,
    closed: Arc<Mutex<Vec<u32>>>,
}

impl FakeNotifications {
    /// Serves on `bus`, answering ids from `first_id` up.
    pub fn serve(bus: &TestBus, first_id: u32) -> Self {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let closed = Arc::new(Mutex::new(Vec::new()));
        let server = Server {
            calls: Arc::clone(&calls),
            closed: Arc::clone(&closed),
            next_id: Arc::new(AtomicU32::new(first_id)),
        };
        let Bus::Address(address) = bus.bus() else {
            unreachable!("a test bus has an address")
        };
        let conn = futures_lite::future::block_on(async {
            zbus::connection::Builder::address(address.as_str())?
                .serve_at("/org/freedesktop/Notifications", server)?
                .name("org.freedesktop.Notifications")?
                .allow_name_replacements(true)
                .replace_existing_names(true)
                .build()
                .await
        })
        .expect("the fake notification server starts");
        Self {
            conn,
            calls,
            closed,
        }
    }

    /// The ids `CloseNotification` was called with.
    pub fn closed(&self) -> Vec<u32> {
        self.closed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Sends the signal `member` with `body`, from the server.
    pub fn emit<B>(&self, member: &str, body: &B)
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        emit_from(&self.conn, member, body);
    }

    pub fn calls(&self) -> Vec<NotifyCall> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Its unique name on the bus.
    pub fn unique_name(&self) -> String {
        self.conn
            .unique_name()
            .expect("a bus connection has a unique name")
            .to_string()
    }
}

/// Sends the notifications' signal `member` with `body` from `conn`, on
/// the notifications' path and interface (to everyone subscribed).
pub fn emit_from<B>(conn: &zbus::Connection, member: &str, body: &B)
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    futures_lite::future::block_on(conn.emit_signal(
        None::<&str>,
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        member,
        body,
    ))
    .expect("the signal is sent");
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn the_test_bus_answers_and_its_daemon_is_reaped() {
        let bus = TestBus::start("test-bus");
        let pid = bus.pid();
        let conn = futures_lite::future::block_on(bus.bus().connect())
            .expect("an address connects")
            .expect("the bus answers");
        assert!(conn.unique_name().is_some());
        drop(conn);
        drop(bus);
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }
}
