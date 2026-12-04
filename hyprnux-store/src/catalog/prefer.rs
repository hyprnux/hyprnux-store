//! Which Offering of an app the main button follows.
//!
//! An installed Offering wins: the button follows the source the app came
//! from. Otherwise the order is the editorial `recommended_source`, then the
//! person's source order (by default pacman, Flatpak, AppImage, Snap, AUR).
//! AUR and Snap are never preselected while another source offers the app,
//! whatever the order or the recommendation says; alone, they are. Two
//! Offerings of one source (one package in two repositories, one ref in both
//! Flatpak installations) go by the order of their repositories in
//! `pacman.conf` for pacman (the one `pacman-conf` prints, never the
//! alphabetical one), and by their key's order otherwise.
//!
//! This ranking only picks what the main button shows. No install target is
//! derived from it: the backend resolves each name itself and qualifies it
//! with a repository only when it can prove it is the first one of that order
//! that lists the package (`backend::pacman::index`), so a mistake here can
//! never install a package an edition holds back.

use super::key::PackageKey;
use super::model::Offering;
use crate::backend::pacman::conf::RepoOrder;
use crate::ident::SourceId;

/// The source order (`sources.order` in Settings): every source once, the
/// person's choices first, the rest in the default order, and AUR and Snap
/// never above pacman, Flatpak or AppImage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceOrder(Vec<SourceId>);

impl Default for SourceOrder {
    fn default() -> Self {
        Self(SourceId::ALL.to_vec())
    }
}

/// The sources AUR and Snap never come before in a [`SourceOrder`].
const ABOVE_LAST_RESORTS: [SourceId; 3] = [SourceId::Pacman, SourceId::Flatpak, SourceId::AppImage];

impl SourceOrder {
    /// `chosen` in order, a repeated source kept at its first place, then
    /// every source it leaves out in the default order. AUR or Snap placed
    /// above one of [`ABOVE_LAST_RESORTS`] has that place ignored: it moves
    /// to just after the last of them, AUR and Snap keeping their order
    /// between themselves. The second value lists the sources so moved, in
    /// order, as [`AppId::parse_each`](crate::ident::AppId::parse_each)
    /// reports what it skips.
    pub fn new(chosen: impl IntoIterator<Item = SourceId>) -> (Self, Vec<SourceId>) {
        let mut order: Vec<SourceId> = Vec::new();
        for source in chosen.into_iter().chain(SourceId::ALL) {
            if !order.contains(&source) {
                order.push(source);
            }
        }
        let mut placed = Vec::with_capacity(order.len());
        let mut held = Vec::new();
        let mut above_left = ABOVE_LAST_RESORTS.len();
        for source in order {
            if last_resort(source) && above_left > 0 {
                held.push(source);
                continue;
            }
            placed.push(source);
            if ABOVE_LAST_RESORTS.contains(&source) {
                above_left -= 1;
                if above_left == 0 {
                    placed.extend_from_slice(&held);
                }
            }
        }
        (Self(placed), held)
    }

    pub fn as_slice(&self) -> &[SourceId] {
        &self.0
    }

    fn position(&self, source: SourceId) -> usize {
        self.0
            .iter()
            .position(|&s| s == source)
            .unwrap_or(self.0.len())
    }
}

/// Never preselected while another source offers the app.
fn last_resort(source: SourceId) -> bool {
    matches!(source, SourceId::Aur | SourceId::Snap)
}

/// Where the repository of a pacman Offering stands in `pacman.conf`'s order.
/// An Offering that is not pacman's gets 0 (the source position already
/// separates it); a pacman one whose repository is not in `repos`, has none,
/// or has no order to go by gets `usize::MAX`: after every known one.
fn repo_position(offering: &Offering, repos: Option<&RepoOrder>) -> usize {
    match &offering.key {
        PackageKey::Pacman { repo, .. } => repo
            .as_ref()
            .zip(repos)
            .and_then(|(repo, repos)| repos.position(repo))
            .unwrap_or(usize::MAX),
        _ => 0,
    }
}

/// How much an Offering is preferred: lower is better.
fn rank<'a>(
    offering: &'a Offering,
    recommended: Option<SourceId>,
    order: &SourceOrder,
    repos: Option<&RepoOrder>,
) -> (bool, bool, usize, usize, &'a PackageKey) {
    let source = offering.source();
    (
        last_resort(source),
        Some(source) != recommended,
        order.position(source),
        // One app can merge two pacman packages of two repositories
        // (`hyprnux-pro/foo`, `extra/foo-bin`): the one whose repository
        // pacman.conf lists first.
        repo_position(offering, repos),
        &offering.key,
    )
}

/// The Offering the main button follows; `None` only for no Offerings.
/// `repos` is `pacman.conf`'s repository order when it is known; without it,
/// two pacman Offerings go by their key.
pub fn main_offering<'a>(
    offerings: impl IntoIterator<Item = &'a Offering> + Clone,
    recommended: Option<SourceId>,
    order: &SourceOrder,
    repos: Option<&RepoOrder>,
) -> Option<&'a Offering> {
    installed_wins(offerings.clone(), recommended, order, repos).or_else(|| {
        offerings
            .into_iter()
            .min_by_key(|offering| rank(offering, recommended, order, repos))
    })
}

/// The source a page shows first for an app of these Offerings: the one of
/// [`main_offering`] with `order`, so an installed source wins and the AUR
/// is never preselected while another source offers the app.
pub fn default_source<'a>(
    offerings: impl IntoIterator<Item = &'a Offering> + Clone,
    order: &SourceOrder,
) -> Option<SourceId> {
    main_offering(offerings, None, order, None).map(Offering::source)
}

/// The rule that an installed source wins, alone in this function so that
/// it changes in one place: the best installed Offering, if any, by the
/// same ranking as the rest.
pub fn installed_wins<'a>(
    offerings: impl IntoIterator<Item = &'a Offering>,
    recommended: Option<SourceId>,
    order: &SourceOrder,
    repos: Option<&RepoOrder>,
) -> Option<&'a Offering> {
    offerings
        .into_iter()
        .filter(|offering| offering.is_installed())
        .min_by_key(|offering| rank(offering, recommended, order, repos))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::types::InstallReason;
    use crate::catalog::model::{Listing, Status};
    use crate::ident::FlatpakInstallation;
    use SourceId::*;

    fn key(source: SourceId) -> PackageKey {
        match source {
            SourceId::Pacman => PackageKey::Pacman {
                repo: Some("extra".parse().unwrap()),
                name: "app".parse().unwrap(),
            },
            SourceId::Flatpak => flatpak(FlatpakInstallation::User),
            SourceId::AppImage => PackageKey::AppImage {
                file: "App.AppImage".parse().unwrap(),
            },
            SourceId::Snap => PackageKey::Snap {
                name: "app".parse().unwrap(),
            },
            SourceId::Aur => PackageKey::Aur {
                name: "app-bin".parse().unwrap(),
            },
            SourceId::Apt => unreachable!("apt offers nothing"),
        }
    }

    fn flatpak(installation: FlatpakInstallation) -> PackageKey {
        PackageKey::Flatpak {
            installation,
            remote: "flathub".parse().unwrap(),
            flatpak_ref: "app/org.example.App/x86_64/stable".parse().unwrap(),
        }
    }

    fn available(key: PackageKey) -> Offering {
        let status = Status::Available {
            version: "1".into(),
        };
        Offering::new(key, status, Listing::default())
    }

    fn installed(key: PackageKey) -> Offering {
        let status = Status::Installed {
            version: "1".into(),
            reason: InstallReason::Explicit,
            offered: Some("1".into()),
            update: false,
        };
        Offering::new(key, status, Listing::default())
    }

    fn of(sources: &[SourceId]) -> Vec<Offering> {
        sources
            .iter()
            .map(|&source| available(key(source)))
            .collect()
    }

    fn picked(
        offerings: &[Offering],
        recommended: Option<SourceId>,
        order: &SourceOrder,
    ) -> SourceId {
        main_offering(offerings, recommended, order, None)
            .unwrap()
            .source()
    }

    #[test]
    fn the_default_order_is_pacman_flatpak_appimage_snap_aur() {
        let order = SourceOrder::default();
        let all = of(&[Aur, Snap, AppImage, Flatpak, Pacman]);
        assert_eq!(picked(&all, None, &order), Pacman);
        assert_eq!(
            picked(&of(&[Aur, Snap, AppImage, Flatpak]), None, &order),
            Flatpak
        );
        assert_eq!(picked(&of(&[Aur, Snap, AppImage]), None, &order), AppImage);
        assert_eq!(picked(&of(&[Aur, Snap]), None, &order), Snap);
        assert_eq!(picked(&of(&[Aur]), None, &order), Aur);
        assert!(main_offering(&[], None, &order, None).is_none());
    }

    #[test]
    fn the_recommended_source_comes_first() {
        let order = SourceOrder::default();
        let all = of(&[Pacman, Flatpak, AppImage]);
        assert_eq!(picked(&all, Some(Flatpak), &order), Flatpak);
        assert_eq!(picked(&all, Some(AppImage), &order), AppImage);
        // A recommendation nobody offers changes nothing.
        assert_eq!(
            picked(&of(&[Pacman, Flatpak]), Some(AppImage), &order),
            Pacman
        );
    }

    #[test]
    fn aur_and_snap_are_never_preselected_while_another_source_exists() {
        // An order that is not one `SourceOrder::new` gives: the ranking
        // holds even so.
        let snap_first = SourceOrder(vec![Snap, Aur, Pacman, Flatpak, AppImage, Apt]);
        let all = of(&[Snap, Aur, AppImage]);
        assert_eq!(picked(&all, None, &snap_first), AppImage);
        assert_eq!(picked(&all, Some(Snap), &snap_first), AppImage);
        assert_eq!(picked(&all, Some(Aur), &SourceOrder::default()), AppImage);
        // Both alone: the person's order between them, then the
        // recommendation.
        let (aur_first, _) = SourceOrder::new([Aur, Snap]);
        assert_eq!(picked(&of(&[Aur, Snap]), None, &aur_first), Aur);
        assert_eq!(
            picked(&of(&[Aur, Snap]), None, &SourceOrder::default()),
            Snap
        );
        assert_eq!(picked(&of(&[Aur, Snap]), Some(Aur), &snap_first), Aur);
    }

    #[test]
    fn aur_or_snap_as_the_only_offering_is_preselected() {
        let (aur_first, _) = SourceOrder::new([Aur, Snap]);
        for order in [SourceOrder::default(), aur_first] {
            for alone in [Aur, Snap] {
                assert_eq!(picked(&of(&[alone]), None, &order), alone);
                assert_eq!(picked(&of(&[alone]), Some(Pacman), &order), alone);
            }
        }
    }

    #[test]
    fn a_manual_order_putting_aur_or_snap_above_the_others_is_ignored() {
        let (order, ignored) = SourceOrder::new([Snap, Aur]);
        assert_eq!(
            order.as_slice(),
            [Pacman, Flatpak, AppImage, Snap, Aur, Apt]
        );
        assert_eq!(ignored, [Snap, Aur]);

        let (order, ignored) = SourceOrder::new([Flatpak, Aur, Pacman]);
        assert_eq!(
            order.as_slice(),
            [Flatpak, Pacman, AppImage, Aur, Snap, Apt]
        );
        assert_eq!(ignored, [Aur]);

        // Above apt is not above the others.
        let (order, ignored) = SourceOrder::new([Apt, Aur]);
        assert_eq!(
            order.as_slice(),
            [Apt, Pacman, Flatpak, AppImage, Aur, Snap]
        );
        assert_eq!(ignored, [Aur]);

        // Below them, the person's order between AUR and Snap stands.
        let (order, ignored) = SourceOrder::new([AppImage, Pacman, Flatpak, Aur, Snap]);
        assert_eq!(
            order.as_slice(),
            [AppImage, Pacman, Flatpak, Aur, Snap, Apt]
        );
        assert!(ignored.is_empty());
    }

    #[test]
    fn an_installed_offering_wins_over_every_preference() {
        let order = SourceOrder::default();
        let offerings = vec![
            available(key(Pacman)),
            available(key(Flatpak)),
            installed(key(Snap)),
        ];
        assert_eq!(picked(&offerings, Some(Pacman), &order), Snap);
        assert_eq!(
            installed_wins(&offerings, None, &order, None)
                .unwrap()
                .source(),
            Snap
        );
        assert!(installed_wins(&of(&[Pacman, Flatpak]), None, &order, None).is_none());
        // Two installed: the usual ranking between them.
        let two = vec![
            installed(key(Aur)),
            installed(key(Flatpak)),
            available(key(Pacman)),
        ];
        assert_eq!(picked(&two, None, &order), Flatpak);
    }

    /// An app with an official package and a community version: the
    /// official one is shown first, whatever the order says, unless the
    /// community version is the one installed.
    #[test]
    fn the_aur_is_shown_first_only_when_it_is_the_one_installed() {
        let (aur_first, _) = SourceOrder::new([Aur]);
        for order in [SourceOrder::default(), aur_first] {
            let official = available(key(Pacman));
            let community = [available(key(Aur))];
            let both = std::iter::once(&official).chain(&community);
            assert_eq!(default_source(both, &order), Some(Pacman));
            let community = [installed(key(Aur))];
            let both = std::iter::once(&official).chain(&community);
            assert_eq!(default_source(both, &order), Some(Aur));
            // The official one installed: it stays shown.
            let official = installed(key(Pacman));
            let community = [available(key(Aur))];
            let both = std::iter::once(&official).chain(&community);
            assert_eq!(default_source(both, &order), Some(Pacman));
        }
    }

    #[test]
    fn one_source_twice_goes_by_key_and_the_person_s_installation_first() {
        let order = SourceOrder::default();
        let offerings = vec![
            available(flatpak(FlatpakInstallation::System)),
            available(flatpak(FlatpakInstallation::User)),
        ];
        let main = main_offering(&offerings, None, &order, None).unwrap();
        assert_eq!(main.key, flatpak(FlatpakInstallation::User));
    }

    #[test]
    fn a_source_order_keeps_each_source_once() {
        let (order, ignored) = SourceOrder::new([Flatpak, Flatpak, Pacman]);
        assert_eq!(
            order.as_slice(),
            [Flatpak, Pacman, AppImage, Snap, Aur, Apt]
        );
        assert!(ignored.is_empty());
        assert_eq!(SourceOrder::new([]), (SourceOrder::default(), vec![]));
        assert_eq!(SourceOrder::new(SourceId::ALL).0, SourceOrder::default());
    }

    fn pacman_key(repo: &str, name: &str) -> PackageKey {
        PackageKey::Pacman {
            repo: Some(repo.parse().unwrap()),
            name: name.parse().unwrap(),
        }
    }

    fn repos(list: &[&str]) -> RepoOrder {
        let each: Vec<(&str, &[&str])> = list.iter().map(|repo| (*repo, &["All"][..])).collect();
        RepoOrder::parse(crate::test_support::conf_dump(&each).as_bytes()).unwrap()
    }

    fn main_repo(offerings: &[Offering], repos: Option<&RepoOrder>) -> String {
        let order = SourceOrder::default();
        main_offering(offerings, None, &order, repos)
            .unwrap()
            .key
            .repo_pkg()
            .unwrap()
            .to_string()
    }

    #[test]
    fn pacman_offerings_rank_by_repo_order_not_alphabetically() {
        // One app merging two packages of two repositories. Alphabetically
        // `extra` comes first; pacman.conf lists `hyprnux-pro` first.
        let two = vec![
            available(pacman_key("extra", "foo-bin")),
            available(pacman_key("hyprnux-pro", "foo")),
        ];
        let pro_first = repos(&["hyprnux-pro", "core", "extra"]);
        assert_eq!(main_repo(&two, Some(&pro_first)), "hyprnux-pro/foo");
        let extra_first = repos(&["extra", "hyprnux-pro"]);
        assert_eq!(main_repo(&two, Some(&extra_first)), "extra/foo-bin");

        // The same for two installed ones.
        let installed_two = vec![
            installed(pacman_key("extra", "foo-bin")),
            installed(pacman_key("hyprnux-pro", "foo")),
        ];
        let order = SourceOrder::default();
        let winner = installed_wins(&installed_two, None, &order, Some(&pro_first)).unwrap();
        assert_eq!(
            winner.key.repo_pkg().unwrap().to_string(),
            "hyprnux-pro/foo"
        );
        let winner = installed_wins(&installed_two, None, &order, Some(&extra_first)).unwrap();
        assert_eq!(winner.key.repo_pkg().unwrap().to_string(), "extra/foo-bin");

        // A repository the order does not list comes after the ones it does.
        let unlisted = vec![
            available(pacman_key("extra", "foo-bin")),
            available(pacman_key("hyprnux-pro", "foo")),
        ];
        assert_eq!(
            main_repo(&unlisted, Some(&repos(&["hyprnux-pro"]))),
            "hyprnux-pro/foo"
        );
        assert_eq!(
            main_repo(&unlisted, Some(&repos(&["extra"]))),
            "extra/foo-bin"
        );

        // The repository only breaks ties inside pacman: another source
        // still goes by the source order.
        let mixed = vec![
            available(flatpak(FlatpakInstallation::User)),
            available(pacman_key("hyprnux-pro", "foo")),
        ];
        assert_eq!(picked_with(&mixed, Some(&pro_first)), Pacman);
    }

    fn picked_with(offerings: &[Offering], repos: Option<&RepoOrder>) -> SourceId {
        main_offering(offerings, None, &SourceOrder::default(), repos)
            .unwrap()
            .source()
    }

    #[test]
    fn without_an_order_pacman_offerings_fall_back_to_the_key() {
        // No order known: the key's own order (alphabetical by repository),
        // which is only a deterministic tie-break, never a claim about what
        // pacman would take.
        let two = vec![
            available(pacman_key("hyprnux-pro", "foo")),
            available(pacman_key("extra", "foo-bin")),
        ];
        assert_eq!(main_repo(&two, None), "extra/foo-bin");
        // A known order that names neither repository changes nothing.
        assert_eq!(main_repo(&two, Some(&repos(&["core"]))), "extra/foo-bin");
    }
}
