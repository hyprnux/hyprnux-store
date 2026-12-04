use super::*;
use crate::helper::aur::protocol::{AurDetail, AurRefusal};
use crate::helper::protocol::LineStream;

/// What tools print when a build reaches for the network offline.
const NETWORK_LINES: [&str; 8] = [
    "curl: (6) Could not resolve host: github.com",
    "fatal: unable to access 'https://github.com/x/y.git/': Could not resolve host: github.com",
    "npm error request to https://registry.npmjs.org/left-pad failed, reason: getaddrinfo \
     ENOTFOUND registry.npmjs.org",
    "go: github.com/x/y@v1.2.3: Get \"https://proxy.golang.org/github.com/x/y/@v/v1.2.3.mod\": \
     dial tcp: lookup proxy.golang.org on [::1]:53: read udp [::1]:4242->[::1]:53: read: \
     connection refused",
    "error: failed to get `serde` as a dependency of package `x v0.1.0`\tCaused by: \
     [6] Couldn't resolve host name (Could not resolve host: index.crates.io)",
    "pip._vendor.urllib3.exceptions.NewConnectionError: Failed to establish a new connection: \
     [Errno -3] Temporary failure in name resolution",
    "wget: unable to resolve host address: connect: Network is unreachable",
    "GETADDRINFO failed",
];

/// Lines that only look like it.
const BENIGN_LINES: [&str; 6] = [
    "==> Starting build()...",
    "    Compiling reqwest v0.12.4",
    "checking for getaddr... no",
    "test network::resolve_host ... ok",
    "dialog tcp settings: none",
    "warning: unused import: `std::net::TcpStream`",
];

fn line(text: &str) -> RelayedLine {
    RelayedLine {
        stream: LineStream::Stdout,
        text: text.into(),
    }
}

fn step_failed() -> Stop {
    Stop::Refused(Box::new(AurRefusal {
        code: AurRefusalCode::BuildFailed,
        detail: AurDetail {
            reason: Some(AurReason::StepFailed),
            step: Some(BuildStep::Build),
            node: Some(2),
            ..AurDetail::default()
        },
    }))
}

fn refusal(stop: Stop) -> AurRefusal {
    match stop {
        Stop::Refused(refusal) => *refusal,
        other => panic!("{other:?}"),
    }
}

#[test]
fn each_network_line_is_a_sign_and_no_benign_one_is() {
    for text in NETWORK_LINES {
        assert!(is_sign(text), "{text}");
    }
    for text in BENIGN_LINES {
        assert!(!is_sign(text), "{text}");
    }
}

/// The terminal answer the app gets: `build_failed`, `network_suspected`,
/// the step and the node kept, and the lines that carried a sign.
#[test]
fn a_failed_offline_build_with_a_sign_is_network_suspected() {
    for text in NETWORK_LINES {
        let mut signs = Signs::default();
        for seen in BENIGN_LINES {
            signs.see(seen);
        }
        signs.see(text);
        let refused = refusal(signs.judge::<()>(Err(step_failed())).unwrap_err());
        assert_eq!(refused.code, AurRefusalCode::BuildFailed, "{text}");
        assert_eq!(
            refused.detail.reason,
            Some(AurReason::NetworkSuspected),
            "{text}"
        );
        assert_eq!(refused.detail.step, Some(BuildStep::Build));
        assert_eq!(refused.detail.node, Some(2));
        let detail = refused.detail.text.unwrap();
        assert_eq!(detail.as_str(), text.replace('\t', " "), "{text}");
    }
}

#[test]
fn without_a_sign_a_failed_build_stays_step_failed() {
    let mut signs = Signs::default();
    for text in BENIGN_LINES {
        signs.see(text);
    }
    assert!(signs.is_empty());
    assert_eq!(
        refusal(signs.judge::<()>(Err(step_failed())).unwrap_err()),
        refusal(step_failed())
    );
}

/// Only a failed step becomes `network_suspected`: a build that worked, a
/// timeout, the stage program's own refusal, another step, a cancel.
#[test]
fn any_other_end_is_left_as_it_is() {
    let mut signs = Signs::default();
    signs.see(NETWORK_LINES[0]);
    assert!(matches!(signs.judge(Ok(7)), Ok(7)));
    let timeout = Stop::refused(AurRefusalCode::Timeout, None);
    assert_eq!(
        refusal(signs.judge::<()>(Err(timeout)).unwrap_err()).code,
        AurRefusalCode::Timeout
    );
    for reason in [AurReason::Export, AurReason::NetworkCut] {
        let mut other = refusal(step_failed());
        other.detail.reason = Some(reason);
        let judged = refusal(
            signs
                .judge::<()>(Err(Stop::Refused(Box::new(other))))
                .unwrap_err(),
        );
        assert_eq!(judged.detail.reason, Some(reason));
    }
    let mut fetch = refusal(step_failed());
    fetch.detail.step = Some(BuildStep::Fetch);
    let judged = refusal(
        signs
            .judge::<()>(Err(Stop::Refused(Box::new(fetch))))
            .unwrap_err(),
    );
    assert_eq!(judged.detail.reason, Some(AurReason::StepFailed));
    assert!(matches!(
        signs.judge::<()>(Err(Stop::Cancelled)),
        Err(Stop::Cancelled)
    ));
}

/// At most [`LINES_MAX`] lines of at most [`LINE_MAX`] bytes, whole
/// characters, no control character: always a detail text.
#[test]
fn the_kept_lines_are_bounded() {
    let mut signs = Signs::default();
    let long = format!("Could not resolve host: {}", "é".repeat(4096));
    for _ in 0..100 {
        signs.see(&long);
        signs.see("dial tcp\u{1b}[31m 1.2.3.4:443");
    }
    let text = signs.text().unwrap();
    assert_eq!(text.as_str().matches(JOIN).count(), LINES_MAX - 1);
    assert!(text.as_str().len() <= LINES_MAX * LINE_MAX + (LINES_MAX - 1) * JOIN.len());
    assert!(!text.as_str().chars().any(char::is_control));
}

/// [`Watched`] hands each line on as it came, and reads it.
#[test]
fn watched_lines_are_relayed_unchanged() {
    struct Recorder(Vec<RelayedLine>, [std::os::fd::OwnedFd; 2]);
    impl StepIo for Recorder {
        fn watched(&self) -> [BorrowedFd<'_>; 2] {
            use std::os::fd::AsFd;
            [self.1[0].as_fd(), self.1[1].as_fd()]
        }
        fn cancelled(&mut self) -> Result<(), Stop> {
            Ok(())
        }
        fn relay(&mut self, line: RelayedLine) -> Result<(), Stop> {
            self.0.push(line);
            Ok(())
        }
    }
    let null = || std::fs::File::open("/dev/null").unwrap().into();
    let mut recorder = Recorder(Vec::new(), [null(), null()]);
    let mut signs = Signs::default();
    let mut watched = Watched {
        io: &mut recorder,
        signs: &mut signs,
    };
    for text in [BENIGN_LINES[0], NETWORK_LINES[0]] {
        watched.relay(line(text)).unwrap();
    }
    watched.cancelled().unwrap();
    assert_eq!(recorder.0, [line(BENIGN_LINES[0]), line(NETWORK_LINES[0])]);
    assert_eq!(signs.text().unwrap().as_str(), NETWORK_LINES[0]);
}
