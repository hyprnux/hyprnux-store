//! The window's side of an app page's screenshots: which
//! pictures are asked for, when, and what becomes of the answers. The
//! fetch, the cache and the decode are `media`'s, on a thread per picture.
//!
//! - **Only the page shown**: the addresses are the catalog's screenshot
//!   list of the app whose page is shown, in its order, taken when the page
//!   opens; nothing else is ever asked for.
//! - **Only after consent**: no [`ImageConsent`](crate::net::consent::ImageConsent),
//!   no load. While `images.remote` is `ask`, the page offers « Afficher les
//!   images » ([`ShotsMsg::Allow`]): the recorded yes of the existing
//!   consent (`ImageAnswer::Yes`), kept for this session only, since the
//!   store's `state.json` is not written yet (architecture « Media »).
//!   Settings' `on` or `off` wins.
//! - **Bounded**: [`IN_FLIGHT_MAX`] loads at a time, and no more pictures
//!   shown or on their way than the strip draws ([`STRIP_MAX`]); one that
//!   fails leaves its place to the next address.
//! - **Another page**: the loads under way are cancelled, their answers,
//!   numbered with the page, are dropped, and the pictures held go.
//!
//! Without the `net` feature nothing is asked and nothing offered.

use iced::widget::image::Handle;

/// The most screenshots loading at once.
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub const IN_FLIGHT_MAX: usize = 2;

/// The screenshots of the page shown.
#[derive(Debug, Clone)]
pub enum ShotsMsg {
    /// « Afficher les images »: yes to the image consent, for this session.
    Allow,
    /// A load ended, for the page numbered so: the picture at that catalog
    /// address, or none (never without the `net` feature).
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    Loaded(u64, String, Option<Handle>),
}

#[cfg(feature = "net")]
pub use loader::ShotLoader;

#[cfg(feature = "net")]
mod loader {
    use std::collections::VecDeque;
    use std::sync::Arc;

    use hyprnux_ui::components::RemoteImageState;
    use iced::Task;

    use super::{ShotsMsg, IN_FLIGHT_MAX};
    use crate::app::{Message, SourcesState, StoreApp};
    use crate::backend::types::CancelToken;
    use crate::cache_dir::CacheDir;
    use crate::catalog::snapshot::ItemId;
    use crate::config::RemoteImages;
    use crate::media::Job;
    use crate::net::consent::ImageAnswer;
    use crate::ui::history::Route;
    use crate::ui::shots::STRIP_MAX;
    use crate::url::ThirdPartyMediaUrl;

    /// What the window asked for, for which page.
    pub struct ShotLoader {
        /// The app whose page the pictures are for, and whether its
        /// addresses were taken (the catalog may come after the page).
        page: Option<(ItemId, bool)>,
        /// The page's number: an answer for another one is dropped.
        number: u64,
        /// The page's addresses not asked for yet, in the catalog's order:
        /// the catalog's text (what the strip looks pictures up by) and the
        /// address it parses to.
        waiting: VecDeque<(String, ThirdPartyMediaUrl)>,
        /// Whether the page has any address to show.
        offers: bool,
        in_flight: usize,
        /// Cancelled when the page is left.
        cancel: CancelToken,
        /// « Afficher les images » was pressed in this session.
        allowed: bool,
        /// Where the fetched pictures are kept.
        cache: CacheDir,
        /// The tests' loads: held here, run by the test, never a thread.
        #[cfg(test)]
        pub(crate) held: Vec<(u64, String, Job)>,
    }

    impl ShotLoader {
        pub fn new(cache: CacheDir) -> Self {
            Self {
                page: None,
                number: 0,
                waiting: VecDeque::new(),
                offers: false,
                in_flight: 0,
                cancel: CancelToken::new(),
                allowed: false,
                cache,
                #[cfg(test)]
                held: Vec::new(),
            }
        }

        /// The answer recorded for the image consent: yes once pressed.
        pub fn answer(&self) -> Option<ImageAnswer> {
            self.allowed.then_some(ImageAnswer::Yes)
        }

        /// Leaves the page: its loads are cancelled and numbered out.
        fn leave(&mut self) {
            self.cancel.cancel();
            self.cancel = CancelToken::new();
            self.number += 1;
            self.page = None;
            self.waiting.clear();
            self.offers = false;
            self.in_flight = 0;
        }
    }

    /// One load on a thread of its own; its answer comes back as
    /// [`ShotsMsg::Loaded`]. A thread that cannot start answers none.
    #[cfg(not(test))]
    fn start(_loader: &mut ShotLoader, number: u64, key: String, job: Job) -> Task<Message> {
        let (send, receive) = futures_channel::oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("hyprnux-store-shot".to_string())
            .spawn(move || {
                let _ = send.send(job.run());
            });
        if spawned.is_err() {
            eprintln!("hyprnux-store: a screenshot thread cannot start");
        }
        Task::perform(receive, move |picture| {
            let handle = picture.ok().flatten().map(|picture| {
                super::Handle::from_rgba(picture.width, picture.height, picture.rgba)
            });
            Message::Shots(ShotsMsg::Loaded(number, key, handle))
        })
    }

    /// In a test, the load is held for the test to run.
    #[cfg(test)]
    fn start(loader: &mut ShotLoader, number: u64, key: String, job: Job) -> Task<Message> {
        loader.held.push((number, key, job));
        Task::none()
    }

    impl StoreApp {
        pub(in crate::app) fn shots(&mut self, message: ShotsMsg) -> Task<Message> {
            match message {
                ShotsMsg::Allow => {
                    self.shots.allowed = true;
                    if let SourcesState::Detected(update) = &self.sources {
                        self.consent.update(&update.config, self.shots.answer());
                    }
                }
                ShotsMsg::Loaded(number, key, handle) => {
                    // Another page's: dropped, its place long given.
                    if number != self.shots.number
                        || self.shot_images.get(&key) != Some(&RemoteImageState::Loading)
                    {
                        return Task::none();
                    }
                    self.shots.in_flight = self.shots.in_flight.saturating_sub(1);
                    match handle {
                        Some(handle) => self.shot_images.set(key, RemoteImageState::Loaded(handle)),
                        None => {
                            self.shot_images.set(key, RemoteImageState::Failed);
                            #[cfg(debug_assertions)]
                            eprintln!("hyprnux-store: a screenshot was not shown");
                        }
                    }
                }
            }
            Task::none()
        }

        /// After every update: follows the page shown, says whether it
        /// offers « Afficher les images », and asks for the next pictures
        /// while the consent holds.
        pub(in crate::app) fn shots_sync(&mut self) -> Task<Message> {
            let shown = match self.browsing.route() {
                Route::App(id) => Some(id),
                _ => None,
            };
            let same = match (&self.shots.page, shown) {
                (Some((page, _)), Some(id)) => page == id,
                (None, None) => true,
                _ => false,
            };
            if !same {
                let shown = shown.cloned();
                self.shots.leave();
                self.shot_images.clear();
                self.shots.page = shown.map(|id| (id, false));
            }
            self.shots_take_addresses();
            let remote = match &self.sources {
                SourcesState::Detected(update) => Some(update.config.config.images.remote),
                SourcesState::Detecting | SourcesState::CannotStart(_) => None,
            };
            self.shot_images.set_asks(
                self.shots.offers && remote == Some(RemoteImages::Ask) && !self.shots.allowed,
            );
            let Some(consent) = self.consent.image_consent() else {
                return Task::none();
            };
            let mut tasks = Vec::new();
            while self.shots.in_flight < IN_FLIGHT_MAX && self.shot_images.shown() < STRIP_MAX {
                let Some((key, url)) = self.shots.waiting.pop_front() else {
                    break;
                };
                self.shot_images.set(key.clone(), RemoteImageState::Loading);
                self.shots.in_flight += 1;
                let job = Job {
                    url,
                    consent: consent.clone(),
                    network: Arc::clone(&self.network),
                    cache: self.shots.cache.clone(),
                    cancel: self.shots.cancel.clone(),
                };
                let number = self.shots.number;
                tasks.push(start(&mut self.shots, number, key, job));
            }
            Task::batch(tasks)
        }

        /// The page's addresses, once its app is in the catalog: the
        /// screenshot list, each a public https address on 443 or left out,
        /// and each once (a second load of one address would hold a place).
        fn shots_take_addresses(&mut self) {
            let Some((id, false)) = &self.shots.page else {
                return;
            };
            let Some(item) = self
                .catalog
                .view()
                .ready()
                .and_then(|snapshot| snapshot.item(id))
            else {
                return;
            };
            let mut seen = std::collections::HashSet::<&str>::new();
            self.shots.waiting = item
                .screenshots
                .iter()
                .filter(|shot| seen.insert(shot.url.as_str()))
                .filter_map(|shot| {
                    let url = ThirdPartyMediaUrl::parse(&shot.url).ok()?;
                    Some((shot.url.clone(), url))
                })
                .collect();
            self.shots.offers = !self.shots.waiting.is_empty();
            if let Some((_, taken)) = &mut self.shots.page {
                *taken = true;
            }
        }
    }
}

/// Without the network nothing is asked: the press does nothing (the
/// page never offers it).
#[cfg(not(feature = "net"))]
mod off {
    use iced::Task;

    use super::ShotsMsg;
    use crate::app::{Message, StoreApp};

    impl StoreApp {
        pub(in crate::app) fn shots(&mut self, _message: ShotsMsg) -> Task<Message> {
            Task::none()
        }

        pub(in crate::app) fn shots_sync(&mut self) -> Task<Message> {
            Task::none()
        }
    }
}
