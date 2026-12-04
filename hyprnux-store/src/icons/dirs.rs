//! Where the icons come from: the theme the desktop names and the folders
//! the freedesktop icon spec lists, as one `IconSource`.
//!
//! This is the part of hyprnux-settings' `apps/icons.rs` and `xdg` module
//! the store needs, reproduced: `theme_name` (`apps::icons::theme_name`),
//! `IconDirs::from_vars` (`xdg::XdgDirs::from_env`, the data folders only),
//! `data_dirs_with_flatpak` (`xdg::data_dirs_with_flatpak`). The home folder,
//! `$XDG_DATA_HOME` and the `$XDG_DATA_DIRS` list come from
//! `hyprnux_appearance::xdg`; only the flatpak folders are the store's own.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use hyprnux_appearance::xdg;
use hyprnux_icons::{IconSource, PIXMAPS};

/// The theme when the appearance names none (the Appearance page's own
/// default, as Settings uses it).
pub const DEFAULT_THEME: &str = "Hatter";

/// The theme an `iconTheme` value of the `appearance` store names, else
/// [`DEFAULT_THEME`]. Not validated here: the resolver refuses a name that
/// is not a single folder name.
pub fn theme_name(value: &serde_json::Value) -> String {
    value
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(DEFAULT_THEME)
        .to_string()
}

/// The icon theme the desktop names now, the way hyprnux-settings reads
/// it: `iconTheme` of the merged `appearance.json` tiers
/// (`hyprnux_appearance::appearance::cascade`). A few small file reads: run
/// it off the UI thread.
pub fn desktop_theme() -> String {
    theme_name(&hyprnux_appearance::appearance::cascade::effective_value()["iconTheme"])
}

/// The folders icons are looked for in, as one snapshot: read from the
/// environment in production, built by hand in a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconDirs {
    /// The home folder (`~/.icons` is searched first), when known.
    pub home: Option<PathBuf>,
    /// `$XDG_DATA_HOME`, else `~/.local/share`.
    pub data_home: PathBuf,
    /// `$XDG_DATA_DIRS` (default [`xdg::DEFAULT_DATA_DIRS`], also when the
    /// variable has no usable entry), with the two flatpak export folders
    /// first when they exist and the variable does not name them.
    pub data_dirs: Vec<PathBuf>,
    /// The loose-icon folders, searched after the theme folders:
    /// `/usr/share/pixmaps`.
    pub pixmaps: Vec<PathBuf>,
}

impl IconDirs {
    /// This process's folders.
    pub fn from_env() -> Self {
        Self::from_vars(
            xdg::home_dir(),
            |name| std::env::var_os(name),
            |path| path.is_dir(),
        )
    }

    /// The folders `var` (an environment lookup) names around `home`;
    /// `exists` tells whether a flatpak export folder is there. The home
    /// folder and `$XDG_DATA_HOME` follow `hyprnux_appearance::xdg`'s rule
    /// (an empty or relative value is ignored); so does `$XDG_DATA_DIRS`
    /// (`xdg::dir_list`: empty and relative entries dropped, the default
    /// when none is left). Without a home the user's own folders are
    /// skipped, never guessed.
    pub fn from_vars(
        home: Option<PathBuf>,
        var: impl Fn(&str) -> Option<OsString>,
        exists: impl Fn(&Path) -> bool,
    ) -> Self {
        let home = home.filter(|path| xdg::is_usable(path));
        let data_home = var(xdg::DATA_HOME_ENV).map(PathBuf::from);
        let data_home = xdg::base_dir(data_home.as_deref(), home.as_deref(), xdg::DATA_HOME_SUFFIX)
            .unwrap_or_default();
        let data_dirs = xdg::dir_list(var(xdg::DATA_DIRS_ENV).as_deref(), xdg::DEFAULT_DATA_DIRS);
        let flatpak: Vec<PathBuf> = home
            .iter()
            .map(|home| home.join(".local/share/flatpak/exports/share"))
            .chain([PathBuf::from("/var/lib/flatpak/exports/share")])
            .collect();
        Self {
            home,
            data_home,
            data_dirs: data_dirs_with_flatpak(data_dirs, &flatpak, exists),
            pixmaps: vec![PathBuf::from(PIXMAPS)],
        }
    }

    /// Icon theme `theme` over the spec's base folders: `~/.icons`, then
    /// each data folder's `icons/` (flatpak's exports included), then
    /// `/usr/share/pixmaps`.
    pub fn source(&self, theme: &str) -> IconSource {
        // An empty data home (no `$HOME`, no variable) is no folder.
        let data = std::iter::once(&self.data_home)
            .filter(|dir| !dir.as_os_str().is_empty())
            .chain(&self.data_dirs)
            .map(PathBuf::as_path);
        IconSource {
            pixmaps: self.pixmaps.clone(),
            ..IconSource::standard(theme, self.home.as_deref(), data)
        }
    }
}

/// `data_dirs`, with each of `flatpak` that `exists` and is not already
/// listed put first, in their own order (flatpak's own `profile.d` script
/// puts them ahead of the system folders): a session started without that
/// script still sees flatpak apps' icons.
fn data_dirs_with_flatpak(
    data_dirs: Vec<PathBuf>,
    flatpak: &[PathBuf],
    exists: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = flatpak
        .iter()
        .filter(|dir| exists(dir) && !data_dirs.contains(dir))
        .cloned()
        .collect();
    out.extend(data_dirs);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    fn home(path: &str) -> Option<PathBuf> {
        Some(PathBuf::from(path))
    }

    #[test]
    fn the_theme_is_the_appearances_else_the_default() {
        assert_eq!(theme_name(&json!("Adwaita")), "Adwaita");
        assert_eq!(theme_name(&json!("  Adwaita ")), "Adwaita");
        for unset in [json!(null), json!(""), json!("  "), json!(3), json!([])] {
            assert_eq!(theme_name(&unset), DEFAULT_THEME, "{unset}");
        }
    }

    #[test]
    fn the_defaults_follow_the_base_directory_spec() {
        let dirs = IconDirs::from_vars(home("/home/me"), vars(&[]), |_| false);
        assert_eq!(dirs.data_home, Path::new("/home/me/.local/share"));
        assert_eq!(
            dirs.data_dirs,
            [Path::new("/usr/local/share"), Path::new("/usr/share")]
        );
        let source = dirs.source("Hatter");
        assert_eq!(source.theme, "Hatter");
        let bases: Vec<&Path> = source.bases.iter().map(PathBuf::as_path).collect();
        assert_eq!(
            bases,
            [
                Path::new("/home/me/.icons"),
                Path::new("/home/me/.local/share/icons"),
                Path::new("/usr/local/share/icons"),
                Path::new("/usr/share/icons"),
            ]
        );
        assert_eq!(source.pixmaps, [PathBuf::from("/usr/share/pixmaps")]);
    }

    #[test]
    fn the_variables_win_and_a_relative_path_is_ignored() {
        let dirs = IconDirs::from_vars(
            home("/home/me"),
            vars(&[
                ("XDG_DATA_HOME", "/data/home"),
                ("XDG_DATA_DIRS", "/a:relative/b:/c"),
            ]),
            |_| false,
        );
        assert_eq!(dirs.data_home, Path::new("/data/home"));
        assert_eq!(dirs.data_dirs, [Path::new("/a"), Path::new("/c")]);
        let relative = IconDirs::from_vars(
            home("relative/home"),
            vars(&[("XDG_DATA_HOME", "also/relative")]),
            |_| false,
        );
        assert_eq!(relative.home, None, "a relative home is no home");
        let source = relative.source("T");
        assert!(
            source.bases.iter().all(|base| base.is_absolute()),
            "{:?}",
            source.bases
        );
    }

    #[test]
    fn a_data_dirs_without_a_usable_entry_gives_the_default() {
        for value in ["", ":", "relative/b", "relative/b:also/relative"] {
            let dirs =
                IconDirs::from_vars(home("/home/me"), vars(&[("XDG_DATA_DIRS", value)]), |_| {
                    false
                });
            assert_eq!(
                dirs.data_dirs,
                [Path::new("/usr/local/share"), Path::new("/usr/share")],
                "{value:?}"
            );
        }
    }

    #[test]
    fn flatpaks_exports_come_first_when_they_exist() {
        let exists = |path: &Path| path.starts_with("/var/lib/flatpak");
        let dirs = IconDirs::from_vars(home("/home/me"), vars(&[]), exists);
        assert_eq!(
            dirs.data_dirs.first().map(PathBuf::as_path),
            Some(Path::new("/var/lib/flatpak/exports/share"))
        );
        assert_eq!(dirs.data_dirs.len(), 3, "the user's one is missing");
        // Already named by the variable: not added twice.
        let named = IconDirs::from_vars(
            home("/home/me"),
            vars(&[("XDG_DATA_DIRS", "/usr/share:/var/lib/flatpak/exports/share")]),
            exists,
        );
        assert_eq!(
            named.data_dirs,
            [
                Path::new("/usr/share"),
                Path::new("/var/lib/flatpak/exports/share")
            ]
        );
    }

    #[test]
    fn no_home_and_no_variable_gives_no_user_folder() {
        let dirs = IconDirs::from_vars(None, vars(&[]), |_| false);
        assert_eq!(dirs.home, None);
        let source = dirs.source("T");
        assert_eq!(
            source.bases,
            [
                PathBuf::from("/usr/local/share/icons"),
                PathBuf::from("/usr/share/icons")
            ]
        );
    }
}
