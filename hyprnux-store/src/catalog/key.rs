//! What one package is in its source: the identity of an Offering.
//!
//! One key type per source, never a bare name for all of them: a name alone
//! cannot tell a Flatpak in the person's installation from the same ref in
//! the system one, two branches of one app, or an AppImage file. Each part
//! is a validated name from [`crate::ident`]; the source follows from the
//! variant, so a key cannot claim one source and name another's package.

use serde::{Deserialize, Serialize};

use crate::ident::{
    AppImageName, FlatpakInstallation, FlatpakRef, PackageName, RemoteName, RepoName, RepoPkg,
    SnapName, SourceId,
};

/// One concrete package in one source. Keys order by source in the default
/// order (pacman, Flatpak, AppImage, Snap, AUR), then by their parts, so a
/// list of them sorts the same whatever order it was built in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "lowercase", deny_unknown_fields)]
pub enum PackageKey {
    /// A pacman package. `repo` is the sync database that offers it; `None`
    /// is a package installed that no sync database has (a local package): it
    /// can be removed, never installed. An install does not take its target
    /// from here: the backend resolves the name and qualifies it with a
    /// repository only when it can prove that one is first in `pacman.conf`'s
    /// order.
    Pacman {
        repo: Option<RepoName>,
        name: PackageName,
    },
    /// A Flatpak ref in one installation, from one remote: user and system,
    /// `stable` and `beta`, are distinct keys.
    Flatpak {
        installation: FlatpakInstallation,
        remote: RemoteName,
        #[serde(rename = "ref")]
        flatpak_ref: FlatpakRef,
    },
    /// An AppImage file in the store's folder.
    #[serde(rename = "appimage")]
    AppImage { file: AppImageName },
    /// A snap; the channel is a choice made at install, not an identity.
    Snap { name: SnapName },
    /// An AUR package, by its package name.
    Aur { name: PackageName },
}

impl PackageKey {
    pub fn source(&self) -> SourceId {
        match self {
            Self::Pacman { .. } => SourceId::Pacman,
            Self::Flatpak { .. } => SourceId::Flatpak,
            Self::AppImage { .. } => SourceId::AppImage,
            Self::Snap { .. } => SourceId::Snap,
            Self::Aur { .. } => SourceId::Aur,
        }
    }

    /// A pacman package's repository and name, when a sync database has it.
    pub fn repo_pkg(&self) -> Option<RepoPkg> {
        match self {
            Self::Pacman {
                repo: Some(repo),
                name,
            } => Some(RepoPkg::new(repo.clone(), name.clone())),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flatpak(installation: FlatpakInstallation, branch: &str) -> PackageKey {
        PackageKey::Flatpak {
            installation,
            remote: "flathub".parse().unwrap(),
            flatpak_ref: format!("app/org.mozilla.firefox/x86_64/{branch}")
                .parse()
                .unwrap(),
        }
    }

    #[test]
    fn one_ref_in_two_installations_or_two_branches_is_two_keys() {
        let user = flatpak(FlatpakInstallation::User, "stable");
        let system = flatpak(FlatpakInstallation::System, "stable");
        let beta = flatpak(FlatpakInstallation::User, "beta");
        assert_ne!(user, system);
        assert_ne!(user, beta);
        // The person's installation sorts first, as it is the default.
        assert!(user < system);
    }

    #[test]
    fn the_source_follows_from_the_key() {
        let keys = [
            PackageKey::Aur {
                name: "firefox-bin".parse().unwrap(),
            },
            PackageKey::Snap {
                name: "firefox".parse().unwrap(),
            },
            PackageKey::AppImage {
                file: "Firefox.AppImage".parse().unwrap(),
            },
            flatpak(FlatpakInstallation::User, "stable"),
            PackageKey::Pacman {
                repo: Some("extra".parse().unwrap()),
                name: "firefox".parse().unwrap(),
            },
        ];
        let mut sorted = keys.to_vec();
        sorted.sort();
        let sources: Vec<SourceId> = sorted.iter().map(PackageKey::source).collect();
        assert_eq!(
            sources,
            [
                SourceId::Pacman,
                SourceId::Flatpak,
                SourceId::AppImage,
                SourceId::Snap,
                SourceId::Aur
            ]
        );
        assert_eq!(
            sorted[0].repo_pkg().unwrap().to_string(),
            "extra/firefox".to_string()
        );
        assert_eq!(sorted[4].repo_pkg(), None);
    }

    /// The derived `Ord` follows the variants' declaration order, which
    /// repeats the default source order by hand: this ties the two.
    #[test]
    fn keys_sort_by_source_in_the_default_source_order() {
        let mut keys = [
            PackageKey::Aur {
                name: "a".parse().unwrap(),
            },
            PackageKey::Snap {
                name: "aa".parse().unwrap(),
            },
            PackageKey::AppImage {
                file: "A.AppImage".parse().unwrap(),
            },
            flatpak(FlatpakInstallation::System, "stable"),
            PackageKey::Pacman {
                repo: None,
                name: "z".parse().unwrap(),
            },
        ];
        keys.sort();
        let sources: Vec<SourceId> = keys.iter().map(PackageKey::source).collect();
        let offering: Vec<SourceId> = SourceId::ALL
            .into_iter()
            .filter(|&source| source != SourceId::Apt)
            .collect();
        assert_eq!(sources, offering);
    }

    /// The order Settings shows by default is the one the store applies.
    #[test]
    fn the_settings_source_order_default_is_the_store_s() {
        fn find(value: &serde_json::Value) -> Option<&serde_json::Value> {
            match value {
                serde_json::Value::Object(map)
                    if map.get("type").and_then(|t| t.as_str()) == Some("widget_layout")
                        && map.get("key").and_then(|k| k.as_str()) == Some("sources.order") =>
                {
                    Some(value)
                }
                serde_json::Value::Object(map) => map.values().find_map(find),
                serde_json::Value::Array(items) => items.iter().find_map(find),
                _ => None,
            }
        }
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/settings.d/hyprnux-store/sources.json"
        );
        let text = std::fs::read_to_string(path).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
        let control = find(&manifest).expect("a widget_layout with key sources.order");
        let default: Vec<&str> = control["default"]
            .as_array()
            .expect("a default list")
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect();
        let applied: Vec<&str> = SourceId::ALL.into_iter().map(SourceId::as_str).collect();
        assert_eq!(default, applied);
    }

    #[test]
    fn a_local_pacman_package_has_no_install_name() {
        let local = PackageKey::Pacman {
            repo: None,
            name: "my-tool".parse().unwrap(),
        };
        assert_eq!(local.repo_pkg(), None);
        let json = serde_json::to_string(&local).unwrap();
        assert_eq!(json, r#"{"source":"pacman","repo":null,"name":"my-tool"}"#);
        assert_eq!(serde_json::from_str::<PackageKey>(&json).unwrap(), local);
    }

    #[test]
    fn keys_deserialize_through_the_parsers() {
        let good = r#"{"source":"flatpak","installation":"user","remote":"flathub","ref":"app/org.mozilla.firefox/x86_64/stable"}"#;
        let key: PackageKey = serde_json::from_str(good).unwrap();
        assert_eq!(key, flatpak(FlatpakInstallation::User, "stable"));
        assert_eq!(serde_json::to_string(&key).unwrap(), good);
        for bad in [
            r#"{"source":"flatpak","installation":"user","remote":"-x","ref":"app/org.mozilla.firefox/x86_64/stable"}"#,
            r#"{"source":"flatpak","installation":"user","remote":"flathub","ref":"org.mozilla.firefox"}"#,
            r#"{"source":"pacman","repo":"local","name":"vlc"}"#,
            r#"{"source":"pacman","repo":"extra","name":"--all"}"#,
            r#"{"source":"snap","name":"Firefox"}"#,
            r#"{"source":"appimage","file":"../x.AppImage"}"#,
            r#"{"source":"apt","name":"firefox"}"#,
            r#"{"source":"snap","name":"firefox","channel":"beta"}"#,
            r#"{"name":"firefox"}"#,
        ] {
            assert!(serde_json::from_str::<PackageKey>(bad).is_err(), "{bad}");
        }
    }
}
