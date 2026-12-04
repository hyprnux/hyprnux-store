//! The snapshot reader: the recorded cgit snapshot, and every refusal
//! from tar headers written byte by byte (no tar writer would write most
//! of them).

use std::io::Write;

use flate2::write::GzEncoder;
use flate2::Compression;

use super::*;

const FIXTURE: &[u8] = include_bytes!("../../../tests/fixtures/aur/snapshot/paru.tar.gz");
const PKGBUILD: &[u8] = b"pkgname=demo\npkgver=1\npkgrel=1\n";
const SRCINFO: &[u8] =
    b"pkgbase = demo\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = any\n\npkgname = demo\n";

fn base(name: &str) -> AurBase {
    name.parse().unwrap()
}

/// One tar entry: a ustar header (typeflag `kind`) and its data.
struct Entry {
    path: Vec<u8>,
    kind: u8,
    data: Vec<u8>,
    /// The size the header gives, when it is not the data's.
    size: Option<u64>,
}

fn file(path: &str, data: &[u8]) -> Entry {
    Entry {
        path: path.as_bytes().to_vec(),
        kind: b'0',
        data: data.to_vec(),
        size: None,
    }
}

fn of_kind(path: &str, kind: u8) -> Entry {
    Entry {
        path: path.as_bytes().to_vec(),
        kind,
        data: Vec::new(),
        size: None,
    }
}

fn folder(path: &str) -> Entry {
    of_kind(path, b'5')
}

/// git's pax global header: the commit id as a comment.
fn global() -> Entry {
    Entry {
        path: b"pax_global_header".to_vec(),
        kind: b'g',
        data: b"52 comment=0123456789abcdef0123456789abcdef01234567\n".to_vec(),
        size: None,
    }
}

/// The two files every snapshot holds, in `demo/`.
fn required() -> Vec<Entry> {
    vec![
        file("demo/PKGBUILD", PKGBUILD),
        file("demo/.SRCINFO", SRCINFO),
    ]
}

fn octal(field: &mut [u8], value: u64) {
    let text = format!("{value:0width$o}", width = field.len() - 1);
    field[..text.len()].copy_from_slice(text.as_bytes());
}

fn header(entry: &Entry) -> [u8; 512] {
    let mut block = [0u8; 512];
    block[..entry.path.len()].copy_from_slice(&entry.path);
    octal(&mut block[100..108], 0o644);
    octal(&mut block[108..116], 0);
    octal(&mut block[116..124], 0);
    let size = entry.size.unwrap_or(entry.data.len() as u64);
    octal(&mut block[124..136], size);
    octal(&mut block[136..148], 1_700_000_000);
    block[156] = entry.kind;
    if matches!(entry.kind, b'1' | b'2') {
        block[157..165].copy_from_slice(b"PKGBUILD");
    }
    block[257..263].copy_from_slice(b"ustar\0");
    block[263..265].copy_from_slice(b"00");
    block[148..156].copy_from_slice(b"        ");
    let sum: u64 = block.iter().map(|byte| u64::from(*byte)).sum();
    block[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    block
}

fn tar(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        out.extend_from_slice(&header(entry));
        out.extend_from_slice(&entry.data);
        let pad = (512 - entry.data.len() % 512) % 512;
        out.resize(out.len() + pad, 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn unpack_entries(entries: &[Entry]) -> Result<Snapshot, SnapshotRefusal> {
    unpack(&gzip(&tar(entries)), &base("demo"))
}

fn with_required(mut extra: Vec<Entry>) -> Vec<Entry> {
    let mut entries = vec![global(), folder("demo/")];
    entries.append(&mut required());
    entries.append(&mut extra);
    entries
}

fn refused(entries: Vec<Entry>) -> SnapshotRefusal {
    unpack_entries(&entries).expect_err("the snapshot is refused")
}

#[test]
fn the_recorded_cgit_snapshot_unpacks_into_its_files_by_name() {
    let snapshot = unpack(FIXTURE, &base("paru")).unwrap();
    let names: Vec<&str> = snapshot
        .files()
        .iter()
        .map(|file| file.name.as_str())
        .collect();
    assert_eq!(names, [".SRCINFO", ".gitignore", "PKGBUILD"]);
    let srcinfo = snapshot.srcinfo();
    assert!(srcinfo.starts_with(b"pkgbase = paru"));
    for file in snapshot.files() {
        let sum = Sha256Hex::from_bytes(Sha256::digest(&file.bytes).into());
        assert_eq!(file.sha256, sum, "{}", file.name);
    }
    assert!(snapshot
        .file("PKGBUILD")
        .unwrap()
        .bytes
        .starts_with(b"# Maintainer"));
}

#[test]
fn the_recorded_snapshot_is_refused_under_another_base() {
    assert_eq!(
        unpack(FIXTURE, &base("yay")).unwrap_err(),
        SnapshotRefusal::Path
    );
}

#[test]
fn a_snapshot_needs_no_global_header_and_no_folder_entry() {
    let snapshot = unpack_entries(&required()).unwrap();
    assert_eq!(snapshot.files().len(), 2);
    assert_eq!(snapshot.srcinfo(), SRCINFO);
}

#[test]
fn a_file_debug_shows_its_name_and_size_never_its_bytes() {
    let file = SnapshotFile::new("PKGBUILD".parse().unwrap(), b"secret-ish".to_vec());
    assert_eq!(format!("{file:?}"), "SnapshotFile(PKGBUILD, 10 bytes)");
}

#[test]
fn links_are_refused() {
    assert_eq!(
        refused(with_required(vec![of_kind("demo/sym", b'2')])),
        SnapshotRefusal::Link
    );
    assert_eq!(
        refused(with_required(vec![of_kind("demo/hard", b'1')])),
        SnapshotRefusal::Link
    );
}

#[test]
fn anything_but_a_file_or_the_folder_is_refused_as_its_kind() {
    for kind in *b"3467SLKx" {
        assert_eq!(
            refused(with_required(vec![of_kind("demo/odd", kind)])),
            SnapshotRefusal::Kind,
            "typeflag {}",
            kind as char
        );
    }
}

#[test]
fn a_global_header_is_taken_first_only_and_small_only() {
    let mut late = required();
    late.push(global());
    assert_eq!(refused(late), SnapshotRefusal::Kind);
    let mut large = global();
    large.data = vec![b'a'; 513];
    let mut entries = vec![large];
    entries.append(&mut required());
    assert_eq!(refused(entries), SnapshotRefusal::Kind);
}

#[test]
fn a_folder_with_data_or_a_folder_kept_as_a_file_is_refused() {
    let mut sized = folder("demo/");
    sized.size = Some(512);
    sized.data = vec![0; 512];
    let mut entries = vec![sized];
    entries.append(&mut required());
    assert_eq!(refused(entries), SnapshotRefusal::Kind);
    assert_eq!(
        refused(with_required(vec![file("demo/", b"")])),
        SnapshotRefusal::Kind
    );
}

#[test]
fn a_subfolder_is_refused() {
    assert_eq!(
        refused(with_required(vec![folder("demo/sub/")])),
        SnapshotRefusal::Subfolder
    );
    assert_eq!(
        refused(with_required(vec![file("demo/sub/x", b"x")])),
        SnapshotRefusal::Subfolder
    );
}

#[test]
fn a_path_outside_the_base_folder_is_refused() {
    for path in [
        "other/PKGBUILD",
        "/demo/PKGBUILD",
        "demo/../x",
        "demo/a/../../x",
        "demo/.",
        "demo/..",
        "PKGBUILD",
        "demox/PKGBUILD",
    ] {
        assert_eq!(
            refused(with_required(vec![file(path, b"x")])),
            SnapshotRefusal::Path,
            "{path}"
        );
    }
    let not_utf8 = Entry {
        path: b"demo/\xff".to_vec(),
        kind: b'0',
        data: b"x".to_vec(),
        size: None,
    };
    assert_eq!(
        refused(with_required(vec![not_utf8])),
        SnapshotRefusal::Path
    );
}

#[test]
fn a_name_the_build_does_not_take_is_refused() {
    for path in ["demo/-rf", "demo/a b", "demo/a\\b", "demo/é"] {
        assert_eq!(
            refused(with_required(vec![file(path, b"x")])),
            SnapshotRefusal::Name,
            "{path}"
        );
    }
}

#[test]
fn a_file_given_twice_is_refused() {
    assert_eq!(
        refused(with_required(vec![file("demo/PKGBUILD", b"again")])),
        SnapshotRefusal::Duplicate
    );
}

#[test]
fn a_snapshot_without_its_pkgbuild_or_srcinfo_is_refused() {
    assert_eq!(
        refused(vec![file("demo/PKGBUILD", PKGBUILD)]),
        SnapshotRefusal::Missing
    );
    assert_eq!(
        refused(vec![file("demo/.SRCINFO", SRCINFO)]),
        SnapshotRefusal::Missing
    );
}

#[test]
fn the_file_count_is_capped_by_the_build_request() {
    let mut extra: Vec<Entry> = (2..RECIPE_FILES_MAX)
        .map(|n| file(&format!("demo/f{n}"), b"x"))
        .collect();
    let mut entries = vec![global(), folder("demo/")];
    entries.append(&mut required());
    entries.append(&mut extra);
    assert_eq!(
        unpack_entries(&entries).unwrap().files().len(),
        RECIPE_FILES_MAX
    );
    // One file more, with no global header: the files' cap.
    let mut entries = vec![folder("demo/")];
    entries.append(&mut required());
    entries.extend((2..=RECIPE_FILES_MAX).map(|n| file(&format!("demo/f{n}"), b"x")));
    assert_eq!(refused(entries), SnapshotRefusal::TooManyFiles);
}

#[test]
fn the_entry_count_is_capped() {
    let mut entries = vec![global(), folder("demo/")];
    entries.append(&mut required());
    entries.extend((2..RECIPE_FILES_MAX).map(|n| file(&format!("demo/f{n}"), b"x")));
    entries.push(folder("demo/"));
    assert_eq!(entries.len(), ENTRIES_MAX + 1);
    assert_eq!(refused(entries), SnapshotRefusal::TooManyEntries);
}

#[test]
fn a_file_over_its_cap_is_refused() {
    let at_cap = vec![b'a'; RECIPE_FILE_MAX_BYTES as usize];
    assert!(unpack_entries(&with_required(vec![file("demo/big", &at_cap)])).is_ok());
    let over = vec![b'a'; RECIPE_FILE_MAX_BYTES as usize + 1];
    assert_eq!(
        refused(with_required(vec![file("demo/big", &over)])),
        SnapshotRefusal::FileTooLarge
    );
}

#[test]
fn the_files_together_are_capped() {
    let full = vec![b'a'; RECIPE_FILE_MAX_BYTES as usize];
    let count = (RECIPE_NODE_MAX_BYTES / RECIPE_FILE_MAX_BYTES) as usize;
    let extra: Vec<Entry> = (0..count)
        .map(|n| file(&format!("demo/f{n}"), &full))
        .collect();
    assert_eq!(
        refused(with_required(extra)),
        SnapshotRefusal::RecipeTooLarge
    );
}

#[test]
fn a_header_size_past_the_stream_is_a_broken_tar() {
    let mut short = file("demo/short", b"x");
    short.size = Some(4096);
    let mut bytes = tar(&with_required(vec![]));
    bytes.truncate(bytes.len() - 1024);
    bytes.extend_from_slice(&header(&short));
    bytes.extend_from_slice(&[b'x'; 512]);
    assert_eq!(
        unpack(&gzip(&bytes), &base("demo")).unwrap_err(),
        SnapshotRefusal::Tar
    );
}

#[test]
fn a_download_over_its_cap_is_refused_before_it_is_read() {
    let mut gz = vec![0x1f, 0x8b];
    gz.resize(SNAPSHOT_MAX_BYTES as usize + 1, 0);
    assert_eq!(
        unpack(&gz, &base("demo")).unwrap_err(),
        SnapshotRefusal::CompressedTooLarge
    );
}

#[test]
fn bytes_that_are_not_gzip_or_a_broken_stream_are_refused_as_gzip() {
    let plain = tar(&required());
    assert_eq!(
        unpack(&plain, &base("demo")).unwrap_err(),
        SnapshotRefusal::Gzip
    );
    let mut truncated = gzip(&tar(&required()));
    truncated.truncate(truncated.len() - 8);
    assert_eq!(
        unpack(&truncated, &base("demo")).unwrap_err(),
        SnapshotRefusal::Gzip
    );
    let mut damaged = gzip(&tar(&required()));
    let crc = damaged.len() - 8;
    damaged[crc] ^= 0xff;
    assert_eq!(
        unpack(&damaged, &base("demo")).unwrap_err(),
        SnapshotRefusal::Gzip
    );
}

#[test]
fn an_archive_that_inflates_past_its_cap_stops_there() {
    // A valid snapshot and then zeros: tar stops at its end blocks, the
    // rest is read to check the stream and stops at the cap.
    let mut bytes = tar(&required());
    bytes.resize(TAR_MAX_BYTES as usize + 1, 0);
    let gz = gzip(&bytes);
    assert!((gz.len() as u64) < SNAPSHOT_MAX_BYTES);
    assert_eq!(
        unpack(&gz, &base("demo")).unwrap_err(),
        SnapshotRefusal::TooLarge
    );
    let mut fits = tar(&required());
    fits.resize(TAR_MAX_BYTES as usize, 0);
    assert!(unpack(&gzip(&fits), &base("demo")).is_ok());
}

#[test]
fn a_recipe_at_every_cap_unpacks_with_git_archive_record_padding() {
    let full = vec![b'a'; RECIPE_FILE_MAX_BYTES as usize];
    let count = (RECIPE_NODE_MAX_BYTES / RECIPE_FILE_MAX_BYTES) as usize - 1;
    let last = RECIPE_FILE_MAX_BYTES as usize - PKGBUILD.len() - SRCINFO.len();
    let mut extra: Vec<Entry> = (0..count)
        .map(|n| file(&format!("demo/f{n}"), &full))
        .collect();
    extra.push(file("demo/last", &vec![b'b'; last]));
    // Small files up to the file count, so that every entry cap is met too.
    let room = RECIPE_FILES_MAX - 2 - extra.len();
    let mut entries = with_required(extra);
    entries.extend((0..room).map(|n| file(&format!("demo/e{n}"), b"")));
    assert_eq!(entries.len(), ENTRIES_MAX);
    let mut bytes = tar(&entries);
    bytes.resize(bytes.len().div_ceil(10240) * 10240, 0);
    assert!(bytes.len() as u64 <= TAR_MAX_BYTES);
    let snapshot = unpack(&gzip(&bytes), &base("demo")).unwrap();
    assert_eq!(snapshot.files().len(), RECIPE_FILES_MAX);
    let total: usize = snapshot.files().iter().map(|file| file.bytes.len()).sum();
    assert_eq!(total as u64, RECIPE_NODE_MAX_BYTES);
}

// ---------------------------------------------------------------- the commit

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// The snapshot a global header of `data` gives (`None`: no header at all).
fn commit_after(data: Option<&[u8]>) -> Option<CommitId> {
    let mut entries = Vec::new();
    if let Some(data) = data {
        let mut header = global();
        header.data = data.to_vec();
        entries.push(header);
    }
    entries.push(folder("demo/"));
    entries.append(&mut required());
    unpack_entries(&entries)
        .expect("the header never refuses the snapshot")
        .commit()
}

#[test]
fn the_commit_is_the_global_headers_comment_when_it_is_one_sha1() {
    let snapshot = unpack(FIXTURE, &base("paru")).unwrap();
    assert_eq!(snapshot.commit(), Some(COMMIT.parse().unwrap()));
    assert_eq!(
        commit_after(Some(format!("52 comment={COMMIT}\n").as_bytes())),
        Some(COMMIT.parse().unwrap())
    );
    // Other records around it do not matter.
    let other = format!("20 mtime=1700000000\n52 comment={COMMIT}\n");
    assert_eq!(
        commit_after(Some(other.as_bytes())),
        Some(COMMIT.parse().unwrap())
    );
}

#[test]
fn a_missing_or_malformed_commit_is_none_and_never_a_refusal() {
    // No header, no commit.
    assert_eq!(commit_after(None), None);
    assert_eq!(unpack_entries(&required()).unwrap().commit(), None);
    let upper = format!("52 comment={}\n", COMMIT.to_uppercase());
    let sha256 = format!("76 comment={}\n", "ab".repeat(32));
    let twice = format!("52 comment={COMMIT}\n52 comment={COMMIT}\n");
    let spaced = format!("53 comment={COMMIT} \n");
    for (what, data) in [
        ("empty", String::new()),
        ("no comment", "20 mtime=1700000000\n".to_string()),
        ("short", "28 comment=0123456789abcdef\n".to_string()),
        ("long", format!("53 comment={COMMIT}0\n")),
        ("upper case", upper),
        ("not hex", format!("52 comment={}\n", "g".repeat(40))),
        ("a sha256, not a commit", sha256),
        ("given twice", twice),
        ("trailing space", spaced),
        ("length too small", format!("10 comment={COMMIT}\n")),
        ("length too large", format!("99 comment={COMMIT}\n")),
        ("length not digits", format!("5x comment={COMMIT}\n")),
        ("no length", format!("comment={COMMIT}\n")),
        ("no newline", format!("51 comment={COMMIT}")),
        ("record cut short", "52 comment=0123".to_string()),
    ] {
        assert_eq!(commit_after(Some(data.as_bytes())), None, "{what}");
    }
    // Not UTF-8.
    let mut bytes = b"52 comment=".to_vec();
    bytes.extend_from_slice(&[0xff; 40]);
    bytes.push(b'\n');
    assert_eq!(commit_after(Some(&bytes)), None);
}
