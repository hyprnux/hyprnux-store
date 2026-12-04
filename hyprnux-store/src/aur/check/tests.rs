use super::*;

/// `kept` for a case that must not ask it.
fn unasked() -> bool {
    panic!("the archive was looked for")
}

#[test]
fn a_check_starts_when_the_switch_turns_on_or_on_at_startup_with_no_archive() {
    // Turned on: whatever is kept (a recent one answers `recent`, no GET).
    assert!(wanted(Some(false), true, false, unasked));
    // At startup: only with no archive kept.
    assert!(wanted(None, true, false, || false));
    assert!(!wanted(None, true, false, || true));
    // Already on, off, or one running: none, and nothing is looked for.
    assert!(!wanted(Some(true), true, false, unasked));
    for before in [None, Some(false), Some(true)] {
        assert!(!wanted(before, false, false, unasked));
        assert!(!wanted(before, true, true, unasked));
    }
}

#[test]
fn an_end_shows_loading_until_the_apps_are_listed_and_a_failure_calmly() {
    assert_eq!(after(End::Kept, false), Shown::Loading);
    assert_eq!(after(End::Off, false), Shown::Quiet);
    assert_eq!(
        after(End::Offline, false),
        Shown::Failed {
            offline: true,
            cause: "offline"
        }
    );
    assert_eq!(
        after(End::Failed("status"), false),
        Shown::Failed {
            offline: false,
            cause: "status"
        }
    );
    // Apps already listed stay as they are, whatever the end.
    for end in [End::Kept, End::Off, End::Offline, End::Failed("status")] {
        assert_eq!(after(end, true), Shown::Quiet, "{end:?}");
    }
}

#[cfg(feature = "net")]
#[test]
fn each_fetch_outcome_is_one_end() {
    use super::super::fetch::Cause;
    use crate::aur::archive::ArchiveError;
    assert_eq!(End::of(Outcome::Recent), End::Kept);
    assert_eq!(End::of(Outcome::Replaced), End::Kept);
    assert_eq!(End::of(Outcome::NotModified), End::Kept);
    assert_eq!(End::of(Outcome::Off), End::Off);
    assert_eq!(End::of(Outcome::NoNetwork), End::Offline);
    assert_eq!(End::of(Outcome::Refuse), End::Failed("refuse"));
    assert_eq!(
        End::of(Outcome::Failed(Cause::Network("status"))),
        End::Failed("status")
    );
    assert_eq!(End::of(Outcome::Failed(Cause::Cache)), End::Failed("cache"));
    assert_eq!(
        End::of(Outcome::Failed(Cause::Archive(ArchiveError::TooLarge))),
        End::Failed(ArchiveError::TooLarge.word())
    );
}
