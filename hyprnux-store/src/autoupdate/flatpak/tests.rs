//! Flatpak's answers read strictly, and the permission comparison.

use super::*;

const MAPS: &str = "app/org.gnome.Maps/x86_64/stable";
const COMMIT: &str = "89abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567";

/// A metadata file shaped like Flathub's.
const INSTALLED: &str = "\
[Application]
name=org.gnome.Maps
runtime=org.gnome.Platform/x86_64/47
sdk=org.gnome.Sdk/x86_64/47
command=gnome-maps

[Context]
shared=network;ipc;
sockets=x11;wayland;fallback-x11;
devices=dri;
filesystems=!home;xdg-download;

[Session Bus Policy]
org.freedesktop.Notifications=talk

[Environment]
GTK_USE_PORTAL=1

[Extension org.gnome.Maps.Locale]
directory=share/runtime/locale
";

fn installed() -> Metadata {
    Metadata::parse(INSTALLED.as_bytes()).unwrap()
}

fn changed(from: &str, to: &str) -> Metadata {
    assert!(INSTALLED.contains(from), "{from}");
    Metadata::parse(INSTALLED.replace(from, to).as_bytes()).unwrap()
}

#[test]
fn the_updates_list_is_apps_and_their_remotes() {
    let list = parse_updates(
        format!("{MAPS}\tflathub\napp/org.gnome.Weather/x86_64/stable\tgnome-nightly\n").as_bytes(),
    )
    .unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].reference.as_str(), MAPS);
    assert_eq!(list[1].origin.as_str(), "gnome-nightly");
    // The terminal's header line is left out; nothing is no update.
    assert_eq!(
        parse_updates(format!("Ref\tOrigin\n{MAPS}\tflathub\n").as_bytes())
            .unwrap()
            .len(),
        1
    );
    assert_eq!(parse_updates(b"").unwrap(), []);
}

#[test]
fn an_updates_line_out_of_shape_refuses_the_whole_list() {
    for (stdout, error) in [
        (format!("{MAPS}\n"), ParseError::BadLine),
        (format!("{MAPS}\tflathub\textra\n"), ParseError::BadLine),
        (format!("{MAPS} flathub\n"), ParseError::BadLine),
        (format!("{MAPS}\t-flathub\n"), ParseError::BadLine),
        (
            "runtime/org.gnome.Platform/x86_64/47\tflathub\n".to_string(),
            ParseError::BadLine,
        ),
        (
            "app/../x86_64/stable\tflathub\n".to_string(),
            ParseError::BadLine,
        ),
        (
            format!("{MAPS}\tflathub\n{MAPS}\tother\n"),
            ParseError::Duplicate,
        ),
    ] {
        assert_eq!(parse_updates(stdout.as_bytes()), Err(error), "{stdout:?}");
    }
    assert_eq!(parse_updates(&[0xff, b'\n']), Err(ParseError::NotText));
    let many: String = (0..=UPDATES_MAX)
        .map(|i| format!("app/org.example.App{i}/x86_64/stable\tflathub\n"))
        .collect();
    assert_eq!(parse_updates(many.as_bytes()), Err(ParseError::TooMany));
}

#[test]
fn a_ref_with_any_option_is_no_longer_followed() {
    let remote = parse_remote(
        b"app/org.gnome.Maps/x86_64/stable\n\
          runtime/org.gnome.Platform/x86_64/45\teol=No longer supported\n\
          runtime/org.gnome.Platform/x86_64/47\n\
          app/org.old.App/x86_64/stable\teol-rebase=app/org.new.App/x86_64/stable\n",
    )
    .unwrap();
    let get = |r: &str| remote.get(&r.parse::<FlatpakRef>().unwrap()).copied();
    // Once a line has options, a ref alone may be a piece of their text: it
    // is left out, not followed (see below).
    assert_eq!(get(MAPS), None);
    assert_eq!(get("runtime/org.gnome.Platform/x86_64/47"), None);
    assert_eq!(
        get("runtime/org.gnome.Platform/x86_64/45"),
        Some(Followed::EndOfLife)
    );
    assert_eq!(
        get("app/org.old.App/x86_64/stable"),
        Some(Followed::EndOfLife)
    );
    assert_eq!(get("app/org.gnome.Weather/x86_64/stable"), None);
    // With no option anywhere, every ref is followed.
    let remote =
        parse_remote(format!("{MAPS}\nruntime/org.gnome.Platform/x86_64/47\n").as_bytes()).unwrap();
    assert_eq!(remote.len(), 2);
    assert!(remote.values().all(|f| *f == Followed::Yes), "{remote:?}");
    assert_eq!(parse_remote(&[0xff, b'\n']), Err(ParseError::NotText));
}

/// The options column prints the remote's own text unescaped, so
/// a line break in an `eol=` message makes lines that are no ref of the
/// remote. Once a line has options, only `ref<TAB>options` is read.
#[test]
fn a_line_that_is_not_a_ref_and_its_options_is_never_a_followed_ref() {
    let remote = parse_remote(
        format!(
            "{MAPS}\t\n\
             app/org.old.App/x86_64/stable\teol=renamed\n app/org.x.Y/x86_64/beta\n\
             app/org.old.Two/x86_64/stable\teol=renamed\napp/org.x.Z/x86_64/beta\n\
             app/org.no.Tab/x86_64/stable\n\
             not a ref\t\n\
             \tno ref at all\n"
        )
        .as_bytes(),
    )
    .unwrap();
    let get = |r: &str| remote.get(&r.parse::<FlatpakRef>().unwrap()).copied();
    // A tab with no options after it is no line of Flatpak's, which trims the
    // end of a row: it is set aside like the rest.
    assert_eq!(get(MAPS), None);
    assert_eq!(
        get("app/org.old.App/x86_64/stable"),
        Some(Followed::EndOfLife)
    );
    // The lines the message made, a line with no tab and a line that is no
    // ref: none of them is a ref the remote follows.
    assert_eq!(get("app/org.x.Y/x86_64/beta"), None);
    assert_eq!(get("app/org.x.Z/x86_64/beta"), None);
    assert_eq!(get("app/org.no.Tab/x86_64/stable"), None);
    assert_eq!(remote.len(), 2, "{remote:?}");
}

/// Flatpak trims the end of the whole row only, so a line that a
/// multi-line `eol=` or `eol-rebase=` text makes keeps its tab and its blanks:
/// `ref<TAB><blanks>` in such a text is no line of Flatpak's. Without `--all`
/// the real line of an app the remote ended is not printed, so that forged
/// line must not make the finished app pass for followed. Fails if a ref with
/// a tab and only blanks after it is read as followed.
#[test]
fn a_ref_and_blanks_in_an_end_of_life_text_never_make_a_finished_app_followed() {
    const FINISHED: &str = "app/org.finished.Z/x86_64/stable";
    const OLD: &str = "app/org.old.App/x86_64/stable";
    for options in [
        format!("eol=Moved on.\n{FINISHED}\t\nand on"),
        format!("eol=Moved on.\n{FINISHED}\t  \t \nand on"),
        format!("eol-rebase=app/org.new.App/x86_64/stable\n{FINISHED}\t \nand on"),
    ] {
        let listing = parse_remote_listing(format!("{OLD}\t{options}\n").as_bytes()).unwrap();
        let get = |r: &str| listing.refs.get(&r.parse::<FlatpakRef>().unwrap()).copied();
        assert_eq!(get(FINISHED), None, "{options:?}");
        assert_eq!(get(OLD), Some(Followed::EndOfLife), "{options:?}");
        // The forged line and the text after it: two lines that are no ref
        // of the remote.
        assert_eq!(listing.left_out, 2, "{options:?}");
    }
    // With `--all` the app's own line is printed too: it ended, whatever the
    // forged line says.
    let all = parse_remote_listing(
        format!("{FINISHED}\teol=Gone.\n{OLD}\teol=Moved on.\n{FINISHED}\t\nand on\n").as_bytes(),
    )
    .unwrap();
    assert_eq!(
        all.refs.get(&FINISHED.parse::<FlatpakRef>().unwrap()),
        Some(&Followed::EndOfLife)
    );
}

/// The lines [`parse_remote`] leaves out are counted, so that a reader which
/// finds an app absent can tell a complete list from one with such lines.
#[test]
fn the_listing_counts_the_lines_that_are_no_ref_and_its_options() {
    let listing = parse_remote_listing(
        format!("Ref\tOptions\n{MAPS}\napp/org.no.Tab/x86_64/stable\nnot a ref\t\n").as_bytes(),
    )
    .unwrap();
    assert_eq!(listing.refs.len(), 2);
    assert_eq!(listing.left_out, 1);
    let ended = parse_remote_listing(
        format!("{MAPS}\napp/org.old.App/x86_64/stable\teol=renamed\napp/x/y\n").as_bytes(),
    )
    .unwrap();
    assert_eq!((ended.refs.len(), ended.left_out), (1, 2));
    // A clean list (its header line apart) leaves nothing out.
    let clean = parse_remote_listing(format!("Ref\tOptions\n{MAPS}\n").as_bytes()).unwrap();
    assert_eq!((clean.refs.len(), clean.left_out), (1, 0));
    assert_eq!(parse_remote_listing(b"").unwrap(), RemoteListing::default());
    assert_eq!(
        parse_remote_listing(&[0xff, b'\n']),
        Err(ParseError::NotText)
    );
}

#[test]
fn the_commit_is_exactly_one_line_of_64_hex_digits() {
    assert_eq!(
        parse_commit(format!("{COMMIT}\n").as_bytes())
            .unwrap()
            .to_hex(),
        COMMIT
    );
    for bad in [
        String::new(),
        format!("{COMMIT}\n\n"),
        format!(" {COMMIT}\n"),
        format!("{}\n", COMMIT.to_uppercase()),
        format!("{}\n", &COMMIT[..63]),
        format!("Commit: {COMMIT}\n"),
    ] {
        assert_eq!(
            parse_commit(bad.as_bytes()),
            Err(ParseError::BadLine),
            "{bad:?}"
        );
    }
}

#[test]
fn the_runtime_is_read_from_the_application_section() {
    assert_eq!(
        installed().runtime().unwrap().as_str(),
        "runtime/org.gnome.Platform/x86_64/47"
    );
    assert_eq!(
        changed("runtime=org.gnome.Platform/x86_64/47\n", "").runtime(),
        None
    );
    assert_eq!(
        changed("org.gnome.Platform/x86_64/47", "../x86_64/47").runtime(),
        None
    );
}

#[test]
fn the_same_permissions_add_nothing_and_the_apps_own_description_is_ignored() {
    assert!(!installed().added_permissions(&installed()));
    // A new runtime, command or extension is not a permission.
    for (from, to) in [
        ("x86_64/47\nsdk", "x86_64/48\nsdk"),
        ("command=gnome-maps", "command=gnome-maps-2"),
        (
            "directory=share/runtime/locale",
            "directory=share/locale\nautodelete=true",
        ),
        (
            "[Extension org.gnome.Maps.Locale]",
            "[Extension org.gnome.Maps.Debug]",
        ),
    ] {
        assert!(!changed(from, to).added_permissions(&installed()), "{to}");
    }
    // Order and a trailing `;` do not matter.
    assert!(!changed("shared=network;ipc;", "shared=ipc;network").added_permissions(&installed()));
}

#[test]
fn any_new_reach_is_an_added_permission() {
    for (from, to) in [
        ("shared=network;ipc;", "shared=network;ipc;pulseaudio;"),
        ("sockets=x11;", "sockets=x11;system-bus;"),
        ("devices=dri;", "devices=all;"),
        (
            "filesystems=!home;xdg-download;",
            "filesystems=!home;xdg-download;host;",
        ),
        // The negation dropped: the home folder comes back.
        (
            "filesystems=!home;xdg-download;",
            "filesystems=xdg-download;",
        ),
        ("=talk", "=own"),
        (
            "org.freedesktop.Notifications=talk",
            "org.freedesktop.Notifications=talk\norg.freedesktop.secrets=talk",
        ),
        (
            "GTK_USE_PORTAL=1",
            "GTK_USE_PORTAL=1\nLD_PRELOAD=/app/lib/x.so",
        ),
        (
            "[Environment]",
            "[System Bus Policy]\norg.freedesktop.login1=talk\n\n[Environment]",
        ),
        (
            "[Environment]",
            "[Context]\npersistent=.ssh\n\n[Environment]",
        ),
    ] {
        assert!(changed(from, to).added_permissions(&installed()), "{to}");
    }
    // A section the store does not know, with something in it, is new too.
    assert!(changed(
        "[Environment]",
        "[USB Devices]\nenumerable-devices=all\n\n[Environment]"
    )
    .added_permissions(&installed()));
}

#[test]
fn a_metadata_file_out_of_shape_is_refused() {
    for bad in [
        "shared=network\n",
        "[Context]\nshared\n",
        "[Context]\n=network\n",
        "[]\nshared=network\n",
    ] {
        assert_eq!(
            Metadata::parse(bad.as_bytes()),
            Err(ParseError::BadLine),
            "{bad:?}"
        );
    }
    assert_eq!(Metadata::parse(&[0xc3]), Err(ParseError::NotText));
}

// The summary a review shows. The metadata below is written by hand in the
// shape `flatpak info --show-metadata` prints; real prints are recorded on
// the bench later.
use crate::backend::flatpak::PermissionSummary;

fn summary(text: &str) -> PermissionSummary {
    Metadata::parse(text.as_bytes()).unwrap().permissions()
}

#[test]
fn the_summary_lists_what_a_flathub_shaped_app_is_granted() {
    assert_eq!(
        installed().permissions(),
        PermissionSummary {
            network: true,
            // `!home` takes access away: it is not a line of the summary.
            filesystems: vec!["xdg-download".to_string()],
            devices: vec!["dri".to_string()],
            sockets: vec![
                "fallback-x11".to_string(),
                "wayland".to_string(),
                "x11".to_string()
            ],
            session_bus_names: vec!["org.freedesktop.Notifications".to_string()],
            session_bus_talk: 1,
            ..PermissionSummary::default()
        }
    );
    // Nothing asked, nothing shown.
    assert_eq!(
        summary("[Context]\nfilesystems=\nshared=\n"),
        PermissionSummary::default()
    );
    assert_eq!(
        Metadata::default().permissions(),
        PermissionSummary::default()
    );
}

/// What the summary does not read is said (`unlisted`), never taken for
/// nothing; what describes the app, or stays inside its own space, is not.
/// An update that brings such a section asks for more, as any other.
#[test]
fn what_the_summary_does_not_read_is_said() {
    for unread in [
        "[Policy Tracker3]\ndbus=org.freedesktop.Tracker3.Miner.Files;\n",
        "[USB Devices]\nenumerable-devices=all;\n",
        "[X-DConf]\npaths=/org/gnome/;\n",
        "[Accessibility Bus Policy]\norg.a11y.atspi.Registry=talk\n",
        "[Context]\nnew-key=all;\n",
    ] {
        let p = summary(unread);
        assert!(p.unlisted && !p.truncated, "{unread}");
        let new = changed("[Environment]", &format!("{unread}\n[Environment]"));
        assert!(new.permissions().unlisted, "{unread}");
        assert!(new.added_permissions(&installed()), "{unread}");
    }
    for described in [
        "[Application]\nname=org.x.App\ncommand=x\n",
        "[Extension org.x.App.Locale]\ndirectory=share/runtime/locale\n",
        "[Extra Data]\nname=x.deb\nuri=https://example.org/x.deb\n",
        "[Environment]\nGTK_USE_PORTAL=1\n",
        "[Context]\nunset-environment=LD_PRELOAD;\nshared=network;\n",
        "[Session Bus Policy]\norg.x.Y=see\n",
    ] {
        assert!(!summary(described).unlisted, "{described}");
    }
}

#[test]
fn home_and_host_raise_their_flag_in_any_mode_and_a_negation_does_not() {
    for (grant, home, host) in [
        ("home", true, false),
        ("home:ro", true, false),
        ("home:create", true, false),
        ("~", true, false),
        ("host", false, true),
        ("host:ro", false, true),
        ("host-os", false, false),
        ("host-etc:ro", false, false),
        ("~/Documents:rw", false, false),
        ("xdg-download", false, false),
        ("!home", false, false),
        ("!host", false, false),
    ] {
        let p = summary(&format!("[Context]\nfilesystems={grant};\n"));
        assert_eq!(
            (p.unrestricted_home, p.host_filesystem),
            (home, host),
            "{grant}"
        );
        // A grant is listed as given; a negation is not listed.
        let listed: Vec<String> = if grant.starts_with('!') {
            Vec::new()
        } else {
            vec![grant.to_string()]
        };
        assert_eq!(p.filesystems, listed, "{grant}");
    }
}

#[test]
fn the_network_is_a_grant_only_when_it_is_not_negated() {
    assert!(summary("[Context]\nshared=network;ipc;\n").network);
    assert!(!summary("[Context]\nshared=ipc;\n").network);
    assert!(!summary("[Context]\nshared=!network;ipc;\n").network);
}

#[test]
fn only_a_bus_name_it_may_talk_to_or_own_counts() {
    let p = summary(
        "[Session Bus Policy]\n\
         org.freedesktop.Notifications=talk\n\
         org.gnome.SessionManager=own\n\
         org.freedesktop.portal.Fcitx=see\n\
         org.example.Off=none\n\
         \n\
         [System Bus Policy]\n\
         org.freedesktop.login1=talk\n\
         org.freedesktop.UDisks2=see\n",
    );
    assert_eq!((p.session_bus_talk, p.system_bus_talk), (2, 1));
    // The names are kept, not only the count: only the two that talk or own.
    assert_eq!(
        p.session_bus_names,
        ["org.freedesktop.Notifications", "org.gnome.SessionManager"]
    );
    assert_eq!(p.system_bus_names, ["org.freedesktop.login1"]);
    assert!(!p.escapes_sandbox && !p.truncated);
}

#[test]
fn bus_names_are_cleaned_and_cut_but_the_count_is_every_name() {
    let many: String = (0..40)
        .map(|i| format!("org.example.N{i:02}=talk\n"))
        .collect();
    // A right-to-left override inside a name, and a name that sorts first.
    let p = summary(&format!(
        "[Session Bus Policy]\n{many}com.exam\u{202e}ple.Hidden=talk\n"
    ));
    assert_eq!(p.session_bus_names.len(), 32);
    assert_eq!(p.session_bus_names[0], "com.example.Hidden");
    assert_eq!(p.session_bus_names[1], "org.example.N00");
    assert_eq!(p.session_bus_talk, 41);
    assert!(p.truncated);
    assert!(!p.escapes_sandbox);
}

#[test]
fn an_entry_is_cleaned_and_cut_so_a_review_shows_plain_bounded_text() {
    // A bell inside a word, a right-to-left override, and an entry that is
    // nothing but control characters.
    let p = summary("[Context]\nfilesystems=xdg-down\u{7}load;~/\u{202e}txt.exe;\u{1b}\u{7};\n");
    assert_eq!(
        p.filesystems,
        vec!["xdg-download".to_string(), "~/txt.exe".to_string()]
    );
    assert!(p.truncated, "an entry left out is said");

    let long = summary(&format!("[Context]\nfilesystems=/{};\n", "a".repeat(200)));
    assert_eq!(long.filesystems.len(), 1);
    assert_eq!(long.filesystems[0].chars().count(), 128);
    assert!(long.truncated);
}

#[test]
fn a_list_past_its_bound_is_cut_but_the_flags_are_read_before_the_cut() {
    let many: String = (0..40).map(|i| format!("a{i:02};")).collect();
    let p = summary(&format!(
        "[Context]\nshared=network\nfilesystems={many}home;host;\ndevices={many}\nsockets={many}\n"
    ));
    for list in [&p.filesystems, &p.devices, &p.sockets] {
        assert_eq!(list.len(), 32);
        assert_eq!(list[0], "a00");
    }
    // `home` and `host` sort after the 32 kept entries: they are not listed,
    // and the flags still say it.
    assert!(!p.filesystems.iter().any(|entry| entry == "home"));
    assert!(p.unrestricted_home && p.host_filesystem && p.network);
    assert!(p.truncated);
    // Exactly at the bound nothing is cut.
    let exact: String = (0..32).map(|i| format!("a{i:02};")).collect();
    let p = summary(&format!("[Context]\ndevices={exact}\n"));
    assert_eq!(p.devices.len(), 32);
    assert!(!p.truncated);
}

// --- the flags of what lets an app out of its own space ---

/// Forty entries that sort before every word the tests look for, so the
/// word is past `LIST_MAX` (32) and no list shows it.
fn filler() -> String {
    (0..40).map(|i| format!("a{i:02};")).collect()
}

#[test]
fn a_bus_name_that_runs_things_outside_the_app_raises_escapes_sandbox() {
    for (policy, escapes) in [
        ("org.freedesktop.Flatpak=talk", true),
        ("org.freedesktop.Flatpak=own", true),
        ("org.freedesktop.Flatpak.Development=talk", true),
        ("org.freedesktop.Flatpak.*=talk", true),
        ("org.freedesktop.systemd1=talk", true),
        ("org.freedesktop.impl.portal.PermissionStore=talk", true),
        // A wildcard that covers one of them.
        ("org.freedesktop.*=talk", true),
        ("org.freedesktop.impl.*=talk", true),
        ("org.freedesktop.impl.portal.*=own", true),
        ("*=talk", true),
        // Seeing a name, or no access, runs nothing.
        ("org.freedesktop.Flatpak=see", false),
        ("org.freedesktop.Flatpak=none", false),
        ("org.freedesktop.systemd1=see", false),
        // Other names, and wildcards that cover none of them.
        ("org.freedesktop.Notifications=talk", false),
        ("org.freedesktop.Flatpakish=talk", false),
        ("org.freedesktop.portal.*=talk", false),
        ("org.gnome.*=talk", false),
        ("org.freedesktop.impl.portal.Other=talk", false),
    ] {
        for section in ["Session Bus Policy", "System Bus Policy"] {
            let p = summary(&format!("[{section}]\n{policy}\n"));
            assert_eq!(p.escapes_sandbox, escapes, "{section}: {policy}");
        }
    }
    // A name hidden behind a mark that draws nothing is still the name.
    assert!(
        summary("[Session Bus Policy]\norg.freedesktop.Fl\u{200b}atpak=talk\n").escapes_sandbox
    );
}

#[test]
fn a_whole_bus_raises_escapes_sandbox_and_a_denial_does_not() {
    for (sockets, escapes) in [
        ("session-bus", true),
        ("system-bus", true),
        ("wayland;system-bus", true),
        ("if:session-bus:has-wayland", true),
        ("!session-bus", false),
        ("!system-bus;wayland", false),
        ("wayland;fallback-x11", false),
    ] {
        let p = summary(&format!("[Context]\nsockets={sockets};\n"));
        assert_eq!(p.escapes_sandbox, escapes, "{sockets}");
    }
}

#[test]
fn every_way_out_is_read_before_the_bound_and_none_is_listed() {
    // Past LIST_MAX nothing below is listed (and the lists say they are cut):
    // the flags are what says it.
    let filler = filler();
    let p = summary(&format!(
        "[Context]\nsockets={filler}session-bus;ssh-auth;cups;\nfilesystems={filler}xdg-config/autostart:create;\nfeatures=devel;\n\
         [Session Bus Policy]\n{names}org.freedesktop.Flatpak=talk\n",
        names = (0..40).map(|i| format!("org.a.N{i:02}=talk\n")).collect::<String>(),
    ));
    for list in [&p.sockets, &p.filesystems, &p.session_bus_names] {
        assert_eq!(list.len(), 32);
    }
    assert!(!p.sockets.iter().any(|socket| socket == "session-bus"));
    assert!(!p
        .filesystems
        .iter()
        .any(|entry| entry.contains("autostart")));
    assert!(!p
        .session_bus_names
        .iter()
        .any(|name| name == "org.freedesktop.Flatpak"));
    assert!(p.escapes_sandbox && p.secrets_sockets && p.printing);
    assert!(p.starts_with_session && p.devel);
    assert!(p.truncated);

    // Each one alone, past the bound.
    let only_bus = summary(&format!(
        "[Session Bus Policy]\n{names}org.freedesktop.Flatpak=talk\n",
        names = (0..40)
            .map(|i| format!("org.a.N{i:02}=talk\n"))
            .collect::<String>(),
    ));
    assert!(only_bus.escapes_sandbox && !only_bus.devel && !only_bus.starts_with_session);
    let only_socket = summary(&format!("[Context]\nsockets={filler}system-bus;\n"));
    assert!(only_socket.escapes_sandbox && !only_socket.secrets_sockets);
}

#[test]
fn the_developer_feature_raises_devel_and_the_others_do_not() {
    for (features, devel) in [
        ("devel", true),
        ("devel;bluetooth", true),
        ("if:devel:has-input", true),
        ("!devel", false),
        ("multiarch", false),
        ("bluetooth;canbus;per-app-dev-shm", false),
    ] {
        let p = summary(&format!("[Context]\nfeatures={features};\n"));
        assert_eq!(p.devel, devel, "{features}");
        assert!(!p.escapes_sandbox, "{features}");
    }
    // The features are read, once each; a word Flatpak does not know is left
    // out, and the review is told.
    let p = summary("[Context]\nfeatures=canbus;devel;devel;if:bluetooth:x;!multiarch;\n");
    assert_eq!(p.features, ["bluetooth", "canbus", "devel"]);
    assert!(!p.truncated);
    let p = summary("[Context]\nfeatures=devel;warp-drive;\n");
    assert_eq!(p.features, ["devel"]);
    assert!(p.truncated);
    // What the app keeps.
    let p = summary("[Context]\npersistent=.ssh;!.gnupg;.mozilla;\n");
    assert_eq!(p.persistent, [".mozilla", ".ssh"]);
}

#[test]
fn the_secret_sockets_and_the_print_service_raise_their_own_flag() {
    for (sockets, secrets, printing) in [
        ("ssh-auth", true, false),
        ("gpg-agent", true, false),
        ("pcsc", true, false),
        ("if:pcsc:x", true, false),
        ("cups", false, true),
        ("cups;ssh-auth", true, true),
        ("!ssh-auth;!cups", false, false),
        ("wayland;pulseaudio;x11", false, false),
    ] {
        let p = summary(&format!("[Context]\nsockets={sockets};\n"));
        assert_eq!(
            (p.secrets_sockets, p.printing),
            (secrets, printing),
            "{sockets}"
        );
    }
    // Past the bound too.
    let p = summary(&format!("[Context]\nsockets={}pcsc;cups;\n", filler()));
    assert!(p.secrets_sockets && p.printing && p.truncated);
}

#[test]
fn a_write_to_a_place_that_runs_at_sign_in_raises_starts_with_session() {
    for (grant, starts) in [
        ("xdg-config/autostart", true),
        ("xdg-config/autostart:create", true),
        ("xdg-config/autostart:rw", true),
        ("~/.config/autostart", true),
        ("~/.bashrc", true),
        ("~/.bashrc:create", true),
        ("~/.profile", true),
        ("~/.zshrc", true),
        ("~/.config/systemd", true),
        ("xdg-config/systemd/user", true),
        ("xdg-data/flatpak", true),
        ("xdg-data/flatpak/overrides:create", true),
        ("~/.local/share/flatpak", true),
        ("~/.local/bin", true),
        ("xdg-data/applications", true),
        // A folder that holds one of them.
        ("xdg-config", true),
        ("~/.config", true),
        ("~/.local", true),
        ("xdg-data", true),
        // The same place by another spelling.
        ("xdg-config//autostart", true),
        ("xdg-config/./autostart", true),
        ("xdg-config/x/../autostart", true),
        ("/home/someone/.config/autostart", true),
        ("/var/home/someone/.bashrc", true),
        // `home/<path>` is `~/<path>`.
        ("home/.config/autostart:create", true),
        ("home/.config/autostart", true),
        ("home/.bashrc", true),
        ("home/.bashrc:ro", false),
        ("home/x/../.bashrc", true),
        ("home/.config/gtk-3.0", false),
        ("home/Documents", false),
        // The mode is cut at the FIRST `:`: what follows is no `ro` unless it
        // is exactly `ro`, and an unknown suffix leaves the write.
        ("xdg-config/autostart:x:create", true),
        ("xdg-config/autostart:ro:", true),
        ("xdg-config/autostart:ro:ro", true),
        ("xdg-config/autostart:", true),
        ("xdg-config/autostart:RO", true),
        ("xdg-config/autostart:reset", true),
        ("xdg-config/autostart:x:ro", true),
        ("~/.bashrc:ro:", true),
        ("home/.bashrc:ro:", true),
        // A backslash Flatpak undoes: `a\utostart` is `autostart` (`\u` is no
        // key-file escape, so it reaches Flatpak's own level; `\s` would be a
        // key-file space).
        ("xdg-config/a\\utostart", true),
        ("xdg-config/a\\utostart:ro", false),
        // Read only runs nothing.
        ("xdg-config/autostart:ro", false),
        ("~/.bashrc:ro", false),
        ("xdg-config:ro", false),
        // Not a denial, not another place.
        ("!xdg-config/autostart", false),
        ("xdg-config/gtk-3.0", false),
        ("~/.config/gtk-3.0", false),
        ("xdg-data/themes", false),
        ("xdg-download", false),
        ("xdg-configs", false),
        ("xdg-config-extra/autostart", false),
        ("~/.bashrc2", false),
        ("~/Documents", false),
        ("~user/.bashrc", false),
        ("/home/someone/.config/gtk-3.0", false),
        ("/etc/profile", false),
        ("/homework/.bashrc", false),
    ] {
        let p = summary(&format!("[Context]\nfilesystems={grant};\n"));
        assert_eq!(p.starts_with_session, starts, "{grant}");
        assert!(!p.unrestricted_home && !p.host_filesystem, "{grant}");
    }
}

#[test]
fn the_whole_home_and_the_whole_computer_are_not_said_twice() {
    // They have their own flags; a place that holds everything is not
    // repeated as a place that starts with the session.
    for (grant, home, host) in [
        ("home", true, false),
        ("~", true, false),
        ("~/.", true, false),
        ("xdg-config/..", true, false),
        ("/home/someone", true, false),
        ("host", false, true),
        ("/", false, true),
        // Flatpak reads these as the bare word (`flatpak_context_parse_filesystem`).
        ("home/", true, false),
        ("home/.", true, false),
        ("home//", true, false),
        ("home/./", true, false),
        ("home/..", true, false),
        ("~/", true, false),
        ("~/..", true, false),
        ("host/", false, true),
        ("host/.", false, true),
        ("host-root", false, true),
        ("host-root:ro", false, true),
        ("host-root/", false, true),
        ("//", false, true),
        ("/.", false, true),
        // The mode is cut at the first `:`: the path before it is all that counts.
        ("home:x:y", true, false),
        ("home:ro:", true, false),
        ("home:", true, false),
        ("host:x:y", false, true),
        ("host-root:ro:create", false, true),
        // A backslash escapes the next character, as Flatpak reads it.
        ("ho\\me", true, false),
        ("h\\ost", false, true),
        ("home\\:x", false, false),
        ("if:home:has-wayland", true, false),
        // Not the whole computer: the parts of the host the app sees, a word
        // Flatpak does not know, and a path that is not the root.
        ("host-os", false, false),
        ("host-etc", false, false),
        ("host-os:create", false, false),
        ("host/x", false, false),
        ("host-reset", false, false),
        ("hosts", false, false),
        ("homes", false, false),
        ("", false, false),
        (":ro", false, false),
        ("/usr", false, false),
    ] {
        let p = summary(&format!("[Context]\nfilesystems={grant};\n"));
        assert_eq!(
            (p.unrestricted_home, p.host_filesystem),
            (home, host),
            "{grant}"
        );
        assert!(!p.starts_with_session, "{grant}");
    }
}

/// Flatpak undoes two levels of escapes, one after the other: the key
/// file's (a list item: `\\` is `\`, `\;` a `;`), then the grant's own
/// (`parse_filesystem_flags`). Two backslashes in the file are one for the
/// grant, which then reads it as an escape.
#[test]
fn a_filesystem_grant_has_both_levels_of_escapes_undone() {
    // (the grant as written in the file, home, host, starts_with_session)
    for (grant, home, host, starts) in [
        // `\\` in the file is `\`, and `ho\me` is `home` for the grant.
        ("ho\\\\me", true, false, false),
        ("h\\\\ost", false, true, false),
        ("xdg-config/auto\\\\start:create", false, false, true),
        ("xdg-config/auto\\\\start:ro", false, false, false),
        // One level only: the key file keeps `\m`, the grant undoes it.
        ("ho\\me", true, false, false),
        // `\\:` is `\:` for the grant, an escaped `:` that stays in the path:
        // `home:ro` is no place, so neither the home nor a read only home.
        ("home\\\\:ro", false, false, false),
        // `\s` is a space: ` home` is no `home`.
        ("\\shome", false, false, false),
    ] {
        let p = summary(&format!("[Context]\nfilesystems={grant};\n"));
        assert_eq!(
            (
                p.unrestricted_home,
                p.host_filesystem,
                p.starts_with_session
            ),
            (home, host, starts),
            "{grant}"
        );
    }
    // The same grant, spelled with the escapes, is the new home of an update.
    let new = changed(
        "filesystems=!home;xdg-download;",
        "filesystems=!home;xdg-download;ho\\\\me;",
    );
    assert!(new.permissions().unrestricted_home);
    assert!(new.added_permissions(&installed()));
}

#[test]
fn a_list_is_cut_at_the_separators_that_are_not_escaped() {
    // `\;` keeps its `;` inside one item.
    let p = summary("[Context]\ndevices=a\\;b;c;\n");
    assert_eq!(p.devices, ["a;b", "c"]);
    // `\\` is a backslash, which then does not escape the `;`.
    let p = summary("[Context]\ndevices=a\\\\;b;\n");
    assert_eq!(p.devices, ["a\\", "b"]);
    // Three backslashes: one backslash, then an escaped `;`.
    let p = summary("[Context]\ndevices=a\\\\\\;b;\n");
    assert_eq!(p.devices, ["a\\;b"]);
    // A `;` hidden by an escape is no cut: one grant, not `home` and a part.
    let p = summary("[Context]\nfilesystems=xdg-download\\;home;\n");
    assert_eq!(p.filesystems, ["xdg-download;home"]);
    assert!(!p.unrestricted_home);
    // The other escapes (a tab is cleaned out of what a review shows), and
    // the ones GLib does not read (kept).
    let p = summary("[Context]\nsockets=a\\sb;c\\td;e\\xf;g\\;\n");
    assert_eq!(p.sockets, ["a b", "cd", "e\\xf", "g;"]);
    // An escape that ends the value stays a backslash.
    let p = summary("[Context]\nsockets=end\\\n");
    assert_eq!(p.sockets, ["end\\"]);
    // The lists that are not filesystems read the same way.
    let p = summary("[Context]\nshared=net\\;work;\nsockets=x11;\n");
    assert!(!p.network);
}

/// The forms Flatpak reads as the home, the host or a place that runs at
/// sign-in raise their flag when an update adds them.
#[test]
fn the_forms_flatpak_reads_as_home_and_host_raise_the_flags_of_an_update() {
    type Flag = fn(&PermissionSummary) -> bool;
    let flags: [(&str, Flag); 7] = [
        ("home/", |p| p.unrestricted_home),
        ("home/.", |p| p.unrestricted_home),
        ("host-root", |p| p.host_filesystem),
        ("host/", |p| p.host_filesystem),
        ("home/.config/autostart:create", |p| p.starts_with_session),
        ("home/.bashrc", |p| p.starts_with_session),
        ("xdg-config/autostart:ro:", |p| p.starts_with_session),
    ];
    for (grant, flag) in flags {
        let new = changed(
            "filesystems=!home;xdg-download;",
            &format!("filesystems=!home;xdg-download;{grant};"),
        );
        assert!(!flag(&installed().permissions()), "{grant}");
        assert!(flag(&new.permissions()), "{grant}");
        assert!(new.added_permissions(&installed()), "{grant}");
        // The same grant again adds nothing.
        assert!(!new.added_permissions(&new), "{grant}");
    }
    // A spelling that reads as the same place is still a new entry: the
    // update waits for the person (the comparison is on every part).
    let home = changed(
        "filesystems=!home;xdg-download;",
        "filesystems=!home;xdg-download;home;",
    );
    let spelled = changed(
        "filesystems=!home;xdg-download;",
        "filesystems=!home;xdg-download;home/;",
    );
    assert_eq!(
        (
            home.permissions().unrestricted_home,
            spelled.permissions().unrestricted_home
        ),
        (true, true)
    );
    assert!(spelled.added_permissions(&home));
    // `ro:` is a write: it is no narrowing of `ro`.
    let read_only = changed(
        "filesystems=!home;xdg-download;",
        "filesystems=!home;xdg-download;xdg-config/autostart:ro;",
    );
    let doubled = changed(
        "filesystems=!home;xdg-download;",
        "filesystems=!home;xdg-download;xdg-config/autostart:ro:;",
    );
    assert!(!read_only.permissions().starts_with_session);
    assert!(doubled.permissions().starts_with_session);
    assert!(doubled.added_permissions(&read_only));
}

#[test]
fn a_place_past_the_bound_still_raises_starts_with_session() {
    // 40 entries sort before `xdg-config/autostart`: it is not listed, and
    // the flag says it.
    let p = summary(&format!(
        "[Context]\nfilesystems={}xdg-config/autostart:create;\n",
        filler()
    ));
    assert_eq!(p.filesystems.len(), 32);
    assert!(!p
        .filesystems
        .iter()
        .any(|entry| entry.contains("autostart")));
    assert!(p.starts_with_session);
    assert!(p.truncated);
    // The same place read only, past the bound, raises nothing.
    let p = summary(&format!(
        "[Context]\nfilesystems={}xdg-config/autostart:ro;\n",
        filler()
    ));
    assert!(!p.starts_with_session);
}

/// A new flag is an addition: the update waits for the person.
#[test]
fn an_update_that_raises_a_new_flag_adds_a_permission() {
    type Flag = fn(&PermissionSummary) -> bool;
    let flags: [(&str, &str, Flag); 6] = [
        (
            "org.freedesktop.Notifications=talk",
            "org.freedesktop.Notifications=talk\norg.freedesktop.Flatpak=talk",
            |p| p.escapes_sandbox,
        ),
        ("sockets=x11;", "sockets=x11;system-bus;", |p| {
            p.escapes_sandbox
        }),
        ("devices=dri;", "devices=dri;\nfeatures=devel;", |p| p.devel),
        ("sockets=x11;", "sockets=x11;gpg-agent;", |p| {
            p.secrets_sockets
        }),
        ("sockets=x11;", "sockets=x11;cups;", |p| p.printing),
        (
            "filesystems=!home;xdg-download;",
            "filesystems=!home;xdg-download;xdg-config/autostart:create;",
            |p| p.starts_with_session,
        ),
    ];
    for (from, to, flag) in flags {
        let new = changed(from, to);
        assert!(!flag(&installed().permissions()), "{to}");
        assert!(flag(&new.permissions()), "{to}");
        assert!(new.added_permissions(&installed()), "{to}");
    }
    // The same place gaining its write mode: the flag goes up, and it is an
    // addition.
    let read_only = changed(
        "filesystems=!home;xdg-download;",
        "filesystems=!home;xdg-download;xdg-config/autostart:ro;",
    );
    let writable = changed(
        "filesystems=!home;xdg-download;",
        "filesystems=!home;xdg-download;xdg-config/autostart:create;",
    );
    assert!(!read_only.permissions().starts_with_session);
    assert!(writable.permissions().starts_with_session);
    assert!(writable.added_permissions(&read_only));
    // And the same flags again are not.
    assert!(!writable.added_permissions(&writable));
}

/// The line and paragraph separators, the Arabic letter mark, the
/// Mongolian vowel separator and the tag characters are cleaned out of an
/// entry as the control characters are: a name never breaks or hides a line.
#[test]
fn separators_marks_and_tags_are_cleaned_out_of_every_entry() {
    for c in [
        '\u{2028}',
        '\u{2029}',
        '\u{61c}',
        '\u{180e}',
        '\u{e0000}',
        '\u{e0041}',
        '\u{e007f}',
        '\u{ad}',
        '\u{2060}',
        '\u{85}',
    ] {
        let p = summary(&format!(
            "[Context]\nfilesystems=xdg-down{c}load;\n[Session Bus Policy]\norg.x.{c}Y=talk\n"
        ));
        assert_eq!(p.filesystems, ["xdg-download"], "{c:?}");
        assert_eq!(p.session_bus_names, ["org.x.Y"], "{c:?}");
        // An entry that is nothing but such a character is left out (and
        // said, unless the parser already took it for blank space).
        let p = summary(&format!("[Context]\nfilesystems={c};\n"));
        assert!(p.filesystems.is_empty(), "{c:?}");
        assert_eq!(p.truncated, !c.is_whitespace(), "{c:?}");
    }
}

/// The list Flatpak 1.18.4 really prints (Flathub, 2026-11-06, four lines
/// of `remote-ls --user --columns=ref,options -- flathub`): the empty
/// options are trimmed off, so each line is the ref alone. Fails if a line
/// with no tab is left out: every Flathub app would be.
#[test]
fn the_real_list_of_refs_alone_is_followed() {
    let listing = parse_remote_listing(
        b"app/ai.jan.Jan/x86_64/stable\n\
          app/ai.lmstudio.lm-studio/x86_64/stable\n\
          app/ai.loomfy.Loomfy/x86_64/stable\n\
          runtime/org.gnome.Platform/x86_64/49\n",
    )
    .unwrap();
    assert_eq!(listing.left_out, 0);
    assert_eq!(listing.refs.len(), 4);
    assert!(listing.refs.values().all(|f| *f == Followed::Yes));
    let get = |r: &str| listing.refs.get(&r.parse::<FlatpakRef>().unwrap()).copied();
    assert_eq!(get("app/ai.jan.Jan/x86_64/stable"), Some(Followed::Yes));
}
