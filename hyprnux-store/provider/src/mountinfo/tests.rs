use super::*;

const OTHERS: &str = "\
22 1 0:21 / / rw,relatime - tmpfs tmpfs rw
23 22 0:5 /usr /usr ro,nosuid,nodev,relatime - ext4 /dev/sda2 rw
24 22 0:6 / /dev rw,nosuid - tmpfs tmpfs rw
25 22 0:7 / /proc rw,nosuid,nodev,noexec,relatime - proc proc rw
26 22 0:21 / /cache rw,relatime - tmpfs tmpfs rw
";

fn with(line: &str) -> Vec<u8> {
    format!("{OTHERS}{line}\n").into_bytes()
}

fn mount(point: &str) -> String {
    format!("30 22 8:2 /user/.local/state/org.hyprnux.store/activation {point} rw,relatime - ext4 /dev/sda2 rw")
}

const FOLDER: &str = "/home/user/.local/state/org.hyprnux.store/activation";

#[test]
fn the_one_mount_that_ends_with_the_folder_is_it() {
    assert_eq!(
        find(&with(&mount(FOLDER))),
        Found::One(PathBuf::from(FOLDER))
    );
}

#[test]
fn no_such_mount_is_none() {
    assert_eq!(find(OTHERS.as_bytes()), Found::None);
    assert_eq!(find(b""), Found::None);
    assert_eq!(find(b"not a mountinfo\n\n   \n"), Found::None);
}

#[test]
fn two_different_folders_are_never_guessed() {
    let mut text = with(&mount(FOLDER));
    text.extend(mount("/var/home/other/.local/state/org.hyprnux.store/activation").as_bytes());
    assert_eq!(find(&text), Found::Many);
}

#[test]
fn the_same_mount_point_twice_is_one_folder() {
    let mut text = with(&mount(FOLDER));
    text.extend(mount(FOLDER).as_bytes());
    assert_eq!(find(&text), Found::One(PathBuf::from(FOLDER)));
}

#[test]
fn the_kernel_s_escapes_are_decoded() {
    let point = r"/home/a\040b\011c/.local/state/org.hyprnux.store/activation";
    assert_eq!(
        find(&with(&mount(point))),
        Found::One(PathBuf::from(
            "/home/a b\tc/.local/state/org.hyprnux.store/activation"
        ))
    );
    assert_eq!(unescape(br"a\134b"), b"a\\b");
    assert_eq!(unescape(br"a\012b"), b"a\nb");
    // Not an escape: kept as written.
    assert_eq!(unescape(br"a\9b\12"), br"a\9b\12");
    // Three octal digits that are no byte (0o777) are not an escape.
    assert_eq!(unescape(br"\777"), br"\777");
    assert_eq!(unescape(b"\\"), b"\\");
}

#[test]
fn a_mount_point_that_is_not_the_folder_is_left_out() {
    for point in [
        // The tail is not at the end, or is not whole parts.
        "/home/user/.local/state/org.hyprnux.store/activation/more",
        "/home/user/.local/state/org.hyprnux.store",
        "/home/user/.local/state/org.hyprnux.store/activation2",
        "/home/user/x.local/state/org.hyprnux.store/activation",
        "/home/user/.local/state/org.hyprnux.store/Activation",
        // Not absolute, or with a `..`.
        ".local/state/org.hyprnux.store/activation",
        "/home/../.local/state/org.hyprnux.store/activation",
        // Too short to hold the tail.
        "/state/org.hyprnux.store/activation",
    ] {
        assert_eq!(find(&with(&mount(point))), Found::None, "{point}");
    }
}

#[test]
fn a_path_written_with_extra_slashes_or_dots_is_normalized() {
    for point in [
        "/home//user/.local/state/org.hyprnux.store/activation/",
        "/home/./user/.local/state/org.hyprnux.store/activation",
    ] {
        assert_eq!(
            find(&with(&mount(point))),
            Found::One(PathBuf::from(FOLDER))
        );
    }
}

#[test]
fn a_line_with_too_few_fields_is_left_out() {
    assert_eq!(find(b"30 22 8:2 /user\n"), Found::None);
}
