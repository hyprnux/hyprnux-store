//! One store per session: the well-known name [`NAME`] and the standard
//! `org.freedesktop.Application` interface at [`PATH`], the object path the
//! freedesktop specification derives from the app id.
//!
//! [`start`] runs before the window: it serves the interface, then asks for
//! the name with `DoNotQueue`. The instance that gets it opens the window
//! and receives the others' requests; one that finds the name taken sends
//! its own request to the running one ([`forward`]) and exits. No bus, a
//! refused bus (a debug build), or a call that fails or passes zbus's method
//! timeout: the window opens here, unshared.
//!
//! The interface only opens pages ([`crate::link`]):
//!
//! - `Activate(platform_data)`: the window, no page.
//! - `Open(uris, platform_data)`: each URI through [`link::parse_uri`]; only
//!   the last valid one opens, so one call opens one page at most.
//! - `ActivateAction(name, parameter, platform_data)`: `search` with one
//!   string, `updates` with none (what the updates notification's « Open »
//!   sends, [`activate_updates`]), `sources` with none (the Sources
//!   screen); `toolbox` is kept for a page to come and opens nothing, like
//!   any other name.
//!
//! From `platform_data` only `activation-token` is read. No method answers
//! with an error, so a reply never tells a caller anything about the store.
//! What reaches the window goes through a bounded channel ([`QUEUE`]): past
//! it, a request is dropped, never queued without limit. zbus's own thread
//! serves the calls; the window reads the channel as a stream.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use futures_channel::mpsc;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::zvariant::{OwnedValue, Value};

use super::Bus;
use crate::link::{self, ActivationToken, Incoming, OpenRequest};

/// The well-known name, the store's app id.
pub const NAME: &str = "org.hyprnux.Store";
/// The object path the freedesktop specification derives from [`NAME`].
pub const PATH: &str = "/org/hyprnux/Store";
pub const INTERFACE: &str = "org.freedesktop.Application";
/// How long a bus call may take before the window opens here instead.
pub const TIMEOUT: Duration = Duration::from_secs(3);
/// Requests waiting for the window, at most (plus one per sender, which
/// `futures` channels add); past it they are dropped.
pub const QUEUE: usize = 3;
/// The most URIs one `Open` call is read for.
pub const URIS_MAX: usize = 64;

/// Requests from other launches, for the window.
pub type Requests = mpsc::Receiver<Incoming>;

/// The name is this process's: the connection to keep open while the window
/// runs, and the requests it receives.
pub struct Served {
    pub connection: zbus::Connection,
    pub requests: Requests,
}

/// What a launch does.
pub enum Startup {
    /// Another store runs and took the request: exit 0, no window.
    Forwarded,
    /// Open the window: with the name and its requests, or unshared.
    Window(Option<Served>),
}

/// Takes the name or hands `request` to the store that has it (see the
/// module docs). Blocks for the bus calls only, each bounded by
/// [`TIMEOUT`].
pub fn start(bus: &Bus, request: Option<&OpenRequest>, token: Option<&ActivationToken>) -> Startup {
    futures_lite::future::block_on(start_async(bus, request, token))
}

async fn start_async(
    bus: &Bus,
    request: Option<&OpenRequest>,
    token: Option<&ActivationToken>,
) -> Startup {
    let connection = match bus.connect_bounded(TIMEOUT).await {
        None => {
            eprintln!(
                "hyprnux-store: no session bus in this build: this window is not shared \
                 with another launch"
            );
            return Startup::Window(None);
        }
        Some(Err(error)) => {
            eprintln!("hyprnux-store: the session bus does not answer ({error}): this window is not shared");
            return Startup::Window(None);
        }
        Some(Ok(connection)) => connection,
    };
    let (sender, requests) = mpsc::channel(QUEUE);
    // Served before the name is asked for: a call that comes the moment the
    // name is ours finds the object.
    let served = connection
        .object_server()
        .at(
            PATH,
            Application {
                sender: Mutex::new(sender),
            },
        )
        .await;
    if let Err(error) = served {
        eprintln!("hyprnux-store: the store's bus object cannot be served ({error})");
        return Startup::Window(None);
    }
    match connection
        .request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into())
        .await
    {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
            Startup::Window(Some(Served {
                connection,
                requests,
            }))
        }
        // zbus answers `Exists` as `Error::NameTaken`.
        Ok(RequestNameReply::Exists | RequestNameReply::InQueue) | Err(zbus::Error::NameTaken) => {
            match forward(&connection, request, token).await {
                Ok(()) => Startup::Forwarded,
                Err(error) => {
                    eprintln!(
                        "hyprnux-store: the running store does not answer ({error}): \
                         opening a window here"
                    );
                    Startup::Window(None)
                }
            }
        }
        Err(error) => {
            eprintln!("hyprnux-store: the store's bus name cannot be asked for ({error})");
            Startup::Window(None)
        }
    }
}

/// `platform_data` for a call: the activation token, when there is one.
fn platform_data(token: Option<&ActivationToken>) -> HashMap<&'static str, Value<'_>> {
    token
        .map(|token| ("activation-token", Value::from(token.as_str())))
        .into_iter()
        .collect()
}

/// Sends `request` to the store that owns the name: `Activate` for none,
/// `ActivateAction("search")` for a search, `ActivateAction("updates")`
/// for the updates, `Open` for a link.
pub async fn forward(
    connection: &zbus::Connection,
    request: Option<&OpenRequest>,
    token: Option<&ActivationToken>,
) -> zbus::Result<()> {
    let data = platform_data(token);
    let call = |method: &'static str| (Some(NAME), PATH, Some(INTERFACE), method);
    match request {
        None => {
            let (to, path, interface, method) = call("Activate");
            connection
                .call_method(to, path, interface, method, &(data,))
                .await?;
        }
        Some(OpenRequest::Search(text)) => {
            let (to, path, interface, method) = call("ActivateAction");
            let parameter = vec![Value::from(text.as_str())];
            connection
                .call_method(
                    to,
                    path,
                    interface,
                    method,
                    &(link::ACTION_SEARCH, parameter, data),
                )
                .await?;
        }
        Some(OpenRequest::Updates) => activate_updates(connection, token).await?,
        Some(OpenRequest::Sources) => {
            activate_bare(connection, link::ACTION_SOURCES, token).await?;
        }
        Some(other) => {
            let Some(uri) = link::to_uri(other) else {
                return Err(zbus::Error::Failure("no URI for this request".into()));
            };
            let (to, path, interface, method) = call("Open");
            connection
                .call_method(to, path, interface, method, &(vec![uri], data))
                .await?;
        }
    }
    Ok(())
}

/// `ActivateAction("updates", [], platform_data)` on the store: started by
/// the bus when none runs (`data/org.hyprnux.Store.service`). Navigation
/// only; the one call the updates notification makes.
pub async fn activate_updates(
    connection: &zbus::Connection,
    token: Option<&ActivationToken>,
) -> zbus::Result<()> {
    activate_bare(connection, link::ACTION_UPDATES, token).await
}

/// `ActivateAction(name, [], platform_data)` on the store, for an action
/// that takes no parameter (`updates`, `sources`).
async fn activate_bare(
    connection: &zbus::Connection,
    name: &'static str,
    token: Option<&ActivationToken>,
) -> zbus::Result<()> {
    let parameter: Vec<Value<'_>> = Vec::new();
    connection
        .call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "ActivateAction",
            &(name, parameter, platform_data(token)),
        )
        .await?;
    Ok(())
}

/// The activation token of a call's `platform_data`, if it holds a valid one.
pub(crate) fn token_of(platform_data: &HashMap<String, OwnedValue>) -> Option<ActivationToken> {
    let value = platform_data.get("activation-token")?;
    let text: &str = value.downcast_ref().ok()?;
    ActivationToken::parse(text)
}

/// The page an `Open` call asks for: the last URI that parses, of at most
/// [`URIS_MAX`] (a longer list opens nothing).
pub(crate) fn opened(uris: &[String]) -> Option<OpenRequest> {
    if uris.len() > URIS_MAX {
        eprintln!(
            "hyprnux-store: an Open call with {} links: none is opened",
            uris.len()
        );
        return None;
    }
    let mut last = None;
    for uri in uris {
        match link::parse_uri(uri) {
            Ok(request) => last = Some(request),
            Err(why) => eprintln!(
                "hyprnux-store: a link from another launch is refused ({why}): {}",
                link::shown(uri)
            ),
        }
    }
    last
}

/// The page an `ActivateAction` call asks for, if any.
pub(crate) fn acted(name: &str, parameter: &[OwnedValue]) -> Option<OpenRequest> {
    let text = match parameter {
        [value] => value.downcast_ref::<&str>().ok(),
        _ => None,
    };
    match link::action(name, text) {
        link::Action::Open(request) => Some(request),
        link::Action::Reserved => {
            eprintln!("hyprnux-store: the action {name} has no page yet: nothing is opened");
            None
        }
        link::Action::Ignored => {
            eprintln!(
                "hyprnux-store: an unknown action or parameter is ignored: {}",
                link::shown(name)
            );
            None
        }
    }
}

/// The served object: each call becomes at most one [`Incoming`].
struct Application {
    sender: Mutex<mpsc::Sender<Incoming>>,
}

impl Application {
    /// Hands `incoming` to the window, or drops it when the queue is full
    /// (or the window is gone).
    fn send(&self, incoming: Incoming) {
        let mut sender = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
        if sender.try_send(incoming).is_err() {
            eprintln!("hyprnux-store: too many requests at once: one is dropped");
        }
    }
}

#[zbus::interface(name = "org.freedesktop.Application")]
impl Application {
    fn activate(&self, platform_data: HashMap<String, OwnedValue>) {
        self.send(Incoming {
            request: None,
            token: token_of(&platform_data),
        });
    }

    fn open(&self, uris: Vec<String>, platform_data: HashMap<String, OwnedValue>) {
        if let Some(request) = opened(&uris) {
            self.send(Incoming {
                request: Some(request),
                token: token_of(&platform_data),
            });
        }
    }

    fn activate_action(
        &self,
        action_name: String,
        parameter: Vec<OwnedValue>,
        platform_data: HashMap<String, OwnedValue>,
    ) {
        if let Some(request) = acted(&action_name, &parameter) {
            self.send(Incoming {
                request: Some(request),
                token: token_of(&platform_data),
            });
        }
    }
}

#[cfg(test)]
mod tests;
