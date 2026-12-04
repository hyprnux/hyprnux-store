//! B1's recipe bytes (`docs/privileged-helper.md` sections 9.2 and 9.4):
//! after the request line, every node's files back to back, in the listed
//! order, each exactly its `size` bytes.
//!
//! B1 reads and hashes them in memory ([`read_recipes`], at most 16 MiB by
//! the request's caps), before B2 makes any folder. After B2, root hashes
//! them again as it writes them ([`write_recipes`]) to
//! `/var/cache/hyprnux-store/build/<id>/recipe/<n>/<name>` (root 0644
//! files, made `O_CREAT | O_EXCL | O_NOFOLLOW`, in root 0755 folders under
//! the 0700 work folder), and refuses a file whose bytes end short or are
//! not its sha256 (`build_check`, `recipe_changed`). No byte for
//! [`BYTE_WAIT`] refuses (`timeout`); a signal cancels. Root reads exactly
//! the listed sizes: a byte past the last file is the next line's.

use std::ffi::OsStr;
use std::io::Write as _;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use sha2::{Digest, Sha256};

use super::Stop;
use crate::helper::aur::protocol::{AurReason, AurRefusalCode, NodeIndex};
use crate::helper::aur::request::BuildNode;
use crate::helper::protocol::{LineError, LineReader, RawRead};
use crate::helper::root::{check_dir, open_dir_at};
use crate::ident::Sha256Hex;

/// How long root waits for the next recipe byte.
pub const BYTE_WAIT: Duration = Duration::from_secs(60);

/// The most bytes one read takes.
const CHUNK: usize = 64 << 10;

/// The recipes' folder in the work folder.
pub const RECIPE_DIR: &str = "recipe";

/// One node's recipe: each file's bytes, in the listed order.
pub type Recipe = Vec<Vec<u8>>;

/// B1: every node's files from `lines`, each hashed and checked against
/// its sha256. At most 8 nodes of 2 MiB each are held (the request's
/// caps). `watch` is the signals' descriptor; `wait` is how long a byte
/// may take ([`BYTE_WAIT`]).
pub fn read_recipes<F: AsFd>(
    lines: &mut LineReader<F>,
    watch: Option<BorrowedFd<'_>>,
    nodes: &[BuildNode],
    wait: Duration,
) -> Result<Vec<Recipe>, Stop> {
    let mut recipes = Vec::with_capacity(nodes.len());
    for node in nodes {
        let mut recipe = Vec::with_capacity(node.files.len());
        for file in &node.files {
            let bytes = read_file(lines, watch, file.size, wait)?;
            if Sha256Hex::from_bytes(Sha256::digest(&bytes).into()) != file.sha256 {
                return Err(Stop::check(AurReason::RecipeChanged));
            }
            recipe.push(bytes);
        }
        recipes.push(recipe);
    }
    Ok(recipes)
}

/// After B2: each node's checked files into the work folder's
/// `recipe/<n>/`, hashed again as they are written.
pub fn write_recipes(
    work: BorrowedFd<'_>,
    work_here: &Path,
    owner: u32,
    nodes: &[BuildNode],
    recipes: &[Recipe],
) -> Result<(), Stop> {
    if recipes.len() != nodes.len() {
        return Err(Stop::Internal("recipes and nodes differ".into()));
    }
    let recipes_here = work_here.join(RECIPE_DIR);
    let dir = folder(work, RECIPE_DIR, &recipes_here, owner)?;
    for (index, (node, recipe)) in nodes.iter().zip(recipes).enumerate() {
        let node_name = NodeIndex::new(index)
            .ok_or_else(|| Stop::Internal("a node past the cap".into()))?
            .get()
            .to_string();
        let here = recipes_here.join(&node_name);
        let node_dir = folder(dir.as_fd(), &node_name, &here, owner)?;
        if recipe.len() != node.files.len() {
            return Err(Stop::Internal("a recipe of another node".into()));
        }
        for (file, bytes) in node.files.iter().zip(recipe) {
            let name = file.name.as_str();
            let mut out = create(node_dir.as_fd(), name, &here.join(name))?;
            out.write_all(bytes)
                .map_err(|why| Stop::Internal(format!("writing a recipe file: {why}")))?;
            if Sha256Hex::from_bytes(Sha256::digest(bytes).into()) != file.sha256 {
                return Err(Stop::check(AurReason::RecipeChanged));
            }
        }
    }
    Ok(())
}

/// `name` in `parent`, made root 0755.
fn folder(parent: BorrowedFd<'_>, name: &str, here: &Path, owner: u32) -> Result<OwnedFd, Stop> {
    let internal = |why: String| Stop::Internal(format!("{}: {why}", here.display()));
    rustix::fs::mkdirat(parent, name, Mode::from_raw_mode(0o755))
        .map_err(|errno| internal(errno.to_string()))?;
    let dir =
        open_dir_at(parent, OsStr::new(name), here).map_err(|why| internal(why.to_string()))?;
    rustix::fs::fchmod(&dir, Mode::from_raw_mode(0o755))
        .map_err(|errno| internal(errno.to_string()))?;
    check_dir(&dir, here, owner).map_err(|why| internal(why.to_string()))?;
    Ok(dir)
}

/// The new file `name` in `dir`, root 0644.
fn create(dir: BorrowedFd<'_>, name: &str, here: &Path) -> Result<std::fs::File, Stop> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let internal = |errno: Errno| Stop::Internal(format!("{}: {errno}", here.display()));
    let fd = rustix::fs::openat(dir, name, flags, Mode::from_raw_mode(0o644)).map_err(internal)?;
    rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o644)).map_err(internal)?;
    Ok(std::fs::File::from(fd))
}

/// Exactly `size` bytes from `lines`.
fn read_file<F: AsFd>(
    lines: &mut LineReader<F>,
    watch: Option<BorrowedFd<'_>>,
    size: u64,
    wait: Duration,
) -> Result<Vec<u8>, Stop> {
    let mut out = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    while (out.len() as u64) < size {
        let left = size - out.len() as u64;
        let want = usize::try_from(left).unwrap_or(usize::MAX).min(CHUNK);
        match lines.next_bytes(want, Instant::now() + wait, watch) {
            Ok(RawRead::Bytes(bytes)) if !bytes.is_empty() && bytes.len() <= want => {
                out.extend_from_slice(&bytes)
            }
            Ok(RawRead::Bytes(_)) => return Err(Stop::Internal("a read not asked for".into())),
            Ok(RawRead::Watched) => return Err(Stop::Cancelled),
            // Short: the recipe is not the one reviewed.
            Err(LineError::Eof) => return Err(Stop::check(AurReason::RecipeChanged)),
            Err(LineError::Timeout) => return Err(Stop::refused(AurRefusalCode::Timeout, None)),
            Err(why) => return Err(Stop::Internal(format!("the recipe bytes: {why:?}"))),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
