//! Third-party repositories: those a file in
//! `/etc/pacman.d/hyprnux-repos.d/` declares (each `*.conf` there, which
//! `pacman.conf` includes).
//!
//! The folder is opened by the same descriptor chain as every other one of
//! the helper's. Each `.conf` file is opened from it with `O_NOFOLLOW`,
//! held to the owner and write-bit rule on its own descriptor, and read
//! whole, at most [`FILE_MAX`] bytes. Its section headers are read as
//! pacman reads them (a `#` starts a comment, then the line trimmed, then
//! `[name]`): every section it declares is a third-party repository,
//! whatever the file's name. A file that declares `[options]`, or a header
//! that is not a repository's name, refuses: these files only add
//! repositories. Anything the helper cannot trust or read refuses with
//! `unsafe_install` ([`Reason::ThirdPartyRepositories`]). A missing folder
//! means none.
//!
//! A plan line from a third-party repository is marked in the outcome
//! (`third_party`), and the repository's `SigLevel`, as `pacman-conf`
//! resolves it, must require signed packages and trust only fully trusted
//! keys (no `TrustAll`), otherwise `unsafe_install`
//! ([`Reason::UnsignedRepository`]).

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{Dir, FileType, Mode, OFlags};

use super::download::End;
use super::protocol::{Detail, Reason, Refusal, RefusalCode};
use super::root::{DirRefused, HelperRoot};
use crate::backend::pacman::conf::{RepoOrder, SigCheck, SigTrust};
use crate::ident::RepoName;

/// The folder, as it is on the system.
pub const THIRD_PARTY_DIR: &str = "/etc/pacman.d/hyprnux-repos.d";

/// The most entries the folder may hold.
const MAX_ENTRIES: usize = 1024;

/// The largest `.conf` file the helper reads.
pub const FILE_MAX: u64 = 64 * 1024;

/// The repositories the files of [`THIRD_PARTY_DIR`] declare.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThirdParty {
    repos: BTreeSet<RepoName>,
}

impl ThirdParty {
    /// Reads the folder's `.conf` files under `root`, as the module says. A
    /// missing folder is none; a folder or a `.conf` file that is a link,
    /// not the owner's, writable by others, too large or not only
    /// repositories refuses. Other names (`README`, a `.conf.bak`) are not
    /// read. What it refuses is logged as the helper's.
    pub fn read(root: &HelperRoot) -> Result<Self, Refusal> {
        Self::read_as(root, "hyprnux-store-helper")
    }

    /// [`Self::read`], logging as `who` (the app's own read for the AppStream
    /// fetch is not the helper's).
    pub fn read_as(root: &HelperRoot, who: &str) -> Result<Self, Refusal> {
        let dir = match root.open_dir(Path::new(THIRD_PARTY_DIR)) {
            Ok(dir) => dir,
            Err(DirRefused::Missing(_)) => return Ok(Self::default()),
            Err(why) => {
                eprintln!("{who}: {why}");
                return Err(refused());
            }
        };
        let mut entries = Dir::read_from(&dir).map_err(|_| refused())?;
        let mut repos = BTreeSet::new();
        let mut seen = 0usize;
        while let Some(entry) = entries.read() {
            let entry = entry.map_err(|_| refused())?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if name == "." || name == ".." {
                continue;
            }
            seen += 1;
            if seen > MAX_ENTRIES {
                return Err(refused());
            }
            if !name.as_bytes().ends_with(b".conf") {
                continue;
            }
            let untrusted = |why: &str| {
                eprintln!("{who}: {THIRD_PARTY_DIR}/{}: {why}", name.to_string_lossy());
                refused()
            };
            let text = read_file(&dir, name, root).map_err(untrusted)?;
            if includes(&text) {
                return Err(untrusted("has an `Include` line"));
            }
            for section in sections(&text) {
                if section == b"options" {
                    return Err(untrusted("declares [options]"));
                }
                let repo = std::str::from_utf8(section)
                    .ok()
                    .and_then(|section| section.parse::<RepoName>().ok())
                    .ok_or_else(|| untrusted("a header that is not a repository's name"))?;
                repos.insert(repo);
            }
        }
        Ok(Self { repos })
    }

    /// `repo` again when it is a third-party one.
    pub fn of(&self, repo: &RepoName) -> Option<RepoName> {
        self.repos.contains(repo).then(|| repo.clone())
    }

    /// Each third-party repository among `repos` must have a known
    /// `SigLevel` that requires package signatures and has no `TrustAll`
    /// (for its packages or its database).
    pub fn check_signed<'a>(
        &self,
        repos: impl IntoIterator<Item = &'a RepoName>,
        order: &RepoOrder,
    ) -> Result<(), End> {
        for repo in repos {
            if !self.repos.contains(repo) {
                continue;
            }
            let required = order.sig_policy(repo).is_some_and(|sig| {
                sig.package.check == SigCheck::Required
                    && sig.package.trust == SigTrust::TrustedOnly
                    && sig.database.trust == SigTrust::TrustedOnly
            });
            if !required {
                return Err(End::Refused(Refusal {
                    code: RefusalCode::UnsafeInstall,
                    detail: Detail {
                        reason: Some(Reason::UnsignedRepository),
                        repo: Some(repo.clone()),
                        ..Detail::default()
                    },
                }));
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn for_tests(repos: &[&str]) -> Self {
        Self {
            repos: repos.iter().map(|repo| repo.parse().unwrap()).collect(),
        }
    }
}

fn refused() -> Refusal {
    Refusal {
        code: RefusalCode::UnsafeInstall,
        detail: Detail {
            reason: Some(Reason::ThirdPartyRepositories),
            ..Detail::default()
        },
    }
}

/// `name` in `dir`, opened with `O_NOFOLLOW` (and `O_NONBLOCK`: a FIFO
/// never blocks), checked on its descriptor (a regular file of the owner,
/// no group or other write, at most [`FILE_MAX`] bytes) and read whole.
fn read_file(
    dir: &std::os::fd::OwnedFd,
    name: &OsStr,
    root: &HelperRoot,
) -> Result<Vec<u8>, &'static str> {
    let flags = OFlags::RDONLY
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC)
        .union(OFlags::NONBLOCK);
    let fd = rustix::fs::openat(dir, name, flags, Mode::empty()).map_err(|_| "cannot be opened")?;
    let stat = rustix::fs::fstat(&fd).map_err(|_| "cannot be read")?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || owned_and_not_writable(&stat, root.owner()).is_err()
    {
        return Err("is not trusted");
    }
    if stat.st_size as u64 > FILE_MAX {
        return Err("is too large");
    }
    let mut text = Vec::new();
    std::fs::File::from(fd)
        .take(FILE_MAX + 1)
        .read_to_end(&mut text)
        .map_err(|_| "cannot be read")?;
    if text.len() as u64 > FILE_MAX {
        return Err("is too large");
    }
    Ok(text)
}

/// The section names of a pacman configuration file, as pacman's parser
/// finds them: each line cut at its first `#` and trimmed, and a line
/// `[name]` names a section.
fn sections(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split(|&byte| byte == b'\n').filter_map(|line| {
        let line = line.split(|&byte| byte == b'#').next().unwrap_or_default();
        let line = line.trim_ascii();
        line.strip_prefix(b"[")?.strip_suffix(b"]")
    })
}

/// Whether a pacman configuration file has an `Include` line, read as
/// pacman reads it (a comment cut, the line trimmed, the key before the
/// first `=` trimmed, compared without case). The sections of an included
/// file would be repositories this file never names.
fn includes(text: &[u8]) -> bool {
    text.split(|&byte| byte == b'\n').any(|line| {
        let line = line.split(|&byte| byte == b'#').next().unwrap_or_default();
        let key = line.split(|&byte| byte == b'=').next().unwrap_or_default();
        key.trim_ascii().eq_ignore_ascii_case(b"include")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use crate::test_support::Scratch;

    fn sandbox(label: &str) -> (Scratch, std::path::PathBuf, HelperRoot) {
        let scratch = Scratch::new(label);
        let base = scratch.path().join("root");
        fs::create_dir_all(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        let euid = rustix::process::geteuid().as_raw();
        let root = HelperRoot::sandbox(&base, euid).unwrap();
        (scratch, base, root)
    }

    fn folder(base: &Path) -> std::path::PathBuf {
        let dir = base.join("etc/pacman.d/hyprnux-repos.d");
        fs::create_dir_all(&dir).unwrap();
        for part in ["etc", "etc/pacman.d", "etc/pacman.d/hyprnux-repos.d"] {
            fs::set_permissions(base.join(part), fs::Permissions::from_mode(0o755)).unwrap();
        }
        dir
    }

    fn write(path: &Path, mode: u32) {
        write_text(path, "[chaotic-aur]\n", mode);
    }

    fn write_text(path: &Path, text: &str, mode: u32) {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn refused() -> Result<ThirdParty, Refusal> {
        Err(Refusal {
            code: RefusalCode::UnsafeInstall,
            detail: Detail {
                reason: Some(Reason::ThirdPartyRepositories),
                ..Detail::default()
            },
        })
    }

    /// The sections a file declares are the third-party repositories,
    /// whatever its name: each header read as pacman reads it (a comment
    /// cut, the line trimmed), two in one file both.
    #[test]
    fn the_sections_name_the_third_party_repositories() {
        let (_scratch, base, root) = sandbox("third-party-sections");
        let dir = folder(&base);
        write_text(
            &dir.join("foo.conf"),
            "# Added by hand\n  [bar]  # the mirror\nSigLevel = Required\n\
             # Include = /x\n#[commented]\n\t[baz]\r\n\
             Server = https://baz.invalid/$arch # [not-a-header]\n\
             Server = https://example.org/include\n",
            0o644,
        );
        assert_eq!(
            ThirdParty::read(&root),
            Ok(ThirdParty::for_tests(&["bar", "baz"]))
        );

        // The file's name says nothing: `bar` is held to signatures.
        let read = ThirdParty::read(&root).unwrap();
        let bar: RepoName = "bar".parse().unwrap();
        let order = RepoOrder::parse(b"[options]\n[bar]\nSigLevel = Optional\n").unwrap();
        let Err(End::Refused(refusal)) = read.check_signed([&bar], &order) else {
            panic!("bar is third-party")
        };
        assert_eq!(refusal.detail.reason, Some(Reason::UnsignedRepository));
        assert_eq!(read.of(&"foo".parse().unwrap()), None);
    }

    /// A file that declares `[options]`, has an `Include` line, a header
    /// that is not a repository's name, or more than [`FILE_MAX`] bytes refuses.
    #[test]
    fn a_file_that_is_not_only_repositories_refuses() {
        let big = format!("[big]\n{}\n", "#".repeat(FILE_MAX as usize));
        for (label, text) in [
            (
                "options",
                "[tp]\nSigLevel = Required\n[options]\nSigLevel = Never\n",
            ),
            ("options-spaced", " [options] # global\n"),
            ("bad-name", "[bad name]\n"),
            ("empty-name", "[]\n"),
            ("big", big.as_str()),
            ("include-in-section", "[tp]\nInclude = /x\n"),
            ("include-before-section", " include=/x # c\n[tp]\n"),
            ("include-no-spaces", "[tp]\nInclude=/x\n"),
            ("include-upper", "[tp]\nINCLUDE = /x\n"),
        ] {
            let (_scratch, base, root) = sandbox(&format!("third-party-{label}"));
            let dir = folder(&base);
            write_text(&dir.join("tp.conf"), text, 0o644);
            assert_eq!(ThirdParty::read(&root), refused(), "{label}");
        }
        // Exactly the bound is read.
        let (_scratch, base, root) = sandbox("third-party-at-bound");
        let dir = folder(&base);
        let mut text = "[edge]\n".to_string();
        text.push_str(&"#".repeat(FILE_MAX as usize - text.len()));
        write_text(&dir.join("edge.conf"), &text, 0o644);
        assert_eq!(
            ThirdParty::read(&root),
            Ok(ThirdParty::for_tests(&["edge"]))
        );
    }

    /// The `.conf` names are the third-party repositories; other names are
    /// not read, and no folder is none.
    #[test]
    fn the_conf_files_name_the_third_party_repositories() {
        let (_scratch, base, root) = sandbox("third-party-names");
        assert_eq!(ThirdParty::read(&root), Ok(ThirdParty::default()));
        let dir = folder(&base);
        write(&dir.join("chaotic-aur.conf"), 0o644);
        write(&dir.join("README"), 0o666);
        write(&dir.join("old.conf.bak"), 0o666);
        let read = ThirdParty::read(&root).unwrap();
        assert_eq!(read, ThirdParty::for_tests(&["chaotic-aur"]));
        assert_eq!(
            read.of(&"chaotic-aur".parse().unwrap()),
            Some("chaotic-aur".parse().unwrap())
        );
        assert_eq!(read.of(&"extra".parse().unwrap()), None);
    }

    /// A `.conf` file writable by others, a link, or a folder writable by
    /// others refuses: nothing is guessed.
    #[test]
    fn an_untrusted_folder_or_file_refuses() {
        let refused = refused();
        let (_scratch, base, root) = sandbox("third-party-writable");
        let dir = folder(&base);
        write(&dir.join("x.conf"), 0o666);
        assert_eq!(ThirdParty::read(&root), refused);

        let (_scratch, base, root) = sandbox("third-party-link");
        let dir = folder(&base);
        write(&base.join("target"), 0o644);
        std::os::unix::fs::symlink(base.join("target"), dir.join("x.conf")).unwrap();
        assert_eq!(ThirdParty::read(&root), refused);

        let (_scratch, base, root) = sandbox("third-party-dir");
        let dir = folder(&base);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(ThirdParty::read(&root), refused);
    }

    /// A third-party repository in the plan needs signatures `Required`
    /// and no `TrustAll`; an official one is not judged here.
    #[test]
    fn a_third_party_repository_must_require_signatures() {
        let dump = |level: &str| {
            RepoOrder::parse(
                format!(
                    "[options]\nSigLevel = PackageRequired\n[extra]\nServer = https://a/\n\
                     [tp]\n{level}Server = https://b/\n"
                )
                .as_bytes(),
            )
            .unwrap()
        };
        let third = ThirdParty::for_tests(&["tp"]);
        let tp: RepoName = "tp".parse().unwrap();
        let extra: RepoName = "extra".parse().unwrap();
        assert!(third.check_signed([&extra, &tp], &dump("")).is_ok());
        assert!(third
            .check_signed([&tp], &dump("SigLevel = PackageRequired\n"))
            .is_ok());
        for weak in [
            "SigLevel = PackageOptional\n",
            "SigLevel = PackageNever\n",
            "SigLevel = Never\n",
            "SigLevel = NotAToken\n",
            "SigLevel = Required TrustAll\n",
            "SigLevel = PackageRequired PackageTrustAll\n",
            "SigLevel = Required DatabaseTrustAll\n",
        ] {
            let Err(End::Refused(refusal)) = third.check_signed([&tp], &dump(weak)) else {
                panic!("{weak}")
            };
            assert_eq!(refusal.code, RefusalCode::UnsafeInstall);
            assert_eq!(refusal.detail.reason, Some(Reason::UnsignedRepository));
            assert_eq!(refusal.detail.repo, Some(tp.clone()));
        }
        assert!(ThirdParty::default()
            .check_signed([&tp], &dump("SigLevel = Never\n"))
            .is_ok());
    }
}
