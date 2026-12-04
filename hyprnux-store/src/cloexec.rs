//! What the store's separate programs do before an `exec`: the AUR
//! checker's plan mode (`aurcheck/plan.rs`) and the stage program
//! (`bin/aurbuild-stage/system.rs`), built without `src/process.rs` and its
//! `ChildCommand`. Every descriptor above 2 is marked close-on-exec, so the
//! program run inherits 0, 1 and 2 only, whatever its own starter left
//! open. A failure refuses the `exec`: nothing else is tried.

/// `close_range(3, ~0, CLOSE_RANGE_CLOEXEC)`: close-on-exec set on every
/// open descriptor above 2.
pub fn above_2() -> std::io::Result<()> {
    // SAFETY: `close_range` is a plain system call: three integer
    // arguments, no pointer, no allocation, no lock, so it is
    // async-signal-safe and may run between `fork` and `exec`. It only sets
    // a flag on descriptors this process holds; none is closed or reused.
    // Called through `syscall`, not glibc's wrapper (newer than the kernel
    // call). `last_os_error` reads `errno`, with no allocation.
    let done = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            libc::c_long::from(3_u32),
            libc::c_long::from(u32::MAX),
            libc::c_long::from(libc::CLOSE_RANGE_CLOEXEC),
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::above_2;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    // `crate::test_support::child`, which this file cannot name: the stage
    // and check programs build it too.
    #[allow(dead_code)]
    mod child {
        include!("test_support/child.rs");
    }

    /// What `bash` lists of its own descriptors, started with `/dev/null`
    /// left open at 7 without close-on-exec (a `dup2` in the child), then
    /// [`above_2`] when `guarded`, in the child before the `exec`, as the
    /// stage program calls it.
    fn listed(guarded: bool) -> Vec<i32> {
        // Copied to 8 or above, never 7 itself: a `dup2` of 7 onto 7 does
        // nothing and would leave it close-on-exec.
        let null =
            rustix::io::fcntl_dupfd_cloexec(std::fs::File::open("/dev/null").unwrap(), 8).unwrap();
        let fd = null.as_raw_fd();
        #[allow(clippy::disallowed_methods)] // a fixed test program, run directly
        let mut command = Command::new("/usr/bin/bash");
        command
            .args(["-c", "/usr/bin/ls /proc/$$/fd; :"])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        // SAFETY: the hooks run in the forked child before `exec` and make raw
        // system calls only: no allocation, no lock.
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(fd, 7) == 7 {
                    Ok(())
                } else {
                    Err(std::io::Error::last_os_error())
                }
            });
            if guarded {
                command.pre_exec(above_2);
            }
        }
        let output = child::output_within(
            command.spawn().unwrap(),
            child::WAIT,
            "bash listing its descriptors",
        );
        assert!(output.status.success(), "{output:?}");
        let mut fds: Vec<i32> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|fd| fd.parse().unwrap())
            .collect();
        fds.sort_unstable();
        fds
    }

    /// A descriptor above 2 left open without close-on-exec reaches the
    /// program, and no longer does once the guard ran.
    #[test]
    fn a_descriptor_above_2_is_not_inherited_past_the_guard() {
        assert!(listed(false).contains(&7), "the test leaves 7 open");
        assert_eq!(listed(true), [0, 1, 2]);
    }
}
