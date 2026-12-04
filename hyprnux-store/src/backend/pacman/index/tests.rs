//! Tests of the catalog index, on databases built in memory (the same
//! path production takes: gzip'd tars in a sandboxed system, the user's
//! [`RuntimeDbCopy`] seeded from it) and on the public catalog fixture.
//! No test starts a process: the repository order comes from a fixture
//! runner.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use super::*;
use crate::backend::pacman::argv::{HelperDbPath, SyncInstall};
use crate::backend::pacman::conf::{read_repo_order, RepoDumpError, PACMAN_CONF_DUMP};
use crate::backend::pacman::syncdb::DbReadKind;
use crate::backend::transaction::FingerprintInput;
use crate::i18n::I18n;
use crate::ident::TransactionId;
use crate::private_dir::RuntimeDir;
use crate::process::{Exec, ExecError, ExitKind, FixtureAnswer, FixtureExec, Program};
use crate::test_support::{
    catalog_root, conf_dump, conf_dump_all, conf_dump_exec, db, pacman_sandbox, runtime_fixture,
    PacmanSandbox, Scratch, TestPkg,
};

fn order(repos: &[&str]) -> Result<RepoOrder, RepoOrderError> {
    read_repo_order(&conf_dump_all(repos))
}

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

fn repo(text: &str) -> RepoName {
    text.parse().unwrap()
}

fn query(text: &str) -> SearchQuery {
    SearchQuery::new(text).unwrap()
}

/// A fingerprint standing for the files an index was read from.
fn fingerprint(label: &str) -> DbFingerprint {
    DbFingerprint::of(&[FingerprintInput::Contents(label.as_bytes().to_vec())])
}

/// What an install of `package` names, the files being the ones `index` was
/// read from.
fn target_of(
    index: &PacmanIndex,
    package: &str,
) -> Result<(InstallTarget, Option<UnpinnedReason>), BackendError> {
    index.install_target(&name(package), index.fingerprint())
}

fn parts_at(
    root: &SystemRoot,
    runtime: &RuntimeDir,
    order: Result<RepoOrder, RepoOrderError>,
) -> IndexParts {
    let copy = RuntimeDbCopy::prepare(runtime, root).unwrap();
    IndexParts::read(
        root,
        &copy,
        order,
        fingerprint("test"),
        &mut RepoIndexCache::new(),
    )
    .unwrap()
}

fn build_at(
    root: &SystemRoot,
    runtime: &RuntimeDir,
    order: Result<RepoOrder, RepoOrderError>,
) -> PacmanIndex {
    PacmanIndex::build(parts_at(root, runtime, order)).unwrap()
}

fn build(sandbox: &PacmanSandbox, order: Result<RepoOrder, RepoOrderError>) -> PacmanIndex {
    build_at(&sandbox.root, &sandbox.runtime(), order)
}

fn names(entries: &[CatalogEntry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.name.as_str()).collect()
}

/// The operands after `--` of every command a target reaches.
fn operands_of(targets: &[InstallTarget], sandbox: &PacmanSandbox) -> Vec<Vec<String>> {
    let copy = RuntimeDbCopy::prepare(&sandbox.runtime(), &sandbox.root).unwrap();
    let id: TransactionId = "00112233445566778899aabbccddeeff".parse().unwrap();
    let helper = HelperDbPath::new(&id);
    let install = SyncInstall::new(targets.to_vec());
    let query = copy.plan_query(targets.to_vec());
    [
        install.argv(),
        install.download_step(&helper),
        install.commit_step(),
        query.argv(),
    ]
    .iter()
    .map(|argv| {
        let parts: Vec<String> = argv
            .as_slice()
            .iter()
            .map(|part| part.to_str().unwrap().to_string())
            .collect();
        let dashes = parts.iter().position(|part| part == "--").unwrap();
        parts[dashes + 1..].to_vec()
    })
    .collect()
}

fn vlc_in_two_repos() -> PacmanSandbox {
    let pro = [TestPkg::sync("vlc", "3.0.20-1", "Video player")];
    let extra = [TestPkg::sync("vlc", "3.0.23-1", "Video player")];
    pacman_sandbox(
        "idx-vlc",
        &[("hyprnux-pro", &pro), ("extra", &extra), ("core", &[])],
        &[],
    )
}

/// Whether the row of `name` says its repository is certainly the one
/// `pacman -S name` takes (the editorial marks' condition).
fn row_pinned(index: &PacmanIndex, name: &str) -> bool {
    let row = index.rows().find(|row| row.name.as_str() == name).unwrap();
    row.offered.unwrap().pinned
}

fn installed_by_name(
    index: &PacmanIndex,
) -> (Vec<InstalledPackage>, HashMap<String, InstalledPackage>) {
    let list = index.installed();
    let by_name = list
        .iter()
        .map(|package| (package.name.to_string(), package.clone()))
        .collect();
    (list, by_name)
}

// ---------------------------------------------------------------- the order

#[test]
fn the_first_repo_in_pacman_conf_order_wins() {
    let sandbox = vlc_in_two_repos();
    // Alphabetically `extra` comes before `hyprnux-pro`; pacman.conf lists
    // `hyprnux-pro` first, and that is the one that counts.
    let index = build(&sandbox, order(&["hyprnux-pro", "core", "extra"]));
    let found = index.search(&query("vlc"));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].version, "3.0.20-1");
    assert_eq!(found[0].origin, Origin::Repo(repo("hyprnux-pro")));
    let info = index.info(&name("vlc")).unwrap();
    assert_eq!(info.entry.version, "3.0.20-1");
    assert_eq!(info.entry.origin, Origin::Repo(repo("hyprnux-pro")));

    let (target, why) = target_of(&index, "vlc").unwrap();
    assert!(why.is_none());
    assert_eq!(target.to_arg(), "hyprnux-pro/vlc");
    assert!(target.is_pinned());
    assert!(row_pinned(&index, "vlc"));
    for operands in operands_of(&[target], &sandbox) {
        assert_eq!(operands, ["hyprnux-pro/vlc"]);
        // No command names the other repository's package.
        assert!(operands
            .iter()
            .all(|operand| !operand.starts_with("extra/")));
    }

    // The other order gives the other repository's version.
    let index = build(&sandbox, order(&["extra", "hyprnux-pro"]));
    let found = index.search(&query("vlc"));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].version, "3.0.23-1");
    assert_eq!(found[0].origin, Origin::Repo(repo("extra")));
    let (target, _) = target_of(&index, "vlc").unwrap();
    assert_eq!(target.to_arg(), "extra/vlc");
    for operands in operands_of(&[target], &sandbox) {
        assert_eq!(operands, ["extra/vlc"]);
        assert!(operands
            .iter()
            .all(|operand| !operand.starts_with("hyprnux-pro/")));
    }
}

fn unusable_orders() -> Vec<(&'static str, Exec)> {
    let answering = |answer: FixtureAnswer| {
        FixtureExec::new()
            .answering(PACMAN_CONF_DUMP, answer)
            .into_exec()
    };
    let output = |status, stdout: &[u8], stderr: &[u8]| FixtureAnswer::Output {
        status,
        stdout: stdout.to_vec(),
        stderr: stderr.to_vec(),
    };
    let both = conf_dump(&[("hyprnux-pro", &["All"]), ("extra", &["All"])]).into_bytes();
    let mut over_cap = both.clone();
    while over_cap.len() <= PACMAN_CONF_DUMP.limits.stdout_max {
        over_cap.extend_from_slice(b"Server = https://mirror.example.org/extra/os/x86_64\n");
    }
    vec![
        ("the refusing runner", Exec::Refuse),
        ("a fixture with no answer", FixtureExec::new().into_exec()),
        (
            "pacman-conf missing",
            answering(FixtureAnswer::Error(ExecError::Missing(
                Program::PacmanConf,
            ))),
        ),
        (
            "a timeout",
            answering(FixtureAnswer::Error(ExecError::TimedOut(
                Program::PacmanConf,
            ))),
        ),
        (
            "too much output",
            answering(FixtureAnswer::Error(ExecError::StdoutTooLarge(
                Program::PacmanConf,
            ))),
        ),
        (
            "a spawn error",
            answering(FixtureAnswer::Error(ExecError::Spawn(
                crate::process::SpawnError::os(libc::EACCES),
            ))),
        ),
        (
            "an exit status",
            answering(output(ExitKind::Code(1), &both, b"error: x\n")),
        ),
        (
            "a signal",
            answering(output(ExitKind::Signal(11), b"", b"")),
        ),
        (
            "an unterminated dump",
            answering(output(ExitKind::Code(0), &both[..both.len() - 1], b"")),
        ),
        (
            "a bad name",
            answering(output(
                ExitKind::Code(0),
                b"[options]\n[hyprnux-pro]\n[local]\n[extra]\n",
                b"",
            )),
        ),
        (
            // The format `--repo-list` printed: not a dump.
            "a bare list of names",
            answering(output(ExitKind::Code(0), b"hyprnux-pro\nextra\n", b"")),
        ),
        (
            "a line that is no setting",
            answering(output(
                ExitKind::Code(0),
                b"[options]\n[hyprnux-pro]\nUsage: Search\n[extra]\n",
                b"",
            )),
        ),
        (
            "an unknown usage",
            answering(output(
                ExitKind::Code(0),
                b"[options]\n[hyprnux-pro]\nUsage = Search\nUsage = Browse\n[extra]\n",
                b"",
            )),
        ),
        (
            "a dump past the cap",
            answering(output(ExitKind::Code(0), &over_cap, b"")),
        ),
    ]
}

#[test]
fn no_target_is_qualified_when_the_order_is_unknown() {
    let sandbox = vlc_in_two_repos();
    for (what, exec) in unusable_orders() {
        let failure = read_repo_order(&exec).unwrap_err();
        let index = build(&sandbox, Err(failure.clone()));
        // Browsing still works over every database of the copy.
        let found = index.search(&query("vlc"));
        assert_eq!(names(&found), ["vlc"], "{what}");
        assert_eq!(found[0].origin, Origin::Unknown, "{what}");
        assert!(index.order().is_err(), "{what}");
        let (target, why) = target_of(&index, "vlc").unwrap();
        assert_eq!(target, InstallTarget::ByName(name("vlc")), "{what}");
        assert_eq!(why, Some(UnpinnedReason::Order(failure)), "{what}");
        assert!(!row_pinned(&index, "vlc"), "{what}");
        for operands in operands_of(&[target], &sandbox) {
            assert_eq!(operands, ["vlc"], "{what}");
        }
    }
}

/// The order of `repos`, each with its `Usage` lines (none: pacman's
/// default).
fn order_with(repos: &[(&str, &[&str])]) -> Result<RepoOrder, RepoOrderError> {
    read_repo_order(&conf_dump_exec(conf_dump(repos)))
}

#[test]
fn a_repo_no_install_uses_neither_offers_nor_hides_a_later_one() {
    // `hyprnux-pro` lists vlc first, but pacman.conf gives it no `Install`
    // and no `Upgrade`: `pacman -S vlc` skips it and takes `extra`'s, and a
    // `hyprnux-pro/vlc` target would install the version it never picks.
    let sandbox = vlc_in_two_repos();
    for usages in [&["Search"][..], &["Sync", "Search"], &["Sync"]] {
        let order = order_with(&[("hyprnux-pro", usages), ("core", &["All"]), ("extra", &[])]);
        let index = build(&sandbox, order);
        let found = index.search(&query("vlc"));
        assert_eq!(found.len(), 1, "{usages:?}");
        assert_eq!(found[0].version, "3.0.23-1", "{usages:?}");
        assert_eq!(found[0].origin, Origin::Repo(repo("extra")), "{usages:?}");
        let (target, why) = target_of(&index, "vlc").unwrap();
        assert_eq!(why, None, "{usages:?}");
        assert_eq!(target.to_arg(), "extra/vlc", "{usages:?}");
        for operands in operands_of(&[target], &sandbox) {
            assert_eq!(operands, ["extra/vlc"], "{usages:?}");
        }
        // It stays in the order, known.
        let known = index.order().unwrap();
        assert_eq!(known.position(&repo("hyprnux-pro")), Some(0));
        assert!(!known.usage(&repo("hyprnux-pro")).unwrap().serves_installs());
    }

    // Not even unread: a skipped repository the copy holds no database for
    // casts no doubt on the ones after it.
    let order = order_with(&[
        ("testing", &["Search"]),
        ("hyprnux-pro", &["Sync", "Search"]),
        ("extra", &["All"]),
    ]);
    let index = build(&sandbox, order);
    let (target, why) = target_of(&index, "vlc").unwrap();
    assert_eq!((target.to_arg().as_str(), why), ("extra/vlc", None));
    assert!(index.status().unread.is_empty());

    // A package only a skipped repository lists is not offered: nothing
    // installs it by name.
    let only = [TestPkg::sync("mpv", "0.38-1", "Media player")];
    let sandbox = pacman_sandbox(
        "idx-usage-only",
        &[("hyprnux-pro", &only), ("extra", &[])],
        &[],
    );
    let index = build(
        &sandbox,
        order_with(&[("hyprnux-pro", &["Search"]), ("extra", &["All"])]),
    );
    assert!(index.search(&query("mpv")).is_empty());
    assert!(matches!(
        target_of(&index, "mpv"),
        Err(BackendError::NotFound(missing)) if missing.as_str() == "mpv"
    ));
}

#[test]
fn usage_lines_add_up_to_what_pacman_looks_a_name_up_in() {
    let sandbox = vlc_in_two_repos();
    // `Search` then `Install` on two lines: an install repository, first.
    let index = build(
        &sandbox,
        order_with(&[("hyprnux-pro", &["Search", "Install"]), ("extra", &["All"])]),
    );
    let (target, why) = target_of(&index, "vlc").unwrap();
    assert_eq!((target.to_arg().as_str(), why), ("hyprnux-pro/vlc", None));
    assert_eq!(index.search(&query("vlc"))[0].version, "3.0.20-1");
    // `-Su` never updates from an `Install`-only repository: the origin is
    // not claimed.
    assert_eq!(index.search(&query("vlc"))[0].origin, Origin::Unknown);

    // `Upgrade` alone: libalpm looks a bare name up there too, so it is the
    // one pacman picks and the one pinned.
    let index = build(
        &sandbox,
        order_with(&[("hyprnux-pro", &["Sync", "Upgrade"]), ("extra", &["All"])]),
    );
    let (target, why) = target_of(&index, "vlc").unwrap();
    assert_eq!((target.to_arg().as_str(), why), ("hyprnux-pro/vlc", None));
    assert_eq!(
        index.search(&query("vlc"))[0].origin,
        Origin::Repo(repo("hyprnux-pro"))
    );

    // No `Usage` line is `All`: the first repository wins as before.
    let index = build(
        &sandbox,
        order_with(&[("hyprnux-pro", &[]), ("extra", &[])]),
    );
    let (target, why) = target_of(&index, "vlc").unwrap();
    assert_eq!((target.to_arg().as_str(), why), ("hyprnux-pro/vlc", None));
    assert_eq!(
        index.search(&query("vlc"))[0].origin,
        Origin::Repo(repo("hyprnux-pro"))
    );
}

#[test]
fn a_skipped_repo_leaves_an_unlisted_package_of_unknown_origin() {
    // pacman's foreign check looks in every repository, whatever its usage;
    // the index does not read a skipped one, so it cannot say local.
    let local = [TestPkg::local("mine", "1.0-1", "Mine", None)];
    let sandbox = pacman_sandbox("idx-usage-local", &[("extra", &[])], &local);
    let skipped = build(
        &sandbox,
        order_with(&[("hidden", &["Search"]), ("extra", &["All"])]),
    );
    let (_, by_name) = installed_by_name(&skipped);
    assert_eq!(by_name["mine"].origin, Origin::Unknown);
    let plain = build(&sandbox, order_with(&[("extra", &["All"])]));
    let (_, by_name) = installed_by_name(&plain);
    assert_eq!(by_name["mine"].origin, Origin::Local);
}

#[test]
fn an_unread_database_before_the_provider_unpins_it() {
    let extra = [TestPkg::sync("vlc", "3.0.23-1", "Video player")];
    let sandbox = pacman_sandbox("idx-unread", &[("extra", &extra)], &[]);

    // `hyprnux-pro` is listed first and has no database in the copy.
    let index = build(&sandbox, order(&["hyprnux-pro", "extra"]));
    let (target, why) = target_of(&index, "vlc").unwrap();
    assert_eq!(target, InstallTarget::ByName(name("vlc")));
    assert_eq!(why, Some(UnpinnedReason::UnreadBefore(repo("hyprnux-pro"))));
    assert!(!row_pinned(&index, "vlc"));
    assert_eq!(index.search(&query("vlc"))[0].origin, Origin::Unknown);
    let status = index.status();
    assert_eq!(status.unread.len(), 1);
    assert_eq!(status.unread[0].0, repo("hyprnux-pro"));
    assert!(matches!(status.unread[0].1, UnreadDb::Missing));

    // The same repository with a database that is not gzip (zstd).
    std::fs::write(
        sandbox.root.pacman_sync_dir().join("hyprnux-pro.db"),
        [0x28, 0xb5, 0x2f, 0xfd, 0, 0],
    )
    .unwrap();
    let index = build(&sandbox, order(&["hyprnux-pro", "extra"]));
    let (target, why) = target_of(&index, "vlc").unwrap();
    assert_eq!(target, InstallTarget::ByName(name("vlc")));
    assert_eq!(why, Some(UnpinnedReason::UnreadBefore(repo("hyprnux-pro"))));
    match &index.status().unread[0].1 {
        UnreadDb::Unreadable(why) => assert!(matches!(why.kind, DbReadKind::Unsupported(_))),
        other => panic!("{other:?}"),
    }

    // Listed after the provider, the unread repository changes nothing.
    let index = build(&sandbox, order(&["extra", "hyprnux-pro"]));
    let (target, why) = target_of(&index, "vlc").unwrap();
    assert_eq!(target.to_arg(), "extra/vlc");
    assert!(why.is_none());
    assert!(row_pinned(&index, "vlc"));
}

#[test]
fn an_entry_the_reader_skipped_in_an_earlier_repository_leaves_later_targets_bare() {
    // `hyprnux-pro` holds vlc, but the entry is one the reader refuses: a
    // header-shaped line inside `%PROVIDES%` (libalpm is more lenient, so
    // pacman still sees it first), or a section given twice.
    let refused = [
        "%NAME%\nvlc\n\n%VERSION%\n3.0.20-1\n\n%PROVIDES%\nplayer\n%X%\n\n",
        "%NAME%\nvlc\n\n%VERSION%\n3.0.20-1\n\n%VERSION%\n3.0.20-1\n\n",
    ];
    for (n, desc) in refused.into_iter().enumerate() {
        let pro = [
            TestPkg::sync("vlc", "3.0.20-1", "Video player").with_desc(desc),
            TestPkg::sync("fine", "1-1", "Read as usual"),
        ];
        let extra = [TestPkg::sync("vlc", "3.0.23-1", "Video player")];
        let sandbox = pacman_sandbox(
            &format!("idx-skipped-{n}"),
            &[("hyprnux-pro", &pro), ("extra", &extra)],
            &[TestPkg::local("mine", "9-1", "Built by hand", None)],
        );
        let index = build(&sandbox, order(&["hyprnux-pro", "extra"]));
        assert!(index.status().skipped.entries >= 1, "{n}");
        assert_eq!(index.status().partial, [repo("hyprnux-pro")], "{n}");
        assert!(index.status().unread.is_empty(), "{n}");
        // A repository read only in part: the list of updates is not whole.
        assert!(!index.updates_complete(), "{n}");

        // extra's vlc is not claimed as the first one: pacman may take the
        // entry the reader refused.
        let (target, why) = target_of(&index, "vlc").unwrap();
        assert_eq!(target, InstallTarget::ByName(name("vlc")), "{n}");
        assert_eq!(
            why,
            Some(UnpinnedReason::PartialBefore(repo("hyprnux-pro"))),
            "{n}"
        );
        assert!(!row_pinned(&index, "vlc"), "{n}");
        assert_eq!(
            index.search(&query("vlc"))[0].origin,
            Origin::Unknown,
            "{n}"
        );
        for operands in operands_of(&[target], &sandbox) {
            assert_eq!(operands, ["vlc"], "{n}");
        }
        // What the repository itself lists is still first in the order.
        let (fine, why) = target_of(&index, "fine").unwrap();
        assert_eq!(fine.to_arg(), "hyprnux-pro/fine", "{n}");
        assert!(why.is_none(), "{n}");
        // And nothing can be said to be installed from nowhere.
        assert_eq!(
            index.search(&query("mine"))[0].origin,
            Origin::Unknown,
            "{n}"
        );

        // Listed after the repository that has the skipped entry, the
        // package is first whatever that entry was.
        let index = build(&sandbox, order(&["extra", "hyprnux-pro"]));
        let (target, why) = target_of(&index, "vlc").unwrap();
        assert_eq!(target.to_arg(), "extra/vlc", "{n}");
        assert!(why.is_none(), "{n}");
    }
}

#[test]
fn with_no_order_a_name_the_repositories_disagree_on_is_shown_without_a_version() {
    let failure = read_repo_order(&Exec::Refuse).unwrap_err();
    // Different versions: no repository is first, so none is claimed.
    let sandbox = vlc_in_two_repos();
    let index = build(&sandbox, Err(failure.clone()));
    let found = index.search(&query("vlc"));
    assert_eq!(names(&found), ["vlc"]);
    assert_eq!(found[0].version, "");
    assert_eq!(found[0].summary, "");
    assert_eq!(found[0].origin, Origin::Unknown);
    let info = index.info(&name("vlc")).unwrap();
    assert_eq!(info.entry.version, "");
    assert_eq!(info.download_bytes, None);
    // A name that is found by its own, not by the summary of one of them.
    assert!(index.search(&query("player")).is_empty());

    // The same entry in both: nothing to disagree on.
    let same = [TestPkg::sync("tool", "1.0-1", "A tool")];
    let sandbox = pacman_sandbox("idx-agree", &[("alpha", &same), ("beta", &same)], &[]);
    let index = build(&sandbox, Err(failure));
    let found = index.search(&query("tool"));
    assert_eq!(found[0].version, "1.0-1");
    assert_eq!(found[0].summary, "A tool");
    // A known order never blanks anything: the first repository is shown.
    let sandbox = vlc_in_two_repos();
    let index = build(&sandbox, order(&["hyprnux-pro", "extra"]));
    assert_eq!(index.search(&query("vlc"))[0].version, "3.0.20-1");
}

#[test]
fn a_target_is_qualified_only_when_the_files_are_the_ones_the_index_was_read_from() {
    let sandbox = vlc_in_two_repos();
    let index = build(&sandbox, order(&["hyprnux-pro", "extra"]));
    assert_eq!(index.fingerprint(), fingerprint("test"));
    let (target, why) = index
        .install_target(&name("vlc"), fingerprint("test"))
        .unwrap();
    assert!(target.is_pinned());
    assert!(why.is_none());

    // The files moved on (a rebuild is still to come): nothing is qualified.
    let (target, why) = index
        .install_target(&name("vlc"), fingerprint("later"))
        .unwrap();
    assert_eq!(target, InstallTarget::ByName(name("vlc")));
    assert_eq!(why, Some(UnpinnedReason::StaleIndex));
    // Whether a package is known does not depend on it.
    assert!(matches!(
        index.install_target(&name("ghost"), fingerprint("later")),
        Err(BackendError::NotFound(_))
    ));
}

#[test]
fn a_database_pacman_conf_does_not_list_is_ignored() {
    let core = [TestPkg::sync("zlib", "1:1.3-1", "Compression library")];
    let community = [TestPkg::sync("oldtool", "1-1", "Gone since the merge")];
    let installed = [
        TestPkg::local("zlib", "1:1.3-1", "Compression library", Some("1")),
        TestPkg::local("oldtool", "1-1", "Gone since the merge", None),
    ];
    let sandbox = pacman_sandbox(
        "idx-unlisted",
        &[("core", &core), ("community", &community)],
        &installed,
    );
    // A corrupt leftover too: never opened.
    std::fs::write(
        sandbox.root.pacman_sync_dir().join("broken.db"),
        b"not a db",
    )
    .unwrap();
    let index = build(&sandbox, order(&["core"]));
    assert!(index.status().unread.is_empty());
    assert_eq!(names(&index.search(&query("zlib"))), ["zlib"]);
    // Only the installed entry of `oldtool` is there, and nothing lists it.
    let found = index.search(&query("oldtool"));
    assert_eq!(names(&found), ["oldtool"]);
    assert_eq!(found[0].origin, Origin::Local);
    let (_, installed) = installed_by_name(&index);
    assert_eq!(installed["oldtool"].origin, Origin::Local);
    assert_eq!(installed["zlib"].origin, Origin::Repo(repo("core")));
    // Nothing can be installed from a repository that is not listed.
    assert!(matches!(
        target_of(&index, "oldtool"),
        Err(BackendError::NotFound(_))
    ));
}

// -------------------------------------------------------- reason and origin

#[test]
fn installed_packages_carry_reason_and_origin() {
    let scratch = Scratch::new("idx-catalog");
    let root = catalog_root();
    let runtime = runtime_fixture(&scratch);
    let index = build_at(&root, &runtime, order(&["core", "extra", "multilib"]));
    let (list, by_name) = installed_by_name(&index);
    assert_eq!(
        list.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        ["cantarell-fonts", "firefox", "zlib"]
    );
    let firefox = &by_name["firefox"];
    assert_eq!(firefox.reason, InstallReason::Explicit);
    assert_eq!(firefox.origin, Origin::Repo(repo("extra")));
    assert_eq!(firefox.source, SourceId::Pacman);
    assert_eq!(firefox.version, "156.0.1-1");
    let zlib = &by_name["zlib"];
    assert_eq!(zlib.reason, InstallReason::Dependency);
    assert_eq!(zlib.origin, Origin::Repo(repo("core")));
    let cantarell = &by_name["cantarell-fonts"];
    assert_eq!(cantarell.reason, InstallReason::Dependency);
    assert_eq!(cantarell.origin, Origin::Repo(repo("extra")));

    // The edition repositories, listed before `core`.
    let core_repo = [TestPkg::sync("hyprnux-settings", "0.1.0-1", "Settings")];
    let pro = [TestPkg::sync("hyprnux-pro-tools", "1.0-1", "Pro tools")];
    let enterprise = [TestPkg::sync("hyprnux-fleet", "2.0-1", "Fleet tools")];
    let extra = [TestPkg::sync("firefox", "156.0.1-1", "Web browser")];
    let installed = [
        TestPkg::local("hyprnux-settings", "0.1.0-1", "Settings", None),
        TestPkg::local("hyprnux-pro-tools", "1.0-1", "Pro tools", Some("1")),
        TestPkg::local("hyprnux-fleet", "2.0-1", "Fleet tools", Some("0")),
        TestPkg::local("firefox", "156.0.1-1", "Web browser", Some("7")),
    ];
    let sandbox = pacman_sandbox(
        "idx-editions",
        &[
            ("hyprnux-core", &core_repo),
            ("hyprnux-pro", &pro),
            ("hyprnux-enterprise", &enterprise),
            ("extra", &extra),
        ],
        &installed,
    );
    let index = build(
        &sandbox,
        order(&[
            "hyprnux-core",
            "hyprnux-pro",
            "hyprnux-enterprise",
            "core",
            "extra",
        ]),
    );
    let (_, by_name) = installed_by_name(&index);
    let origin = |package: &str| by_name[package].origin.clone();
    assert_eq!(
        origin("hyprnux-settings"),
        Origin::Repo(repo("hyprnux-core"))
    );
    assert_eq!(
        origin("hyprnux-pro-tools"),
        Origin::Repo(repo("hyprnux-pro"))
    );
    assert_eq!(
        origin("hyprnux-fleet"),
        Origin::Repo(repo("hyprnux-enterprise"))
    );
    assert_eq!(by_name["hyprnux-settings"].reason, InstallReason::Explicit);
    assert_eq!(
        by_name["hyprnux-pro-tools"].reason,
        InstallReason::Dependency
    );
    assert_eq!(by_name["hyprnux-fleet"].reason, InstallReason::Explicit);
    // `core` has no database in this system and comes before `extra`: an
    // unread repository, so the origin of a package of `extra` is not
    // claimed.
    assert_eq!(origin("firefox"), Origin::Unknown);
    // An odd `%REASON%` is an explicit install and is counted.
    assert_eq!(by_name["firefox"].reason, InstallReason::Explicit);
    assert!(index.status().skipped.items >= 1);
}

// ------------------------------------------------------------------ foreign

/// What no repository offers, by name.
fn foreign_names(index: &PacmanIndex) -> Option<Vec<String>> {
    index
        .foreign()
        .map(|list| list.iter().map(|p| p.name.to_string()).collect())
}

#[test]
fn foreign_lists_what_no_repository_offers_and_skips_ignored() {
    let extra = [TestPkg::sync("zqxtool", "1.0-1", "Tool")];
    let local = [
        TestPkg::local("zqxtool", "1.0-1", "Tool", Some("0")),
        TestPkg::local("zqxpaint", "1.0-1", "Paint", Some("0")),
        TestPkg::local("zqxheld", "1.0-1", "Held", Some("0")),
    ];
    let sandbox = pacman_sandbox("idx-foreign", &[("extra", &extra)], &local);
    let index = build(&sandbox, order(&["extra"]));
    assert_eq!(foreign_names(&index).unwrap(), ["zqxheld", "zqxpaint"]);
    let mut dump = conf_dump(&[("extra", &["All"])]);
    dump = dump.replace("[options]\n", "[options]\nIgnorePkg = zqxheld\n");
    let held = build(&sandbox, read_repo_order(&conf_dump_exec(dump)));
    assert_eq!(foreign_names(&held).unwrap(), ["zqxpaint"]);
}

#[test]
fn foreign_facts_add_the_base_and_the_install_date_to_the_foreign_list() {
    let extra = [TestPkg::sync("zqxtool", "1.0-1", "Tool")];
    let installed = |name: &str, tail: &str| {
        TestPkg::local(name, "1.0-1", "App", Some("0")).with_desc(&format!(
            "%NAME%\n{name}\n\n%VERSION%\n1.0-1\n\n%SIZE%\n42\n\n{tail}"
        ))
    };
    let local = [
        // In a repository: not foreign, whatever else it says.
        installed(
            "zqxtool",
            "%BASE%\nzqxtool\n\n%INSTALLDATE%\n1790000000\n\n",
        ),
        installed(
            "zqxpaint",
            "%BASE%\nzqxpaint-src\n\n%INSTALLDATE%\n1790000100\n\n",
        ),
        installed("zqxbare", ""),
    ];
    let sandbox = pacman_sandbox("idx-foreign-facts", &[("extra", &extra)], &local);
    let index = build(&sandbox, order(&["extra"]));
    let facts = index.foreign_facts().unwrap();
    let names: Vec<&str> = facts.iter().map(|f| f.package.name.as_str()).collect();
    // The very list `foreign` gives.
    assert_eq!(foreign_names(&index).unwrap(), names);
    assert_eq!(names, ["zqxbare", "zqxpaint"]);
    assert_eq!(facts[0].base, None);
    assert_eq!(facts[0].install_date, None);
    assert_eq!(facts[1].base, Some("zqxpaint-src".parse().unwrap()));
    assert_eq!(facts[1].install_date, Some(1_790_000_100));
    // Unread repositories: the same `None` as `foreign`.
    let unread = build(&sandbox, order(&["core", "extra"]));
    assert!(unread.foreign_facts().is_none());
}

#[test]
fn foreign_is_none_unless_every_repository_was_read() {
    let local = [TestPkg::local("zqxpaint", "1.0-1", "Paint", Some("0"))];
    let sandbox = pacman_sandbox("idx-foreign-unread", &[("extra", &[])], &local);
    // A repository the order lists has no database here: its packages would
    // look foreign.
    let unread = build(&sandbox, order(&["core", "extra"]));
    assert_eq!(foreign_names(&unread), None);
    // A repository skipped by its usage is not read either.
    let skipped = build(
        &sandbox,
        order_with(&[("hidden", &["Search"]), ("extra", &["All"])]),
    );
    assert_eq!(foreign_names(&skipped), None);
    // No order at all.
    let no_order = build(&sandbox, Err(RepoOrderError::Refused));
    assert_eq!(foreign_names(&no_order), None);
    let read = build(&sandbox, order(&["extra"]));
    assert_eq!(foreign_names(&read).unwrap(), ["zqxpaint"]);
}

// ------------------------------------------------------------------ updates

/// The names `available_updates` lists, and those whose row says a full
/// upgrade takes them: one rule for the Updates screen and the cards.
fn update_names(index: &PacmanIndex) -> (Vec<String>, Vec<String>) {
    let listed = index
        .available_updates()
        .iter()
        .map(|update| update.name.to_string())
        .collect();
    let mut rows: Vec<String> = index
        .rows()
        .filter(|row| {
            row.installed
                .as_ref()
                .is_some_and(|installed| installed.update)
        })
        .map(|row| row.name.to_string())
        .collect();
    rows.sort();
    (listed, rows)
}

#[test]
fn a_row_is_an_update_exactly_when_the_list_has_it() {
    let pkg = |name: &str, version: &str| TestPkg::sync(name, version, "Tool");
    let installed = |name: &str, version: &str| TestPkg::local(name, version, "Tool", Some("0"));
    let extra = [
        pkg("current", "2-1"),
        pkg("behind", "2-1"),
        // A downgrade on offer (a held-back repository).
        pkg("downgrade", "1-1"),
        // The installed epoch wins over a larger version...
        pkg("epoch-held", "2.0-1"),
        // ...and an epoch on offer is newer.
        pkg("epoch-new", "1:1.0-1"),
        // `1.5` equals `1.5-1` to pacman.
        pkg("same", "1.5"),
        pkg("held", "2-1"),
        pkg("offered", "1-1"),
    ];
    let local = [
        installed("current", "2-1"),
        installed("behind", "1-1"),
        installed("downgrade", "2-1"),
        installed("epoch-held", "1:1.0-1"),
        installed("epoch-new", "2.0-1"),
        installed("same", "1.5-1"),
        installed("held", "1-1"),
        installed("gone", "1-1"),
    ];
    let sandbox = pacman_sandbox("idx-updates", &[("extra", &extra)], &local);
    let dump =
        conf_dump(&[("extra", &["All"])]).replace("[options]\n", "[options]\nIgnorePkg = held\n");
    let index = build(&sandbox, read_repo_order(&conf_dump_exec(dump)));
    assert!(index.updates_complete());
    let (listed, rows) = update_names(&index);
    assert_eq!(listed, ["behind", "epoch-new"]);
    assert_eq!(rows, listed);
}

/// `[core-testing]` between `core` and `extra`, with no database: what it
/// would offer, and so whether `extra` is first for anything, is unknown.
/// Nothing is an update then, not even what `core` certainly offers, and
/// the list says it is not all there is; read, the same package is an
/// update on both sides.
#[test]
fn with_a_repository_unread_before_extra_no_row_is_an_update_and_the_list_is_incomplete() {
    let core = [TestPkg::sync("zqxcore", "2-1", "Core tool")];
    let extra = [TestPkg::sync("zqxapp", "2-1", "App")];
    let local = [
        TestPkg::local("zqxcore", "1-1", "Core tool", Some("0")),
        TestPkg::local("zqxapp", "1-1", "App", Some("0")),
    ];
    let sandbox = pacman_sandbox(
        "idx-updates-unread",
        &[("core", &core), ("extra", &extra)],
        &local,
    );
    let order_of = || order(&["core", "core-testing", "extra"]);
    let unread = build(&sandbox, order_of());
    assert!(!unread.updates_complete());
    let (listed, rows) = update_names(&unread);
    assert_eq!(listed, ["zqxcore"], "only what core certainly offers");
    assert!(rows.is_empty(), "no card says Update: {rows:?}");

    sandbox.replace_db("core-testing", &[]);
    let read = build(&sandbox, order_of());
    assert!(read.updates_complete());
    let (listed, rows) = update_names(&read);
    assert_eq!(listed, ["zqxapp", "zqxcore"]);
    assert_eq!(rows, listed);

    // No order at all: nothing is listed, and that is not all there is.
    let no_order = build(&sandbox, Err(RepoOrderError::Refused));
    assert!(!no_order.updates_complete());
    assert_eq!(update_names(&no_order), (Vec::new(), Vec::new()));
}

// ------------------------------------------------------------------- search

fn search_index(label: &str, packages: &[TestPkg]) -> PacmanIndex {
    let sandbox = pacman_sandbox(label, &[("extra", packages)], &[]);
    build(&sandbox, order(&["extra"]))
}

#[test]
fn search_ranks_name_before_summary() {
    let packages = [
        TestPkg::sync("video", "1-1", "The video itself"),
        TestPkg::sync("videolan-tools", "1-1", "Tools"),
        TestPkg::sync("gst-video", "1-1", "Plugin"),
        TestPkg::sync("alpha-video", "1-1", "Plugin"),
        TestPkg::sync("xvideo", "1-1", "Plugin"),
        TestPkg::sync("mpv", "1-1", "A video player"),
        TestPkg::sync("another", "1-1", "Supervideo thing"),
        TestPkg::sync("unrelated", "1-1", "Nothing here"),
    ];
    let index = search_index("idx-rank", &packages);
    let found = index.search(&query("video"));
    // Equal, prefix, word of the name (by name), inside the name, word of
    // the summary, inside the summary.
    assert_eq!(
        names(&found),
        [
            "video",
            "videolan-tools",
            "alpha-video",
            "gst-video",
            "xvideo",
            "mpv",
            "another"
        ]
    );
    // Terms are ANDed: both must be somewhere.
    assert_eq!(names(&index.search(&query("video player"))), ["mpv"]);
    assert!(index.search(&query("video nothing")).is_empty());
    assert!(index.search(&query("zzzz")).is_empty());
}

#[test]
fn search_ignores_case_and_accents() {
    let packages = [
        TestPkg::sync("vlc", "3.0-1", "Lecteur Vidéo"),
        TestPkg::sync("tools", "1-1", "Die Straße und Œuvres"),
    ];
    let index = search_index("idx-fold", &packages);
    for typed in ["VLC", "vidéo", "Vidéo", "video", "VIDEO", "lecteur vidÉo"] {
        assert_eq!(names(&index.search(&query(typed))), ["vlc"], "{typed}");
    }
    assert_eq!(names(&index.search(&query("strasse"))), ["tools"]);
    assert_eq!(names(&index.search(&query("OEUVRES"))), ["tools"]);
}

#[test]
fn search_results_are_capped() {
    let packages: Vec<TestPkg> = (0..600)
        .map(|n| TestPkg::sync(&format!("pkg{n:04}"), "1-1", "A package"))
        .collect();
    let index = search_index("idx-cap", &packages);
    let found = index.search(&query("pkg"));
    assert_eq!(found.len(), MAX_SEARCH_RESULTS);
    // The best 500, in order: the cut is not an arbitrary one.
    assert_eq!(found[0].name.as_str(), "pkg0000");
    assert_eq!(found[MAX_SEARCH_RESULTS - 1].name.as_str(), "pkg0499");
    assert!(found.windows(2).all(|pair| pair[0].name < pair[1].name));
}

#[test]
fn info_gives_the_first_repo_entry_its_sizes_or_none() {
    let extra = [TestPkg::sync("vlc", "3.0-1", "Video player")];
    let installed = [
        TestPkg::local("vlc", "2.9-1", "Video player", None),
        TestPkg::local("oldtool", "1-1", "Gone", None),
        TestPkg::local("bare", "1-1", "Gone", None).with_desc("%NAME%\nbare\n\n%VERSION%\n1-1\n\n"),
    ];
    let sandbox = pacman_sandbox("idx-info", &[("extra", &extra)], &installed);
    let index = build(&sandbox, order(&["extra"]));

    // Offered: the sync entry's sizes (1003 and ten times that), its
    // version, not the installed one.
    let vlc = index.info(&name("vlc")).unwrap();
    assert_eq!(vlc.entry.version, "3.0-1");
    assert_eq!(vlc.entry.summary, "Video player");
    assert_eq!(vlc.download_bytes, Some(1003));
    assert_eq!(vlc.installed_bytes, Some(10_030));
    assert!(vlc.description.is_none());
    // Installed only: its own `%SIZE%`, nothing to download.
    let old = index.info(&name("oldtool")).unwrap();
    assert_eq!(old.entry.version, "1-1");
    assert_eq!(old.download_bytes, None);
    assert_eq!(old.installed_bytes, Some(10_070));
    // No facts in its `desc`: listed, with none.
    let bare = index.info(&name("bare")).unwrap();
    assert_eq!(bare.entry.summary, "");
    assert_eq!(bare.installed_bytes, None);
    // Unknown.
    assert!(index.info(&name("ghost")).is_none());
}

// ------------------------------------------------------------- stale, bounds

#[test]
fn a_stale_index_unpins_every_target() {
    let sandbox = vlc_in_two_repos();
    let index = build(&sandbox, order(&["hyprnux-pro", "extra"]));
    assert!(!index.is_stale());
    assert!(target_of(&index, "vlc").unwrap().0.is_pinned());

    let stale = index.marked_stale(Arc::new(IndexError::Bound(Bound::Packages)));
    assert!(stale.is_stale());
    let (target, why) = target_of(&stale, "vlc").unwrap();
    assert_eq!(target, InstallTarget::ByName(name("vlc")));
    assert_eq!(why, Some(UnpinnedReason::StaleIndex));
    // Browsing keeps working, and the first index is untouched.
    assert_eq!(names(&stale.search(&query("vlc"))), ["vlc"]);
    assert!(stale.status().stale.is_some());
    assert!(target_of(&index, "vlc").unwrap().0.is_pinned());
}

#[test]
fn index_totals_are_bounded_across_repositories() {
    let list = |prefix: &str, items: &[&str]| -> Vec<TestPkg> {
        (0..3)
            .map(|n| {
                let package = format!("{prefix}{n}");
                let desc = db::desc(&package, "1-1", items, &[], &[]);
                TestPkg::sync(&package, "1-1", "x").with_desc(&desc)
            })
            .collect()
    };
    let a = list("a", &["x", "y"]);
    let b = list("b", &["x", "y"]);
    let sandbox = pacman_sandbox("idx-bounds", &[("one", &a), ("two", &b)], &[]);
    let parts = || parts_at(&sandbox.root, &sandbox.runtime(), order(&["one", "two"]));

    // Each database holds 3 packages and 6 items: under a bound of 5 and 7
    // alone, over it together.
    assert!(matches!(
        PacmanIndex::build_bounded(parts(), 5, 100),
        Err(IndexError::Bound(Bound::Packages))
    ));
    assert!(matches!(
        PacmanIndex::build_bounded(parts(), 100, 11),
        Err(IndexError::Bound(Bound::ListItems))
    ));
    assert_eq!(PacmanIndex::build_bounded(parts(), 6, 12).unwrap().len(), 6);
    // The reader holds to what the first database left: a second one over
    // it is a database that is not read, not a build that fails open.
    let copy = RuntimeDbCopy::prepare(&sandbox.runtime(), &sandbox.root).unwrap();
    let mut cache = RepoIndexCache::new();
    let budget = Budget {
        packages: 4,
        items: 100,
    };
    assert!(cache.read(&copy, &repo("one"), budget).is_ok());
    let second = cache.read(
        &copy,
        &repo("two"),
        Budget {
            packages: 1,
            items: 100,
        },
    );
    assert!(matches!(
        second.unwrap_err().kind,
        DbReadKind::Bound(Bound::Packages)
    ));
}

#[test]
fn a_repo_cache_serves_an_unchanged_file_and_rereads_a_replaced_one() {
    let first = [TestPkg::sync("vlc", "3.0-1", "Video player")];
    let sandbox = pacman_sandbox("idx-cache", &[("extra", &first)], &[]);
    let copy = RuntimeDbCopy::prepare(&sandbox.runtime(), &sandbox.root).unwrap();
    let mut cache = RepoIndexCache::new();
    let budget = Budget {
        packages: MAX_PACKAGES,
        items: MAX_LIST_ITEMS,
    };
    let one = cache.read(&copy, &repo("extra"), budget).unwrap();
    let again = cache.read(&copy, &repo("extra"), budget).unwrap();
    assert!(Arc::ptr_eq(&one, &again));
    assert_eq!(cache.len(), 1);

    sandbox.replace_db("extra", &[TestPkg::sync("vlc", "3.0-2", "Video player")]);
    let copy = RuntimeDbCopy::prepare(&sandbox.runtime(), &sandbox.root).unwrap();
    let after = cache.read(&copy, &repo("extra"), budget).unwrap();
    assert!(!Arc::ptr_eq(&one, &after));
    assert_eq!(after.packages()[0].record.version.as_str(), "3.0-2");

    // A repository that is not wanted any more is forgotten.
    cache.retain(&[]);
    assert_eq!(cache.len(), 0);
}

// ------------------------------------------------------------ advanced texts

#[test]
fn every_unpinned_reason_has_an_advanced_text_in_both_languages() {
    let list_errors = [
        RepoDumpError::NotUtf8,
        RepoDumpError::NoFinalNewline,
        RepoDumpError::NoOptions,
        RepoDumpError::EmptyLine(2),
        RepoDumpError::Control(3),
        RepoDumpError::BadLine(3),
        RepoDumpError::BadName(4, crate::ident::IdentError::Reserved("local")),
        RepoDumpError::Duplicate(5, repo("core")),
        RepoDumpError::BadUsage(6, repo("hyprnux-pro")),
        RepoDumpError::TooMany,
    ];
    let mut order_errors = vec![
        RepoOrderError::ProgramMissing,
        RepoOrderError::Refused,
        RepoOrderError::TimedOut,
        RepoOrderError::TooLarge,
        RepoOrderError::Spawn(io::ErrorKind::PermissionDenied),
        RepoOrderError::Io(io::ErrorKind::BrokenPipe),
        RepoOrderError::Failed {
            status: ExitKind::Code(1),
            stderr: Some(ShownText::new("error: no such file")),
        },
        RepoOrderError::Failed {
            status: ExitKind::Signal(9),
            stderr: None,
        },
    ];
    order_errors.extend(list_errors.iter().cloned().map(RepoOrderError::Unexpected));
    let mut reasons: Vec<UnpinnedReason> = order_errors
        .iter()
        .cloned()
        .map(UnpinnedReason::Order)
        .collect();
    reasons.push(UnpinnedReason::UnreadBefore(repo("hyprnux-pro")));
    reasons.push(UnpinnedReason::StaleIndex);
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        let readable =
            |text: &str| !text.is_empty() && !text.contains("{{") && !text.starts_with("store.");
        for error in &order_errors {
            let text = error.text(&i18n);
            assert!(readable(&text), "{tag}: {error:?}: {text}");
        }
        for error in &list_errors {
            let text = error.text(&i18n);
            assert!(readable(&text), "{tag}: {error:?}: {text}");
        }
        for reason in &reasons {
            let text = reason.text(&i18n);
            assert!(readable(&text), "{tag}: {reason:?}: {text}");
        }
        // The repository named in the sentence is the one that was unread.
        let unread = UnpinnedReason::UnreadBefore(repo("hyprnux-pro")).text(&i18n);
        assert!(unread.contains("hyprnux-pro"), "{tag}: {unread}");
    }
}

// ------------------------------------------------------------------ the rows

#[test]
fn rows_give_each_name_once_with_its_offer_and_its_installed_side() {
    let scratch = Scratch::new("idx-rows");
    let index = build_at(
        &catalog_root(),
        &runtime_fixture(&scratch),
        order(&["core", "extra", "multilib"]),
    );
    let rows: HashMap<String, PackageRow> = index
        .rows()
        .map(|row| (row.name.to_string(), row))
        .collect();
    assert_eq!(rows.len(), index.len());
    assert_eq!(rows.len(), 9);

    let firefox = &rows["firefox"];
    let offered = firefox.offered.as_ref().unwrap();
    assert_eq!(offered.repo, repo("extra"));
    assert_eq!(offered.version.as_ref().unwrap().as_str(), "156.0.1-1");
    assert!(offered.download_bytes.is_some() && offered.installed_bytes.is_some());
    let installed = firefox.installed.as_ref().unwrap();
    assert_eq!(installed.version.as_str(), "156.0.1-1");
    assert_eq!(installed.reason, InstallReason::Explicit);
    assert_eq!(installed.install_date, Some(1_790_000_000));
    assert_eq!(
        installed.summary.as_ref().unwrap().as_str(),
        "Fast, Private & Safe Web Browser"
    );

    let zlib = &rows["zlib"];
    assert_eq!(zlib.offered.as_ref().unwrap().repo, repo("core"));
    assert_eq!(
        zlib.installed.as_ref().unwrap().reason,
        InstallReason::Dependency
    );
    assert!(rows["vlc"].installed.is_none());
    assert_eq!(
        rows["steam"].offered.as_ref().unwrap().repo,
        repo("multilib")
    );

    // A package installed that no database lists: installed side only.
    let sandbox = pacman_sandbox(
        "idx-rows-local",
        &[("core", &[])],
        &[TestPkg::local("mine", "9-1", "Built by hand", None)],
    );
    let local: Vec<PackageRow> = build(&sandbox, order(&["core"])).rows().collect();
    assert_eq!(local.len(), 1);
    assert!(local[0].offered.is_none());
    assert_eq!(local[0].installed.as_ref().unwrap().version.as_str(), "9-1");
}
