//! The "updates are ready" notification of `--check-updates`: one `Notify`
//! on the session bus to `org.freedesktop.Notifications` (the shell's
//! server), the way every app posts one; through zbus, never a process.
//!
//! - **When** ([`is_due`]): the list is not empty and one of its entries
//!   was first seen after the last notification (or none was ever sent). A
//!   list that only shrinks, or stays the same, says nothing. At most one
//!   call a run. A `notifiedAt` ahead of the clock (a clock that was ahead,
//!   then set right) counts as never told: else nothing would be told until
//!   the clock caught up.
//! - **Which server**: the owner of the name is asked first
//!   (`GetNameOwner`, which starts nothing), and `Notify` goes to that
//!   unique name, so the server that answers is the one asked about. Its
//!   identity is the bus's id and that unique name, neither ever reused (a
//!   new bus has a new id, a restarted server a new unique name):
//!   `replaces_id` is the last notification's id only for that same
//!   server, else 0 ([`replaces_id`]). No owner, no connection or no
//!   answer is [`Outcome::NoServer`]: nothing is recorded, the next run
//!   tries again.
//! - **What**: the app's name, `system-software-install`, a summary that is
//!   a count in its plural form (never a name) and a fixed body; hints
//!   `desktop-entry=org.hyprnux.Store` and `urgency=1`; the server's own
//!   expiry. The body is escaped (`&`, `<`, `>`): the specification lets a server read
//!   markup there, and the shell's does. The app name and the summary are
//!   plain text for the specification and the shell, so they are sent as
//!   is.
//! - **Its action**: `default` and `open` (« Open »), only when the
//!   caller waits for the answer (`--await-open`) and the subscription to
//!   the server's answers was made before the call; otherwise no button
//!   that would do nothing. The wait for the answer is `action.rs`.

use std::collections::HashMap;
use std::time::Duration;

use zbus::fdo::DBusProxy;
use zbus::names::BusName;
use zbus::zvariant::Value;

use super::action::{self, Subscription, Watch};
use super::file::{server_text, UpdatesFile};
use crate::bus::Bus;
use crate::i18n::{keys, I18n};

pub const SERVICE: &str = "org.freedesktop.Notifications";
pub const PATH: &str = "/org/freedesktop/Notifications";
pub const APP_ICON: &str = "system-software-install";
/// The launcher entry's name (`data/org.hyprnux.Store.desktop`).
pub const DESKTOP_ENTRY: &str = "org.hyprnux.Store";
/// The specification's "normal".
const URGENCY_NORMAL: u8 = 1;
/// The specification's -1: the server's own expiry (0 would be "never
/// expires"); the shell keeps a notification in its center after the toast.
const SERVER_DEFAULT_EXPIRY: i32 = -1;
/// The bound of each bus call: the reference daemon's default reply
/// timeout.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(25);

/// Whether `file` calls for a notification at `now` (module docs).
pub fn is_due(file: &UpdatesFile, now: u64) -> bool {
    match file.notified_at.filter(|&notified_at| notified_at <= now) {
        None => !file.updates.is_empty(),
        Some(notified_at) => file.updates.iter().any(|entry| entry.seen_at > notified_at),
    }
}

/// The texts of the notification for `count` updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Content {
    pub app_name: String,
    pub summary: String,
    /// Escaped.
    pub body: String,
    /// The label of the « Open » action.
    pub open: String,
}

impl Content {
    /// `count` is the entries the file lists: when it is `truncated`, the
    /// summary tells fewer than the real total (rare, and accepted).
    pub fn new(i18n: &I18n, count: usize) -> Self {
        let count = u64::try_from(count).unwrap_or(u64::MAX);
        Self {
            app_name: i18n.t(keys::APP_TITLE),
            summary: i18n.t_count(keys::NOTIFY_UPDATES_SUMMARY, count),
            body: escape_markup(&i18n.t_count(keys::NOTIFY_UPDATES_BODY, count)),
            open: i18n.t(keys::NOTIFY_UPDATES_OPEN),
        }
    }
}

/// `text` with `&`, `<` and `>` as entities, for a body a server may read
/// as markup.
pub fn escape_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

/// The last notification: its id and the identity of the server that gave
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Previous<'a> {
    pub id: u32,
    pub server: &'a str,
}

impl<'a> Previous<'a> {
    /// The previous file's, when it holds both.
    pub fn of(file: &'a UpdatesFile) -> Option<Self> {
        Some(Self {
            id: file.notification_id?,
            server: file.notification_server.as_deref()?,
        })
    }
}

/// The `replaces_id` for a call to `server`: the previous id when the same
/// server gave it, else 0 (a new notification).
pub fn replaces_id(previous: Option<Previous<'_>>, server: &str) -> u32 {
    previous
        .filter(|previous| previous.server == server)
        .map_or(0, |previous| previous.id)
}

/// A notification a server took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub id: u32,
    /// `None` when the identity is out of the file's rules: the next one
    /// then replaces nothing.
    pub server: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Sent(Sent),
    /// No server owns the name, the bus or the server did not answer, or
    /// the answer was not an id.
    NoServer,
    /// The refusing seam: nothing was sent.
    Refuse,
}

/// Sends `content` on `bus` (module docs), and when it was sent with its
/// action (only with `await_open`), the wait for the answer.
pub fn send(
    bus: &Bus,
    content: &Content,
    previous: Option<Previous<'_>>,
    await_open: bool,
) -> (Outcome, Option<Watch>) {
    futures_lite::future::block_on(async {
        let Some(conn) = bus.connect_bounded(CALL_TIMEOUT).await else {
            return (Outcome::Refuse, None);
        };
        let Ok(conn) = conn else {
            return (Outcome::NoServer, None);
        };
        let Some(owner) = name_owner(&conn).await else {
            return (Outcome::NoServer, None);
        };
        // Only for a caller that waits for the answer (an action nobody
        // follows is a dead button), and before the call: an answer that
        // comes at once is not missed.
        let subscription = if await_open {
            match Subscription::new(&conn, &owner).await {
                Ok(subscription) => Some(subscription),
                Err(error) => {
                    eprintln!(
                        "hyprnux-store: the notification's answers cannot be followed ({error}): \
                         it goes without its action"
                    );
                    None
                }
            }
        } else {
            None
        };
        let server = format!("{}/{}", conn.server_guid(), owner);
        let hints: HashMap<&str, Value<'_>> = HashMap::from([
            ("desktop-entry", Value::from(DESKTOP_ENTRY)),
            ("urgency", Value::from(URGENCY_NORMAL)),
        ]);
        let labelled = action::actions(&content.open);
        let actions: &[&str] = if subscription.is_some() {
            &labelled
        } else {
            &[]
        };
        let reply = conn
            .call_method(
                Some(owner.as_str()),
                PATH,
                Some(SERVICE),
                "Notify",
                &(
                    content.app_name.as_str(),
                    replaces_id(previous, &server),
                    APP_ICON,
                    content.summary.as_str(),
                    content.body.as_str(),
                    actions,
                    hints,
                    SERVER_DEFAULT_EXPIRY,
                ),
            )
            .await;
        let Ok(reply) = reply else {
            return (Outcome::NoServer, None);
        };
        match reply.body().deserialize::<u32>() {
            // 0 is no id: the specification's ids start at 1.
            Ok(id) if id != 0 => (
                Outcome::Sent(Sent {
                    id,
                    server: server_text(&server).then_some(server),
                }),
                subscription.map(|subscription| subscription.watch(id)),
            ),
            _ => (Outcome::NoServer, None),
        }
    })
}

/// The unique name owning [`SERVICE`], asked without starting anything.
async fn name_owner(conn: &zbus::Connection) -> Option<String> {
    let dbus = DBusProxy::new(conn).await.ok()?;
    let name = BusName::try_from(SERVICE).ok()?;
    let owner = dbus.get_name_owner(name).await.ok()?;
    Some(owner.to_string())
}

#[cfg(test)]
mod tests;
