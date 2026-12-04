use std::fs;

use super::*;
use crate::test_support::{catalog_root, Scratch};

/// The system's folder of a sandbox: the three collections of
/// [`catalog_root`].
fn system_root(scratch: &Scratch) -> SystemRoot {
    let root = SystemRoot::sandbox(scratch.path().join("root")).unwrap();
    let xml = root.swcatalog_xml_dir();
    fs::create_dir_all(&xml).unwrap();
    for name in ["core.xml.gz", "extra.xml.gz", "multilib.xml.gz"] {
        fs::copy(
            catalog_root().swcatalog_xml_dir().join(name),
            xml.join(name),
        )
        .unwrap();
    }
    root
}

#[test]
fn a_qa_folder_is_read_alone() {
    let source = AppStreamSource::qa(catalog_root().swcatalog_xml_dir());
    assert!(source.is_qa());
    let pick = source.pick(Some("20260101-1"));
    assert_eq!(*pick.basis(), Basis::Folder(None));
    let read = source.read(pick);
    assert_eq!(read.place, Place::Qa);
    assert_eq!(read.catalog.collections.len(), 3);
}

#[test]
fn with_no_cache_the_system_folder_is_read_on_the_package_s_version() {
    let scratch = Scratch::new("appstream-source-system");
    let source = AppStreamSource::system(&system_root(&scratch));
    let pick = source.pick(Some("20260101-1"));
    assert_eq!(*pick.basis(), Basis::Folder(Some("20260101-1".to_string())));
    let read = source.read(pick);
    assert_eq!(read.place, Place::System);
    assert_eq!(read.catalog.collections.len(), 3);
    assert!(source.cache_icons(0).is_none());
}

#[cfg(feature = "net")]
mod cache {
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::catalog::appstream::{CachedIcon, CachedIcons, IconName, IconTree, OriginName};
    use crate::icons::CatalogIcons;
    use crate::test_support::{appstream_cache_tree, fixtures_dir};

    const OLDER: &str = "20260901-1";
    const CACHED: &str = "20261001-1";
    const NEWER: &str = "20261101-1";

    /// A system folder, and a cache tree of [`CACHED`] beside it.
    struct Bench {
        scratch: Scratch,
        root: SystemRoot,
        current: PathBuf,
    }

    impl Bench {
        fn new(label: &str) -> Self {
            let scratch = Scratch::new(label);
            let root = system_root(&scratch);
            let current = appstream_cache_tree(&scratch.path().join("cache"), CACHED);
            Self {
                scratch,
                root,
                current,
            }
        }

        fn cache(&self) -> CacheDir {
            CacheDir::Sandbox(self.scratch.path().join("cache"))
        }

        fn source(&self) -> AppStreamSource {
            AppStreamSource::system(&self.root).with_cache(self.cache())
        }

        /// Where the read of `installed` came from, and how many
        /// collections it holds.
        fn read(&self, installed: Option<&str>) -> (Place, usize) {
            let source = self.source();
            let read = source.read(source.pick(installed));
            (read.place, read.catalog.collections.len())
        }
    }

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn is_cache(tree: IconTree) -> bool {
        matches!(tree, IconTree::Cache(_))
    }

    #[test]
    fn a_newer_cache_tree_is_read_whole() {
        let bench = Bench::new("appstream-source-newer");
        let source = bench.source();
        for installed in [Some(OLDER), None] {
            let pick = source.pick(installed);
            let Basis::Cache(manifest) = pick.basis() else {
                panic!("the system's folder for {installed:?}");
            };
            assert_eq!(manifest.version, CACHED);
            let read = source.read(pick);
            assert_eq!(read.place, Place::Cache);
            // The tree's one collection, none of the system's three.
            assert_eq!(read.catalog.collections.len(), 1);
            assert!(read
                .catalog
                .collections
                .iter()
                .all(|(_, collection)| is_cache(collection.tree)));
        }
    }

    #[test]
    fn an_equal_or_older_cache_tree_leaves_the_system_folder() {
        let bench = Bench::new("appstream-source-older");
        for installed in [CACHED, NEWER] {
            let source = bench.source();
            let pick = source.pick(Some(installed));
            assert_eq!(*pick.basis(), Basis::Folder(Some(installed.to_string())));
            let read = source.read(pick);
            assert_eq!(read.place, Place::System);
            assert_eq!(read.catalog.collections.len(), 3);
            assert!(read
                .catalog
                .collections
                .iter()
                .all(|(_, collection)| collection.tree == IconTree::System));
        }
    }

    #[test]
    fn a_qa_folder_or_a_refusing_seam_never_reads_the_cache() {
        let bench = Bench::new("appstream-source-no-cache");
        let qa = AppStreamSource::qa(catalog_root().swcatalog_xml_dir()).with_cache(bench.cache());
        assert_eq!(qa.read(qa.pick(Some(OLDER))).place, Place::Qa);
        let refused = AppStreamSource::system(&bench.root).with_cache(CacheDir::Refuse);
        assert_eq!(refused.read(refused.pick(None)).place, Place::System);
    }

    /// Spoils a bench's tree one way.
    type Refuse = fn(&Bench);

    fn manifest(bench: &Bench) -> PathBuf {
        bench.current.join("manifest.json")
    }

    #[test]
    fn a_tree_refused_on_the_way_leaves_the_system_folder() {
        let refusals: [(&str, Refuse); 9] = [
            ("no-manifest", |b| fs::remove_file(manifest(b)).unwrap()),
            ("bad-manifest", |b| {
                fs::write(manifest(b), b"{\"version\": 1}").unwrap();
            }),
            ("writable-manifest", |b| chmod(&manifest(b), 0o622)),
            ("open-current", |b| chmod(&b.current, 0o755)),
            ("open-appstream", |b| {
                chmod(b.current.parent().unwrap(), 0o750);
            }),
            ("linked-current", |b| {
                let real = b.current.with_file_name("real");
                fs::rename(&b.current, &real).unwrap();
                symlink(&real, &b.current).unwrap();
            }),
            ("linked-xml", |b| {
                let xml = b.current.join("xml");
                let real = b.current.join("real-xml");
                fs::rename(&xml, &real).unwrap();
                symlink(&real, &xml).unwrap();
            }),
            ("writable-catalog", |b| {
                chmod(&b.current.join("xml/extra.xml.gz"), 0o666);
            }),
            ("no-catalog", |b| {
                fs::remove_file(b.current.join("xml/extra.xml.gz")).unwrap();
            }),
        ];
        for (label, refuse) in refusals {
            let bench = Bench::new(&format!("appstream-source-{label}"));
            assert_eq!(bench.read(Some(OLDER)).0, Place::Cache, "{label}");
            refuse(&bench);
            assert_eq!(bench.read(Some(OLDER)), (Place::System, 3), "{label}");
        }
    }

    #[test]
    fn a_read_keeps_the_tree_it_opened_when_another_is_swapped_in() {
        let bench = Bench::new("appstream-source-swap");
        let source = bench.source();
        let pick = source.pick(Some(OLDER));
        // The fetch swaps a tree in between the pick and the read.
        let old = bench.current.with_file_name("previous");
        fs::rename(&bench.current, &old).unwrap();
        fs::create_dir(&bench.current).unwrap();
        chmod(&bench.current, 0o700);
        let read = source.read(pick);
        assert_eq!(read.place, Place::Cache);
        assert_eq!(read.catalog.collections.len(), 1);
    }

    /// `name`, declared at 64 px under the fixtures' origin, in `tree`.
    fn icon(tree: IconTree, name: &str) -> CachedIcons {
        CachedIcons {
            tree,
            origin: OriginName::new("archlinux-arch-extra").unwrap(),
            icons: vec![CachedIcon {
                name: IconName::new(name).unwrap(),
                width: 64,
                height: 64,
                scale: 1,
            }],
        }
    }

    #[test]
    fn a_cached_icon_is_looked_up_in_its_own_tree_of_the_last_read() {
        let bench = Bench::new("appstream-source-icons");
        // The system's tree has GIMP's icon, the cache's VLC's only.
        let system_icons = bench
            .root
            .swcatalog_icons_dir()
            .join("archlinux-arch-extra/64x64");
        fs::create_dir_all(&system_icons).unwrap();
        fs::copy(
            fixtures_dir().join("swcatalog/icons/archlinux-arch-extra/64x64/gimp_gimp.jxl"),
            system_icons.join("gimp_gimp.jxl"),
        )
        .unwrap();
        let source = Arc::new(bench.source());
        let catalog = CatalogIcons::trusting(&bench.root, rustix::process::geteuid().as_raw())
            .following(Arc::clone(&source));
        let first = source.read(source.pick(Some(OLDER)));
        let IconTree::Cache(read) = first.catalog.collections[0].1.tree else {
            panic!("read from the system's tree");
        };
        let found = |tree, name| catalog.resolve(&icon(tree, name), 64, 0).is_some();
        assert!(found(IconTree::Cache(read), "vlc_vlc.jxl"));
        assert!(found(IconTree::System, "gimp_gimp.jxl"));
        // Never from the other tree.
        assert!(!found(IconTree::Cache(read), "gimp_gimp.jxl"));
        assert!(!found(IconTree::System, "vlc_vlc.jxl"));
        // Nor from a read that is not the last one.
        let second = source.read(source.pick(Some(OLDER)));
        assert_eq!(second.place, Place::Cache);
        assert!(!found(IconTree::Cache(read), "vlc_vlc.jxl"));
        assert!(found(IconTree::Cache(read + 1), "vlc_vlc.jxl"));
        assert!(catalog.refusals().is_empty());
    }

    #[test]
    fn a_cache_icon_open_to_others_is_refused() {
        let bench = Bench::new("appstream-source-icon-writable");
        let icon_file = bench
            .current
            .join("icons/archlinux-arch-extra/64x64/vlc_vlc.jxl");
        chmod(&icon_file, 0o622);
        let source = Arc::new(bench.source());
        let catalog = CatalogIcons::none().following(Arc::clone(&source));
        let read = source.read(source.pick(None));
        let tree = read.catalog.collections[0].1.tree;
        assert!(catalog.resolve(&icon(tree, "vlc_vlc.jxl"), 64, 0).is_none());
        assert_eq!(
            catalog.refusals(),
            vec![(crate::icons::catalog::Refusal::Writable, 1)]
        );
    }
}
