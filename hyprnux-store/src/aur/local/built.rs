//! What a build made, read for the confirmation.
//!
//! Each file of a node's package folder that ends in `.pkg.tar.zst` is
//! opened relative to the folder's descriptor without following a link
//! (`O_NOFOLLOW`; a link at its name is refused, not skipped), must be a
//! regular file of the user's within the package size cap, is hashed once
//! (sha256, the fingerprint the person confirms) and read once by the
//! checker's package reader ([`check_package`]): its name, version and base,
//! and whether it has an `.INSTALL`; its whole `.PKGINFO` is kept for the
//! checks a change of version makes before it removes anything. The file
//! stays open, so what is streamed to root is the file that was hashed,
//! not a path read again.
//!
//! A package no recipe declares (the `-debug` ones makepkg adds) is left
//! out; one that is declared but not made, one that is not the node's, or
//! one that is not for this machine refuses the whole node.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::OwnedFd;

use rustix::fs::{FileType, Mode, OFlags};
use sha2::{Digest, Sha256};

use super::input::LocalNode;
use crate::aurcheck::answer::PackageAnswer;
use crate::aurcheck::package::{check_package, Limits, Refused};
use crate::helper::aur::protocol::LOCAL_PACKAGE_MAX_BYTES;
use crate::ident::{AurBase, CommitId, PackageName, PackageVersion, Sha256Hex};
use crate::process::PACKAGE_EXTENSION;

/// The architectures a package of this build may be for.
const ARCHES: [&str; 2] = ["x86_64", "any"];

/// One package a build made, open and read.
#[derive(Debug)]
pub struct BuiltPackage {
    pub name: PackageName,
    pub version: PackageVersion,
    pub base: AurBase,
    /// The commit of the node's snapshot, set by [`read`].
    pub commit: Option<CommitId>,
    /// The fingerprint the person confirms: the sha256 of the file's bytes.
    pub sha256: Sha256Hex,
    pub size: u64,
    /// The package has an `.INSTALL`: scripts that root runs.
    pub has_install: bool,
    /// What the package reader read of it, its relations included.
    pkginfo: PackageAnswer,
    file: File,
}

impl BuiltPackage {
    /// Its `.PKGINFO`, as read once with the bytes that were hashed.
    pub fn pkginfo(&self) -> &PackageAnswer {
        &self.pkginfo
    }

    /// The open file, from its start: the bytes that are streamed.
    pub fn stream(&self) -> io::Result<File> {
        let mut file = self.file.try_clone()?;
        file.seek(SeekFrom::Start(0))?;
        Ok(file)
    }
}

/// Why a build's packages were not taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BuiltRefusal {
    #[error("the build's folder cannot be read: {0}")]
    Folder(io::ErrorKind),
    /// A package file that is a link.
    #[error("{0} is a link")]
    Link(String),
    #[error("{0} is not a regular file of yours")]
    NotRegular(String),
    #[error("{0} is empty or larger than the store takes")]
    Size(String),
    #[error("{name} could not be read: {kind}")]
    Unreadable { name: String, kind: io::ErrorKind },
    #[error("{name} changed while it was read")]
    Changed { name: String },
    #[error("{name} is not a package the store reads: {why}")]
    Package { name: String, why: Refused },
    /// A package of another base than the recipe's.
    #[error("{name} is of the base {found}, not {expected}")]
    WrongBase {
        name: String,
        found: String,
        expected: String,
    },
    #[error("{name} is for {arch}, not this machine")]
    Arch { name: String, arch: String },
    /// Two files for one package.
    #[error("{0} was made twice")]
    Twice(PackageName),
    /// The recipe's package that the build did not make.
    #[error("the build did not make {0}")]
    Missing(PackageName),
}

/// The packages `node`'s build made in the folder `dir`, the ones it
/// installs, in its order. `uid` is the user's: a file of another owner is
/// refused.
pub fn read(dir: &OwnedFd, uid: u32, node: &LocalNode) -> Result<Vec<BuiltPackage>, BuiltRefusal> {
    let entries =
        rustix::fs::Dir::read_from(dir).map_err(|why| BuiltRefusal::Folder(io_kind(why)))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|why| BuiltRefusal::Folder(io_kind(why)))?;
        let name = entry.file_name().to_bytes();
        if name.ends_with(PACKAGE_EXTENSION.as_bytes()) {
            names.push(String::from_utf8_lossy(name).into_owned());
        }
    }
    names.sort();
    let mut found: Vec<BuiltPackage> = Vec::new();
    for file_name in names {
        let mut package = open_one(dir, uid, &file_name)?;
        if package.base != node.base {
            return Err(BuiltRefusal::WrongBase {
                name: file_name,
                found: package.base.to_string(),
                expected: node.base.to_string(),
            });
        }
        // Not a package of the recipe: a debug package, or what a
        // `package()` function was never declared for.
        if !node.declared.contains(&package.name) {
            continue;
        }
        if found.iter().any(|other| other.name == package.name) {
            return Err(BuiltRefusal::Twice(package.name));
        }
        package.commit = node.commit;
        found.push(package);
    }
    let mut taken = Vec::with_capacity(node.install.len());
    for wanted in &node.install {
        let at = found
            .iter()
            .position(|package| package.name == *wanted)
            .ok_or_else(|| BuiltRefusal::Missing(wanted.clone()))?;
        taken.push(found.swap_remove(at));
    }
    Ok(taken)
}

fn io_kind(errno: rustix::io::Errno) -> io::ErrorKind {
    io::Error::from(errno).kind()
}

/// One file of the folder: opened, checked, hashed and read.
fn open_one(dir: &OwnedFd, uid: u32, file_name: &str) -> Result<BuiltPackage, BuiltRefusal> {
    let fd = rustix::fs::openat(
        dir,
        file_name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|errno| match errno {
        rustix::io::Errno::LOOP => BuiltRefusal::Link(file_name.to_string()),
        other => BuiltRefusal::Unreadable {
            name: file_name.to_string(),
            kind: io_kind(other),
        },
    })?;
    let stat = rustix::fs::fstat(&fd).map_err(|errno| BuiltRefusal::Unreadable {
        name: file_name.to_string(),
        kind: io_kind(errno),
    })?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_uid != uid {
        return Err(BuiltRefusal::NotRegular(file_name.to_string()));
    }
    let size = stat.st_size as u64;
    if size == 0 || size > LOCAL_PACKAGE_MAX_BYTES {
        return Err(BuiltRefusal::Size(file_name.to_string()));
    }
    let unreadable = |why: io::Error| BuiltRefusal::Unreadable {
        name: file_name.to_string(),
        kind: why.kind(),
    };
    let mut file = File::from(fd);
    let sha256 = hash(&mut file, size).map_err(|why| match why {
        Hashing::Io(why) => unreadable(why),
        Hashing::Changed => BuiltRefusal::Changed {
            name: file_name.to_string(),
        },
    })?;
    file.seek(SeekFrom::Start(0)).map_err(unreadable)?;
    let answer = check_package(&file, Limits::default()).map_err(|why| BuiltRefusal::Package {
        name: file_name.to_string(),
        why,
    })?;
    if !ARCHES.contains(&answer.arch.as_str()) {
        return Err(BuiltRefusal::Arch {
            name: file_name.to_string(),
            arch: answer.arch.as_str().to_string(),
        });
    }
    Ok(BuiltPackage {
        name: answer.pkgname.clone(),
        version: answer.pkgver.clone(),
        base: answer.pkgbase.clone(),
        commit: None,
        sha256,
        size,
        has_install: answer.install_script.is_some(),
        pkginfo: answer,
        file,
    })
}

enum Hashing {
    Io(io::Error),
    /// More or fewer bytes than the file had when it was measured.
    Changed,
}

/// The sha256 of `file`'s `size` bytes, from its start.
fn hash(file: &mut File, size: u64) -> Result<Sha256Hex, Hashing> {
    let mut digest = Sha256::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut left = size;
    while left > 0 {
        let want = chunk.len().min(left as usize);
        match file.read(&mut chunk[..want]) {
            Ok(0) => return Err(Hashing::Changed),
            Ok(n) => {
                digest.update(&chunk[..n]);
                left -= n as u64;
            }
            Err(why) if why.kind() == io::ErrorKind::Interrupted => {}
            Err(why) => return Err(Hashing::Io(why)),
        }
    }
    // Nothing after the measured size.
    match file.read(&mut chunk[..1]) {
        Ok(0) => {}
        Ok(_) => return Err(Hashing::Changed),
        Err(why) => return Err(Hashing::Io(why)),
    }
    Ok(Sha256Hex::from_bytes(digest.finalize().into()))
}

#[cfg(test)]
mod tests;
