//! The updates notification's « Open » (`default` and `open`): after the
//! check has written `updates.json` and let go of the state folder's lock,
//! the process keeps its session connection and waits for the notification's
//! answer, at most [`ACTION_WAIT_MAX`]. One bounded wait on a signal
//! stream: no polling, no timer loop.
//!
//! - **Whose signals.** The match rule (made before `Notify`, so no answer
//!   falls in between) names the unique name that owned
//!   `org.freedesktop.Notifications` when the notification was posted, and
//!   its path. Each signal is checked again here ([`read_signal`]): that
//!   sender, that path and interface, and the id `Notify` returned. Any
//!   other is ignored. At most [`QUEUE`] wait unread.
//! - **What it does.** `default` or `open` for that id: one
//!   `ActivateAction("updates")` to `org.hyprnux.Store`, which the bus
//!   starts when no store runs ([`application::activate_updates`]), with
//!   the `activation-token` the server sent first, if valid. Navigation
//!   only, never a process started here; a failed call is logged, never
//!   retried. `NotificationClosed` for that id ends the wait. At the end of
//!   the wait the notification is closed (`CloseNotification`), so no dead
//!   button stays in the center.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use futures_channel::oneshot;
use futures_lite::{stream, StreamExt};
use zbus::message::Type as MessageType;
use zbus::{Connection, MatchRule, Message, MessageStream};

use super::notify::{PATH, SERVICE};
use crate::bus::application;
use crate::link::ActivationToken;

/// How long the process waits for the notification's answer: a working
/// day. The badge keeps the count after it.
pub const ACTION_WAIT_MAX: Duration = Duration::from_secs(8 * 60 * 60);
/// Signals queued at most before the bus drops the oldest.
pub const QUEUE: usize = 64;
/// The click on the notification itself.
pub const ACTION_DEFAULT: &str = "default";
/// The « Open » button.
pub const ACTION_OPEN: &str = "open";

/// The subscription made before `Notify`: the connection, the signals of
/// the server it names.
pub struct Subscription {
    conn: Connection,
    signals: MessageStream,
    server: String,
}

impl Subscription {
    /// Subscribes on `conn` to the signals `server` (a unique name) sends
    /// on the notifications' path.
    pub async fn new(conn: &Connection, server: &str) -> zbus::Result<Self> {
        let rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender(server)?
            .path(PATH)?
            .interface(SERVICE)?
            .build();
        let signals = MessageStream::for_match_rule(rule, conn, Some(QUEUE)).await?;
        Ok(Self {
            conn: conn.clone(),
            signals,
            server: server.to_string(),
        })
    }

    /// The wait for the notification `id` the server returned.
    pub fn watch(self, id: u32) -> Watch {
        Watch {
            subscription: self,
            id,
        }
    }
}

/// A notification posted with its actions, and the signals that may
/// answer it.
pub struct Watch {
    subscription: Subscription,
    id: u32,
}

/// What a signal means for the notification `id` of `server`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Signal {
    /// The server's activation token for the action that follows.
    Token(ActivationToken),
    /// `default` or `open`.
    Open,
    /// The notification is gone.
    Closed,
    /// Another sender, path, id, action or shape: ignored.
    Other,
}

/// Reads `message` as a signal about the notification `id` of `server`.
pub(crate) fn read_signal(message: &Message, server: &str, id: u32) -> Signal {
    let header = message.header();
    let ours = header.sender().map(|sender| sender.as_str()) == Some(server)
        && header.path().map(|path| path.as_str()) == Some(PATH)
        && header.interface().map(|interface| interface.as_str()) == Some(SERVICE);
    if !ours {
        return Signal::Other;
    }
    let body = message.body();
    match header.member().map(|member| member.as_str()) {
        Some("ActionInvoked") => match body.deserialize::<(u32, String)>() {
            Ok((of, key)) if of == id && (key == ACTION_DEFAULT || key == ACTION_OPEN) => {
                Signal::Open
            }
            _ => Signal::Other,
        },
        Some("ActivationToken") => match body.deserialize::<(u32, String)>() {
            Ok((of, token)) if of == id => {
                ActivationToken::parse(&token).map_or(Signal::Other, Signal::Token)
            }
            _ => Signal::Other,
        },
        Some("NotificationClosed") => match body.deserialize::<(u32, u32)>() {
            Ok((of, _reason)) if of == id => Signal::Closed,
            _ => Signal::Other,
        },
        _ => Signal::Other,
    }
}

/// How the wait ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// « Open »: the store was asked for the updates; `reached` when it
    /// answered.
    Opened { reached: bool },
    /// The notification was closed.
    Closed,
    /// No answer within the wait: the notification was closed.
    TimedOut,
    /// The bus went away.
    Lost,
}

enum Heard {
    Open(Option<ActivationToken>),
    Closed,
    Lost,
}

/// Waits at most `max` for the notification's answer and does what it
/// asks (module docs).
pub fn wait(watch: Watch, max: Duration) -> Ending {
    let Watch {
        subscription:
            Subscription {
                conn,
                signals,
                server,
            },
        id,
    } = watch;
    let (stop, stopped) = oneshot::channel::<()>();
    let (sender, heard) = mpsc::sync_channel(1);
    let listener_server = server.clone();
    let listener = std::thread::Builder::new()
        .name("hyprnux-store-action".into())
        .spawn(move || {
            let heard =
                futures_lite::future::block_on(listen(signals, &listener_server, id, stopped));
            let _ = sender.send(heard);
        });
    let Ok(listener) = listener else {
        close(&conn, &server, id);
        return Ending::TimedOut;
    };
    let heard = heard.recv_timeout(max);
    // Ends the listener if it still waits.
    drop(stop);
    let _ = listener.join();
    match heard {
        Ok(Heard::Open(token)) => {
            let called = futures_lite::future::block_on(application::activate_updates(
                &conn,
                token.as_ref(),
            ));
            if let Err(error) = &called {
                eprintln!("hyprnux-store: the store could not be opened on the updates ({error})");
            }
            Ending::Opened {
                reached: called.is_ok(),
            }
        }
        Ok(Heard::Closed) => Ending::Closed,
        Ok(Heard::Lost) | Err(RecvTimeoutError::Disconnected) => Ending::Lost,
        Err(RecvTimeoutError::Timeout) => {
            close(&conn, &server, id);
            Ending::TimedOut
        }
    }
}

/// Reads the signals until one answers the notification `id`, the stream
/// ends or `stopped` fires.
async fn listen(
    signals: MessageStream,
    server: &str,
    id: u32,
    stopped: oneshot::Receiver<()>,
) -> Heard {
    let stop = stream::once_future(stopped).map(|_| None);
    let mut inputs = stop.or(signals.map(Some));
    let mut token = None;
    while let Some(input) = inputs.next().await {
        let Some(message) = input else {
            return Heard::Lost;
        };
        let Ok(message) = message else {
            continue;
        };
        match read_signal(&message, server, id) {
            Signal::Token(given) => token = Some(given),
            Signal::Open => return Heard::Open(token),
            Signal::Closed => return Heard::Closed,
            Signal::Other => {}
        }
    }
    Heard::Lost
}

/// `CloseNotification(id)` to the server that posted it; a failure is only
/// logged.
fn close(conn: &Connection, server: &str, id: u32) {
    let closed = futures_lite::future::block_on(conn.call_method(
        Some(server),
        PATH,
        Some(SERVICE),
        "CloseNotification",
        &(id,),
    ));
    if let Err(error) = closed {
        eprintln!("hyprnux-store: the updates notification could not be closed ({error})");
    }
}

/// The actions `Notify` carries: `default` and `open`, both labelled
/// `label`.
pub fn actions(label: &str) -> [&str; 4] {
    [ACTION_DEFAULT, label, ACTION_OPEN, label]
}

#[cfg(test)]
mod tests;
