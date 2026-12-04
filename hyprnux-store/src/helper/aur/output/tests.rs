//! The output folder's checks, in sandboxes under the tests' scratch
//! folder.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use super::*;
use crate::helper::root::HelperRoot;
use crate::test_support::Scratch;

const ID: &str = "0123456789abcdef0123456789abcdef";
const FILE: &str = "foo-1.0-1-x86_64.pkg.tar.zst";
const CALLER: u32 = 1000;
const PAYLOAD: &[u8] = b"not a package: root never parses it here";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn sha(bytes: &[u8]) -> String {
    crate::hex::hex(&Sha256::digest(bytes))
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A sandbox with `var/cache/hyprnux-store/built/<ID>/` holding `FILE`
/// and its record, as the build leaves them.
struct Built {
    _scratch: Scratch,
    root: HelperRoot,
    dir: PathBuf,
}

impl Built {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let base = scratch.path().join("root");
        let mut here = base.clone();
        fs::create_dir(&here).unwrap();
        set_mode(&here, 0o755);
        for part in ["var", "cache", "hyprnux-store", "built", ID] {
            here.push(part);
            fs::create_dir(&here).unwrap();
            set_mode(&here, 0o755);
        }
        let root = HelperRoot::sandbox(&base, rustix::process::geteuid().as_raw()).unwrap();
        let built = Self {
            _scratch: scratch,
            root,
            dir: here,
        };
        built.write(FILE, PAYLOAD);
        built.write_record(&record(PAYLOAD, now()));
        built
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        let path = self.dir.join(name);
        fs::write(&path, bytes).unwrap();
        set_mode(&path, OUTPUT_FILE_MODE);
    }

    fn write_record(&self, value: &Value) {
        self.write(RECORD_FILE, &serde_json::to_vec(value).unwrap());
    }

    fn check(&self, request: &[BuiltFile]) -> Result<Output, Box<AurRefusal>> {
        check(&self.root, &ID.parse().unwrap(), request, CALLER, now())
    }

    fn check_one(&self) -> Result<Output, Box<AurRefusal>> {
        self.check(&[wanted(FILE, PAYLOAD)])
    }
}

fn record(payload: &[u8], time: u64) -> Value {
    json!({
        "uid": CALLER,
        "time": time,
        "nodes": [{
            "base": "foo",
            "version": "1.0-1",
            "pkgnames": ["foo"],
            "network": false,
            "recipe": [{"name": "PKGBUILD", "sha256": sha(b"PKGBUILD")}],
            "packages": [{
                "file": FILE,
                "name": "foo",
                "sha256": sha(payload),
                "size": payload.len(),
                "install": null,
            }],
        }],
    })
}

fn wanted(name: &str, payload: &[u8]) -> BuiltFile {
    BuiltFile {
        name: name.parse().unwrap(),
        sha256: sha(payload).parse().unwrap(),
    }
}

fn code(result: Result<Output, Box<AurRefusal>>) -> (AurRefusalCode, Option<AurReason>) {
    let refusal = result.expect_err("refused");
    (refusal.code, refusal.detail.reason)
}

const UNSAFE: (AurRefusalCode, Option<AurReason>) = (AurRefusalCode::UnsafeInstall, None);
const CHANGED: (AurRefusalCode, Option<AurReason>) = (AurRefusalCode::Changed, None);
const EXPIRED: (AurRefusalCode, Option<AurReason>) =
    (AurRefusalCode::BuildCheck, Some(AurReason::Expired));

#[test]
fn a_build_s_output_is_checked_and_hashed() {
    let built = Built::new("aur-output-ok");
    let output = built.check_one().unwrap();
    assert_eq!(output.id.as_str(), ID);
    assert_eq!(output.files.len(), 1);
    assert_eq!(output.files[0].name.as_str(), FILE);
    assert_eq!(output.files[0].sha256.to_hex(), sha(PAYLOAD));
    assert_eq!(output.files[0].size, PAYLOAD.len() as u64);
    assert_eq!(output.record.uid, CALLER);
}

#[test]
fn a_missing_output_has_expired() {
    let built = Built::new("aur-output-missing");
    fs::remove_dir_all(&built.dir).unwrap();
    assert_eq!(code(built.check_one()), EXPIRED);
    fs::remove_dir(built.dir.parent().unwrap()).unwrap();
    assert_eq!(code(built.check_one()), EXPIRED);
}

#[test]
fn another_person_s_output_refuses() {
    let built = Built::new("aur-output-uid");
    let mut value = record(PAYLOAD, now());
    value["uid"] = json!(CALLER + 1);
    built.write_record(&value);
    assert_eq!(
        code(built.check_one()),
        (AurRefusalCode::BuildCheck, Some(AurReason::OtherUser))
    );
}

#[test]
fn an_old_or_future_output_has_expired() {
    let built = Built::new("aur-output-age");
    built.write_record(&record(PAYLOAD, now() - OUTPUT_MAX_AGE_SECS - 5));
    assert_eq!(code(built.check_one()), EXPIRED);
    built.write_record(&record(PAYLOAD, now() + 60));
    assert_eq!(code(built.check_one()), EXPIRED);
    // The record's time is fresh, the folder's is not.
    built.write_record(&record(PAYLOAD, now()));
    let old = now() - OUTPUT_MAX_AGE_SECS - 5;
    let old = rustix::fs::Timespec {
        tv_sec: old as i64,
        tv_nsec: 0,
    };
    rustix::fs::utimensat(
        rustix::fs::CWD,
        &built.dir,
        &rustix::fs::Timestamps {
            last_access: old,
            last_modification: old,
        },
        AtFlags::empty(),
    )
    .unwrap();
    assert_eq!(code(built.check_one()), EXPIRED);
    // Exactly at the bound: still fresh.
    assert!(fresh(100, 100 + OUTPUT_MAX_AGE_SECS));
    assert!(!fresh(100, 101 + OUTPUT_MAX_AGE_SECS));
    assert!(!fresh(101, 100));
}

#[test]
fn a_file_swapped_for_a_link_refuses() {
    let built = Built::new("aur-output-link");
    let elsewhere = built.dir.parent().unwrap().join("elsewhere");
    fs::write(&elsewhere, PAYLOAD).unwrap();
    fs::remove_file(built.dir.join(FILE)).unwrap();
    symlink(&elsewhere, built.dir.join(FILE)).unwrap();
    assert_eq!(code(built.check_one()), UNSAFE);
    // The record through a link.
    let built = Built::new("aur-output-record-link");
    let record_elsewhere = built.dir.parent().unwrap().join("record");
    fs::rename(built.dir.join(RECORD_FILE), &record_elsewhere).unwrap();
    symlink(&record_elsewhere, built.dir.join(RECORD_FILE)).unwrap();
    assert_eq!(code(built.check_one()), UNSAFE);
    // The output folder itself a link to a good one.
    let built = Built::new("aur-output-dir-link");
    let moved = built.dir.with_file_name("moved");
    fs::rename(&built.dir, &moved).unwrap();
    symlink(&moved, &built.dir).unwrap();
    assert_eq!(code(built.check_one()), UNSAFE);
}

#[test]
fn a_hard_link_another_mode_a_fifo_or_another_name_refuses() {
    let built = Built::new("aur-output-nlink");
    fs::hard_link(
        built.dir.join(FILE),
        built.dir.parent().unwrap().join("second"),
    )
    .unwrap();
    assert_eq!(code(built.check_one()), UNSAFE);

    for mode in [0o664, 0o600, 0o755, 0o4644] {
        let built = Built::new("aur-output-mode");
        set_mode(&built.dir.join(FILE), mode);
        assert_eq!(code(built.check_one()), UNSAFE, "{mode:o}");
    }

    let built = Built::new("aur-output-dir-mode");
    set_mode(&built.dir, 0o775);
    assert_eq!(code(built.check_one()), UNSAFE);

    // A FIFO in a file's place: refused without blocking.
    let built = Built::new("aur-output-fifo");
    fs::remove_file(built.dir.join(FILE)).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        built.dir.join(FILE),
        FileType::Fifo,
        Mode::from_raw_mode(0o644),
        0,
    )
    .unwrap();
    assert_eq!(code(built.check_one()), UNSAFE);

    // A name the record does not list, or a listed file missing.
    let built = Built::new("aur-output-extra");
    built.write("extra.pkg.tar.zst", b"x");
    assert_eq!(code(built.check_one()), UNSAFE);
    let built = Built::new("aur-output-gone");
    fs::remove_file(built.dir.join(FILE)).unwrap();
    assert_eq!(code(built.check_one()), UNSAFE);
    let built = Built::new("aur-output-subdir");
    fs::create_dir(built.dir.join("sub")).unwrap();
    assert_eq!(code(built.check_one()), UNSAFE);
}

#[test]
fn an_unreadable_record_refuses() {
    let built = Built::new("aur-output-record");
    built.write(RECORD_FILE, b"{\"uid\":1000}");
    assert_eq!(code(built.check_one()), UNSAFE);
    built.write(RECORD_FILE, &vec![b' '; RECORD_MAX_BYTES as usize + 1]);
    assert_eq!(code(built.check_one()), UNSAFE);
    fs::remove_file(built.dir.join(RECORD_FILE)).unwrap();
    assert_eq!(code(built.check_one()), UNSAFE);
}

#[test]
fn a_file_that_is_not_the_one_reviewed_has_changed() {
    let built = Built::new("aur-output-sha");
    // Not in the record.
    assert_eq!(
        code(built.check(&[wanted("bar-1.0-1-x86_64.pkg.tar.zst", PAYLOAD)])),
        CHANGED
    );
    // The request's sha256 is not the record's.
    assert_eq!(code(built.check(&[wanted(FILE, b"other")])), CHANGED);
    // The bytes are not what the record and the request say.
    built.write(FILE, b"not a package: root never parses it HERE");
    assert_eq!(code(built.check_one()), CHANGED);
}

#[test]
fn a_size_other_than_the_record_s_refuses() {
    let built = Built::new("aur-output-size");
    let mut value = record(PAYLOAD, now());
    value["nodes"][0]["packages"][0]["size"] = json!(PAYLOAD.len() + 1);
    built.write_record(&value);
    assert_eq!(code(built.check_one()), CHANGED);
    // The caps come before the size is compared or a byte is read.
    let built = Built::new("aur-output-cap");
    let mut value = record(PAYLOAD, now());
    value["nodes"][0]["packages"][0]["size"] = json!(OUTPUT_FILE_MAX_BYTES + 1);
    built.write_record(&value);
    let file = fs::OpenOptions::new()
        .write(true)
        .open(built.dir.join(FILE))
        .unwrap();
    file.set_len(OUTPUT_FILE_MAX_BYTES + 1).unwrap();
    assert_eq!(code(built.check_one()), UNSAFE);
}

#[test]
fn the_output_is_removed_and_its_parent_kept() {
    let built = Built::new("aur-output-remove");
    let output = built.check_one().unwrap();
    output.remove().unwrap();
    assert!(!built.dir.exists());
    assert!(built.dir.parent().unwrap().is_dir());
}

#[test]
fn the_output_is_not_removed_through_a_swapped_name() {
    let built = Built::new("aur-output-remove-swap");
    let output = built.check_one().unwrap();
    // `<id>` now names another folder: the held one is emptied, the other
    // is left.
    let moved = built.dir.with_file_name("moved");
    fs::rename(&built.dir, &moved).unwrap();
    fs::create_dir(&built.dir).unwrap();
    fs::write(built.dir.join("keep"), b"keep").unwrap();
    assert_eq!(output.remove(), Err(Errno::STALE));
    assert!(built.dir.join("keep").is_file());
}
