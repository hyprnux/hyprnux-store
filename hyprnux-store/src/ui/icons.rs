//! App icons in the window: the iced side of `crate::icons`.
//!
//! [`Icons`] owns the service, whose bitmaps become `image::Handle`s once,
//! on the worker that drew them ([`handle`]): a handle is made per cache
//! entry, never per frame, and the renderer keeps one texture for it.
//! [`Icons::app_icon`] is the widget a card draws: the real icon clipped to
//! hyprnux-ui's `app_icon_radius` once it is there, hyprnux-ui's neutral
//! loading tile while it is not (a draw that came too late stays "not yet"
//! while it has tries left), and its initial-letter tile when none exists.
//! All three are `size` px square with the same outline, so the swap
//! moves nothing.
//!
//! **Results reach iced through a subscription**, [`Icons::subscription`]:
//! it registers with the service's `on_change` and turns each wake into
//! one message (and sends one at the start, which closes the gap between
//! the first request and the first poll). Wakes that pile up while the UI is busy are one message,
//! the channel holding a single pending wake. The message changes nothing in
//! the app; running `update` runs `view` again, which asks the service for
//! its icons again and finds them in the cache. Neither `update` nor
//! `view` waits on a file or a drawing.

use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use hyprnux_icons::Bitmap;
use hyprnux_ui::components::{
    app_icon_fallback, app_icon_fill, app_icon_initial, app_icon_loading, BandInk,
};
use hyprnux_ui::contrast::{composite, contrast_ratio};
use hyprnux_ui::theme::HyprnuxTheme;
use hyprnux_ui::tint::{self, Tint};
use hyprnux_ui::tokens::app_icon_radius;
use hyprnux_ui::tokens::tint::BAND_SECONDARY_ALPHA;
use iced::futures::channel::mpsc;
use iced::futures::{SinkExt, Stream, StreamExt};
use iced::widget::image;
use iced::{Color, ContentFit, Element, Subscription};

use crate::catalog::appstream::CachedIcons;
use crate::icons::{Answer, CatalogIcons, IconDirs, IconService, MAX_SIZE};

/// Bitmaps are drawn at this many pixels per logical pixel, as hyprnux-
/// settings draws its icons (twice, for a HiDPI screen): at scale 1 the
/// renderer scales them down. One bitmap per logical size keeps the cache
/// at one entry per card.
pub const HIDPI: f32 = 2.0;

/// What a cache entry holds: the icon as an iced image, its tint in each
/// mode (a feature card's plate) and the inks of a band of that tint (an
/// app page's header). All are made once, on the worker that drew the
/// bitmap ([`drawn`]), so they are bounded by the same eviction as the
/// bitmap and no `view` reads pixels or measures a contrast.
#[derive(Debug, Clone, PartialEq)]
pub struct Drawn {
    handle: image::Handle,
    dark: Tint,
    light: Tint,
    dark_ink: BandInk,
    light_ink: BandInk,
}

impl Drawn {
    /// The tint for `theme`'s mode.
    fn tint(&self, theme: &HyprnuxTheme) -> Tint {
        if theme.is_dark() {
            self.dark
        } else {
            self.light
        }
    }

    /// The band inks of that tint, for `theme`'s mode.
    fn ink(&self, theme: &HyprnuxTheme) -> BandInk {
        if theme.is_dark() {
            self.dark_ink
        } else {
            self.light_ink
        }
    }
}

/// A plain theme in one mode: all a tint reads of the theme (the window's
/// tint and text colour) follows the mode.
pub(super) fn mode_theme(dark: bool) -> HyprnuxTheme {
    let mut theme = HyprnuxTheme::new(false);
    theme.set_dark(dark);
    theme
}

/// The ratio every small line of a band holds on all of it ([`band_inks`]):
/// WCAG AAA, so a caption reads at a glance, not just passes AA.
pub const SMALL_TEXT_CONTRAST: f32 = 7.0;

/// The inks of an app page's band of `tint`: the tint's own ink for the name
/// and the summary, and for its small lines the same ink, faded from
/// `BAND_SECONDARY_ALPHA` only as far as it still holds
/// [`SMALL_TEXT_CONTRAST`] on every colour of the band, else whole. Whole,
/// it holds the tint's `INK_CONTRAST` (4.7:1, `hyprnux-ui`): every line of
/// the band reads at WCAG AA or better, in either theme. Pure: found with
/// the tint, never per frame.
pub fn band_inks(tint: Tint) -> BandInk {
    let holds = |alpha: f32| {
        let ink = Color {
            a: alpha,
            ..tint.ink
        };
        band_colours(tint)
            .all(|under| contrast_ratio(composite(ink, under), under) >= SMALL_TEXT_CONTRAST)
    };
    let from = (BAND_SECONDARY_ALPHA * 100.0).round() as u32;
    let alpha = (from..=100)
        .map(|percent| percent as f32 / 100.0)
        .find(|alpha| holds(*alpha))
        .unwrap_or(1.0);
    BandInk {
        primary: tint.ink,
        secondary: Color {
            a: alpha,
            ..tint.ink
        },
    }
}

/// The colours a band of `tint` shows: eleven steps from its start to its
/// end, blended in sRGB and in linear light (a renderer does one or the
/// other).
pub fn band_colours(tint: Tint) -> impl Iterator<Item = Color> {
    let linear = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let srgb = |c: f32| {
        if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    let (start, end) = (tint.start, tint.end);
    (0..=10).flat_map(move |step| {
        let t = step as f32 / 10.0;
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let through = |a: f32, b: f32| srgb(lerp(linear(a), linear(b)));
        [
            Color::from_rgb(
                lerp(start.r, end.r),
                lerp(start.g, end.g),
                lerp(start.b, end.b),
            ),
            Color::from_rgb(
                through(start.r, end.r),
                through(start.g, end.g),
                through(start.b, end.b),
            ),
        ]
    })
}

/// The band behind an icon with no colour of its own (still loading, or a
/// tile with no letter): the window's neutral tint, which goes with any
/// icon, and its inks, found once per mode.
fn neutral_band(theme: &HyprnuxTheme) -> (Tint, BandInk) {
    static DARK: OnceLock<(Tint, BandInk)> = OnceLock::new();
    static LIGHT: OnceLock<(Tint, BandInk)> = OnceLock::new();
    let (cell, dark) = if theme.is_dark() {
        (&DARK, true)
    } else {
        (&LIGHT, false)
    };
    *cell.get_or_init(|| {
        let tint = tint::neutral(&mode_theme(dark));
        (tint, band_inks(tint))
    })
}

/// The band behind a letter tile of colour `fill`: the tint of that colour,
/// as an icon of it would have, and its inks. Found once per colour and
/// mode: a tile has one of a few colours (`APP_ICON_HUES`, per mode and
/// legibility), so the list stays short.
fn tile_band(fill: Color, theme: &HyprnuxTheme) -> (Tint, BandInk) {
    type Found = Vec<(([u8; 4], bool), (Tint, BandInk))>;
    static FOUND: Mutex<Found> = Mutex::new(Vec::new());
    let key = (fill.into_rgba8(), theme.is_dark());
    let mut found = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, band)) = found.iter().find(|(seen, _)| *seen == key) {
        return *band;
    }
    let [r, g, b, _] = key.0;
    let tint = tint::tint_from_rgba(&[r, g, b, 255], 1, 1, &mode_theme(key.1));
    let band = (tint, band_inks(tint));
    found.push((key, band));
    band
}

/// The band behind the icon `look` shows for the app `name`: always the
/// colour of what is drawn. The icon's own tint once it is drawn; the
/// letter tile's own colour when the app has none; the neutral tint while
/// it loads or for a tile with no letter.
fn band_for(look: &Look, name: &str, theme: &HyprnuxTheme) -> (Tint, BandInk) {
    match look {
        Look::Icon(drawn) => (drawn.tint(theme), drawn.ink(theme)),
        Look::Fallback if app_icon_initial(name).is_some() => {
            tile_band(app_icon_fill(name, theme), theme)
        }
        Look::Fallback | Look::Loading => neutral_band(theme),
    }
}

/// A bitmap as a cache entry: an iced image, its tints and their band
/// inks, made once per entry. A tint depends on the theme's mode alone,
/// so all are found here and a theme change has nothing to forget.
fn drawn(bitmap: Bitmap) -> Drawn {
    let tint_for = |dark| {
        let theme = mode_theme(dark);
        let tint = tint::tint_from_rgba(&bitmap.rgba, bitmap.width, bitmap.height, &theme);
        (tint, band_inks(tint))
    };
    let (dark, dark_ink) = tint_for(true);
    let (light, light_ink) = tint_for(false);
    Drawn {
        dark,
        light,
        dark_ink,
        light_ink,
        handle: image::Handle::from_rgba(bitmap.width, bitmap.height, bitmap.rgba),
    }
}

/// The pixel side of the bitmap for a `size` logical px icon; `None` for a
/// size that is not a positive number.
fn pixels(size: f32) -> Option<u32> {
    (size.is_finite() && size > 0.0).then(|| (size * HIDPI).ceil().min(MAX_SIZE as f32) as u32)
}

/// What an icon shows as.
#[derive(Debug, PartialEq)]
enum Look {
    /// The real icon.
    Icon(Box<Drawn>),
    /// Still being found or drawn, or waiting for another try.
    Loading,
    /// None exists (or the app names none).
    Fallback,
}

/// The look for the service's answer to a request (`None`: not yet).
fn look(answer: Option<Answer<Drawn>>) -> Look {
    match answer {
        Some(Answer::Ready(drawn)) => Look::Icon(Box::new(drawn)),
        Some(Answer::Missing) => Look::Fallback,
        None => Look::Loading,
    }
}

/// `look` drawn `size` px square: the icon clipped to its outline, the
/// loading tile, or the letter tile of `display_name`.
fn draw<'a, Message: 'a>(
    look: Look,
    display_name: &str,
    size: f32,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    match look {
        Look::Icon(drawn) => image(drawn.handle)
            .width(size)
            .height(size)
            .content_fit(ContentFit::Cover)
            .border_radius(app_icon_radius(size))
            .into(),
        Look::Loading => app_icon_loading(size, theme),
        Look::Fallback => app_icon_fallback(display_name, size, theme),
    }
}

/// The app's icons: the service and the folders it reads.
pub struct Icons {
    service: Arc<IconService<Drawn>>,
    dirs: IconDirs,
}

impl Icons {
    /// Starts the service for icon theme `theme`, with the folders of this
    /// process's environment, and `catalog` for the apps the theme has no
    /// file for.
    pub fn new(theme: &str, catalog: CatalogIcons) -> Self {
        let dirs = IconDirs::from_env();
        let service = Arc::new(IconService::spawn(dirs.source(theme), catalog, drawn));
        Self::with(service, dirs)
    }

    fn with(service: Arc<IconService<Drawn>>, dirs: IconDirs) -> Self {
        Self { service, dirs }
    }

    /// Icons over the sandbox folder `root` alone, for the view tests: no
    /// real icon folder is read.
    #[cfg(test)]
    pub fn sandboxed(root: &std::path::Path) -> Self {
        let dirs = IconDirs {
            home: None,
            data_home: root.to_path_buf(),
            data_dirs: Vec::new(),
            pixmaps: Vec::new(),
        };
        let service = Arc::new(IconService::spawn(
            dirs.source("hicolor"),
            CatalogIcons::none(),
            drawn,
        ));
        Self::with(service, dirs)
    }

    /// Reads icons from theme `theme` from now on.
    pub fn set_theme(&self, theme: &str) {
        self.service.set_source(self.dirs.source(theme));
    }

    /// The icon of an app named `display_name` whose desktop entry says
    /// `icon_name` (`Icon=`), else its catalog's `cached` icon, `size`
    /// logical px square, or what stands in for it. Asks the service, which
    /// never blocks: call it from `view`.
    pub fn app_icon<'a, Message: 'a>(
        &self,
        display_name: &str,
        icon_name: Option<&str>,
        cached: Option<&Arc<CachedIcons>>,
        size: f32,
        theme: &HyprnuxTheme,
    ) -> Element<'a, Message> {
        self.app_icon_tinted(display_name, icon_name, cached, size, theme)
            .0
    }

    /// [`Self::app_icon`] with the tint of the icon's own colour, for a
    /// plate behind it. `None` while the icon is not there or when it has
    /// none: the plate takes the window's neutral tint then.
    pub fn app_icon_tinted<'a, Message: 'a>(
        &self,
        display_name: &str,
        icon_name: Option<&str>,
        cached: Option<&Arc<CachedIcons>>,
        size: f32,
        theme: &HyprnuxTheme,
    ) -> (Element<'a, Message>, Option<Tint>) {
        let (size, look) = self.look_of(icon_name, cached, size);
        let tint = match &look {
            Look::Icon(drawn) => Some(drawn.tint(theme)),
            Look::Loading | Look::Fallback => None,
        };
        (draw(look, display_name, size, theme), tint)
    }

    /// [`Self::app_icon`] with the band behind it (an app page's header):
    /// the colour of the icon shown ([`band_for`]) and the inks that read
    /// on it ([`band_inks`]). Found once, with the tint: nothing is measured
    /// per frame.
    pub fn app_icon_banded<'a, Message: 'a>(
        &self,
        display_name: &str,
        icon_name: Option<&str>,
        cached: Option<&Arc<CachedIcons>>,
        size: f32,
        theme: &HyprnuxTheme,
    ) -> (Element<'a, Message>, Tint, BandInk) {
        let (size, look) = self.look_of(icon_name, cached, size);
        let (tint, inks) = band_for(&look, display_name, theme);
        (draw(look, display_name, size, theme), tint, inks)
    }

    /// What the icon `icon_name` (else `cached`) shows as at `size`, and
    /// that size made drawable: a size that is no size draws nothing,
    /// rather than laying out NaN.
    fn look_of(
        &self,
        icon_name: Option<&str>,
        cached: Option<&Arc<CachedIcons>>,
        size: f32,
    ) -> (f32, Look) {
        let size = if size.is_finite() { size.max(0.0) } else { 0.0 };
        let answer = match pixels(size) {
            Some(side) => self.service.request_icon(icon_name, cached, side),
            None => Some(Answer::Missing),
        };
        (size, look(answer))
    }

    /// One `()` whenever the service has news (an icon arrived, the
    /// folders changed): the app maps it to a message that re-runs `view`.
    pub fn subscription(&self) -> Subscription<()> {
        Subscription::run_with(Feed(Arc::clone(&self.service)), |feed| {
            wake_stream(Arc::clone(&feed.0))
        })
    }
}

/// The service's news as a stream of `()`. It starts with one: an icon
/// that arrived before the stream was polled woke nobody, and the view,
/// run again, finds it.
fn wake_stream(service: Arc<IconService<Drawn>>) -> impl Stream<Item = ()> {
    iced::stream::channel(1, |mut output: mpsc::Sender<()>| async move {
        let (wake, mut woken) = mpsc::channel::<()>(1);
        let wake = Mutex::new(wake);
        // From a worker's thread: one pending wake is enough, a full
        // channel (or a gone subscription) is no error.
        service.on_change(move || {
            let _ = wake
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .try_send(());
        });
        if output.send(()).await.is_ok() {
            while woken.next().await.is_some() {
                if output.send(()).await.is_err() {
                    break;
                }
            }
        }
        // Park rather than end: an ended subscription is started again,
        // the same way.
        std::future::pending::<()>().await;
    })
}

/// The subscription's identity: the service it follows.
struct Feed(Arc<IconService<Drawn>>);

impl Hash for Feed {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::Duration;

    use iced::futures::executor::block_on;
    use iced::Length;

    use super::*;
    use crate::test_support::Scratch;

    /// Icons over a sandbox folder with one SVG icon, `known`.
    fn icons_in(root: &Path) -> Icons {
        let scalable = root.join("icons/hicolor/scalable/apps");
        std::fs::create_dir_all(&scalable).unwrap();
        std::fs::write(
            root.join("icons/hicolor/index.theme"),
            "[Icon Theme]\nDirectories=scalable/apps\n\
             [scalable/apps]\nSize=64\nType=Scalable\nMinSize=8\nMaxSize=512\n",
        )
        .unwrap();
        std::fs::write(
            scalable.join("known.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\">\
             <rect width=\"16\" height=\"16\" fill=\"red\"/></svg>",
        )
        .unwrap();
        Icons::sandboxed(root)
    }

    #[test]
    fn the_bitmap_side_is_the_logical_size_times_the_scale() {
        assert_eq!(pixels(48.0), Some(96));
        assert_eq!(pixels(20.5), Some(41));
        assert_eq!(pixels(10_000.0), Some(MAX_SIZE));
        for no_size in [0.0, -4.0, f32::NAN, f32::INFINITY] {
            assert_eq!(pixels(no_size), None, "{no_size}");
        }
    }

    #[test]
    fn an_answer_picks_the_icon_the_tile_or_the_fallback() {
        let icon = drawn(Bitmap {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
        });
        assert_eq!(
            look(Some(Answer::Ready(icon.clone()))),
            Look::Icon(Box::new(icon))
        );
        assert_eq!(look(None), Look::Loading);
        assert_eq!(look(Some(Answer::Missing)), Look::Fallback);
    }

    #[test]
    fn a_handle_is_made_once_per_cache_entry() {
        let root = Scratch::new("ui-icons-handle");
        let icons = icons_in(root.path());
        let (wake, woken) = mpsc::channel();
        icons.service.on_change(move || {
            let _ = wake.send(());
        });
        let mut first = None;
        while first.is_none() {
            first = icons.service.request("known", 96);
            if first.is_none() {
                woken.recv_timeout(Duration::from_secs(30)).expect("drawn");
            }
        }
        // A new `Handle` has a new id and would be a new texture: the same
        // one comes back every time.
        for _ in 0..10 {
            assert_eq!(icons.service.request("known", 96), first);
        }
        assert!(matches!(first, Some(Answer::Ready(_))));
    }

    #[test]
    fn a_cache_entry_carries_the_tint_of_its_pixels_in_each_mode() {
        let red = |width: u32| Bitmap {
            width,
            height: width,
            rgba: [200, 30, 30, 255].repeat((width * width) as usize),
        };
        let entry = drawn(red(8));
        for dark in [true, false] {
            let theme = mode_theme(dark);
            let rgba = red(8).rgba;
            assert_eq!(
                entry.tint(&theme),
                tint::tint_from_rgba(&rgba, 8, 8, &theme)
            );
        }
        // The two modes do not share one tint, or a theme change would show
        // the other mode's plate.
        assert_ne!(entry.dark, entry.light);
    }

    /// The band inks are found with the tint, once per entry,
    /// and the app page reads them from the entry (no `band_ink` in `view`).
    #[test]
    fn a_cache_entry_carries_the_band_ink_of_its_tint_in_each_mode() {
        let rgba = [200, 30, 30, 255].repeat(64);
        let entry = drawn(Bitmap {
            width: 8,
            height: 8,
            rgba,
        });
        for dark in [true, false] {
            let theme = mode_theme(dark);
            assert_eq!(
                entry.ink(&theme),
                band_inks(entry.tint(&theme)),
                "dark={dark}"
            );
        }
        assert_ne!(entry.dark_ink, entry.light_ink, "one ink per mode");
    }

    #[test]
    fn the_neutral_band_is_the_window_neutral_one_in_each_mode() {
        for dark in [true, false] {
            let theme = mode_theme(dark);
            let neutral = tint::neutral(&theme);
            assert_eq!(
                neutral_band(&theme),
                (neutral, band_inks(neutral)),
                "dark={dark}"
            );
            // The same value on every call: found once.
            assert_eq!(neutral_band(&theme), neutral_band(&theme));
        }
    }

    /// The hue of `colour`, in turns (0 red, 1/3 green, 2/3 blue).
    fn hue(colour: Color) -> f32 {
        let (r, g, b) = (colour.r, colour.g, colour.b);
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let chroma = max - min;
        assert!(chroma > 0.02, "{colour:?} has no hue");
        let sector = if max == r {
            ((g - b) / chroma).rem_euclid(6.0)
        } else if max == g {
            (b - r) / chroma + 2.0
        } else {
            (r - g) / chroma + 4.0
        };
        sector / 6.0
    }

    /// How far apart two hues are, in turns (0 to 1/2).
    fn hue_gap(a: f32, b: f32) -> f32 {
        let gap = (a - b).rem_euclid(1.0);
        gap.min(1.0 - gap)
    }

    /// The band behind an app page's icon is always the colour of
    /// the icon shown: its own once drawn, the letter tile's own when the
    /// app has none (never another colour, such as its category's), and
    /// the neutral one while it loads or for a tile with no letter.
    #[test]
    fn the_band_takes_the_colour_of_the_icon_shown() {
        let blue = drawn(Bitmap {
            width: 4,
            height: 4,
            rgba: [40, 90, 220, 255].repeat(16),
        });
        for dark in [true, false] {
            let theme = mode_theme(dark);
            let icon = Look::Icon(Box::new(blue.clone()));
            assert_eq!(
                band_for(&icon, "Drawing", &theme),
                (blue.tint(&theme), blue.ink(&theme)),
                "dark={dark}"
            );
            for name in ["Drawing", "GIMP", "inkscape", "Éditeur"] {
                let fill = app_icon_fill(name, &theme);
                let (band, inks) = band_for(&Look::Fallback, name, &theme);
                let gap = hue_gap(hue(band.start), hue(fill));
                assert!(gap < 0.03, "dark={dark} {name}: band hue off by {gap}");
                assert_eq!(inks, band_inks(band), "dark={dark} {name}");
                // Found once: the same band on every call.
                assert_eq!(band_for(&Look::Fallback, name, &theme), (band, inks));
            }
            let neutral = neutral_band(&theme);
            assert_eq!(band_for(&Look::Loading, "Drawing", &theme), neutral);
            for no_letter in ["", "  ", "🎨", "…"] {
                assert_eq!(
                    band_for(&Look::Fallback, no_letter, &theme),
                    neutral,
                    "dark={dark} {no_letter:?}"
                );
            }
        }
    }

    /// Every line of a band reads on all of it, in both themes:
    /// the name and summary at the tint's ink, the small lines at 7:1 where
    /// a faded ink holds it and at the whole ink otherwise, never under
    /// WCAG AA (4.5:1). Over the icon colours of the hue wheel, the letter
    /// tiles' colours and the neutral band.
    #[test]
    fn every_ink_of_a_band_holds_aa_on_all_of_it_and_small_lines_aaa_where_they_can() {
        use hyprnux_ui::tokens::APP_ICON_HUES;
        // The hue wheel at four strengths, as HSV.
        let hsv = |h: f32, s: f32, v: f32| {
            let f = (h * 6.0).fract();
            let (p, q, t) = (v * (1.0 - s), v * (1.0 - f * s), v * (1.0 - (1.0 - f) * s));
            let (r, g, b) = match (h * 6.0) as u32 % 6 {
                0 => (v, t, p),
                1 => (q, v, p),
                2 => (p, v, t),
                3 => (p, q, v),
                4 => (t, p, v),
                _ => (v, p, q),
            };
            [r, g, b].map(|c| (c * 255.0).round() as u8)
        };
        let mut colours: Vec<[u8; 3]> = Vec::new();
        for hue in 0..12 {
            for (s, v) in [(0.9, 0.95), (0.8, 0.6), (0.5, 0.3), (0.35, 0.95)] {
                colours.push(hsv(hue as f32 / 12.0, s, v));
            }
        }
        colours.extend([[0, 0, 0], [128, 128, 128], [255, 255, 255], [250, 240, 120]]);
        for dark in [true, false] {
            let theme = mode_theme(dark);
            let mut tints: Vec<Tint> = colours
                .iter()
                .map(|[r, g, b]| tint::tint_from_rgba(&[*r, *g, *b, 255], 1, 1, &theme))
                .collect();
            tints.extend(APP_ICON_HUES.iter().map(|hue| tile_band(*hue, &theme).0));
            tints.push(neutral_band(&theme).0);
            for tint in tints {
                let inks = band_inks(tint);
                let worst = |ink: Color| {
                    band_colours(tint)
                        .map(|under| contrast_ratio(composite(ink, under), under))
                        .fold(f32::INFINITY, f32::min)
                };
                let (primary, secondary) = (worst(inks.primary), worst(inks.secondary));
                assert!(primary >= 4.5, "dark={dark} {tint:?}: name {primary}");
                assert!(secondary >= 4.5, "dark={dark} {tint:?}: small {secondary}");
                assert!(
                    secondary >= SMALL_TEXT_CONTRAST || inks.secondary == inks.primary,
                    "dark={dark} {tint:?}: a faded small line at {secondary}"
                );
            }
        }
    }

    #[test]
    fn a_drawn_icon_reports_its_entrys_tint_and_a_missing_one_none() {
        let root = Scratch::new("ui-icons-tint");
        let icons = icons_in(root.path());
        let (wake, woken) = mpsc::channel();
        icons.service.on_change(move || {
            let _ = wake.send(());
        });
        let tint_of = |name: &str, theme: &HyprnuxTheme| {
            icons
                .app_icon_tinted::<()>("Known", Some(name), None, 48.0, theme)
                .1
        };
        let dark = mode_theme(true);
        let light = mode_theme(false);
        assert_eq!(tint_of("known", &dark), None, "not drawn yet: no tint");
        let entry = loop {
            if let Some(Answer::Ready(entry)) = icons.service.request("known", 96) {
                break entry;
            }
            woken.recv_timeout(Duration::from_secs(30)).expect("drawn");
        };
        assert_eq!(tint_of("known", &dark), Some(entry.dark));
        assert_eq!(tint_of("known", &light), Some(entry.light));
        assert_eq!(tint_of("nope", &dark), None, "no icon: no tint");
        // The band is the entry's own once drawn, the letter tile's when
        // there is none.
        let band_of = |name: &str, theme: &HyprnuxTheme| {
            let (_, tint, inks) =
                icons.app_icon_banded::<()>("Known", Some(name), None, 48.0, theme);
            (tint, inks)
        };
        assert_eq!(band_of("known", &dark), (entry.dark, entry.dark_ink));
        assert_eq!(band_of("known", &light), (entry.light, entry.light_ink));
        while matches!(icons.look_of(Some("nope"), None, 48.0).1, Look::Loading) {
            woken
                .recv_timeout(Duration::from_secs(30))
                .expect("known missing");
        }
        for theme in [&dark, &light] {
            assert_eq!(
                band_of("nope", theme),
                tile_band(app_icon_fill("Known", theme), theme)
            );
        }
    }

    #[test]
    fn the_three_looks_are_the_same_size() {
        let root = Scratch::new("ui-icons-looks");
        let icons = icons_in(root.path());
        let theme = HyprnuxTheme::new(true);
        let fixed = |element: Element<'_, ()>| {
            let size = element.as_widget().size();
            (size.width, size.height)
        };
        let square = (Length::Fixed(48.0), Length::Fixed(48.0));
        // No `Icon=`: the app's tile at once. A size that is no size is
        // an empty one.
        assert_eq!(
            fixed(icons.app_icon("Known", None, None, 48.0, &theme)),
            square
        );
        let nothing = (Length::Fixed(0.0), Length::Fixed(0.0));
        for no_size in [f32::NAN, f32::INFINITY, -3.0] {
            assert_eq!(
                fixed(icons.app_icon("Known", Some("known"), None, no_size, &theme)),
                nothing
            );
        }
        // Loading, and (once drawn) the icon itself.
        assert_eq!(
            fixed(icons.app_icon("Known", Some("known"), None, 48.0, &theme)),
            square
        );
        let (wake, woken) = mpsc::channel();
        icons.service.on_change(move || {
            let _ = wake.send(());
        });
        while icons.service.request("known", 96).is_none() {
            woken.recv_timeout(Duration::from_secs(30)).expect("drawn");
        }
        assert_eq!(
            fixed(icons.app_icon("Known", Some("known"), None, 48.0, &theme)),
            square
        );
        // And one that does not exist: the fallback tile.
        assert_eq!(
            fixed(icons.app_icon("Nope", Some("nope"), None, 48.0, &theme)),
            square
        );
    }

    #[test]
    fn the_stream_wakes_at_the_start_and_for_each_news() {
        let root = Scratch::new("ui-icons-stream");
        let icons = icons_in(root.path());
        let service = Arc::clone(&icons.service);
        // The service wakes its notifier when its watch is armed: wait for
        // that, so nothing but the stream's own start can wake it below.
        let (armed, hear_armed) = mpsc::channel();
        service.on_change(move || {
            let _ = armed.send(());
        });
        while service.watches_armed() == 0 {
            hear_armed
                .recv_timeout(Duration::from_secs(30))
                .expect("the watch is armed");
        }
        let (news, heard) = mpsc::channel();
        // Its own thread: a stream that never wakes fails the test by the
        // timeout instead of hanging it.
        std::thread::spawn(move || {
            block_on(async {
                let mut stream = Box::pin(wake_stream(Arc::clone(&service)));
                while stream.next().await.is_some() {
                    if news.send(()).is_err() {
                        break;
                    }
                }
            });
        });
        let guard = Duration::from_secs(30);
        heard.recv_timeout(guard).expect("the start wake");
        // Registered by the time the first wake came out: a change now is
        // heard.
        icons.set_theme("Other");
        heard.recv_timeout(guard).expect("a change wakes it");
    }
}
