//! Every source's [`Detection`], in the user's source order. Rebuilt when a
//! manager comes or goes; a running job keeps its own `Arc` of its backend,
//! so a rebuild never drops one mid-run.

use std::sync::Arc;

use super::traits::{Action, Backend, Capabilities, Detection, NotOffered};
use crate::ident::SourceId;

#[derive(Debug, Clone, Default)]
pub struct Registry {
    entries: Vec<(SourceId, Detection)>,
}

/// Why a registry is not built: either way the UI could label one source
/// and run another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    /// A present backend filed under another source's id.
    #[error("the {backend} backend was detected as the source {key}")]
    SourceMismatch { key: SourceId, backend: SourceId },
    /// A source detected twice: which one counts would be a guess.
    #[error("the source {0} was detected twice")]
    Duplicate(SourceId),
}

impl Registry {
    /// One entry per source, in the order given. A source given twice is
    /// refused, and a present backend must be filed under its own
    /// [`source`](Backend::source).
    pub fn new(
        detections: impl IntoIterator<Item = (SourceId, Detection)>,
    ) -> Result<Self, RegistryError> {
        let mut entries: Vec<(SourceId, Detection)> = Vec::new();
        for (source, detection) in detections {
            if let Some(backend) = detection.backend() {
                if backend.source() != source {
                    return Err(RegistryError::SourceMismatch {
                        key: source,
                        backend: backend.source(),
                    });
                }
            }
            if entries.iter().any(|(known, _)| *known == source) {
                return Err(RegistryError::Duplicate(source));
            }
            entries.push((source, detection));
        }
        Ok(Self { entries })
    }

    /// The same registry with `source`'s detection replaced by `detection`;
    /// refused as [`Registry::new`] refuses (a backend under another id).
    /// A source it does not hold is not added.
    #[cfg(feature = "net")]
    pub fn replaced(&self, source: SourceId, detection: Detection) -> Result<Self, RegistryError> {
        let mut detection = Some(detection);
        Self::new(self.entries.iter().map(|(known, kept)| {
            let entry = match detection.take_if(|_| *known == source) {
                Some(new) => new,
                None => kept.clone(),
            };
            (*known, entry)
        }))
    }

    pub fn detection(&self, source: SourceId) -> Option<&Detection> {
        self.entries
            .iter()
            .find(|(known, _)| *known == source)
            .map(|(_, detection)| detection)
    }

    pub fn entries(&self) -> impl Iterator<Item = (SourceId, &Detection)> {
        self.entries
            .iter()
            .map(|(source, detection)| (*source, detection))
    }

    /// What `source` offers now; nothing when it is not present.
    pub fn capabilities(&self, source: SourceId) -> Capabilities {
        self.detection(source)
            .map(Detection::capabilities)
            .unwrap_or_default()
    }

    /// The sources that offer `action`, in order.
    pub fn offering(&self, action: Action) -> impl Iterator<Item = SourceId> + '_ {
        self.entries()
            .filter(move |(_, detection)| detection.capabilities().offers(action))
            .map(|(source, _)| source)
    }

    /// The backend behind `source`, for a job to hold, once it is known to
    /// offer `action`.
    pub fn backend_for(
        &self,
        source: SourceId,
        action: Action,
    ) -> Result<Arc<dyn Backend>, NotOffered> {
        let backend = self
            .detection(source)
            .and_then(Detection::backend)
            .ok_or(NotOffered::Unavailable(source))?;
        if !Capabilities::of(backend.as_ref()).offers(action) {
            return Err(NotOffered::Capability {
                source_id: source,
                action,
            });
        }
        Ok(Arc::clone(backend))
    }
}
