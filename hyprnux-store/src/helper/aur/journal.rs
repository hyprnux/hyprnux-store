//! Root's log of each `install_local` (`docs/privileged-helper.md` section
//! 9bis): one entry when the request was admitted, one when it ended, sent
//! as one datagram each to journald's native socket. No program is started.
//!
//! The socket is reached through its folder, `/run/systemd/journal`, opened
//! by [`HelperRoot::open_dir`] (root's at every step, never through a
//! link), then `/proc/self/fd/<n>/socket`: a sandbox's long path never
//! meets `sun_path`'s bound. Every value is one of [`crate::ident`]'s types
//! or a fixed word, never a byte of the package: no value holds a newline,
//! and one that would is refused, never cut.

use std::os::fd::AsRawFd;
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::time::Duration;

use crate::helper::root::HelperRoot;

/// journald's folder; its native socket is `socket` in it.
pub const JOURNAL_DIR: &str = "/run/systemd/journal";
const SOCKET: &str = "socket";

/// How long one entry may wait for room in the socket's queue.
const SEND_WAIT: Duration = Duration::from_secs(2);

/// syslog's `notice` and `warning`.
pub const NOTICE: &str = "5";
pub const WARNING: &str = "4";

/// Why an entry was not sent.
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    #[error("the journal's folder: {0}")]
    Dir(String),
    #[error("a value with a newline")]
    Value,
    #[error("the journal's socket: {0}")]
    Io(#[from] std::io::Error),
}

/// One entry: `fields` as `KEY=value` lines, the keys journald's
/// (`MESSAGE`, `PRIORITY`, `SYSLOG_IDENTIFIER`) or the store's own
/// (`HYPRNUX_STORE_*`).
pub fn send(root: &HelperRoot, fields: &[(&str, &str)]) -> Result<(), JournalError> {
    let mut datagram = Vec::new();
    for (key, value) in fields {
        if value.contains('\n') || key.contains(['\n', '=']) {
            return Err(JournalError::Value);
        }
        datagram.extend_from_slice(key.as_bytes());
        datagram.push(b'=');
        datagram.extend_from_slice(value.as_bytes());
        datagram.push(b'\n');
    }
    let dir = root
        .open_dir(Path::new(JOURNAL_DIR))
        .map_err(|why| JournalError::Dir(why.to_string()))?;
    let socket = UnixDatagram::unbound()?;
    socket.set_write_timeout(Some(SEND_WAIT))?;
    let path = format!("/proc/self/fd/{}/{SOCKET}", dir.as_raw_fd());
    socket.send_to(&datagram, path)?;
    Ok(())
}

/// Test builds: journald's socket in `dir`, bound through the folder's
/// descriptor (a scratch folder's path is longer than `sun_path`).
#[cfg(test)]
pub fn bind_in(dir: &Path) -> UnixDatagram {
    let held = std::fs::File::open(dir).unwrap();
    UnixDatagram::bind(format!("/proc/self/fd/{}/{SOCKET}", held.as_raw_fd())).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Scratch;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn an_entry_reaches_the_socket_as_key_value_lines() {
        let scratch = Scratch::new("journal-send");
        let base = scratch.path().join("root");
        let dir = base.join("run/systemd/journal");
        std::fs::create_dir_all(&dir).unwrap();
        for here in [
            base.clone(),
            base.join("run"),
            base.join("run/systemd"),
            dir.clone(),
        ] {
            std::fs::set_permissions(&here, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let listener = bind_in(&dir);
        let root = HelperRoot::sandbox(&base, rustix::process::geteuid().as_raw()).unwrap();
        send(
            &root,
            &[("MESSAGE", "install of foo"), ("PRIORITY", NOTICE)],
        )
        .unwrap();
        let mut buf = [0u8; 256];
        let n = listener.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"MESSAGE=install of foo\nPRIORITY=5\n");

        assert!(matches!(
            send(&root, &[("MESSAGE", "two\nlines")]),
            Err(JournalError::Value)
        ));
        drop(listener);
        std::fs::remove_file(dir.join(SOCKET)).unwrap();
        assert!(send(&root, &[("MESSAGE", "nobody reads")]).is_err());
    }
}
