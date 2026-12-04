//! The desktop-entry reader: each fact, the groups it skips, and each
//! bound.

use super::*;

/// A `[Desktop Entry]` group with `body` under it.
fn entry(body: &str) -> String {
    format!("[Desktop Entry]\n{body}\n")
}

fn read(body: &str) -> DesktopEntry {
    parse(entry(body)).unwrap()
}

const APP: &str = "Type=Application\nName=Demo\nExec=demo %U\nIcon=demo";

#[test]
fn an_application_reads_every_fact() {
    let demo = read(APP);
    assert!(demo.application && demo.has_name && demo.has_exec && demo.has_icon);
    assert!(!demo.no_display && !demo.hidden && !demo.terminal);
    assert!(demo.shown_in_session);
    assert!(demo.launchable());
    assert!(!demo.terminal_app());
}

#[test]
fn a_terminal_application_is_a_terminal_app() {
    let top = read(&format!("{APP}\nTerminal=true"));
    assert!(top.terminal && top.terminal_app());
    assert!(!read(&format!("{APP}\nTerminal=false")).terminal);
    // Hidden, a terminal launcher is none.
    assert!(!read(&format!("{APP}\nTerminal=true\nNoDisplay=true")).terminal_app());
}

#[test]
fn a_type_other_than_application_is_not_launchable() {
    for kind in ["Link", "Directory", "application", ""] {
        let text = format!("Type={kind}\nName=Demo\nExec=demo");
        assert!(!read(&text).launchable(), "{kind:?}");
    }
    assert!(!read("Name=Demo\nExec=demo").launchable());
}

#[test]
fn no_display_and_hidden_hide_the_entry() {
    assert!(read(&format!("{APP}\nNoDisplay=true")).no_display);
    assert!(!read(&format!("{APP}\nNoDisplay=true")).launchable());
    assert!(read(&format!("{APP}\nHidden=true")).hidden);
    assert!(!read(&format!("{APP}\nHidden=true")).launchable());
    // The old spelling of a true boolean counts, a false one does not.
    assert!(read(&format!("{APP}\nNoDisplay=1")).no_display);
    assert!(!read(&format!("{APP}\nNoDisplay=false")).no_display);
    assert!(!read(&format!("{APP}\nNoDisplay=")).no_display);
}

#[test]
fn only_show_in_is_judged_against_the_session() {
    let shown = |line: &str| read(&format!("{APP}\n{line}")).shown_in_session;
    assert!(!shown("OnlyShowIn=KDE;"));
    assert!(!shown("OnlyShowIn=GNOME;KDE;"));
    assert!(shown("OnlyShowIn=KDE;Hyprland;"));
    assert!(shown("OnlyShowIn=Hyprland"));
    // Desktop names are case-sensitive; an empty list names none.
    assert!(!shown("OnlyShowIn=hyprland;"));
    assert!(!shown("OnlyShowIn="));
    assert!(shown("NotShowIn=GNOME;"));
    assert!(!shown("NotShowIn=GNOME;Hyprland;"));
    assert!(!shown("OnlyShowIn=Hyprland;\nNotShowIn=Hyprland;"));
    assert!(!read(&format!("{APP}\nOnlyShowIn=KDE;")).launchable());
}

#[test]
fn name_icon_and_exec_are_only_checked_for_being_there() {
    let bare = read("Type=Application");
    assert!(!bare.has_name && !bare.has_exec && !bare.has_icon);
    assert!(!bare.launchable());
    let empty = read("Type=Application\nName=\nExec=  \nIcon=");
    assert!(!empty.has_name && !empty.has_exec && !empty.has_icon);
    // A localized name is not the name.
    let localized = read("Type=Application\nName[fr]=Démo\nExec=demo");
    assert!(!localized.has_name && localized.has_exec);
    // An icon is not needed to launch.
    assert!(read("Type=Application\nName=Demo\nExec=demo").launchable());
    // The command is never interpreted, whatever it holds.
    assert!(read("Type=Application\nName=Demo\nExec=$(rm -rf ~) \"\\").launchable());
}

#[test]
fn other_groups_are_skipped() {
    let text = "[Desktop Action Quit]\nName=Quit\nExec=quit\nNoDisplay=true\n\
                [Desktop Entry]\nType=Application\nName=Demo\nExec=demo\n\
                [Desktop Action New]\nExec=new\nTerminal=true\nOnlyShowIn=KDE;\n\
                [X-Other]\nHidden=true\n";
    let demo = parse(text).unwrap();
    assert!(demo.launchable() && !demo.terminal && !demo.hidden);
    // A group with the name only almost right is another group.
    assert_eq!(
        parse("[Desktop Entry ]\nType=Application\n"),
        Err(DesktopError::NoDesktopEntry)
    );
    assert_eq!(
        parse("[desktop entry]\nType=Application\n"),
        Err(DesktopError::NoDesktopEntry)
    );
}

#[test]
fn a_group_without_a_closing_bracket_ends_the_entry() {
    let demo = parse("[Desktop Entry]\nType=Application\n[Broken\nName=Demo\nExec=demo\n");
    let demo = demo.unwrap();
    assert!(!demo.has_name && !demo.has_exec);
}

#[test]
fn localized_keys_comments_and_odd_lines_are_tolerated() {
    let text = "# a comment\n[Desktop Entry]\r\n  Type = Application \r\n\
                Name=Demo\nName[fr]=Démo\nName[sr@latin]=Demo\nthis is no key\n\
                # Hidden=true\n\nExec=demo\n=orphan value\n";
    let demo = parse(text).unwrap();
    assert!(demo.launchable() && !demo.hidden);
}

#[test]
fn a_key_given_twice_keeps_its_last_value() {
    assert!(!read(&format!("{APP}\nNoDisplay=true\nNoDisplay=false")).no_display);
    assert!(read(&format!("{APP}\nNoDisplay=false\nNoDisplay=true")).no_display);
}

#[test]
fn a_second_entry_group_refuses_the_file() {
    // Group names are unique: no override, whichever comes first.
    let text = "[Desktop Entry]\nType=Application\nName=Demo\nExec=demo\n\
                [Desktop Action X]\nName=x\n[Desktop Entry]\nNoDisplay=true\n";
    assert_eq!(parse(text), Err(DesktopError::DuplicateGroup));
    assert_eq!(
        parse("[Desktop Entry]\n[Desktop Entry]\n"),
        Err(DesktopError::DuplicateGroup)
    );
    // Other groups may repeat: they are skipped.
    let ok = "[Desktop Entry]\nType=Application\nName=Demo\nExec=demo\n\
              [Desktop Action X]\nName=x\n[Desktop Action X]\nName=y\n";
    assert!(parse(ok).unwrap().launchable());
}

#[test]
fn text_with_no_entry_group_is_refused() {
    assert_eq!(parse(""), Err(DesktopError::NoDesktopEntry));
    assert_eq!(
        parse("Type=Application\n"),
        Err(DesktopError::NoDesktopEntry)
    );
    assert_eq!(
        parse("[Other]\nType=Application\n"),
        Err(DesktopError::NoDesktopEntry)
    );
}

#[test]
fn bytes_and_text_read_the_same() {
    let text = entry(APP);
    assert_eq!(parse(&text), parse(text.as_bytes()));
    assert_eq!(parse(text.clone()), parse(&text));
}

#[test]
fn input_that_is_not_text_is_refused() {
    assert_eq!(
        parse(b"[Desktop Entry]\nName=\xff\xfe\n"),
        Err(DesktopError::NotUtf8)
    );
    assert_eq!(
        parse("[Desktop Entry]\nName=a\0b\n"),
        Err(DesktopError::NulByte)
    );
    // A NUL in a group the reader skips is refused as well: the file is not
    // a desktop file.
    assert_eq!(
        parse("[Other]\nName=a\0b\n[Desktop Entry]\nType=Application\n"),
        Err(DesktopError::NulByte)
    );
}

#[test]
fn the_size_bound_holds() {
    let filler = "#".repeat(MAX_LINE_BYTES - 1) + "\n";
    let mut text = entry(APP);
    while text.len() + filler.len() <= MAX_BYTES {
        text += &filler;
    }
    // Pad with one more comment to exactly the bound.
    let rest = MAX_BYTES - text.len();
    if rest > 0 {
        text += &"#".repeat(rest - 1);
        text += "\n";
    }
    assert_eq!(text.len(), MAX_BYTES);
    assert!(parse(&text).unwrap().launchable());

    text += "\n";
    assert_eq!(parse(&text), Err(DesktopError::TooLarge));
}

#[test]
fn the_line_bound_holds() {
    let long = |len: usize| entry(&format!("{APP}\nComment={}", "x".repeat(len)));
    // The line is `Comment=` and the value: right at the bound, then past.
    let fits = MAX_LINE_BYTES - "Comment=".len();
    assert!(parse(long(fits)).is_ok());
    assert_eq!(parse(long(fits + 1)), Err(DesktopError::LineTooLong));
    // A comment or another group's line is a line too.
    let comment = format!(
        "# {}\n[Desktop Entry]\nType=Application\n",
        "x".repeat(MAX_LINE_BYTES)
    );
    assert_eq!(parse(comment), Err(DesktopError::LineTooLong));
}

#[test]
fn the_key_bound_holds() {
    let keys = |count: usize| {
        let body: String = (0..count).map(|i| format!("X-Key{i}=1\n")).collect();
        entry(&format!("{APP}\n{body}"))
    };
    // APP has four keys of its own.
    assert!(parse(keys(MAX_KEYS - 4)).is_ok());
    assert_eq!(parse(keys(MAX_KEYS - 3)), Err(DesktopError::TooManyKeys));
    // Localized keys count; lines of other groups do not.
    let translations: String = (0..=MAX_KEYS).map(|i| format!("Name[l{i}]=x\n")).collect();
    assert_eq!(parse(entry(&translations)), Err(DesktopError::TooManyKeys));
    let elsewhere: String = (0..=MAX_KEYS).map(|i| format!("K{i}=x\n")).collect();
    assert!(parse(format!("[Other]\n{elsewhere}[Desktop Entry]\n{APP}\n")).is_ok());
}
