//! The Flathub answer on a sandbox state folder: written once the person
//! answered, read back, and read as no answer (the card shows) for any
//! deviation. The files planted here are written by hand from the format in
//! the module docs; the real ones are recorded later on the bench.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;

use rustix::fs::{FileType, Mode};

use super::*;
use crate::private_dir::temp_name;
use crate::test_support::Scratch;

/// A file as the store writes it, made by hand.
const ADDED: &str = r#"{"version":1,"answer":"added","at":1790000000}"#;
const DECLINED: &str = r#"{"version":1,"answer":"declined","at":1790000000}"#;

fn state(scratch: &Scratch) -> StateDir {
    StateDir::Sandbox(scratch.path().join("state"))
}

fn folder(scratch: &Scratch) -> StateFolder {
    state(scratch).open().unwrap().unwrap()
}

fn path(scratch: &Scratch) -> PathBuf {
    scratch.path().join("state/hyprnux-store").join(NAME)
}

fn record(answer: Answer, at: u64) -> OfferRecord {
    OfferRecord { answer, at }
}

/// `text` as the file, made by hand, with `mode`.
fn plant(scratch: &Scratch, text: &str, mode: u32) {
    folder(scratch);
    fs::write(path(scratch), text).unwrap();
    fs::set_permissions(path(scratch), fs::Permissions::from_mode(mode)).unwrap();
}

fn temp_files(scratch: &Scratch) -> Vec<String> {
    fs::read_dir(folder(scratch).path())
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
        .filter(|name| name.starts_with(&format!(".{NAME}.tmp-")))
        .collect()
}

#[test]
fn each_answer_is_written_as_the_documented_file_and_read_back() {
    for (answer, word) in [
        (Answer::Added, "added"),
        (Answer::AddedUnverified, "added_unverified"),
        (Answer::Declined, "declined"),
    ] {
        let scratch = Scratch::new("flathub-offer-round-trip");
        let state = state(&scratch);
        assert_eq!(read(&state), None);
        let given = record(answer, 1_790_000_000);
        write(&state, &given).unwrap();
        assert_eq!(read(&state), Some(given), "{word}");
        // The bytes are the format of the module docs, and nothing else.
        assert_eq!(
            fs::read_to_string(path(&scratch)).unwrap(),
            format!("{{\"version\":1,\"answer\":\"{word}\",\"at\":1790000000}}\n")
        );
        let mode = fs::metadata(path(&scratch)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{word}");
        let folder_mode = fs::metadata(folder(&scratch).path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(folder_mode, 0o700, "{word}");
        assert!(temp_files(&scratch).is_empty(), "{word}");
    }
}

#[test]
fn a_file_made_by_hand_reads_as_the_answer_it_says() {
    let scratch = Scratch::new("flathub-offer-planted");
    let state = state(&scratch);
    plant(&scratch, ADDED, 0o600);
    assert_eq!(read(&state), Some(record(Answer::Added, 1_790_000_000)));
    plant(
        &scratch,
        r#"{"version":1,"answer":"added_unverified","at":0}"#,
        0o600,
    );
    assert_eq!(read(&state), Some(record(Answer::AddedUnverified, 0)));
    // A trailing newline, as written.
    plant(&scratch, &format!("{DECLINED}\n"), 0o600);
    assert_eq!(read(&state), Some(record(Answer::Declined, 1_790_000_000)));
}

#[test]
fn a_missing_file_reads_as_no_answer() {
    let scratch = Scratch::new("flathub-offer-missing");
    assert_eq!(read(&state(&scratch)), None);
    // The folder is there now, and still no file.
    assert_eq!(read(&state(&scratch)), None);
}

#[test]
fn the_refusing_seam_reads_nothing_and_writes_nothing() {
    assert_eq!(read(&StateDir::Refuse), None);
    write(&StateDir::Refuse, &record(Answer::Declined, 1)).unwrap();
    assert_eq!(read(&StateDir::Refuse), None);
}

#[test]
fn a_declined_answer_holds_across_reads_and_new_holders_of_the_folder() {
    let scratch = Scratch::new("flathub-offer-declined");
    write(&state(&scratch), &record(Answer::Declined, 1_790_000_000)).unwrap();
    // Each read opens the folder again, as a relaunch does.
    for _ in 0..3 {
        assert_eq!(
            read(&state(&scratch)),
            Some(record(Answer::Declined, 1_790_000_000))
        );
    }
    // Only a read of the file decides: a no never reads as another answer.
    plant(&scratch, DECLINED, 0o600);
    assert_eq!(
        read(&state(&scratch)).map(|found| found.answer),
        Some(Answer::Declined)
    );
}

#[test]
fn the_last_answer_replaces_the_one_before() {
    let scratch = Scratch::new("flathub-offer-replaced");
    let state = state(&scratch);
    write(&state, &record(Answer::Declined, 10)).unwrap();
    write(&state, &record(Answer::Added, 20)).unwrap();
    assert_eq!(read(&state), Some(record(Answer::Added, 20)));
    write(&state, &record(Answer::AddedUnverified, 30)).unwrap();
    assert_eq!(read(&state), Some(record(Answer::AddedUnverified, 30)));
    assert!(temp_files(&scratch).is_empty());
}

#[test]
fn a_file_out_of_the_rules_reads_as_no_answer() {
    let scratch = Scratch::new("flathub-offer-deviations");
    let state = state(&scratch);
    plant(&scratch, ADDED, 0o600);
    assert!(read(&state).is_some());
    for bad in [
        // Another version, older or newer.
        r#"{"version":2,"answer":"added","at":1790000000}"#,
        r#"{"version":0,"answer":"added","at":1790000000}"#,
        r#"{"answer":"added","at":1790000000}"#,
        // A field this version does not know.
        r#"{"version":1,"answer":"added","at":1790000000,"remote":"flathub"}"#,
        r#"{"version":1,"answer":"added","at":1790000000,"url":"https://example.invalid/"}"#,
        // A field missing.
        r#"{"version":1,"at":1790000000}"#,
        r#"{"version":1,"answer":"added"}"#,
        // An answer that is not one of the three, or not as written.
        r#"{"version":1,"answer":"accepted","at":1790000000}"#,
        r#"{"version":1,"answer":"Added","at":1790000000}"#,
        r#"{"version":1,"answer":"added-unverified","at":1790000000}"#,
        r#"{"version":1,"answer":"","at":1790000000}"#,
        r#"{"version":1,"answer":true,"at":1790000000}"#,
        // A time that is not a count of seconds.
        r#"{"version":1,"answer":"added","at":-1}"#,
        r#"{"version":1,"answer":"added","at":1.5}"#,
        r#"{"version":1,"answer":"added","at":"1790000000"}"#,
        r#"{"version":1,"answer":"added","at":18446744073709551616}"#,
        // A version that is not a number.
        r#"{"version":"1","answer":"added","at":1790000000}"#,
        // Not a JSON object, or not only one.
        "not json",
        "",
        "null",
        "[]",
        r#""added""#,
        r#"{"version":1,"answer":"added","at":1790000000} {"version":1}"#,
        r#"{"version":1,"answer":"added","at":1790000000}x"#,
        r#"{"version":1,"answer":"added","at":1790000000"#,
    ] {
        plant(&scratch, bad, 0o600);
        assert_eq!(read(&state), None, "{bad}");
    }
    // The good file still reads, so each refusal above was for its own fault.
    plant(&scratch, ADDED, 0o600);
    assert!(read(&state).is_some());
}

#[test]
fn a_file_of_the_wrong_size_reads_as_no_answer_and_the_limit_is_exact() {
    let scratch = Scratch::new("flathub-offer-size");
    let state = state(&scratch);
    // Valid JSON padded with spaces: only the size is wrong.
    let padded = |len: usize| format!("{ADDED}{}", " ".repeat(len - ADDED.len()));
    plant(&scratch, &padded(MAX_FILE), 0o600);
    assert_eq!(read(&state), Some(record(Answer::Added, 1_790_000_000)));
    plant(&scratch, &padded(MAX_FILE + 1), 0o600);
    assert_eq!(read(&state), None);
    // The 5 KiB file of the spec.
    plant(&scratch, &padded(5 * 1024), 0o600);
    assert_eq!(read(&state), None);
    // Much larger: the read stops at the limit and refuses.
    plant(&scratch, &padded(MAX_FILE * 64), 0o600);
    assert_eq!(read(&state), None);
}

#[test]
fn what_is_written_stays_far_under_the_limit() {
    let scratch = Scratch::new("flathub-offer-small");
    write(&state(&scratch), &record(Answer::AddedUnverified, u64::MAX)).unwrap();
    let len = fs::metadata(path(&scratch)).unwrap().len();
    assert!(len < 128, "{len}");
    assert_eq!(
        read(&state(&scratch)),
        Some(record(Answer::AddedUnverified, u64::MAX))
    );
}

#[test]
fn a_file_open_to_others_or_someone_elses_reads_as_no_answer() {
    let scratch = Scratch::new("flathub-offer-owner");
    let state = state(&scratch);
    for mode in [0o644, 0o640, 0o604, 0o660, 0o666] {
        plant(&scratch, ADDED, mode);
        assert_eq!(read(&state), None, "{mode:o}");
    }
    plant(&scratch, ADDED, 0o600);
    assert!(read(&state).is_some());
    // Closed to others, but not the user's: the folder is checked against
    // another owner.
    let uid = rustix::process::geteuid().as_raw();
    let foreign = folder(&scratch).with_uid(uid + 1);
    assert_eq!(read_in(&foreign), None);
    assert!(read_in(&folder(&scratch)).is_some());
}

#[test]
fn a_link_fifo_or_folder_at_the_name_reads_as_no_answer() {
    let scratch = Scratch::new("flathub-offer-link");
    let state = state(&scratch);
    folder(&scratch);
    // A link to a good file of ours.
    let elsewhere = scratch.path().join("elsewhere.json");
    fs::write(&elsewhere, ADDED).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&elsewhere, path(&scratch)).unwrap();
    assert_eq!(read(&state), None);
    // A dangling link.
    fs::remove_file(path(&scratch)).unwrap();
    symlink(scratch.path().join("nowhere.json"), path(&scratch)).unwrap();
    assert_eq!(read(&state), None);
    // A fifo: opened without waiting, refused.
    fs::remove_file(path(&scratch)).unwrap();
    rustix::fs::mknodat(
        folder(&scratch).fd(),
        NAME,
        FileType::Fifo,
        Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    assert_eq!(read(&state), None);
    // A folder.
    fs::remove_file(path(&scratch)).unwrap();
    fs::create_dir(path(&scratch)).unwrap();
    assert_eq!(read(&state), None);
}

#[test]
fn a_write_replaces_a_link_and_never_writes_through_it() {
    let scratch = Scratch::new("flathub-offer-link-write");
    let state = state(&scratch);
    folder(&scratch);
    let target = scratch.path().join("target.json");
    fs::write(&target, "someone else's").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&target, path(&scratch)).unwrap();
    // The temporary file's own name is a link too.
    let planted = folder(&scratch).path().join(temp_name(NAME));
    symlink(&target, &planted).unwrap();
    write(&state, &record(Answer::Declined, 5)).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"someone else's");
    assert!(fs::symlink_metadata(path(&scratch))
        .unwrap()
        .file_type()
        .is_file());
    assert_eq!(read(&state), Some(record(Answer::Declined, 5)));
    assert!(temp_files(&scratch).is_empty());
}

#[test]
fn a_failed_write_leaves_the_previous_answer_and_no_temporary_file() {
    let scratch = Scratch::new("flathub-offer-failed-write");
    let state = state(&scratch);
    write(&state, &record(Answer::Declined, 7)).unwrap();
    let before = fs::read(path(&scratch)).unwrap();
    let err = write_in(&folder(&scratch), &record(Answer::Added, 8), |out, _| {
        out.write_all(b"{\"vers")?;
        Err(std::io::Error::other("injected"))
    })
    .unwrap_err();
    assert!(matches!(err, OfferWriteError::Folder(_)), "{err}");
    assert_eq!(fs::read(path(&scratch)).unwrap(), before);
    assert_eq!(read(&state), Some(record(Answer::Declined, 7)));
    assert!(temp_files(&scratch).is_empty());

    // A rename that fails (a folder holds the name): the same, and the
    // answer reads as none.
    fs::remove_file(path(&scratch)).unwrap();
    fs::create_dir_all(path(&scratch).join("inside")).unwrap();
    assert!(write(&state, &record(Answer::Added, 9)).is_err());
    assert!(temp_files(&scratch).is_empty());
    assert!(path(&scratch).join("inside").is_dir());
    assert_eq!(read(&state), None);
}

#[test]
fn a_state_folder_that_cannot_be_trusted_is_neither_read_nor_written() {
    let scratch = Scratch::new("flathub-offer-state");
    let base = scratch.path().join("state");
    fs::create_dir(&base).unwrap();
    // A base others may write to.
    fs::set_permissions(&base, fs::Permissions::from_mode(0o775)).unwrap();
    let state = StateDir::Sandbox(base.clone());
    let err = write(&state, &record(Answer::Declined, 1)).unwrap_err();
    assert!(matches!(err, OfferWriteError::State(_)), "{err}");
    assert_eq!(read(&state), None);
    assert!(!base.join("hyprnux-store").exists());
    // The folder itself open to its group.
    fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir(base.join("hyprnux-store")).unwrap();
    fs::set_permissions(
        base.join("hyprnux-store"),
        fs::Permissions::from_mode(0o770),
    )
    .unwrap();
    fs::write(base.join("hyprnux-store").join(NAME), ADDED).unwrap();
    fs::set_permissions(
        base.join("hyprnux-store").join(NAME),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert_eq!(read(&state), None);
    assert!(matches!(
        write(&state, &record(Answer::Added, 1)).unwrap_err(),
        OfferWriteError::State(_)
    ));
}

#[test]
fn answers_written_at_the_same_time_never_break_the_file() {
    let scratch = Scratch::new("flathub-offer-concurrent");
    let state = state(&scratch);
    // Every write shares one temporary file's name: without the lock, one
    // write renames the file another is still filling, or finds it gone.
    std::thread::scope(|scope| {
        for thread in 0..8_u64 {
            let state = &state;
            scope.spawn(move || {
                for round in 0..8_u64 {
                    let answer = match round % 3 {
                        0 => Answer::Added,
                        1 => Answer::AddedUnverified,
                        _ => Answer::Declined,
                    };
                    write(state, &record(answer, thread * 100 + round)).unwrap();
                }
            });
        }
    });
    let last = read(&state).expect("the file reads as one whole answer");
    assert!(last.at / 100 < 8 && last.at % 100 < 8, "{}", last.at);
    assert!(temp_files(&scratch).is_empty());
}
