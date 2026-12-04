//! The window gate: the build of the first real run only (the
//! `window-gate` feature, never a default feature, never the PKGBUILD's).
//! After the helper's `outcome` matched the reviewed plan and before
//! `confirm`, it writes the outcome, its sha256 and the plan's fingerprint
//! on stderr, then waits for the person's go: the byte `G` on the FIFO
//! `$XDG_RUNTIME_DIR/hyprnux-store/window-gate`.
//!
//! - The FIFO is the shared private one (`src/fifo_wait.rs`): in the
//!   store's private folder (0700, ours, not a link), created 0600 if
//!   missing, opened with `O_NOFOLLOW` and checked: a FIFO, ours, mode
//!   exactly 0600. Anything else refuses, and nothing is confirmed.
//! - The wait is one `poll` on the FIFO and the cancel descriptor, with no
//!   timeout: the helper's own wait for `confirm` (15 minutes) is the bound.
//! - `G` is the go. Any other byte, or the writer closing without one, is a
//!   cancel; so is the cancel descriptor.
//!
//! The fingerprint is the system index's, read now; the outcome comparison
//! already caught any gap with the private copy the plan was read from.

// A build without the feature never holds the gate, even if the module is
// named without its `cfg`.
#[cfg(not(feature = "window-gate"))]
compile_error!("the window gate is built only with the window-gate feature");

use std::os::fd::{BorrowedFd, OwnedFd};

use crate::fifo_wait::{self, Woken, FOLDER};
use crate::private_dir::RuntimeDir;
// What the tests below name, as they did when the wait lived here.
#[cfg(test)]
use {
    crate::fifo_wait::check,
    rustix::fs::{FileType, Mode, OFlags},
    std::path::Path,
};

/// The FIFO in the store's folder.
const FIFO: &str = "window-gate";
/// The one byte that lets `confirm` go.
const GO: u8 = b'G';

/// In every binary built with the gate, and in none other:
/// `scripts/check-release-no-sim.sh` refuses a packaged binary that holds
/// it.
#[used]
static WINDOW_GATE_WORDS: &str = "hyprnux-store: window gate";

/// What the window gate said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateAnswer {
    /// The byte `G`.
    Go,
    /// Any other byte, or the writer closed without one.
    Stop,
    /// The cancel descriptor woke the wait.
    Cancelled,
    /// The gate cannot be used: why.
    Refused(String),
}

/// What the person checks before the go, on stderr.
pub fn announce(outcome: &[u8], hash: &str, fingerprint: Option<&str>) {
    eprintln!(
        "{WINDOW_GATE_WORDS}: outcome {}",
        String::from_utf8_lossy(outcome)
    );
    eprintln!("{WINDOW_GATE_WORDS}: outcome sha256 {hash}");
    eprintln!(
        "{WINDOW_GATE_WORDS}: plan fingerprint {}",
        fingerprint.unwrap_or("unreadable")
    );
    eprintln!("{WINDOW_GATE_WORDS}: waiting for G on $XDG_RUNTIME_DIR/{FOLDER}/{FIFO}");
}

/// Opens the gate in `runtime` and waits for its answer.
pub fn wait(runtime: &RuntimeDir, cancel: Option<BorrowedFd<'_>>) -> GateAnswer {
    match open(runtime) {
        Ok(fifo) => answer(&fifo, cancel),
        Err(why) => GateAnswer::Refused(why),
    }
}

/// The FIFO, created 0600 if missing, opened without following a link and
/// checked.
pub fn open(runtime: &RuntimeDir) -> Result<OwnedFd, String> {
    fifo_wait::open(runtime, FIFO)
}

#[cfg(test)]
fn open_in(folder: &OwnedFd, path: &Path, uid: u32) -> Result<OwnedFd, String> {
    fifo_wait::open_in(folder, FIFO, path, uid)
}

/// Waits on `fifo` and `cancel` (looked at first) with no timeout, and reads
/// one byte.
pub fn answer(fifo: &OwnedFd, cancel: Option<BorrowedFd<'_>>) -> GateAnswer {
    match fifo_wait::wait_byte(fifo, cancel) {
        Woken::Byte(GO) => GateAnswer::Go,
        Woken::Byte(_) | Woken::Closed => GateAnswer::Stop,
        Woken::Cancelled => GateAnswer::Cancelled,
        Woken::PollFailed(errno) => {
            GateAnswer::Refused(format!("cannot wait on the gate: {errno}"))
        }
        Woken::ReadFailed(errno) => GateAnswer::Refused(format!("cannot read the gate: {errno}")),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::planner::job::JobContext;
    use crate::test_support::Scratch;

    fn folder(scratch: &Scratch) -> OwnedFd {
        rustix::fs::open(
            scratch.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap()
    }

    fn uid() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    /// The gate opened in a fresh folder, and a writer on it.
    fn opened(scratch: &Scratch) -> (OwnedFd, OwnedFd) {
        let fifo = open_in(&folder(scratch), &scratch.path().join(FIFO), uid()).unwrap();
        let writer = rustix::fs::open(
            scratch.path().join(FIFO),
            OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        (fifo, writer)
    }

    #[test]
    fn g_is_the_go() {
        let scratch = Scratch::new("gate-go");
        let (fifo, writer) = opened(&scratch);
        rustix::io::write(&writer, b"G").unwrap();
        assert_eq!(answer(&fifo, None), GateAnswer::Go);
        let mode = std::fs::metadata(scratch.path().join(FIFO))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o600);
    }

    #[test]
    fn any_other_byte_stops() {
        for byte in [b'g', b'Y', b'\n', 0] {
            let scratch = Scratch::new("gate-other");
            let (fifo, writer) = opened(&scratch);
            rustix::io::write(&writer, &[byte]).unwrap();
            assert_eq!(answer(&fifo, None), GateAnswer::Stop, "{byte}");
        }
    }

    #[test]
    fn a_writer_closing_without_a_byte_stops() {
        let scratch = Scratch::new("gate-eof");
        let (fifo, writer) = opened(&scratch);
        drop(writer);
        assert_eq!(answer(&fifo, None), GateAnswer::Stop);
    }

    #[test]
    fn a_cancel_wakes_the_wait() {
        let scratch = Scratch::new("gate-cancel");
        let (fifo, _writer) = opened(&scratch);
        let context = JobContext::detached();
        context.canceller().cancel();
        assert_eq!(answer(&fifo, context.cancel_fd()), GateAnswer::Cancelled);
    }

    #[test]
    fn a_cancel_wins_over_a_go_that_came_with_it() {
        // Both ready at once: the cancel is looked at first, and the `G`
        // waiting behind it never confirms.
        let scratch = Scratch::new("gate-cancel-go");
        let (fifo, writer) = opened(&scratch);
        rustix::io::write(&writer, b"G").unwrap();
        let context = JobContext::detached();
        context.canceller().cancel();
        assert_eq!(answer(&fifo, context.cancel_fd()), GateAnswer::Cancelled);
    }

    #[test]
    fn a_link_to_a_good_fifo_is_refused() {
        let scratch = Scratch::new("gate-link");
        let target = scratch.path().join("elsewhere");
        rustix::fs::mknodat(
            folder(&scratch),
            "elsewhere",
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, scratch.path().join(FIFO)).unwrap();
        // A go waits in the target: a gate that followed the link would read it.
        let writer = rustix::fs::open(
            &target,
            OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        rustix::io::write(&writer, b"G").unwrap();
        let got = open_in(&folder(&scratch), &scratch.path().join(FIFO), uid())
            .map(|fifo| answer(&fifo, None));
        assert!(
            matches!(&got, Err(why) if why.contains("symbolic link")),
            "{got:?}"
        );
    }

    #[test]
    fn a_fifo_open_to_others_is_refused() {
        for mode in [0o644, 0o620, 0o700, 0o400] {
            let scratch = Scratch::new("gate-mode");
            let path = scratch.path().join(FIFO);
            rustix::fs::mknodat(
                folder(&scratch),
                FIFO,
                FileType::Fifo,
                Mode::from_raw_mode(0o600),
                0,
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            let writer = rustix::fs::open(
                &path,
                OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            );
            if let Ok(writer) = &writer {
                rustix::io::write(writer, b"G").unwrap();
            }
            let got = open_in(&folder(&scratch), &path, uid()).map(|fifo| answer(&fifo, None));
            assert!(
                matches!(&got, Err(why) if why.contains("0600")),
                "{mode:o}: {got:?}"
            );
        }
    }

    #[test]
    fn a_regular_file_is_refused() {
        let scratch = Scratch::new("gate-file");
        let path = scratch.path().join(FIFO);
        std::fs::write(&path, b"G").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let got = open_in(&folder(&scratch), &path, uid()).map(|fifo| answer(&fifo, None));
        assert!(
            matches!(&got, Err(why) if why.contains("not a FIFO")),
            "{got:?}"
        );
    }

    #[test]
    fn the_checks() {
        assert_eq!(check(FileType::Fifo, 1000, 0o600, 1000), Ok(()));
        assert_eq!(check(FileType::Fifo, 1001, 0o600, 1000), Err("is not ours"));
        assert_eq!(
            check(FileType::Fifo, 1000, 0o4600, 1000),
            Err("is not mode 0600")
        );
        assert_eq!(
            check(FileType::Fifo, 1000, 0o660, 1000),
            Err("is not mode 0600")
        );
        assert_eq!(
            check(FileType::RegularFile, 1000, 0o600, 1000),
            Err("is not a FIFO")
        );
        assert_eq!(
            check(FileType::Symlink, 1000, 0o600, 1000),
            Err("is not a FIFO")
        );
    }
}
