//! NetworkManager's connectivity and metered state, followed on its own
//! thread: one match rule for `PropertiesChanged` on NetworkManager's
//! manager object, one for its name owner (a restart reads the state
//! again, an exit sets it unknown). The state is read once at start.
//! No timer and no polling: the thread waits on the bus. NetworkManager's
//! own connectivity check is its business.
//!
//! Each change updates the shared [`NetStatus`] and calls `on_change`
//! with the new [`NetSnapshot`] (the app turns it into a message). A
//! system without NetworkManager stays `Unknown`, so every request is
//! tried. The headless update check calls [`read_once`] instead.

use std::collections::HashMap;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use futures_channel::oneshot;
use futures_lite::{stream, StreamExt};
use zbus::fdo::{DBusProxy, NameOwnerChanged};
use zbus::message::Type as MessageType;
use zbus::zvariant::OwnedValue;
use zbus::{Connection, MatchRule, Message, MessageStream};

use super::Bus;
use crate::net::status::{Connectivity, Metered, NetSnapshot, NetStatus};

const SERVICE: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// Signals queued at most before the bus drops the oldest.
const QUEUE: usize = 64;
/// The bound of each call, as UPower's read in the same update check: a
/// NetworkManager that owns its name but never answers reads as unknown.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// NMConnectivityState.
pub fn connectivity_from_nm(value: u32) -> Connectivity {
    match value {
        1 => Connectivity::None,
        2 => Connectivity::Portal,
        3 => Connectivity::Limited,
        4 => Connectivity::Full,
        _ => Connectivity::Unknown,
    }
}

/// NMMetered, the guesses taken as the answer.
pub fn metered_from_nm(value: u32) -> Metered {
    match value {
        1 | 3 => Metered::Yes,
        2 | 4 => Metered::No,
        _ => Metered::Unknown,
    }
}

fn as_u32(value: &OwnedValue) -> Option<u32> {
    value.downcast_ref::<u32>().ok()
}

/// A `PropertiesChanged` of the manager object applied to `status`;
/// `true` when the state changed. Anything else is ignored.
pub(crate) fn apply_changed(status: &NetStatus, message: &Message) -> bool {
    let header = message.header();
    if header.member().map(|member| member.as_str()) != Some("PropertiesChanged")
        || header.path().map(|path| path.as_str()) != Some(PATH)
    {
        return false;
    }
    let Ok((interface, changed, _)) =
        message
            .body()
            .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
    else {
        return false;
    };
    if interface != SERVICE {
        return false;
    }
    let mut any = false;
    if let Some(value) = changed.get("Connectivity").and_then(as_u32) {
        any |= status.set_connectivity(connectivity_from_nm(value));
    }
    if let Some(value) = changed.get("Metered").and_then(as_u32) {
        any |= status.set_metered(metered_from_nm(value));
    }
    any
}

/// NetworkManager left the bus: nothing is known any more.
pub(crate) fn service_lost(status: &NetStatus) -> bool {
    let connectivity = status.set_connectivity(Connectivity::Unknown);
    let metered = status.set_metered(Metered::Unknown);
    connectivity || metered
}

fn owner_is_back(signal: &NameOwnerChanged) -> bool {
    signal.args().is_ok_and(|args| args.new_owner().is_some())
}

async fn property(conn: &Connection, name: &str) -> Option<u32> {
    let reply = conn
        .call_method(
            Some(SERVICE),
            PATH,
            Some(PROPERTIES),
            "Get",
            &(SERVICE, name),
        )
        .await
        .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    as_u32(&value)
}

/// Both properties read into `status` (unknown when NetworkManager does
/// not answer); `true` when the state changed.
async fn refresh(conn: &Connection, status: &NetStatus) -> bool {
    let connectivity = property(conn, "Connectivity")
        .await
        .map_or(Connectivity::Unknown, connectivity_from_nm);
    let metered = property(conn, "Metered")
        .await
        .map_or(Metered::Unknown, metered_from_nm);
    let first = status.set_connectivity(connectivity);
    let second = status.set_metered(metered);
    first || second
}

/// The follower's thread; dropping it stops the thread.
pub struct NmFollower {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for NmFollower {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

enum Input {
    Signal(zbus::Result<Message>),
    Owner(NameOwnerChanged),
    Stop,
}

/// Follows NetworkManager on `bus` into `status`, calling `on_change` with
/// each new state (the first reading included).
// Kept for its specified caller (architecture §5): the app's live offline state.
#[cfg_attr(not(test), allow(dead_code))]
pub fn follow(
    bus: Bus,
    status: Arc<NetStatus>,
    on_change: impl Fn(NetSnapshot) + Send + 'static,
) -> NmFollower {
    let (stop, stopped) = oneshot::channel();
    let thread = std::thread::Builder::new()
        .name("hyprnux-store-nm".into())
        .spawn(move || {
            futures_lite::future::block_on(async move {
                if let Err(error) = watch(&bus, &status, &on_change, stopped).await {
                    // zbus's text names bus objects, never a URL.
                    eprintln!("hyprnux-store: NetworkManager's state is not followed: {error}");
                    if service_lost(&status) {
                        on_change(status.snapshot());
                    }
                }
            });
        })
        .ok();
    NmFollower {
        stop: Some(stop),
        thread,
    }
}

async fn watch(
    bus: &Bus,
    status: &NetStatus,
    on_change: &(impl Fn(NetSnapshot) + Send),
    stopped: oneshot::Receiver<()>,
) -> zbus::Result<()> {
    // Bounds the calls (match rules, `Get`) only: waiting for a signal is
    // not a call, so a quiet NetworkManager is still followed.
    let Some(conn) = bus.connect_bounded(CALL_TIMEOUT).await else {
        return Ok(());
    };
    let conn = conn?;
    // Subscribe before the first reading, so no change falls in between.
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(SERVICE)?
        .path(PATH)?
        .interface(PROPERTIES)?
        .member("PropertiesChanged")?
        .build();
    let signals = MessageStream::for_match_rule(rule, &conn, Some(QUEUE)).await?;
    let dbus = DBusProxy::new(&conn).await?;
    let owners = dbus
        .receive_name_owner_changed_with_args(&[(0, SERVICE)])
        .await?;
    refresh(&conn, status).await;
    on_change(status.snapshot());

    let stop = stream::once_future(stopped).map(|_| Input::Stop);
    let mut inputs = stop
        .or(owners.map(Input::Owner))
        .or(signals.map(Input::Signal));
    while let Some(input) = inputs.next().await {
        let changed = match input {
            Input::Stop => break,
            Input::Signal(Ok(message)) => apply_changed(status, &message),
            Input::Signal(Err(_)) => false,
            Input::Owner(signal) if owner_is_back(&signal) => refresh(&conn, status).await,
            Input::Owner(_) => service_lost(status),
        };
        if changed {
            on_change(status.snapshot());
        }
    }
    Ok(())
}

/// One reading, no subscription (the headless update check). Unknown
/// when the bus or NetworkManager does not answer.
pub fn read_once(bus: &Bus) -> NetSnapshot {
    read_within(bus, CALL_TIMEOUT)
}

/// [`read_once`], each call bounded by `timeout`.
fn read_within(bus: &Bus, timeout: Duration) -> NetSnapshot {
    let status = NetStatus::new();
    futures_lite::future::block_on(async {
        if let Some(Ok(conn)) = bus.connect_bounded(timeout).await {
            refresh(&conn, &status).await;
        }
    });
    status.snapshot()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use zbus::zvariant::Value;

    use super::*;
    use crate::bus::test_bus::TestBus;

    fn changed(interface: &str, path: &str, props: &[(&str, u32)]) -> Message {
        let props: HashMap<&str, Value<'_>> = props
            .iter()
            .map(|(name, value)| (*name, Value::from(*value)))
            .collect();
        Message::signal(path, PROPERTIES, "PropertiesChanged")
            .unwrap()
            .build(&(interface, props, Vec::<String>::new()))
            .unwrap()
    }

    #[test]
    fn the_states_map_from_networkmanager() {
        assert_eq!(connectivity_from_nm(0), Connectivity::Unknown);
        assert_eq!(connectivity_from_nm(1), Connectivity::None);
        assert_eq!(connectivity_from_nm(2), Connectivity::Portal);
        assert_eq!(connectivity_from_nm(3), Connectivity::Limited);
        assert_eq!(connectivity_from_nm(4), Connectivity::Full);
        assert_eq!(connectivity_from_nm(99), Connectivity::Unknown);
        assert_eq!(metered_from_nm(0), Metered::Unknown);
        assert_eq!(metered_from_nm(1), Metered::Yes);
        assert_eq!(metered_from_nm(3), Metered::Yes);
        assert_eq!(metered_from_nm(2), Metered::No);
        assert_eq!(metered_from_nm(4), Metered::No);
    }

    #[test]
    fn a_properties_change_updates_the_status() {
        let status = NetStatus::new();
        assert!(apply_changed(
            &status,
            &changed(SERVICE, PATH, &[("Connectivity", 2), ("Metered", 3)])
        ));
        let snapshot = status.snapshot();
        assert_eq!(snapshot.connectivity, Connectivity::Portal);
        assert_eq!(snapshot.metered, Metered::Yes);
        // The same values again change nothing.
        assert!(!apply_changed(
            &status,
            &changed(SERVICE, PATH, &[("Connectivity", 2)])
        ));
        assert!(apply_changed(
            &status,
            &changed(SERVICE, PATH, &[("Connectivity", 4), ("State", 70)])
        ));
        assert_eq!(status.snapshot().connectivity, Connectivity::Full);
    }

    #[test]
    fn other_objects_and_interfaces_are_ignored() {
        let status = NetStatus::new();
        let device = "/org/freedesktop/NetworkManager/Devices/1";
        assert!(!apply_changed(
            &status,
            &changed(SERVICE, device, &[("Connectivity", 1)])
        ));
        assert!(!apply_changed(
            &status,
            &changed(
                "org.freedesktop.NetworkManager.Device",
                PATH,
                &[("Connectivity", 1)]
            )
        ));
        assert_eq!(status.snapshot().connectivity, Connectivity::Unknown);
    }

    #[test]
    fn networkmanager_leaving_sets_unknown() {
        let status = NetStatus::new();
        status.set_connectivity(Connectivity::None);
        status.set_metered(Metered::Yes);
        assert!(service_lost(&status));
        let snapshot = status.snapshot();
        assert_eq!(snapshot.connectivity, Connectivity::Unknown);
        assert_eq!(snapshot.metered, Metered::Unknown);
        assert!(!service_lost(&status));
    }

    #[test]
    fn the_refusing_seam_follows_nothing_and_stops() {
        let (sent, received) = mpsc::channel();
        let follower = follow(Bus::Refuse, Arc::new(NetStatus::new()), move |snapshot| {
            let _ = sent.send(snapshot);
        });
        drop(follower);
        assert!(received.try_recv().is_err());
        assert_eq!(read_once(&Bus::Refuse).connectivity, Connectivity::Unknown);
    }

    #[test]
    fn a_bus_that_does_not_answer_leaves_the_state_unknown() {
        // No such socket: the connection fails, nothing is sent.
        let bus = Bus::Address("unix:path=/nonexistent/hyprnux-store-test-bus".into());
        let (sent, received) = mpsc::channel();
        let follower = follow(bus.clone(), Arc::new(NetStatus::new()), move |snapshot| {
            let _ = sent.send(snapshot);
        });
        drop(follower);
        // Already unknown: no change to report.
        assert!(received.try_recv().is_err());
        assert_eq!(read_once(&bus).connectivity, Connectivity::Unknown);
    }

    #[test]
    fn a_networkmanager_that_never_answers_reads_unknown_within_the_bound() {
        let bus = TestBus::start("nm-silent");
        let Bus::Address(address) = bus.bus() else {
            unreachable!("a test bus has an address")
        };
        // Owns the name, serves no object: no `Get` is ever answered.
        let _silent = futures_lite::future::block_on(async {
            let conn = zbus::connection::Builder::address(address.as_str())?
                .build()
                .await?;
            conn.request_name(SERVICE).await?;
            zbus::Result::Ok(conn)
        })
        .expect("the silent NetworkManager owns its name");
        let bound = Duration::from_millis(200);
        let (sent, received) = mpsc::channel();
        let reader = bus.bus();
        std::thread::spawn(move || {
            let _ = sent.send(read_within(&reader, bound));
        });
        // The test's own guard, far past the two bounded calls.
        let snapshot = received
            .recv_timeout(Duration::from_secs(5))
            .expect("the reading ends within its bound");
        assert_eq!(snapshot.connectivity, Connectivity::Unknown);
        assert_eq!(snapshot.metered, Metered::Unknown);
    }
}
