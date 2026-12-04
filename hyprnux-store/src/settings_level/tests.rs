//! Settings' Advanced switch as the store reads it: only a `true`
//! `showAdvanced` in a small regular file is Advanced, a save of Settings
//! flips the level through the watch, and `--qa-level` neither reads nor
//! follows the file. Every file is a sandbox's; nothing waits on a timer
//! but a failure guard.

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::test_support::Scratch;

/// A failure guard: each wait ends at the read it waits for.
const GUARD: Duration = Duration::from_secs(20);

/// Settings' own save: a temporary file renamed over the name.
fn save(config_home: &Path, text: &[u8]) {
    let path = path_in(config_home);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let staged = path.with_extension("json.tmp");
    std::fs::write(&staged, text).unwrap();
    std::fs::rename(&staged, &path).unwrap();
}

/// `$XDG_CONFIG_HOME` set to `sandbox`, as the store resolves it: the XDG
/// rule shared with Settings, then the store's own scope check (a folder
/// of this user that nobody else may write to).
fn config_home_of(sandbox: &Path) -> PathBuf {
    let resolved = hyprnux_appearance::xdg::base_dir(
        Some(sandbox),
        None,
        hyprnux_appearance::xdg::CONFIG_HOME_SUFFIX,
    )
    .unwrap();
    crate::i18n::language::Scope::new(rustix::process::geteuid().as_raw(), Some(resolved))
        .config_home()
        .expect("the sandbox is this user's own folder")
        .to_path_buf()
}

#[test]
fn only_a_true_show_advanced_is_advanced() {
    use Level::{Advanced, Basic};
    let scratch = Scratch::new("settings-level-read");
    let home = scratch.path();
    let path = path_in(home);
    assert_eq!(read(&path), Basic, "no file");
    let cases: [(&[u8], Level); 13] = [
        (br#"{"showAdvanced": true}"#, Advanced),
        // Settings' other keys, and a future version's, are skipped.
        (
            br#"{"showAdvanced": true, "selectedAdapter": {"wifi": "aa:bb"}, "later": [1, {"x": null}]}"#,
            Advanced,
        ),
        (br#"{"showAdvanced": false}"#, Basic),
        (br#"{}"#, Basic),
        (br#"{"showadvanced": true}"#, Basic),
        (br#"{"showAdvanced": "true"}"#, Basic),
        (br#"{"showAdvanced": 1}"#, Basic),
        (br#"{"showAdvanced": null}"#, Basic),
        (br#"{"showAdvanced": true, "showAdvanced": true}"#, Basic),
        (br#"[true]"#, Basic),
        (b"true", Basic),
        (br#"{"showAdvanced": tru"#, Basic),
        (b"", Basic),
    ];
    for (text, level) in cases {
        save(home, text);
        assert_eq!(read(&path), level, "{}", String::from_utf8_lossy(text));
    }
}

#[test]
fn a_file_over_the_cap_or_not_a_file_is_basic() {
    let scratch = Scratch::new("settings-level-bounds");
    let home = scratch.path();
    let path = path_in(home);
    let padded = |size: u64| {
        let head = br#"{"showAdvanced": true, "pad": ""#;
        let tail = br#""}"#;
        let pad = usize::try_from(size).unwrap() - head.len() - tail.len();
        [head.as_slice(), &vec![b'x'; pad], tail.as_slice()].concat()
    };
    save(home, &padded(MAX_BYTES));
    assert_eq!(read(&path), Level::Advanced, "at the cap");
    save(home, &padded(MAX_BYTES + 1));
    assert_eq!(read(&path), Level::Basic, "one byte over");

    // A folder at the name.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert_eq!(read(&path), Level::Basic);
    std::fs::remove_dir(&path).unwrap();
    // A FIFO with no writer: refused at once, never waited on.
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &path,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    assert_eq!(read(&path), Level::Basic);
}

/// The watch follows the file from a config folder where Settings never
/// saved yet: each save (a rename, as Settings makes it) or edit in place
/// is read again, and its level sent. Dropping the watch ends its thread.
#[test]
fn a_save_of_settings_flips_the_level_and_dropping_the_watch_ends_it() {
    let scratch = Scratch::new("settings-level-follow");
    let config_home = config_home_of(scratch.path());
    let (sent, levels) = mpsc::channel();
    let (level, watch) = start(None, Some(&config_home), move |level| {
        let _ = sent.send(level);
    });
    assert_eq!(level, Level::Basic, "no hyprnux-settings folder yet");
    let watch = watch.expect("the file is followed");
    // A read sent before the one waited for (a folder appearing) is passed.
    let wait_for = |want: Level| loop {
        let got = levels.recv_timeout(GUARD).expect("a read after the change");
        if got == want {
            break;
        }
    };
    save(&config_home, br#"{"showAdvanced": true}"#);
    wait_for(Level::Advanced);
    save(&config_home, br#"{"showAdvanced": false}"#);
    wait_for(Level::Basic);
    std::fs::write(path_in(&config_home), br#"{"showAdvanced": true}"#).unwrap();
    wait_for(Level::Advanced);
    save(&config_home, b"{ garbled");
    wait_for(Level::Basic);

    drop(watch);
    // The thread ends and drops `changed`, and with it the sender.
    loop {
        match levels.recv_timeout(GUARD) {
            Ok(_) => {}
            Err(why) => break assert_eq!(why, mpsc::RecvTimeoutError::Disconnected),
        }
    }
}

/// The file says Advanced at startup: the run starts Advanced.
#[test]
fn the_level_saved_before_the_start_is_the_first_one() {
    let scratch = Scratch::new("settings-level-first");
    let config_home = config_home_of(scratch.path());
    save(&config_home, br#"{"showAdvanced": true}"#);
    let (level, watch) = start(None, Some(&config_home), |_| {});
    assert_eq!(level, Level::Advanced);
    assert!(watch.is_some());
}

/// `--qa-level` is the run's level whatever the file says, and the file is
/// not followed: `changed` is dropped unused, so nothing ever arrives,
/// however Settings saves.
#[test]
fn the_qa_level_neither_reads_nor_follows_the_file() {
    let scratch = Scratch::new("settings-level-qa");
    let config_home = config_home_of(scratch.path());
    save(&config_home, br#"{"showAdvanced": true}"#);
    for qa in [Level::Basic, Level::Advanced] {
        let (sent, levels) = mpsc::channel();
        let (level, watch) = start(Some(qa), Some(&config_home), move |level| {
            let _ = sent.send(level);
        });
        assert_eq!(level, qa);
        assert!(watch.is_none());
        save(&config_home, br#"{"showAdvanced": false}"#);
        save(&config_home, br#"{"showAdvanced": true}"#);
        assert_eq!(
            levels.recv_timeout(GUARD),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}

/// No config folder the store may read (root, or none known): Basic, and
/// nothing followed.
#[test]
fn no_config_folder_is_basic_and_follows_nothing() {
    let (level, watch) = start(None, None, |_| {});
    assert_eq!(level, Level::Basic);
    assert!(watch.is_none());
}
