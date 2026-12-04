//! The edition this system is, as the Hyprnux edition package states it:
//! `VARIANT_ID` of os-release (`community`, `pro` or `enterprise`). The
//! Flathub card says from it that Flathub's apps are not held back by the
//! 7 and 30 days of Pro and Enterprise.
//!
//! - **The system says it, the environment does not.** A real installation
//!   sets no `HYPRNUX_EDITION` for an app started from the menu or by bus
//!   activation, so the file is the answer. The variable is a development
//!   override of debug builds only: a packaged store never reads it.
//! - **A small regular file.** `/etc/os-release` (a link to
//!   `/usr/lib/os-release` on a normal system), else `/usr/lib/os-release`,
//!   as os-release(5) orders them. The file is opened without blocking and
//!   checked as a regular file on the open descriptor, and read up to
//!   [`MAX_BYTES`]; a larger one is not an os-release file.
//! - **Anything else is no edition**: no file, no `VARIANT_ID`, a value that
//!   is not one of the three. The card then says nothing, as for Community.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use rustix::fs::{open, Mode, OFlags};

/// The most the file may weigh. An os-release file is a few hundred bytes.
pub const MAX_BYTES: u64 = 64 * 1024;

/// The os-release files, in the order os-release(5) reads them, under the
/// root.
const FILES: [&str; 2] = ["etc/os-release", "usr/lib/os-release"];

/// The development override's variable (debug builds only).
#[cfg(debug_assertions)]
const OVERRIDE_VAR: &str = "HYPRNUX_EDITION";

/// The editions Hyprnux ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    Community,
    Pro,
    Enterprise,
}

impl Edition {
    /// The edition a `VARIANT_ID` names, exactly as the packages write it.
    fn from_variant_id(value: &str) -> Option<Self> {
        match value {
            "community" => Some(Self::Community),
            "pro" => Some(Self::Pro),
            "enterprise" => Some(Self::Enterprise),
            _ => None,
        }
    }
}

/// The edition of the system under `root` (`/` on the real system, a test
/// folder in a test). In a debug build `HYPRNUX_EDITION`, when it is set
/// and not empty, is the answer instead of the file.
pub fn current(root: &Path) -> Option<Edition> {
    #[cfg(debug_assertions)]
    let dev_override = std::env::var(OVERRIDE_VAR).ok();
    #[cfg(not(debug_assertions))]
    let dev_override: Option<String> = None;
    resolve(root, dev_override.as_deref())
}

/// [`current`] with the override's value given: it counts in a debug build
/// only, so a packaged store ignores whatever the environment says.
fn resolve(root: &Path, dev_override: Option<&str>) -> Option<Edition> {
    #[cfg(debug_assertions)]
    if let Some(value) = dev_override.filter(|value| !value.trim().is_empty()) {
        return Edition::from_variant_id(&value.trim().to_ascii_lowercase());
    }
    #[cfg(not(debug_assertions))]
    let _ = dev_override;
    read(root)
}

/// The edition os-release under `root` says, or `None`.
pub fn read(root: &Path) -> Option<Edition> {
    let bytes = FILES
        .iter()
        .find_map(|file| read_bounded(&root.join(file)))?;
    variant_id(&String::from_utf8_lossy(&bytes))
}

/// The edition `text`'s `VARIANT_ID` names. The last assignment counts, as
/// when the shell sources the file; the value is bare, or in one pair of
/// double or single quotes. No escape or expansion is read: a value that
/// carries one names no edition.
fn variant_id(text: &str) -> Option<Edition> {
    let mut value = None;
    for line in text.lines() {
        let line = line.trim_start();
        if line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("VARIANT_ID=") {
            value = Some(unquote(rest.trim_end()));
        }
    }
    Edition::from_variant_id(value?)
}

/// `raw` without one pair of matching quotes around it.
fn unquote(raw: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = raw
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    raw
}

/// The file's bytes, or `None`: missing, unreadable, not a regular file
/// (checked on the open descriptor, which is opened without blocking, so a
/// FIFO is refused and never waited on) or too large. A link is followed:
/// `/etc/os-release` is one on a normal system.
fn read_bounded(path: &Path) -> Option<Vec<u8>> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = File::from(open(path, flags, Mode::empty()).ok()?);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_BYTES).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::test_support::Scratch;

    /// A root with `text` as its `/etc/os-release`.
    fn root_with(label: &str, text: &str) -> Scratch {
        let scratch = Scratch::new(label);
        fs::create_dir_all(scratch.path().join("etc")).unwrap();
        fs::write(scratch.path().join("etc/os-release"), text).unwrap();
        scratch
    }

    /// The file each edition package ships, in the shape it ships it.
    fn shipped(variant_id: &str) -> String {
        format!(
            "NAME=\"Hyprnux\"\nID=hyprnux\nID_LIKE=arch\nVARIANT=\"Edition\"\nVARIANT_ID={variant_id}\nBUILD_ID=rolling\n"
        )
    }

    /// Pro, Enterprise and Community are read from `VARIANT_ID`; an absent
    /// key, an absent file and a value that is not an edition are none.
    /// Fails on a reader that needs the environment, or one that guesses.
    #[test]
    fn variant_id_names_the_edition() {
        let cases = [
            ("pro", Some(Edition::Pro)),
            ("enterprise", Some(Edition::Enterprise)),
            ("community", Some(Edition::Community)),
            ("\"pro\"", Some(Edition::Pro)),
            ("'enterprise'", Some(Edition::Enterprise)),
            ("PRO", None),
            ("", None),
            ("\"pro", None),
            ("ultimate", None),
            ("pro\\n", None),
            ("$(echo pro)", None),
        ];
        for (value, wanted) in cases {
            let scratch = root_with("edition-variant", &shipped(value));
            assert_eq!(read(scratch.path()), wanted, "VARIANT_ID={value}");
        }
        let no_key = root_with("edition-no-key", "NAME=Hyprnux\nID=hyprnux\n");
        assert_eq!(read(no_key.path()), None, "no VARIANT_ID");
        let no_file = Scratch::new("edition-no-file");
        assert_eq!(read(no_file.path()), None, "no file");
    }

    /// Comments and look-alike keys are not the key; the last assignment
    /// counts, as when the file is sourced.
    #[test]
    fn only_the_key_itself_counts_and_the_last_one_wins() {
        let text = "# VARIANT_ID=enterprise\nOLD_VARIANT_ID=enterprise\nVARIANT_ID_LIKE=enterprise\nVARIANT_ID=pro\n";
        let scratch = root_with("edition-lookalikes", text);
        assert_eq!(read(scratch.path()), Some(Edition::Pro));
        let twice = root_with(
            "edition-twice",
            "VARIANT_ID=enterprise\nVARIANT_ID=community\n",
        );
        assert_eq!(read(twice.path()), Some(Edition::Community));
        let unknown_last = root_with("edition-last", "VARIANT_ID=pro\nVARIANT_ID=other\n");
        assert_eq!(read(unknown_last.path()), None);
    }

    /// `/etc/os-release` is a link to `/usr/lib/os-release` on a normal
    /// system, and `/usr/lib/os-release` alone is read when `/etc` has none.
    #[test]
    fn a_link_is_followed_and_usr_lib_is_the_fallback() {
        let linked = Scratch::new("edition-link");
        let (etc, lib) = (linked.path().join("etc"), linked.path().join("usr/lib"));
        fs::create_dir_all(&etc).unwrap();
        fs::create_dir_all(&lib).unwrap();
        fs::write(lib.join("os-release"), shipped("enterprise")).unwrap();
        std::os::unix::fs::symlink("../usr/lib/os-release", etc.join("os-release")).unwrap();
        assert_eq!(read(linked.path()), Some(Edition::Enterprise));

        let fallback = Scratch::new("edition-fallback");
        let lib = fallback.path().join("usr/lib");
        fs::create_dir_all(&lib).unwrap();
        fs::write(lib.join("os-release"), shipped("pro")).unwrap();
        assert_eq!(read(fallback.path()), Some(Edition::Pro));
    }

    /// A file over [`MAX_BYTES`] and something that is not a regular file
    /// say nothing, and a FIFO is never waited on. Fails on a read that
    /// takes a large file's head or blocks.
    #[test]
    fn a_large_file_or_a_fifo_is_no_edition() {
        let mut big = shipped("pro");
        big.push_str(&"#".repeat(MAX_BYTES as usize));
        let large = root_with("edition-large", &big);
        assert_eq!(read(large.path()), None, "over the bound");
        let mut edge = shipped("pro");
        edge.push_str(&"#".repeat(MAX_BYTES as usize - edge.len()));
        assert_eq!(edge.len() as u64, MAX_BYTES);
        let at_bound = root_with("edition-bound", &edge);
        assert_eq!(read(at_bound.path()), Some(Edition::Pro), "at the bound");

        let fifo = Scratch::new("edition-fifo");
        fs::create_dir_all(fifo.path().join("etc")).unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            fifo.path().join("etc/os-release"),
            rustix::fs::FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        assert_eq!(read(fifo.path()), None, "a FIFO");
    }

    /// The development override counts in a debug build and never in a
    /// release one, where the file alone answers. An empty value is no
    /// override. Fails on a packaged store that reads the environment.
    #[test]
    fn the_override_is_for_debug_builds_only() {
        let system = root_with("edition-override", &shipped("enterprise"));
        let none = Scratch::new("edition-override-none");
        if cfg!(debug_assertions) {
            assert_eq!(resolve(system.path(), Some("pro")), Some(Edition::Pro));
            assert_eq!(resolve(none.path(), Some(" Pro ")), Some(Edition::Pro));
            assert_eq!(resolve(system.path(), Some("bogus")), None);
            assert_eq!(resolve(system.path(), Some("")), Some(Edition::Enterprise));
        } else {
            assert_eq!(
                resolve(system.path(), Some("pro")),
                Some(Edition::Enterprise)
            );
            assert_eq!(resolve(none.path(), Some("pro")), None);
        }
        assert_eq!(resolve(system.path(), None), Some(Edition::Enterprise));
        assert_eq!(resolve(none.path(), None), None);
    }
}
