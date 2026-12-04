//! The proofs a request of a gated kind needs. A screenshot or Hyprnux
//! picture request is built only with an [`ImageConsent`], the AUR's
//! metadata archive only with an [`AurBrowse`] (`sources.aur.browse`: the
//! AUR shown in search, read only), any other AUR request only with an
//! [`AurEnabled`]; all are made here, from the settings, and hold a live
//! cell that the fetch reads again when the request runs, so a request
//! queued before the person switched it off is refused.
//!
//! The administrator's locks are already applied in
//! [`EffectiveConfig`]: a locked `off` reads as `off`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::config::{EffectiveConfig, RemoteImages};

/// The person's answer to "show pictures from the internet?", once asked:
/// the app page's « Afficher les images » records `Yes` for the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageAnswer {
    Yes,
    // Kept for its specified caller (architecture §5): the first launch's
    // question, which can answer no.
    #[cfg_attr(not(test), allow(dead_code))]
    No,
}

/// Whether pictures may come from the internet: `on`, or `ask` with a
/// recorded yes.
pub fn images_allowed(remote: RemoteImages, recorded: Option<ImageAnswer>) -> bool {
    match remote {
        RemoteImages::On => true,
        RemoteImages::Off => false,
        RemoteImages::Ask => recorded == Some(ImageAnswer::Yes),
    }
}

/// Proof that pictures may come from the internet, rechecked at fetch.
#[derive(Debug, Clone)]
pub struct ImageConsent(Arc<AtomicBool>);

/// Proof that the AUR is on (off by default), rechecked at fetch.
#[derive(Debug, Clone)]
pub struct AurEnabled(Arc<AtomicBool>);

/// Proof that the AUR's apps may be shown in search (off by default),
/// rechecked at fetch. It allows the metadata archive alone: nothing that
/// builds, installs or updates.
#[derive(Debug, Clone)]
pub struct AurBrowse(Arc<AtomicBool>);

impl ImageConsent {
    pub(crate) fn holds(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl AurEnabled {
    pub(crate) fn holds(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl AurBrowse {
    pub(crate) fn holds(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// The live cells, one per gate, updated by the settings follower.
#[derive(Debug, Clone, Default)]
pub struct ConsentCells {
    images: Arc<AtomicBool>,
    aur: Arc<AtomicBool>,
    aur_browse: Arc<AtomicBool>,
}

// Kept for its specified caller (architecture §5): the image and AUR settings follower.
#[cfg_attr(not(test), allow(dead_code))]
impl ConsentCells {
    /// Every gate closed until the first [`update`](Self::update).
    pub fn new() -> Self {
        Self::default()
    }

    /// From the settings in force and the recorded image answer.
    pub fn update(&self, config: &EffectiveConfig, recorded: Option<ImageAnswer>) {
        self.images.store(
            images_allowed(config.config.images.remote, recorded),
            Ordering::Release,
        );
        self.aur
            .store(config.config.sources.aur.enabled, Ordering::Release);
        self.aur_browse
            .store(config.config.sources.aur.browse, Ordering::Release);
    }

    pub fn image_consent(&self) -> Option<ImageConsent> {
        self.images
            .load(Ordering::Acquire)
            .then(|| ImageConsent(self.images.clone()))
    }

    pub fn aur_enabled(&self) -> Option<AurEnabled> {
        self.aur
            .load(Ordering::Acquire)
            .then(|| AurEnabled(self.aur.clone()))
    }

    pub fn aur_browse(&self) -> Option<AurBrowse> {
        self.aur_browse
            .load(Ordering::Acquire)
            .then(|| AurBrowse(self.aur_browse.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LockState, Problems, StoreConfig};

    fn config(remote: RemoteImages, aur: bool) -> EffectiveConfig {
        let mut config = StoreConfig::default();
        config.images.remote = remote;
        config.sources.aur.enabled = aur;
        EffectiveConfig {
            config,
            locks: LockState::Free,
            problems: Problems::default(),
        }
    }

    #[test]
    fn images_follow_the_setting_and_the_recorded_answer() {
        assert!(images_allowed(RemoteImages::On, None));
        assert!(images_allowed(RemoteImages::On, Some(ImageAnswer::No)));
        assert!(!images_allowed(RemoteImages::Off, Some(ImageAnswer::Yes)));
        assert!(!images_allowed(RemoteImages::Ask, None));
        assert!(!images_allowed(RemoteImages::Ask, Some(ImageAnswer::No)));
        assert!(images_allowed(RemoteImages::Ask, Some(ImageAnswer::Yes)));
    }

    #[test]
    fn closed_until_the_settings_are_known() {
        let cells = ConsentCells::new();
        assert!(cells.image_consent().is_none());
        assert!(cells.aur_enabled().is_none());
        assert!(cells.aur_browse().is_none());
    }

    #[test]
    fn the_defaults_give_no_proof() {
        let cells = ConsentCells::new();
        cells.update(&config(RemoteImages::Ask, false), None);
        assert!(cells.image_consent().is_none());
        assert!(cells.aur_enabled().is_none());
        assert!(cells.aur_browse().is_none());
    }

    #[test]
    fn showing_the_aur_is_its_own_gate() {
        let cells = ConsentCells::new();
        let mut browse = config(RemoteImages::Off, false);
        browse.config.sources.aur.browse = true;
        cells.update(&browse, None);
        let proof = cells.aur_browse().expect("on gives a proof");
        assert!(proof.holds());
        // Showing the AUR never stands for building from it.
        assert!(cells.aur_enabled().is_none());
        cells.update(&config(RemoteImages::Off, true), None);
        assert!(!proof.holds(), "switched off, the proof no longer holds");
        assert!(cells.aur_browse().is_none());
    }

    #[test]
    fn a_proof_made_before_a_switch_off_no_longer_holds() {
        let cells = ConsentCells::new();
        cells.update(&config(RemoteImages::On, true), None);
        let images = cells.image_consent().expect("on gives a proof");
        let aur = cells.aur_enabled().expect("on gives a proof");
        assert!(images.holds() && aur.holds());
        // A locked off reads as off in the effective settings.
        cells.update(&config(RemoteImages::Off, false), None);
        assert!(!images.holds() && !aur.holds());
        assert!(cells.image_consent().is_none());
        cells.update(&config(RemoteImages::Ask, false), Some(ImageAnswer::Yes));
        assert!(images.holds());
    }
}
