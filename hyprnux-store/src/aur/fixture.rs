//! Synthetic archives in the AUR's shape (`packages-meta-ext-v1.json`), for
//! tests: never the real file.

use std::io::Write;

use flate2::write::GzEncoder;
use flate2::Compression;

use crate::catalog::community::Community;

/// `json`, gzip'd.
pub fn gz(json: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(json).unwrap();
    encoder.finish().unwrap()
}

/// One entry as the AUR writes it, every field the archive has, maintained
/// by `alice` and not flagged.
pub fn entry(name: &str, description: &str) -> String {
    format!(
        r#"{{"ID":1,"Name":"{name}","PackageBaseID":1,"PackageBase":"{name}","Version":"1.2.3-1","Description":"{description}","URL":"https://example.org/{name}","NumVotes":42,"Popularity":1.25,"OutOfDate":null,"Maintainer":"alice","Submitter":"bob","FirstSubmitted":1500000000,"LastModified":1700000000,"URLPath":"/cgit/aur.git/snapshot/{name}.tar.gz","Depends":["glibc"],"MakeDepends":["git"],"License":["MIT"],"Keywords":["drawing"],"CoMaintainers":[]}}"#
    )
}

/// `entries` as one archive, gzip'd.
pub fn archive(entries: &[String]) -> Vec<u8> {
    gz(format!("[{}]", entries.join(",")).as_bytes())
}

/// A small community: `aurpaint` (a drawing app), `aurnotes`.
pub fn community() -> Community {
    let bytes = archive(&[
        entry("aurpaint", "Paint program from the community"),
        entry("aurnotes", "Take notes"),
    ]);
    Community::build(
        crate::aur::archive::read(&bytes).unwrap(),
        &"en".parse().unwrap(),
    )
}

/// Keeps `bytes` as `cache`'s archive, as a fetch would (written beside,
/// renamed in).
pub fn keep(cache: &crate::cache_dir::CacheDir, bytes: &[u8]) {
    let folder = cache.open().unwrap().unwrap();
    let state = super::cache::FetchState {
        etag: None,
        fetched_at: 1,
    };
    super::cache::write(&folder, bytes, &state).unwrap();
}

/// Renames a link to a good archive (written in `elsewhere`, a folder of
/// the test's) over `cache`'s archive name, as a fetch renames one in: a
/// file kept that no reader opens. `aur/` is made as the fetch makes it.
pub fn keep_link(cache: &crate::cache_dir::CacheDir, elsewhere: &std::path::Path) {
    use std::os::unix::fs::DirBuilderExt;
    let file = super::cache::archive_path(cache).unwrap();
    cache.open().unwrap().unwrap();
    let folder = file.parent().unwrap();
    if !folder.exists() {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(folder)
            .unwrap();
    }
    let target = elsewhere.join("elsewhere.gz");
    std::fs::write(&target, archive(&[entry("aurpaint", "x")])).unwrap();
    let beside = file.with_extension("link");
    std::os::unix::fs::symlink(&target, &beside).unwrap();
    std::fs::rename(&beside, &file).unwrap();
}
