//! Flathub's apps joined to the catalog's: a Flathub
//! app and a catalog app are one app, by the first rule that holds, each an
//! identifier, never a name:
//!
//! 1. their AppStream ids are the same once normalized;
//! 2. a launchable desktop id they share (AppStream's `desktop-id`
//!    launchable), unique on both sides;
//! 3. an editorial alias ([`ALIASES`]);
//! 4. an id one side's `<provides><id>` says the app was known by, naming
//!    the other side's app, unique on both sides: a Flathub app's provided
//!    id that is a catalog app's id (or one folded into it), or a catalog
//!    app's provided id that is a Flathub app's id.
//!
//! The proven alias goes before the id any packager may write, and an app
//! an alias names (either side) is never joined by a provided id: an app
//! that claims another's id never takes that app's card.
//!
//! **Flathub's only.** The four rules join Flathub's apps alone. An app of
//! another remote (one added by hand, which could publish any id) joins a
//! catalog app only through an alias that names that remote
//! ([`REMOTE_ALIASES`]); otherwise it is an app of its own, never one with
//! another source's offers ([`apply`]), so a third-party remote that
//! publishes `org.mozilla.firefox` never takes Firefox's card.
//!
//! An id twice on one side joins nothing, and the pairs of
//! [`NEVER_JOINED`] are never joined by rules 2 to 4 nor by an alias. Each
//! build logs how many each rule joined ([`Tally`]). Pure, and the same
//! when applied twice.
//!
//! What a remote offers is read only from the components of the person's
//! own AppStream data ([`FlatpakCatalog`]): an application, whose
//! `<bundle type="flatpak">` names the app's own ref (a bundle naming
//! another app's ref is not offered). A runtime, an add-on or any other
//! non-application is not an app of the catalog.
//!
//! Each component gives the person's offer (installed when the person's
//! own installation has the same ref from the same remote), and, when the
//! system installation holds the same ref, a second offer in the system's
//! installation, installed, which the store shows and never acts on.
//!
//! **Rows borrow their component.** A [`FlatpakRow`] holds a reference to the
//! component the person's read kept ([`FlatpakCatalog`]), not a copy: the
//! offers are linked and cut to the budget ([`within`]) first, and only the
//! ones that stay are turned into the snapshot's own text ([`apply`]), so a
//! build never holds a second copy of the whole collection beside the one
//! the read keeps.
//!
//! The main offering stays the existing ranking's (pacman, then Flatpak:
//! [`prefer`](super::prefer)); [`main_offering`] only keeps the offer of a
//! remote that is not Flathub from coming first while another source
//! offers the app. The caption of a card and of a page (`ui::package_id`)
//! follows it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::appstream::{CachedIcons, Collection, Component, DesktopId, Icon};
use super::budget::{IndexTally, RetainedBudget, INDEX_BYTES_PER_DOC};
use super::classify::{classify, AppStream, Signals, Source};
use super::flatpak_source::FlatpakCatalog;
use super::license;
use super::merge::{AppEntry, Entry};
use super::prefer::{self, SourceOrder};
use super::search::SearchDoc;
use super::{App, Lang, Offering, PackageKey, Status};
use crate::backend::flatpak::{SystemApp, UserApp};
use crate::backend::pacman::conf::RepoOrder;
use crate::backend::types::InstallReason;
use crate::ident::{AppId, FlatpakInstallation, FlatpakKind, FlatpakRef, RemoteName, SourceId};
use hyprnux_flathub_file::FLATHUB_REMOTE_NAME;

mod aliases;
pub use aliases::{ALIASES, REMOTE_ALIASES};

/// Pairs of ids that are never one app, whatever else they share: another
/// build or channel of one project, or another browser of one family. Real
/// ids, Arch's catalog first (archlinux-appstream-data, package in the
/// comment), then Flathub's. The suggestions never pair them either
/// ([`suggest`](super::suggest)).
pub(super) const NEVER_JOINED: &[(&str, &str)] = &[
    // chromium: Google Chrome and Brave are other browsers on Chromium.
    ("chromium.desktop", "com.google.Chrome"),
    ("chromium.desktop", "com.brave.Browser"),
    // code: Code - OSS, not Microsoft's Visual Studio Code.
    ("code-oss.desktop", "com.visualstudio.code"),
    // thunderbird: the release channel, not the ESR.
    ("net.thunderbird.Thunderbird", "org.mozilla.thunderbird_esr"),
    // zed: the stable channel, not the preview.
    ("dev.zed.Zed", "dev.zed.Zed-Preview"),
    // godot: Godot 4 without C#, not Godot 3 nor the C# build.
    ("org.godotengine.Godot", "org.godotengine.Godot3"),
    ("org.godotengine.Godot", "org.godotengine.GodotSharp"),
    // gpodder: the desktop app, not the adaptive (mobile) fork.
    ("org.gpodder.gpodder", "org.gpodder.gpodder-adaptive"),
    // virt-manager: Virtual Machine Manager, not its viewer (Arch's
    // virt-viewer has no id the catalog keeps: `remote-viewer`).
    ("virt-manager.desktop", "org.virt_manager.virt-viewer"),
];

/// What an offer with no AppStream text is counted as, in bytes.
const FALLBACK_ROW_BYTES: usize = 16 * 1024;

/// The desktop-id launchables of each catalog app, by the app's id: what
/// the second rule compares, which [`AppEntry`] does not keep.
pub type Launchables = BTreeMap<AppId, BTreeSet<String>>;

/// One Flatpak offer of an app. The component is the read's own, borrowed.
#[derive(Debug, Clone, PartialEq)]
pub struct FlatpakRow<'a> {
    pub key: PackageKey,
    /// The remote whose AppStream data offers it: the key's own remote,
    /// except for a copy of the system's installed from another one.
    pub remote: &'a RemoteName,
    pub component: &'a Component,
    pub status: Status,
    /// The component's cached icons, under its own remote's folder.
    pub icons: Option<Arc<CachedIcons>>,
}

/// The Flatpak offers, joined or not.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Linked<'a> {
    /// Offers of a catalog app, by that app's id.
    pub fused: Vec<(AppId, FlatpakRow<'a>)>,
    /// Offers of an app the catalog does not have.
    pub alone: Vec<FlatpakRow<'a>>,
    /// Ids found twice on one side: joined to nothing.
    pub ambiguous: usize,
    pub tally: Tally,
}

/// How many Flatpak apps each rule joined, and how many joins the
/// [`NEVER_JOINED`] pairs refused: counts only, for the build's log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub by_id: usize,
    pub by_launchable: usize,
    pub by_alias: usize,
    pub by_provides: usize,
    pub guarded: usize,
}

impl Linked<'_> {
    /// The build's one line on the link: counts only, no app named.
    pub fn log_line(&self) -> String {
        let Tally {
            by_id,
            by_launchable,
            by_alias,
            by_provides,
            guarded,
        } = self.tally;
        format!(
            "hyprnux-store: Flatpak apps joined: {by_id} by id, {by_launchable} by launchable, \
             {by_alias} by alias, {by_provides} by provides; {guarded} refused by the \
             never-joined pairs, {} ambiguous",
            self.ambiguous
        )
    }
}

/// What a build reads of Flatpak: the AppStream data of the person's
/// remotes, the person's apps and the system's.
#[derive(Debug, Clone, Copy)]
pub struct FlatpakInput<'a> {
    pub catalog: &'a FlatpakCatalog,
    pub installed: &'a [UserApp],
    pub system: &'a [SystemApp],
}

/// `id` without a final `.desktop`.
pub fn normalize(id: &str) -> &str {
    id.strip_suffix(".desktop").unwrap_or(id)
}

/// The launchables of the catalog's components, by id: a component of
/// several collections gives the union of theirs, so the order does not
/// matter.
pub fn catalog_launchables<'a>(
    collections: impl IntoIterator<Item = &'a Collection>,
) -> Launchables {
    let mut launchables = Launchables::new();
    for collection in collections {
        for component in &collection.components {
            if component.launchables.is_empty() {
                continue;
            }
            launchables.entry(component.id.clone()).or_default().extend(
                component
                    .launchables
                    .iter()
                    .map(|desktop| desktop.as_str().to_owned()),
            );
        }
    }
    launchables
}

/// A component of a remote that is an application with its own ref.
struct Candidate<'a> {
    remote: &'a RemoteName,
    collection: &'a Collection,
    component: &'a Component,
    reference: &'a FlatpakRef,
    /// The component's id, normalized.
    norm: &'a str,
}

impl Candidate<'_> {
    /// Whether it is Flathub's: the only remote the four rules join.
    fn is_flathub(&self) -> bool {
        self.remote.as_str() == FLATHUB_REMOTE_NAME
    }
}

/// The offers of `catalog`'s apps, joined to `apps` (whose launchables are
/// `launchables`); installed when the person's `installed` or the system's
/// `system` has them. The offers `apps` already hold are left out, so what
/// is returned is what to add.
pub fn link<'a>(
    apps: &[&AppEntry],
    launchables: &Launchables,
    catalog: &'a FlatpakCatalog,
    installed: &[UserApp],
    system: &'a [SystemApp],
) -> Linked<'a> {
    link_with(
        ALIASES,
        NEVER_JOINED,
        apps,
        launchables,
        catalog,
        installed,
        system,
    )
}

/// What the rules have decided so far.
#[derive(Default)]
struct Joins<'n> {
    /// Each Flathub app (its normalized id) and the catalog app it joins.
    target: BTreeMap<&'n str, usize>,
    /// The catalog apps joined.
    claimed: BTreeSet<usize>,
    /// Ids the catalog has twice: joined by nothing.
    tangled: BTreeSet<&'n str>,
    /// Ids found twice in one remote.
    twice: BTreeSet<&'n str>,
    /// The catalog apps and the Flathub apps (normalized) an editorial
    /// alias names: no provided id joins them.
    aliased_apps: BTreeSet<usize>,
    aliased_flatpaks: BTreeSet<&'n str>,
    ambiguous: usize,
    tally: Tally,
}

/// [`link`] with the editorial `aliases` and the `guard` given (a test's
/// own), and the production's [`REMOTE_ALIASES`].
fn link_with<'a>(
    aliases: &[(&str, &str)],
    guard: &[(&str, &str)],
    apps: &[&AppEntry],
    launchables: &Launchables,
    catalog: &'a FlatpakCatalog,
    installed: &[UserApp],
    system: &'a [SystemApp],
) -> Linked<'a> {
    link_with_remotes(
        aliases,
        REMOTE_ALIASES,
        guard,
        apps,
        launchables,
        catalog,
        installed,
        system,
    )
}

/// [`link_with`] with the aliases of other remotes given too: (remote,
/// catalog id, that remote's id).
#[allow(clippy::too_many_arguments)]
fn link_with_remotes<'a>(
    aliases: &[(&str, &str)],
    remote_aliases: &[(&str, &str, &str)],
    guard: &[(&str, &str)],
    apps: &[&AppEntry],
    launchables: &Launchables,
    catalog: &'a FlatpakCatalog,
    installed: &[UserApp],
    system: &'a [SystemApp],
) -> Linked<'a> {
    let candidates = candidates(catalog);
    // Flathub's apps by normalized id, and the ones found twice in it: the
    // four rules join only these. Every other remote's by remote and id.
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut elsewhere: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
    for (at, candidate) in candidates.iter().enumerate() {
        if candidate.is_flathub() {
            groups.entry(candidate.norm).or_default().push(at);
        } else {
            elsewhere
                .entry((candidate.remote.as_str(), candidate.norm))
                .or_default()
                .push(at);
        }
    }
    let mut joins = Joins {
        twice: groups
            .iter()
            .filter(|(_, members)| twice_in_a_remote(&candidates, members))
            .map(|(norm, _)| *norm)
            .collect(),
        ..Joins::default()
    };
    // The catalog side by normalized id.
    let mut by_norm: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (at, entry) in apps.iter().enumerate() {
        by_norm
            .entry(normalize(entry.app.id().as_str()))
            .or_default()
            .push(at);
    }

    // Rule 1: the same id once normalized.
    for norm in groups.keys() {
        let Some(hits) = by_norm.get(*norm) else {
            continue;
        };
        if hits.len() > 1 || joins.twice.contains(norm) {
            joins.ambiguous += 1;
            joins.tangled.insert(*norm);
            continue;
        }
        joins.target.insert(*norm, hits[0]);
        joins.claimed.insert(hits[0]);
    }
    joins.tally.by_id = joins.target.len();

    // Rule 2: the same launchable, unique on both sides.
    let mut launch_cat: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for (at, entry) in apps.iter().enumerate() {
        for desktop in own_launchables(&entry.app, launchables) {
            launch_cat.entry(desktop).or_default().insert(at);
        }
    }
    let launch_fp: BTreeMap<&str, BTreeSet<&str>> = groups
        .iter()
        .map(|(norm, members)| {
            let names = members
                .iter()
                .flat_map(|at| &candidates[*at].component.launchables)
                .map(DesktopId::as_str)
                .collect();
            (*norm, names)
        })
        .collect();
    joins.tally.by_launchable = join_by_name(&mut joins, &launch_fp, &launch_cat, apps, guard);

    // Rule 3: the editorial aliases.
    for (catalog_id, flatpak_id) in aliases {
        let (catalog_norm, flatpak_norm) = (normalize(catalog_id), normalize(flatpak_id));
        let Some((norm, _)) = groups.get_key_value(flatpak_norm) else {
            continue;
        };
        if joins.target.contains_key(norm)
            || joins.tangled.contains(norm)
            || joins.twice.contains(norm)
        {
            continue;
        }
        let Some([at]) = by_norm.get(catalog_norm).map(Vec::as_slice) else {
            continue;
        };
        if joins.claimed.contains(at) {
            continue;
        }
        if never_joined(guard, &apps[*at].app, norm) {
            joins.tally.guarded += 1;
            continue;
        }
        joins.target.insert(*norm, *at);
        joins.claimed.insert(*at);
        joins.tally.by_alias += 1;
    }
    // Rule 4: an id one side's data says the app was known by, naming one
    // app of the other side, unique on both sides. An app an alias names,
    // on either side, is left to the alias: an id any packager can write
    // never takes it, even when the alias's other side is absent.
    let (alias_catalog, alias_flathub): (BTreeSet<&str>, BTreeSet<&str>) = aliases
        .iter()
        .map(|(c, f)| (normalize(c), normalize(f)))
        .unzip();
    joins.aliased_apps = (0..apps.len())
        .filter(|at| {
            let app = &apps[*at].app;
            std::iter::once(app.id())
                .chain(app.aliases())
                .any(|id| alias_catalog.contains(normalize(id.as_str())))
        })
        .collect();
    joins.aliased_flatpaks = groups
        .keys()
        .copied()
        .filter(|norm| alias_flathub.contains(norm))
        .collect();
    // 4a: a Flathub app's provided id is a catalog app's id (or one folded
    // into it).
    let provided: BTreeMap<&str, BTreeSet<&str>> = groups
        .iter()
        .map(|(norm, members)| {
            let names = members
                .iter()
                .flat_map(|at| &candidates[*at].component.provides)
                .map(|id| normalize(id.as_str()))
                .collect();
            (*norm, names)
        })
        .collect();
    let mut answers: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for (at, entry) in apps.iter().enumerate() {
        for id in std::iter::once(entry.app.id()).chain(entry.app.aliases()) {
            answers
                .entry(normalize(id.as_str()))
                .or_default()
                .insert(at);
        }
    }
    joins.tally.by_provides = join_by_name(&mut joins, &provided, &answers, apps, guard);
    // 4b: a catalog app's provided id is a Flathub app's id: each Flathub
    // app answers to its own id, which one catalog app alone may provide.
    let own_ids: BTreeMap<&str, BTreeSet<&str>> = groups
        .keys()
        .map(|norm| (*norm, BTreeSet::from([*norm])))
        .collect();
    let mut providers: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for (at, entry) in apps.iter().enumerate() {
        for id in &entry.provides {
            providers
                .entry(normalize(id.as_str()))
                .or_default()
                .insert(at);
        }
    }
    joins.tally.by_provides += join_by_name(&mut joins, &own_ids, &providers, apps, guard);

    // The other remotes: an alias that names the remote, its app found once
    // in it and the catalog id once in the catalog.
    let mut foreign: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for (remote, catalog_id, flatpak_id) in remote_aliases {
        let Some((key, members)) = elsewhere.get_key_value(&(*remote, normalize(flatpak_id)))
        else {
            continue;
        };
        if foreign.contains_key(key) {
            continue;
        }
        let Some([at]) = by_norm.get(normalize(catalog_id)).map(Vec::as_slice) else {
            continue;
        };
        if members.len() > 1 {
            joins.ambiguous += 1;
            continue;
        }
        if never_joined(guard, &apps[*at].app, key.1) {
            joins.tally.guarded += 1;
            continue;
        }
        foreign.insert(*key, *at);
        joins.tally.by_alias += 1;
    }
    let Joins {
        target,
        tangled,
        ambiguous,
        tally,
        ..
    } = joins;

    // The offers, each app's in the order of the remotes' names. A copy of
    // the system's goes with the candidate of the remote it came from, else
    // with the first that offers its ref.
    let owners = system_owners(&candidates, system);
    let existing: BTreeSet<&AppId> = apps
        .iter()
        .flat_map(|entry| std::iter::once(entry.app.id()).chain(entry.app.aliases()))
        .collect();
    let mut fused: Vec<(AppId, FlatpakRow<'a>)> = Vec::new();
    let mut alone: Vec<FlatpakRow<'a>> = Vec::new();
    for (at, candidate) in candidates.iter().enumerate() {
        let rows = rows_of(at, candidate, installed, system, &owners);
        let joined = if candidate.is_flathub() {
            target.get(candidate.norm)
        } else {
            foreign.get(&(candidate.remote.as_str(), candidate.norm))
        };
        match joined {
            Some(at) => {
                let app = &apps[*at].app;
                for row in rows {
                    if !app
                        .offerings()
                        .iter()
                        .any(|offering| offering.key == row.key)
                    {
                        fused.push((app.id().clone(), row));
                    }
                }
            }
            // Flathub's: an id the catalog has twice, or a catalog app's
            // own id that nothing joined it to: shown under no id of its
            // own. Another remote's is always an app of its own.
            None if candidate.is_flathub()
                && (tangled.contains(candidate.norm)
                    || existing.contains(&candidate.component.id)) => {}
            None => alone.extend(rows),
        }
    }
    fused.sort_by(|a, b| (&a.0, &a.1.key).cmp(&(&b.0, &b.1.key)));
    alone.sort_by(|a, b| (&a.component.id, &a.key).cmp(&(&b.component.id, &b.key)));
    Linked {
        fused,
        alone,
        ambiguous,
        tally,
    }
}

/// For each app of `system`, the candidate its row goes with: the one of
/// its own remote that offers its ref, else the first that offers it.
fn system_owners(candidates: &[Candidate<'_>], system: &[SystemApp]) -> Vec<Option<usize>> {
    system
        .iter()
        .map(|app| {
            let offering = |at: &usize| *candidates[*at].reference == app.reference;
            let all = 0..candidates.len();
            all.clone()
                .filter(offering)
                .find(|at| *candidates[*at].remote == app.origin)
                .or_else(|| all.clone().find(offering))
        })
        .collect()
}

/// Rules 2 and 4: each Flatpak app (by normalized id) joins the one catalog
/// app it shares a name with (`names`: each Flatpak app's; `owners`: the
/// catalog apps of each name), when that name is one app's on both sides,
/// that catalog app is not joined yet and no other Flatpak app claims it
/// in the same pass. The apps an alias names (empty for rule 2) join
/// nothing. Returns how many joined.
fn join_by_name<'n>(
    joins: &mut Joins<'n>,
    names: &BTreeMap<&'n str, BTreeSet<&str>>,
    owners: &BTreeMap<&str, BTreeSet<usize>>,
    apps: &[&AppEntry],
    guard: &[(&str, &str)],
) -> usize {
    // How many Flatpak apps give each name.
    let mut givers: BTreeMap<&str, usize> = BTreeMap::new();
    for name in names.values().flatten() {
        *givers.entry(name).or_default() += 1;
    }
    let mut proposed: BTreeMap<usize, Vec<&'n str>> = BTreeMap::new();
    for (norm, given) in names {
        if joins.target.contains_key(norm)
            || joins.tangled.contains(norm)
            || joins.aliased_flatpaks.contains(norm)
        {
            continue;
        }
        let mut picks: BTreeSet<usize> = BTreeSet::new();
        let mut shared = false;
        for name in given {
            let Some(apps_of) = owners.get(name) else {
                continue;
            };
            if givers[name] == 1 && apps_of.len() == 1 {
                picks.extend(apps_of.iter().copied());
            } else {
                shared = true;
            }
        }
        if joins.twice.contains(norm) {
            // Found twice in one remote: nothing joins it, and it is said
            // when something would have.
            joins.ambiguous += usize::from(shared || !picks.is_empty());
            continue;
        }
        picks.retain(|at| !joins.claimed.contains(at) && !joins.aliased_apps.contains(at));
        let free = picks.len();
        picks.retain(|at| !never_joined(guard, &apps[*at].app, norm));
        joins.tally.guarded += free - picks.len();
        match (picks.first().copied(), picks.len()) {
            (Some(at), 1) => proposed.entry(at).or_default().push(*norm),
            (None, _) => joins.ambiguous += usize::from(shared),
            _ => joins.ambiguous += 1,
        }
    }
    let mut joined = 0;
    for (at, norms) in proposed {
        if let [norm] = norms[..] {
            joins.target.insert(norm, at);
            joins.claimed.insert(at);
            joined += 1;
        } else {
            // Two Flatpak apps for one catalog app: neither joins.
            joins.ambiguous += norms.len();
        }
    }
    joined
}

/// The applications of the remotes, each with the ref of its own app
/// bundle, in the order of the remotes' names then ids.
fn candidates(catalog: &FlatpakCatalog) -> Vec<Candidate<'_>> {
    let mut candidates = Vec::new();
    for (remote, collection) in &catalog.per_remote {
        for component in &collection.components {
            if !component.kind.is_application() {
                continue;
            }
            // The lowest of its app bundles, so the order does not matter.
            let Some(reference) = component
                .bundles
                .iter()
                .filter(|bundle| bundle.kind() == FlatpakKind::App)
                .min()
            else {
                continue;
            };
            let norm = normalize(component.id.as_str());
            // A bundle for another app's ref is not this component's. The
            // ref names the id as written (`org.telegram.desktop`, whose
            // `.desktop` is part of its name) or without its `.desktop`.
            if reference.id() != component.id.as_str() && reference.id() != norm {
                continue;
            }
            candidates.push(Candidate {
                remote,
                collection,
                component,
                reference,
                norm,
            });
        }
    }
    candidates.sort_by(|a, b| {
        a.remote
            .cmp(b.remote)
            .then_with(|| a.component.id.cmp(&b.component.id))
    });
    candidates
}

fn twice_in_a_remote(candidates: &[Candidate<'_>], members: &[usize]) -> bool {
    let remotes: BTreeSet<&RemoteName> = members.iter().map(|at| candidates[*at].remote).collect();
    remotes.len() < members.len()
}

/// The launchables of an app and of the components folded into it.
fn own_launchables<'a>(app: &'a App, launchables: &'a Launchables) -> BTreeSet<&'a str> {
    std::iter::once(app.id())
        .chain(app.aliases())
        .filter_map(|id| launchables.get(id))
        .flatten()
        .map(String::as_str)
        .collect()
}

/// Whether `guard` pairs catalog app `app` (its id or one folded into it)
/// with the Flatpak app `flatpak` (normalized), either way round, every id
/// normalized.
pub(super) fn never_joined(guard: &[(&str, &str)], app: &App, flatpak: &str) -> bool {
    std::iter::once(app.id())
        .chain(app.aliases())
        .map(|id| normalize(id.as_str()))
        .any(|catalog| {
            guard.iter().any(|(a, b)| {
                let (a, b) = (normalize(a), normalize(b));
                (a == catalog && b == flatpak) || (b == catalog && a == flatpak)
            })
        })
}

/// The person's offer of `candidate` (the `at`th), and the system's of
/// each app of `system` whose row [`system_owners`] gives it (`owners`).
fn rows_of<'a>(
    at: usize,
    candidate: &Candidate<'a>,
    installed: &[UserApp],
    system: &'a [SystemApp],
    owners: &[Option<usize>],
) -> Vec<FlatpakRow<'a>> {
    let icons = CachedIcons::of(
        candidate.collection.tree,
        candidate.collection.origin.as_ref(),
        &candidate.component.icons,
    )
    .map(Arc::new);
    let row = |installation, remote: &RemoteName, status| FlatpakRow {
        key: PackageKey::Flatpak {
            installation,
            remote: remote.clone(),
            flatpak_ref: candidate.reference.clone(),
        },
        remote: candidate.remote,
        component: candidate.component,
        status,
        icons: icons.clone(),
    };
    let status = match installed
        .iter()
        .find(|app| app.reference == *candidate.reference && app.origin == *candidate.remote)
    {
        Some(app) => installed_status(app.version.clone()),
        None => Status::Available {
            version: String::new(),
        },
    };
    let mut rows = vec![row(FlatpakInstallation::User, candidate.remote, status)];
    for (app, owner) in system.iter().zip(owners) {
        if *owner == Some(at) {
            rows.push(row(
                FlatpakInstallation::System,
                &app.origin,
                installed_status(None),
            ));
        }
    }
    rows
}

/// An installed app: the version Flatpak gives, none known when it gives
/// none. No update is claimed: Flatpak's own updates are not read here.
fn installed_status(version: Option<String>) -> Status {
    let version = version.unwrap_or_default();
    Status::Installed {
        offered: (!version.is_empty()).then(|| version.clone()),
        version,
        reason: InstallReason::Explicit,
        update: false,
    }
}

/// Whether `key` is an offer of a remote that is not Flathub.
pub fn is_foreign(key: &PackageKey) -> bool {
    matches!(key, PackageKey::Flatpak { remote, .. } if remote.as_str() != FLATHUB_REMOTE_NAME)
}

/// The Offering the main button follows ([`App::main_offering`]) among
/// `offerings`, except that the offer of a remote that is not Flathub (a
/// remote added by hand) is never in front of another source's, Flathub's or
/// pacman's: it is only considered when it is the only offer, or installed.
/// The source reads only remotes it checked, so a remote named
/// [`FLATHUB_REMOTE_NAME`] is Flathub's. `None` only for no offerings.
pub fn main_offering<'a>(
    offerings: &'a [Offering],
    recommended: Option<SourceId>,
    order: &SourceOrder,
    repos: Option<&RepoOrder>,
) -> Option<&'a Offering> {
    let others = offerings.iter().any(|offering| !is_foreign(&offering.key));
    prefer::main_offering(
        offerings.iter().filter(move |offering| {
            !others || !is_foreign(&offering.key) || offering.is_installed()
        }),
        recommended,
        order,
        repos,
    )
}

/// What a row keeps, in bytes: its text as the snapshot keeps it (the
/// offering it becomes holds the component's listing), and the offering and
/// the row themselves. The component stays the read's, which counted it.
pub fn row_bytes(row: &FlatpakRow<'_>) -> usize {
    let text = serde_json::to_vec(&row.component.listing())
        .map_or(FALLBACK_ROW_BYTES, |bytes| bytes.len());
    size_of::<FlatpakRow<'_>>() + size_of::<Offering>() + text
}

/// What the search index will take for the app `row` is, counted
/// by `tally` from the words the component really has. Call it for the rows
/// in the order [`within`] does.
pub fn index_share(tally: &mut IndexTally, row: &FlatpakRow<'_>) -> usize {
    tally.doc(&SearchDoc::from(row.component))
}

/// The offers of `linked` that fit in `budget`: each takes its
/// own bytes, and an app of its own the search index's share too, counted
/// from its words in `lang` ([`index_share`]). The first that does not fit
/// stops it, and everything after is left out, so what is kept never depends
/// on a lucky small one. Returns what was kept and how many offers were left
/// out.
///
/// This is where the budget cuts, before [`apply`] turns what stays into the
/// snapshot's own text: nothing the read kept is copied for an offer that
/// does not fit.
pub fn within<'a>(
    budget: &mut RetainedBudget,
    lang: &Lang,
    linked: Linked<'a>,
) -> (Linked<'a>, usize) {
    let Linked {
        fused,
        alone,
        ambiguous,
        tally: joined,
    } = linked;
    let mut full = false;
    let mut left_out = 0;
    let mut kept_fused = Vec::with_capacity(fused.len());
    for (id, row) in fused {
        if !full && budget.take(row_bytes(&row)) {
            kept_fused.push((id, row));
        } else {
            full = true;
            left_out += 1;
        }
    }
    let mut kept_alone = Vec::with_capacity(alone.len());
    // An app of another remote is never Flathub's: its own document.
    let mut docs: BTreeSet<(Option<&RemoteName>, AppId)> = BTreeSet::new();
    let mut tally = IndexTally::new(lang);
    for row in alone {
        if full {
            // Not counted: past the first that did not fit nothing is read,
            // so what the tally remembers stays within what was taken.
            left_out += 1;
            continue;
        }
        let share = index_share(&mut tally, &row);
        // One app in the index however many remotes offer it: the offer
        // after the first pays only what its words add beyond a share's
        // floor.
        let doc = (
            row.offered_elsewhere().then_some(row.remote),
            row.component.id.clone(),
        );
        let first = !docs.contains(&doc);
        let share = if first {
            share
        } else {
            share.saturating_sub(INDEX_BYTES_PER_DOC)
        };
        if budget.take(row_bytes(&row).saturating_add(share)) {
            docs.insert(doc);
            kept_alone.push(row);
        } else {
            full = true;
            left_out += 1;
        }
    }
    (
        Linked {
            fused: kept_fused,
            alone: kept_alone,
            ambiguous,
            tally: joined,
        },
        left_out,
    )
}

/// Adds the offers of `linked` to `entries` (the merge's, sorted by id,
/// kept so): to the app each joins, or as an app of its own. An offer an
/// app already has is not added twice, so applying twice is applying once.
///
/// An app of another remote than Flathub that nothing joined is never put
/// with another source's offers: it keeps its own id while no other app
/// has it (the same id in two such remotes is one app), else it is the app
/// `<id>.<remote>`, one per remote; one whose id cannot be made so, or is
/// another app's, is left out.
pub fn apply(entries: &mut Vec<Entry>, linked: Linked<'_>) {
    let mut at_id: BTreeMap<AppId, usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(at, entry)| match entry {
            Entry::App(app) => Some((app.app.id().clone(), at)),
            _ => None,
        })
        .collect();
    // The ids folded into an app: another remote's app never takes one.
    let folded: BTreeSet<AppId> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::App(app) => Some(app.app.aliases()),
            _ => None,
        })
        .flatten()
        .cloned()
        .collect();
    let mut own: BTreeMap<AppId, Vec<FlatpakRow<'_>>> = BTreeMap::new();
    let mut elsewhere: BTreeMap<AppId, BTreeMap<&RemoteName, Vec<FlatpakRow<'_>>>> =
        BTreeMap::new();
    for row in linked.alone {
        if row.offered_elsewhere() {
            elsewhere
                .entry(row.component.id.clone())
                .or_default()
                .entry(row.remote)
                .or_default()
                .push(row);
        } else {
            own.entry(row.component.id.clone()).or_default().push(row);
        }
    }
    let mut joined: BTreeMap<AppId, Vec<FlatpakRow<'_>>> = BTreeMap::new();
    for (id, row) in linked.fused {
        joined.entry(id).or_default().push(row);
    }
    for (id, rows) in joined {
        if let Some(at) = at_id.get(&id) {
            if let Entry::App(app) = &mut entries[*at] {
                add_offerings(app, rows);
            }
        }
    }
    let mut added = false;
    for (id, rows) in own {
        added |= place(entries, &mut at_id, id, rows);
    }
    for (id, by_remote) in elsewhere {
        let free = |entries: &[Entry], at_id: &BTreeMap<AppId, usize>, at: &AppId, remote| {
            !folded.contains(at)
                && at_id
                    .get(at)
                    .is_none_or(|place| elsewhere_app(&entries[*place], &id, remote))
        };
        if free(entries, &at_id, &id, None) {
            let rows = by_remote.into_values().flatten().collect();
            added |= place(entries, &mut at_id, id, rows);
            continue;
        }
        for (remote, rows) in by_remote {
            let Ok(apart) = format!("{id}.{remote}").parse::<AppId>() else {
                continue;
            };
            if free(entries, &at_id, &apart, Some(remote)) {
                added |= place(entries, &mut at_id, apart, rows);
            }
        }
    }
    if added {
        entries.sort_by_key(Entry::id);
    }
}

/// Adds `rows` to the app `id` an earlier application made, or makes it.
/// Whether an entry was added.
fn place(
    entries: &mut Vec<Entry>,
    at_id: &mut BTreeMap<AppId, usize>,
    id: AppId,
    rows: Vec<FlatpakRow<'_>>,
) -> bool {
    match at_id.get(&id) {
        Some(at) => {
            if let Entry::App(app) = &mut entries[*at] {
                add_offerings(app, rows);
            }
            false
        }
        None => match alone_entry(id.clone(), rows) {
            Some(entry) => {
                at_id.insert(id, entries.len());
                entries.push(Entry::App(entry));
                true
            }
            None => false,
        },
    }
}

/// Whether `entry` is the app of its own an earlier [`apply`] made for the
/// app `component` of remotes other than Flathub (of `remote`, when one is
/// given): Flatpak offers of `component` only, the person's each from such
/// a remote.
fn elsewhere_app(entry: &Entry, component: &AppId, remote: Option<&RemoteName>) -> bool {
    let Entry::App(app) = entry else {
        return false;
    };
    app.app.offerings().iter().all(|offering| {
        offering.listing.component.as_ref() == Some(component)
            && match &offering.key {
                PackageKey::Flatpak {
                    installation: FlatpakInstallation::System,
                    ..
                } => true,
                PackageKey::Flatpak { remote: of, .. } => {
                    of.as_str() != FLATHUB_REMOTE_NAME && remote.is_none_or(|remote| remote == of)
                }
                _ => false,
            }
    })
}

impl FlatpakRow<'_> {
    /// Whether a remote other than Flathub offers it.
    fn offered_elsewhere(&self) -> bool {
        self.remote.as_str() != FLATHUB_REMOTE_NAME
    }
}

fn offering_of(row: FlatpakRow<'_>) -> Offering {
    Offering::new(row.key, row.status, row.component.listing())
}

/// `app` with the offers of `rows` it does not have.
fn add_offerings(app: &mut AppEntry, rows: Vec<FlatpakRow<'_>>) {
    let mut offerings = app.app.offerings().to_vec();
    let before = offerings.len();
    for row in rows {
        if !offerings.iter().any(|offering| offering.key == row.key) {
            offerings.push(offering_of(row));
        }
    }
    if offerings.len() == before {
        return;
    }
    // Each key once and at least one offering: it cannot fail; were it to,
    // the app keeps the offers it had.
    if let Ok(rebuilt) = App::new(
        app.app.id().clone(),
        app.app.aliases().to_vec(),
        app.app.kind(),
        offerings,
    ) {
        app.app = rebuilt;
    }
}

/// The app `id` of its own from its offers, the first of a Flathub's, else
/// the first by key, giving its text and its icons.
fn alone_entry(id: AppId, mut rows: Vec<FlatpakRow<'_>>) -> Option<AppEntry> {
    rows.sort_by(|a, b| (is_foreign(&a.key), &a.key).cmp(&(is_foreign(&b.key), &b.key)));
    rows.dedup_by(|later, earlier| later.key == earlier.key);
    let lead = rows.first()?;
    let component = &lead.component;
    let mut signals = Signals::new(Source::Flatpak(FlatpakKind::App));
    signals.appstream = Some(AppStream {
        kind: component.kind,
        extends: Vec::new(),
    });
    signals.installed = rows
        .iter()
        .any(|row| matches!(row.status, Status::Installed { .. }))
        .then_some(InstallReason::Explicit);
    // A Flatpak id is a catalog identity.
    signals.mapped = true;
    let classification = classify(&signals);
    let component_kind = component.kind;
    let stock_icon = component.icons.iter().find_map(|icon| match icon {
        Icon::Stock(name) => Some(name.clone()),
        _ => None,
    });
    let cached_icons = lead.icons.clone();
    let license = component
        .license
        .as_deref()
        .and_then(|text| license::classify([text]));
    let upstreams = [&component.urls.homepage, &component.urls.vcs_browser]
        .into_iter()
        .flatten()
        .map(|url| url.as_str().to_owned())
        .collect();
    let offerings: Vec<Offering> = rows.into_iter().map(offering_of).collect();
    let app = App::new(id, [], classification.kind, offerings).ok()?;
    Some(AppEntry {
        app,
        reason: classification.reason,
        component_kind,
        stock_icon,
        cached_icons,
        install_date: None,
        license,
        updated_at: None,
        upstreams,
        // What a catalog app's data provides joins Flathub's apps; this one
        // is Flatpak's.
        provides: Vec::new(),
    })
}

#[cfg(test)]
mod tests;
