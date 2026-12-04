//! B5, the announce (contract R4): the checker's `srcinfo` mode on the
//! node's reviewed `.SRCINFO` ([`Checks::srcinfo`](super::super::checks::Checks::srcinfo),
//! which applies the source rules that need only the answer), then the
//! rules that need the request (section 9.4):
//!
//! - `pkgbase` is the request's base for the node (`base_mismatch`);
//! - the recipe builds here unless the person chose to try anyway
//!   (`architecture`), and `ignore_arch` on one that builds here is a
//!   request the app should not have sent (`request`);
//! - each local source is a file of the reviewed recipe (`not_in_recipe`),
//!   and no download is saved under a recipe file's name
//!   (`unsupported_source`);
//! - at most [`GIT_SOURCES_MAX`] git sources in the whole build
//!   (`too_many_sources`);
//! - no package name is protected (`protected`, route `other_repository`),
//!   the early check: the built packages are checked again at B11;
//! - each file an `install` names is a file of the reviewed recipe
//!   (`install_script_unreviewed`) and text, UTF-8 with no NUL
//!   (`install_script_not_text`): the script pacman runs as root is one
//!   the person could read.
//!
//! Every refusal names the node. On success it sets
//! [`Steps::announced`](super::shared::Steps::announced) for the node.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::fd::AsFd;

use rustix::fs::{openat, Mode, OFlags};
use sha2::{Digest, Sha256};

use super::shared::{Announced, AnnouncedKind};
use super::RealHost;
use crate::aurcheck::answer::is_text;
use crate::helper::aur::build::ingest::RECIPE_DIR;
use crate::helper::aur::build::Stop;
use crate::helper::aur::protocol::{AurDetail, AurReason, AurRefusal, AurRefusalCode, NodeIndex};
use crate::helper::protected::ProtectedList;
use crate::helper::protocol::Route;
use crate::helper::root::open_dir_at;
use crate::ident::Sha256Hex;

/// The most git sources of one build (section 9.4).
pub const GIT_SOURCES_MAX: usize = 16;

/// The reviewed `.SRCINFO`'s name in the recipe.
const SRCINFO: &str = ".SRCINFO";

/// `stop`, naming `node` when it is a refusal that names none.
fn at_node(stop: Stop, node: NodeIndex) -> Stop {
    match stop {
        Stop::Refused(mut refusal) => {
            if refusal.detail.node.is_none() {
                refusal.detail.node = u32::try_from(node.get()).ok();
            }
            Stop::Refused(refusal)
        }
        other => other,
    }
}

fn refused(code: AurRefusalCode, reason: Option<AurReason>, source: Option<usize>) -> Stop {
    Stop::Refused(Box::new(AurRefusal {
        code,
        detail: AurDetail {
            reason,
            source: source.and_then(|index| u32::try_from(index).ok()),
            ..AurDetail::default()
        },
    }))
}

impl<F: AsFd, W: Write> RealHost<'_, F, W> {
    /// B5, one node.
    pub(super) fn announce_step(&mut self, node: NodeIndex) -> Result<Announced, Stop> {
        let n = node.get();
        if self.steps.announced.contains_key(&n) {
            return Err(Stop::Internal(format!("node {n} announced twice")));
        }
        let announced = self.announce(node).map_err(|stop| at_node(stop, node))?;
        self.steps.announced.insert(n, announced.clone());
        Ok(announced)
    }

    fn announce(&mut self, node: NodeIndex) -> Result<Announced, Stop> {
        let n = node.get();
        let bytes = self.reviewed_srcinfo(node)?;
        let announced = self.checks.srcinfo(node, &bytes)?;
        let built = self
            .nodes
            .get(n)
            .ok_or_else(|| Stop::Internal(format!("no node {n}")))?;
        if announced.base != built.base {
            return Err(Stop::check(AurReason::BaseMismatch));
        }
        match (announced.builds_here, built.ignore_arch) {
            (false, false) => return Err(Stop::check(AurReason::Architecture)),
            (true, true) => return Err(refused(AurRefusalCode::Request, None, None)),
            _ => {}
        }
        let in_recipe = |name: &str| built.files.iter().any(|file| file.name.as_str() == name);
        for source in &announced.sources {
            let at = Some(source.index);
            match &source.kind {
                AnnouncedKind::Local { name } if !in_recipe(name.as_str()) => {
                    return Err(refused(
                        AurRefusalCode::BuildCheck,
                        Some(AurReason::NotInRecipe),
                        at,
                    ));
                }
                AnnouncedKind::File { name, .. } | AnnouncedKind::Git { name, .. }
                    if in_recipe(name.as_str()) =>
                {
                    return Err(refused(
                        AurRefusalCode::BuildCheck,
                        Some(AurReason::UnsupportedSource),
                        at,
                    ));
                }
                _ => {}
            }
        }
        for install in &announced.installs {
            if !in_recipe(install.file.as_str()) {
                return Err(Stop::check(AurReason::InstallScriptUnreviewed));
            }
        }
        for install in &announced.installs {
            let bytes = self.reviewed_file(node, install.file.as_str())?;
            if !is_text(&bytes) {
                return Err(Stop::check(AurReason::InstallScriptNotText));
            }
        }
        let git = |announced: &Announced| {
            announced
                .sources
                .iter()
                .filter(|source| matches!(source.kind, AnnouncedKind::Git { .. }))
                .count()
        };
        let before: usize = self.steps.announced.values().map(git).sum();
        if before + git(&announced) > GIT_SOURCES_MAX {
            return Err(Stop::check(AurReason::TooManySources));
        }
        let list = ProtectedList::load(self.root).map_err(|why| {
            eprintln!("{}: the protected list: {why}", super::PROGRAM);
            Stop::refused(
                AurRefusalCode::UnsafeInstall,
                Some(AurReason::ProtectedList),
            )
        })?;
        if let Some(name) = announced
            .pkgnames
            .iter()
            .find(|name| list.is_protected(name))
        {
            return Err(Stop::Refused(Box::new(AurRefusal {
                code: AurRefusalCode::Protected,
                detail: AurDetail {
                    name: Some(name.clone()),
                    route: Some(Route::OtherRepository),
                    ..AurDetail::default()
                },
            })));
        }
        Ok(announced)
    }

    /// Node `node`'s `.SRCINFO` as B2 wrote it in the work folder, its
    /// sha256 the reviewed one again.
    fn reviewed_srcinfo(&self, node: NodeIndex) -> Result<Vec<u8>, Stop> {
        self.reviewed_file(node, SRCINFO)
    }

    /// Node `node`'s recipe file `name` as B2 wrote it in the work folder,
    /// its sha256 the reviewed one again.
    fn reviewed_file(&self, node: NodeIndex, name: &str) -> Result<Vec<u8>, Stop> {
        let n = node.get();
        let file = self
            .nodes
            .get(n)
            .and_then(|built| built.files.iter().find(|file| file.name.as_str() == name))
            .ok_or_else(|| Stop::Internal(format!("node {n} has no {name}")))?;
        let internal = |why: String| Stop::Internal(format!("reading node {n}'s {name}: {why}"));
        let work = self.folders_made()?.work();
        let here = work.path().join(RECIPE_DIR);
        let recipes = open_dir_at(work.dir(), OsStr::new(RECIPE_DIR), &here)
            .map_err(|why| internal(why.to_string()))?;
        // The node's folder is named by its index; `name` stays the file's.
        let folder = n.to_string();
        let dir = open_dir_at(&recipes, OsStr::new(&folder), &here.join(&folder))
            .map_err(|why| internal(why.to_string()))?;
        let fd = openat(
            &dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
        )
        .map_err(|why| internal(why.to_string()))?;
        let mut bytes = Vec::new();
        std::fs::File::from(fd)
            .take(file.size.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|why| internal(why.to_string()))?;
        if Sha256Hex::from_bytes(Sha256::digest(&bytes).into()) != file.sha256 {
            return Err(Stop::check(AurReason::RecipeChanged));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests;
