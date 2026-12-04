//! The review of an AUR app, prepared off the UI thread: its recipe and the
//! recipes it needs fetched, unpacked and read, then checked against
//! pacman's sync databases ([`crate::aur::recipe::prepare_review`]).
//!
//! The window holds a [`Preparer`], so its tests hand it a review of their
//! own and nothing here reaches the network. The real one runs on a thread
//! of its own and answers on a oneshot channel the window waits on as a
//! task, like the planning of a review.

use std::fmt;
use std::sync::Arc;

use futures_channel::oneshot;

use crate::aur::archive::AurPackage;
use crate::aur::local::input::LocalInput;
use crate::aur::recipe::{PrepareError, RecipeChanged};
use crate::backend::pacman::backend::PacmanBackend;
use crate::backend::pacman::dbcopy::DbCopyError;
use crate::backend::pacman::syncdb::DbReadError;
use crate::backend::types::CancelToken;
use crate::catalog::community::Community;
use crate::ident::{AurBase, PackageName};
use crate::planner::StoreError;
use crate::sources::updates::community::{self, Claim, Provenance};
use crate::ui::review::aur::model::AurReview;

/// A prepared review, as the window uses it.
pub trait Prepared: Send + Sync {
    fn review(&self) -> &AurReview;
    /// The recipes in the review's order: its `NodeId(i)` is the build's
    /// node `i`.
    fn bases(&self) -> &[AurBase];
    /// What the local run builds, the files read taken again: a file that
    /// changed since stops it. `asked` are the packages the person asked
    /// for.
    fn local_input(&self, asked: &[PackageName]) -> Result<LocalInput, RecipeChanged>;
}

impl Prepared for crate::aur::recipe::PreparedReview {
    fn review(&self) -> &AurReview {
        Self::review(self)
    }

    fn bases(&self) -> &[AurBase] {
        Self::bases(self)
    }

    fn local_input(&self, asked: &[PackageName]) -> Result<LocalInput, RecipeChanged> {
        Self::local_input(self, asked)
    }
}

/// A prepared review in a message.
#[derive(Clone)]
pub struct PreparedRef(pub Arc<dyn Prepared>);

impl fmt::Debug for PreparedRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PreparedRef").field(&self.0.bases()).finish()
    }
}

/// Why no review could be prepared. A build without the network only
/// ever says [`NoNetwork`](Self::NoNetwork).
#[derive(Debug, thiserror::Error)]
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub enum PrepareFailure {
    #[error(transparent)]
    Prepare(#[from] PrepareError),
    /// The private copy of pacman's sync databases could not be made.
    #[error(transparent)]
    DbCopy(DbCopyError),
    /// The copy could not be read.
    #[error(transparent)]
    DbRead(DbReadError),
    /// The AUR setting is off (or was turned off since).
    #[error("the AUR is off in the settings")]
    AurOff,
    /// No pacman to read the sync databases of.
    #[error("pacman is not available")]
    NoPacman,
    /// The AUR's index is not loaded: the catalog shows none of its apps.
    #[error("the AUR index is not loaded")]
    NoIndex,
    /// This build has no network.
    #[cfg_attr(feature = "net", allow(dead_code))]
    #[error("this build has no network")]
    NoNetwork,
    /// The thread could not start, or ended without an answer.
    #[error(transparent)]
    Stopped(StoreError),
    /// An app installed outside the store did not pass its check of the
    /// moment ([`HandCheck`]).
    #[error(transparent)]
    Hand(HandRefusal),
}

/// What a prepare reads, gathered on the UI thread.
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub struct PrepareInputs {
    pub base: AurBase,
    #[cfg(feature = "net")]
    pub aur: Option<crate::net::consent::AurEnabled>,
    pub community: Option<Arc<Community>>,
    pub pacman: Option<Arc<PacmanBackend>>,
    pub cancel: CancelToken,
    /// An update queue's row installed outside the store: checked again
    /// before its review opens. `None` for every other prepare.
    pub hand: Option<HandCheck>,
}

/// A row installed outside the store, checked at its prepare with what the
/// AUR answers now (its RPC `info`, not the kept archive, which may be a
/// day old) and the sync databases read for its review:
///
/// - the AUR must answer, and list the name ([`HandRefusal::Net`],
///   [`HandRefusal::Answer`], [`HandRefusal::NotListed`]): no answer, no
///   review;
/// - with `group` (the community group's button took it), the local
///   `%BASE%` must still be the AUR's `PackageBase`, and the AUR package
///   first submitted at or before the install date
///   ([`community::provenance`]), else [`HandRefusal::NotEligible`];
/// - no package a recipe of the review declares may be one a
///   synchronisation repository lists ([`HandRefusal::SyncRepo`]): an AUR
///   package never replaces one of Arch's or Hyprnux's.
///
/// Any refusal is the prepare's failure: the queue stops there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandCheck {
    pub name: PackageName,
    pub local_base: Option<PackageName>,
    /// Seconds since the epoch.
    pub install_date: Option<u64>,
    /// The group's button took it: it must still be eligible.
    pub group: bool,
}

/// Why a row installed outside the store gets no review.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub enum HandRefusal {
    /// The AUR's `info` could not be fetched.
    #[cfg(feature = "net")]
    #[error("the AUR's information on {name} could not be fetched: {error}")]
    Net {
        name: PackageName,
        error: crate::net::error::FetchError,
    },
    /// Its answer is refused, or no request could be made of the name.
    #[error("the AUR's information on {name} is refused: {why}")]
    Answer {
        name: PackageName,
        why: crate::aur::archive::InfoError,
    },
    /// The AUR does not list the name.
    #[error("the AUR does not list {0}")]
    NotListed(PackageName),
    /// The recipe is no longer the one installed.
    #[error("{name} is no longer the recipe it was installed from: {why:?}")]
    NotEligible {
        name: PackageName,
        why: crate::sources::updates::community::Exclusion,
    },
    /// A recipe declares a package a synchronisation repository lists.
    #[error("{0} is a package a synchronisation repository lists")]
    SyncRepo(PackageName),
}

#[cfg_attr(not(feature = "net"), allow(dead_code))] // run by a `net` build's prepare
impl HandCheck {
    /// The AUR's `info` answer (`answer`'s results) held to the check.
    pub fn fresh(&self, answer: &[AurPackage]) -> Result<(), HandRefusal> {
        let Some(package) = answer.iter().find(|package| package.name == self.name) else {
            return Err(HandRefusal::NotListed(self.name.clone()));
        };
        if !self.group {
            return Ok(());
        }
        let claim = Claim {
            local_base: self.local_base.as_ref(),
            install_date: self.install_date,
            aur_base: &package.base,
            first_submitted: package.first_submitted,
        };
        match community::provenance(false, false, &claim) {
            Provenance::Elsewhere => Ok(()),
            Provenance::Excluded(why) => Err(HandRefusal::NotEligible {
                name: self.name.clone(),
                why,
            }),
            // Not held by the store, as asked.
            Provenance::Store => Err(HandRefusal::NotListed(self.name.clone())),
        }
    }

    /// `declared` (every package the review's recipes make) held to the
    /// sync databases (`lists`).
    pub fn sync_repos<'a>(
        declared: impl IntoIterator<Item = &'a PackageName>,
        lists: impl Fn(&PackageName) -> bool,
    ) -> Result<(), HandRefusal> {
        match declared.into_iter().find(|name| lists(name)) {
            Some(name) => Err(HandRefusal::SyncRepo(name.clone())),
            None => Ok(()),
        }
    }
}

/// The AUR's RPC `info` on `name`, read ([`crate::aur::archive::read_info`]).
#[cfg(feature = "net")]
fn fetch_info(
    net: &crate::net::Net,
    aur: &crate::net::consent::AurEnabled,
    name: &PackageName,
    cancel: &CancelToken,
) -> Result<Vec<AurPackage>, HandRefusal> {
    use crate::aur::archive::{read_info, InfoError};
    use crate::net::request::Request;
    use crate::net::url::AurInfoQuery;
    use crate::net::Outcome;

    let refused = |why| HandRefusal::Answer {
        name: name.clone(),
        why,
    };
    let query =
        AurInfoQuery::new(std::slice::from_ref(name)).map_err(|_| refused(InfoError::Json))?;
    let response = net
        .fetch(&Request::aur_info(query, aur), cancel)
        .map_err(|error| HandRefusal::Net {
            name: name.clone(),
            error,
        })?;
    match response.outcome {
        Outcome::Fresh(body) => read_info(body.as_bytes()).map_err(refused),
        // The request is never conditional: an answer with no body is none.
        Outcome::NotModified => Err(refused(InfoError::Json)),
    }
}

/// The check of the moment of a row installed outside the store: `fetch`
/// gives the AUR's `info` answer on its name, and [`HandCheck::fresh`] holds
/// the answer to the check. A failed fetch or a refusal is the prepare's
/// failure ([`PrepareFailure::Hand`]).
#[cfg_attr(not(feature = "net"), allow(dead_code))] // run by a `net` build's prepare
fn check_hand(
    hand: &HandCheck,
    fetch: impl FnOnce() -> Result<Vec<AurPackage>, HandRefusal>,
) -> Result<(), PrepareFailure> {
    let answer = fetch().map_err(PrepareFailure::Hand)?;
    hand.fresh(&answer).map_err(PrepareFailure::Hand)
}

/// Prepares a review. Blocking: [`spawn`] runs it on a thread.
pub trait Preparer: Send + Sync {
    fn prepare(&self, inputs: PrepareInputs) -> Result<PreparedRef, PrepareFailure>;
}

/// The real one: the AUR through the network, pacman's sync databases
/// through a private copy, the user's cache.
pub struct RealPreparer;

impl Preparer for RealPreparer {
    #[cfg(feature = "net")]
    fn prepare(&self, inputs: PrepareInputs) -> Result<PreparedRef, PrepareFailure> {
        use crate::aur::recipe::SyncRepos;
        use crate::sources::updates::{Network, SystemNetwork};
        let aur = inputs.aur.ok_or(PrepareFailure::AurOff)?;
        let community = inputs.community.ok_or(PrepareFailure::NoIndex)?;
        let pacman = inputs.pacman.ok_or(PrepareFailure::NoPacman)?;
        let repos = pacman
            .read_db_copy(SyncRepos::read)
            .map_err(PrepareFailure::DbCopy)?
            .map_err(PrepareFailure::DbRead)?;
        let network = SystemNetwork;
        let net = network.net(network.read());
        // A row installed outside the store: what the AUR says now, before
        // any recipe is fetched.
        if let Some(hand) = &inputs.hand {
            check_hand(hand, || fetch_info(&net, &aur, &hand.name, &inputs.cancel))?;
        }
        let prepared = crate::aur::recipe::prepare_review(
            &net,
            &aur,
            community.as_ref(),
            &repos,
            &crate::cache_dir::CacheDir::real(),
            &inputs.base,
            &inputs.cancel,
        )?;
        if inputs.hand.is_some() {
            HandCheck::sync_repos(prepared.declared(), |name| repos.lists(name))
                .map_err(PrepareFailure::Hand)?;
        }
        Ok(PreparedRef(Arc::new(prepared)))
    }

    #[cfg(not(feature = "net"))]
    fn prepare(&self, _inputs: PrepareInputs) -> Result<PreparedRef, PrepareFailure> {
        Err(PrepareFailure::NoNetwork)
    }
}

/// What a prepare answers.
pub type PrepareResult = Result<PreparedRef, Arc<PrepareFailure>>;

/// Prepares on a thread of its own. The answer comes on the channel; a
/// thread that ends without one (a panic) closes it.
pub fn spawn(
    preparer: Arc<dyn Preparer>,
    inputs: PrepareInputs,
) -> Result<oneshot::Receiver<PrepareResult>, StoreError> {
    let (sender, reply) = oneshot::channel();
    std::thread::Builder::new()
        .name("hyprnux-store-aur-review".into())
        .spawn(move || {
            // A closed receiver: the flow went away, nobody wants it.
            let _ = sender.send(preparer.prepare(inputs).map_err(Arc::new));
        })
        .map_err(StoreError::Thread)?;
    Ok(reply)
}

#[cfg(test)]
mod tests;
