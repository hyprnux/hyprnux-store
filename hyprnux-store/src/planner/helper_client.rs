//! The app's side of the root helper's protocol
//! (`docs/privileged-helper.md` section 6): the lines it writes and how it
//! reads the helper's first one. It shares the helper's own message types,
//! so both sides spell the protocol the same way. Nothing here starts the
//! helper yet.

use crate::backend::pacman::keyring::KeyringEnded;
use crate::helper::protocol::{
    self, Assumed, ClientHello, ClientMessage, HelperHello, HelperMessage, Refusal, RefusalCode,
    RemoveMode, Request, LINE_MAX, PROTOCOL_MAJOR,
};
use crate::helper::request::TARGETS_MAX;
use crate::helper::Family;

/// Why the helper's first line ends the transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    /// The helper runs another protocol major: it was replaced by an
    /// update under an open store.
    Mismatch { helper: u32 },
    /// The helper refused at once.
    Refused(Refusal),
    /// Not a line of the protocol, or not the one expected.
    BadLine,
}

impl ClientError {
    /// Whether the person should restart the store: the helper and the
    /// app do not speak the same protocol, whichever side saw it.
    pub fn needs_restart(&self) -> bool {
        match self {
            Self::Mismatch { .. } => true,
            Self::Refused(refusal) => refusal.code == RefusalCode::Protocol,
            Self::BadLine => false,
        }
    }
}

/// The keyring end a refusal is, if it is one: the helper's refusal codes
/// mapped onto the backend's [`KeyringEnded`].
fn keyring_end_of(refusal: &Refusal) -> Option<KeyringEnded> {
    match refusal.code {
        RefusalCode::KeyringFallback => Some(KeyringEnded::Fallback),
        RefusalCode::KeyringChanged => Some(KeyringEnded::KeysChanged),
        RefusalCode::KeyringUncertain => Some(KeyringEnded::Uncertain),
        _ => None,
    }
}

/// Reads one of the helper's lines, its newline taken off: the keyring
/// end it is, when it is a `refused` with one of the keyring codes.
pub fn read_keyring_end(line: &[u8]) -> Option<KeyringEnded> {
    match protocol::parse::<HelperMessage>(line) {
        Ok(HelperMessage::Refused(refusal)) => keyring_end_of(&refusal),
        Ok(_) | Err(_) => None,
    }
}

/// The app's `hello`.
pub fn hello_line() -> Vec<u8> {
    protocol::to_line(&ClientMessage::Hello(ClientHello::current()))
}

/// A request the app does not send, because the helper would refuse it
/// unread: it bounds what it reads with these same constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RequestTooLarge {
    #[error("{0} targets, more than the helper takes ({TARGETS_MAX})")]
    Targets(usize),
    #[error("a request line of {0} bytes, longer than the helper reads ({LINE_MAX})")]
    Line(usize),
}

/// A request for `family`'s one verb, always for the system scope, as the
/// line to write: never more than [`TARGETS_MAX`] targets, never more than
/// [`LINE_MAX`] bytes before its newline, which the helper does not count
/// either. `remove_mode` is written only when it is not the default.
pub fn request_line(
    family: Family,
    targets: Vec<String>,
    assumed: Assumed,
    remove_mode: RemoveMode,
) -> Result<Vec<u8>, RequestTooLarge> {
    if targets.len() > TARGETS_MAX {
        return Err(RequestTooLarge::Targets(targets.len()));
    }
    let line = protocol::to_line(&ClientMessage::Request(Request {
        verb: family.verb().to_string(),
        scope: "system".to_string(),
        targets,
        assumed,
        remove_mode,
    }));
    let length = line.len() - 1;
    if length > LINE_MAX {
        return Err(RequestTooLarge::Line(length));
    }
    Ok(line)
}

/// Reads the helper's first line, its newline taken off: a `hello` of the
/// same major, or why not.
pub fn read_hello(line: &[u8]) -> Result<HelperHello, ClientError> {
    match protocol::parse::<HelperMessage>(line) {
        Ok(HelperMessage::Hello(hello)) if hello.protocol == PROTOCOL_MAJOR => Ok(hello),
        Ok(HelperMessage::Hello(hello)) => Err(ClientError::Mismatch {
            helper: hello.protocol,
        }),
        Ok(HelperMessage::Refused(refusal)) => Err(ClientError::Refused(refusal)),
        // Anything else first is not the start of the protocol.
        Ok(_) | Err(_) => Err(ClientError::BadLine),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helper::exit::Exit;
    use crate::helper::protocol::{Detail, LineReader};
    use crate::helper::{serve, Served};
    use std::io::Write as _;
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    fn without_newline(mut line: Vec<u8>) -> Vec<u8> {
        assert_eq!(line.pop(), Some(b'\n'));
        line
    }

    /// Runs the helper's start on what the app wrote and gives its outcome
    /// and its lines.
    fn helper_reads(app: &[u8]) -> (Served, Vec<Vec<u8>>) {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(app).unwrap();
        theirs.shutdown(std::net::Shutdown::Write).unwrap();
        let mut out = Vec::new();
        let served = serve(
            &mut LineReader::new(ours),
            &mut out,
            Instant::now() + Duration::from_secs(5),
        );
        let lines = out
            .split(|&b| b == b'\n')
            .filter(|l| !l.is_empty())
            .map(<[u8]>::to_vec)
            .collect();
        (served, lines)
    }

    #[test]
    fn the_app_and_the_helper_agree_on_the_start() {
        let mut app = hello_line();
        app.extend(
            request_line(
                Family::Install,
                vec!["extra/vlc".into()],
                Assumed {
                    pacman_enabled: Some(true),
                },
                RemoveMode::default(),
            )
            .unwrap(),
        );
        let (served, lines) = helper_reads(&app);
        assert_eq!(read_hello(&lines[0]), Ok(HelperHello::current()));
        let Served::Request(request) = served else {
            panic!("{served:?}");
        };
        assert_eq!(request.verb, "install");
        assert_eq!(request.scope, "system");
        assert_eq!(request.targets, ["extra/vlc"]);
    }

    /// The version switch's removal names its mode; any other request
    /// leaves the field out, and the helper reads both.
    #[test]
    fn a_targets_only_removal_says_so_and_nothing_else_does() {
        let line = |mode| {
            request_line(Family::Remove, vec!["vlc".into()], Assumed::default(), mode).unwrap()
        };
        let targets_only = line(RemoveMode::TargetsOnly);
        assert!(String::from_utf8_lossy(&targets_only).contains(r#""remove_mode":"targets_only""#));
        assert!(!String::from_utf8_lossy(&line(RemoveMode::WithOrphans)).contains("remove_mode"));
        let mut app = hello_line();
        app.extend(targets_only);
        let (served, _) = helper_reads(&app);
        let Served::Request(request) = served else {
            panic!("{served:?}");
        };
        assert_eq!(request.remove_mode, RemoveMode::TargetsOnly);
    }

    #[test]
    fn each_family_asks_for_its_own_verb() {
        for family in Family::ALL {
            let line = without_newline(
                request_line(
                    family,
                    Vec::new(),
                    Assumed::default(),
                    RemoveMode::default(),
                )
                .unwrap(),
            );
            let Ok(ClientMessage::Request(request)) = protocol::parse(&line) else {
                panic!("{family:?}");
            };
            assert_eq!(request.verb, family.verb());
        }
    }

    #[test]
    fn a_request_has_at_most_the_targets_the_helper_takes() {
        let targets = |count: usize| (0..count).map(|n| format!("extra/p{n}")).collect();
        let line = request_line(
            Family::Install,
            targets(TARGETS_MAX),
            Assumed::default(),
            RemoveMode::default(),
        )
        .unwrap();
        let Ok(ClientMessage::Request(request)) = protocol::parse(&without_newline(line)) else {
            panic!("not a request");
        };
        assert_eq!(request.targets.len(), TARGETS_MAX);
        for count in [TARGETS_MAX + 1, 1000] {
            assert_eq!(
                request_line(
                    Family::Install,
                    targets(count),
                    Assumed::default(),
                    RemoveMode::default()
                ),
                Err(RequestTooLarge::Targets(count))
            );
        }
    }

    #[test]
    fn a_request_line_is_at_most_what_the_helper_reads() {
        // The target's length that makes the line exactly LINE_MAX bytes
        // before its newline.
        let around = request_line(
            Family::Install,
            vec![String::new()],
            Assumed::default(),
            RemoveMode::default(),
        )
        .unwrap()
        .len()
            - 1;
        let fill = LINE_MAX - around;
        let longest = request_line(
            Family::Install,
            vec!["a".repeat(fill)],
            Assumed::default(),
            RemoveMode::default(),
        )
        .unwrap();
        assert_eq!(longest.len(), LINE_MAX + 1);
        // The helper reads it whole.
        let mut app = hello_line();
        app.extend(&longest);
        let (served, _) = helper_reads(&app);
        assert!(matches!(served, Served::Request(_)), "{served:?}");
        // One byte more is not sent; the helper would have refused it
        // unread.
        let over = vec!["a".repeat(fill + 1)];
        assert_eq!(
            request_line(
                Family::Install,
                over.clone(),
                Assumed::default(),
                RemoveMode::default()
            ),
            Err(RequestTooLarge::Line(LINE_MAX + 1))
        );
        let mut app = hello_line();
        app.extend(protocol::to_line(&ClientMessage::Request(Request {
            verb: "install".to_string(),
            scope: "system".to_string(),
            targets: over,
            assumed: Assumed::default(),
            remove_mode: RemoveMode::default(),
        })));
        let (served, _) = helper_reads(&app);
        assert!(!matches!(served, Served::Request(_)), "{served:?}");
    }

    /// A helper of another major: the app stops and asks for a restart.
    #[test]
    fn a_helper_of_another_major_needs_a_restart() {
        for major in [PROTOCOL_MAJOR + 1, PROTOCOL_MAJOR - 1] {
            let line = without_newline(protocol::to_line(&HelperMessage::Hello(HelperHello {
                protocol: major,
                helper: "9.9.9".into(),
            })));
            let error = read_hello(&line).unwrap_err();
            assert_eq!(error, ClientError::Mismatch { helper: major });
            assert!(error.needs_restart());
        }
    }

    /// An app of another major: the helper refuses it, and the app reads
    /// that refusal as a restart too.
    #[test]
    fn a_helper_refusing_the_apps_major_needs_a_restart() {
        let app = protocol::to_line(&ClientMessage::Hello(ClientHello {
            protocol: PROTOCOL_MAJOR + 1,
        }));
        let (served, lines) = helper_reads(&app);
        assert_eq!(served, Served::Ended(Exit::Protocol));
        assert!(read_hello(&lines[0]).is_ok());
        let error = read_hello(&lines[1]).unwrap_err();
        assert_eq!(
            error,
            ClientError::Refused(Refusal {
                code: RefusalCode::Protocol,
                detail: Detail {
                    helper_protocol: Some(PROTOCOL_MAJOR),
                    app_protocol: Some(PROTOCOL_MAJOR + 1),
                    reason: None,
                    ..Detail::default()
                },
            })
        );
        assert!(error.needs_restart());
    }

    /// The keyring ends, as the helper writes them: each code its own
    /// state, the uncertain one never read as the fallback; any other line
    /// is none of them.
    #[test]
    fn the_keyring_ends_are_read_apart() {
        for (code, ended) in [
            (RefusalCode::KeyringFallback, KeyringEnded::Fallback),
            (RefusalCode::KeyringChanged, KeyringEnded::KeysChanged),
            (RefusalCode::KeyringUncertain, KeyringEnded::Uncertain),
        ] {
            let line = without_newline(protocol::to_line(&HelperMessage::Refused(Refusal {
                code,
                detail: Detail::default(),
            })));
            assert_eq!(read_keyring_end(&line), Some(ended), "{code:?}");
        }
        assert_eq!(
            read_keyring_end(br#"{"t":"refused","code":"keyring_changed","detail":{}}"#),
            Some(KeyringEnded::KeysChanged)
        );
        assert_eq!(
            read_keyring_end(br#"{"t":"refused","code":"keyring_uncertain","detail":{}}"#),
            Some(KeyringEnded::Uncertain)
        );
        for line in [
            &br#"{"t":"refused","code":"changed","detail":{}}"#[..],
            br#"{"t":"refused","code":"keyring_other","detail":{}}"#,
            br#"{"t":"cancelled"}"#,
        ] {
            assert_eq!(read_keyring_end(line), None);
        }
    }

    #[test]
    fn a_first_line_off_the_protocol_is_refused() {
        for line in [
            &br#"{"t":"hello","protocol":1,"helper":"0.1.0","extra":1}"#[..],
            br#"{"t":"hello","protocol":2}"#,
            br#"{"t":"cancelled"}"#,
            br#"{"t":"accepted","id":"00"}"#,
            b"",
        ] {
            let error = read_hello(line).unwrap_err();
            assert_eq!(error, ClientError::BadLine);
            assert!(!error.needs_restart());
        }
    }
}
