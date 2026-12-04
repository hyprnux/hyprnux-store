//! The icon service: `(icon name, cached icons, pixel size)` in, a bitmap
//! or `Missing` out, drawn by a few worker threads and never on the
//! caller's.
//!
//! **The theme, then the catalog.** One request carries an app's icon name
//! and its catalog's cached icons ([`CachedIcons`]); the theme lookup comes
//! first, and only when the theme has no file of that name is the cached
//! icon read ([`CatalogIcons`]); neither, or a cached icon refused, is
//! `Missing` (the letter tile). A late miss of either stays a late miss,
//! never a step down that order.
//!
//! **Pull, never wait.** [`IconService::request_icon`] takes one short lock,
//! answers from the cache when it can and otherwise queues the key and says
//! "not yet" (`None`). A view calls it for every icon it draws, every frame;
//! when a worker finishes, the service tells whoever registered with
//! [`IconService::on_change`] (the iced adapter wakes a subscription), the
//! view runs again and the answer is in the cache. Nothing in a request
//! reads a file or draws.
//!
//! **One request per key.** A key that is queued or being drawn is not
//! queued again (`pending`). Asking again while it waits makes it the
//! newest: priority is when someone last asked.
//!
//! **Bounded queue, newest first.** Workers take the newest queued key, and
//! when [`MAX_QUEUE`] keys wait the oldest is dropped. Scrolling is why:
//! what was asked long ago is, by then, off screen, and the cards on screen
//! now are the ones asked a frame ago. A dropped key that is still on
//! screen is asked for again by the next frame, which the completions
//! keep coming.
//!
//! **Bounded drawing.** Every icon goes through
//! `hyprnux_icons::render_bounded` (250 ms, a process-wide pool, the file
//! limits of the lookup); an icon neither the theme nor the catalog has,
//! or whose bitmap is not the exact one asked for, is `Missing`. A test
//! build may draw with another function ([`Config`]), a real one never can.
//!
//! **A late miss gets another try.** `render_bounded` answers `Late` when
//! the draw was only too slow or the pool was busy, which is no verdict on
//! the icon. A drawing turned down (`Failed`: a PNG or SVG with no bitmap,
//! or a catalog icon `Refused`) is final: `Missing` at once, never drawn
//! again; only a drawing not done in time is retried. The theme found a
//! file but the draw was not done in time: that is a *late miss*, kept in
//! the cache with [`LATE_RETRIES`] tries left, and `request` answers
//! `None` for it (the loading tile). When every worker is idle and
//! nothing waits (so a scroll never has one queued), `request` queues it
//! again; each try that fails spends one, and the last is `Missing`. A late
//! miss wakes nobody: a busy pool answers at once and nothing says when it
//! frees, so waking the view for it would spend the tries in a moment. The
//! retry comes with the next view pass for any other reason (an icon
//! arriving, a scroll, a pointer move): no timer, and a static screen keeps
//! the loading tile, never a wrong letter.
//!
//! **Generations.** A change (the folders were touched, the theme was
//! replaced) clears the cache and bumps the generation. A draw that started
//! before it is discarded when it ends, and a worker's resolver, which reads
//! the theme chain once, is rebuilt for the new generation (and the
//! catalog's trust root opened and checked again); it is also
//! rebuilt every [`RESOLVER_JOBS`] jobs, so the file bytes it keeps (up to
//! 1 MiB a PNG) stay a small, fixed number of files.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use hyprnux_icons::{Bitmap, Drawn, IconResolver, IconSource, ResolvedIcon};

use super::cache::{Key, Lru};
use super::catalog::{CatalogIcons, Refusal};
use super::watch::{self, Host, MakeWatch};
use crate::catalog::appstream::CachedIcons;

/// The most answers kept. 500 cards at two sizes is 1000 keys; the rest is
/// room for the sizes of a few pages and for `Missing` answers.
pub const MAX_ENTRIES: usize = 1024;
/// The most bytes of bitmaps (and names) kept: 32 MiB. 500 cards at two
/// sizes (a 96 px and a 64 px bitmap each, 36 KiB and 16 KiB) are 25 MiB;
/// the rest is room for a few larger ones (a 256 px header is 256 KiB).
pub const MAX_BYTES: usize = 32 << 20;
/// The most keys waiting: about four screens of cards.
pub const MAX_QUEUE: usize = 256;
/// Draw threads. Each draw also has its own bounded thread, so this is the
/// parallelism: two keep an icon page quick without taking the machine.
pub const WORKERS: usize = 2;
/// The largest bitmap side asked for: one is `MAX_SIZE * MAX_SIZE * 4` =
/// 1 MiB, far under [`MAX_BYTES`]. A larger ask is `Missing` at once.
pub const MAX_SIZE: u32 = 512;
/// The most distinct sizes asked for; each size's folders are watched.
pub const MAX_SIZES: usize = 8;
/// The longest `Icon=` value taken (a path's `PATH_MAX`): a longer one is
/// `Missing` at once.
pub const MAX_NAME_BYTES: usize = 4096;
/// Jobs one resolver serves before a fresh one replaces it.
pub const RESOLVER_JOBS: usize = 32;
/// The tries a late miss gets after the first, while it stays cached (an
/// eviction or a new generation starts it over; each try still waits for
/// an idle service and a view pass something else caused).
pub const LATE_RETRIES: u8 = 2;

/// What a request is answered with once it is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer<T> {
    /// The icon, drawn `size` pixels a side and converted once.
    Ready(T),
    /// No icon of that name is found, or none can be drawn.
    Missing,
}

/// What the cache keeps for a key.
enum Cached<T> {
    /// Known for good.
    Answer(Answer<T>),
    /// A late miss: the theme or the catalog has a file and no bitmap came
    /// in time (too slow, a busy pool). This many tries are left.
    Late { retries_left: u8 },
}

/// What a worker made of a job.
enum Outcome<T> {
    /// Known for good, with its weight in the cache.
    Final(Answer<T>, usize),
    /// A file was found and its drawing was not done in time: see
    /// [`Cached::Late`].
    Late,
}

/// The bounds, so a test can make them small.
#[derive(Debug, Clone, Copy)]
struct Limits {
    entries: usize,
    bytes: usize,
    queue: usize,
}

/// How a service is built; [`Config::default`] is what the app uses, with
/// its catalog icons.
struct Config {
    limits: Limits,
    workers: usize,
    make_watch: MakeWatch,
    catalog: CatalogIcons,
    /// A test's drawing. Not in a real build: see [`Shared::renderer`].
    #[cfg(test)]
    render: Render,
}

/// How one icon is drawn.
type Render = fn(&ResolvedIcon, u32) -> Drawn;

impl Default for Config {
    fn default() -> Self {
        Self {
            limits: Limits {
                entries: MAX_ENTRIES,
                bytes: MAX_BYTES,
                queue: MAX_QUEUE,
            },
            workers: WORKERS,
            make_watch: watch::real_watch,
            catalog: CatalogIcons::none(),
            #[cfg(test)]
            render: hyprnux_icons::render_bounded,
        }
    }
}

/// Where a key that is not cached stands.
enum Pending {
    /// Waiting, under this ticket.
    Queued(u64),
    /// A worker has it.
    Rendering,
}

struct State<T> {
    source: Arc<IconSource>,
    /// Bumped by every change; a draw that started under another is
    /// discarded.
    generation: u64,
    cache: Lru<Cached<T>>,
    pending: HashMap<Key, Pending>,
    /// Waiting keys by ticket: the first is the oldest.
    queue: BTreeMap<u64, Key>,
    next_ticket: u64,
    /// The sizes asked for so far, whose folders are watched.
    sizes: BTreeSet<u32>,
    /// Queued keys dropped for a newer one.
    dropped: u64,
    /// Late misses queued again.
    retried: u64,
    stop: bool,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

struct Shared<T> {
    state: Mutex<State<T>>,
    /// Workers wait here for a queued key.
    work: Condvar,
    limits: Limits,
    convert: fn(Bitmap) -> T,
    /// The catalog's cached icons, read when the theme has no file.
    catalog: CatalogIcons,
    /// Whether every folder icons are read from is followed: true until
    /// the watch thread says it cannot.
    following: AtomicBool,
    notify: Mutex<Option<Notify>>,
    /// Our end of the watch thread's control socket (non-blocking): a byte
    /// asks it to look at the folders again. `None`: no socket, no thread.
    control: Option<UnixStream>,
    #[cfg(test)]
    render: Render,
    /// How many watches were armed (a test waits on it).
    #[cfg(test)]
    armed: std::sync::atomic::AtomicU64,
}

/// A queued key taken by a worker.
struct Job {
    key: Key,
    generation: u64,
    source: Arc<IconSource>,
}

/// A worker's resolver and what it was built for.
struct Resolver {
    generation: u64,
    jobs: usize,
    inner: IconResolver,
}

/// A snapshot of the service, for tests and for Advanced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), expect(dead_code))] // read by the tests and by Advanced, later
pub struct Stats {
    pub cached: usize,
    pub bytes: usize,
    pub queued: usize,
    /// Keys queued or being drawn.
    pub pending: usize,
    /// Queued keys dropped for a newer one, in all.
    pub dropped: u64,
    /// Late misses queued again, in all.
    pub retried: u64,
    pub generation: u64,
}

/// The service. `T` is what a drawn bitmap is turned into, once, on the
/// worker that drew it: the iced adapter makes an `image::Handle`, a test
/// keeps the `Bitmap`.
pub struct IconService<T: Clone + Send + 'static> {
    shared: Arc<Shared<T>>,
    #[cfg_attr(not(test), expect(dead_code))] // joined by the tests only
    threads: Vec<JoinHandle<()>>,
}

impl<T: Clone + Send + 'static> IconService<T> {
    /// Starts the workers and the folder watch for `source`, with `catalog`
    /// for the apps the theme has no file for.
    pub fn spawn(source: IconSource, catalog: CatalogIcons, convert: fn(Bitmap) -> T) -> Self {
        Self::spawn_with(
            source,
            convert,
            Config {
                catalog,
                ..Config::default()
            },
        )
    }

    fn spawn_with(source: IconSource, convert: fn(Bitmap) -> T, config: Config) -> Self {
        #[cfg(test)]
        assert_sandboxed(&source);
        let sockets = UnixStream::pair().and_then(|(ours, theirs)| {
            ours.set_nonblocking(true)?;
            theirs.set_nonblocking(true)?;
            Ok((ours, theirs))
        });
        let (control, theirs) = match sockets {
            Ok((ours, theirs)) => (Some(ours), Some(theirs)),
            Err(_) => (None, None),
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                source: Arc::new(source),
                generation: 0,
                cache: Lru::new(config.limits.entries, config.limits.bytes),
                pending: HashMap::new(),
                queue: BTreeMap::new(),
                next_ticket: 0,
                sizes: BTreeSet::new(),
                dropped: 0,
                retried: 0,
                stop: false,
            }),
            work: Condvar::new(),
            limits: config.limits,
            convert,
            catalog: config.catalog,
            following: AtomicBool::new(true),
            notify: Mutex::new(None),
            control,
            #[cfg(test)]
            render: config.render,
            #[cfg(test)]
            armed: std::sync::atomic::AtomicU64::new(0),
        });
        let mut threads = Vec::new();
        for number in 0..config.workers {
            let worker = Arc::clone(&shared);
            let spawned = thread::Builder::new()
                .name(format!("hyprnux-store-icons-{number}"))
                .spawn(move || worker.work());
            threads.extend(spawned);
        }
        match theirs.map(|theirs| watch::spawn(shared.clone(), config.make_watch, theirs)) {
            Some(Ok(thread)) => threads.push(thread),
            _ => {
                eprintln!("hyprnux-store: can't follow the icon folders; icons stay as they are");
                shared.following.store(false, Ordering::SeqCst);
            }
        }
        Self { shared, threads }
    }

    /// The answer for an app's icon drawn `size` pixels a side: the theme's
    /// icon `name`, else its catalog's `cached` icon (see the module docs).
    /// `None` while it is not known yet (queued, being drawn, or a late
    /// miss waiting for another try): ask again when
    /// [`on_change`](Self::on_change) fires. Never reads a file, never
    /// draws, never waits for either.
    pub fn request_icon(
        &self,
        name: Option<&str>,
        cached: Option<&Arc<CachedIcons>>,
        size: u32,
    ) -> Option<Answer<T>> {
        self.shared.request(name, cached, size)
    }

    /// The theme's icon `name` alone ([`request_icon`](Self::request_icon)
    /// with no cached icon).
    #[cfg(test)]
    pub fn request(&self, name: &str, size: u32) -> Option<Answer<T>> {
        self.request_icon(Some(name), None, size)
    }

    /// The catalog icons refused so far, by reason.
    #[cfg_attr(not(test), expect(dead_code))] // read by the tests and by Advanced, later
    pub fn catalog_refusals(&self) -> Vec<(Refusal, u64)> {
        self.shared.catalog.refusals()
    }

    /// Calls `notify` (from a worker or the watch thread, so it must be
    /// quick and not block) whenever an answer lands or a change cleared
    /// the cache. Replaces the previous one.
    pub fn on_change(&self, notify: impl Fn() + Send + Sync + 'static) {
        *self.shared.notify() = Some(Arc::new(notify));
    }

    /// Reads icons from `source` from now on: clears the cache. Nothing
    /// happens when it is the source already.
    pub fn set_source(&self, source: IconSource) {
        #[cfg(test)]
        assert_sandboxed(&source);
        {
            let mut state = self.shared.lock();
            if *state.source == source {
                return;
            }
            state.source = Arc::new(source);
            state.cache.clear();
            state.generation += 1;
        }
        self.shared.look_again();
        self.shared.call_notify();
    }

    /// Counts every change that cleared the cache.
    #[cfg_attr(not(test), expect(dead_code))] // read by the tests and by Advanced, later
    pub fn generation(&self) -> u64 {
        self.shared.lock().generation
    }

    /// Whether the folders icons are read from are followed. `false` after
    /// a watch could not be built (or died): what is cached stays, and no
    /// installed icon is noticed until the store restarts.
    #[cfg_attr(not(test), expect(dead_code))] // read by the tests and by Advanced, later
    pub fn is_following(&self) -> bool {
        self.shared.following.load(Ordering::SeqCst)
    }

    /// How many folder watches were armed (a test waits for them).
    #[cfg(test)]
    pub fn watches_armed(&self) -> u64 {
        self.shared.armed.load(Ordering::SeqCst)
    }

    #[cfg_attr(not(test), expect(dead_code))] // read by the tests and by Advanced, later
    pub fn stats(&self) -> Stats {
        let state = self.shared.lock();
        Stats {
            cached: state.cache.len(),
            bytes: state.cache.bytes(),
            queued: state.queue.len(),
            pending: state.pending.len(),
            dropped: state.dropped,
            retried: state.retried,
            generation: state.generation,
        }
    }

    /// Asks the threads to end and waits for them (a draw in progress
    /// finishes first).
    #[cfg(test)]
    fn stop_and_join(mut self) {
        self.shared.stop();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl<T: Clone + Send + 'static> Drop for IconService<T> {
    /// Asks the threads to end, without waiting for them.
    fn drop(&mut self) {
        self.shared.stop();
    }
}

impl<T: Clone + Send + 'static> Shared<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn notify(&self) -> MutexGuard<'_, Option<Notify>> {
        self.notify.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Calls the registered notifier, outside every lock of ours.
    fn call_notify(&self) {
        let notify = self.notify().clone();
        if let Some(notify) = notify {
            notify();
        }
    }

    /// Asks the watch thread to look at the folders again. A byte already
    /// waiting (a full socket) says it as well.
    fn look_again(&self) {
        if let Some(mut control) = self.control.as_ref() {
            let _ = control.write(&[1]);
        }
    }

    fn stop(&self) {
        self.lock().stop = true;
        self.work.notify_all();
        if let Some(control) = &self.control {
            let _ = control.shutdown(std::net::Shutdown::Both);
        }
    }

    /// How a draw is made: in a real build always
    /// [`hyprnux_icons::render_bounded`], with no field, parameter or
    /// branch behind it.
    #[cfg(not(test))]
    fn renderer(&self) -> Render {
        hyprnux_icons::render_bounded
    }

    /// In a test build: [`hyprnux_icons::render_bounded`] unless the test's
    /// [`Config`] set another.
    #[cfg(test)]
    fn renderer(&self) -> Render {
        self.render
    }

    fn request(
        &self,
        name: Option<&str>,
        cached: Option<&Arc<CachedIcons>>,
        size: u32,
    ) -> Option<Answer<T>> {
        let bad_name = name.is_some_and(|name| {
            name.is_empty() || name.len() > MAX_NAME_BYTES || name.contains('\0')
        });
        if bad_name || (name.is_none() && cached.is_none()) || !(1..=MAX_SIZE).contains(&size) {
            return Some(Answer::Missing);
        }
        let key = Key::with_cached(name.unwrap_or_default(), cached.cloned(), size);
        let mut look_again = false;
        {
            let mut state = self.lock();
            let late = match state.cache.get(&key) {
                Some(Cached::Answer(answer)) => return Some(answer.clone()),
                Some(Cached::Late { .. }) => true,
                None => false,
            };
            match state.pending.get(&key) {
                Some(Pending::Rendering) => return None,
                Some(&Pending::Queued(ticket)) => {
                    // Asked again: the newest.
                    state.queue.remove(&ticket);
                    let ticket = state.take_ticket();
                    state.queue.insert(ticket, key.clone());
                    state.pending.insert(key, Pending::Queued(ticket));
                    return None;
                }
                None => {}
            }
            // A late miss is tried again only when nothing else is queued
            // or drawing, so a scroll never queues one.
            if late && !state.pending.is_empty() {
                return None;
            }
            if !state.sizes.contains(&size) {
                if state.sizes.len() >= MAX_SIZES {
                    return Some(Answer::Missing);
                }
                state.sizes.insert(size);
                look_again = true;
            }
            if state.queue.len() >= self.limits.queue {
                if let Some((_, oldest)) = state.queue.pop_first() {
                    state.pending.remove(&oldest);
                    state.dropped += 1;
                }
            }
            if late {
                state.retried += 1;
            }
            let ticket = state.take_ticket();
            state.queue.insert(ticket, key.clone());
            state.pending.insert(key, Pending::Queued(ticket));
        }
        self.work.notify_one();
        if look_again {
            self.look_again();
        }
        None
    }

    /// The newest queued key, marked as being drawn; `None` once stopped.
    fn next_job(&self) -> Option<Job> {
        let mut state = self.lock();
        loop {
            if state.stop {
                return None;
            }
            if let Some((_, key)) = state.queue.pop_last() {
                state.pending.insert(key.clone(), Pending::Rendering);
                return Some(Job {
                    key,
                    generation: state.generation,
                    source: Arc::clone(&state.source),
                });
            }
            state = self
                .work
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// One worker: take a key, find and draw its icon, cache the outcome.
    fn work(&self) {
        let mut resolver: Option<Resolver> = None;
        while let Some(job) = self.next_job() {
            // A panic in the lookup or the drawing is `Missing`, and the
            // resolver that saw it is dropped: the key must not stay
            // "being drawn" and the worker must not die.
            let outcome = catch_unwind(AssertUnwindSafe(|| self.answer(&job, &mut resolver)))
                .unwrap_or_else(|_| {
                    resolver = None;
                    Outcome::Final(Answer::Missing, job.key.weight())
                });
            self.finish(job, outcome);
        }
    }

    /// What `job` comes to: an answer and its weight in the cache, or a
    /// late miss.
    fn answer(&self, job: &Job, resolver: &mut Option<Resolver>) -> Outcome<T> {
        if resolver
            .as_ref()
            .is_some_and(|r| r.generation != job.generation || r.jobs >= RESOLVER_JOBS)
        {
            *resolver = None;
        }
        let resolver = resolver.get_or_insert_with(|| Resolver {
            generation: job.generation,
            jobs: 0,
            inner: job.source.resolver(),
        });
        resolver.jobs += 1;
        let size = job.key.size;
        let key_bytes = job.key.weight();
        // The theme first, then the catalog. Neither having a file is
        // final; a file the draw gives no bitmap for may only have been too
        // slow, unless the drawing turned it down.
        let themed = (!job.key.name.is_empty())
            .then(|| resolver.inner.resolve(&job.key.name, size))
            .flatten();
        let file = themed.or_else(|| {
            let cached = job.key.cached.as_deref()?;
            self.catalog.resolve(cached, size, job.generation)
        });
        let Some(file) = file else {
            return Outcome::Final(Answer::Missing, key_bytes);
        };
        let bitmap = match (self.renderer())(&file, size) {
            Drawn::Bitmap(bitmap) => bitmap,
            Drawn::Refused(refusal) => {
                self.catalog.drawing_refused(refusal);
                return Outcome::Final(Answer::Missing, key_bytes);
            }
            Drawn::Failed => return Outcome::Final(Answer::Missing, key_bytes),
            Drawn::Late => return Outcome::Late,
            // A kind of answer this store does not know yet: no verdict,
            // retried within the bound.
            _ => return Outcome::Late,
        };
        // The crate promises this exactly; a bitmap of any other shape
        // would be the renderer's problem, so it is checked here and is no
        // late miss.
        if bitmap.width == size
            && bitmap.height == size
            && bitmap.rgba.len() == size as usize * size as usize * 4
            && bitmap.rgba.len() + key_bytes <= self.limits.bytes
        {
            let weight = bitmap.rgba.len() + key_bytes;
            Outcome::Final(Answer::Ready((self.convert)(bitmap)), weight)
        } else {
            Outcome::Final(Answer::Missing, key_bytes)
        }
    }

    /// Caches the outcome unless a change came while it was drawn, then
    /// says so, unless it is a late miss that stays one: its retry must not
    /// be woken by itself (a busy pool answers at once, so the tries would
    /// be gone in a moment); the next view pass for another reason asks
    /// again.
    fn finish(&self, job: Job, outcome: Outcome<T>) {
        let wake = {
            let mut state = self.lock();
            state.pending.remove(&job.key);
            if state.generation == job.generation {
                state.record(job.key, outcome)
            } else {
                true
            }
        };
        if wake {
            self.call_notify();
        }
    }
}

impl<T> State<T> {
    /// Returns whether the key is now answered for good (so `finish` wakes
    /// the view), after caching what a drawing came to. A late miss with no
    /// entry is the first failure; with one, a try that failed again: one is
    /// spent, and the last is `Missing`.
    fn record(&mut self, key: Key, outcome: Outcome<T>) -> bool {
        let key_bytes = key.weight();
        let (cached, weight) = match outcome {
            Outcome::Final(answer, weight) => (Cached::Answer(answer), weight),
            Outcome::Late => match self.cache.peek(&key) {
                None => (
                    Cached::Late {
                        retries_left: LATE_RETRIES,
                    },
                    key_bytes,
                ),
                Some(&Cached::Late { retries_left }) if retries_left > 1 => (
                    Cached::Late {
                        retries_left: retries_left - 1,
                    },
                    key_bytes,
                ),
                Some(&Cached::Late { .. }) => (Cached::Answer(Answer::Missing), key_bytes),
                // `request` answers a cached answer without queueing it, so
                // no drawing comes back for one.
                Some(Cached::Answer(_)) => {
                    debug_assert!(false, "a drawing came back for an answered key");
                    (Cached::Answer(Answer::Missing), key_bytes)
                }
            },
        };
        let settled = matches!(cached, Cached::Answer(_));
        self.cache.insert(key, cached, weight);
        settled
    }

    fn take_ticket(&mut self) -> u64 {
        let ticket = self.next_ticket;
        self.next_ticket += 1;
        ticket
    }
}

impl<T: Clone + Send + 'static> Host for Shared<T> {
    fn folders(&self) -> Vec<PathBuf> {
        let (source, sizes) = {
            let state = self.lock();
            (
                Arc::clone(&state.source),
                state.sizes.iter().copied().collect::<Vec<_>>(),
            )
        };
        source.resolver().folders(&sizes)
    }

    fn invalidate(&self) {
        {
            let mut state = self.lock();
            state.cache.clear();
            state.generation += 1;
        }
        self.call_notify();
    }

    fn set_following(&self, following: bool) {
        if self.following.swap(following, Ordering::SeqCst) != following {
            self.call_notify();
        }
    }

    #[cfg(test)]
    fn armed(&self) {
        self.armed.fetch_add(1, Ordering::SeqCst);
        self.call_notify();
    }
}

/// A test never reads the real icon folders: every folder of `source` lies
/// under the tests' scratch root.
#[cfg(test)]
fn assert_sandboxed(source: &IconSource) {
    let root = crate::test_support::scratch_root();
    for folder in source.bases.iter().chain(&source.pixmaps) {
        assert!(
            folder.starts_with(&root),
            "a test asked for the real icon folder {}; tests read a sandbox under {}",
            folder.display(),
            root.display()
        );
    }
}

#[cfg(test)]
mod tests;
