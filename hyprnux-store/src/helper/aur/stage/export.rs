//! What a `Contained` step hands back (`docs/privileged-helper.md`
//! section 9.3): fixed names in `/hyprnux/export`, a folder of container
//! root's, 0700, which the build account cannot write. The stage copies
//! into it as container root; root reads it once the scope has ended, by
//! its own rules (`build::export`).

use rustix::fs::FileType;

use super::tree::Tree;
use super::StageError;
use crate::ident::PackageFileName;

/// The export folder.
pub const EXPORT: &str = "/hyprnux/export";
/// A fetched file's, a bundle's or a package's cap.
pub const FILE_MAX: u64 = 2 << 30;
/// The most packages one `Build` exports.
pub const PACKAGES_MAX: usize = 16;
/// The built packages' suffix.
pub const PACKAGE_SUFFIX: &str = ".pkg.tar.zst";

pub fn make(tree: &Tree) -> Result<(), StageError> {
    tree.mkdir(EXPORT, 0o700)
}

/// `from` (a regular file of at most [`FILE_MAX`] bytes, `nlink` 1) to
/// the export as `name`.
pub fn copy_in(tree: &Tree, from: &str, name: &str) -> Result<u64, StageError> {
    let (fd, size) = tree.open_regular(from)?;
    let stat = rustix::fs::fstat(&fd).map_err(|why| StageError::io(from, why.into()))?;
    if stat.st_nlink != 1 || FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(StageError::Export(from.to_string()));
    }
    if size > FILE_MAX {
        return Err(StageError::TooLarge(from.to_string()));
    }
    drop(fd);
    let (copied, _) = tree.copy(from, &format!("{EXPORT}/{name}"), 0o600)?;
    if copied > FILE_MAX {
        return Err(StageError::TooLarge(from.to_string()));
    }
    Ok(copied)
}

/// A small text file of the stage's own (an object name, `.SRCINFO`).
pub fn write(tree: &Tree, name: &str, bytes: &[u8]) -> Result<(), StageError> {
    tree.write_new(&format!("{EXPORT}/{name}"), bytes, 0o600)
}

/// `Build`'s packages: every entry of `dir` a package file name ending
/// in [`PACKAGE_SUFFIX`], at least one, at most [`PACKAGES_MAX`].
pub fn packages(tree: &Tree, dir: &str) -> Result<Vec<String>, StageError> {
    let names = tree.names(dir)?;
    if names.is_empty() || names.len() > PACKAGES_MAX {
        return Err(StageError::Export(format!(
            "{dir}: {} entries",
            names.len()
        )));
    }
    for name in &names {
        let package: Result<PackageFileName, _> = name.parse();
        if package.is_err() || !name.ends_with(PACKAGE_SUFFIX) {
            return Err(StageError::Export(format!("{dir}/{name}")));
        }
    }
    for name in &names {
        copy_in(tree, &format!("{dir}/{name}"), name)?;
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::test_support::Scratch;

    fn bench(label: &str) -> (Scratch, Tree) {
        let scratch = Scratch::new(label);
        let tree = Tree::new(scratch.path());
        fs::create_dir_all(scratch.path().join("hyprnux")).unwrap();
        fs::create_dir_all(scratch.path().join("build/out")).unwrap();
        make(&tree).unwrap();
        (scratch, tree)
    }

    const PKG: &str = "foo-1.0-1-x86_64.pkg.tar.zst";

    #[test]
    fn packages_are_copied_by_name_into_a_0700_folder() {
        let (scratch, tree) = bench("stage-export");
        let out = scratch.path().join("build/out");
        fs::write(out.join(PKG), b"zstd").unwrap();
        fs::write(out.join("foo-debug-1.0-1-x86_64.pkg.tar.zst"), b"z").unwrap();
        assert_eq!(packages(&tree, "/build/out").unwrap().len(), 2);
        let export = scratch.path().join("hyprnux/export");
        assert_eq!(fs::read(export.join(PKG)).unwrap(), b"zstd");
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&export).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn a_link_a_fifo_a_hard_link_a_folder_or_a_wrong_name_refuses() {
        type Case = (&'static str, fn(&std::path::Path));
        let cases: [Case; 7] = [
            ("link", |out| {
                std::os::unix::fs::symlink("/etc/shadow", out.join(PKG)).unwrap()
            }),
            ("fifo", |out| {
                rustix::fs::mknodat(
                    rustix::fs::CWD,
                    out.join(PKG),
                    FileType::Fifo,
                    rustix::fs::Mode::from_raw_mode(0o600),
                    0,
                )
                .unwrap()
            }),
            ("hard link", |out| fs::write(out.join(PKG), b"z").unwrap()),
            ("folder", |out| fs::create_dir(out.join(PKG)).unwrap()),
            ("suffix", |out| {
                fs::write(out.join("foo-1.0-1-x86_64.pkg.tar.xz"), b"z").unwrap()
            }),
            ("name", |out| {
                fs::write(out.join("-foo.pkg.tar.zst"), b"z").unwrap()
            }),
            ("none", |_| {}),
        ];
        for (what, make_case) in cases {
            let (scratch, tree) = bench(&format!("stage-export-{}", what.replace(' ', "-")));
            let out = scratch.path().join("build/out");
            make_case(&out);
            if what == "hard link" {
                // A second name for the same file: `nlink` 2.
                fs::hard_link(out.join(PKG), scratch.path().join("other")).unwrap();
            }
            assert!(packages(&tree, "/build/out").is_err(), "{what}");
        }
    }

    /// A character device (`mknod` needs root, so the host's own
    /// `/dev/null` stands for one): the stage opens it as no regular file,
    /// never reading from it.
    #[test]
    fn a_device_refuses() {
        let host = Tree::new("/");
        assert_eq!(
            host.open_regular("/dev/null").map(|_| ()),
            Err(StageError::Layout("/dev/null".into()))
        );
        assert_eq!(
            copy_in(&host, "/dev/null", "foo.pkg.tar.zst"),
            Err(StageError::Layout("/dev/null".into()))
        );
    }

    #[test]
    fn seventeen_packages_or_one_over_2_gib_refuse() {
        let (scratch, tree) = bench("stage-export-many");
        let out = scratch.path().join("build/out");
        for i in 0..=PACKAGES_MAX {
            fs::write(out.join(format!("foo{i}-1-1-any.pkg.tar.zst")), b"z").unwrap();
        }
        assert!(packages(&tree, "/build/out").is_err());

        let (scratch, tree) = bench("stage-export-large");
        let out = scratch.path().join("build/out");
        let file = fs::File::create(out.join(PKG)).unwrap();
        file.set_len(FILE_MAX + 1).unwrap();
        assert_eq!(
            packages(&tree, "/build/out"),
            Err(StageError::TooLarge(format!("/build/out/{PKG}")))
        );
    }
}
