//! Why something on disk is not used. Words only: what the files hold is
//! never copied into a message.

use std::fmt;

use rustix::io::Errno;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not there.
    Missing,
    /// A symbolic link, on the way or at the end.
    Link,
    NotFolder,
    NotRegular,
    /// The owner is not the one the rule asks for.
    Owner,
    /// Writable by the group or others.
    Writable,
    TooLarge,
    /// Not the content it must have.
    Content,
    /// More than one place fits.
    Ambiguous,
    /// A test seam that cannot be applied: nothing is opened.
    Seam,
    /// An error number.
    Io(i32),
}

impl Refusal {
    /// What an `openat` that failed says: a missing name, a link (`ELOOP`
    /// with `O_NOFOLLOW`, or a name that is not a folder), or the error.
    pub fn of_open(errno: Errno) -> Self {
        match errno {
            Errno::NOENT => Self::Missing,
            Errno::LOOP | Errno::NOTDIR => Self::Link,
            other => Self::io(other),
        }
    }

    pub fn io(errno: Errno) -> Self {
        Self::Io(errno.raw_os_error())
    }

    pub fn of_std(why: &std::io::Error) -> Self {
        if why.kind() == std::io::ErrorKind::NotFound {
            return Self::Missing;
        }
        Self::Io(why.raw_os_error().unwrap_or(0))
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("it is not there"),
            Self::Link => f.write_str("a symbolic link, or not a folder, on its way"),
            Self::NotFolder => f.write_str("not a folder"),
            Self::NotRegular => f.write_str("not a regular file"),
            Self::Owner => f.write_str("not owned as it must be"),
            Self::Writable => f.write_str("writable by the group or others"),
            Self::TooLarge => f.write_str("too large"),
            Self::Content => f.write_str("not what it must hold"),
            Self::Ambiguous => f.write_str("more than one place fits"),
            Self::Seam => f.write_str("the seam cannot be applied"),
            Self::Io(errno) => write!(f, "cannot be used (error {errno})"),
        }
    }
}
