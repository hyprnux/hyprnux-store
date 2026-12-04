//! Tests of the sync index cache: when the same index comes back, and every
//! way it must not.

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt};
use std::time::{Duration, UNIX_EPOCH};

use super::*;
use crate::backend::pacman::conf::RepoOrder;
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::backend::pacman::syncdb::DbReadKind;
use crate::backend::SystemRoot;
use crate::test_support::db::{desc as desc_text, gzip, Tar};
use crate::test_support::{conf_dump, runtime_fixture, write_with_time, Scratch};

/// A gzip'd database listing these packages (all at `1-1`).
fn db_of(names: &[&str]) -> Vec<u8> {
    let mut tar = Tar::new();
    for name in names {
        tar = tar.package(name, "1-1", &desc_text(name, "1-1", &[], &[], &[]));
    }
    gzip(&tar.finish())
}

/// A system whose sync folder the test edits, and the copy made from it.
struct World {
    scratch: Scratch,
    root: SystemRoot,
    copy: RuntimeDbCopy,
}

impl World {
    fn new(label: &str, repos: &[(&str, &[&str])]) -> Self {
        let scratch = Scratch::new(label);
        let base = scratch.path().join("system");
        fs::create_dir_all(base.join("var/lib/pacman/sync")).unwrap();
        fs::create_dir_all(base.join("var/lib/pacman/local")).unwrap();
        let root = SystemRoot::sandbox(base).unwrap();
        for (repo, names) in repos {
            fs::write(
                root.pacman_sync_dir().join(format!("{repo}.db")),
                db_of(names),
            )
            .unwrap();
        }
        let copy = RuntimeDbCopy::prepare(&runtime_fixture(&scratch), &root).unwrap();
        Self {
            scratch,
            root,
            copy,
        }
    }

    /// The copy's own file of a repository.
    fn copied(&self, repo: &str) -> std::path::PathBuf {
        self.copy.sync_dir().join(format!("{repo}.db"))
    }

    /// Prepares the copy again after the system's folder changed.
    fn prepare_again(&mut self) {
        self.copy = RuntimeDbCopy::prepare(&runtime_fixture(&self.scratch), &self.root).unwrap();
    }

    /// Prepares the copy again as the update check does, for an order of
    /// `repos`: a pair of a repository it does not list goes (the plans'
    /// preparation keeps a pair the system lacks).
    fn prepare_for_order(&mut self, repos: &[&str]) {
        let each: Vec<(&str, &[&str])> = repos.iter().map(|repo| (*repo, &["All"][..])).collect();
        let order = RepoOrder::parse(conf_dump(&each).as_bytes()).unwrap();
        let runtime = runtime_fixture(&self.scratch);
        self.copy = RuntimeDbCopy::prepare_for_refresh(&runtime, &self.root, Some(&order)).unwrap();
    }
}

fn pkg(text: &str) -> crate::ident::RepoPkg {
    text.parse().unwrap()
}

#[test]
fn an_unchanged_copy_gives_the_same_index() {
    let world = World::new("cache-same", &[("core", &["a"]), ("extra", &["b", "c"])]);
    let mut cache = SyncIndexCache::new();
    let first = cache.read(&world.copy).unwrap();
    assert_eq!(first.len(), 3);
    let again = cache.read(&world.copy).unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    // The answer is what an uncached read says.
    let plain = SyncIndex::read(&world.copy).unwrap();
    assert_eq!(plain.len(), again.len());
    assert!(again.get(&pkg("extra/c")).is_some());
}

#[test]
fn a_database_of_another_size_is_read_again() {
    let world = World::new("cache-size", &[("core", &["a"])]);
    let mut cache = SyncIndexCache::new();
    let first = cache.read(&world.copy).unwrap();
    assert!(first.get(&pkg("core/b")).is_none());

    fs::write(world.copied("core"), db_of(&["a", "b"])).unwrap();
    let second = cache.read(&world.copy).unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    assert!(second.get(&pkg("core/b")).is_some());
    // And the new one is kept in turn.
    assert!(Arc::ptr_eq(&second, &cache.read(&world.copy).unwrap()));
}

#[test]
fn a_database_of_another_time_is_read_again() {
    let world = World::new("cache-time", &[("core", &["a"])]);
    let mut cache = SyncIndexCache::new();
    let first = cache.read(&world.copy).unwrap();

    // The same bytes, one nanosecond later.
    let path = world.copied("core");
    let bytes = fs::read(&path).unwrap();
    let before = fs::metadata(&path).unwrap().modified().unwrap();
    write_with_time(&path, &bytes, 1_790_000_000, 1);
    assert_ne!(fs::metadata(&path).unwrap().modified().unwrap(), before);
    let second = cache.read(&world.copy).unwrap();
    assert!(!Arc::ptr_eq(&first, &second));

    let third_time = UNIX_EPOCH + Duration::new(1_790_000_000, 2);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(third_time)
        .unwrap();
    let third = cache.read(&world.copy).unwrap();
    assert!(!Arc::ptr_eq(&second, &third));
}

#[test]
fn a_database_rewritten_in_place_with_its_old_time_is_read_again() {
    let world = World::new("cache-ctime", &[("core", &["a"])]);
    let path = world.copied("core");
    // A fixed time first, so the rewrite below can put it back exactly.
    let bytes = fs::read(&path).unwrap();
    write_with_time(&path, &bytes, 1_790_000_000, 5);
    let mut cache = SyncIndexCache::new();
    let first = cache.read(&world.copy).unwrap();

    // Same inode, same size, same modification time: only the change time
    // moves, as when a refresh's mirror time is copied onto new bytes.
    // gzip sizes vary by a byte or two, so pick a name whose database is
    // exactly as long as the first.
    let (name, other) = ('b'..='z')
        .map(|c| c.to_string())
        .map(|name| {
            let db = db_of(&[&name]);
            (name, db)
        })
        .find(|(_, db)| db.len() == bytes.len())
        .expect("a one-letter database of the same size");
    let before = fs::metadata(&path).unwrap();
    let changed = |meta: &fs::Metadata| (meta.ctime(), meta.ctime_nsec());
    // The kernel may stamp the change time at a coarse tick: rewrite until
    // it moves, as it has by the time a later refresh lands.
    let mut tries = 0;
    let meta = loop {
        write_with_time(&path, &other, 1_790_000_000, 5);
        let meta = fs::metadata(&path).unwrap();
        if changed(&meta) != changed(&before) {
            break meta;
        }
        tries += 1;
        assert!(tries < 1000, "the change time never moved");
        std::thread::sleep(Duration::from_millis(1));
    };
    let inode = before.ino();
    assert_eq!(meta.ino(), inode);
    assert_eq!(
        meta.modified().unwrap(),
        UNIX_EPOCH + Duration::new(1_790_000_000, 5)
    );
    let second = cache.read(&world.copy).unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    assert!(second.get(&pkg(&format!("core/{name}"))).is_some());
}

#[test]
fn a_repository_added_or_removed_is_read_again() {
    let mut world = World::new("cache-repos", &[("core", &["a"])]);
    let mut cache = SyncIndexCache::new();
    let first = cache.read(&world.copy).unwrap();
    assert_eq!(first.len(), 1);

    fs::write(world.root.pacman_sync_dir().join("extra.db"), db_of(&["b"])).unwrap();
    world.prepare_again();
    let added = cache.read(&world.copy).unwrap();
    assert!(!Arc::ptr_eq(&first, &added));
    assert_eq!(added.len(), 2);

    fs::remove_file(world.root.pacman_sync_dir().join("extra.db")).unwrap();
    world.prepare_for_order(&["core"]);
    let removed = cache.read(&world.copy).unwrap();
    assert!(!Arc::ptr_eq(&added, &removed));
    assert_eq!(removed.len(), 1);
    assert!(removed.get(&pkg("extra/b")).is_none());
}

#[test]
fn another_copy_never_gets_this_ones_index() {
    let one = World::new("cache-copy-one", &[("core", &["a"])]);
    let two = World::new("cache-copy-two", &[("core", &["a"])]);
    // The same repositories and the same bytes, in two folders.
    assert_eq!(
        fs::read(one.copied("core")).unwrap(),
        fs::read(two.copied("core")).unwrap()
    );
    assert_ne!(
        SyncKey::of(&one.copy).unwrap().dir,
        SyncKey::of(&two.copy).unwrap().dir
    );
    let mut cache = SyncIndexCache::new();
    let first = cache.read(&one.copy).unwrap();
    let other = cache.read(&two.copy).unwrap();
    assert!(!Arc::ptr_eq(&first, &other));
}

#[test]
fn a_read_error_is_returned_and_not_kept() {
    let world = World::new("cache-error", &[("core", &["a"])]);
    let mut cache = SyncIndexCache::new();
    let good = fs::read(world.copied("core")).unwrap();

    // zstd magic: not a database this reader reads.
    fs::write(world.copied("core"), [0x28, 0xb5, 0x2f, 0xfd, 0, 0]).unwrap();
    assert!(matches!(
        cache.read(&world.copy).unwrap_err().kind,
        DbReadKind::Unsupported(_)
    ));
    // Asked again with nothing changed, it says so again.
    assert!(cache.read(&world.copy).is_err());
    assert!(cache.last.is_none());

    fs::write(world.copied("core"), &good).unwrap();
    let fixed = cache.read(&world.copy).unwrap();
    assert_eq!(fixed.len(), 1);

    // A warm cache whose database then breaks does not answer from memory.
    fs::write(world.copied("core"), [0x28, 0xb5, 0x2f, 0xfd, 0, 0]).unwrap();
    assert!(cache.read(&world.copy).is_err());
}

#[test]
fn a_link_in_place_of_a_database_is_not_followed() {
    let world = World::new("cache-link", &[("core", &["a"])]);
    let mut cache = SyncIndexCache::new();
    let first = cache.read(&world.copy).unwrap();

    // A link to a perfectly good database.
    let elsewhere = world.scratch.path().join("elsewhere.db");
    fs::write(&elsewhere, db_of(&["a"])).unwrap();
    fs::remove_file(world.copied("core")).unwrap();
    symlink(&elsewhere, world.copied("core")).unwrap();

    assert!(SyncKey::of(&world.copy).is_none());
    let err = cache.read(&world.copy).unwrap_err();
    assert!(matches!(err.kind, DbReadKind::NotRegularFile));
    // The earlier index is not served in its place.
    assert!(cache.read(&world.copy).is_err());
    drop(first);

    // A folder in place of a database, too.
    fs::remove_file(world.copied("core")).unwrap();
    fs::create_dir(world.copied("core")).unwrap();
    assert!(SyncKey::of(&world.copy).is_none());
    assert!(cache.read(&world.copy).is_err());
}

#[test]
fn a_missing_database_is_never_answered_from_memory() {
    let world = World::new("cache-missing", &[("core", &["a"])]);
    let mut cache = SyncIndexCache::new();
    cache.read(&world.copy).unwrap();
    fs::remove_file(world.copied("core")).unwrap();
    assert!(SyncKey::of(&world.copy).is_none());
    assert!(cache.read(&world.copy).is_err());
}
