use std::path::{Path, PathBuf};

use super::flatpakref::{self, Refusal, FLATHUB_REPO, MAX_BYTES};
use super::*;
use crate::test_support::Scratch;

fn app(id: &str) -> OpenRequest {
    OpenRequest::App(id.parse().expect("a valid id"))
}

fn flatpakref_at(path: &str) -> OpenRequest {
    OpenRequest::FlatpakRef(FlatpakRefPath(PathBuf::from(path)))
}

#[test]
fn the_three_app_links_open_the_app_page() {
    for link in [
        "hyprnux-store://app/org.mozilla.firefox",
        "HYPRNUX-STORE://app/org.mozilla.firefox",
        "appstream:org.mozilla.firefox",
        "appstream://org.mozilla.firefox",
    ] {
        assert_eq!(parse_uri(link), Ok(app("org.mozilla.firefox")), "{link}");
    }
    assert_eq!(parse_uri("appstream:vlc.desktop"), Ok(app("vlc.desktop")));
}

#[test]
fn the_updates_link_is_that_text_alone() {
    assert_eq!(
        parse_uri("hyprnux-store://updates"),
        Ok(OpenRequest::Updates)
    );
    // The scheme is read without regard to case, as for an app link.
    assert_eq!(
        parse_uri("HYPRNUX-STORE://updates"),
        Ok(OpenRequest::Updates)
    );
    // Any other shape is an unknown `hyprnux-store:` link.
    for link in [
        "hyprnux-store://Updates",
        "hyprnux-store://UPDATES",
        "hyprnux-store://updates/",
        "hyprnux-store://updates/extra",
        "hyprnux-store://updates?refresh=1",
        "hyprnux-store://updates?",
        "hyprnux-store://updates#top",
        "hyprnux-store://updates ",
        " hyprnux-store://updates",
        "hyprnux-store://updates%2F",
        "hyprnux-store://update",
        "hyprnux-store://updates2",
        "hyprnux-store:updates",
        "hyprnux-store:///updates",
        "hyprnux-store://sources",
    ] {
        assert_eq!(parse_uri(link), Err(LinkError::Scheme), "{link:?}");
    }
    assert_eq!(
        parse_uri("hyprnux-store://updates\n"),
        Err(LinkError::Control)
    );
    assert_eq!(
        parse_uri("hyprnux-store://app/updates"),
        Err(LinkError::BadId)
    );
    // The command line reads it through the same parser.
    assert_eq!(
        parse_argument("hyprnux-store://updates", || None),
        Ok(OpenRequest::Updates)
    );
}

#[test]
fn hostile_links_are_refused_with_their_reason() {
    let long_id = format!("hyprnux-store://app/org.{}", "a".repeat(INPUT_MAX));
    let cases: &[(&str, LinkError)] = &[
        // Not a link the store takes.
        ("https://flathub.org/apps/org.x.y", LinkError::Scheme),
        ("javascript:alert(1)", LinkError::Scheme),
        ("hyprnux-store:org.x.y", LinkError::Scheme),
        ("hyprnux-store://install/org.x.y", LinkError::Scheme),
        ("hyprnux-store://remove/org.x.y", LinkError::Scheme),
        ("hyprnux-store://App/org.x.y", LinkError::Scheme),
        ("org.x.y", LinkError::Scheme),
        ("", LinkError::Scheme),
        ("1abc:org.x.y", LinkError::Scheme),
        // Query strings and fragments are refused, never ignored.
        (
            "hyprnux-store://app/org.x.y?action=install",
            LinkError::Query,
        ),
        ("hyprnux-store://app/org.x.y?", LinkError::Query),
        ("appstream:org.x.y#install", LinkError::Fragment),
        ("hyprnux-store://app/org.x.y#", LinkError::Fragment),
        // No percent trick in an id.
        ("hyprnux-store://app/org.x%2Ey", LinkError::Percent),
        ("hyprnux-store://app/org.x.y%00", LinkError::Percent),
        ("hyprnux-store://app/%2e%2e", LinkError::Percent),
        // Not an id.
        ("hyprnux-store://app/", LinkError::BadId),
        ("hyprnux-store://app/..", LinkError::BadId),
        ("hyprnux-store://app/../etc/passwd", LinkError::BadId),
        ("hyprnux-store://app/org.x.y/", LinkError::BadId),
        ("hyprnux-store://app/org.x.y/install", LinkError::BadId),
        ("hyprnux-store://app/org..y", LinkError::BadId),
        ("hyprnux-store://app/firefox", LinkError::BadId),
        ("hyprnux-store://app/org.x.y z", LinkError::BadId),
        ("hyprnux-store://app/org.x.y;rm", LinkError::BadId),
        ("hyprnux-store://app/-org.x.y", LinkError::BadId),
        ("appstream:org.mozilla.firéfox", LinkError::BadId),
        // Caps first.
        ("hyprnux-store://app/org.x.y\n", LinkError::Control),
        ("hyprnux-store://app/org.x\u{0}.y", LinkError::Control),
        ("hyprnux-store://app/org.x.y\u{1b}[2J", LinkError::Control),
        (&long_id, LinkError::TooLong),
    ];
    for (link, why) in cases {
        assert_eq!(parse_uri(link), Err(*why), "{link:?}");
    }
}

#[test]
fn a_file_link_names_a_local_flatpakref_only() {
    assert_eq!(
        parse_uri("file:///home/me/Downloads/app.flatpakref"),
        Ok(flatpakref_at("/home/me/Downloads/app.flatpakref"))
    );
    assert_eq!(
        parse_uri("file://localhost/home/me/app.flatpakref"),
        Ok(flatpakref_at("/home/me/app.flatpakref"))
    );
    assert_eq!(
        parse_uri("file:///home/me/My%20Apps/caf%C3%A9.flatpakref"),
        Ok(flatpakref_at("/home/me/My Apps/café.flatpakref"))
    );
    let cases: &[(&str, LinkError)] = &[
        ("file://evil.example/app.flatpakref", LinkError::Host),
        ("file://127.0.0.1/app.flatpakref", LinkError::Host),
        ("file://user@localhost/app.flatpakref", LinkError::Host),
        ("file:app.flatpakref", LinkError::NotAbsolute),
        ("file:/home/app.flatpakref", LinkError::NotAbsolute),
        ("file://localhost", LinkError::NotAbsolute),
        ("file:///home/me/../root/app.flatpakref", LinkError::DotPart),
        (
            "file:///home/me/%2e%2e/root/app.flatpakref",
            LinkError::DotPart,
        ),
        (
            "file:///home/me/%2E%2E/root/app.flatpakref",
            LinkError::DotPart,
        ),
        ("file:///home/./app.flatpakref", LinkError::DotPart),
        ("file:///home//app.flatpakref", LinkError::DotPart),
        (
            "file:///home/me/%2F%2E%2E/app.flatpakref",
            LinkError::DotPart,
        ),
        ("file:///home/app.flatpakref%00.txt", LinkError::Nul),
        ("file:///home/app%00.flatpakref", LinkError::Nul),
        ("file:///home/app%0a.flatpakref", LinkError::Control),
        ("file:///home/app%ff.flatpakref", LinkError::NotText),
        ("file:///home/app%2.flatpakref", LinkError::Percent),
        ("file:///home/app%zz.flatpakref", LinkError::Percent),
        ("file:///home/app.flatpakref%", LinkError::Percent),
        ("file:///home/app.flatpakref?x=1", LinkError::Query),
        ("file:///home/app.flatpakref#x", LinkError::Fragment),
        ("file:///etc/passwd", LinkError::NotFlatpakRef),
        ("file:///home/.flatpakref", LinkError::NotFlatpakRef),
        ("file:///home/app.flatpakref/", LinkError::DotPart),
        ("file:///home/app.flatpakrepo", LinkError::NotFlatpakRef),
        ("file:///home/app.flatpakref.sh", LinkError::NotFlatpakRef),
    ];
    for (link, why) in cases {
        assert_eq!(parse_uri(link), Err(*why), "{link:?}");
    }
}

#[test]
fn every_link_past_the_cap_is_refused_before_anything_else() {
    // The cap holds for every scheme, whatever follows.
    for prefix in ["hyprnux-store://app/", "appstream:", "file:///", "nope:"] {
        let link = format!("{prefix}{}", "a".repeat(INPUT_MAX));
        assert_eq!(parse_uri(&link), Err(LinkError::TooLong), "{prefix}");
        assert_eq!(parse_argument(&link, || None), Err(LinkError::TooLong));
    }
    // Exactly the cap is read (and refused or not on its own merits).
    let id = format!("org.{}", "a".repeat(200));
    let link = format!("hyprnux-store://app/{id}");
    assert_eq!(parse_uri(&link), Ok(app(&id)));
}

#[test]
fn a_command_line_path_goes_through_the_same_parser() {
    let cwd = || Some(PathBuf::from("/home/me/Downloads"));
    assert_eq!(
        parse_argument("app.flatpakref", cwd),
        Ok(flatpakref_at("/home/me/Downloads/app.flatpakref"))
    );
    assert_eq!(
        parse_argument("./app.flatpakref", cwd),
        Ok(flatpakref_at("/home/me/Downloads/app.flatpakref"))
    );
    assert_eq!(
        parse_argument("/srv/My Apps/app.flatpakref", || None),
        Ok(flatpakref_at("/srv/My Apps/app.flatpakref"))
    );
    assert_eq!(
        parse_argument("hyprnux-store://app/org.x.y", || None),
        Ok(app("org.x.y"))
    );
    // A path that holds `%` is the path, not an escape.
    assert_eq!(
        parse_argument("/srv/100%25/app.flatpakref", || None),
        Ok(flatpakref_at("/srv/100%25/app.flatpakref"))
    );
    assert_eq!(
        parse_argument("../app.flatpakref", cwd),
        Err(LinkError::DotPart)
    );
    assert_eq!(
        parse_argument("/a/../app.flatpakref", cwd),
        Err(LinkError::DotPart)
    );
    assert_eq!(
        parse_argument("notes.txt", cwd),
        Err(LinkError::NotFlatpakRef)
    );
    assert_eq!(
        parse_argument("app.flatpakref", || None),
        Err(LinkError::NoCurrentDir)
    );
    assert_eq!(
        parse_argument("app\n.flatpakref", cwd),
        Err(LinkError::Control)
    );
}

#[test]
fn a_request_written_for_another_launch_reads_back_the_same() {
    for request in [
        app("org.mozilla.firefox"),
        flatpakref_at("/home/me/My Apps/café #1?.flatpakref"),
        flatpakref_at("/srv/100%/app.flatpakref"),
    ] {
        let uri = to_uri(&request).expect("a URI");
        assert_eq!(parse_uri(&uri), Ok(request), "{uri}");
    }
    assert_eq!(to_uri(&OpenRequest::Search("x".into())), None);
}

#[test]
fn search_text_is_cleaned_and_capped() {
    let searched = |text: &str| match search(text) {
        Ok(OpenRequest::Search(text)) => text,
        other => panic!("not a search: {other:?}"),
    };
    assert_eq!(searched("  firefox  "), "firefox");
    assert_eq!(searched("fire\u{0}fox\n"), "firefox");
    assert_eq!(searched("\u{1b}[2Jgimp"), "[2Jgimp");
    assert_eq!(searched("abc\u{202E}fdp.exe"), "abcfdp.exe");
    assert_eq!(searched("\u{2066}x\u{2069}\u{200F}"), "x");
    assert_eq!(searched(""), "");
    assert_eq!(searched(" \t\n "), "");
    assert_eq!(searched("éditeur d’images"), "éditeur d’images");
    let long = "é".repeat(SEARCH_MAX + 50);
    assert_eq!(searched(&long).chars().count(), SEARCH_MAX);
    // No trailing space left by the cut.
    let spaced = format!("{} x", "a".repeat(SEARCH_MAX - 1));
    assert_eq!(searched(&spaced), "a".repeat(SEARCH_MAX - 1));
    assert_eq!(search(&"a".repeat(INPUT_MAX + 1)), Err(LinkError::TooLong));
}

#[test]
fn actions_open_a_search_and_nothing_else() {
    assert_eq!(
        action(ACTION_SEARCH, Some("foo")),
        Action::Open(OpenRequest::Search("foo".into()))
    );
    assert_eq!(action(ACTION_SEARCH, None), Action::Ignored);
    assert_eq!(
        action(ACTION_SEARCH, Some(&"a".repeat(INPUT_MAX + 1))),
        Action::Ignored
    );
    assert_eq!(
        action(ACTION_UPDATES, None),
        Action::Open(OpenRequest::Updates)
    );
    assert_eq!(action(ACTION_UPDATES, Some("x")), Action::Ignored);
    assert_eq!(to_uri(&OpenRequest::Updates), None);
    assert_eq!(
        action(ACTION_SOURCES, None),
        Action::Open(OpenRequest::Sources)
    );
    assert_eq!(action(ACTION_SOURCES, Some("x")), Action::Ignored);
    assert_eq!(to_uri(&OpenRequest::Sources), None);
    assert!(!RESERVED_ACTIONS.contains(&ACTION_SOURCES));
    for reserved in RESERVED_ACTIONS {
        assert_eq!(action(reserved, None), Action::Reserved);
        assert_eq!(action(reserved, Some("x")), Action::Reserved);
    }
    for other in [
        "install", "remove", "update", "launch", "quit", "Search", "", "search ",
    ] {
        assert_eq!(action(other, Some("org.x.y")), Action::Ignored, "{other:?}");
    }
}

#[test]
fn an_activation_token_is_short_printable_ascii() {
    assert!(ActivationToken::parse("abc-123_XYZ:0").is_some());
    assert!(ActivationToken::parse(&"a".repeat(TOKEN_MAX)).is_some());
    for bad in [
        String::new(),
        "a".repeat(TOKEN_MAX + 1),
        "a b".into(),
        "a\nb".into(),
        "tok\u{0}".into(),
        "jeton-é".into(),
    ] {
        assert!(ActivationToken::parse(&bad).is_none(), "{bad:?}");
    }
    let token = ActivationToken::parse("secret").expect("valid");
    assert_eq!(format!("{token:?}"), "ActivationToken(..)");
}

#[test]
fn logs_show_a_link_only_in_a_debug_build() {
    let expected = if cfg!(debug_assertions) {
        "hyprnux-store://app/a.b"
    } else {
        "(hidden)"
    };
    assert_eq!(shown("hyprnux-store://app/a.b"), expected);
}

// --- .flatpakref -----------------------------------------------------------

fn keyfile(name: &str, url: &str) -> String {
    format!(
        "[Flatpak Ref]\nTitle=An app\nName={name}\nBranch=stable\nUrl={url}\n\
         IsRuntime=false\nGPGKey=mQINBFlD2sABEADsiUZUOYBg1UdDaWkEdJYkTSZD68214m8Q1fbrP5AptaUfCl8K\n\
         RuntimeRepo=https://evil.example/repo.flatpakrepo\n"
    )
}

#[test]
fn a_flathub_flatpakref_names_its_app() {
    assert_eq!(
        flatpakref::parse(&keyfile("org.gimp.GIMP", FLATHUB_REPO)),
        Ok("org.gimp.GIMP".parse().expect("id"))
    );
    // Parsed, not compared as text: these are Flathub's URL too.
    for url in [
        "https://dl.flathub.org/repo",
        "https://DL.Flathub.org/repo/",
        "HTTPS://dl.flathub.org:443/repo/",
    ] {
        assert!(flatpakref::is_flathub(url), "{url}");
    }
    // Other groups, comments and keys are ignored.
    let text = format!(
        "# a comment\n[Other]\nName=evil.app.id\nUrl=https://evil.example/\n\n{}",
        keyfile("org.gimp.GIMP", FLATHUB_REPO)
    );
    assert_eq!(
        flatpakref::parse(&text),
        Ok("org.gimp.GIMP".parse().expect("id"))
    );
}

#[test]
fn a_url_other_than_flathub_is_refused() {
    for url in [
        "https://dl.flathub.org.evil.example/repo/",
        "https://dl.flathub.org@evil.example/repo/",
        "https://evil.example@dl.flathub.org/repo/",
        "https://user:pass@dl.flathub.org/repo/",
        "http://dl.flathub.org/repo/",
        "https://dl.flathub.org:8443/repo/",
        "https://dl.flathub.org/repo/../evil/",
        "https://dl.flathub.org/repo/beta-repo/",
        "https://dl.flathub.org/repo/?x=1",
        "https://dl.flathub.org/repo/#x",
        "https://dl.flathub.org/rep",
        "https://flathub.org/repo/",
        "https://dl.flathub.org./repo/",
        "https://dl.flathub.org/repo%2F",
        "file:///var/lib/flatpak/repo/",
        "oci+https://registry.example/",
        "",
    ] {
        assert!(!flatpakref::is_flathub(url), "{url}");
        assert_eq!(
            flatpakref::parse(&keyfile("org.gimp.GIMP", url)),
            Err(Refusal::OtherSource),
            "{url}"
        );
    }
}

#[test]
fn a_flatpakref_with_missing_or_doubled_keys_is_refused() {
    let no_url = "[Flatpak Ref]\nName=org.gimp.GIMP\n";
    assert_eq!(flatpakref::parse(no_url), Err(Refusal::NoUrl));
    let no_name = format!("[Flatpak Ref]\nUrl={FLATHUB_REPO}\n");
    assert_eq!(flatpakref::parse(&no_name), Err(Refusal::Name));
    let bad_name = keyfile("../../etc/passwd", FLATHUB_REPO);
    assert_eq!(flatpakref::parse(&bad_name), Err(Refusal::Name));
    let in_other_group = format!("[Other]\nName=org.gimp.GIMP\nUrl={FLATHUB_REPO}\n");
    assert_eq!(flatpakref::parse(&in_other_group), Err(Refusal::Name));
    let doubled_name = format!(
        "{}Name=org.evil.App\n",
        keyfile("org.gimp.GIMP", FLATHUB_REPO)
    );
    assert_eq!(flatpakref::parse(&doubled_name), Err(Refusal::Malformed));
    let doubled_url = format!(
        "{}Url=https://evil.example/\n",
        keyfile("org.gimp.GIMP", FLATHUB_REPO)
    );
    assert_eq!(flatpakref::parse(&doubled_url), Err(Refusal::Malformed));
    let doubled_group = format!(
        "{}[Flatpak Ref]\nName=org.evil.App\n",
        keyfile("org.gimp.GIMP", FLATHUB_REPO)
    );
    assert_eq!(flatpakref::parse(&doubled_group), Err(Refusal::Malformed));
    assert_eq!(
        flatpakref::parse("[Flatpak Ref\nName=a.b\n"),
        Err(Refusal::Malformed)
    );
    assert_eq!(
        flatpakref::parse("[Flatpak Ref]\njunk line\n"),
        Err(Refusal::Malformed)
    );
    assert_eq!(flatpakref::parse(""), Err(Refusal::Name));
    assert!(Refusal::OtherSource.is_unknown_source());
    assert!(Refusal::NoUrl.is_unknown_source());
    assert!(!Refusal::Name.is_unknown_source());
}

fn ref_path(path: &Path) -> FlatpakRefPath {
    FlatpakRefPath(path.to_path_buf())
}

#[test]
fn reading_a_flatpakref_file_holds_every_bound() {
    let scratch = Scratch::new("link-flatpakref");
    let good = scratch.path().join("gimp.flatpakref");
    std::fs::write(&good, keyfile("org.gimp.GIMP", FLATHUB_REPO)).expect("write");
    assert_eq!(
        flatpakref::read(&ref_path(&good)),
        Ok("org.gimp.GIMP".parse().expect("id"))
    );

    let other = scratch.path().join("other.flatpakref");
    std::fs::write(
        &other,
        keyfile("org.gimp.GIMP", "https://evil.example/repo/"),
    )
    .expect("write");
    assert_eq!(
        flatpakref::read(&ref_path(&other)),
        Err(Refusal::OtherSource)
    );

    // Past 64 KiB, whatever the content: a comment padding a valid file.
    let big = scratch.path().join("big.flatpakref");
    let mut text = keyfile("org.gimp.GIMP", FLATHUB_REPO);
    text.push('#');
    text.push_str(&"x".repeat(MAX_BYTES as usize + 1 - text.len()));
    assert_eq!(text.len() as u64, MAX_BYTES + 1);
    std::fs::write(&big, &text).expect("write");
    assert_eq!(flatpakref::read(&ref_path(&big)), Err(Refusal::TooLarge));
    // Exactly the cap is read.
    text.pop();
    std::fs::write(&big, &text).expect("write");
    assert_eq!(
        flatpakref::read(&ref_path(&big)),
        Ok("org.gimp.GIMP".parse().expect("id"))
    );

    let link = scratch.path().join("link.flatpakref");
    std::os::unix::fs::symlink(&good, &link).expect("symlink");
    assert_eq!(flatpakref::read(&ref_path(&link)), Err(Refusal::Link));

    // A fifo with no writer: refused at once, never waited on.
    let fifo = scratch.path().join("fifo.flatpakref");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .expect("mkfifo");
    assert_eq!(flatpakref::read(&ref_path(&fifo)), Err(Refusal::NotRegular));

    let folder = scratch.path().join("folder.flatpakref");
    std::fs::create_dir(&folder).expect("mkdir");
    assert_eq!(
        flatpakref::read(&ref_path(&folder)),
        Err(Refusal::NotRegular)
    );

    let binary = scratch.path().join("binary.flatpakref");
    std::fs::write(&binary, b"[Flatpak Ref]\nName=\xff\xfe\n").expect("write");
    assert_eq!(flatpakref::read(&ref_path(&binary)), Err(Refusal::NotText));

    let missing = scratch.path().join("missing.flatpakref");
    assert_eq!(
        flatpakref::read(&ref_path(&missing)),
        Err(Refusal::Unreadable)
    );
}
