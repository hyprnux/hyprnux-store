//! B12, `built` (contract R9): first [`RealHost::record_step`] (R8: the
//! output folder's `build.json`), then the packages of
//! [`Steps::built`](super::shared::Steps::built) sent; the output folder is
//! kept.

use std::io::Write;
use std::os::fd::AsFd;

use super::RealHost;
use crate::helper::aur::build::Stop;
use crate::helper::aur::protocol::{
    AurHelperMessage, AurReason, AurRefusalCode, Bounded, Built, BuiltPackage,
};

impl<F: AsFd, W: Write> RealHost<'_, F, W> {
    /// B12.
    pub(super) fn built_step(&mut self) -> Result<(), Stop> {
        // Never a `built` for a plan nobody confirmed.
        if self.steps.confirmed.is_none() {
            return Err(Stop::Internal("built before confirm".into()));
        }
        self.record_step()?;
        let built = self.built_message()?;
        self.send(&AurHelperMessage::Built(built))
    }

    /// `built`: every package of [`Steps::built`](super::shared::Steps::built),
    /// in build order. None, more than a line holds, or one filed under
    /// another node is not what a build exports.
    fn built_message(&self) -> Result<Built, Stop> {
        let export = || Stop::refused(AurRefusalCode::BuildFailed, Some(AurReason::Export));
        let mut packages: Vec<BuiltPackage> = Vec::new();
        for node in &self.steps.built {
            for package in &node.packages {
                if package.node != node.node {
                    return Err(export());
                }
                packages.push(package.clone());
            }
        }
        Ok(Built {
            id: self.id.transaction().clone(),
            packages: Bounded::new(packages).map_err(|_| export())?,
        })
    }
}

#[cfg(test)]
mod tests;
