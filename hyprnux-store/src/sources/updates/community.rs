//! The community apps that have a newer version: each installed package
//! that no repository offers (pacman's own "foreign" packages) compared
//! with the version the kept AUR archive publishes under its name, by
//! pacman's own [`vercmp`]. Nothing is fetched or run here: the window and
//! `--check-updates` hand the installed list and the archive they already
//! hold.
//!
//! - A name the archive does not hold is not listed: it is not a community
//!   app, or not one the archive still knows.
//! - A development version (`foo-git`, or another version-control suffix
//!   such as `foo-hg`) is listed apart ([`CommunityFound::unverifiable`]):
//!   its recipe's version says nothing of the latest commit it would build,
//!   so no newer version can be told and none is offered.
//! - Any other package whose archive version is newer is an update
//!   ([`CommunityLine`]) with its [`Provenance`]: [`Provenance::Store`]
//!   when the store itself installed that very version ([`StoreInstalls`]),
//!   the only ones « Tout mettre à jour » takes;
//!   [`Provenance::Elsewhere`] when it was installed outside the store from
//!   the recipe the AUR holds under that name, which the community group's
//!   button also takes, each reviewed and authorised on its own; else
//!   [`Provenance::Excluded`], updated from its own line only.

use std::cmp::Ordering;

use super::store_installs::StoreInstalls;
use crate::backend::pacman::index::ForeignPackage;
use crate::backend::pacman::vercmp::vercmp;
use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
use crate::catalog::community::variant::{self, VariantKind};
use crate::ident::{PackageName, SourceId};

/// One community app with a newer version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommunityLine {
    /// From the installed version to the archive's; its source is the AUR.
    pub update: AvailableUpdate,
    /// Where it came from, for the group update.
    pub provenance: Provenance,
    /// What the local database says of it (`%BASE%`, `%INSTALLDATE%`,
    /// seconds since the epoch): what the review's prepare checks again
    /// against the AUR's answer of the moment, for a line installed outside
    /// the store.
    pub local_base: Option<PackageName>,
    pub install_date: Option<u64>,
}

impl CommunityLine {
    /// The store installed it, at the version installed now: the only kind
    /// « Tout mettre à jour » takes.
    pub fn is_store(&self) -> bool {
        self.provenance == Provenance::Store
    }

    /// The community group's button takes it: the store's own, and the
    /// ones installed outside the store from the AUR's recipe.
    pub fn in_group(&self) -> bool {
        matches!(self.provenance, Provenance::Store | Provenance::Elsewhere)
    }

    /// The group's button leaves it to its own line.
    pub fn excluded(&self) -> bool {
        matches!(self.provenance, Provenance::Excluded(_))
    }
}

#[cfg(test)]
impl Provenance {
    /// The store's own, or a line no group takes (another recipe): what a
    /// test that only tells the two apart means.
    pub fn of_store(from_store: bool) -> Self {
        if from_store {
            Self::Store
        } else {
            Self::Excluded(Exclusion::OtherRecipe)
        }
    }
}

/// What a review shows of a line installed outside the store: data, worded
/// by the review sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caution {
    /// Installed outside the store: the author may have changed.
    Elsewhere,
    /// The same, and the group update leaves it out for this reason.
    Excluded(Exclusion),
}

impl Provenance {
    /// What its review shows: nothing for the store's own.
    pub fn caution(self) -> Option<Caution> {
        match self {
            Provenance::Store => None,
            Provenance::Elsewhere => Some(Caution::Elsewhere),
            Provenance::Excluded(why) => Some(Caution::Excluded(why)),
        }
    }
}

/// What the archive says of a name: its version, its `PackageBase` and
/// when it was first submitted (seconds since the epoch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub version: String,
    pub base: PackageName,
    pub first_submitted: u64,
}

/// Where an installed community app came from, for the group update (the
/// button that takes the apps one by one, each reviewed and authorised on its
/// own). [`Store`](Self::Store) is the only one the automatic « Tout » takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    /// The store installed it, at the version installed now.
    Store,
    /// Installed outside the store, from the recipe the AUR holds under that
    /// name: the group update may take it, with its full review.
    Elsewhere,
    /// Not in the group update: only its own line can update it.
    Excluded(Exclusion),
}

/// Why a foreign package is left out of the group update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exclusion {
    /// The local `%BASE%` is missing or is not the AUR's base for that name:
    /// built from another recipe.
    OtherRecipe,
    /// The AUR package was first submitted after the install date: it was
    /// deleted and created again, probably by someone else.
    Recreated,
    /// The local database gives no install date, so the two cannot be
    /// compared.
    Unknown,
    /// A synchronisation repository lists the name: a package of Arch's or
    /// Hyprnux's is never replaced by an AUR one.
    SyncRepo,
}

/// What is compared for one foreign package: what the local database says
/// of it (`%BASE%`, `%INSTALLDATE%`) and what the AUR archive says of the
/// name (`PackageBase`, `FirstSubmitted`).
#[derive(Debug, Clone, Copy)]
pub struct Claim<'a> {
    pub local_base: Option<&'a PackageName>,
    /// Seconds since the epoch.
    pub install_date: Option<u64>,
    pub aur_base: &'a PackageName,
    /// Seconds since the epoch.
    pub first_submitted: u64,
}

/// Who the group update may take. Pure: `held_by_store` is what the store's
/// own list says ([`StoreInstalls::holds`]); `in_sync_repo` is whether any
/// synchronisation repository lists the name (a foreign package never does,
/// so it is `false` for the installed list and is the guard for a name a
/// recipe declares).
///
/// A name a repository lists is never eligible. Otherwise the store's own
/// install stands as it does for « Tout ». Any other is eligible only when
/// the local `%BASE%` is the AUR's `PackageBase` and the AUR package was
/// first submitted at or before the install date; anything weaker is
/// excluded, with the reason.
pub fn provenance(held_by_store: bool, in_sync_repo: bool, claim: &Claim<'_>) -> Provenance {
    if in_sync_repo {
        return Provenance::Excluded(Exclusion::SyncRepo);
    }
    if held_by_store {
        return Provenance::Store;
    }
    if claim.local_base != Some(claim.aur_base) {
        return Provenance::Excluded(Exclusion::OtherRecipe);
    }
    match claim.install_date {
        None => Provenance::Excluded(Exclusion::Unknown),
        Some(installed) if claim.first_submitted > installed => {
            Provenance::Excluded(Exclusion::Recreated)
        }
        Some(_) => Provenance::Elsewhere,
    }
}

/// One development version: installed, published, never compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevLine {
    pub name: PackageName,
    /// The installed version.
    pub version: String,
}

/// What [`find`] found, each list sorted by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommunityFound {
    pub updates: Vec<CommunityLine>,
    pub unverifiable: Vec<DevLine>,
}

/// The community updates of `foreign` (installed, from no repository,
/// with what the local database says of each), given what the archive
/// says of a name (`published`) and what the store installed
/// (`installs`).
pub fn find(
    foreign: &[ForeignPackage],
    published: impl Fn(&PackageName) -> Option<Published>,
    installs: &StoreInstalls,
) -> CommunityFound {
    let mut found = CommunityFound::default();
    for local in foreign {
        let package = &local.package;
        let Some(published) = published(&package.name) else {
            continue;
        };
        let version = published.version;
        let development = variant::split(package.name.as_str())
            .is_none_or(|(_, kind)| kind == VariantKind::Nightly);
        if development {
            found.unverifiable.push(DevLine {
                name: package.name.clone(),
                version: package.version.clone(),
            });
            continue;
        }
        if vercmp(&version, &package.version) != Ordering::Greater {
            continue;
        }
        // A foreign package is listed by no synchronisation repository
        // (`PacmanIndex::foreign`).
        let provenance = provenance(
            installs.holds(&package.name, &package.version),
            false,
            &Claim {
                local_base: local.base.as_ref(),
                install_date: local.install_date,
                aur_base: &published.base,
                first_submitted: published.first_submitted,
            },
        );
        found.updates.push(CommunityLine {
            provenance,
            local_base: local.base.clone(),
            install_date: local.install_date,
            update: AvailableUpdate {
                name: package.name.clone(),
                source: SourceId::Aur,
                from: package.version.clone(),
                to: version,
                kind: PackageKind::Unknown,
                origin: Origin::Local,
            },
        });
    }
    found
        .updates
        .sort_by(|a, b| a.update.name.cmp(&b.update.name));
    found.unverifiable.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

#[cfg(test)]
mod tests;
