use super::*;

const COMMIT: &str = "1111111111111111111111111111111111111111";

fn fragments() -> [GitRef; 4] {
    [
        GitRef::Default,
        GitRef::Branch("release/2.x".parse().unwrap()),
        GitRef::Tag("v1.0".parse().unwrap()),
        GitRef::Commit(COMMIT.parse().unwrap()),
    ]
}

/// MUST a: what each fragment fetches, the branch its mirror holds, and
/// the ref makepkg checks out there.
#[test]
fn the_fragment_to_ref_table() {
    let want = [
        ("+HEAD:refs/hyprnux/fetched", "main", "HEAD"),
        (
            "+refs/heads/release/2.x:refs/hyprnux/fetched",
            "release/2.x",
            "refs/heads/release/2.x",
        ),
        (
            "+refs/tags/v1.0:refs/hyprnux/fetched",
            "main",
            "refs/tags/v1.0",
        ),
        (
            "+1111111111111111111111111111111111111111:refs/hyprnux/fetched",
            "main",
            COMMIT,
        ),
    ];
    for (fragment, (refspec, branch, checkout)) in fragments().iter().zip(want) {
        assert_eq!(fetch_refspec(fragment), refspec);
        assert_eq!(mirror_branch(fragment), branch);
        assert_eq!(checkout_spec(fragment), checkout);
    }
}

#[test]
fn only_plain_tag_names_are_bundled() {
    assert_eq!(tag_ref("refs/tags/v1.0").as_deref(), Some("refs/tags/v1.0"));
    for line in [
        "refs/tags/-x",
        "refs/tags/a..b",
        "refs/tags/a b",
        "refs/tags/é",
        "refs/heads/main",
        "refs/tags/",
        "v1",
    ] {
        assert_eq!(tag_ref(line), None, "{line}");
    }
}

/// No call is a shell, and every program is the closed list's.
#[test]
fn the_programs_are_fixed_and_none_is_a_shell() {
    let url: HttpsUrl = "https://example.org/a".to_string().try_into().unwrap();
    let commit: GitObjectId = COMMIT.parse().unwrap();
    let calls = [
        pacman_key_init(),
        pacman_key_populate(),
        sysusers(),
        pacman_sync(&["gcc".parse().unwrap()]),
        pacman_aur_deps(&["a-1-1-any.pkg.tar.zst".parse().unwrap()]),
        curl(0, &url),
        git_init_fetch_repo(0),
        git_fetch(0, &url, &GitRef::Default),
        git_fetch_rev_parse(0, "x"),
        git_merged_tags(0, &commit),
        git_bundle(0, &[]),
        git_init_mirror("foo"),
        git_fetch_bundle("foo", 0, "main"),
        git_set_head("foo", "main"),
        git_set_origin("foo", &url),
        git_mirror_refs("foo"),
        git_mirror_unmerged("foo", &commit),
        git_mirror_head("foo"),
        git_mirror_rev_parse("foo", "x"),
        makepkg_printsrcinfo(),
        makepkg_build(1, false),
        makepkg_build(1, true),
    ];
    for call in &calls {
        let program = call.argv()[0].clone();
        assert!(
            [
                "/usr/bin/pacman-key",
                "/usr/bin/systemd-sysusers",
                "/usr/bin/pacman",
                "/usr/bin/curl",
                "/usr/bin/git",
                "/usr/bin/makepkg"
            ]
            .contains(&program.as_str()),
            "{program}"
        );
        assert!(!call
            .args
            .iter()
            .any(|arg| arg == "-c" && program.ends_with("sh")));
        assert!(call
            .env
            .iter()
            .any(|(name, value)| *name == "PATH" && value == "/usr/bin"));
        // Root runs only pacman-key, sysusers and pacman, never a
        // download or recipe code.
        if call.user == User::Root {
            assert!(
                matches!(
                    call.program,
                    Program::PacmanKey | Program::Sysusers | Program::Pacman
                ),
                "{program}"
            );
        }
    }
    // The plan's URL only ever follows `--`.
    for call in [curl(0, &url), git_fetch(0, &url, &GitRef::Default)] {
        let at = call
            .args
            .iter()
            .position(|arg| arg == url.as_str())
            .unwrap();
        assert_eq!(call.args[at - 1], "--");
    }
}

#[test]
fn every_git_call_of_fetch_carries_the_fixed_configuration() {
    let url: HttpsUrl = "https://example.org/a".to_string().try_into().unwrap();
    for call in [
        git_init_fetch_repo(2),
        git_fetch(2, &url, &GitRef::Default),
        git_fetch_rev_parse(2, "x"),
        git_bundle(2, &["refs/tags/v1".into()]),
    ] {
        assert_eq!(call.args[..GIT_FETCH_CONFIG.len()], GIT_FETCH_CONFIG);
    }
    assert_eq!(
        fetch_env(),
        [
            ("PATH", "/usr/bin".to_string()),
            ("LC_ALL", "C.UTF-8".into()),
            ("HOME", "/build/home".into()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
            ("GIT_TERMINAL_PROMPT", "0".into()),
            ("GIT_ALLOW_PROTOCOL", "https".into()),
        ]
    );
}
