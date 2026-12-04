//! The icon service's tests (a child of `service`, which they reach into). Icons come from a theme built in each test's
//! own scratch folder (the fixture themes of hyprnux-icons copied there,
//! or generated): `spawn_with` refuses a folder outside it, so no test
//! reads the real `/usr/share/icons`. A test waits on the service's own
//! change notifications and a failure guard, never on a sleep.
//!
//! Most tests draw with `hyprnux_icons::render` (the dev-dependency's
//! unbounded one, for known fixtures: no clock decides the outcome). The
//! hostile-icon tests draw with the real, bounded path.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use hyprnux_icons::{Bitmap, Drawn, IconSource, ResolvedIcon};

use super::{
    Answer, Config, IconService, Limits, Render, LATE_RETRIES, MAX_BYTES, MAX_ENTRIES,
    MAX_NAME_BYTES, MAX_QUEUE, MAX_SIZE, MAX_SIZES,
};
use crate::backend::SystemRoot;
use crate::catalog::appstream::{CachedIcon, CachedIcons, IconName, IconTree, OriginName};
use crate::icons::catalog::{CatalogIcons, Refusal};
use crate::test_support::Scratch;

type Service = IconService<Arc<Bitmap>>;

/// How long a wait gives up after: a failure guard only, a passing test
/// never waits on it.
const GUARD: Duration = Duration::from_secs(30);

// ---- sandbox ----------------------------------------------------------

fn fixtures() -> PathBuf {
    PathBuf::from(hyprnux_icons::test_data::FIXTURES)
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// hyprnux-icons' fixture themes (`icons/`) and loose folder (`pixmaps/`),
/// copied into `root`.
fn copy_fixture_themes(root: &Path) {
    copy_tree(&fixtures().join("icons"), &root.join("icons"));
    copy_tree(&fixtures().join("pixmaps"), &root.join("pixmaps"));
}

/// `root/icons/hicolor` with a fixed 48 px folder and a scalable one, both
/// empty.
fn write_hicolor(root: &Path) {
    let hicolor = root.join("icons/hicolor");
    fs::create_dir_all(hicolor.join("48x48/apps")).unwrap();
    fs::create_dir_all(hicolor.join("scalable/apps")).unwrap();
    fs::write(
        hicolor.join("index.theme"),
        "[Icon Theme]\nName=Hicolor\nDirectories=48x48/apps,scalable/apps\n\
         [48x48/apps]\nSize=48\nType=Fixed\n\
         [scalable/apps]\nSize=64\nType=Scalable\nMinSize=8\nMaxSize=512\n",
    )
    .unwrap();
}

/// `count` small SVG icons `app-<n>` in the scalable folder of a new
/// hicolor theme; the file says its number (a test's drawing reads it).
fn write_grid(root: &Path, count: usize) {
    write_hicolor(root);
    for n in 0..count {
        fs::write(
            root.join(format!("icons/hicolor/scalable/apps/app-{n}.svg")),
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\">\
                 <!-- app-{n} --><rect width=\"16\" height=\"16\" fill=\"blue\"/></svg>"
            ),
        )
        .unwrap();
    }
}

fn source(root: &Path, theme: &str) -> IconSource {
    IconSource {
        theme: theme.to_string(),
        bases: vec![root.join("icons")],
        pixmaps: vec![root.join("pixmaps")],
    }
}

fn svg_in(root: &Path, name: &str, text: &str) {
    fs::write(
        root.join("icons/hicolor/scalable/apps")
            .join(format!("{name}.svg")),
        text,
    )
    .unwrap();
}

// ---- waiting ----------------------------------------------------------

/// The service's change notifications, as a channel to wait on.
struct Waiter {
    wake: mpsc::Receiver<()>,
}

impl Waiter {
    fn on(service: &Service) -> Self {
        let (send, wake) = mpsc::channel();
        let send = Mutex::new(send);
        service.on_change(move || {
            let _ = send.lock().unwrap().send(());
        });
        Self { wake }
    }

    /// Returns once `ready` holds, checking it after each notification.
    fn until(&self, what: &str, mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + GUARD;
        loop {
            if ready() {
                return;
            }
            let left = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or_else(|| panic!("timed out waiting for {what}"));
            match self.wake.recv_timeout(left) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => panic!("timed out waiting for {what}"),
                Err(RecvTimeoutError::Disconnected) => panic!("the service went away: {what}"),
            }
        }
    }

    /// The answer for `name` at `size`, once there is one.
    fn answer(&self, service: &Service, name: &str, size: u32) -> Answer<Arc<Bitmap>> {
        let mut found = None;
        self.until(&format!("{name} at {size}"), || {
            found = service.request(name, size);
            found.is_some()
        });
        found.unwrap()
    }

    fn armed(&self, service: &Service, count: u64) {
        self.until("the watch to be armed", || service.watches_armed() >= count);
    }

    fn generation_after(&self, service: &Service, before: u64) {
        self.until("a change to clear the cache", || {
            service.generation() > before
        });
    }
}

/// Returns once `ready` holds, checking it again and again: for what no
/// notification announces (a late miss lands silently).
fn spin_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + GUARD;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::yield_now();
    }
}

/// The answer for `name`, asking again and again as a view that runs for
/// other reasons does: a late miss wakes nobody and is tried again on
/// such a pass.
fn ask_until_answered(service: &Service, name: &str, size: u32) -> Answer<Arc<Bitmap>> {
    let mut found = None;
    spin_until(name, || {
        found = service.request(name, size);
        found.is_some()
    });
    found.unwrap()
}

/// A drawing a test holds in its hands: it records which icon it was asked
/// for, waits until opened, then draws for real.
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

struct GateState {
    entered: usize,
    open: bool,
    order: Vec<usize>,
}

impl Gate {
    const fn new() -> Self {
        Self {
            state: Mutex::new(GateState {
                entered: 0,
                open: false,
                order: Vec::new(),
            }),
            changed: Condvar::new(),
        }
    }

    fn draw(&self, icon: &ResolvedIcon, size: u32) -> Drawn {
        {
            let mut state = self.state.lock().unwrap();
            state.entered += 1;
            if let Some(number) = icon_number(icon) {
                state.order.push(number);
            }
            self.changed.notify_all();
            let _open = self.changed.wait_while(state, |state| !state.open).unwrap();
        }
        hyprnux_icons::render(icon, size)
    }

    /// Blocks until `count` drawings have started.
    fn wait_entered(&self, count: usize) {
        let state = self.state.lock().unwrap();
        let (state, timeout) = self
            .changed
            .wait_timeout_while(state, GUARD, |state| state.entered < count)
            .unwrap();
        assert!(!timeout.timed_out(), "{} drawings started", state.entered);
    }

    fn open(&self) {
        self.state.lock().unwrap().open = true;
        self.changed.notify_all();
    }

    fn order(&self) -> Vec<usize> {
        self.state.lock().unwrap().order.clone()
    }
}

/// The `<n>` of a grid icon's `<!-- app-<n> -->`.
fn icon_number(icon: &ResolvedIcon) -> Option<usize> {
    let text = String::from_utf8_lossy(icon.bytes());
    let digits: String = text
        .split("<!-- app-")
        .nth(1)?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

// ---- building services ------------------------------------------------

fn config(render: Render) -> Config {
    Config {
        render,
        ..Config::default()
    }
}

fn unbounded() -> Config {
    config(hyprnux_icons::render)
}

/// A config with no folder watch: a change it noticed would clear the
/// cache under a test that counts drawings and wakes. Every test that is
/// not about the watch uses it: the watch thread arms its first watch while
/// the first request adds a size, and naming other folders a pass after
/// arming counts as a change.
fn unwatched(render: Render) -> Config {
    Config {
        make_watch: never_watch,
        ..config(render)
    }
}

fn limits(entries: usize, bytes: usize, queue: usize) -> Limits {
    Limits {
        entries,
        bytes,
        queue,
    }
}

fn spawn(source: IconSource, config: Config) -> Service {
    IconService::spawn_with(source, Arc::new, config)
}

fn never_watch(_: Vec<PathBuf>) -> io::Result<hyprnux_appearance::file_watch::TargetsWatch> {
    Err(io::Error::from_raw_os_error(libc_emfile()))
}

/// EMFILE, the error a user out of inotify instances gets.
fn libc_emfile() -> i32 {
    24
}

// ---- tests ------------------------------------------------------------

#[test]
fn an_icon_is_found_in_the_theme_and_drawn_at_the_size_asked() {
    let root = Scratch::new("icons-basic");
    copy_fixture_themes(root.path());
    let service = spawn(
        source(root.path(), "Active"),
        unwatched(hyprnux_icons::render),
    );
    let waiter = Waiter::on(&service);

    // Not known yet, and nothing was waited for to say so.
    assert_eq!(service.request("themed", 40), None);
    let Answer::Ready(bitmap) = waiter.answer(&service, "themed", 40) else {
        panic!("`themed` is in the Active theme");
    };
    assert_eq!((bitmap.width, bitmap.height), (40, 40));
    assert_eq!(bitmap.rgba.len(), 40 * 40 * 4);

    // From the inherited theme, and a vector one from hicolor, drawn: the
    // fixture's SVG is a red square, so its middle pixel is red.
    assert!(matches!(
        waiter.answer(&service, "inherited", 32),
        Answer::Ready(_)
    ));
    let Answer::Ready(vector) = waiter.answer(&service, "vector", 64) else {
        panic!("`vector` is in hicolor");
    };
    let middle = (32 * 64 + 32) * 4;
    assert_eq!(&vector.rgba[middle..middle + 4], &[255, 0, 0, 255]);
    // The same name at another size is another entry.
    assert!(matches!(
        waiter.answer(&service, "vector", 24),
        Answer::Ready(bitmap) if bitmap.width == 24
    ));
    assert_eq!(service.stats().cached, 4);
}

#[test]
fn an_unknown_icon_is_missing_and_stays_answered() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn counted(icon: &ResolvedIcon, size: u32) -> Drawn {
        CALLS.fetch_add(1, Ordering::SeqCst);
        hyprnux_icons::render(icon, size)
    }
    let root = Scratch::new("icons-missing");
    copy_fixture_themes(root.path());
    let service = spawn(source(root.path(), "Active"), unwatched(counted));
    let waiter = Waiter::on(&service);

    assert_eq!(waiter.answer(&service, "no-such-icon", 40), Answer::Missing);
    // Cached: answered at once, with no new work.
    assert_eq!(service.request("no-such-icon", 40), Some(Answer::Missing));
    assert_eq!(service.stats().pending, 0);
    assert_eq!(CALLS.load(Ordering::SeqCst), 0, "nothing to draw");
    // The loose folder and a hicolor-only icon are found, drawn once each.
    assert!(matches!(
        waiter.answer(&service, "pixmap-only", 48),
        Answer::Ready(_)
    ));
    assert!(matches!(
        service.request("pixmap-only", 48),
        Some(Answer::Ready(_))
    ));
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
}

#[test]
fn a_key_already_queued_or_drawn_is_not_queued_again() {
    static GATE: Gate = Gate::new();
    fn held(icon: &ResolvedIcon, size: u32) -> Drawn {
        GATE.draw(icon, size)
    }
    let root = Scratch::new("icons-dedupe");
    write_grid(root.path(), 3);
    let mut config = unwatched(held);
    config.workers = 1;
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);

    // `app-0` is being drawn (the one worker is inside the gate)...
    assert_eq!(service.request("app-0", 48), None);
    GATE.wait_entered(1);
    // ...and asking for it again, a hundred times, queues nothing.
    for _ in 0..100 {
        assert_eq!(service.request("app-0", 48), None);
    }
    assert_eq!(service.stats().queued, 0, "being drawn is not queued");
    // `app-1` waits behind it: a hundred asks are one queued key.
    for _ in 0..100 {
        assert_eq!(service.request("app-1", 48), None);
    }
    let stats = service.stats();
    assert_eq!((stats.queued, stats.pending), (1, 2));

    GATE.open();
    waiter.until("both answered", || {
        service.request("app-0", 48).is_some() && service.request("app-1", 48).is_some()
    });
    // One drawing each, whatever the number of asks.
    assert_eq!(GATE.order(), [0, 1]);
}

#[test]
fn a_cached_answer_is_not_drawn_again() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn counted(icon: &ResolvedIcon, size: u32) -> Drawn {
        CALLS.fetch_add(1, Ordering::SeqCst);
        hyprnux_icons::render(icon, size)
    }
    let root = Scratch::new("icons-cached");
    write_grid(root.path(), 1);
    let service = spawn(source(root.path(), "hicolor"), unwatched(counted));
    let waiter = Waiter::on(&service);
    let Answer::Ready(first) = waiter.answer(&service, "app-0", 48) else {
        panic!("drawn");
    };
    for _ in 0..50 {
        let Some(Answer::Ready(again)) = service.request("app-0", 48) else {
            panic!("cached");
        };
        // The very bitmap: the adapter's handle is made once per entry.
        assert!(Arc::ptr_eq(&first, &again));
    }
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
}

#[test]
fn the_entry_bound_evicts_the_least_recently_used_answer() {
    let root = Scratch::new("icons-lru-count");
    write_grid(root.path(), 4);
    let mut config = unwatched(hyprnux_icons::render);
    config.limits = limits(3, usize::MAX, MAX_QUEUE);
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);
    for n in 0..3 {
        waiter.answer(&service, &format!("app-{n}"), 32);
    }
    // `app-0` is read again: `app-1` is the oldest now.
    assert!(service.request("app-0", 32).is_some());
    waiter.answer(&service, "app-3", 32);
    assert_eq!(service.stats().cached, 3);
    assert!(service.request("app-0", 32).is_some());
    assert!(service.request("app-2", 32).is_some());
    assert!(service.request("app-3", 32).is_some());
    assert_eq!(service.request("app-1", 32), None, "evicted: drawn again");
}

#[test]
fn the_byte_bound_evicts_until_the_bitmaps_fit() {
    let root = Scratch::new("icons-lru-bytes");
    write_grid(root.path(), 3);
    // A 32 px bitmap is 4096 bytes and the name 5: room for two, not three.
    let weight = 32 * 32 * 4 + "app-0".len();
    let mut config = unwatched(hyprnux_icons::render);
    config.limits = limits(100, 2 * weight + 10, MAX_QUEUE);
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);
    waiter.answer(&service, "app-0", 32);
    waiter.answer(&service, "app-1", 32);
    assert_eq!(service.stats().bytes, 2 * weight);
    waiter.answer(&service, "app-2", 32);
    let stats = service.stats();
    assert_eq!((stats.cached, stats.bytes), (2, 2 * weight));
    assert_eq!(service.request("app-0", 32), None, "the oldest went");
    assert!(service.request("app-2", 32).is_some());
}

#[test]
fn a_full_queue_drops_the_oldest_and_draws_the_newest_first() {
    static GATE: Gate = Gate::new();
    fn held(icon: &ResolvedIcon, size: u32) -> Drawn {
        GATE.draw(icon, size)
    }
    let root = Scratch::new("icons-queue");
    write_grid(root.path(), 12);
    let mut config = unwatched(held);
    config.workers = 1;
    config.limits = limits(MAX_ENTRIES, MAX_BYTES, 4);
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);

    // The worker holds `app-0`; ten more ask, room for the newest four.
    service.request("app-0", 32);
    GATE.wait_entered(1);
    for n in 1..=10 {
        assert_eq!(service.request(&format!("app-{n}"), 32), None);
    }
    let stats = service.stats();
    assert_eq!((stats.queued, stats.dropped), (4, 6));

    GATE.open();
    // Waited for without asking: an ask is a touch, and would reorder.
    waiter.until("the queue is drawn", || service.stats().pending == 0);
    // The newest first; the dropped six were never drawn.
    assert_eq!(GATE.order(), [0, 10, 9, 8, 7]);
    assert!((7..=10).all(|n| service.request(&format!("app-{n}"), 32).is_some()));
    // A dropped one asked for again is queued again, and drawn.
    assert_eq!(service.request("app-1", 32), None);
    waiter.until("app-1", || service.request("app-1", 32).is_some());
}

#[test]
fn asking_again_makes_a_queued_key_the_newest() {
    static GATE: Gate = Gate::new();
    fn held(icon: &ResolvedIcon, size: u32) -> Drawn {
        GATE.draw(icon, size)
    }
    let root = Scratch::new("icons-touch");
    write_grid(root.path(), 8);
    let mut config = unwatched(held);
    config.workers = 1;
    config.limits = limits(MAX_ENTRIES, MAX_BYTES, 3);
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);

    service.request("app-0", 32);
    GATE.wait_entered(1);
    for n in [1, 2, 3] {
        service.request(&format!("app-{n}"), 32);
    }
    // `app-1` is still on screen: asked again, it is no longer the oldest.
    service.request("app-1", 32);
    // `app-4` arrives into a full queue: `app-2` is the oldest and goes.
    service.request("app-4", 32);
    assert_eq!(service.stats().dropped, 1);

    GATE.open();
    waiter.until("the queue is drawn", || service.stats().pending == 0);
    // `app-4` came last, then `app-1` (asked again), then `app-3`; `app-2`,
    // the oldest of a full queue, was dropped and never drawn.
    assert_eq!(GATE.order(), [0, 4, 1, 3]);
}

#[test]
fn a_change_during_a_drawing_discards_what_it_made() {
    static GATE: Gate = Gate::new();
    fn held(icon: &ResolvedIcon, size: u32) -> Drawn {
        GATE.draw(icon, size)
    }
    let root = Scratch::new("icons-generation");
    copy_fixture_themes(root.path());
    let mut config = unwatched(held);
    config.workers = 1;
    let service = spawn(source(root.path(), "Active"), config);
    let waiter = Waiter::on(&service);

    assert_eq!(service.request("themed", 40), None);
    GATE.wait_entered(1);
    // The theme is replaced while the old one's icon is being drawn: a
    // theme with no `themed` icon at all.
    let before = service.generation();
    service.set_source(source(root.path(), "Loop1"));
    assert_eq!(service.generation(), before + 1);
    GATE.open();
    // The drawing ends and is dropped, not cached...
    waiter.until("the drawing to end", || service.stats().pending == 0);
    assert_eq!(service.stats().cached, 0, "a stale drawing is never kept");
    // ...and the key, asked again, is answered from the new theme.
    // (`Loop1` inherits only itself and hicolor, which has no `themed`.)
    assert_eq!(waiter.answer(&service, "themed", 40), Answer::Missing);
}

#[test]
fn replacing_the_source_clears_the_cache_unless_it_is_the_same() {
    let root = Scratch::new("icons-source");
    copy_fixture_themes(root.path());
    let service = spawn(
        source(root.path(), "Active"),
        unwatched(hyprnux_icons::render),
    );
    let waiter = Waiter::on(&service);
    assert!(matches!(
        waiter.answer(&service, "themed", 40),
        Answer::Ready(_)
    ));
    let generation = service.generation();
    service.set_source(source(root.path(), "Active"));
    assert_eq!(service.generation(), generation, "the same source");
    assert_eq!(service.stats().cached, 1);
    service.set_source(source(root.path(), "Base"));
    assert_eq!(service.generation(), generation + 1);
    assert_eq!(service.stats().cached, 0);
}

#[test]
fn requests_that_cannot_be_icons_are_missing_at_once() {
    let root = Scratch::new("icons-validation");
    write_grid(root.path(), 1);
    let service = spawn(
        source(root.path(), "hicolor"),
        unwatched(hyprnux_icons::render),
    );
    let long = "a".repeat(MAX_NAME_BYTES + 1);
    for (name, size) in [
        ("", 48),
        ("nul\0byte", 48),
        (long.as_str(), 48),
        ("app-0", 0),
        ("app-0", MAX_SIZE + 1),
    ] {
        assert_eq!(service.request(name, size), Some(Answer::Missing));
    }
    let stats = service.stats();
    assert_eq!((stats.pending, stats.cached), (0, 0), "no work was made");
    // Only so many distinct sizes: each one's folders are watched.
    for size in 1..=MAX_SIZES as u32 {
        assert_eq!(service.request("app-0", size), None);
    }
    assert_eq!(
        service.request("app-0", MAX_SIZES as u32 + 1),
        Some(Answer::Missing)
    );
}

#[test]
fn an_answer_of_the_wrong_shape_is_missing() {
    // Each is wrong in one way only: its pixels, its width, its height.
    fn wrong(icon: &ResolvedIcon, size: u32) -> Drawn {
        let side = size as usize;
        let Some(number) = icon_number(icon) else {
            return Drawn::Failed;
        };
        Drawn::Bitmap(match number {
            0 => Bitmap {
                width: size,
                height: size,
                rgba: vec![0; side * side * 4 - 4],
            },
            1 => Bitmap {
                width: size / 2,
                height: size * 2,
                rgba: vec![0; side * side * 4],
            },
            2 => Bitmap {
                width: size * 2,
                height: size / 2,
                rgba: vec![0; side * side * 4],
            },
            _ => return hyprnux_icons::render(icon, size),
        })
    }
    let root = Scratch::new("icons-shape");
    write_grid(root.path(), 4);
    let service = spawn(source(root.path(), "hicolor"), unwatched(wrong));
    let waiter = Waiter::on(&service);
    for n in 0..3 {
        assert_eq!(
            waiter.answer(&service, &format!("app-{n}"), 48),
            Answer::Missing,
            "app-{n}"
        );
    }
    // The control: the right shape is kept.
    assert!(matches!(
        waiter.answer(&service, "app-3", 48),
        Answer::Ready(_)
    ));
}

#[test]
fn a_drawing_that_panics_is_missing_and_the_worker_goes_on() {
    fn boom(icon: &ResolvedIcon, size: u32) -> Drawn {
        assert!(
            icon_number(icon) != Some(0),
            "a test's drawing fails on purpose"
        );
        hyprnux_icons::render(icon, size)
    }
    let root = Scratch::new("icons-panic");
    write_grid(root.path(), 2);
    let mut config = unwatched(boom);
    config.workers = 1;
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);
    assert_eq!(waiter.answer(&service, "app-0", 48), Answer::Missing);
    // The one worker is alive and its key is not stuck.
    assert!(matches!(
        waiter.answer(&service, "app-1", 48),
        Answer::Ready(_)
    ));
    assert_eq!(service.stats().pending, 0);
}

// ---- late misses ------------------------------------------------------

#[test]
fn a_drawing_that_fails_a_few_times_is_ready_after_the_drain() {
    // `app-<n>` fails its first `n + 1` drawings.
    static DRAWS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
    fn flaky(icon: &ResolvedIcon, size: u32) -> Drawn {
        let Some(number) = icon_number(icon) else {
            return Drawn::Failed;
        };
        if DRAWS[number].fetch_add(1, Ordering::SeqCst) <= number {
            return Drawn::Late;
        }
        hyprnux_icons::render(icon, size)
    }
    let root = Scratch::new("icons-late-flaky");
    write_grid(root.path(), 2);
    let service = spawn(source(root.path(), "hicolor"), unwatched(flaky));
    // The first failure is no verdict: the first answer there is, is the
    // icon (a `Missing` here would be the letter tile).
    for (n, draws) in DRAWS.iter().enumerate() {
        assert!(
            matches!(
                ask_until_answered(&service, &format!("app-{n}"), 48),
                Answer::Ready(_)
            ),
            "app-{n}"
        );
        assert_eq!(draws.load(Ordering::SeqCst), n + 2, "app-{n}");
    }
    assert_eq!(service.stats().retried, 1 + 2);
}

#[test]
fn a_drawing_turned_down_is_missing_at_once_and_a_late_one_is_asked_again() {
    // `app-0` is turned down (`Failed`), `app-1` is late once.
    static DRAWS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
    fn picky(icon: &ResolvedIcon, size: u32) -> Drawn {
        let Some(number) = icon_number(icon) else {
            return Drawn::Failed;
        };
        let draws = DRAWS[number].fetch_add(1, Ordering::SeqCst);
        match number {
            0 => Drawn::Failed,
            _ if draws == 0 => Drawn::Late,
            _ => hyprnux_icons::render(icon, size),
        }
    }
    let root = Scratch::new("icons-failed-final");
    write_grid(root.path(), 2);
    let service = spawn(source(root.path(), "hicolor"), unwatched(picky));
    // Final at once: no loading tile, no second drawing, however often asked.
    assert_eq!(ask_until_answered(&service, "app-0", 48), Answer::Missing);
    for _ in 0..20 {
        assert_eq!(service.request("app-0", 48), Some(Answer::Missing));
    }
    assert_eq!(DRAWS[0].load(Ordering::SeqCst), 1);
    assert_eq!(service.stats().retried, 0);
    // A late one is still tried again.
    assert!(matches!(
        ask_until_answered(&service, "app-1", 48),
        Answer::Ready(_)
    ));
    assert_eq!(DRAWS[1].load(Ordering::SeqCst), 2);
    assert_eq!(service.stats().retried, 1);
}

#[test]
fn a_drawing_that_always_fails_is_missing_after_two_retries() {
    static DRAWS: AtomicUsize = AtomicUsize::new(0);
    fn never(_: &ResolvedIcon, _: u32) -> Drawn {
        DRAWS.fetch_add(1, Ordering::SeqCst);
        Drawn::Late
    }
    let root = Scratch::new("icons-late-always");
    write_grid(root.path(), 1);
    let service = spawn(source(root.path(), "hicolor"), unwatched(never));
    assert_eq!(ask_until_answered(&service, "app-0", 48), Answer::Missing);
    // The first drawing and two retries, and no more however often asked.
    for _ in 0..20 {
        assert_eq!(service.request("app-0", 48), Some(Answer::Missing));
    }
    let stats = service.stats();
    assert_eq!((stats.retried, stats.pending), (LATE_RETRIES as u64, 0));
    assert_eq!(DRAWS.load(Ordering::SeqCst), 1 + LATE_RETRIES as usize);
}

#[test]
fn a_name_the_theme_does_not_know_is_never_retried() {
    let root = Scratch::new("icons-late-theme-miss");
    write_grid(root.path(), 1);
    let service = spawn(
        source(root.path(), "hicolor"),
        unwatched(hyprnux_icons::render),
    );
    let waiter = Waiter::on(&service);
    assert_eq!(waiter.answer(&service, "no-such-icon", 48), Answer::Missing);
    for _ in 0..20 {
        assert_eq!(service.request("no-such-icon", 48), Some(Answer::Missing));
    }
    let stats = service.stats();
    assert_eq!((stats.retried, stats.pending), (0, 0));
}

#[test]
fn a_late_miss_is_not_queued_again_while_the_service_is_busy() {
    static GATE: Gate = Gate::new();
    // `app-0` never draws; the others are held in the gate.
    fn held(icon: &ResolvedIcon, size: u32) -> Drawn {
        if icon_number(icon) == Some(0) {
            return Drawn::Late;
        }
        GATE.draw(icon, size)
    }
    let root = Scratch::new("icons-late-busy");
    write_grid(root.path(), 3);
    let mut config = unwatched(held);
    config.workers = 1;
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);

    // The first drawing failed: a late miss, and nobody else is working.
    assert_eq!(service.request("app-0", 48), None);
    spin_until("the first drawing", || service.stats().cached == 1);
    // One key is being drawn and one waits: the service is busy.
    service.request("app-1", 48);
    GATE.wait_entered(1);
    service.request("app-2", 48);
    for _ in 0..100 {
        assert_eq!(service.request("app-0", 48), None);
    }
    let stats = service.stats();
    assert_eq!((stats.retried, stats.queued, stats.pending), (0, 1, 2));

    // Drained, it is tried again, and again, then it is final.
    GATE.open();
    waiter.until("the queue is drawn", || service.stats().pending == 0);
    assert_eq!(ask_until_answered(&service, "app-0", 48), Answer::Missing);
    assert_eq!(service.stats().retried, LATE_RETRIES as u64);
}

#[test]
fn a_late_miss_wakes_nobody_and_is_tried_again_on_the_next_ask() {
    // Late twice, then drawn.
    static DRAWS: AtomicUsize = AtomicUsize::new(0);
    fn slow_twice(icon: &ResolvedIcon, size: u32) -> Drawn {
        if DRAWS.fetch_add(1, Ordering::SeqCst) < 2 {
            return Drawn::Late;
        }
        hyprnux_icons::render(icon, size)
    }
    let root = Scratch::new("icons-late-silent");
    write_grid(root.path(), 1);
    // No watch: its wakes (arming, a new size) are not the ones counted.
    let service = spawn(source(root.path(), "hicolor"), unwatched(slow_twice));
    Waiter::on(&service).until("the flag", || !service.is_following());
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&wakes);
    service.on_change(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });

    let settled = |draws: usize| {
        spin_until("a drawing to end", || {
            DRAWS.load(Ordering::SeqCst) == draws && service.stats().pending == 0
        });
    };
    assert_eq!(service.request("app-0", 48), None);
    settled(1);
    // The late miss told nobody: no view pass is coming of itself.
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    // An ask (a view run for another reason) is the retry, and again.
    assert_eq!(service.request("app-0", 48), None);
    settled(2);
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    assert_eq!(service.request("app-0", 48), None);
    spin_until("the icon", || wakes.load(Ordering::SeqCst) == 1);
    assert!(matches!(
        service.request("app-0", 48),
        Some(Answer::Ready(_))
    ));
    assert_eq!(service.stats().retried, 2);
}

#[test]
fn five_hundred_keys_with_a_tenth_failing_once_all_end_ready() {
    static FAILED: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());
    fn once(icon: &ResolvedIcon, size: u32) -> Drawn {
        let Some(number) = icon_number(icon) else {
            return Drawn::Failed;
        };
        if number % 10 == 0 && FAILED.lock().unwrap().insert(number) {
            return Drawn::Late;
        }
        hyprnux_icons::render(icon, size)
    }
    let root = Scratch::new("icons-late-load");
    write_grid(root.path(), 500);
    let names = grid_names(500);
    let service = spawn(source(root.path(), "hicolor"), unwatched(once));
    // A failed one wakes nobody: the rounds of asking are the views that
    // run for other reasons.
    spin_until("every icon to be answered", || {
        names
            .iter()
            .filter(|name| service.request(name, 32).is_none())
            .count()
            == 0
    });
    for name in &names {
        assert!(
            matches!(service.request(name, 32), Some(Answer::Ready(_))),
            "{name}"
        );
    }
    let stats = service.stats();
    assert_eq!((stats.cached, stats.pending), (500, 0));
    assert_eq!(stats.retried, 50, "each failing key was tried once more");
}

#[test]
fn a_workers_resolver_is_replaced_after_its_jobs() {
    use super::RESOLVER_JOBS;
    let root = Scratch::new("icons-resolver");
    write_grid(root.path(), RESOLVER_JOBS + 8);
    // No watch, one worker, room for one answer: nothing but the resolver
    // can still remember what `late` was a moment ago.
    let mut config = unwatched(hyprnux_icons::render);
    config.workers = 1;
    config.limits = limits(1, MAX_BYTES, MAX_QUEUE);
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);
    assert_eq!(waiter.answer(&service, "late", 48), Answer::Missing);
    svg_in(
        root.path(),
        "late",
        &format!("{SVG_OPEN}<rect width=\"16\" height=\"16\" fill=\"red\"/></svg>"),
    );
    // The same resolver, still young, remembers it.
    waiter.answer(&service, "app-0", 48);
    assert_eq!(waiter.answer(&service, "late", 48), Answer::Missing);
    // A fresh one, after its jobs, reads the folders again.
    for n in 1..RESOLVER_JOBS + 4 {
        waiter.answer(&service, &format!("app-{n}"), 48);
    }
    assert!(matches!(
        waiter.answer(&service, "late", 48),
        Answer::Ready(_)
    ));
}

#[test]
fn a_default_service_draws_with_the_bounded_path() {
    let root = Scratch::new("icons-default");
    write_grid(root.path(), 0);
    let service = spawn(source(root.path(), "hicolor"), Config::default());
    assert!(std::ptr::fn_addr_eq(
        service.shared.renderer(),
        hyprnux_icons::render_bounded as Render
    ));
    let unbounded = spawn(source(root.path(), "hicolor"), unbounded());
    assert!(!std::ptr::fn_addr_eq(
        unbounded.shared.renderer(),
        hyprnux_icons::render_bounded as Render
    ));
}

#[test]
#[should_panic(expected = "tests read a sandbox")]
fn a_test_cannot_read_the_real_icon_folders() {
    let real = IconSource::standard("Papirus", None, [Path::new("/usr/share")]);
    let _ = spawn(real, unbounded());
}

// ---- hostile icons ----------------------------------------------------

/// A PNG file that claims to be `width` x `height` pixels and holds one
/// scanline's worth of data: a few dozen bytes the decoder is asked to
/// expand into gigabytes.
fn png_claiming(width: u32, height: u32) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use flate2::{Compression, Crc};
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(data);
        let mut crc = Crc::new();
        crc.update(kind);
        crc.update(data);
        out.extend(crc.sum().to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
    io::Write::write_all(&mut zlib, &[0; 16]).unwrap();
    chunk(&mut out, b"IDAT", &zlib.finish().unwrap());
    chunk(&mut out, b"IEND", &[]);
    out
}

const SVG_OPEN: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
    xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"16\" height=\"16\">";

#[test]
fn hostile_icons_are_missing_and_never_block_the_service() {
    let root = Scratch::new("icons-hostile");
    write_hicolor(root.path());
    let apps48 = root.path().join("icons/hicolor/48x48/apps");
    let scalable = root.path().join("icons/hicolor/scalable/apps");

    // A PNG over the lookup's size cap, signature and all.
    let mut oversized = b"\x89PNG\r\n\x1a\n".to_vec();
    oversized.resize(hyprnux_icons::MAX_PNG_BYTES as usize + 1, 0);
    fs::write(apps48.join("oversized-png.png"), oversized).unwrap();
    // A small PNG that claims a 60000 x 60000 image.
    fs::write(apps48.join("huge-png.png"), png_claiming(60_000, 60_000)).unwrap();
    // An SVG whose `<image>` names a FIFO nobody writes to: the renderer
    // would block on it for good if it opened it, and it is drawn without
    // the image instead.
    let fifo = root.path().join("trap");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();
    svg_in(
        root.path(),
        "image-svg",
        &format!(
            "{SVG_OPEN}<image width=\"16\" height=\"16\" xlink:href=\"{}\"/></svg>",
            fifo.display()
        ),
    );
    // An SVG with a DTD (entity expansion).
    svg_in(
        root.path(),
        "dtd-svg",
        &format!(
            "<?xml version=\"1.0\"?><!DOCTYPE svg [<!ENTITY a \"aaaa\">]>\
             {SVG_OPEN}<rect width=\"16\" height=\"16\" fill=\"red\"/></svg>"
        ),
    );
    // A FIFO where the icon file should be: opened, it would block for good.
    rustix::fs::mknodat(
        rustix::fs::CWD,
        scalable.join("fifo-icon.svg"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();
    // The control: the same SVG without the hostile part is drawn.
    svg_in(
        root.path(),
        "plain-svg",
        &format!("{SVG_OPEN}<rect width=\"16\" height=\"16\" fill=\"red\"/></svg>"),
    );

    // The real, bounded path, and one worker: if any of these blocked it,
    // the icons asked for after it could never be answered.
    let config = Config {
        workers: 1,
        make_watch: never_watch,
        ..Config::default()
    };
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);
    for hostile in ["oversized-png", "huge-png", "dtd-svg", "fifo-icon"] {
        // A refused draw is a late miss: tried again by asking again.
        assert_eq!(
            ask_until_answered(&service, hostile, 48),
            Answer::Missing,
            "{hostile}"
        );
    }
    // The `<image>` is refused, not the icon: drawn within the bounded
    // path's 250 ms (a blocked read would have been `Missing`), and blank,
    // since the image is all it had.
    let Answer::Ready(blank) = waiter.answer(&service, "image-svg", 48) else {
        panic!("the SVG is drawn without its image");
    };
    assert!(blank.rgba.chunks(4).all(|pixel| pixel[3] == 0));
    assert!(matches!(
        waiter.answer(&service, "plain-svg", 48),
        Answer::Ready(_)
    ));
    // Every hostile file exists: Missing is the verdict on them, not on
    // an absent file.
    assert!(apps48.join("oversized-png.png").is_file());
    assert!(scalable.join("dtd-svg.svg").is_file() && scalable.join("image-svg.svg").is_file());
}

// ---- invalidation -----------------------------------------------------

#[test]
fn a_new_icon_clears_the_cache_by_inotify_and_is_then_found() {
    let root = Scratch::new("icons-watch");
    write_grid(root.path(), 1);
    let service = spawn(source(root.path(), "hicolor"), unbounded());
    let waiter = Waiter::on(&service);
    waiter.armed(&service, 1);

    // `late` does not exist: Missing, cached. Asking at a new size moves
    // the watch onto its folders.
    assert_eq!(waiter.answer(&service, "late", 48), Answer::Missing);
    waiter.armed(&service, 2);
    // Drawing read the files: that is not a change.
    let drawn = waiter.answer(&service, "app-0", 48);
    assert!(matches!(drawn, Answer::Ready(_)));
    let generation = service.generation();

    svg_in(
        root.path(),
        "late",
        &format!("{SVG_OPEN}<rect width=\"16\" height=\"16\" fill=\"red\"/></svg>"),
    );
    waiter.generation_after(&service, generation);
    // One change, one generation: the reads before it did not count.
    assert_eq!(service.generation(), generation + 1);
    assert!(service.is_following());
    // Everything cached was forgotten, `app-0` too, and `late` is there.
    assert_eq!(service.request("app-0", 48), None);
    assert!(matches!(
        waiter.answer(&service, "late", 48),
        Answer::Ready(_)
    ));
}

#[test]
fn a_new_theme_folder_is_noticed_before_the_theme_exists() {
    let root = Scratch::new("icons-watch-theme");
    write_grid(root.path(), 0);
    // The active theme is not installed yet.
    // One worker: it is the one whose resolver must be rebuilt.
    let mut config = unbounded();
    config.workers = 1;
    let service = spawn(source(root.path(), "Later"), config);
    let waiter = Waiter::on(&service);
    waiter.armed(&service, 1);
    assert_eq!(waiter.answer(&service, "themed", 48), Answer::Missing);
    let generation = service.generation();

    copy_tree(
        &fixtures().join("icons/Active"),
        &root.path().join("icons/Later"),
    );
    waiter.generation_after(&service, generation);
    // The new theme is read by a fresh resolver, and the icon is found. A
    // change seen while the copy goes on may have cleared the cache once
    // before the last file is there: the next clear comes with the rest.
    waiter.until("the icon of the new theme", || {
        matches!(service.request("themed", 48), Some(Answer::Ready(_)))
    });
}

#[test]
fn a_theme_installed_while_the_watch_is_armed_is_noticed() {
    // The watch is built for the folders the service named before the theme
    // was there; the theme lands just before it is armed, which raises no
    // event on it.
    static INSTALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    fn install_then_watch(
        folders: Vec<PathBuf>,
    ) -> io::Result<hyprnux_appearance::file_watch::TargetsWatch> {
        if INSTALL.swap(false, Ordering::SeqCst) {
            let theme = folders
                .iter()
                .flat_map(|folder| folder.ancestors())
                .find(|folder| folder.file_name().is_some_and(|name| name == "Later"))
                .expect("the folders of the theme not installed yet");
            copy_tree(&fixtures().join("icons/Active"), theme);
        }
        super::watch::real_watch(folders)
    }
    let root = Scratch::new("icons-watch-theme-in-the-gap");
    write_grid(root.path(), 0);
    let mut config = unbounded();
    config.workers = 1;
    config.make_watch = install_then_watch;
    let service = spawn(source(root.path(), "Later"), config);
    let waiter = Waiter::on(&service);
    waiter.armed(&service, 1);
    // The theme is not installed: the answer is cached as missing.
    assert_eq!(waiter.answer(&service, "themed", 48), Answer::Missing);
    waiter.armed(&service, 2);

    // A new size has the watch rebuilt, and the theme appears in the gap.
    INSTALL.store(true, Ordering::SeqCst);
    service.request("themed", 32);
    waiter.until("the icon of the new theme", || {
        matches!(service.request("themed", 48), Some(Answer::Ready(_)))
    });
}

#[test]
fn a_watch_that_cannot_be_built_keeps_the_cache_and_says_so() {
    let root = Scratch::new("icons-watch-fails");
    write_grid(root.path(), 2);
    let mut config = unbounded();
    config.make_watch = never_watch;
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);
    waiter.until("the flag", || !service.is_following());
    // The service still draws, and still answers from its cache.
    assert!(matches!(
        waiter.answer(&service, "app-0", 48),
        Answer::Ready(_)
    ));
    assert!(matches!(
        service.request("app-0", 48),
        Some(Answer::Ready(_))
    ));
    assert!(matches!(
        waiter.answer(&service, "app-1", 32),
        Answer::Ready(_)
    ));
    assert!(!service.is_following());
    assert_eq!(service.generation(), 0, "and nothing was cleared");
}

#[test]
fn a_failed_rebuild_keeps_the_old_watch_and_says_so() {
    static MADE: AtomicUsize = AtomicUsize::new(0);
    fn first_only(
        folders: Vec<PathBuf>,
    ) -> io::Result<hyprnux_appearance::file_watch::TargetsWatch> {
        if MADE.fetch_add(1, Ordering::SeqCst) == 0 {
            super::watch::real_watch(folders)
        } else {
            never_watch(folders)
        }
    }
    let root = Scratch::new("icons-watch-rebuild");
    write_grid(root.path(), 1);
    let mut config = unbounded();
    config.make_watch = first_only;
    let service = spawn(source(root.path(), "hicolor"), config);
    let waiter = Waiter::on(&service);
    waiter.armed(&service, 1);
    assert!(service.is_following());

    // A new size needs new folders: the rebuild fails.
    assert!(matches!(
        waiter.answer(&service, "app-0", 48),
        Answer::Ready(_)
    ));
    waiter.until("the flag", || !service.is_following());
    // The first watch still wakes for the folders it had (the theme's own).
    let generation = service.generation();
    fs::write(root.path().join("icons/hicolor/new-entry"), "x").unwrap();
    waiter.generation_after(&service, generation);
    assert_eq!(service.request("app-0", 48), None, "cleared by it");
}

#[test]
fn dropping_the_service_ends_its_threads() {
    let root = Scratch::new("icons-stop");
    write_grid(root.path(), 1);
    let service = spawn(source(root.path(), "hicolor"), unbounded());
    let waiter = Waiter::on(&service);
    waiter.armed(&service, 1);
    // Joined on another thread so that a thread that never ends fails the
    // test instead of hanging it.
    let (done, ended) = mpsc::channel();
    std::thread::spawn(move || {
        service.stop_and_join();
        let _ = done.send(());
    });
    assert!(
        ended.recv_timeout(GUARD).is_ok(),
        "the workers and the watch thread end"
    );
}

// ---- load -------------------------------------------------------------

/// What `names` at `size` weigh in the cache.
fn weight(names: &[String], size: u32) -> usize {
    names
        .iter()
        .map(|name| size as usize * size as usize * 4 + name.len())
        .sum()
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / (1 << 20) as f64
}

/// A view's loop: ask for every name until all are answered, waiting for
/// the service's news between rounds. Returns how many rounds it took.
fn ask_until_all_answered(
    service: &Service,
    waiter: &Waiter,
    names: &[String],
    size: u32,
) -> usize {
    let mut rounds = 0;
    waiter.until("every icon to be answered", || {
        rounds += 1;
        let mut missing = 0;
        for name in names {
            if service.request(name, size).is_none() {
                missing += 1;
            }
        }
        missing == 0
    });
    rounds
}

fn grid_names(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("app-{n}")).collect()
}

#[test]
fn five_hundred_requests_never_wait_on_drawing() {
    static GATE: Gate = Gate::new();
    fn held(icon: &ResolvedIcon, size: u32) -> Drawn {
        GATE.draw(icon, size)
    }
    let root = Scratch::new("icons-load");
    write_grid(root.path(), 500);
    let names = grid_names(500);
    let service = Arc::new(spawn(source(root.path(), "hicolor"), unwatched(held)));
    let waiter = Waiter::on(&service);

    // Both workers are held inside a drawing, and stay there while the
    // requests are made: a request that waited on a drawing would never
    // return. They are made on their own thread so that this fails
    // loudly rather than hangs.
    service.request("app-0", 96);
    service.request("app-1", 96);
    GATE.wait_entered(2);
    let (done, submitted) = mpsc::channel();
    let asker = {
        let service = Arc::clone(&service);
        let names = names.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            for name in &names {
                let _ = service.request(name, 96);
            }
            let _ = done.send(start.elapsed());
        })
    };
    let submit = submitted
        .recv_timeout(GUARD)
        .expect("500 requests returned while every worker was busy drawing");
    asker.join().unwrap();
    let stats = service.stats();
    eprintln!(
        "load: submitted 500 requests in {submit:?} with both workers busy \
         (queued {}, dropped {})",
        stats.queued, stats.dropped
    );
    assert!(
        submit < Duration::from_millis(100),
        "submitting 500 requests took {submit:?}"
    );
    assert_eq!(stats.queued, MAX_QUEUE, "the queue is at its bound");
    assert_eq!(stats.dropped as usize, 500 - 2 - MAX_QUEUE);

    // Now let them draw. The view asks again until every icon is there.
    let start = Instant::now();
    GATE.open();
    let rounds = ask_until_all_answered(&service, &waiter, &names, 96);
    let total = start.elapsed();
    let stats = service.stats();
    eprintln!(
        "load: all 500 answered {total:?} after the workers were released \
         ({rounds} rounds of asking)"
    );
    assert_eq!(stats.cached, 500);
    assert_eq!(stats.bytes, weight(&names, 96));

    // A second size for the same 500: 1000 entries and the bytes are within
    // the bounds, and nothing was evicted.
    let rounds = ask_until_all_answered(&service, &waiter, &names, 64);
    let stats = service.stats();
    eprintln!(
        "load: 500 cards at two sizes: {} entries, {:.1} MiB of {:.0} MiB \
         ({rounds} rounds)",
        stats.cached,
        mib(stats.bytes),
        mib(MAX_BYTES)
    );
    assert_eq!(stats.cached, 1000);
    assert_eq!(stats.bytes, weight(&names, 96) + weight(&names, 64));
    assert!(stats.cached <= MAX_ENTRIES && stats.bytes <= MAX_BYTES);
}

/// The same 500 with the real, bounded drawing, for the numbers only:
/// `cargo test --release -- --ignored --nocapture load_500`.
#[test]
#[ignore = "timing report"]
fn load_500_with_the_bounded_path() {
    let root = Scratch::new("icons-load-bounded");
    write_grid(root.path(), 500);
    let names = grid_names(500);
    let service = spawn(source(root.path(), "hicolor"), Config::default());
    let waiter = Waiter::on(&service);
    let start = Instant::now();
    for name in &names {
        let _ = service.request(name, 96);
    }
    let submit = start.elapsed();
    let rounds = ask_until_all_answered(&service, &waiter, &names, 96);
    eprintln!(
        "load (bounded): submit {submit:?}, all answered after {:?} ({rounds} rounds), \
         {} cached",
        start.elapsed(),
        service.stats().cached
    );
}

// ---- catalog icons ----------------------------------------------------

/// The catalog icon fixtures under `<root>/usr/share/swcatalog/icons`
/// (folders `0755`, files `0644`), and a resolver that trusts this test's
/// files there.
fn catalog_in(root: &Path) -> CatalogIcons {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        fs::set_permissions(to, fs::Permissions::from_mode(0o755)).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), &target).unwrap();
                fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
            }
        }
    }
    let system = SystemRoot::sandbox(root).unwrap();
    copy(
        &crate::test_support::fixtures_dir().join("swcatalog/icons"),
        &system.swcatalog_icons_dir(),
    );
    CatalogIcons::trusting(&system, rustix::process::geteuid().as_raw())
}

/// `name` declared at each of `sides` (scale 1) under the fixtures' origin.
fn cached(name: &str, sides: &[u32]) -> Arc<CachedIcons> {
    Arc::new(CachedIcons {
        tree: IconTree::System,
        origin: OriginName::new("archlinux-arch-extra").unwrap(),
        icons: sides
            .iter()
            .map(|&side| CachedIcon {
                name: IconName::new(name).unwrap(),
                width: side,
                height: side,
                scale: 1,
            })
            .collect(),
    })
}

fn with_catalog(render: Render, catalog: CatalogIcons) -> Config {
    Config {
        catalog,
        ..unwatched(render)
    }
}

/// The answer for an app's icon, once there is one.
fn icon_answer(
    waiter: &Waiter,
    service: &Service,
    name: Option<&str>,
    cached: Option<&Arc<CachedIcons>>,
    size: u32,
) -> Answer<Arc<Bitmap>> {
    let mut found = None;
    waiter.until(&format!("{name:?} at {size}"), || {
        found = service.request_icon(name, cached, size);
        found.is_some()
    });
    found.unwrap()
}

#[test]
fn the_theme_comes_first_then_the_catalog_then_the_letter() {
    static JXL_DRAWS: AtomicUsize = AtomicUsize::new(0);
    fn counted(icon: &ResolvedIcon, size: u32) -> Drawn {
        if matches!(icon, ResolvedIcon::Jxl(_)) {
            JXL_DRAWS.fetch_add(1, Ordering::SeqCst);
        }
        hyprnux_icons::render(icon, size)
    }
    let root = Scratch::new("icons-catalog-order");
    write_grid(root.path(), 1);
    let catalog = catalog_in(root.path());
    let service = spawn(
        source(root.path(), "hicolor"),
        with_catalog(counted, catalog),
    );
    let waiter = Waiter::on(&service);
    let gimp = cached("gimp_gimp.jxl", &[48, 64, 128]);

    // The theme has `app-0`: its icon, the catalog never read.
    let themed = icon_answer(&waiter, &service, Some("app-0"), Some(&gimp), 112);
    assert_eq!(themed, waiter.answer(&service, "app-0", 112));
    assert_eq!(JXL_DRAWS.load(Ordering::SeqCst), 0);

    // It has no `gimp`: the cached icon fills in, at the side asked.
    let Answer::Ready(filled) = icon_answer(&waiter, &service, Some("gimp"), Some(&gimp), 112)
    else {
        panic!("the catalog has GIMP's icon");
    };
    assert_eq!((filled.width, filled.height), (112, 112));
    assert_eq!(JXL_DRAWS.load(Ordering::SeqCst), 1);
    // No stock name at all: the cached icon alone.
    assert!(matches!(
        icon_answer(&waiter, &service, None, Some(&gimp), 96),
        Answer::Ready(_)
    ));
    // The same name without the cached icons is another key: the letter.
    assert_eq!(waiter.answer(&service, "gimp", 112), Answer::Missing);

    // Neither has it: the letter tile.
    let nowhere = cached("nowhere.jxl", &[64]);
    assert_eq!(
        icon_answer(&waiter, &service, Some("nope"), Some(&nowhere), 112),
        Answer::Missing
    );
    assert_eq!(service.request_icon(None, None, 112), Some(Answer::Missing));
    assert!(service.catalog_refusals().is_empty());
    assert_eq!(service.stats().retried, 0);
}

#[test]
fn a_refused_catalog_icon_is_the_letter_at_once_and_counted() {
    let root = Scratch::new("icons-catalog-refused");
    write_grid(root.path(), 0);
    let catalog = catalog_in(root.path());
    // A 64 px image in the 128 px folder.
    let icons = root
        .path()
        .join("usr/share/swcatalog/icons/archlinux-arch-extra");
    fs::copy(
        icons.join("64x64/vlc_vlc.jxl"),
        icons.join("128x128/vlc_vlc.jxl"),
    )
    .unwrap();
    let service = spawn(
        source(root.path(), "hicolor"),
        with_catalog(hyprnux_icons::render, catalog),
    );
    let waiter = Waiter::on(&service);
    let vlc = cached("vlc_vlc.jxl", &[128]);
    assert_eq!(
        icon_answer(&waiter, &service, Some("vlc"), Some(&vlc), 112),
        Answer::Missing
    );
    // No late miss: never tried again.
    assert_eq!(service.stats().retried, 0);
    assert_eq!(service.catalog_refusals(), [(Refusal::BadHeader, 1)]);
}

#[test]
fn a_late_miss_never_steps_down_to_the_catalog_and_a_late_catalog_icon_is_retried() {
    static DRAWS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
    // Too slow, every time: no verdict on the icon.
    fn never(icon: &ResolvedIcon, _: u32) -> Drawn {
        let jxl = matches!(icon, ResolvedIcon::Jxl(_));
        DRAWS[usize::from(jxl)].fetch_add(1, Ordering::SeqCst);
        Drawn::Late
    }
    let root = Scratch::new("icons-catalog-late");
    write_grid(root.path(), 1);
    let catalog = catalog_in(root.path());
    let service = spawn(source(root.path(), "hicolor"), with_catalog(never, catalog));
    let gimp = cached("gimp_gimp.jxl", &[128]);
    let ask = |name| {
        let mut found = None;
        spin_until("a late miss to run out of tries", || {
            found = service.request_icon(name, Some(&gimp), 112);
            found.is_some()
        });
        found.unwrap()
    };
    // The theme's file came too late: the theme's again, never the catalog.
    assert_eq!(ask(Some("app-0")), Answer::Missing);
    assert_eq!(DRAWS[0].load(Ordering::SeqCst), 1 + LATE_RETRIES as usize);
    assert_eq!(DRAWS[1].load(Ordering::SeqCst), 0);
    // The catalog's came too late: a late miss too, tried again.
    assert_eq!(ask(None), Answer::Missing);
    assert_eq!(DRAWS[1].load(Ordering::SeqCst), 1 + LATE_RETRIES as usize);
    assert_eq!(service.stats().retried, 2 * LATE_RETRIES as u64);
    assert!(service.catalog_refusals().is_empty());
}
