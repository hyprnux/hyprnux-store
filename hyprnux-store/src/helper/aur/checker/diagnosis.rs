//! The last failed checker run's stderr, kept for diagnosis only
//! (`docs/privileged-helper.md` section 9.7):
//! `/var/lib/hyprnux-store/aurbuild/checker-last.stderr`, root 0600,
//! replaced by each run that ended without an answer, and kept after the
//! transaction.
//!
//! Its header is closed: the helper writes it from typed values. The rest is
//! the unit's stderr, systemd-run's or the checker's, which may have read
//! hostile bytes: it is UNTRUSTED. It is cut to [`FILE_MAX`] bytes in all and
//! stripped of every control character but `\n` and `\t` and of every
//! format character (bidi overrides, zero-width ones), and nothing (the
//! helper, the app, Settings) ever reads, parses or shows it back: it is for
//! a person reading the file as root. The journal and the wire get only the
//! closed summary.
//!
//! Keeping it never changes the refusal: a folder that cannot be trusted, or
//! any failure, writes nothing.

use std::io::Write;
use std::ops::RangeInclusive;
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{AtFlags, Mode, OFlags};

use super::CheckerUnit;
use crate::helper::root::HelperRoot;
use crate::helper::run_dir::check_mode;
use crate::ident::{PackageFileName, TransactionId};

/// The folder, root's own: B2 makes it 0700.
pub const FOLDER: &str = "/var/lib/hyprnux-store/aurbuild";
/// Its mode, exactly.
pub const FOLDER_MODE: u32 = 0o700;
/// The file, in [`FOLDER`].
pub const FILE: &str = "checker-last.stderr";
/// The file's mode.
pub const FILE_MODE: u32 = 0o600;
/// How old a temporary file must be before [`sweep_stale`] removes it: far
/// past any write of [`FILE_MAX`] bytes, so another helper's live one stays.
pub const STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(60 * 60);
/// The most bytes of the file, header and marker included.
pub const FILE_MAX: usize = 64 * 1024;
/// What ends a stderr that was cut, here or when it was read.
pub const CUT: &str = "\n[cut]\n";

/// What a failed run was for: closed values only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject<'a> {
    /// A node of the build.
    Node(usize),
    /// A file of the install.
    File(&'a PackageFileName),
    /// The install's plan.
    Plan,
}

/// Where a failed run's stderr is kept, and what the run was for.
#[derive(Debug, Clone, Copy)]
pub struct RunFor<'a> {
    pub root: &'a HelperRoot,
    /// The build's id: the one the install names, or the build's own.
    pub build: &'a TransactionId,
    pub subject: Subject<'a>,
}

/// The closed header: the build, what was checked, the unit, how it ended
/// (`ended`, the closed summary the journal gets too) and when (`time`, in
/// seconds since the epoch).
pub fn header(run: &RunFor<'_>, unit: &CheckerUnit, ended: &str, time: u64) -> String {
    let subject = match run.subject {
        Subject::Node(n) => format!("node: {n}"),
        Subject::File(file) => format!("file: {file}"),
        Subject::Plan => "plan".to_string(),
    };
    format!(
        "hyprnux-store: a checker run without an answer\nbuild: {}\n{subject}\nunit: {}\n\
         mode: {}\nended: {ended}\ntime: {time}\n--- its stderr (untrusted) ---\n",
        run.build,
        unit.service(),
        unit.mode.word(),
    )
}

/// Unicode's format characters, general category Cf (Unicode 16.0), as
/// ranges: invisible, they reorder text (U+202E), hide breaks (U+200B) or
/// tag it, so a line can show something other than what it holds.
///
/// Copied from Settings, `src/pet_state/read.rs` of hyprnux-settings
/// (`FORMAT_CHARS`, Unicode 16, category Cf): the same 21 ranges, in the
/// same order. A test pins them; a change goes to both.
pub const FORMAT_CHARS: [RangeInclusive<char>; 21] = [
    '\u{AD}'..='\u{AD}',
    '\u{600}'..='\u{605}',
    '\u{61C}'..='\u{61C}',
    '\u{6DD}'..='\u{6DD}',
    '\u{70F}'..='\u{70F}',
    '\u{890}'..='\u{891}',
    '\u{8E2}'..='\u{8E2}',
    '\u{180E}'..='\u{180E}',
    '\u{200B}'..='\u{200F}',
    '\u{202A}'..='\u{202E}',
    '\u{2060}'..='\u{2064}',
    '\u{2066}'..='\u{206F}',
    '\u{FEFF}'..='\u{FEFF}',
    '\u{FFF9}'..='\u{FFFB}',
    '\u{110BD}'..='\u{110BD}',
    '\u{110CD}'..='\u{110CD}',
    '\u{13430}'..='\u{1343F}',
    '\u{1BCA0}'..='\u{1BCA3}',
    '\u{1D173}'..='\u{1D17A}',
    '\u{E0001}'..='\u{E0001}',
    '\u{E0020}'..='\u{E007F}',
];

/// Whether `c` is a format character (Unicode's category Cf).
pub fn is_format(c: char) -> bool {
    FORMAT_CHARS.iter().any(|range| range.contains(&c))
}

/// `bytes` as text with no control character but `\n` and `\t` and no
/// format character: invalid UTF-8 becomes U+FFFD, and C0, DEL and C1 (so
/// every escape sequence's `ESC`) and Cf ([`FORMAT_CHARS`]: bidi overrides
/// and isolates, zero-width spaces and joiners, tags) are dropped.
pub fn sanitised(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .filter(|&c| (!c.is_control() || c == '\n' || c == '\t') && !is_format(c))
        .collect()
}

/// The file's bytes: `header`, then `stderr` [`sanitised`], all of it at
/// most [`FILE_MAX`] bytes. A stderr cut here, on a character boundary, or
/// already `truncated` when it was read, ends with [`CUT`].
pub fn contents(header: &str, stderr: &[u8], truncated: bool) -> Vec<u8> {
    let body = sanitised(stderr);
    let mut out = String::with_capacity(FILE_MAX);
    out.push_str(header);
    if !truncated && out.len() + body.len() <= FILE_MAX {
        out.push_str(&body);
    } else {
        let mut room = FILE_MAX
            .saturating_sub(out.len() + CUT.len())
            .min(body.len());
        while !body.is_char_boundary(room) {
            room -= 1;
        }
        out.push_str(&body[..room]);
        out.push_str(CUT);
    }
    let mut out = out.into_bytes();
    out.truncate(FILE_MAX);
    out
}

/// Replaces [`FILE`] in [`FOLDER`] under `root` with `bytes`: the folder
/// reached by descriptor, never through a link, every level owned by the
/// root's owner with no group or other write bit, itself exactly
/// [`FOLDER_MODE`]; a new temporary file (`O_CREAT | O_EXCL | O_NOFOLLOW`,
/// [`FILE_MODE`]) renamed over the name, which replaces a link there and
/// never follows it; the existing file is never opened. The temporary
/// file is removed on any failure, and one a killed helper left is swept
/// first ([`sweep_stale`]). The error is closed text, for the journal.
pub fn keep(root: &HelperRoot, bytes: &[u8]) -> Result<(), String> {
    let folder = open_folder(root)?;
    sweep_stale(&folder);
    let id = crate::helper::run_dir::new_id().map_err(|why| format!("no name: {why}"))?;
    let temp = temp_name(&id);
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(&folder, temp.as_str(), flags, Mode::RUSR | Mode::WUSR)
        .map_err(|errno| format!("{FILE}: {errno}"))?;
    let written = write_and_rename(&folder, fd, &temp, bytes);
    if written.is_err() {
        let _ = rustix::fs::unlinkat(&folder, temp.as_str(), AtFlags::empty());
    }
    written
}

/// The temporary file's name for `id`: `.checker-last.stderr.<id>.tmp`.
fn temp_name(id: &TransactionId) -> String {
    format!(".{FILE}.{id}.tmp")
}

/// Whether `name` is exactly a temporary file's ([`temp_name`]): the
/// prefix, 32 lowercase hex digits, the suffix.
pub fn is_temp_name(name: &[u8]) -> bool {
    let middle = name
        .strip_prefix(b".")
        .and_then(|rest| rest.strip_prefix(FILE.as_bytes()))
        .and_then(|rest| rest.strip_prefix(b"."))
        .and_then(|rest| rest.strip_suffix(b".tmp"));
    middle.is_some_and(|id| {
        id.len() == 32
            && id
                .iter()
                .all(|&b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Removes from `folder` each regular file named as a temporary file
/// ([`is_temp_name`]) and last written [`STALE_AFTER`] ago or more, the one
/// a helper killed between its create and its rename left. Read with
/// `fstatat` and no link followed: a link, a folder or anything else of
/// that name stays, and `unlinkat` never follows one either. Best effort:
/// a sweep that fails changes nothing else.
///
/// Two writes can overlap: a build's checker runs hold the build lock
/// (`build::folders`, taken at B2), but `install_aur`'s (`install.rs`,
/// `run_package` and `run_plan`) take none. Hence the age: a live write
/// is never that old. A clock moved forward past it can sweep a live one,
/// whose rename then fails: that run's diagnosis is lost, nothing else.
fn sweep_stale(folder: &OwnedFd) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let Ok(dir) = rustix::fs::Dir::read_from(folder) else {
        return;
    };
    for entry in dir.flatten() {
        let name = entry.file_name();
        if !is_temp_name(name.to_bytes()) {
            continue;
        }
        let stale = rustix::fs::statat(folder, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
            rustix::fs::FileType::from_raw_mode(stat.st_mode) == rustix::fs::FileType::RegularFile
                && u64::try_from(stat.st_mtime)
                    .is_ok_and(|written| now.saturating_sub(written) >= STALE_AFTER.as_secs())
        });
        if stale {
            let _ = rustix::fs::unlinkat(folder, name, AtFlags::empty());
        }
    }
}

/// [`FOLDER`], held to its rules.
fn open_folder(root: &HelperRoot) -> Result<OwnedFd, String> {
    let folder = root
        .open_dir(Path::new(FOLDER))
        .map_err(|why| why.to_string())?;
    let stat = rustix::fs::fstat(&folder).map_err(|errno| format!("{FOLDER}: {errno}"))?;
    check_mode(stat.st_mode, FOLDER_MODE, Path::new(FOLDER)).map_err(|why| why.to_string())?;
    Ok(folder)
}

fn write_and_rename(folder: &OwnedFd, fd: OwnedFd, temp: &str, bytes: &[u8]) -> Result<(), String> {
    let failed = |errno: rustix::io::Errno| format!("{FILE}: {errno}");
    // Whatever the umask.
    rustix::fs::fchmod(&fd, Mode::from_raw_mode(FILE_MODE)).map_err(failed)?;
    let mut file = std::fs::File::from(fd);
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|why| format!("{FILE}: {why}"))?;
    rustix::fs::renameat(folder, temp, folder, FILE).map_err(failed)
}
