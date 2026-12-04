//! The stage program's own calls (`docs/privileged-helper.md` sections
//! 9.3 and 9.4): a closed list, each a fixed program, fixed options, a
//! fixed environment set whole, and operands that are fixed paths, checked
//! names or the plan's https URL after `--`. Nothing here is a shell.

use super::plan::HttpsUrl;
use super::BUILD_UID;
use crate::ident::{GitObjectId, GitRef, PackageFileName, PackageName, RefName};

/// The programs the stage runs, at their fixed paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    PacmanKey,
    Sysusers,
    Pacman,
    Curl,
    Git,
    Makepkg,
}

impl Program {
    pub const fn path(self) -> &'static str {
        match self {
            Self::PacmanKey => "/usr/bin/pacman-key",
            Self::Sysusers => "/usr/bin/systemd-sysusers",
            Self::Pacman => "/usr/bin/pacman",
            Self::Curl => "/usr/bin/curl",
            Self::Git => "/usr/bin/git",
            Self::Makepkg => "/usr/bin/makepkg",
        }
    }
}

/// Who runs it: container root, or the build account (`aurbuild`, uid
/// and gid [`BUILD_UID`]), dropped to with no capability, the stage's
/// seccomp filter and its rlimits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum User {
    Root,
    Build,
}

/// What becomes of its standard output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// The container's own (the scope's journal); never read.
    Inherit,
    /// Read through a pipe the stage owns, at most this many bytes: more
    /// fails the call.
    Capture(u64),
}

/// One call, made by the builders below only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub program: Program,
    pub args: Vec<String>,
    pub user: User,
    pub env: Vec<(&'static str, String)>,
    pub cwd: &'static str,
    pub output: Output,
}

impl Call {
    fn new(program: Program, user: User, env: Vec<(&'static str, String)>) -> Self {
        Self {
            program,
            args: Vec::new(),
            user,
            env,
            cwd: "/",
            output: Output::Inherit,
        }
    }

    fn args<I: IntoIterator<Item = S>, S: Into<String>>(mut self, args: I) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    fn at(mut self, cwd: &'static str) -> Self {
        self.cwd = cwd;
        self
    }

    fn capture(mut self, max: u64) -> Self {
        self.output = Output::Capture(max);
        self
    }

    /// The whole argv, the program first.
    pub fn argv(&self) -> Vec<String> {
        let mut argv = vec![self.program.path().to_string()];
        argv.extend(self.args.iter().cloned());
        argv
    }
}

/// The build account's home and scratch places.
pub const HOME: &str = "/build/home";
pub const FETCH_DIR: &str = "/build/fetch";
/// `Fetch`'s bare repositories, one per `-git` source.
pub const GIT_DIR: &str = "/build/git";
pub const RECIPE_DIR: &str = "/build/recipe";
pub const WORK_DIR: &str = "/build/work";
pub const SRCDEST: &str = "/build/srcdest";
pub const PKGDEST: &str = "/build/out";
pub const SRCPKGDEST: &str = "/build/srcpkg";
pub const LOGDEST: &str = "/build/log";
pub const GNUPGHOME: &str = "/build/gnupg";

/// The sysusers fragment `Init` writes and applies.
pub const SYSUSERS_FILE: &str = "/etc/sysusers.d/hyprnux-aurbuild.conf";

/// Container root's environment.
fn root_env() -> Vec<(&'static str, String)> {
    vec![
        ("PATH", "/usr/bin".into()),
        ("LC_ALL", "C.UTF-8".into()),
        ("HOME", "/root".into()),
    ]
}

/// `Fetch`'s environment as the build account: no proxy, no git
/// configuration but the command line's, https only, no prompt.
pub fn fetch_env() -> Vec<(&'static str, String)> {
    vec![
        ("PATH", "/usr/bin".into()),
        ("LC_ALL", "C.UTF-8".into()),
        ("HOME", HOME.into()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
        ("GIT_ALLOW_PROTOCOL", "https".into()),
    ]
}

/// makepkg's environment, set whole (section 9.3, `Build(n)` step 6);
/// `Evaluate` gets the same with one job.
pub fn makepkg_env(jobs: u32) -> Vec<(&'static str, String)> {
    vec![
        ("PATH", "/usr/bin".into()),
        ("HOME", HOME.into()),
        ("LC_ALL", "C.UTF-8".into()),
        ("BUILDDIR", WORK_DIR.into()),
        ("SRCDEST", SRCDEST.into()),
        ("PKGDEST", PKGDEST.into()),
        ("SRCPKGDEST", SRCPKGDEST.into()),
        ("LOGDEST", LOGDEST.into()),
        ("PKGEXT", ".pkg.tar.zst".into()),
        ("GNUPGHOME", GNUPGHOME.into()),
        ("PACKAGER", "Hyprnux Store local build".into()),
        ("MAKEFLAGS", format!("-j{jobs}")),
    ]
}

/// The build account's git environment in `Build`: `/etc/gitconfig`
/// (written by container root) holds the rules.
fn build_git_env() -> Vec<(&'static str, String)> {
    vec![
        ("PATH", "/usr/bin".into()),
        ("LC_ALL", "C.UTF-8".into()),
        ("HOME", HOME.into()),
        ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
    ]
}

// --- Init ---------------------------------------------------------------

pub fn pacman_key_init() -> Call {
    Call::new(Program::PacmanKey, User::Root, root_env()).args(["--init"])
}

pub fn pacman_key_populate() -> Call {
    Call::new(Program::PacmanKey, User::Root, root_env()).args(["--populate", "archlinux"])
}

pub fn sysusers() -> Call {
    Call::new(Program::Sysusers, User::Root, root_env()).args([SYSUSERS_FILE])
}

/// The build account's name, in the base's `/etc/passwd` and `/etc/group`.
pub const BUILD_ACCOUNT: &str = "aurbuild";
const BUILD_GECOS: &str = "Hyprnux AUR build";
const BUILD_SHELL: &str = "/usr/bin/nologin";

/// The fragment: the group `aurbuild` of gid [`BUILD_UID`] first, then the
/// user `aurbuild`, uid [`BUILD_UID`] in that group, locked, `nologin`.
pub fn sysusers_fragment() -> String {
    format!(
        "g {BUILD_ACCOUNT} {BUILD_UID}\n\
         u! {BUILD_ACCOUNT} {BUILD_UID}:{BUILD_ACCOUNT} \"{BUILD_GECOS}\" {HOME} {BUILD_SHELL}\n"
    )
}

/// The build account's one line in the base's `/etc/passwd` once `Init`
/// ran, without its newline.
pub fn passwd_line() -> String {
    format!("{BUILD_ACCOUNT}:x:{BUILD_UID}:{BUILD_UID}:{BUILD_GECOS}:{HOME}:{BUILD_SHELL}")
}

/// The build account's one line in the base's `/etc/group` once `Init`
/// ran, without its newline.
pub fn group_line() -> String {
    format!("{BUILD_ACCOUNT}:x:{BUILD_UID}:")
}

// --- Prep and Build's AUR dependencies ----------------------------------

pub fn pacman_sync(packages: &[PackageName]) -> Call {
    Call::new(Program::Pacman, User::Root, root_env())
        .args([
            "--noconfirm",
            "--noprogressbar",
            "-S",
            "--needed",
            "--asdeps",
            "--",
        ])
        .args(packages.iter().map(|name| name.as_str().to_string()))
}

/// Where `Build` finds the AUR dependencies' packages.
pub const AURDEPS: &str = "/hyprnux/aurdeps";

pub fn pacman_aur_deps(files: &[PackageFileName]) -> Call {
    Call::new(Program::Pacman, User::Root, root_env())
        .args(["--noconfirm", "--noprogressbar", "-U", "--asdeps", "--"])
        .args(
            files
                .iter()
                .map(|file| format!("{AURDEPS}/{}", file.as_str())),
        )
}

// --- Fetch --------------------------------------------------------------

/// A tarball's download: `-q` first (no `.curlrc`), https only on every
/// hop, at most 2 GiB.
pub fn curl(index: u32, url: &HttpsUrl) -> Call {
    Call::new(Program::Curl, User::Build, fetch_env())
        .at(HOME)
        .args([
            "-q",
            "--globoff",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--tlsv1.2",
            "--fail",
            "--location",
            "--max-redirs",
            "10",
            "--max-filesize",
            "2147483648",
            "--connect-timeout",
            "30",
            "--speed-limit",
            "1024",
            "--speed-time",
            "120",
            "--no-progress-meter",
            "--output",
        ])
        .args([
            format!("{FETCH_DIR}/file-{index}"),
            "--".into(),
            url.as_str().into(),
        ])
}

/// Every git call of `Fetch` carries these.
pub const GIT_FETCH_CONFIG: [&str; 14] = [
    "-c",
    "protocol.allow=never",
    "-c",
    "protocol.https.allow=always",
    "-c",
    "http.followRedirects=false",
    "-c",
    "transfer.fsckObjects=true",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "submodule.recurse=false",
    "-c",
    "credential.helper=",
];

/// The bare repository a `-git` source is fetched into.
pub fn fetch_repo(index: u32) -> String {
    format!("{GIT_DIR}/repo-{index}")
}

/// The ref the fetch writes.
pub const FETCHED: &str = "refs/hyprnux/fetched";

fn git_fetch_call(repo: Option<&str>) -> Call {
    let call = Call::new(Program::Git, User::Build, fetch_env())
        .at(HOME)
        .args(GIT_FETCH_CONFIG);
    match repo {
        Some(repo) => call.args([format!("--git-dir={repo}")]),
        None => call,
    }
}

pub fn git_init_fetch_repo(index: u32) -> Call {
    git_fetch_call(None).args(["init", "--quiet", "--bare", &fetch_repo(index)])
}

/// What a fragment fetches (section 9.4, step 3.2).
pub fn fetch_refspec(fragment: &GitRef) -> String {
    let from = match fragment {
        GitRef::Default => "HEAD".to_string(),
        GitRef::Branch(branch) => format!("refs/heads/{}", branch.as_str()),
        GitRef::Tag(tag) => format!("refs/tags/{}", tag.as_str()),
        GitRef::Commit(commit) => commit.to_hex(),
    };
    format!("+{from}:{FETCHED}")
}

pub fn git_fetch(index: u32, url: &HttpsUrl, fragment: &GitRef) -> Call {
    git_fetch_call(Some(&fetch_repo(index))).args([
        "fetch".to_string(),
        "--quiet".into(),
        "--tags".into(),
        "--no-recurse-submodules".into(),
        "--".into(),
        url.as_str().into(),
        fetch_refspec(fragment),
    ])
}

/// The most bytes of a `rev-parse` answer.
pub const OBJECT_OUTPUT_MAX: u64 = 128;
/// The most bytes of a ref listing.
pub const REFS_OUTPUT_MAX: u64 = 1 << 20;

/// `rev-parse --verify` of `spec` in the fetch repository.
pub fn git_fetch_rev_parse(index: u32, spec: &str) -> Call {
    git_fetch_call(Some(&fetch_repo(index)))
        .args(["rev-parse", "--verify", "--end-of-options", spec])
        .capture(OBJECT_OUTPUT_MAX)
}

/// The tags merged into the fetched commit.
pub fn git_merged_tags(index: u32, commit: &GitObjectId) -> Call {
    git_fetch_call(Some(&fetch_repo(index)))
        .args([
            "for-each-ref".to_string(),
            "--format=%(refname)".into(),
            format!("--merged={}", commit.to_hex()),
            "refs/tags".into(),
        ])
        .capture(REFS_OUTPUT_MAX)
}

pub fn git_bundle(index: u32, tags: &[String]) -> Call {
    git_fetch_call(Some(&fetch_repo(index)))
        .args([
            "bundle".to_string(),
            "create".into(),
            "--quiet".into(),
            format!("{FETCH_DIR}/bundle-{index}"),
            FETCHED.into(),
        ])
        .args(tags.iter().cloned())
}

// --- Build's pinned mirror ----------------------------------------------

/// `/etc/gitconfig` in `Build` (MUST a): no transport but local files,
/// no redirect, objects checked, no hook, no submodule, no credential.
pub const BUILD_GITCONFIG: &str = "[protocol]\n\
    \tallow = never\n\
    [protocol \"file\"]\n\
    \tallow = always\n\
    [http]\n\
    \tfollowRedirects = false\n\
    [transfer]\n\
    \tfsckObjects = true\n\
    [core]\n\
    \thooksPath = /dev/null\n\
    [submodule]\n\
    \trecurse = false\n\
    [credential]\n\
    \thelper =\n";

/// MUST i: every download agent is `/usr/bin/false`.
pub const NODOWNLOAD_CONF: &str = "/etc/makepkg.conf.d/hyprnux-nodownload.conf";
pub const NODOWNLOAD: &str = "DLAGENTS=('file::/usr/bin/false'\n\
    \x20         'ftp::/usr/bin/false'\n\
    \x20         'http::/usr/bin/false'\n\
    \x20         'https::/usr/bin/false'\n\
    \x20         'rsync::/usr/bin/false'\n\
    \x20         'scp::/usr/bin/false')\n";

/// No `-debug` package: the build exports the recipe's packages only (a
/// recipe's own `options=(debug)` still wins, and root then leaves its
/// `-debug` package out).
pub const NODEBUG_CONF: &str = "/etc/makepkg.conf.d/hyprnux-nodebug.conf";
pub const NODEBUG: &str = "OPTIONS+=(!debug)\n";

/// The branch a mirror holds: the fragment's, or `main`.
pub fn mirror_branch(fragment: &GitRef) -> String {
    match fragment {
        GitRef::Branch(branch) => branch.as_str().to_string(),
        _ => "main".to_string(),
    }
}

/// What makepkg checks out in the clone of the mirror, as the mirror
/// names it: `HEAD` (no fragment), the branch, the tag, or the commit.
pub fn checkout_spec(fragment: &GitRef) -> String {
    match fragment {
        GitRef::Default => "HEAD".to_string(),
        GitRef::Branch(branch) => format!("refs/heads/{}", branch.as_str()),
        GitRef::Tag(tag) => format!("refs/tags/{}", tag.as_str()),
        GitRef::Commit(commit) => commit.to_hex(),
    }
}

pub fn mirror(dir: &str) -> String {
    format!("{SRCDEST}/{dir}")
}

fn mirror_call(dir: &str) -> Call {
    Call::new(Program::Git, User::Build, build_git_env())
        .at(HOME)
        .args([format!("--git-dir={}", mirror(dir))])
}

pub fn git_init_mirror(dir: &str) -> Call {
    Call::new(Program::Git, User::Build, build_git_env())
        .at(HOME)
        .args(["init", "--quiet", "--bare", &mirror(dir)])
}

/// The bundle root copied out of `Fetch`, bound at `/hyprnux/src`.
pub fn bundle(index: u32) -> String {
    format!("/hyprnux/src/bundle-{index}")
}

pub fn git_fetch_bundle(dir: &str, index: u32, branch: &str) -> Call {
    mirror_call(dir).args([
        "fetch".to_string(),
        "--quiet".into(),
        "--no-recurse-submodules".into(),
        "--".into(),
        bundle(index),
        format!("{FETCHED}:refs/heads/{branch}"),
        "refs/tags/*:refs/tags/*".into(),
    ])
}

pub fn git_set_head(dir: &str, branch: &str) -> Call {
    mirror_call(dir).args([
        "symbolic-ref".to_string(),
        "HEAD".into(),
        format!("refs/heads/{branch}"),
    ])
}

pub fn git_set_origin(dir: &str, url: &HttpsUrl) -> Call {
    mirror_call(dir).args(["config", "remote.origin.url", url.as_str()])
}

pub fn git_mirror_refs(dir: &str) -> Call {
    mirror_call(dir)
        .args(["for-each-ref", "--format=%(refname)"])
        .capture(REFS_OUTPUT_MAX)
}

/// The refs that are not ancestors of the pin.
pub fn git_mirror_unmerged(dir: &str, commit: &GitObjectId) -> Call {
    mirror_call(dir)
        .args([
            "for-each-ref".to_string(),
            "--format=%(refname)".into(),
            format!("--no-merged={}", commit.to_hex()),
        ])
        .capture(REFS_OUTPUT_MAX)
}

pub fn git_mirror_head(dir: &str) -> Call {
    mirror_call(dir)
        .args(["symbolic-ref", "HEAD"])
        .capture(REFS_OUTPUT_MAX)
}

pub fn git_mirror_rev_parse(dir: &str, spec: &str) -> Call {
    mirror_call(dir)
        .args(["rev-parse", "--verify", "--end-of-options", spec])
        .capture(OBJECT_OUTPUT_MAX)
}

// --- makepkg ------------------------------------------------------------

/// `.SRCINFO`'s cap, as root reads it.
pub const SRCINFO_MAX: u64 = 256 << 10;

pub fn makepkg_printsrcinfo() -> Call {
    Call::new(Program::Makepkg, User::Build, makepkg_env(1))
        .at(RECIPE_DIR)
        .args(["--printsrcinfo"])
        .capture(SRCINFO_MAX)
}

/// MUST i: `--holdver` always; never `--skipinteg`, `--skipchecksums`,
/// `--skippgpcheck`, `--nodeps`, `--syncdeps`, `--install`, `--rmdeps`
/// or `--noextract`. `--ignorearch` only when the plan says so: the
/// sources stay the x86_64 ones root checked.
pub fn makepkg_build(jobs: u32, ignore_arch: bool) -> Call {
    let call = Call::new(Program::Makepkg, User::Build, makepkg_env(jobs))
        .at(RECIPE_DIR)
        .args(["--noconfirm", "--nocheck", "--noprogressbar", "--holdver"]);
    if ignore_arch {
        call.args(["--ignorearch"])
    } else {
        call
    }
}

/// A tag ref as the remote named it: `refs/tags/<RefName>`.
pub fn tag_ref(line: &str) -> Option<String> {
    let name: RefName = line.strip_prefix("refs/tags/")?.parse().ok()?;
    Some(format!("refs/tags/{}", name.as_str()))
}

#[cfg(test)]
mod tests;
