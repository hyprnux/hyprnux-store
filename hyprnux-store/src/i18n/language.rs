//! Which language to show, and whose files decide it. The rules themselves
//! (the order `--lang`, `i18n.language`, `i18n.accountLanguage`, then the
//! next-login baseline; CLDR fallback chains; the formatting region) are
//! the shared `hyprnux-i18n` crate's, so the store and Settings always
//! agree. This module only reads the inputs:
//!
//! - the shell config, three layers, the first one that has the key wins:
//!   `~/.config/hyprnux-shell/config.json`, `/etc/hyprnux-shell/config.json`,
//!   then the shell's `default.json`;
//! - the baseline: `~/.config/locale.conf` when it sets at least one
//!   variable, else `/etc/locale.conf`; never this process's own
//!   environment.
//!
//! A [`Scope`] says which of those a run may read: a root process reads
//! the system's files only, and a user's config folder that belongs to
//! someone else is not read at all.
//!
//! One store policy differs from Settings: a language pinned with `--lang`
//! also formats numbers for itself ([`region_of_run`]).

use std::path::{Path, PathBuf};

use hyprnux_i18n::baseline::Baseline;
use hyprnux_i18n::keys::{ACCOUNT_LANGUAGE_KEY, LANGUAGE_KEY, REGION_KEY};
use hyprnux_i18n::resolve::{self, LanguageInputs};
use hyprnux_i18n::{io, Locale};
use hyprnux_policy::{owned_and_not_writable, Untrusted};
use serde_json::Value;

/// The language the UI shows, the locales a lookup walks (most specific
/// first, always ending with `en`), and the region numbers are formatted
/// for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub locale: Locale,
    pub chain: Vec<Locale>,
    pub region: Locale,
}

/// Test-only builders: a run resolves through [`resolve_from`].
#[cfg(test)]
impl Resolved {
    /// `locale` with its own fallback chain, formatting for itself.
    pub fn of(locale: Locale) -> Self {
        Self {
            chain: hyprnux_i18n::locale::fallback_chain(&locale),
            region: locale.clone(),
            locale,
        }
    }

    /// The same language, with numbers formatted for `region`.
    pub fn with_region(self, region: Locale) -> Self {
        Self { region, ..self }
    }
}

/// The region this run formats numbers for. A language pinned with
/// `--lang` formats for itself: that run exists to see one language whole,
/// and the desktop's region (say French digits) must not leak into an
/// English check. Otherwise the `i18n.region` setting (`auto` follows the
/// baseline).
pub fn region_of_run(
    language_override: Option<&str>,
    setting: &str,
    baseline: &Baseline,
    ui: &Locale,
) -> Locale {
    match language_override {
        Some(_) => ui.clone(),
        None => resolve::region(setting, baseline, ui),
    }
}

/// The value of a dotted `key` in the first of `layers` that has it, as
/// text. A layer that has the key with a non-text value still wins and
/// reads as `auto`, like Settings.
fn setting_in(layers: &[Value], key: &str) -> String {
    layers
        .iter()
        .find_map(|layer| {
            key.split('.')
                .try_fold(layer, |value, part| value.as_object()?.get(part))
        })
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string()
}

/// The user's config folder as the environment names it (`XDG_CONFIG_HOME`
/// when absolute, else the home's `.config`), unchecked. The only place the
/// store asks for it: whoever needs the folder takes it from here, so the
/// rules for the variable live in one place.
pub fn user_config_home() -> Option<PathBuf> {
    hyprnux_appearance::xdg::config_home()
}

/// Whose folders a run may read its language and its catalogs from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    root: bool,
    /// The user's config folder, when it may be read.
    config_home: Option<PathBuf>,
}

impl Scope {
    /// This process's scope: its effective uid and its config folder.
    pub fn of_process() -> Self {
        Self::new(rustix::process::geteuid().as_raw(), user_config_home())
    }

    /// The scope of a process running as `euid` whose config folder would
    /// be `config_home`. Root reads no user folder and no dev tier, whatever
    /// its environment names: the system's files and the compiled-in
    /// catalogs only. Any other user reads `config_home` only when the
    /// folder is theirs and nobody else may write to it.
    pub fn new(euid: u32, config_home: Option<PathBuf>) -> Self {
        if euid == 0 {
            return Self {
                root: true,
                config_home: None,
            };
        }
        let config_home = config_home.filter(|home| match owned_folder(home, euid) {
            Ok(()) => true,
            Err(None) => false,
            Err(Some(why)) => {
                eprintln!("hyprnux-store: i18n: ignoring {}: {why}", home.display());
                false
            }
        });
        Self {
            root: false,
            config_home,
        }
    }

    /// This test process's own user, with no config folder: what the
    /// store's tests read (the checkout, never the machine's user files).
    #[cfg(test)]
    pub fn test_user() -> Self {
        Self::new(rustix::process::geteuid().as_raw(), None)
    }

    /// The user's config folder, when this scope may read it.
    pub fn config_home(&self) -> Option<&Path> {
        self.config_home.as_deref()
    }

    /// `path` (one of this source checkout's own trees) when it may be read
    /// as a dev tier: never as root, else [`dev_checkout`].
    pub fn dev_checkout(&self, path: PathBuf) -> Option<PathBuf> {
        if self.root {
            return None;
        }
        dev_checkout(path)
    }
}

/// Whether `path` is a folder owned by `euid` that its group and others
/// cannot write to. `Err(None)`: there is no such folder (nothing to say);
/// `Err(Some(why))`: there is one, and it is refused.
fn owned_folder(path: &Path, euid: u32) -> Result<(), Option<String>> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let folder = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(folder) => folder,
        Err(rustix::io::Errno::NOENT) => return Err(None),
        Err(why) => return Err(Some(why.to_string())),
    };
    let stat = rustix::fs::fstat(&folder).map_err(|why| Some(why.to_string()))?;
    owned_and_not_writable(&stat, euid).map_err(|why| {
        Some(
            match why {
                Untrusted::Owner => "it belongs to another user",
                Untrusted::Writable => "its group or others can write to it",
            }
            .to_string(),
        )
    })
}

/// Where the language inputs live.
#[derive(Debug, Clone)]
pub struct Paths {
    /// `~/.config/hyprnux-shell/config.json`.
    pub user_config: Option<PathBuf>,
    /// `/etc/hyprnux-shell/config.json`.
    pub system_config: PathBuf,
    /// The shell's `default.json`.
    pub default_config: PathBuf,
    /// `~/.config/locale.conf`.
    pub account_conf: Option<PathBuf>,
    /// `/etc/locale.conf`.
    pub baseline_conf: PathBuf,
}

impl Paths {
    /// The inputs `scope` may read.
    pub fn of(scope: &Scope) -> Self {
        let dev_defaults = checkout_sibling("hyprnux-shell", "config/default.json")
            .and_then(|path| scope.dev_checkout(path));
        Self {
            user_config: scope
                .config_home()
                .map(|home| home.join("hyprnux-shell/config.json")),
            system_config: PathBuf::from("/etc/hyprnux-shell/config.json"),
            default_config: dev_defaults
                .unwrap_or_else(|| PathBuf::from("/usr/share/hyprnux/shell/config/default.json")),
            account_conf: scope.config_home().map(|home| home.join("locale.conf")),
            baseline_conf: PathBuf::from("/etc/locale.conf"),
        }
    }
}

/// Whether a dev tier (a path of this source checkout, frozen into the
/// binary at compile time) may be read: never from an installation, never
/// in a release build, and only when it exists. A release package builds
/// under `mktemp -d`, so that path is attacker-creatable on the machine
/// that installs it.
pub fn dev_tier_allowed(installed: bool, debug_build: bool, exists: bool) -> bool {
    !installed && debug_build && exists
}

/// Whether this process runs from an installation (under `/usr`) rather
/// than a build tree; an unknown executable path counts as installed.
fn running_installed() -> bool {
    std::env::current_exe().map_or(true, |exe| exe.starts_with("/usr"))
}

#[cfg(test)]
thread_local! {
    static RELEASE_BUILD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `with` as a release build would (tests only): no dev tier,
/// whatever profile this test binary was built with.
#[cfg(test)]
pub fn as_release_build<R>(with: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            RELEASE_BUILD.with(|r| r.set(false));
        }
    }
    RELEASE_BUILD.with(|r| r.set(true));
    let _reset = Reset;
    with()
}

/// Whether this is a debug build, the input the dev-tier rule takes: a
/// test binary always runs from the checkout, so it is one, release
/// profile or not, outside [`as_release_build`].
#[cfg(test)]
fn debug_build() -> bool {
    !RELEASE_BUILD.with(std::cell::Cell::get)
}

#[cfg(not(test))]
fn debug_build() -> bool {
    cfg!(debug_assertions)
}

/// The folder this crate was compiled in: only a debug build (or a test
/// binary, which runs from the checkout) carries it. A release package must
/// not hold the build machine's paths, so there it is not compiled in, and
/// only the installed tiers are read.
#[cfg(any(debug_assertions, test))]
const CHECKOUT: Option<&str> = Some(env!("CARGO_MANIFEST_DIR"));
#[cfg(not(any(debug_assertions, test)))]
const CHECKOUT: Option<&str> = None;

/// `tree`, a path under this crate's folder, in the source checkout this
/// build was compiled in; `None` in a release build, which has none.
pub fn checkout_tree(tree: &str) -> Option<PathBuf> {
    CHECKOUT.map(|root| Path::new(root).join(tree))
}

/// `rel` under the sibling `package`'s folder in the same checkout, a plain
/// path with no `..` (the folder itself, with no trailing slash, for an
/// empty `rel`); `None` in a release build, which has none.
pub fn checkout_sibling(package: &str, rel: &str) -> Option<PathBuf> {
    let folder = Path::new(CHECKOUT?).parent()?.join(package);
    Some(if rel.is_empty() {
        folder
    } else {
        folder.join(rel)
    })
}

/// `path` (one of this source checkout's own trees) when it may be read as
/// a dev tier, see [`dev_tier_allowed`]. A root process never gets this
/// far: [`Scope::dev_checkout`].
pub fn dev_checkout(path: PathBuf) -> Option<PathBuf> {
    dev_tier_allowed(running_installed(), debug_build(), path.exists()).then_some(path)
}

/// A config layer; missing reads as empty, an invalid file is reported and
/// ignored.
fn read_layer(path: &Path) -> Value {
    let empty = || Value::Object(Default::default());
    let Ok(text) = std::fs::read_to_string(path) else {
        return empty();
    };
    serde_json::from_str(&text).unwrap_or_else(|why| {
        eprintln!("hyprnux-store: ignoring {}: {why}", path.display());
        empty()
    })
}

/// The language of this run, over the files in `paths`.
pub fn resolve_from(language_override: Option<&str>, paths: &Paths) -> Resolved {
    let layers = [
        paths
            .user_config
            .as_deref()
            .map(read_layer)
            .unwrap_or(Value::Null),
        read_layer(&paths.system_config),
        read_layer(&paths.default_config),
    ];
    let baseline = io::read_baseline(paths.account_conf.as_deref(), &paths.baseline_conf);
    let (locale, chain) = resolve::language(&LanguageInputs {
        language_override,
        language: &setting_in(&layers, LANGUAGE_KEY),
        account_language: &setting_in(&layers, ACCOUNT_LANGUAGE_KEY),
        baseline: &baseline,
    });
    let region = region_of_run(
        language_override,
        &setting_in(&layers, REGION_KEY),
        &baseline,
        &locale,
    );
    Resolved {
        locale,
        chain,
        region,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Component;

    use super::*;
    use crate::test_support::Scratch;
    use hyprnux_i18n::locale::parse_tag;
    use serde_json::json;

    fn tag(text: &str) -> Locale {
        parse_tag(text).unwrap_or_else(|| panic!("{text} is a tag"))
    }

    fn tags(chain: &[Locale]) -> Vec<String> {
        chain.iter().map(ToString::to_string).collect()
    }

    fn me() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    #[test]
    fn an_installed_or_release_binary_ignores_the_dev_tier() {
        assert!(dev_tier_allowed(false, true, true));
        assert!(!dev_tier_allowed(true, true, true), "installed");
        assert!(!dev_tier_allowed(false, false, true), "release build");
        assert!(!dev_tier_allowed(false, true, false), "no such folder");
    }

    #[test]
    fn a_sibling_package_path_is_plain_and_ends_with_the_package_and_rel() {
        let path = checkout_sibling("hyprnux-shell", "config/default.json")
            .expect("a test build holds the checkout");
        assert!(path.is_absolute());
        assert!(!path.components().any(|part| part == Component::ParentDir));
        assert!(path.ends_with("hyprnux-shell/config/default.json"));
        let folder =
            checkout_sibling("hyprnux-shell", "").expect("a test build holds the checkout");
        assert!(folder.ends_with("hyprnux-shell"));
        assert!(!folder.as_os_str().to_string_lossy().ends_with('/'));
    }

    #[test]
    fn this_test_binary_is_not_installed() {
        assert!(!running_installed());
    }

    /// A test binary counts as a debug build, whatever its profile, until
    /// a test asks for a release one.
    #[test]
    fn this_test_binary_is_a_debug_build_unless_told_otherwise() {
        assert!(debug_build());
        assert!(!as_release_build(debug_build));
        assert!(debug_build(), "reset on the way out");
    }

    /// The dev tier of a checkout path that exists: read by a debug build,
    /// never by a release one. Each build kind is set, never read from this
    /// test binary's own profile.
    #[test]
    fn a_release_build_never_reads_the_dev_tier() {
        let locales = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales");
        assert!(locales.exists());
        assert_eq!(
            dev_checkout(locales.clone()),
            Some(locales.clone()),
            "debug"
        );
        assert_eq!(as_release_build(|| dev_checkout(locales)), None, "release");
    }

    /// Root's scope holds no path of the user's folder and no dev tier,
    /// whatever folder its environment names.
    #[test]
    fn root_paths_hold_no_user_path() {
        let scratch = Scratch::new("i18n-root-paths");
        let home = scratch.path().to_path_buf();
        let root = Scope::new(0, Some(home.clone()));
        assert_eq!(root.config_home(), None);
        let locales = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales");
        assert_eq!(root.dev_checkout(locales.clone()), None);
        let paths = Paths::of(&root);
        assert_eq!(paths.user_config, None);
        assert_eq!(paths.account_conf, None);
        for path in [
            &paths.system_config,
            &paths.default_config,
            &paths.baseline_conf,
        ] {
            assert!(
                path.starts_with("/etc") || path.starts_with("/usr"),
                "{path:?}"
            );
        }
        // The same folder, for its owner: read.
        let user = Scope::new(me(), Some(home.clone()));
        assert_eq!(user.config_home(), Some(home.as_path()));
        assert_eq!(user.dev_checkout(locales.clone()), Some(locales));
        assert_eq!(
            Paths::of(&user).account_conf,
            Some(home.join("locale.conf"))
        );
    }

    /// A config folder that is not the user's own, or that others may write
    /// to, is not read; one that does not exist is simply absent.
    #[test]
    fn a_config_folder_the_user_does_not_own_is_not_read() {
        let scratch = Scratch::new("i18n-owned-home");
        let home = scratch.path().join("config");
        std::fs::create_dir(&home).unwrap();
        assert_eq!(Scope::new(me() + 1, Some(home.clone())).config_home(), None);
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(Scope::new(me(), Some(home.clone())).config_home(), None);
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            Scope::new(me(), Some(home.clone())).config_home(),
            Some(home.as_path())
        );
        let missing = scratch.path().join("missing");
        assert_eq!(Scope::new(me(), Some(missing)).config_home(), None);
        assert_eq!(Scope::new(me(), None).config_home(), None);
    }

    /// No known config folder: no account file and no user layer, never a
    /// shared fallback folder.
    #[test]
    fn no_config_home_reads_no_account_file() {
        let paths = Paths::of(&Scope::new(me(), None));
        assert_eq!(paths.account_conf, None);
        assert_eq!(paths.user_config, None);
    }

    /// A user's folder says German everywhere (setting, account file); the
    /// system says French. Root reads French, the user German.
    #[test]
    fn a_root_run_resolves_from_system_files_only() {
        let scratch = Scratch::new("i18n-root-resolution");
        let home = scratch.path().join("home");
        std::fs::create_dir_all(home.join("hyprnux-shell")).unwrap();
        std::fs::write(
            home.join("hyprnux-shell/config.json"),
            json!({"i18n": {"accountLanguage": "de", "region": "de-DE"}}).to_string(),
        )
        .unwrap();
        std::fs::write(home.join("locale.conf"), "LANG=de_DE.UTF-8\n").unwrap();
        let system = scratch.path().join("locale.conf");
        std::fs::write(&system, "LANG=fr_FR.UTF-8\n").unwrap();
        let resolve_as = |euid: u32| {
            let paths = Paths {
                system_config: scratch.path().join("none.json"),
                default_config: scratch.path().join("none.json"),
                baseline_conf: system.clone(),
                ..Paths::of(&Scope::new(euid, Some(home.clone())))
            };
            resolve_from(None, &paths)
        };
        let root = resolve_as(0);
        assert_eq!((root.locale, root.region), (tag("fr-FR"), tag("fr-FR")));
        let user = resolve_as(me());
        assert_eq!((user.locale, user.region), (tag("de"), tag("de-DE")));
    }

    /// The user's folder is located in one place, and the baseline read in
    /// one place, both behind [`Scope`]: a new caller cannot reach the
    /// user's files around it. Built from parts, so this file is not a
    /// match itself.
    #[test]
    fn the_user_scope_is_read_in_one_place() {
        fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        assert!(files.len() > 50, "{files:?}");
        for needle in [
            ["xdg::", "config_home"].concat(),
            ["io::", "read_baseline"].concat(),
        ] {
            let found: Vec<String> = files
                .iter()
                .flat_map(|file| {
                    let text = std::fs::read_to_string(file).unwrap();
                    let count = text.matches(needle.as_str()).count();
                    std::iter::repeat_n(file.display().to_string(), count)
                })
                .collect();
            assert_eq!(found.len(), 1, "{needle}: {found:?}");
            assert!(found[0].ends_with("src/i18n/language.rs"), "{found:?}");
        }
    }

    /// The shared crate's resolution vectors, through the store's own
    /// reading of the files (no `--lang`: [`region_of_run`] is the store's
    /// own rule).
    #[test]
    fn the_shared_resolution_vectors_hold_through_the_store() {
        let vectors: Value =
            serde_json::from_str(hyprnux_i18n::test_data::RESOLUTION_VECTORS).unwrap();
        let scratch = Scratch::new("i18n-vectors");
        let config = scratch.path().join("config.json");
        let conf = scratch.path().join("locale.conf");
        let resolve = |layer: Value, locale_conf: &str, over: Option<&str>| {
            std::fs::write(&config, layer.to_string()).unwrap();
            std::fs::write(&conf, locale_conf).unwrap();
            let paths = Paths {
                user_config: Some(config.clone()),
                system_config: scratch.path().join("none.json"),
                default_config: scratch.path().join("none.json"),
                account_conf: None,
                baseline_conf: conf.clone(),
            };
            resolve_from(over, &paths)
        };
        let cases = |group: &str| vectors[group].as_array().unwrap().clone();
        for case in cases("language") {
            let name = case["name"].as_str().unwrap();
            let layer = json!({"i18n": {
                "language": case["language"], "accountLanguage": case["account_language"]}});
            let resolved = resolve(
                layer,
                case["locale_conf"].as_str().unwrap(),
                case["override"].as_str(),
            );
            assert_eq!(resolved.locale.to_string(), case["locale"], "{name}");
            let chain: Vec<String> = case["chain"]
                .as_array()
                .unwrap()
                .iter()
                .map(|step| step.as_str().unwrap().to_string())
                .collect();
            assert_eq!(tags(&resolved.chain), chain, "{name}");
        }
        for case in cases("region") {
            let name = case["name"].as_str().unwrap();
            let layer = json!({"i18n": {"language": case["ui"], "region": case["setting"]}});
            let resolved = resolve(layer, case["locale_conf"].as_str().unwrap(), None);
            assert_eq!(resolved.region.to_string(), case["region"], "{name}");
        }
    }

    #[test]
    fn a_pinned_language_formats_for_itself_whatever_the_desktop_region() {
        let fr_formats = Baseline::parse("LC_NUMERIC=fr_FR.UTF-8");
        let en = tag("en");
        assert_eq!(region_of_run(Some("en"), "auto", &fr_formats, &en), en);
        assert_eq!(region_of_run(Some("en"), "fr_FR", &fr_formats, &en), en);
        // Not pinned: the desktop's region still decides.
        assert_eq!(region_of_run(None, "auto", &fr_formats, &en), tag("fr-FR"));
    }

    #[test]
    fn a_resolved_language_formats_for_its_own_tag_until_a_region_is_given() {
        let resolved = Resolved::of(tag("en"));
        assert_eq!(resolved.region, tag("en"));
        assert_eq!(resolved.with_region(tag("fr-FR")).region, tag("fr-FR"));
    }

    /// A blank value in `locale.conf` is unset: the next variable decides.
    #[test]
    fn a_blank_baseline_value_is_unset() {
        let scratch = Scratch::new("i18n-blank-baseline");
        let conf = scratch.path().join("locale.conf");
        std::fs::write(&conf, "LC_MESSAGES=\"  \"\nLANG=fr_FR.UTF-8\n").unwrap();
        let paths = Paths {
            user_config: None,
            system_config: scratch.path().join("none.json"),
            default_config: scratch.path().join("none.json"),
            account_conf: None,
            baseline_conf: conf,
        };
        assert_eq!(resolve_from(None, &paths).locale, tag("fr-FR"));
    }

    #[test]
    fn the_first_layer_with_the_key_wins() {
        let layers = [
            json!({ "i18n": { "language": "fr" } }),
            json!({ "i18n": { "language": "de", "accountLanguage": "es" } }),
            json!({ "i18n": { "language": "auto", "accountLanguage": "auto" } }),
        ];
        assert_eq!(setting_in(&layers, LANGUAGE_KEY), "fr");
        assert_eq!(setting_in(&layers, ACCOUNT_LANGUAGE_KEY), "es");
    }

    #[test]
    fn a_missing_or_non_text_setting_reads_as_auto() {
        let layers = [Value::Null, json!({ "i18n": { "language": 3 } }), json!({})];
        assert_eq!(setting_in(&layers, LANGUAGE_KEY), "auto");
        assert_eq!(setting_in(&layers, ACCOUNT_LANGUAGE_KEY), "auto");
        assert_eq!(setting_in(&[], LANGUAGE_KEY), "auto");
    }
}
