//! The repositories in `pacman.conf`'s order and what each may be used for,
//! from `pacman-conf`'s dump of the whole configuration.
//!
//! **Why the order matters.** pacman resolves a target named `vlc` in the
//! order of the repositories in `pacman.conf`, and the editions use that
//! order for gating: `hyprnux-pro` is listed before `extra` and may hold an
//! older version of a package until it is promoted. The store therefore
//! ranks and qualifies a package with that order, never the alphabetical one
//! ([`RuntimeDbCopy::repos`](super::dbcopy::RuntimeDbCopy::repos) is sorted
//! and is not an order).
//!
//! **Why the usage matters.** A repository's `Usage` (pacman.conf(5)) says
//! what pacman uses it for. A bare name is looked up only in the
//! repositories whose usage has `Install` or `Upgrade` (libalpm's
//! `resolvedep`), first one first; the others (`Sync` or `Search` only) are
//! skipped as if absent. A qualified `repo/name` is taken from that
//! repository whatever its usage. So the index walks
//! [`install_repos`](RepoOrder::install_repos) only: a repository that is
//! skipped can neither be pinned to (that would install what `pacman -S
//! name` never picks) nor hide a later repository's package.
//!
//! **Where the answer comes from.** The one process the store starts so far,
//! through the bounded seam of [`crate::process`]: `pacman-conf` with no
//! argument, a local read, 5 seconds, 1 MiB of stdout, a cleared
//! environment. It follows `Include` lines, so its output, not the stamp of
//! a file, is the truth. One call reads every repository: no argument is ever
//! built from a repository's name.
//!
//! **What is accepted.** What `pacman-conf` prints, line by line, each ended
//! by a new line, exit status 0:
//!
//! ```text
//! dump    = "[options]" setting* section*
//! section = "[" RepoName "]" setting*
//! setting = Key " = " Value | Key
//! Key     = an ASCII capital, then ASCII letters
//! Value   = any characters but control ones, possibly none
//! ```
//!
//! Only `Usage`, `Server` and `SigLevel` in a repository's section and
//! `IgnorePkg`, `IgnoreGroup` and `SigLevel` in `[options]` are read. `Usage`'s
//! value is one of `Sync`, `Search`, `Install`, `Upgrade` or `All`
//! (`pacman-conf` prints one per line), several lines add up, and a section
//! with none is `All`, pacman's default. Each `Server` value is kept as
//! printed, in order (`pacman-conf` has already expanded the mirror list's
//! `Include` and `$repo`/`$arch`); it is checked as a URL only when the
//! refresh uses it, so a server the store cannot fetch (`file://`, a query)
//! never makes the order unknown. The two `Ignore` keys are what pacman's
//! upgrade leaves alone: `pacman-conf` prints each entry of one on a line
//! of its own, the key may repeat, and a value is still split at its spaces
//! (pacman.conf's own separator) so a line that holds several is read the
//! same. Each entry is kept as printed, a glob for [`fnmatch`](super::fnmatch); at most
//! [`MAX_IGNORE_PATTERNS`] of each, none over [`MAX_PATTERN_BYTES`], else
//! the line is not accepted. They come from the dump, `Include`s resolved,
//! never from `pacman.conf` read by hand. `SigLevel` is read as libalpm
//! reads it (see [`SigPolicy`]): its tokens in order, `Package` and `Database`
//! prefixed or for both, a repository's own settings over the global ones one
//! by one. A value the reader cannot take (a token that is not libalpm's, no
//! value) makes the level of its scope unknown, never the dump: the
//! repository's, or every repository's when it is in `[options]`. Only the
//! key in another case is a refused line, as for `Usage`. Every other setting is
//! accepted by its shape and not read. A
//! [`RepoName`] already refuses `local`, `options` (so a second `[options]`),
//! a leading `-` or `.`, and anything outside `[A-Za-z0-9._-]`; none twice
//! (libalpm refuses to register one twice), at most [`MAX_LISTED_REPOS`].
//! **One line the reader does not accept makes the whole order unknown**:
//! skipping it could make a later repository look first, or a skipped one
//! look usable.
//!
//! **What happens when it fails.** Nothing is guessed: the order is an
//! `Err(`[`RepoOrderError`]`)`, kept by the index, and every install target
//! then names the package alone, so pacman resolves it in its own order (see
//! the index's `install_target`).

use std::io;

use super::fnmatch::deciding_pattern;
use super::questions::{scan_output, ShownText};
use super::syncdb;
use crate::ident::{GroupName, IdentError, PackageName, RepoName};
use crate::process::{Call, CallClass, Exec, ExecError, ExitKind, Limits, Program};

/// The most repositories listed: the same bound as the databases read.
pub const MAX_LISTED_REPOS: usize = syncdb::MAX_REPOS;

/// `pacman-conf`, the whole dump. Its size is mostly `Server` lines: eight
/// repositories that each include a whole uncommented mirror list (about
/// 1,000 servers of some 90 bytes a line) print about 700 KB, the
/// `[options]` section a few KB, so 1 MiB keeps a margin. Past it the order
/// is unknown, never cut.
pub const PACMAN_CONF_DUMP: Call = Call {
    program: Program::PacmanConf,
    args: &[],
    class: CallClass::LocalRead,
    limits: Limits {
        timeout: std::time::Duration::from_secs(5),
        stdout_max: 1024 * 1024,
        stderr_max: 4 * 1024,
    },
};

/// The most patterns kept of `IgnorePkg`, and of `IgnoreGroup`: real ones
/// hold a handful.
pub const MAX_IGNORE_PATTERNS: usize = 1024;

/// The longest pattern kept: the cap of a package name.
pub const MAX_PATTERN_BYTES: usize = crate::ident::PACKAGE_NAME_MAX;

/// The lines of its warnings kept for Advanced.
const MAX_WARNING_LINES: usize = 4;

/// The settings of a repository's section the reader interprets.
const USAGE_KEY: &str = "Usage";
const SERVER_KEY: &str = "Server";
/// The setting both of `[options]` and of a repository's section.
const SIG_LEVEL_KEY: &str = "SigLevel";
/// The settings of `[options]` the reader interprets.
const IGNORE_PKG_KEY: &str = "IgnorePkg";
const IGNORE_GROUP_KEY: &str = "IgnoreGroup";

/// What `pacman.conf` lets pacman use a repository for (its `Usage`), as
/// libalpm's bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepoUsage(u8);

impl RepoUsage {
    const SYNC: u8 = 1;
    const SEARCH: u8 = 1 << 1;
    const INSTALL: u8 = 1 << 2;
    const UPGRADE: u8 = 1 << 3;
    /// pacman's default, for a repository with no `Usage` line.
    pub const ALL: Self = Self(Self::SYNC | Self::SEARCH | Self::INSTALL | Self::UPGRADE);

    /// One value of a `Usage` line, as `pacman-conf` prints it.
    fn token(value: &str) -> Option<u8> {
        Some(match value {
            "Sync" => Self::SYNC,
            "Search" => Self::SEARCH,
            "Install" => Self::INSTALL,
            "Upgrade" => Self::UPGRADE,
            "All" => Self::ALL.0,
            _ => return None,
        })
    }

    /// Whether `pacman -S name` looks a bare name up here: libalpm consults
    /// a repository whose usage has `Install` or `Upgrade` (an
    /// `Upgrade`-only one included), and skips the others.
    pub fn serves_installs(self) -> bool {
        self.0 & (Self::INSTALL | Self::UPGRADE) != 0
    }

    /// Whether the usage names `Install` itself (or `All`): the root helper
    /// installs a target only from such a repository, an `Upgrade`-only
    /// one included in [`serves_installs`](Self::serves_installs) or not.
    pub fn has_install(self) -> bool {
        self.0 & Self::INSTALL != 0
    }

    /// Whether `pacman -Su` updates an installed package from here.
    pub fn serves_upgrades(self) -> bool {
        self.0 & Self::UPGRADE != 0
    }

    /// Whether `pacman -Sy` refreshes this repository's database: libalpm
    /// skips one whose usage lacks `Sync`, and so does the store's refresh;
    /// the copy keeps a database it fetched only while this holds.
    pub fn serves_sync(self) -> bool {
        self.0 & Self::SYNC != 0
    }

    /// The values it holds, as `pacman-conf` spells them, in pacman's order
    /// (`All` is the four).
    pub fn values(self) -> impl Iterator<Item = &'static str> {
        [
            (Self::SYNC, "Sync"),
            (Self::SEARCH, "Search"),
            (Self::INSTALL, "Install"),
            (Self::UPGRADE, "Upgrade"),
        ]
        .into_iter()
        .filter(move |(bit, _)| self.0 & bit != 0)
        .map(|(_, name)| name)
    }
}

/// One `Server` value, as `pacman-conf` printed it. An administrator's
/// mirror may carry credentials (`https://user:password@host/...`), so the
/// `Debug` form shows nothing of it and no `Display` exists: only the
/// refresh and the AppStream fetch read it, to build a
/// [`MirrorUrl`](crate::net::url::MirrorUrl) or a
/// [`MirrorPackageUrl`](crate::net::url::MirrorPackageUrl).
#[derive(Clone, PartialEq, Eq)]
pub struct MirrorServer(String);

impl MirrorServer {
    #[cfg(feature = "net")]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for MirrorServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MirrorServer(..)")
    }
}

/// What `IgnorePkg` and `IgnoreGroup` hold back from an upgrade, as libalpm
/// asks it (`alpm_pkg_should_ignore`): a package is ignored when its name is
/// decided ignored by the first list, or one of the groups of the package it
/// would be upgraded to by the second ([`deciding_pattern`]: the entries are
/// globs, the last one that matches decides, `!` makes an exception).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IgnoreRules {
    packages: Vec<String>,
    groups: Vec<String>,
}

impl IgnoreRules {
    /// Whether the package `name` is held back. `groups` are those of the
    /// sync entry; `None` when they are not known, which counts as held back
    /// while an `IgnoreGroup` entry that is not an exception exists: the list
    /// never offers what the configuration may hold back.
    pub fn ignores(&self, name: &PackageName, groups: Option<&[GroupName]>) -> bool {
        if deciding_pattern(&self.packages, name.as_str()).is_some() {
            return true;
        }
        match groups {
            Some(groups) => groups
                .iter()
                .any(|group| deciding_pattern(&self.groups, group.as_str()).is_some()),
            None => self.groups.iter().any(|entry| !entry.starts_with('!')),
        }
    }
}

/// Whether pacman looks at a signature, one of `Never`, `Optional` and
/// `Required` (`pacman.conf(5)`'s `SigLevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigCheck {
    Never,
    Optional,
    Required,
}

/// Which keys a signature may be made by: `TrustedOnly` (fully trusted keys
/// in the keyring) or `TrustAll` (marginal and unknown ones too).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigTrust {
    TrustedOnly,
    TrustAll,
}

/// What pacman asks of the signatures of one kind of file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SigRule {
    pub check: SigCheck,
    pub trust: SigTrust,
}

/// The signature level of one repository, as libalpm resolves it: one
/// [`SigRule`] for its packages and one for its database.
///
/// **How `pacman-conf` prints it** (measured on pacman 7.1, and read in its
/// `config.c`): `[options]` always has the resolved global level, as one
/// `SigLevel = Package…` or `Database…` line per setting, `Never` having no
/// trust line. A repository section has `SigLevel` lines only when the
/// repository sets one, and then the *merged* level, every setting; a
/// repository that sets none prints none and takes the global level. The
/// reader does not rely on that: it applies the tokens a section gives, in
/// order, over the level it inherits, which is what libalpm does
/// (`process_siglevel` then `merge_siglevel`), so a partial list and a
/// complete one both come out right. What a section leaves unsaid is the
/// global level, and what the global level leaves unsaid is libalpm's own
/// default ([`DEFAULT`](Self::DEFAULT)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SigPolicy {
    pub package: SigRule,
    pub database: SigRule,
}

impl SigPolicy {
    /// What libalpm uses when nothing says otherwise (pacman's `config_new`:
    /// signatures required for packages and databases, trusted keys only).
    pub const DEFAULT: Self = Self {
        package: SigRule {
            check: SigCheck::Required,
            trust: SigTrust::TrustedOnly,
        },
        database: SigRule {
            check: SigCheck::Required,
            trust: SigTrust::TrustedOnly,
        },
    };

    /// Whether pacman refuses a package that is not signed by a key this
    /// machine's keyring fully trusts: signatures `Required` (never
    /// `Optional`, which installs an unsigned package without a word) and
    /// `TrustedOnly`. A key the user signed locally is fully trusted too, as
    /// a third-party repository's usually is, so this is never proof that
    /// the distribution, or Hyprnux, signed the package.
    pub fn packages_verified(&self) -> bool {
        self.package.check == SigCheck::Required && self.package.trust == SigTrust::TrustedOnly
    }
}

/// The settings one section's `SigLevel` lines give, each only when a token
/// said it (libalpm's level and mask).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SigSetting {
    /// A line the reader could not take: no value, a token that is not
    /// libalpm's, or the key in another case. The level is then unknown.
    unknown: bool,
    package_check: Option<SigCheck>,
    package_trust: Option<SigTrust>,
    database_check: Option<SigCheck>,
    database_trust: Option<SigTrust>,
}

impl SigSetting {
    /// Applies one token (`Required`, `PackageNever`, `DatabaseTrustAll`...);
    /// `false` when it is not one of libalpm's. A later token replaces an
    /// earlier one of the same setting.
    fn apply(&mut self, token: &str) -> bool {
        let (package, database, word) = if let Some(word) = token.strip_prefix("Package") {
            (true, false, word)
        } else if let Some(word) = token.strip_prefix("Database") {
            (false, true, word)
        } else {
            (true, true, token)
        };
        let (check, trust) = match word {
            "Never" => (Some(SigCheck::Never), None),
            "Optional" => (Some(SigCheck::Optional), None),
            "Required" => (Some(SigCheck::Required), None),
            "TrustedOnly" => (None, Some(SigTrust::TrustedOnly)),
            "TrustAll" => (None, Some(SigTrust::TrustAll)),
            _ => return false,
        };
        if package {
            self.package_check = check.or(self.package_check);
            self.package_trust = trust.or(self.package_trust);
        }
        if database {
            self.database_check = check.or(self.database_check);
            self.database_trust = trust.or(self.database_trust);
        }
        true
    }

    /// The settings laid over `base`: what is set wins, the rest is `base`'s
    /// (libalpm's `merge_siglevel`).
    fn over(self, base: SigPolicy) -> SigPolicy {
        SigPolicy {
            package: SigRule {
                check: self.package_check.unwrap_or(base.package.check),
                trust: self.package_trust.unwrap_or(base.package.trust),
            },
            database: SigRule {
                check: self.database_check.unwrap_or(base.database.check),
                trust: self.database_trust.unwrap_or(base.database.trust),
            },
        }
    }

    /// One `SigLevel` value: its tokens split at spaces (`pacman-conf` prints
    /// one per line, `pacman.conf` accepts several). No value, no token or a
    /// token that is not libalpm's (a known word in another case is not)
    /// makes the setting unknown for good, a later known token restoring
    /// nothing; the token itself is never kept or shown.
    fn give(&mut self, value: Option<&str>) {
        let mut any = false;
        let mut known = true;
        for token in value.unwrap_or("").split(' ').filter(|t| !t.is_empty()) {
            known &= self.apply(token);
            any = true;
        }
        self.unknown |= !known || !any;
    }
}

/// What `[options]`' `LocalFileSigLevel` lines in `pacman-conf`'s stdout
/// say pacman checks on a package file given to `pacman -U`: the package
/// setting their tokens give, read as [`SigLevel`](SigPolicy) is (the
/// last token of a setting wins, `Database…` tokens set the database's).
/// `None` when no line says it, or a line is not libalpm's: the caller
/// reads that as `Required`.
pub fn local_file_sig_check(stdout: &[u8]) -> Option<SigCheck> {
    let text = std::str::from_utf8(stdout).ok()?;
    let mut setting = SigSetting::default();
    let mut lines = text.lines().skip_while(|line| *line != "[options]").skip(1);
    let mut said = false;
    for line in lines.by_ref() {
        if line.starts_with('[') {
            break;
        }
        let (key, value) = match line.split_once(" = ") {
            Some((key, value)) => (key, Some(value)),
            None => (line, None),
        };
        if key == "LocalFileSigLevel" {
            setting.give(value);
            said = true;
        }
    }
    if !said || setting.unknown {
        return None;
    }
    setting.package_check
}

/// `pacman.conf`'s repositories, in its order, with their usage and
/// servers. Only [`parse`](Self::parse) builds one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoOrder {
    /// Each repository with its usage.
    listed: Vec<(RepoName, RepoUsage)>,
    /// Each repository's `Server` values, in order; one list per entry of
    /// `listed`, at the same place.
    servers: Vec<Vec<MirrorServer>>,
    /// `IgnorePkg` and `IgnoreGroup`, from `[options]`.
    ignore: IgnoreRules,
    /// Each repository's resolved signature level, at the same place as in
    /// `listed`; `None` when a `SigLevel` line the reader could not take
    /// puts it, or the global level, in doubt.
    sig: Vec<Option<SigPolicy>>,
    /// What `pacman-conf` printed on its error stream although it worked
    /// (unknown directives), for Advanced.
    warnings: Option<ShownText>,
}

/// Which section the line being read belongs to.
enum Section {
    Options,
    /// The last repository listed; `usage_read` once one of its `Usage`
    /// lines was.
    Repo {
        usage_read: bool,
    },
}

impl RepoOrder {
    /// The stdout of `pacman-conf`, strictly (see the module docs).
    pub fn parse(stdout: &[u8]) -> Result<Self, RepoDumpError> {
        let text = std::str::from_utf8(stdout).map_err(|_| RepoDumpError::NotUtf8)?;
        if text.is_empty() {
            return Err(RepoDumpError::NoOptions);
        }
        let body = text
            .strip_suffix('\n')
            .ok_or(RepoDumpError::NoFinalNewline)?;
        let mut listed: Vec<(RepoName, RepoUsage)> = Vec::new();
        let mut servers: Vec<Vec<MirrorServer>> = Vec::new();
        let mut ignore = IgnoreRules::default();
        let mut global_sig = SigSetting::default();
        let mut repo_sigs: Vec<SigSetting> = Vec::new();
        let mut section: Option<Section> = None;
        for (index, line) in body.split('\n').enumerate() {
            let number = index + 1;
            if line.is_empty() {
                return Err(RepoDumpError::EmptyLine(number));
            }
            if line.chars().any(char::is_control) {
                return Err(RepoDumpError::Control(number));
            }
            let Some(current) = section.as_mut() else {
                if line != "[options]" {
                    return Err(RepoDumpError::NoOptions);
                }
                section = Some(Section::Options);
                continue;
            };
            if let Some(inner) = line.strip_prefix('[') {
                let inner = inner
                    .strip_suffix(']')
                    .ok_or(RepoDumpError::BadLine(number))?;
                let name: RepoName = inner
                    .parse()
                    .map_err(|why| RepoDumpError::BadName(number, why))?;
                if listed.iter().any(|(known, _)| *known == name) {
                    return Err(RepoDumpError::Duplicate(number, name));
                }
                if listed.len() == MAX_LISTED_REPOS {
                    return Err(RepoDumpError::TooMany);
                }
                listed.push((name, RepoUsage::ALL));
                servers.push(Vec::new());
                repo_sigs.push(SigSetting::default());
                section = Some(Section::Repo { usage_read: false });
                continue;
            }
            let (key, value) = match line.split_once(" = ") {
                Some((key, value)) => (key, Some(value)),
                None => (line, None),
            };
            if !is_key(key) {
                return Err(RepoDumpError::BadLine(number));
            }
            // The key in another case is refused here too, not ignored as an
            // unknown setting.
            if key.eq_ignore_ascii_case(SIG_LEVEL_KEY) {
                if key != SIG_LEVEL_KEY {
                    return Err(RepoDumpError::BadLine(number));
                }
                let setting = match current {
                    Section::Options => &mut global_sig,
                    Section::Repo { .. } => repo_sigs
                        .last_mut()
                        .expect("a repository section is listed"),
                };
                setting.give(value);
            } else if matches!(current, Section::Options) {
                let list = match key {
                    IGNORE_PKG_KEY => &mut ignore.packages,
                    IGNORE_GROUP_KEY => &mut ignore.groups,
                    _ => continue,
                };
                add_patterns(list, value, number)?;
            } else if let Section::Repo { usage_read } = current {
                if key.eq_ignore_ascii_case(USAGE_KEY) {
                    let (repo, usage) = listed.last_mut().expect("a repository section is listed");
                    // The key in another case is refused, not ignored as an
                    // unknown setting.
                    let bits = value
                        .filter(|_| key == USAGE_KEY)
                        .and_then(RepoUsage::token)
                        .ok_or_else(|| RepoDumpError::BadUsage(number, repo.clone()))?;
                    // The first line replaces pacman's default; the next add up.
                    usage.0 = if *usage_read { usage.0 | bits } else { bits };
                    *usage_read = true;
                } else if key == SERVER_KEY {
                    if let Some(value) = value {
                        servers
                            .last_mut()
                            .expect("a repository section is listed")
                            .push(MirrorServer(value.to_string()));
                    }
                }
            }
        }
        // A level the reader could not take costs the scope it is in: the
        // repository's, or all of them when it is the global one, which they
        // inherit. The order, the usage and the servers stay strict.
        let global = global_sig.over(SigPolicy::DEFAULT);
        let sig = repo_sigs
            .into_iter()
            .map(|setting| (!global_sig.unknown && !setting.unknown).then(|| setting.over(global)))
            .collect();
        Ok(Self {
            listed,
            servers,
            ignore,
            sig,
            warnings: None,
        })
    }

    /// What `IgnorePkg` and `IgnoreGroup` hold back.
    pub fn ignore(&self) -> &IgnoreRules {
        &self.ignore
    }

    /// The repositories, the first to be consulted first, whatever their
    /// usage.
    pub fn repos(&self) -> impl ExactSizeIterator<Item = &RepoName> {
        self.listed.iter().map(|(repo, _)| repo)
    }

    /// The repositories `pacman -S name` looks a bare name up in, in order:
    /// the ones that [serve installs](RepoUsage::serves_installs).
    pub fn install_repos(&self) -> impl Iterator<Item = &RepoName> {
        self.listed
            .iter()
            .filter(|(_, usage)| usage.serves_installs())
            .map(|(repo, _)| repo)
    }

    /// What `repo` may be used for, when the order lists it.
    pub fn usage(&self, repo: &RepoName) -> Option<RepoUsage> {
        self.listed
            .iter()
            .find(|(known, _)| known == repo)
            .map(|(_, usage)| *usage)
    }

    /// Where `repo` stands in the order, from 0.
    pub fn position(&self, repo: &RepoName) -> Option<usize> {
        self.listed.iter().position(|(known, _)| known == repo)
    }

    /// The signature level pacman applies to `repo`; `None` when the order
    /// does not list it or its level is unknown (see `sig`).
    pub fn sig_policy(&self, repo: &RepoName) -> Option<SigPolicy> {
        self.position(repo).and_then(|at| self.sig[at])
    }

    /// Whether pacman refuses an unsigned package from `repo`
    /// ([`SigPolicy::packages_verified`]); `false` when the order does not
    /// list it or its level is unknown.
    pub fn packages_verified(&self, repo: &RepoName) -> bool {
        self.sig_policy(repo)
            .is_some_and(|sig| sig.packages_verified())
    }

    /// The repositories whose packages pacman refuses unless a key this
    /// machine fully trusts signed them ([`Self::packages_verified`]), in
    /// `pacman.conf`'s order. A repository whose level is in doubt is not
    /// in the list: the app page then says nothing about signatures.
    pub fn verified_repos(&self) -> Vec<RepoName> {
        self.repos()
            .filter(|repo| self.packages_verified(repo))
            .cloned()
            .collect()
    }

    /// `repo`'s `Server` values, in `pacman.conf`'s order (none when the
    /// order does not list it).
    #[cfg(feature = "net")]
    pub fn servers(&self, repo: &RepoName) -> &[MirrorServer] {
        self.position(repo)
            .map_or(&[][..], |at| self.servers[at].as_slice())
    }

    /// What `pacman-conf` printed on its error stream although it worked.
    pub fn warnings(&self) -> Option<&ShownText> {
        self.warnings.as_ref()
    }

    /// Each name with its usage bits (`core:15`), NUL-joined: what a
    /// fingerprint hashes, so a reordered list or a changed usage is another
    /// state.
    pub fn to_fingerprint_bytes(&self) -> Vec<u8> {
        self.listed
            .iter()
            .map(|(repo, usage)| format!("{repo}:{}", usage.0))
            .collect::<Vec<_>>()
            .join("\0")
            .into_bytes()
    }
}

/// Adds the entries of one `IgnorePkg` or `IgnoreGroup` value to `list`,
/// split at spaces. A count or a length over the bounds is a line the reader
/// does not accept.
fn add_patterns(
    list: &mut Vec<String>,
    value: Option<&str>,
    number: usize,
) -> Result<(), RepoDumpError> {
    for entry in value.unwrap_or("").split(' ').filter(|e| !e.is_empty()) {
        if entry.len() > MAX_PATTERN_BYTES || list.len() == MAX_IGNORE_PATTERNS {
            return Err(RepoDumpError::BadLine(number));
        }
        list.push(entry.to_string());
    }
    Ok(())
}

/// A setting's name: an ASCII capital, then ASCII letters.
fn is_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|first| first.is_ascii_uppercase())
        && chars.all(|rest| rest.is_ascii_alphabetic())
}

/// Why `pacman-conf`'s output is not an order. Each carries the 1-based line
/// where it applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoDumpError {
    NotUtf8,
    NoFinalNewline,
    /// Nothing, or a first line that is not `[options]`.
    NoOptions,
    EmptyLine(usize),
    /// A carriage return, a tab or any other control character.
    Control(usize),
    /// Neither a section header nor a setting.
    BadLine(usize),
    BadName(usize, IdentError),
    Duplicate(usize, RepoName),
    /// A `Usage` line of this repository with no value or one that is not
    /// pacman's, or the key in another case.
    BadUsage(usize, RepoName),
    TooMany,
}

/// Why the order of the repositories is unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoOrderError {
    ProgramMissing,
    /// The seam did not run it (a refusing runner, or a fixture with no
    /// answer).
    Refused,
    TimedOut,
    TooLarge,
    Spawn(io::ErrorKind),
    Io(io::ErrorKind),
    /// It ran and did not succeed; `stderr` is its first line, scanned and
    /// capped.
    Failed {
        status: ExitKind,
        stderr: Option<ShownText>,
    },
    /// It succeeded and printed something this reader does not accept.
    Unexpected(RepoDumpError),
}

impl RepoOrderError {
    /// What went wrong, as a fixed word: a report that must not carry what
    /// the program printed uses it instead of [`text`](Self::text).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ProgramMissing => "program-missing",
            Self::Refused => "refused",
            Self::TimedOut => "timed-out",
            Self::TooLarge => "too-large",
            Self::Spawn(_) => "spawn",
            Self::Io(_) => "io",
            Self::Failed { .. } => "failed",
            Self::Unexpected(_) => "unexpected",
        }
    }

    /// A short tag per kind, hashed into a fingerprint in place of the order.
    pub fn fingerprint_tag(&self) -> Vec<u8> {
        let tag = match self {
            Self::ProgramMissing => "missing".to_string(),
            Self::Refused => "refused".to_string(),
            Self::TimedOut => "timed-out".to_string(),
            Self::TooLarge => "too-large".to_string(),
            Self::Spawn(kind) => format!("spawn:{kind:?}"),
            Self::Io(kind) => format!("io:{kind:?}"),
            Self::Failed { status, .. } => format!("failed:{status:?}"),
            Self::Unexpected(_) => "unexpected".to_string(),
        };
        format!("repo-order-error\0{tag}").into_bytes()
    }
}

impl From<ExecError> for RepoOrderError {
    fn from(error: ExecError) -> Self {
        match error {
            ExecError::Missing(_) => Self::ProgramMissing,
            ExecError::Spawn(why) => Self::Spawn(why.kind),
            ExecError::TimedOut(_) => Self::TimedOut,
            ExecError::StdoutTooLarge(_) | ExecError::StderrTooLarge(_) => Self::TooLarge,
            ExecError::Io(kind) => Self::Io(kind),
            ExecError::Refused(_) => Self::Refused,
        }
    }
}

/// Runs `pacman-conf` through `exec` and reads the order. Any failure is an
/// error, never a partial order.
pub fn read_repo_order(exec: &Exec) -> Result<RepoOrder, RepoOrderError> {
    let output = exec.run(&PACMAN_CONF_DUMP)?;
    let message = scan_output(&output.stderr);
    if !output.status.is_success() {
        let first = message
            .lines
            .iter()
            .map(|line| line.trim())
            .find(|line| !line.is_empty())
            .map(ShownText::new);
        return Err(RepoOrderError::Failed {
            status: output.status,
            stderr: first,
        });
    }
    let mut order = RepoOrder::parse(&output.stdout).map_err(RepoOrderError::Unexpected)?;
    let warnings: Vec<&str> = message
        .lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .take(MAX_WARNING_LINES)
        .collect();
    if !warnings.is_empty() {
        order.warnings = Some(ShownText::new(&warnings.join("; ")));
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{FixtureAnswer, FixtureExec};
    use crate::test_support::{conf_dump, conf_dump_all, conf_dump_exec};

    fn names(order: &RepoOrder) -> Vec<&str> {
        order.repos().map(RepoName::as_str).collect()
    }

    fn install_names(order: &RepoOrder) -> Vec<&str> {
        order.install_repos().map(RepoName::as_str).collect()
    }

    fn repo(text: &str) -> RepoName {
        text.parse().unwrap()
    }

    fn fixture(answer: FixtureAnswer) -> Exec {
        FixtureExec::new()
            .answering(PACMAN_CONF_DUMP, answer)
            .into_exec()
    }

    fn output(status: ExitKind, stdout: &[u8], stderr: &[u8]) -> FixtureAnswer {
        FixtureAnswer::Output {
            status,
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        }
    }

    fn all(repos: &[&str]) -> Vec<u8> {
        let each: Vec<(&str, &[&str])> = repos.iter().map(|repo| (*repo, &["All"][..])).collect();
        conf_dump(&each).into_bytes()
    }

    #[test]
    fn the_dump_keeps_pacman_conf_order() {
        let order = RepoOrder::parse(&all(&["hyprnux-pro", "core", "extra", "multilib"])).unwrap();
        // Not alphabetical: nothing may sort it, as `RuntimeDbCopy::repos`
        // does.
        assert_eq!(names(&order), ["hyprnux-pro", "core", "extra", "multilib"]);
        assert_eq!(order.position(&repo("extra")), Some(2));
        assert_eq!(order.position(&repo("community")), None);
        assert_eq!(
            order.to_fingerprint_bytes(),
            b"hyprnux-pro:15\0core:15\0extra:15\0multilib:15"
        );
        let reversed =
            RepoOrder::parse(&all(&["multilib", "extra", "core", "hyprnux-pro"])).unwrap();
        assert_ne!(
            order.to_fingerprint_bytes(),
            reversed.to_fingerprint_bytes()
        );
        // The same order with one usage changed is another state too.
        let searched = conf_dump(&[
            ("hyprnux-pro", &["Search"]),
            ("core", &["All"]),
            ("extra", &["All"]),
            ("multilib", &["All"]),
        ]);
        let searched = RepoOrder::parse(searched.as_bytes()).unwrap();
        assert_eq!(names(&searched), names(&order));
        assert_ne!(
            order.to_fingerprint_bytes(),
            searched.to_fingerprint_bytes()
        );
        // Through the whole read, from a fixture runner.
        let read = read_repo_order(&conf_dump_all(&["hyprnux-pro", "core", "extra"])).unwrap();
        assert_eq!(names(&read), ["hyprnux-pro", "core", "extra"]);
    }

    #[test]
    fn usage_lines_add_up_and_a_repo_without_one_is_all() {
        let order = RepoOrder::parse(
            conf_dump(&[
                ("searched", &["Sync", "Search"]),
                ("later", &["Search", "Install"]),
                ("upgraded", &["Upgrade"]),
                ("default", &[]),
                ("synced", &["Sync"]),
                ("full", &["All"]),
                ("doubled", &["Search", "All", "Sync"]),
            ])
            .as_bytes(),
        )
        .unwrap();
        // Every repository stays in the order, at its place.
        assert_eq!(
            names(&order),
            ["searched", "later", "upgraded", "default", "synced", "full", "doubled"]
        );
        // `Search` then `Install` on two lines add up to an install
        // repository; `Sync` and `Search` alone never do.
        assert_eq!(
            install_names(&order),
            ["later", "upgraded", "default", "full", "doubled"]
        );
        let usage = |name: &str| order.usage(&repo(name)).unwrap();
        assert!(!usage("searched").serves_installs());
        assert!(!usage("synced").serves_installs());
        assert!(usage("later").serves_installs());
        assert!(!usage("later").serves_upgrades());
        // libalpm looks a bare name up in an `Upgrade`-only repository too.
        assert!(usage("upgraded").serves_installs());
        assert!(usage("upgraded").serves_upgrades());
        // `Install` itself: the root helper's rule for a target's repository.
        assert!(usage("later").has_install());
        assert!(!usage("upgraded").has_install());
        assert!(!usage("searched").has_install());
        assert!(usage("default").has_install());
        // No `Usage` line is pacman's default.
        assert_eq!(usage("default"), RepoUsage::ALL);
        assert_eq!(usage("doubled"), RepoUsage::ALL);
        assert_eq!(order.usage(&repo("absent")), None);
        // Spelled back as pacman-conf prints them, in pacman's order.
        let values = |name: &str| usage(name).values().collect::<Vec<_>>();
        assert_eq!(values("later"), ["Search", "Install"]);
        assert_eq!(values("full"), ["Sync", "Search", "Install", "Upgrade"]);
        assert_eq!(values("synced"), ["Sync"]);
        // The last section's usage is kept too.
        let last = RepoOrder::parse(b"[options]\n[core]\n[only]\nUsage = Search\n").unwrap();
        assert_eq!(install_names(&last), ["core"]);
    }

    #[test]
    fn other_settings_are_accepted_by_their_shape_only() {
        // Synthesized: what pacman-conf prints for options and repositories,
        // values with spaces, `=` and `%`, bare keys, an empty value and
        // keys the reader does not know.
        let dump = "[options]\n\
            RootDir = /\n\
            XferCommand = /usr/bin/curl -L -C - -f -o %o %u\n\
            Color\n\
            CheckSpace\n\
            HoldPkg = pacman\n\
            HoldPkg = glibc\n\
            SomeFutureKey = a = b\n\
            Empty = \n\
            [hyprnux-pro]\n\
            Usage = Search\n\
            SigLevel = PackageRequired\n\
            Server = https://repo.example.org/hyprnux-pro/os/x86_64?a=b&c\n\
            CacheServer = https://cache.example.org/é/x86_64\n\
            [extra]\n\
            Server = https://mirror.example.org/extra/os/x86_64\n";
        let order = RepoOrder::parse(dump.as_bytes()).unwrap();
        assert_eq!(names(&order), ["hyprnux-pro", "extra"]);
        assert_eq!(install_names(&order), ["extra"]);
        // `Usage` in `[options]` is not a repository's: not read.
        let order = RepoOrder::parse(b"[options]\nUsage = Bogus\n[core]\n").unwrap();
        assert_eq!(install_names(&order), ["core"]);
    }

    #[test]
    fn the_dump_refuses_unexpected_output() {
        let long = format!(
            "[options]\n[{}]\n",
            "r".repeat(crate::ident::REPO_NAME_MAX + 1)
        );
        let sixty_five: Vec<String> = (0..65).map(|n| format!("repo{n}")).collect();
        let sixty_five: Vec<&str> = sixty_five.iter().map(String::as_str).collect();
        let sixty_four = &sixty_five[..64];
        type Case = (&'static str, Vec<u8>, fn(&RepoDumpError) -> bool);
        let cases: Vec<Case> = vec![
            ("nothing", b"".to_vec(), |e| {
                matches!(e, RepoDumpError::NoOptions)
            }),
            ("no final newline", b"[options]\n[core]".to_vec(), |e| {
                matches!(e, RepoDumpError::NoFinalNewline)
            }),
            ("a repository first", b"[core]\n[options]\n".to_vec(), |e| {
                matches!(e, RepoDumpError::NoOptions)
            }),
            (
                "a setting first",
                b"RootDir = /\n[options]\n".to_vec(),
                |e| matches!(e, RepoDumpError::NoOptions),
            ),
            ("the old repository list", b"core\nextra\n".to_vec(), |e| {
                matches!(e, RepoDumpError::NoOptions)
            }),
            ("an empty line", b"[options]\n\n[extra]\n".to_vec(), |e| {
                matches!(e, RepoDumpError::EmptyLine(2))
            }),
            ("a blank dump of one line", b"\n".to_vec(), |e| {
                matches!(e, RepoDumpError::EmptyLine(1))
            }),
            (
                "a carriage return",
                b"[options]\r\n[extra]\n".to_vec(),
                |e| matches!(e, RepoDumpError::Control(1)),
            ),
            (
                "a tab",
                b"[options]\n[core]\nUsage =\tAll\n".to_vec(),
                |e| matches!(e, RepoDumpError::Control(3)),
            ),
            ("an escape", b"[options]\nColor\x1b[0m\n".to_vec(), |e| {
                matches!(e, RepoDumpError::Control(2))
            }),
            ("an unclosed header", b"[options]\n[core\n".to_vec(), |e| {
                matches!(e, RepoDumpError::BadLine(2))
            }),
            (
                "text after a header",
                b"[options]\n[core] x\n".to_vec(),
                |e| matches!(e, RepoDumpError::BadLine(2)),
            ),
            (
                "a setting without spaces",
                b"[options]\nRootDir=/\n".to_vec(),
                |e| matches!(e, RepoDumpError::BadLine(2)),
            ),
            (
                "a lower-case key",
                b"[options]\n[core]\nusage = Search\n".to_vec(),
                |e| matches!(e, RepoDumpError::BadLine(3)),
            ),
            (
                "a key with a digit",
                b"[options]\nKey2 = x\n".to_vec(),
                |e| matches!(e, RepoDumpError::BadLine(2)),
            ),
            (
                "a leading space",
                b"[options]\n[core]\n Usage = All\n".to_vec(),
                |e| matches!(e, RepoDumpError::BadLine(3)),
            ),
            ("a comment", b"[options]\n# Usage = All\n".to_vec(), |e| {
                matches!(e, RepoDumpError::BadLine(2))
            }),
            ("a space", b"[options]\n[my repo]\n".to_vec(), |e| {
                matches!(e, RepoDumpError::BadName(2, _))
            }),
            ("local", b"[options]\n[core]\n[local]\n".to_vec(), |e| {
                matches!(e, RepoDumpError::BadName(3, IdentError::Reserved("local")))
            }),
            (
                "options twice",
                b"[options]\n[core]\n[options]\n".to_vec(),
                |e| {
                    matches!(
                        e,
                        RepoDumpError::BadName(3, IdentError::Reserved("options"))
                    )
                },
            ),
            ("an option lookalike", b"[options]\n[-x]\n".to_vec(), |e| {
                matches!(e, RepoDumpError::BadName(2, IdentError::BadStart('-')))
            }),
            ("a plus sign", b"[options]\n[my+repo]\n".to_vec(), |e| {
                matches!(e, RepoDumpError::BadName(2, IdentError::BadChar('+')))
            }),
            ("a slash", b"[options]\n[core/x]\n".to_vec(), |e| {
                matches!(e, RepoDumpError::BadName(2, IdentError::BadChar('/')))
            }),
            ("a name too long", long.into_bytes(), |e| {
                matches!(e, RepoDumpError::BadName(2, IdentError::TooLong { .. }))
            }),
            (
                "bytes that are not UTF-8",
                b"[options]\n[\xff\xfe]\n".to_vec(),
                |e| matches!(e, RepoDumpError::NotUtf8),
            ),
            (
                "a repository twice",
                b"[options]\n[core]\n[extra]\n[core]\n".to_vec(),
                |e| matches!(e, RepoDumpError::Duplicate(4, repo) if repo.as_str() == "core"),
            ),
            (
                "an unknown usage",
                b"[options]\n[core]\nUsage = All\n[extra]\nUsage = Sync\nUsage = Everything\n"
                    .to_vec(),
                |e| matches!(e, RepoDumpError::BadUsage(6, repo) if repo.as_str() == "extra"),
            ),
            (
                "a usage in lower case",
                b"[options]\n[core]\nUsage = install\n".to_vec(),
                |e| matches!(e, RepoDumpError::BadUsage(3, _)),
            ),
            (
                "two usages on one line",
                b"[options]\n[core]\nUsage = Sync Search\n".to_vec(),
                |e| matches!(e, RepoDumpError::BadUsage(3, _)),
            ),
            (
                "an empty usage",
                b"[options]\n[core]\nUsage = \n".to_vec(),
                |e| matches!(e, RepoDumpError::BadUsage(3, _)),
            ),
            (
                "a bare usage",
                b"[options]\n[core]\nUsage\n".to_vec(),
                |e| matches!(e, RepoDumpError::BadUsage(3, _)),
            ),
            (
                "the key in capitals",
                b"[options]\n[core]\nUSAGE = Search\n".to_vec(),
                |e| matches!(e, RepoDumpError::BadUsage(3, _)),
            ),
            ("65 repositories", all(&sixty_five), |e| {
                matches!(e, RepoDumpError::TooMany)
            }),
        ];
        for (what, stdout, expected) in cases {
            match RepoOrder::parse(&stdout) {
                Err(error) => assert!(expected(&error), "{what}: {error:?}"),
                Ok(order) => panic!("{what}: accepted as {order:?}"),
            }
        }
        // The bound itself is fine.
        assert_eq!(
            RepoOrder::parse(&all(sixty_four)).unwrap().repos().len(),
            64
        );
    }

    fn holds_back(order: &RepoOrder, name: &str, groups: &[&str]) -> bool {
        let groups: Vec<GroupName> = groups.iter().map(|g| g.parse().unwrap()).collect();
        order
            .ignore()
            .ignores(&name.parse().unwrap(), Some(groups.as_slice()))
    }

    #[test]
    fn ignore_pkg_and_ignore_group_are_read_from_options() {
        // As pacman-conf prints them: one entry a line, the key repeated,
        // and (accepted all the same) several entries on one line.
        let dump = "[options]\n\
            HoldPkg = pacman\n\
            IgnorePkg = linux\n\
            IgnorePkg = nvidia* zq?tool\n\
            IgnorePkg\n\
            IgnorePkg = \n\
            IgnoreGroup = kde-*\n\
            IgnoreGroup = [!a-m]ditors\n\
            [core]\n\
            Server = https://mirror.example.org/core\n";
        let order = RepoOrder::parse(dump.as_bytes()).unwrap();
        for held in ["linux", "nvidia", "nvidia-utils", "zqxtool"] {
            assert!(holds_back(&order, held, &[]), "{held}");
        }
        for free in ["linux-lts", "pacman", "zqtool", "xnvidia"] {
            assert!(!holds_back(&order, free, &[]), "{free}");
        }
        // A group is checked against `IgnoreGroup` only, a name against
        // `IgnorePkg` only.
        assert!(holds_back(&order, "plasma-desktop", &["kde-applications"]));
        assert!(holds_back(&order, "vi", &["x", "zditors"]));
        assert!(!holds_back(&order, "vi", &["editors", "kde"]));
        assert!(!holds_back(&order, "kde-applications", &[]));
        assert!(!holds_back(&order, "pacman", &["linux", "nvidia"]));
        // Groups that are not known count as held while a group pattern
        // exists, and as nothing without one.
        let unknown =
            |order: &RepoOrder, name: &str| order.ignore().ignores(&name.parse().unwrap(), None);
        assert!(unknown(&order, "pacman"));
        let only_pkg = RepoOrder::parse(b"[options]\nIgnorePkg = linux\n").unwrap();
        assert!(!unknown(&only_pkg, "pacman") && unknown(&only_pkg, "linux"));
        // Nothing listed holds nothing back.
        let none = RepoOrder::parse(b"[options]\n[core]\n").unwrap();
        assert!(!holds_back(&none, "linux", &["kde"]) && !unknown(&none, "linux"));
        // Only `[options]` has them: a repository's section says nothing
        // of them, as libalpm has it.
        let in_repo =
            RepoOrder::parse(b"[options]\n[core]\nIgnorePkg = linux\nIgnoreGroup = kde\n").unwrap();
        assert!(!holds_back(&in_repo, "linux", &["kde"]));
        assert_eq!(names(&in_repo), ["core"]);
    }

    #[test]
    fn an_ignore_list_over_its_bounds_is_a_line_the_reader_refuses() {
        let each = |key: &str, count: usize| {
            let entries: Vec<String> = (0..count).map(|n| format!("p{n}")).collect();
            format!("[options]\n{key} = {}\n", entries.join(" "))
        };
        for key in ["IgnorePkg", "IgnoreGroup"] {
            assert!(RepoOrder::parse(each(key, MAX_IGNORE_PATTERNS).as_bytes()).is_ok());
            assert_eq!(
                RepoOrder::parse(each(key, MAX_IGNORE_PATTERNS + 1).as_bytes()).unwrap_err(),
                RepoDumpError::BadLine(2),
                "{key}"
            );
            // The count holds over the key's repeated lines.
            let split = format!("{}{key} = one more\n", each(key, MAX_IGNORE_PATTERNS - 1));
            assert_eq!(
                RepoOrder::parse(split.as_bytes()).unwrap_err(),
                RepoDumpError::BadLine(3),
                "{key}"
            );
            let long = |len: usize| format!("[options]\n{key} = {}\n", "a".repeat(len));
            assert!(RepoOrder::parse(long(MAX_PATTERN_BYTES).as_bytes()).is_ok());
            assert_eq!(
                RepoOrder::parse(long(MAX_PATTERN_BYTES + 1).as_bytes()).unwrap_err(),
                RepoDumpError::BadLine(2),
                "{key}"
            );
        }
        // Each list has its own count.
        let both = format!(
            "{}{}",
            each("IgnorePkg", MAX_IGNORE_PATTERNS),
            "IgnoreGroup = g\n"
        );
        assert!(RepoOrder::parse(both.as_bytes()).is_ok());
        // Through the whole read: the order is then unknown, not partial.
        let over = each("IgnorePkg", MAX_IGNORE_PATTERNS + 1);
        assert!(matches!(
            read_repo_order(&conf_dump_exec(over.into_bytes())).unwrap_err(),
            RepoOrderError::Unexpected(RepoDumpError::BadLine(2))
        ));
    }

    #[test]
    fn an_options_only_dump_is_an_empty_order() {
        let order = RepoOrder::parse(b"[options]\n").unwrap();
        assert_eq!(order.repos().len(), 0);
        assert_eq!(order.install_repos().count(), 0);
        let read = read_repo_order(&conf_dump_all(&[])).unwrap();
        assert_eq!(read.repos().len(), 0);
        // pacman-conf always prints `[options]`: nothing at all is not an
        // order.
        assert_eq!(
            read_repo_order(&fixture(output(ExitKind::Code(0), b"", b""))).unwrap_err(),
            RepoOrderError::Unexpected(RepoDumpError::NoOptions)
        );
    }

    #[test]
    fn a_big_dump_fits_and_one_past_the_cap_is_unknown() {
        // Eight repositories that each include a whole mirror list: the
        // size the cap is chosen for.
        let mut dump = String::from("[options]\nRootDir = /\nHoldPkg = pacman\n");
        for repo in 0..8 {
            dump.push_str(&format!("[repo{repo}]\nUsage = All\n"));
            for mirror in 0..1000 {
                dump.push_str(&format!(
                    "Server = https://mirror{mirror:04}.example-university.org/pub/linux/archlinux/repo{repo}/os/x86_64\n"
                ));
            }
        }
        assert!(dump.len() > 650_000, "{}", dump.len());
        let order = read_repo_order(&conf_dump_exec(dump.into_bytes())).unwrap();
        assert_eq!(order.repos().len(), 8);

        // One byte past the cap: the order is unknown, not read in part.
        let cap = PACMAN_CONF_DUMP.limits.stdout_max;
        let mut over = all(&["core", "extra"]);
        while over.len() <= cap {
            over.extend_from_slice(b"Server = https://mirror.example.org/extra/os/x86_64\n");
        }
        assert_eq!(
            read_repo_order(&conf_dump_exec(over)).unwrap_err(),
            RepoOrderError::TooLarge
        );
    }

    #[test]
    fn every_pacman_conf_failure_is_an_order_error() {
        let failing = |answer| read_repo_order(&fixture(answer)).unwrap_err();
        assert_eq!(
            failing(FixtureAnswer::Error(ExecError::Missing(
                Program::PacmanConf
            ))),
            RepoOrderError::ProgramMissing
        );
        assert_eq!(
            failing(FixtureAnswer::Error(ExecError::TimedOut(
                Program::PacmanConf
            ))),
            RepoOrderError::TimedOut
        );
        assert_eq!(
            failing(FixtureAnswer::Error(ExecError::StdoutTooLarge(
                Program::PacmanConf
            ))),
            RepoOrderError::TooLarge
        );
        assert_eq!(
            failing(FixtureAnswer::Error(ExecError::Spawn(
                crate::process::SpawnError::os(libc::EACCES)
            ))),
            RepoOrderError::Spawn(io::ErrorKind::PermissionDenied)
        );
        assert_eq!(
            failing(FixtureAnswer::Error(ExecError::Io(
                io::ErrorKind::BrokenPipe
            ))),
            RepoOrderError::Io(io::ErrorKind::BrokenPipe)
        );
        // The refusing runner, and a fixture with no answer for this call
        // (the old `--repo-list` call included).
        assert_eq!(
            read_repo_order(&Exec::Refuse).unwrap_err(),
            RepoOrderError::Refused
        );
        assert_eq!(
            read_repo_order(&FixtureExec::new().into_exec()).unwrap_err(),
            RepoOrderError::Refused
        );
        let old = Call {
            args: &["--repo-list"],
            ..PACMAN_CONF_DUMP
        };
        let old_only = FixtureExec::new()
            .answering(old, output(ExitKind::Code(0), b"core\n", b""))
            .into_exec();
        assert_eq!(
            read_repo_order(&old_only).unwrap_err(),
            RepoOrderError::Refused
        );
        // A signal, and an exit status: stdout is not read, and the first
        // line of stderr is scanned (the escape sequence goes) and capped.
        match failing(output(
            ExitKind::Code(1),
            &all(&["core", "extra"]),
            b"\x1b[31merror:\x1b[0m cannot open pacman.conf\nsecond\n",
        )) {
            RepoOrderError::Failed { status, stderr } => {
                assert_eq!(status, ExitKind::Code(1));
                assert_eq!(stderr.unwrap().as_str(), "error: cannot open pacman.conf");
            }
            other => panic!("{other:?}"),
        }
        let long = "e".repeat(2000);
        match failing(output(ExitKind::Signal(9), b"", long.as_bytes())) {
            RepoOrderError::Failed { status, stderr } => {
                assert_eq!(status, ExitKind::Signal(9));
                let text = stderr.unwrap();
                assert_eq!(text.as_str().chars().count(), 257);
            }
            other => panic!("{other:?}"),
        }
        match failing(output(ExitKind::Code(2), b"", b"")) {
            RepoOrderError::Failed { stderr: None, .. } => {}
            other => panic!("{other:?}"),
        }
        // Success with output that is not a dump.
        assert_eq!(
            failing(output(ExitKind::Code(0), b"[options]\n[core]", b"")),
            RepoOrderError::Unexpected(RepoDumpError::NoFinalNewline)
        );
        assert!(matches!(
            failing(output(ExitKind::Code(0), b"[options]\n[local]\n", b"")),
            RepoOrderError::Unexpected(RepoDumpError::BadName(2, _))
        ));
    }

    #[test]
    fn warnings_on_success_are_kept_for_advanced() {
        let order = read_repo_order(&fixture(output(
            ExitKind::Code(0),
            &all(&["core", "extra"]),
            b"warning: config file /etc/pacman.conf, line 12: directive 'Foo' in section 'options' not recognized.\n\x1b[1mbold\x1b[0m\n",
        )))
        .unwrap();
        assert_eq!(names(&order), ["core", "extra"]);
        let warnings = order.warnings().unwrap().as_str();
        assert!(warnings.starts_with("warning: config file /etc/pacman.conf, line 12"));
        assert!(warnings.ends_with("; bold"), "{warnings}");
        // A quiet success has none.
        assert!(read_repo_order(&conf_dump_all(&["core"]))
            .unwrap()
            .warnings()
            .is_none());
    }

    /// A dump with `options` after `[options]` and each repository's lines.
    fn sig_dump(options: &str, repos: &[(&str, &str)]) -> Vec<u8> {
        let mut dump = format!("[options]\nRootDir = /\n{options}");
        for (name, lines) in repos {
            dump.push_str(&format!("[{name}]\n{lines}"));
        }
        dump.into_bytes()
    }

    fn sig(order: &RepoOrder, name: &str) -> SigPolicy {
        order.sig_policy(&repo(name)).unwrap()
    }

    const REQUIRED: SigRule = SigRule {
        check: SigCheck::Required,
        trust: SigTrust::TrustedOnly,
    };

    #[test]
    fn a_dump_as_pacman_conf_prints_it_gives_each_repo_the_global_level() {
        // Shaped as `pacman-conf` prints an Arch machine (pacman 7.1): the
        // resolved global level, one line per setting, `LocalFileSigLevel`
        // beside it, and no `SigLevel` line in a repository that sets none.
        let order = RepoOrder::parse(&sig_dump(
            "SigLevel = PackageRequired\nSigLevel = PackageTrustedOnly\n\
             SigLevel = DatabaseOptional\nSigLevel = DatabaseTrustedOnly\n\
             LocalFileSigLevel = PackageOptional\nLocalFileSigLevel = PackageTrustedOnly\n",
            &[
                ("core", "Usage = All\nServer = https://m.example.org/core\n"),
                ("extra", "Usage = All\n"),
            ],
        ))
        .unwrap();
        for name in ["core", "extra"] {
            let policy = sig(&order, name);
            assert_eq!(policy.package, REQUIRED);
            assert_eq!(
                policy.database,
                SigRule {
                    check: SigCheck::Optional,
                    trust: SigTrust::TrustedOnly
                }
            );
            assert!(policy.packages_verified());
            assert!(order.packages_verified(&repo(name)));
        }
        // `LocalFileSigLevel` is for `pacman -U` of a file: never mixed in.
        // A repository the order does not list has no level.
        assert_eq!(order.sig_policy(&repo("community")), None);
        assert!(!order.packages_verified(&repo("community")));
    }

    #[test]
    fn nothing_said_is_libalpms_default() {
        // pacman-conf prints the default itself (an empty `[options]` gives
        // `PackageRequired`, `PackageTrustedOnly`, `DatabaseRequired`,
        // `DatabaseTrustedOnly`); a dump that leaves it out reads the same.
        let order = RepoOrder::parse(&sig_dump("", &[("core", "")])).unwrap();
        assert_eq!(sig(&order, "core"), SigPolicy::DEFAULT);
        assert!(order.packages_verified(&repo("core")));
        // `conf_dump`'s partial `SigLevel = PackageRequired` is the same.
        let order = RepoOrder::parse(conf_dump(&[("core", &[])]).as_bytes()).unwrap();
        assert!(order.packages_verified(&repo("core")));
    }

    #[test]
    fn a_repository_level_overrides_the_global_one_setting_by_setting() {
        // As `pacman-conf` prints a global `Required TrustAll` and three
        // repositories (an include-resolved dump: the merged level of each).
        let order = RepoOrder::parse(&sig_dump(
            "SigLevel = PackageRequired\nSigLevel = PackageTrustAll\n\
             SigLevel = DatabaseRequired\nSigLevel = DatabaseTrustAll\n",
            &[
                ("inherits", ""),
                (
                    "optional",
                    "SigLevel = PackageOptional\nSigLevel = PackageTrustAll\n\
                     SigLevel = DatabaseRequired\nSigLevel = DatabaseTrustAll\n",
                ),
                (
                    "trusted",
                    "SigLevel = PackageRequired\nSigLevel = PackageTrustedOnly\n\
                     SigLevel = DatabaseRequired\nSigLevel = DatabaseTrustAll\n",
                ),
            ],
        ))
        .unwrap();
        // The global level trusts all keys: not verified, though required.
        assert_eq!(sig(&order, "inherits").package.check, SigCheck::Required);
        assert!(!order.packages_verified(&repo("inherits")));
        // A repository's own `Optional` replaces the global `Required`.
        assert_eq!(sig(&order, "optional").package.check, SigCheck::Optional);
        assert!(!order.packages_verified(&repo("optional")));
        // Its own `TrustedOnly` makes it verified; its database keeps `TrustAll`.
        assert!(order.packages_verified(&repo("trusted")));
        assert_eq!(sig(&order, "trusted").database.trust, SigTrust::TrustAll);
    }

    #[test]
    fn the_verified_repositories_are_the_required_and_trusted_only_ones_in_order() {
        let order = RepoOrder::parse(&sig_dump(
            "SigLevel = Required DatabaseOptional\n",
            &[
                ("core", ""),
                ("optional", "SigLevel = Optional\n"),
                ("trustall", "SigLevel = Required TrustAll\n"),
                ("bad", "SigLevel = Bogus\n"),
                ("extra", ""),
            ],
        ))
        .unwrap();
        let names: Vec<String> = order
            .verified_repos()
            .iter()
            .map(|repo| repo.as_str().to_string())
            .collect();
        assert_eq!(names, ["core", "extra"]);
    }

    #[test]
    fn a_repository_can_be_stricter_or_looser_than_the_global_level() {
        let global_optional = "SigLevel = Optional\n";
        let order = RepoOrder::parse(&sig_dump(
            global_optional,
            &[("loose", ""), ("strict", "SigLevel = Required\n")],
        ))
        .unwrap();
        assert!(!order.packages_verified(&repo("loose")));
        assert!(order.packages_verified(&repo("strict")));
        let order = RepoOrder::parse(&sig_dump(
            "SigLevel = Required\n",
            &[("strict", ""), ("loose", "SigLevel = Optional\n")],
        ))
        .unwrap();
        assert!(order.packages_verified(&repo("strict")));
        assert!(!order.packages_verified(&repo("loose")));
        // A repository that only changes one setting leaves the others
        // alone: no trust token means the global trust.
        let order = RepoOrder::parse(&sig_dump(
            "SigLevel = Required TrustAll\n",
            &[("partial", "SigLevel = PackageRequired\n")],
        ))
        .unwrap();
        assert_eq!(sig(&order, "partial").package.trust, SigTrust::TrustAll);
        assert!(!order.packages_verified(&repo("partial")));
    }

    #[test]
    fn package_and_database_prefixes_touch_their_own_setting() {
        let order = RepoOrder::parse(&sig_dump(
            "",
            &[
                ("db-optional", "SigLevel = DatabaseOptional\n"),
                ("db-never", "SigLevel = DatabaseNever\n"),
                ("db-trustall", "SigLevel = DatabaseTrustAll\n"),
                ("pkg-optional", "SigLevel = PackageOptional\n"),
                ("both-optional", "SigLevel = Optional\n"),
                ("both-never", "SigLevel = Never\n"),
                ("both-trustall", "SigLevel = TrustAll\n"),
            ],
        ))
        .unwrap();
        // A database setting never reaches the packages.
        for name in ["db-optional", "db-never", "db-trustall"] {
            assert!(order.packages_verified(&repo(name)), "{name}");
        }
        // The same words for packages, or for both, do.
        for name in [
            "pkg-optional",
            "both-optional",
            "both-never",
            "both-trustall",
        ] {
            assert!(!order.packages_verified(&repo(name)), "{name}");
        }
        assert_eq!(sig(&order, "db-never").database.check, SigCheck::Never);
        assert_eq!(sig(&order, "both-never").database.check, SigCheck::Never);
        assert_eq!(
            sig(&order, "pkg-optional").database,
            SigPolicy::DEFAULT.database
        );
    }

    #[test]
    fn optional_never_and_trust_all_are_not_verified() {
        for (value, verified) in [
            ("PackageRequired", true),
            ("PackageRequired PackageTrustedOnly", true),
            ("Required", true),
            ("PackageOptional", false),
            ("PackageOptional PackageTrustedOnly", false),
            ("PackageNever", false),
            ("PackageNever PackageTrustedOnly", false),
            ("PackageRequired PackageTrustAll", false),
            ("Required TrustAll", false),
            // A later token replaces an earlier one of its setting.
            ("PackageOptional PackageRequired", true),
            ("PackageRequired PackageOptional", false),
            ("PackageTrustAll PackageTrustedOnly", true),
            ("PackageTrustedOnly PackageTrustAll", false),
            ("Never Required", true),
        ] {
            let order =
                RepoOrder::parse(&sig_dump(&format!("SigLevel = {value}\n"), &[("core", "")]))
                    .unwrap();
            assert_eq!(order.packages_verified(&repo("core")), verified, "{value}");
        }
        // Lines add up as tokens in one line do.
        let order = RepoOrder::parse(&sig_dump(
            "SigLevel = PackageOptional\nSigLevel = PackageRequired\n",
            &[("core", "")],
        ))
        .unwrap();
        assert!(order.packages_verified(&repo("core")));
        // The predicate alone, on the typed value.
        let optional = SigPolicy {
            package: SigRule {
                check: SigCheck::Optional,
                trust: SigTrust::TrustedOnly,
            },
            ..SigPolicy::DEFAULT
        };
        assert!(!optional.packages_verified());
        assert!(SigPolicy::DEFAULT.packages_verified());
    }

    /// The level of each repository of `names`, `None` when unknown.
    fn levels(order: &RepoOrder, names: &[&str]) -> Vec<Option<SigPolicy>> {
        names
            .iter()
            .map(|name| order.sig_policy(&repo(name)))
            .collect()
    }

    #[test]
    fn a_level_the_reader_cannot_take_is_unknown_in_its_repository_only() {
        let all = ["a", "bad", "c"];
        for (name, bad) in [
            ("an unknown token", "SigLevel = Mostly\n"),
            ("a known word in another case", "SigLevel = required\n"),
            ("a prefix alone", "SigLevel = Package\n"),
            ("a prefix and a typo", "SigLevel = PackageRequirred\n"),
            ("a bare key", "SigLevel\n"),
            ("an empty value", "SigLevel = \n"),
            ("a bad token among good ones", "SigLevel = Required Bogus\n"),
            (
                "a good token after the bad one",
                "SigLevel = Bogus\nSigLevel = Required\n",
            ),
            (
                "a good line before the bad one",
                "SigLevel = Required\nSigLevel = Bogus\n",
            ),
        ] {
            let order = RepoOrder::parse(&sig_dump(
                "SigLevel = Required\n",
                &[("a", ""), ("bad", bad), ("c", "SigLevel = Optional\n")],
            ))
            .unwrap();
            let levels = levels(&order, &all);
            // The others are intact; the order stays readable.
            assert_eq!(levels[0], Some(SigPolicy::DEFAULT), "{name}");
            assert!(levels[2].is_some_and(|l| !l.packages_verified()), "{name}");
            assert_eq!(levels[1], None, "{name}");
            assert!(!order.packages_verified(&repo("bad")), "{name}");
            assert!(order.packages_verified(&repo("a")), "{name}");
            assert_eq!(order.repos().count(), 3, "{name}");
            assert_eq!(
                order.to_fingerprint_bytes(),
                b"a:15\0bad:15\0c:15",
                "{name}"
            );
        }
        // A repository that is unknown does not take the global level: it
        // stays unknown whatever the global level is.
        let order = RepoOrder::parse(&sig_dump(
            "SigLevel = Required\n",
            &[("bad", "SigLevel = Mostly\n")],
        ))
        .unwrap();
        assert_eq!(order.sig_policy(&repo("bad")), None);
        assert!(!order.packages_verified(&repo("bad")));
    }

    #[test]
    fn a_global_level_the_reader_cannot_take_makes_every_repository_unknown() {
        let order = RepoOrder::parse(&sig_dump(
            "SigLevel = Mostly\n",
            &[
                ("inherits", ""),
                // Even the sections that say all four settings.
                (
                    "explicit",
                    "SigLevel = PackageRequired\nSigLevel = PackageTrustedOnly\n\
                     SigLevel = DatabaseRequired\nSigLevel = DatabaseTrustedOnly\n",
                ),
                ("optional", "SigLevel = Optional\n"),
            ],
        ))
        .unwrap();
        for name in ["inherits", "explicit", "optional"] {
            assert_eq!(order.sig_policy(&repo(name)), None, "{name}");
            assert!(!order.packages_verified(&repo(name)), "{name}");
        }
        // A known token after the bad one in `[options]` restores nothing.
        let order = RepoOrder::parse(&sig_dump(
            "SigLevel = Mostly\nSigLevel = PackageRequired\nSigLevel = PackageTrustedOnly\n",
            &[("core", "")],
        ))
        .unwrap();
        assert!(!order.packages_verified(&repo("core")));
        assert_eq!(order.repos().count(), 1);
    }

    #[test]
    fn the_key_in_another_case_is_still_a_refused_line_and_similar_keys_are_ignored() {
        for (name, options, repo_lines, line) in [
            ("the key in another case", "Siglevel = Required\n", "", 3),
            ("all capitals", "SIGLEVEL = Required\n", "", 3),
            ("a repository's other case", "", "siglevel = Required\n", 4),
        ] {
            let error = RepoOrder::parse(&sig_dump(options, &[("core", repo_lines)])).unwrap_err();
            assert_eq!(error, RepoDumpError::BadLine(line), "{name}");
        }
        // Settings with a similar name are other settings.
        let order = RepoOrder::parse(&sig_dump(
            "LocalFileSigLevel = PackageOptional\nRemoteFileSigLevel = Whatever\n",
            &[("core", "")],
        ))
        .unwrap();
        assert!(order.packages_verified(&repo("core")));
    }

    #[test]
    fn the_token_of_an_unknown_level_is_never_shown_or_kept() {
        let token = "Secret-Token-7f3a";
        let order = RepoOrder::parse(&sig_dump(
            &format!("SigLevel = {token}\n"),
            &[("core", &format!("SigLevel = {token}\n"))],
        ))
        .unwrap();
        assert!(!format!("{order:?}").contains(token));
        assert!(!order
            .to_fingerprint_bytes()
            .windows(token.len())
            .any(|w| w == token.as_bytes()));
        // The refusals that remain name a line, never the value.
        let error = RepoOrder::parse(&sig_dump(&format!("Siglevel = {token}\n"), &[])).unwrap_err();
        assert_eq!(error, RepoDumpError::BadLine(3));
        assert!(!format!("{error:?}").contains(token));
    }

    #[test]
    fn the_signature_level_does_not_change_the_fingerprint() {
        // The fingerprint is the order and the usage, as before.
        let strict = RepoOrder::parse(&sig_dump("SigLevel = Required\n", &[("core", "")])).unwrap();
        let loose = RepoOrder::parse(&sig_dump("SigLevel = Optional\n", &[("core", "")])).unwrap();
        assert_eq!(strict.to_fingerprint_bytes(), b"core:15");
        assert_eq!(strict.to_fingerprint_bytes(), loose.to_fingerprint_bytes());
    }

    #[cfg(feature = "net")]
    #[test]
    fn servers_are_kept_per_repository_in_order_and_never_shown() {
        let dump = b"[options]\nArchitecture = x86_64\n\
            [core]\nServer = https://mirror-user:hunter2@a.example.org/core\n\
            SigLevel = Required\nServer = file:///srv/core\n\
            [extra]\nUsage = Search\n";
        let order = RepoOrder::parse(dump).unwrap();
        let servers: Vec<&str> = order
            .servers(&repo("core"))
            .iter()
            .map(MirrorServer::as_str)
            .collect();
        assert_eq!(
            servers,
            [
                "https://mirror-user:hunter2@a.example.org/core",
                "file:///srv/core"
            ]
        );
        assert!(order.servers(&repo("extra")).is_empty());
        assert!(order.servers(&repo("multilib")).is_empty());
        let shown = format!("{order:?}");
        assert!(
            !shown.contains("hunter2") && !shown.contains("example.org"),
            "{shown}"
        );
        assert!(order.usage(&repo("core")).unwrap().serves_sync());
        assert!(!order.usage(&repo("extra")).unwrap().serves_sync());
    }
}
