//! One screenshot of an app's page, from its catalog address to a bitmap
//! (`net` feature). Iced-free and blocking: it runs on a job
//! thread of its own, never on the UI thread.
//!
//! 1. **Consent first**: nothing is read, not even the cache, unless the
//!    [`ImageConsent`] holds; the request checks it again when it runs.
//! 2. **The cache** (`media/` of the store's cache folder, [`cache`]): a
//!    file named by the sha256 of the address, read back as an untrusted
//!    source under the same caps. A hit sends nothing.
//! 3. **The request**: [`Request::media`] alone (any public https host on
//!    443, the kind's 8 MiB cap counted while reading, 30 s in all,
//!    redirects checked hop by hop), NetworkManager read first through the
//!    window's [`Network`] seam: offline or behind a portal, nothing goes
//!    out.
//! 4. **The decode** ([`decode`]): PNG, JPEG or WebP by their signature
//!    only, under `image::Limits` ([`SIDE_MAX`] a side, [`ALLOC_MAX`] in
//!    all), then scaled down to [`KEPT_SIDE_MAX`] a side at most, so the
//!    window holds a small bitmap. A body is kept in the cache only once it
//!    decoded.
//!
//! Any failure is `None`: the page drops the picture, with no message. No
//! log line here names an address.

pub mod cache;

use std::io::Cursor;
use std::sync::Arc;

use crate::backend::types::CancelToken;
use crate::cache_dir::CacheDir;
use crate::net::consent::ImageConsent;
use crate::net::request::Request;
use crate::net::Outcome;
use crate::sources::updates::Network;
use crate::url::ThirdPartyMediaUrl;

/// The widest and tallest picture decoded.
pub const SIDE_MAX: u32 = 4096;
/// The most the decoder may allocate for one picture.
pub const ALLOC_MAX: u64 = 64 * 1024 * 1024;
/// The largest side of the bitmap the window keeps: a larger picture is
/// scaled down to it, its ratio kept.
pub const KEPT_SIDE_MAX: u32 = 1920;

/// A decoded picture: `width` × `height` RGBA pixels, row by row.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

/// One screenshot to load, with everything its thread needs.
pub struct Job {
    pub url: ThirdPartyMediaUrl,
    pub consent: ImageConsent,
    pub network: Arc<dyn Network + Send + Sync>,
    pub cache: CacheDir,
    pub cancel: CancelToken,
}

impl Job {
    /// The picture, from the cache or the network; `None` for any failure.
    /// Blocking: a job thread only.
    pub fn run(&self) -> Option<Picture> {
        if !self.consent.holds() || self.cancel.is_cancelled() {
            return None;
        }
        let key = cache::key(self.url.url());
        // A cache that cannot be opened is no cache: the picture is still
        // fetched, and nothing is kept.
        let folder = self.cache.open().ok().flatten();
        if let Some(folder) = &folder {
            if let Some(bytes) = cache::read(folder, &key) {
                match decode(&bytes) {
                    Some(picture) => return Some(picture),
                    // Kept but unreadable: dropped, and fetched again.
                    None => cache::remove(folder, &key),
                }
            }
        }
        let snapshot = self.network.read();
        let net = self.network.net(snapshot);
        let request = Request::media(self.url.clone(), &self.consent);
        let response = net.fetch(&request, &self.cancel).ok()?;
        let Outcome::Fresh(body) = response.outcome else {
            return None;
        };
        let picture = decode(body.as_bytes())?;
        if let Some(folder) = &folder {
            // A failed write only costs the next fetch.
            let _ = cache::write(folder, &key, body.as_bytes());
        }
        Some(picture)
    }
}

/// `bytes` as a picture: PNG, JPEG or WebP by their signature (never by
/// what the server said), within [`SIDE_MAX`] and [`ALLOC_MAX`], scaled
/// down to [`KEPT_SIDE_MAX`] a side. `None` for anything else.
pub fn decode(bytes: &[u8]) -> Option<Picture> {
    use image::ImageFormat;
    let format = image::guess_format(bytes).ok()?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(SIDE_MAX);
    limits.max_image_height = Some(SIDE_MAX);
    limits.max_alloc = Some(ALLOC_MAX);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let mut decoded = reader.decode().ok()?;
    if decoded.width() > KEPT_SIDE_MAX || decoded.height() > KEPT_SIDE_MAX {
        decoded = decoded.thumbnail(KEPT_SIDE_MAX, KEPT_SIDE_MAX);
    }
    let rgba = decoded.into_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(Picture {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

#[cfg(test)]
mod tests;
