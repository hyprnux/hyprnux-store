//! The protected packages (`docs/privileged-helper.md` section 5.4): the
//! packages no transaction of the helper may remove, or take from a
//! repository outside their group.
//!
//! **The list.** One fixed file shipped with the helper,
//! [`PROTECTED_LIST`], with no `/etc` override. [`ProtectedList::load`]
//! opens its folder from `/` one part at a time
//! ([`HelperRoot::open_dir`]), then the file by `openat` with `O_NOFOLLOW`
//! from that folder's descriptor, and holds each folder and the file, on
//! their `fstat`, to `hyprnux-policy`'s owner and write-bit rule. The file is
//! read with a size bound ([`LIST_MAX`]) as strict JSON, version 1: an
//! unknown field, a key twice, a name that does not parse or a package in
//! two groups refuses it. A list that cannot be used refuses every
//! transaction ([`Unusable`], `unsafe_install`).
//!
//! **The verdict.** [`verdict`] is pure: it reads a resolved plan
//! ([`ResolvedPlan`]) and names the first protected package it would
//! remove or take from elsewhere, with its route ([`Route`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use hyprnux_policy::{owned_and_not_writable, Untrusted};
use rustix::fs::{FileType, Mode, OFlags};
use rustix::io::Errno;
use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde::Deserialize;

use super::protocol::{Detail, Reason, Refusal, RefusalCode, Route};
use super::root::{DirRefused, HelperRoot};
use crate::ident::{PackageName, RepoName, RepoPkg};

/// The list's path on the system.
pub const PROTECTED_LIST: &str = "/usr/lib/hyprnux-store/protected-packages.json";

/// Its folder, and its name in that folder.
const LIST_DIR: &str = "/usr/lib/hyprnux-store";
const LIST_NAME: &str = "protected-packages.json";

/// The largest list read, in bytes.
pub const LIST_MAX: u64 = 64 * 1024;

/// The most groups, repositories in a group, and packages in all.
pub const GROUPS_MAX: usize = 16;
pub const GROUP_REPOS_MAX: usize = 64;
pub const PACKAGES_MAX: usize = 1024;

/// The longest group name: `[A-Z][A-Z0-9_]*`.
pub const GROUP_NAME_MAX: usize = 32;

/// Why the list cannot be used. Any of these refuses every transaction.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unusable {
    #[error(transparent)]
    Dir(DirRefused),
    #[error("{0}: no such file")]
    Missing(PathBuf),
    #[error("{0}: a symbolic link")]
    Symlink(PathBuf),
    #[error("{0}: not a regular file")]
    NotARegularFile(PathBuf),
    #[error("{0}: {1}")]
    Untrusted(PathBuf, Untrusted),
    #[error("{0}: larger than {LIST_MAX} bytes")]
    TooLarge(PathBuf),
    #[error("{0}: error {1}")]
    Io(PathBuf, i32),
    #[error("not a protected list of version 1: {0}")]
    Content(String),
}

impl Unusable {
    /// `refused unsafe_install`, exit 10.
    pub fn refusal(&self) -> Refusal {
        Refusal {
            code: RefusalCode::UnsafeInstall,
            detail: Detail {
                reason: Some(Reason::ProtectedList),
                ..Detail::default()
            },
        }
    }
}

/// The list, read and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedList {
    /// Each group's name and repositories, in the file's order.
    groups: Vec<(String, BTreeSet<RepoName>)>,
    /// Each protected package and the index of its group.
    packages: BTreeMap<PackageName, usize>,
}

/// The file as written: closed objects only.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListFile {
    version: u32,
    repo_groups: UniqueMap<Vec<String>>,
    packages: UniqueMap<Vec<String>>,
}

/// A JSON object whose keys are kept in order, refused when a key comes
/// twice (a plain map would keep the last one) or when there are more than
/// [`GROUPS_MAX`].
struct UniqueMap<V>(Vec<(String, V)>);

impl<'de, V: Deserialize<'de>> Deserialize<'de> for UniqueMap<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries<V>(PhantomData<V>);

        impl<'de, V: Deserialize<'de>> Visitor<'de> for Entries<V> {
            type Value = UniqueMap<V>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "an object of at most {GROUPS_MAX} keys, none twice")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries: Vec<(String, V)> = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    if entries.iter().any(|(known, _)| *known == key) {
                        return Err(de::Error::custom(format!("the key {key:?} twice")));
                    }
                    if entries.len() == GROUPS_MAX {
                        return Err(de::Error::custom("too many groups"));
                    }
                    entries.push((key, map.next_value()?));
                }
                Ok(UniqueMap(entries))
            }
        }

        deserializer.deserialize_map(Entries(PhantomData))
    }
}

impl ProtectedList {
    /// Reads [`PROTECTED_LIST`] under `root`, by descriptor, checked at
    /// every step.
    pub fn load(root: &HelperRoot) -> Result<Self, Unusable> {
        let dir = root.open_dir(Path::new(LIST_DIR)).map_err(Unusable::Dir)?;
        let here = root.base().join(&PROTECTED_LIST[1..]);
        let flags =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
        let fd =
            rustix::fs::openat(&dir, LIST_NAME, flags, Mode::empty()).map_err(
                |errno| match errno {
                    Errno::NOENT => Unusable::Missing(here.clone()),
                    Errno::LOOP => Unusable::Symlink(here.clone()),
                    errno => Unusable::Io(here.clone(), errno.raw_os_error()),
                },
            )?;
        let stat =
            rustix::fs::fstat(&fd).map_err(|e| Unusable::Io(here.clone(), e.raw_os_error()))?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(Unusable::NotARegularFile(here));
        }
        owned_and_not_writable(&stat, root.owner())
            .map_err(|why| Unusable::Untrusted(here.clone(), why))?;
        if stat.st_size < 0 || stat.st_size as u64 > LIST_MAX {
            return Err(Unusable::TooLarge(here));
        }
        // At most one byte past the bound: a file that grew since the
        // `fstat` is refused too.
        let mut bytes = Vec::new();
        File::from(fd)
            .take(LIST_MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| Unusable::Io(here.clone(), e.raw_os_error().unwrap_or(0)))?;
        if bytes.len() as u64 > LIST_MAX {
            return Err(Unusable::TooLarge(here));
        }
        Self::parse(&bytes)
    }

    /// The list from its bytes: strict JSON, version 1, every name parsed.
    pub fn parse(bytes: &[u8]) -> Result<Self, Unusable> {
        let content = |why: String| Unusable::Content(why);
        let file: ListFile = serde_json::from_slice(bytes).map_err(|e| content(e.to_string()))?;
        if file.version != 1 {
            return Err(content(format!("version {}", file.version)));
        }
        let mut groups: Vec<(String, BTreeSet<RepoName>)> = Vec::new();
        for (name, repos) in file.repo_groups.0 {
            if !is_group_name(&name) {
                return Err(content(format!("the group name {name:?}")));
            }
            if repos.is_empty() || repos.len() > GROUP_REPOS_MAX {
                return Err(content(format!(
                    "group {name}: {} repositories",
                    repos.len()
                )));
            }
            let mut set = BTreeSet::new();
            for repo in repos {
                let parsed: RepoName = repo
                    .parse()
                    .map_err(|_| content(format!("group {name}: the repository {repo:?}")))?;
                if !set.insert(parsed) {
                    return Err(content(format!("group {name}: {repo} twice")));
                }
            }
            groups.push((name, set));
        }
        let mut packages = BTreeMap::new();
        for (group, names) in file.packages.0 {
            let index = groups
                .iter()
                .position(|(known, _)| *known == group)
                .ok_or_else(|| content(format!("packages of the unknown group {group:?}")))?;
            for name in names {
                let parsed: PackageName = name
                    .parse()
                    .map_err(|_| content(format!("group {group}: the package {name:?}")))?;
                if packages.insert(parsed, index).is_some() {
                    return Err(content(format!("the package {name} twice")));
                }
                if packages.len() > PACKAGES_MAX {
                    return Err(content(format!("more than {PACKAGES_MAX} packages")));
                }
            }
        }
        Ok(Self { groups, packages })
    }

    /// Whether `name` is protected.
    pub fn is_protected(&self, name: &PackageName) -> bool {
        self.packages.contains_key(name)
    }

    /// Whether `pkg` may come from its repository: always for a package not
    /// on the list, else only from a repository of its group.
    pub fn allows(&self, pkg: &RepoPkg) -> bool {
        match self.packages.get(pkg.name()) {
            None => true,
            Some(&group) => self.groups[group].1.contains(pkg.repo()),
        }
    }

    /// Whether `repo` is one of `group`'s repositories: the AUR build's
    /// base tree takes every package from the `ARCH` group's.
    pub fn group_has(&self, group: &str, repo: &RepoName) -> bool {
        self.groups
            .iter()
            .any(|(name, repos)| name == group && repos.contains(repo))
    }
}

/// `[A-Z][A-Z0-9_]*`, at most [`GROUP_NAME_MAX`] bytes.
fn is_group_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_uppercase())
        && name.len() <= GROUP_NAME_MAX
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// `:: Replace <old> with <repo>/<new>` in the download transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    pub old: PackageName,
    pub new: RepoPkg,
}

/// What a transaction would do, as the helper resolved it itself. Each
/// field is what one of its own transcripts showed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedPlan {
    /// `remove`: the packages the request names.
    pub removed_targets: Vec<PackageName>,
    /// `remove`: the whole `-Rsp` (or `-Rp`) list, the targets and what
    /// goes with them.
    pub removals: Vec<PackageName>,
    /// `sysupgrade` and `install`: each line of the root plan, `%r/%n`.
    pub lines: Vec<RepoPkg>,
    /// The replacements the download transcript showed.
    pub replacements: Vec<Replacement>,
    /// The installed packages a conflict in the download transcript would
    /// remove.
    pub conflicts: Vec<PackageName>,
}

/// A protected package the plan would remove, or take from a repository
/// outside its group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Protected {
    pub name: PackageName,
    pub route: Route,
}

impl Protected {
    /// `refused protected`, exit 5, naming the package and the route.
    pub fn refusal(&self) -> Refusal {
        Refusal {
            code: RefusalCode::Protected,
            detail: Detail {
                name: Some(self.name.clone()),
                route: Some(self.route),
                ..Detail::default()
            },
        }
    }
}

/// The first protected package `plan` would remove or take from elsewhere,
/// in this order: a removal asked for, a package removed with it, a
/// replacement, a conflict, then a plan line (or a replacing package) from a
/// repository outside the package's group. An update of a protected package
/// from a repository of its group passes.
pub fn verdict(list: &ProtectedList, plan: &ResolvedPlan) -> Result<(), Protected> {
    let protected = |name: &PackageName, route| {
        list.is_protected(name).then(|| Protected {
            name: name.clone(),
            route,
        })
    };
    let removed = plan
        .removed_targets
        .iter()
        .map(|name| (name, Route::Direct))
        .chain(plan.removals.iter().map(|name| (name, Route::Dependency)))
        .chain(
            plan.replacements
                .iter()
                .map(|r| (&r.old, Route::Replacement)),
        )
        .chain(plan.conflicts.iter().map(|name| (name, Route::Conflict)));
    for (name, route) in removed {
        if let Some(found) = protected(name, route) {
            return Err(found);
        }
    }
    let incoming = plan
        .lines
        .iter()
        .chain(plan.replacements.iter().map(|r| &r.new));
    for pkg in incoming {
        if !list.allows(pkg) {
            return Err(Protected {
                name: pkg.name().clone(),
                route: Route::OtherRepository,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Scratch;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    const SHIPPED: &[u8] = include_bytes!("../../data/helper/protected-packages.json");

    fn shipped() -> ProtectedList {
        ProtectedList::parse(SHIPPED).unwrap()
    }

    fn name(text: &str) -> PackageName {
        text.parse().unwrap()
    }

    fn pkg(text: &str) -> RepoPkg {
        text.parse().unwrap()
    }

    fn names(texts: &[&str]) -> Vec<PackageName> {
        texts.iter().map(|t| name(t)).collect()
    }

    fn refused(name_: &str, route: Route) -> Result<(), Protected> {
        Err(Protected {
            name: name(name_),
            route,
        })
    }

    /// The shipped file is the list the design writes down, entry for
    /// entry.
    #[test]
    fn the_shipped_list_is_the_documented_one() {
        let doc = include_str!("../../docs/privileged-helper.md");
        let section = &doc[doc.find("### 5.4 Protected packages").unwrap()..];
        let start = section.find("```json\n").unwrap() + "```json\n".len();
        let block = &section[start..start + section[start..].find("```").unwrap()];
        assert_eq!(ProtectedList::parse(block.as_bytes()).unwrap(), shipped());
        let list = shipped();
        assert_eq!(list.packages.len(), 27 + 14);
        for protected in [
            "pacman",
            "glibc",
            "linux",
            "hyprnux-time-gating",
            "hyprnux-store",
            "hyprnux-firstboot",
            "hyprnux-keyring",
            "hyprnux-mirrorlist",
        ] {
            assert!(list.is_protected(&name(protected)), "{protected}");
        }
        assert!(!list.is_protected(&name("vlc")));
        assert!(!list.is_protected(&name("linux-lts")));
    }

    #[test]
    fn a_removal_by_each_of_the_four_routes_is_refused() {
        let list = shipped();
        let direct = ResolvedPlan {
            removed_targets: names(&["vlc", "systemd"]),
            removals: names(&["vlc", "systemd", "libvlc"]),
            ..ResolvedPlan::default()
        };
        assert_eq!(verdict(&list, &direct), refused("systemd", Route::Direct));

        let dependency = ResolvedPlan {
            removed_targets: names(&["vlc"]),
            removals: names(&["vlc", "libvlc", "networkmanager"]),
            ..ResolvedPlan::default()
        };
        assert_eq!(
            verdict(&list, &dependency),
            refused("networkmanager", Route::Dependency)
        );

        let replacement = ResolvedPlan {
            lines: vec![pkg("extra/sudo-rs")],
            replacements: vec![Replacement {
                old: name("sudo"),
                new: pkg("extra/sudo-rs"),
            }],
            ..ResolvedPlan::default()
        };
        assert_eq!(
            verdict(&list, &replacement),
            refused("sudo", Route::Replacement)
        );

        let conflict = ResolvedPlan {
            lines: vec![pkg("extra/greetd-fork")],
            conflicts: names(&["greetd"]),
            ..ResolvedPlan::default()
        };
        assert_eq!(
            verdict(&list, &conflict),
            refused("greetd", Route::Conflict)
        );
    }

    #[test]
    fn a_protected_package_from_a_repository_outside_its_group_is_refused() {
        let list = shipped();
        for line in [
            "hyprnux-core/glibc",
            "multilib/glibc",
            "chaotic-aur/linux",
            "extra/hyprnux-shell",
            "hyprnux-community/hyprnux-store",
            "hyprnux-testing/glibc",
            "chaotic-aur/hyprnux-shell",
        ] {
            let plan = ResolvedPlan {
                lines: vec![pkg("extra/vlc"), pkg(line)],
                ..ResolvedPlan::default()
            };
            let protected = pkg(line).name().to_string();
            assert_eq!(
                verdict(&list, &plan),
                refused(&protected, Route::OtherRepository),
                "{line}"
            );
        }
        // A replacing package is held to its group as well.
        let plan = ResolvedPlan {
            replacements: vec![Replacement {
                old: name("vlc-old"),
                new: pkg("thirdparty/pacman"),
            }],
            ..ResolvedPlan::default()
        };
        assert_eq!(
            verdict(&list, &plan),
            refused("pacman", Route::OtherRepository)
        );
    }

    /// Our testing repository is signed like the others: its group's
    /// packages come from it, every other repository stays refused.
    #[test]
    fn a_hyprnux_package_from_hyprnux_testing_is_accepted() {
        let list = shipped();
        let plan = ResolvedPlan {
            lines: vec![
                pkg("hyprnux-testing/hyprnux-shell"),
                pkg("hyprnux-testing/hyprnux-settings"),
                pkg("hyprnux-testing/hyprnux-store"),
                pkg("hyprnux-testing/hyprnux-edition-community"),
            ],
            replacements: vec![Replacement {
                old: name("hyprnux-store-old"),
                new: pkg("hyprnux-testing/hyprnux-store"),
            }],
            ..ResolvedPlan::default()
        };
        assert_eq!(verdict(&list, &plan), Ok(()));
    }

    #[test]
    fn a_hyprnux_package_from_a_third_party_repository_is_still_refused() {
        let list = shipped();
        for line in [
            "chaotic-aur/hyprnux-shell",
            "extra/hyprnux-settings",
            "hyprnux-testing-mirror/hyprnux-store",
            "testing/hyprnux-edition-community",
        ] {
            let plan = ResolvedPlan {
                lines: vec![pkg(line)],
                ..ResolvedPlan::default()
            };
            let protected = pkg(line).name().to_string();
            assert_eq!(
                verdict(&list, &plan),
                refused(&protected, Route::OtherRepository),
                "{line}"
            );
        }
    }

    #[test]
    fn an_update_within_its_group_and_other_packages_pass() {
        let list = shipped();
        let plan = ResolvedPlan {
            lines: vec![
                pkg("core/pacman"),
                pkg("core/glibc"),
                pkg("core-testing/systemd"),
                pkg("extra/hyprland"),
                pkg("hyprnux-pro/hyprnux-store"),
                pkg("hyprnux-core/hyprnux-shell"),
                pkg("hyprnux-testing/hyprnux-settings"),
                pkg("chaotic-aur/vlc"),
                pkg("hyprnux-core/firefox"),
            ],
            replacements: vec![Replacement {
                old: name("vlc-old"),
                new: pkg("extra/vlc"),
            }],
            removed_targets: names(&["gimp"]),
            removals: names(&["gimp", "babl"]),
            conflicts: names(&["vlc-git"]),
        };
        assert_eq!(verdict(&list, &plan), Ok(()));
        assert_eq!(verdict(&list, &ResolvedPlan::default()), Ok(()));
    }

    #[test]
    fn the_refusals_name_the_package_and_the_route() {
        let line = |refusal: &Refusal| {
            String::from_utf8(super::super::protocol::to_line(
                &super::super::protocol::HelperMessage::Refused(refusal.clone()),
            ))
            .unwrap()
        };
        let found = Protected {
            name: name("glibc"),
            route: Route::OtherRepository,
        };
        assert_eq!(
            line(&found.refusal()),
            "{\"t\":\"refused\",\"code\":\"protected\",\"detail\":\
             {\"name\":\"glibc\",\"route\":\"other_repository\"}}\n"
        );
        assert_eq!(
            line(&Unusable::Missing(PathBuf::from("/x")).refusal()),
            "{\"t\":\"refused\",\"code\":\"unsafe_install\",\"detail\":\
             {\"reason\":\"protected_list\"}}\n"
        );
    }

    #[test]
    fn a_list_off_the_format_is_refused() {
        let good = String::from_utf8(SHIPPED.to_vec()).unwrap();
        let bad = [
            good.replacen("\"version\": 1", "\"version\": 1, \"extra\": true", 1),
            good.replacen("\"version\": 1", "\"version\": 2", 1),
            good.replacen("\"version\": 1", "\"version\": \"1\"", 1),
            good.replacen(
                "\"ARCH\": [\"core\"",
                "\"ARCH\": [\"core\"], \"ARCH\": [\"core\"",
                1,
            ),
            good.replacen("\"ARCH\": [\"core\"", "\"arch\": [\"core\"", 1),
            good.replacen("\"core\", \"extra\"", "\"core\", \"core\"", 1),
            good.replacen("\"core\", \"extra\"", "\"core\", \"local\"", 1),
            good.replacen("\"core\", \"extra\"", "\"core\", \"*\"", 1),
            good.replacen("\"base\", ", "\"base\", \"base\", ", 1),
            good.replacen("\"base\", ", "\"linux-*\", ", 1),
            good.replacen("\"base\", ", "\"-base\", ", 1),
            good.replacen(
                "\"hyprnux-firstboot\"\n",
                "\"hyprnux-firstboot\", \"pacman\"\n",
                1,
            ),
            good.replacen("\"HYPRNUX\": [\n", "\"OTHER\": [\n", 1),
            "{\"version\": 1, \"repo_groups\": {}}".to_string(),
            "[]".to_string(),
            String::new(),
            format!("{good} {{}}"),
        ];
        for text in bad {
            assert!(
                matches!(
                    ProtectedList::parse(text.as_bytes()),
                    Err(Unusable::Content(_))
                ),
                "{text}"
            );
        }
    }

    /// A sandbox standing in for `/`, with the list in its place, every
    /// folder 0755 and the file 0644, owned by the test's user.
    struct Sandbox {
        scratch: Scratch,
    }

    impl Sandbox {
        fn new(label: &str) -> Self {
            let scratch = Scratch::new(label);
            let sandbox = Self { scratch };
            let mut here = sandbox.base();
            fs::create_dir(&here).unwrap();
            fs::set_permissions(&here, fs::Permissions::from_mode(0o755)).unwrap();
            for part in ["usr", "lib", "hyprnux-store"] {
                here.push(part);
                fs::create_dir(&here).unwrap();
                fs::set_permissions(&here, fs::Permissions::from_mode(0o755)).unwrap();
            }
            sandbox.write(SHIPPED);
            sandbox
        }

        fn base(&self) -> PathBuf {
            self.scratch.path().join("root")
        }

        fn dir(&self) -> PathBuf {
            self.base().join("usr/lib/hyprnux-store")
        }

        fn file(&self) -> PathBuf {
            self.dir().join(LIST_NAME)
        }

        fn write(&self, bytes: &[u8]) {
            fs::write(self.file(), bytes).unwrap();
            fs::set_permissions(self.file(), fs::Permissions::from_mode(0o644)).unwrap();
        }

        fn root(&self) -> HelperRoot {
            HelperRoot::sandbox(&self.base(), rustix::process::geteuid().as_raw()).unwrap()
        }

        fn load(&self) -> Result<ProtectedList, Unusable> {
            ProtectedList::load(&self.root())
        }
    }

    #[test]
    fn the_list_loads_from_its_folder() {
        let sandbox = Sandbox::new("protected-ok");
        assert_eq!(sandbox.load(), Ok(shipped()));
    }

    #[test]
    fn a_missing_list_or_folder_is_unusable() {
        let sandbox = Sandbox::new("protected-missing");
        fs::remove_file(sandbox.file()).unwrap();
        assert_eq!(sandbox.load(), Err(Unusable::Missing(sandbox.file())));
        fs::remove_dir(sandbox.dir()).unwrap();
        assert_eq!(
            sandbox.load(),
            Err(Unusable::Dir(DirRefused::Missing(sandbox.dir())))
        );
    }

    /// A link to a list that would pass, as the file or as its folder.
    #[test]
    fn a_link_as_the_list_or_its_folder_is_refused() {
        let sandbox = Sandbox::new("protected-link");
        let real = sandbox.dir().join("real.json");
        fs::rename(sandbox.file(), &real).unwrap();
        symlink(&real, sandbox.file()).unwrap();
        assert_eq!(sandbox.load(), Err(Unusable::Symlink(sandbox.file())));

        let sandbox = Sandbox::new("protected-dir-link");
        let lib = sandbox.base().join("usr/lib");
        fs::rename(sandbox.dir(), lib.join("real")).unwrap();
        symlink("real", sandbox.dir()).unwrap();
        assert_eq!(
            sandbox.load(),
            Err(Unusable::Dir(DirRefused::Symlink(sandbox.dir())))
        );
    }

    #[test]
    fn a_writable_folder_or_file_is_refused() {
        for (mode, at) in [(0o775, "hyprnux-store"), (0o757, "lib"), (0o777, "")] {
            let sandbox = Sandbox::new("protected-writable");
            let dir = match at {
                "hyprnux-store" => sandbox.dir(),
                "lib" => sandbox.base().join("usr/lib"),
                _ => sandbox.base(),
            };
            fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                sandbox.load(),
                Err(Unusable::Dir(DirRefused::Untrusted(
                    dir,
                    Untrusted::Writable
                ))),
                "{at} {mode:o}"
            );
        }
        for mode in [0o664, 0o646] {
            let sandbox = Sandbox::new("protected-writable-file");
            fs::set_permissions(sandbox.file(), fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                sandbox.load(),
                Err(Unusable::Untrusted(sandbox.file(), Untrusted::Writable)),
                "{mode:o}"
            );
        }
    }

    /// The expected owner is not the files' owner: the walk refuses at
    /// the first folder.
    #[test]
    fn another_owner_is_refused() {
        let sandbox = Sandbox::new("protected-owner");
        let euid = rustix::process::geteuid().as_raw();
        let root = HelperRoot::sandbox(&sandbox.base(), euid + 1).unwrap();
        assert_eq!(
            ProtectedList::load(&root),
            Err(Unusable::Dir(DirRefused::Untrusted(
                sandbox.base(),
                Untrusted::Owner
            )))
        );
    }

    #[test]
    fn a_list_with_an_unknown_field_is_refused() {
        let sandbox = Sandbox::new("protected-field");
        let text = String::from_utf8(SHIPPED.to_vec()).unwrap();
        sandbox.write(
            text.replacen(
                "\"packages\": {",
                "\"exceptions\": [\"glibc\"], \"packages\": {",
                1,
            )
            .as_bytes(),
        );
        assert!(matches!(sandbox.load(), Err(Unusable::Content(_))));
    }

    /// Padded with whitespace, the shipped list is still valid JSON: only
    /// the bound refuses it.
    #[test]
    fn a_list_over_the_bound_is_refused() {
        let sandbox = Sandbox::new("protected-large");
        let mut text = SHIPPED.to_vec();
        text.resize(LIST_MAX as usize, b' ');
        sandbox.write(&text);
        assert_eq!(sandbox.load(), Ok(shipped()));
        text.push(b' ');
        sandbox.write(&text);
        assert_eq!(sandbox.load(), Err(Unusable::TooLarge(sandbox.file())));
    }

    #[test]
    fn a_list_that_is_not_a_regular_file_is_refused() {
        let sandbox = Sandbox::new("protected-not-file");
        fs::remove_file(sandbox.file()).unwrap();
        fs::create_dir(sandbox.file()).unwrap();
        fs::set_permissions(sandbox.file(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            sandbox.load(),
            Err(Unusable::NotARegularFile(sandbox.file()))
        );
    }

    /// No `/etc` file is read, whatever is there.
    #[test]
    fn there_is_no_etc_override() {
        let source = include_str!("protected.rs");
        let code = &source[..source.find("#[cfg(test)]\nmod tests").unwrap()];
        assert!(!code.contains("\"/etc"));
        assert_eq!(
            PROTECTED_LIST,
            "/usr/lib/hyprnux-store/protected-packages.json"
        );
        assert_eq!(format!("{LIST_DIR}/{LIST_NAME}"), PROTECTED_LIST);
    }
}
