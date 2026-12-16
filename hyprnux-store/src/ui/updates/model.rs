//! What the Updates screen lists and what its buttons say: plain data
//! over the source's list of updates, so it is tested without a window.
//!
//! **One rule for apps and system.** The list is sorted by
//! [`ready::split`], the function that makes `updates.json`'s counts: the
//! screen, its sidebar count and the desktop's badge never disagree.
//!
//! **One button while pacman updates the whole system.** pacman updates
//! the whole system or nothing (a full `-Syu`, never a part of it), so
//! while the source says it updates nothing apart
//! ([`Updater::updates_apart`](crate::backend::traits::Updater::updates_apart)),
//! the screen offers one button, « Tout mettre à jour »: a button for the
//! apps alone would promise what pacman cannot do. Applications and
//! Système stay apart in the list, which is a list, not a choice. A source
//! that updates a part on its own (Flatpak) gets the two group buttons
//! back, each planning its group only.
//!
//! **Community apps on their own.** With the AUR shown and
//! `sources.aur.enabled` on, the
//! installed packages no repository offers are compared with the kept AUR
//! archive ([`community::find`]): each newer one is a line of its own,
//! updated through its own AUR flow, never with the system. Their buttons
//! wait while pacman has anything to update (the install refuses a system
//! that is behind). « Tout mettre à jour » then runs the system first, and
//! each community app the store installed after it, one at a time
//! ([`super::queue`]), unless `updates.includeApps` is off: then it runs
//! the system alone.
//!
//! **A group at a time.** Beside « Tout mettre à jour », « Mettre à jour le
//! système » is pacman's whole update without the community apps (shown
//! only while « Tout » takes some, else it would do the same), and « Mettre
//! à jour les apps de la communauté » is the queue of the ones the store
//! installed, without the system: greyed, with why, while the system is
//! behind, and not shown when « Tout » is that same queue. Never two
//! buttons doing the same thing.
//!
//! **Flatpak apps beside them.** With Flatpak on, the
//! updates of the person's Flatpak apps ([`FlatpakListed`]) are read on
//! their own, from each remote of the person's the store uses: they count
//! in the sidebar, they are listed in a group of their own, and « Tout
//! mettre à jour » takes them, in the same review as the system's (one
//! plan each, two actions once confirmed: Flatpak's runs as the person).
//! A list Flatpak could not give never hides the system's.
//!
//! **Apps for everyone.** For an administrator's account,
//! the apps installed « pour tout le monde » from the system's Flathub are
//! listed in the same group, read apart (`Pending::flatpak_everyone`), and
//! taken in the same review: they count as the person's do, and a list of
//! theirs that cannot be read never hides the person's or the system's.
//!
//! The list is read off the UI thread ([`spawn`]): the source's list is
//! read from its index (no command, no network), the local database's
//! entries within [`ready`]'s bounds, and the store's own list of what it
//! installed ([`StoreInstalls`]).

use std::sync::Arc;

use futures_channel::oneshot;

use super::queue::{QueueMsg, Scope};
use crate::actions::Origin;
use crate::backend::pacman::backend::PacmanBackend;
use crate::backend::pacman::index::ForeignPackage;
use crate::backend::traits::{Backend, Listing, UpdateScope};
use crate::backend::types::{AvailableUpdate, BackendError, CancelToken};
use crate::backend::SystemRoot;
use crate::catalog::community::Community;
use crate::catalog::Status;
use crate::i18n::{keys, I18n, Key};
use crate::ident::FlatpakInstallation;
use crate::planner::action::Intent;
use crate::planner::StoreError;
use crate::sources::updates::community::{self, CommunityLine, DevLine, Exclusion, Provenance};
use crate::sources::updates::ready::{self, DesktopEntryLookup, LocalLaunchers, NoLaunchers};
use crate::sources::updates::store_installs::StoreInstalls;
use crate::state_dir::StateDir;
use crate::ui::page::AurInstall;
use crate::ui::review::{self, ActionMsg};

/// What waits, in the two kinds of `updates.json`, each in the source's
/// order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pending {
    pub apps: Vec<AvailableUpdate>,
    pub system: Vec<AvailableUpdate>,
    /// Whether the source updates a part apart from the rest
    /// ([`Updater::updates_apart`](crate::backend::traits::Updater::updates_apart)):
    /// never for pacman.
    pub apart: bool,
    /// The community apps with a newer version, by name; none while the
    /// AUR is off.
    pub community: Vec<CommunityLine>,
    /// The development versions installed: shown in Advanced, never
    /// offered.
    pub unverifiable: Vec<DevLine>,
    /// How the source's list stands to its databases as they are now
    /// ([`Updater::listing`](crate::backend::traits::Updater::listing)):
    /// an update just made may not show yet.
    pub listing: Listing,
    /// The person's Flatpak apps that wait, read apart from the source's
    /// list ([`read_flatpak`]): [`FlatpakListed::None`] without Flatpak.
    pub flatpak: FlatpakListed,
    /// The Flatpak apps installed for everyone that wait, read apart from
    /// the person's: [`FlatpakListed::None`] when they are
    /// not listed (not an administrator, no Flathub of the system's).
    pub flatpak_everyone: FlatpakListed,
}

/// The two lists of the Flatpak apps that wait, each as its own read left
/// it: the person's and the ones installed for everyone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub struct FlatpakLists {
    pub mine: FlatpakListed,
    pub everyone: FlatpakListed,
}

#[cfg_attr(not(feature = "net"), allow(dead_code))]
impl FlatpakLists {
    /// Every app that waits, with the installation it is in: the person's
    /// first. None of a list that was not read.
    pub fn rows(&self) -> impl Iterator<Item = (&AvailableUpdate, FlatpakInstallation)> {
        fn of(listed: &FlatpakListed) -> &[AvailableUpdate] {
            match listed {
                FlatpakListed::Read(list) => list,
                FlatpakListed::None | FlatpakListed::Unread => &[],
            }
        }
        of(&self.mine)
            .iter()
            .map(|update| (update, FlatpakInstallation::User))
            .chain(
                of(&self.everyone)
                    .iter()
                    .map(|update| (update, FlatpakInstallation::System)),
            )
    }

    /// How many apps wait, in both lists.
    pub fn count(&self) -> usize {
        self.rows().count()
    }

    /// Whether either list could not be read.
    pub fn unread(&self) -> bool {
        self.mine == FlatpakListed::Unread || self.everyone == FlatpakListed::Unread
    }
}

/// The updates of the person's Flatpak apps, as their own read left them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(not(feature = "net"), allow(dead_code))] // no Flatpak without `net`
pub enum FlatpakListed {
    /// No Flatpak here (off, missing, no remote of the person's the store
    /// uses), or not read yet: nothing is said of it.
    #[default]
    None,
    /// The apps that wait, in the person's remotes' order.
    Read(Vec<AvailableUpdate>),
    /// Flatpak could not say (no network, a remote that did not answer):
    /// the screen says so in a line, and the rest stays as read.
    Unread,
}

impl Pending {
    /// `list` sorted by the one rule ([`ready::split`]), from a source that
    /// updates the whole system at once.
    pub fn sort(list: &[AvailableUpdate], lookup: &dyn DesktopEntryLookup) -> Self {
        let split = ready::split(list, lookup);
        Self {
            apps: split.apps.into_iter().cloned().collect(),
            system: split.system.into_iter().cloned().collect(),
            ..Self::default()
        }
    }

    /// Nothing waits, and nothing is unknown: a Flatpak list that could not
    /// be read is never « à jour ».
    pub fn is_empty(&self) -> bool {
        self.apps.is_empty()
            && self.system.is_empty()
            && self.community.is_empty()
            && self.flatpak_count() == 0
            && !self.flatpak_lists().unread()
    }

    /// Both Flatpak lists, as read.
    pub fn flatpak_lists(&self) -> FlatpakLists {
        FlatpakLists {
            mine: self.flatpak.clone(),
            everyone: self.flatpak_everyone.clone(),
        }
    }

    /// How many Flatpak apps wait, the person's and the ones for everyone.
    pub fn flatpak_count(&self) -> usize {
        self.flatpak_updates().len() + self.flatpak_everyone_updates().len()
    }

    /// The Flatpak apps for everyone that wait: none unless their list was
    /// read.
    pub fn flatpak_everyone_updates(&self) -> &[AvailableUpdate] {
        match &self.flatpak_everyone {
            FlatpakListed::Read(list) => list,
            FlatpakListed::None | FlatpakListed::Unread => &[],
        }
    }

    /// The same list with both Flatpak lists `lists`.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub fn with_flatpak_lists(&self, lists: FlatpakLists) -> Self {
        Self {
            flatpak: lists.mine,
            flatpak_everyone: lists.everyone,
            ..self.clone()
        }
    }

    /// The person's Flatpak apps that wait: none unless their list was read.
    pub fn flatpak_updates(&self) -> &[AvailableUpdate] {
        match &self.flatpak {
            FlatpakListed::Read(list) => list,
            FlatpakListed::None | FlatpakListed::Unread => &[],
        }
    }

    /// The same list with the Flatpak apps' read `flatpak`.
    #[cfg(test)]
    pub fn with_flatpak(&self, flatpak: FlatpakListed) -> Self {
        Self {
            flatpak,
            ..self.clone()
        }
    }

    /// Whether the source has anything to update: a community app waits
    /// for it (the install refuses a system that is behind).
    pub fn pacman_behind(&self) -> bool {
        !self.apps.is_empty() || !self.system.is_empty()
    }

    /// The community lines « Tout mettre à jour »'s queue takes
    /// ([`Scope::Store`] when the system is up to date): the apps the store
    /// installed, never one installed outside it.
    pub fn queueable(&self) -> impl Iterator<Item = &CommunityLine> {
        self.community.iter().filter(|line| line.is_store())
    }

    /// The community lines the group's button takes ([`Scope::Community`]):
    /// the store's own, and the ones installed outside it from the AUR's
    /// recipe, each reviewed and authorised on its own.
    pub fn group_queueable(&self) -> impl Iterator<Item = &CommunityLine> {
        self.community.iter().filter(|line| line.in_group())
    }

    /// How many community lines the store did not install: « Tout mettre à
    /// jour » leaves them out.
    pub fn left_out(&self) -> usize {
        self.community
            .iter()
            .filter(|line| !line.is_store())
            .count()
    }

    /// How many community lines the group's button leaves out too: each is
    /// updated from its own line only.
    pub fn excluded(&self) -> usize {
        self.community.iter().filter(|line| line.excluded()).count()
    }

    /// The community lines as updates, for `updates.json`'s apps.
    pub fn community_updates(&self) -> impl Iterator<Item = &AvailableUpdate> {
        self.community.iter().map(|line| &line.update)
    }

    /// The number the sidebar's entry shows: one line per app, community
    /// and Flatpak apps included, and one for the system when anything else
    /// waits. `None` when nothing waits.
    pub fn badge(&self) -> Option<u32> {
        let lines = self.apps.len()
            + self.community.len()
            + self.flatpak_count()
            + usize::from(!self.system.is_empty());
        (lines > 0).then(|| u32::try_from(lines).unwrap_or(u32::MAX))
    }
}

/// What the community lines are read from: pacman's index (the installed
/// packages no repository offers), the catalog's community (the kept
/// archive) and the state folder (what the store installed). The window
/// gives it only while the AUR is shown and `sources.aur.enabled` is on.
#[derive(Clone)]
pub struct CommunityInput {
    pub foreign: Foreign,
    pub community: Arc<Community>,
    pub state: StateDir,
}

/// Where the installed packages no repository lists come from.
#[derive(Clone)]
pub enum Foreign {
    Pacman(Arc<PacmanBackend>),
    /// Debug builds, `--qa-sim`: the sim's, so the community group shows
    /// with nothing real read.
    #[cfg(debug_assertions)]
    Sim(crate::runners::sim_script::SimKit),
}

impl Foreign {
    /// Each with what the local database says of it. The sim's say
    /// nothing: none of them is taken by the group update unless the
    /// store's list holds it.
    fn list(&self) -> Option<Vec<ForeignPackage>> {
        match self {
            Self::Pacman(pacman) => pacman.foreign_facts(),
            #[cfg(debug_assertions)]
            Self::Sim(kit) => Some(
                kit.foreign()
                    .into_iter()
                    .map(ForeignPackage::bare)
                    .collect(),
            ),
        }
    }
}

impl std::fmt::Debug for CommunityInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommunityInput")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl CommunityInput {
    /// The community lines, from the index as it is: `None` when it cannot
    /// tell what no repository offers (then what waits is not known).
    fn find(&self) -> Option<community::CommunityFound> {
        let foreign = self.foreign.list()?;
        let published = |name: &crate::ident::PackageName| {
            let variant = self.community.package(name)?;
            match &variant.offering.status {
                Status::Available { version } => Some(community::Published {
                    version: version.clone(),
                    base: variant.facts.base.clone(),
                    first_submitted: variant.facts.first_submitted,
                }),
                _ => None,
            }
        };
        Some(community::find(
            &foreign,
            published,
            &StoreInstalls::read(&self.state),
        ))
    }
}

/// Where the list is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Listed {
    /// Not read yet.
    #[default]
    Reading,
    /// The source could not give its list (its index is being read again,
    /// it has none, or it could not read every repository): what waits is
    /// not known, so only « Mettre à jour le système » is offered, when the
    /// source offers it ([`offers_system_update_unread`]), and nothing says
    /// "up to date".
    Unknown,
    Read(Arc<Pending>),
}

impl Listed {
    pub fn pending(&self) -> Option<&Pending> {
        match self {
            Listed::Read(pending) => Some(pending),
            Listed::Reading | Listed::Unknown => None,
        }
    }
}

/// Reads what waits: `backend`'s list, sorted with the local database
/// under `root` (pacman's); without a root (a simulation), every update is
/// system. With `community`, the community lines too. An error when either
/// cannot be told (the source refuses its list, or the index cannot say
/// what no repository offers): the screen says what waits is unknown,
/// never that the computer is up to date. Blocks: run it off the UI thread.
pub fn read(
    backend: &dyn Backend,
    root: Option<&SystemRoot>,
    community: Option<&CommunityInput>,
    cancel: &CancelToken,
) -> Result<Pending, BackendError> {
    let updater = backend
        .updater()
        .ok_or_else(|| BackendError::Refused("this source lists no updates".to_string()))?;
    let list = updater.check_updates(cancel)?;
    let sorted = match root {
        Some(root) => Pending::sort(&list, &LocalLaunchers::new(root)),
        None => Pending::sort(&list, &NoLaunchers),
    };
    let found = match community {
        Some(input) => input.find().ok_or_else(|| {
            BackendError::Refused("what no repository offers is not known".to_string())
        })?,
        None => community::CommunityFound::default(),
    };
    Ok(Pending {
        apart: updater.updates_apart(),
        community: found.updates,
        unverifiable: found.unverifiable,
        listing: updater.listing(),
        ..sorted
    })
}

/// Starts [`read`] on a thread of its own and returns at once; the reply
/// wakes the window (no timer, no polling). Fails only when no thread can
/// be started.
pub fn spawn(
    backend: Arc<dyn Backend>,
    root: Option<SystemRoot>,
    community: Option<CommunityInput>,
) -> Result<oneshot::Receiver<Result<Pending, BackendError>>, StoreError> {
    let (sender, reply) = oneshot::channel();
    std::thread::Builder::new()
        .name("hyprnux-store-updates".into())
        .spawn(move || {
            let read = read(
                backend.as_ref(),
                root.as_ref(),
                community.as_ref(),
                &CancelToken::new(),
            );
            // A closed receiver: a newer read replaced this one.
            let _ = sender.send(read);
        })
        .map_err(StoreError::Thread)?;
    Ok(reply)
}

/// Reads the updates of the Flatpak apps from `source`: the person's (the
/// remotes of theirs the store uses) and, apart, the ones installed for
/// everyone when `source` lists them. What Flatpak cannot tell is
/// [`FlatpakListed::Unread`], never an empty list; a list not made is
/// [`FlatpakListed::None`]. Blocks (Flatpak asks each remote): run it off
/// the UI thread.
#[cfg(feature = "net")]
pub fn read_flatpak(
    source: &crate::backend::flatpak::FlatpakUpdates,
    cancel: &CancelToken,
) -> FlatpakLists {
    let listed = |list: Option<Result<Vec<AvailableUpdate>, _>>| match list {
        None => FlatpakListed::None,
        Some(Ok(list)) => FlatpakListed::Read(list),
        Some(Err(_)) => FlatpakListed::Unread,
    };
    let lists = source.lists(cancel);
    FlatpakLists {
        mine: listed(lists.mine),
        everyone: listed(lists.everyone),
    }
}

/// What a button covers, as it says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Everything that waits.
    Everything,
    /// The system, apart from the apps.
    System,
    /// The apps, apart from the system.
    Apps,
    /// The community apps the store installed, apart from the system.
    Community,
    /// The person's Flatpak apps alone, while « Tout mettre à jour » is the
    /// community apps' queue and the system is up to date.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    Flatpak,
}

/// The count under a button, kept as numbers so it is read before it is
/// worded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// « 5 apps et 309 composants système »: nothing counted twice.
    Everything { apps: usize, system: usize },
    /// « 309 composants système ».
    System { system: usize },
    /// « 5 apps ».
    Apps { apps: usize },
    /// What a queue of community apps does, in a few words: the system
    /// first when it is part of it, then the apps, not checked (each app's
    /// review says the rest).
    Queue { system: bool },
    /// The system's update without the community apps, under « Mettre à
    /// jour le système » while « Tout mettre à jour » takes some, or under
    /// « Tout » with `updates.includeApps` off: « 5 apps et 309 composants
    /// système. Sans les 3 apps de la communauté. »
    SystemAlone {
        apps: usize,
        system: usize,
        community: usize,
    },
    /// The community apps' queue: what the queue does (the same words as
    /// « Tout mettre à jour »'s without the system), with `elsewhere` that
    /// it takes apps installed outside the store too, not checked either.
    Community { elsewhere: bool },
}

impl Note {
    /// The count in words. A part that is zero is left out.
    pub fn text(self, i18n: &I18n) -> String {
        let apps = |count: usize| i18n.t_count(keys::UPDATES_COUNT_APPS, count as u64);
        let system = |count: usize| i18n.t_count(keys::UPDATES_COUNT_SYSTEM, count as u64);
        match self {
            Note::Everything {
                apps: 0,
                system: count,
            }
            | Note::System { system: count } => system(count),
            Note::Everything {
                apps: count,
                system: 0,
            }
            | Note::Apps { apps: count } => apps(count),
            Note::Everything {
                apps: some,
                system: other,
            } => i18n.t_with(
                keys::UPDATES_COUNT_BOTH,
                &[("apps", &apps(some)), ("system", &system(other))],
            ),
            Note::Queue { system: true } => i18n.t(keys::UPDATES_QUEUE_NOTE),
            Note::Queue { system: false } => i18n.t(keys::UPDATES_QUEUE_NOTE_COMMUNITY),
            Note::SystemAlone {
                apps,
                system,
                community,
            } => {
                let count = Note::Everything { apps, system }.text(i18n);
                if community == 0 {
                    return count;
                }
                let aside = i18n.t_count(keys::UPDATES_LEFT_OUT_COMMUNITY, community as u64);
                format!("{count}. {aside}")
            }
            Note::Community { elsewhere: false } => i18n.t(keys::UPDATES_QUEUE_NOTE_COMMUNITY),
            Note::Community { elsewhere: true } => {
                i18n.t(keys::UPDATES_QUEUE_NOTE_COMMUNITY_ELSEWHERE)
            }
        }
    }
}

/// One button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    pub choice: Choice,
    pub label: Key,
    pub note: Note,
    /// How many community apps installed outside the store it leaves out;
    /// only « Tout mettre à jour » says it.
    pub left_out: usize,
    /// What its review plans: [`UpdateScope::All`] for « Tout mettre à
    /// jour », the group's own updates for the others.
    pub scope: UpdateScope,
    /// The queue a press starts instead of a review, when community apps
    /// are part of it.
    pub queue: Option<Scope>,
    /// Why the button cannot be pressed now, said beside it: the community
    /// apps' while the system is behind. `None` when it can.
    pub blocked: Option<Key>,
    /// Its review also updates the person's Flatpak apps: a plan of their
    /// own beside the system's, or the review's only plan.
    pub flatpak: bool,
}

impl Button {
    /// The line under the button: what it covers, then how many community
    /// apps it leaves out.
    pub fn note_text(&self, i18n: &I18n) -> String {
        let note = self.note.text(i18n);
        if self.left_out == 0 {
            return note;
        }
        let left = i18n.t_count(keys::UPDATES_LEFT_OUT_ONLY, self.left_out as u64);
        // « 5 apps et 309 composants système. Pas incluses… »: a count has
        // no full stop of its own, the queue's note has one.
        if note.ends_with('.') {
            format!("{note} {left}")
        } else {
            format!("{note}. {left}")
        }
    }

    /// What a press sends: nothing while it is blocked, the queue it starts,
    /// else the review of the button's update.
    pub fn press(&self) -> Option<crate::app::Message> {
        if self.blocked.is_some() {
            return None;
        }
        if let Some(scope) = &self.queue {
            return Some(crate::app::Message::Queue(QueueMsg::Start(scope.clone())));
        }
        #[cfg(feature = "net")]
        if self.flatpak {
            return Some(crate::app::Message::Action(ActionMsg::ReviewEverything));
        }
        match &self.scope {
            UpdateScope::All => review::press_update(true),
            UpdateScope::Only(_) => Some(crate::app::Message::Action(ActionMsg::Review(
                Intent::Update(self.scope.clone()),
                Origin::System,
            ))),
        }
    }
}

/// The Flatpak apps' own button, « Mettre à jour les apps Flatpak », while
/// the system's list is unknown: their review alone, the
/// person's and the ones for everyone. `None` when none waits.
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub fn flatpak_button(lists: &FlatpakLists) -> Option<Button> {
    let apps = lists.count();
    (apps > 0).then_some(Button {
        choice: Choice::Flatpak,
        label: keys::UPDATES_FLATPAK_ALL,
        note: Note::Apps { apps },
        left_out: 0,
        scope: UpdateScope::All,
        queue: None,
        blocked: None,
        flatpak: true,
    })
}

/// The buttons to draw, « Tout mettre à jour » first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Buttons {
    pub shown: Vec<Button>,
    /// Whether the source updates the whole system at once (pacman): the
    /// one button is then all there is, and Advanced says why.
    pub whole: bool,
}

/// What the window allows, for [`buttons`].
#[derive(Debug, Clone, Copy)]
pub struct Allowed {
    /// The package manager offers the system update.
    pub can_update: bool,
    /// What an AUR app offers.
    pub aur: AurInstall,
    /// `updates.includeApps`: « Tout mettre à jour » also updates the
    /// community apps.
    pub include_apps: bool,
}

/// The buttons over `pending`, where the source offers the system update
/// (`allowed.can_update`) and community apps install as `allowed.aur`
/// says: none when nothing waits, each one only when it has something to
/// do. « Tout mettre à jour » first, unless the system is up to date and it
/// would take no community app.
///
/// While the source updates a part on its own ([`Pending::apart`]) and both
/// apps and system wait: « Mettre à jour le système » and « Mettre à jour
/// les apps » too, each planning its group only.
///
/// With community apps the store installed and the AUR install on:
/// « Tout mettre à jour » starts their queue ([`Scope::Everything`], the
/// system first, when it waits; else [`Scope::Store`]), and its note says
/// what the queue does, then how many community apps it does not include
/// (the ones installed outside the store); then, while the system waits,
/// « Mettre à jour le système » is pacman's whole update without them (its
/// note counts the community apps it leaves out). « Tout » never takes a
/// community app the store did not install. With
/// `allowed.include_apps` off (`updates.includeApps`) there is no such
/// queue: « Tout mettre à jour » updates the system alone, as it does
/// without the AUR, and its note says the community apps are left out
/// (« Mettre à jour le système » would say the same, so it is not shown).
///
/// The person's Flatpak apps that wait ([`Pending::flatpak_updates`]) are
/// apps to « Tout mettre à jour »: its note counts them with the apps, and
/// its review plans them beside the system's (`flatpak`), or alone when the
/// system is up to date. While « Tout » is the community apps' queue with
/// the system up to date, « Mettre à jour les apps Flatpak » takes them.
///
/// Last, « Mettre à jour les apps de la communauté » ([`Scope::Community`]):
/// the queue of the store's own and of the ones installed outside it from
/// the recipe the AUR holds under their name ([`Pending::group_queueable`]),
/// each reviewed and authorised on its own, without the system; greyed
/// with why while the system is behind (the install refuses it). Shown
/// whatever `updates.includeApps` says, except when « Tout mettre à jour »
/// is that very queue (the system up to date, `updates.includeApps` on,
/// and the group takes no app outside the store's own). Its note says in a
/// few words what the queue does, naming the apps installed outside the
/// store when it takes some: the review of each app says the rest.
pub fn buttons(pending: &Pending, allowed: Allowed) -> Buttons {
    let Allowed {
        can_update,
        aur,
        include_apps,
    } = allowed;
    let system_waits = pending.pacman_behind();
    if system_waits && !can_update {
        return Buttons::default();
    }
    let (apps, system) = (pending.apps.len(), pending.system.len());
    let flatpak = pending.flatpak_count();
    let (queueable, group) = if aur == AurInstall::On {
        (
            pending.queueable().count(),
            pending.group_queueable().count(),
        )
    } else {
        (0, 0)
    };
    // Said only while a line's button can act on it and « Tout mettre à
    // jour » would otherwise be read as taking the store's own apps (with
    // `updates.includeApps` off it takes none).
    let left_out = if aur == AurInstall::On && include_apps {
        pending.left_out()
    } else {
        0
    };
    let mut shown = Vec::new();
    if include_apps && queueable > 0 {
        shown.push(Button {
            choice: Choice::Everything,
            label: keys::UPDATES_ALL,
            note: Note::Queue {
                system: system_waits,
            },
            left_out,
            scope: UpdateScope::All,
            // Never the group's scope: « Tout » takes only what the store
            // installed, whatever the group's button would take.
            queue: Some(if system_waits {
                Scope::Everything
            } else {
                Scope::Store
            }),
            blocked: None,
            // The queue's system review plans them too.
            flatpak: system_waits && flatpak > 0,
        });
        if system_waits {
            shown.push(Button {
                choice: Choice::System,
                label: keys::UPDATES_SYSTEM,
                note: Note::SystemAlone {
                    apps,
                    system,
                    community: pending.community.len(),
                },
                left_out: 0,
                scope: UpdateScope::All,
                queue: None,
                blocked: None,
                flatpak: false,
            });
        } else if flatpak > 0 {
            shown.push(Button {
                choice: Choice::Flatpak,
                label: keys::UPDATES_FLATPAK_ALL,
                note: Note::Apps { apps: flatpak },
                left_out: 0,
                scope: UpdateScope::All,
                queue: None,
                blocked: None,
                flatpak: true,
            });
        }
    } else if system_waits || flatpak > 0 {
        shown.push(Button {
            choice: Choice::Everything,
            label: keys::UPDATES_ALL,
            // With `updates.includeApps` off « Tout » is the system alone
            // (with the Flatpak apps): its note says every community app
            // is left out (no « Mettre à jour le système » here to say it).
            note: if include_apps {
                Note::Everything {
                    apps: apps + flatpak,
                    system,
                }
            } else {
                Note::SystemAlone {
                    apps: apps + flatpak,
                    system,
                    community: pending.community.len(),
                }
            },
            left_out,
            scope: UpdateScope::All,
            queue: None,
            blocked: None,
            flatpak: flatpak > 0,
        });
        if pending.apart && apps > 0 && system > 0 {
            let names = |list: &[AvailableUpdate]| {
                UpdateScope::Only(list.iter().map(|u| u.name.clone()).collect())
            };
            shown.push(Button {
                choice: Choice::System,
                label: keys::UPDATES_SYSTEM,
                note: Note::System { system },
                left_out: 0,
                scope: names(&pending.system),
                queue: None,
                blocked: None,
                flatpak: false,
            });
            shown.push(Button {
                choice: Choice::Apps,
                label: keys::UPDATES_APPS,
                note: Note::Apps { apps },
                left_out: 0,
                scope: names(&pending.apps),
                queue: None,
                blocked: None,
                flatpak: false,
            });
        }
    }
    // Never two buttons doing the same thing: with the system up to date
    // and the queue in « Tout », « Tout » is that queue unless the group
    // takes apps installed outside the store too.
    let tout_is_the_queue = include_apps && !system_waits && queueable > 0 && group == queueable;
    if group > 0 && !tout_is_the_queue {
        shown.push(Button {
            choice: Choice::Community,
            label: keys::UPDATES_COMMUNITY_ALL,
            note: Note::Community {
                // Some of what it takes was installed outside the store.
                elsewhere: group > queueable,
            },
            left_out: 0,
            // Not planned as one review: the queue reviews each app.
            scope: UpdateScope::All,
            queue: Some(Scope::Community),
            blocked: community_blocked(pending, aur),
            flatpak: false,
        });
    }
    // Advanced's why of the one button, when « Tout mettre à jour » is one
    // for the system's sake (never for the Flatpak apps alone).
    let whole = !pending.apart && (system_waits || (include_apps && queueable > 0));
    Buttons { shown, whole }
}

/// Whether the Updates screen offers « Mettre à jour le système » under its
/// line saying what waits is unknown ([`Listed::Unknown`]): the source
/// offers the system update (`can_update`). pacman's whole update does not
/// depend on the store's list, and its review plans everything again from
/// pacman; the screen still never says « à jour ». Not while the list is
/// being read, nor over a list read (then [`buttons`] decides).
pub fn offers_system_update_unread(can_update: bool, listed: &Listed) -> bool {
    can_update && matches!(listed, Listed::Unknown)
}

/// Why a community app's « Mettre à jour » cannot be pressed now, or
/// `None` when it can: the system first, or the AUR install missing.
pub fn community_blocked(pending: &Pending, aur: AurInstall) -> Option<Key> {
    match aur {
        AurInstall::On if pending.pacman_behind() => Some(keys::UPDATES_COMMUNITY_SYSTEM_FIRST),
        AurInstall::On => None,
        AurInstall::Missing | AurInstall::Off => Some(keys::AUR_MISSING_BASIC),
    }
}

/// How many community apps wait on their own lines with nothing else to
/// update: the system is up to date and the group's button takes none of
/// them (each is left out), so no button of the top covers them. `None` otherwise, or while a line's
/// button cannot act.
pub fn community_pointer(pending: &Pending, aur: AurInstall) -> Option<usize> {
    let left = pending.excluded();
    (aur == AurInstall::On
        && left > 0
        && !pending.pacman_behind()
        && pending.group_queueable().next().is_none())
    .then_some(left)
}

/// The line that points to those rows, worded.
pub fn community_pointer_text(pending: &Pending, aur: AurInstall, i18n: &I18n) -> Option<String> {
    community_pointer(pending, aur)
        .map(|left| i18n.t_count(keys::UPDATES_COMMUNITY_POINTER, left as u64))
}

/// The note under a community app's name: for one the store did not
/// install, where it comes from and that its author may have changed
/// (the same words for every such line). Then, for one the group's
/// button leaves out, with the AUR install on (else no button can update
/// it): why ([`exclusion_why`]), a few words; its own button still updates
/// it, with the same warning in its review.
///
/// `None` for the store's own.
pub fn community_row_note(line: &CommunityLine, i18n: &I18n, aur: AurInstall) -> Option<String> {
    let from = i18n.t(keys::UPDATES_COMMUNITY_ELSEWHERE);
    Some(match line.provenance {
        Provenance::Store => return None,
        Provenance::Excluded(why) if aur == AurInstall::On => {
            format!("{from}. {}", skipped_text(why, i18n))
        }
        Provenance::Elsewhere | Provenance::Excluded(_) => from,
    })
}

/// « Laissée de côté : » why, the group's button leaves it out.
pub fn skipped_text(why: Exclusion, i18n: &I18n) -> String {
    i18n.t_with(
        keys::UPDATES_COMMUNITY_SKIPPED,
        &[("why", &i18n.t(exclusion_why(why)))],
    )
}

/// Why the group's button leaves an app out, as the clause said after
/// « Laissée de côté : » (its line) or « ne la prend plus : » (its review,
/// when the AUR's answer of the moment excludes it).
pub fn exclusion_why(why: Exclusion) -> Key {
    match why {
        Exclusion::OtherRecipe => keys::UPDATES_COMMUNITY_WHY_OTHER_RECIPE,
        Exclusion::Recreated => keys::UPDATES_COMMUNITY_WHY_RECREATED,
        Exclusion::Unknown => keys::UPDATES_COMMUNITY_WHY_UNKNOWN,
        Exclusion::SyncRepo => keys::UPDATES_COMMUNITY_WHY_SYNC_REPO,
    }
}

/// What a community line's button sends: that app's queue.
pub fn press_one(line: &CommunityLine) -> crate::app::Message {
    crate::app::Message::Queue(QueueMsg::Start(Scope::One(line.update.name.clone())))
}

#[cfg(test)]
mod tests;
