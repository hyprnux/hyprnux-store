//! Tests of the early conflict check.
//!
//! The headline cases run on **real entries** (`tests/fixtures/pacman/
//! syncdb/root/`: jack2, pipewire-jack, pulseaudio, pipewire-pulse and
//! man-db, copied from a machine with pacman 7.1). The rest are built in
//! memory, through the same path production takes: sync databases as gzip'd
//! tars in a system folder, the user's [`RuntimeDbCopy`] seeded from it, the
//! local database as folders.
//!
//! # What must refuse (sure conflicts)
//!
//! - by `%PROVIDES%`: `pipewire-jack` (conflicts `jack`) against installed
//!   `jack2` (provides `jack`);
//! - by name: `pipewire-pulse` against installed `pulseaudio`, and
//!   `pulseaudio` against installed `pipewire-pulse`;
//! - the other direction: an installed package whose own `%CONFLICTS%` names
//!   the incoming name or one of its provisions;
//! - a package of the plan's closure, not only the requested target;
//! - the bracketed reason is left out when it is the name of either
//!   package, as pacman words it (`... are in conflict.`).
//!
//! # What must not refuse (a false positive costs a working install)
//!
//! - the installed package is in the plan (upgraded), or is the same
//!   package;
//! - an incoming package `%REPLACES%` the installed one, by name, with or
//!   without a version constraint, and whichever incoming package says it
//!   (the check reads that wider than pacman does, see the accepted false
//!   negatives);
//! - two incoming packages that conflict with each other: the check gives up
//!   (pacman may drop one of them before it looks at what is installed);
//! - a conflict entry with a version constraint, in either direction;
//! - a conflict with a package that is not installed;
//! - a target that is already installed and that the plan leaves alone;
//! - anything the check cannot be sure of is an [`EarlyError`]: a database
//!   that is zstd, truncated, damaged or over a bound; a hostile path; a
//!   package missing from the copy or listed at another version; no local
//!   database.
//!
//! # Accepted false negatives (the commit-time guard catches them)
//!
//! Version-constrained conflicts; conflicts between two incoming packages;
//! conflicts that appear only through a choice pacman makes later; file
//! conflicts. And the replacements the check counts and pacman does not
//! (its replacers match the name only, with the version checked, and honour
//! `IgnorePkg` and the repository's `Upgrade` usage): one that names a
//! *provision* of the installed package, one whose version constraint the
//! installed version fails, one blocked by `IgnorePkg`, one from a
//! repository that is not used for upgrades. In each, the install goes on to
//! the commit, whose guard aborts at preparation with nothing installed.

use std::fs;

use tar::EntryType;

use super::*;
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::backend::pacman::questions::Stage;
use crate::backend::pacman::syncdb::{DbReadKind, SyncIndexCache};
use crate::i18n::I18n;
use crate::test_support::db::{desc as desc_text, gzip, Tar};
use crate::test_support::{runtime_fixture, syncdb_root, Scratch};

/// One package of a test world.
#[derive(Clone)]
struct P {
    name: &'static str,
    version: &'static str,
    provides: Vec<&'static str>,
    conflicts: Vec<&'static str>,
    replaces: Vec<&'static str>,
}

fn p(name: &'static str, version: &'static str) -> P {
    P {
        name,
        version,
        provides: vec![],
        conflicts: vec![],
        replaces: vec![],
    }
}

impl P {
    fn provides(mut self, items: &[&'static str]) -> Self {
        self.provides = items.to_vec();
        self
    }

    fn conflicts(mut self, items: &[&'static str]) -> Self {
        self.conflicts = items.to_vec();
        self
    }

    fn replaces(mut self, items: &[&'static str]) -> Self {
        self.replaces = items.to_vec();
        self
    }

    fn desc(&self) -> String {
        desc_text(
            self.name,
            self.version,
            &self.provides,
            &self.conflicts,
            &self.replaces,
        )
    }
}

/// A gzip'd tar database of `packages`.
fn db_of(packages: &[P]) -> Vec<u8> {
    let mut tar = Tar::new();
    for package in packages {
        tar = tar.package(package.name, package.version, &package.desc());
    }
    gzip(&tar.finish())
}

/// A system, its prepared copy, and the plan helpers.
struct World {
    _scratch: Scratch,
    root: SystemRoot,
    copy: RuntimeDbCopy,
}

/// Writes `repos` as the system's sync databases and `installed` as its
/// local database, and prepares the user's copy from them.
fn world_from_bytes(label: &str, repos: &[(&str, Vec<u8>)], installed: &[P]) -> World {
    let scratch = Scratch::new(label);
    let base = scratch.path().join("system");
    let sync = base.join("var/lib/pacman/sync");
    let local = base.join("var/lib/pacman/local");
    fs::create_dir_all(&sync).unwrap();
    fs::create_dir_all(&local).unwrap();
    for (repo, bytes) in repos {
        fs::write(sync.join(format!("{repo}.db")), bytes).unwrap();
    }
    for package in installed {
        let folder = local.join(format!("{}-{}", package.name, package.version));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("desc"), package.desc()).unwrap();
    }
    let root = SystemRoot::sandbox(base).unwrap();
    let runtime = runtime_fixture(&scratch);
    let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
    World {
        _scratch: scratch,
        root,
        copy,
    }
}

/// A world with one repository, `extra`.
fn world(label: &str, available: &[P], installed: &[P]) -> World {
    world_from_bytes(label, &[("extra", db_of(available))], installed)
}

fn pkg(text: &str) -> RepoPkg {
    text.parse().unwrap()
}

/// A target the index pinned, for the checks that are not about pinning.
fn pinned_target(text: &str) -> InstallTarget {
    InstallTarget::pinned_for_test(pkg(text))
}

fn plan(lines: &[&str]) -> EstimatedPlan {
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    EstimatedPlan::parse(&text).unwrap()
}

impl World {
    fn check(&self, targets: &[&str], plan_lines: &[&str]) -> Result<Option<Refusal>, EarlyError> {
        let targets: Vec<InstallTarget> = targets.iter().map(|t| pinned_target(t)).collect();
        early_conflict(&self.copy, &self.root, &targets, &plan(plan_lines))
    }

    /// Install `extra/<name>` alone: target and plan.
    fn install(&self, name: &str, version: &str) -> Result<Option<Refusal>, EarlyError> {
        let target = format!("extra/{name}");
        self.check(&[&target], &[&format!("{target} {version} 0")])
    }
}

/// `(a, b, reason)` of a conflict; the reason is `None` when pacman leaves
/// the bracket out (it is the name of either package).
fn conflict(result: Result<Option<Refusal>, EarlyError>) -> (String, String, Option<String>) {
    match result.unwrap() {
        Some(Refusal::Conflict { a, b, reason }) => (
            format!("{}-{}", a.name, a.version),
            format!("{}-{}", b.name, b.version),
            reason.map(|reason| reason.to_string()),
        ),
        other => panic!("expected a conflict, got {other:?}"),
    }
}

fn none(result: Result<Option<Refusal>, EarlyError>) {
    match result {
        Ok(None) => {}
        other => panic!("expected no refusal, got {other:?}"),
    }
}

// ------------------------------------------------------------ real entries

/// The fixture system: installed `jack2` and `pipewire-pulse`; the copy
/// lists jack2, pipewire-jack, pulseaudio, pipewire-pulse (extra), man-db
/// (core).
fn real_world(label: &str) -> World {
    let scratch = Scratch::new(label);
    let root = syncdb_root();
    let runtime = runtime_fixture(&scratch);
    let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
    World {
        _scratch: scratch,
        root,
        copy,
    }
}

#[test]
fn pipewire_jack_conflicts_with_installed_jack2_by_provides() {
    let world = real_world("early-real-jack");
    let result = world.install("pipewire-jack", "1:1.6.9-1");
    // pipewire-jack conflicts `jack`, which installed jack2 provides.
    assert_eq!(
        conflict(result),
        (
            "pipewire-jack-1:1.6.9-1".into(),
            "jack2-1.9.22-2".into(),
            Some("jack".into())
        )
    );
}

#[test]
fn pulseaudio_conflicts_with_installed_pipewire_pulse_by_name() {
    let world = real_world("early-real-pulse");
    let result = world.install("pulseaudio", "17.0+r98+gb096704c0-1");
    assert_eq!(
        conflict(result),
        (
            "pulseaudio-17.0+r98+gb096704c0-1".into(),
            "pipewire-pulse-1:1.6.9-1".into(),
            None
        )
    );
}

/// The reverse of the machine above: `pulseaudio` installed, `pipewire-pulse`
/// the target. The installed entry is the real desc of the fixture database.
#[test]
fn pipewire_pulse_conflicts_with_installed_pulseaudio_by_name() {
    let scratch = Scratch::new("early-real-reverse");
    let base = scratch.path().join("system");
    let sync = base.join("var/lib/pacman/sync");
    let local = base.join("var/lib/pacman/local/pulseaudio-17.0+r98+gb096704c0-1");
    fs::create_dir_all(&sync).unwrap();
    fs::create_dir_all(&local).unwrap();
    let real = syncdb_root().pacman_sync_dir().join("extra.db");
    fs::copy(&real, sync.join("extra.db")).unwrap();
    fs::copy(
        syncdb_root().pacman_sync_dir().join("core.db"),
        sync.join("core.db"),
    )
    .unwrap();
    // The real sync desc of pulseaudio, read back out of the fixture.
    let mut archive =
        tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(real).unwrap()));
    let mut desc = String::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        if entry
            .path()
            .unwrap()
            .starts_with("pulseaudio-17.0+r98+gb096704c0-1")
            && entry.header().entry_type().is_file()
        {
            std::io::Read::read_to_string(&mut entry, &mut desc).unwrap();
        }
    }
    assert!(desc.contains("%CONFLICTS%\npipewire-pulse"));
    fs::write(local.join("desc"), desc).unwrap();
    let root = SystemRoot::sandbox(base).unwrap();
    let runtime = runtime_fixture(&scratch);
    let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
    let world = World {
        _scratch: scratch,
        root,
        copy,
    };
    let result = world.install("pipewire-pulse", "1:1.6.9-1");
    assert_eq!(
        conflict(result),
        (
            "pipewire-pulse-1:1.6.9-1".into(),
            "pulseaudio-17.0+r98+gb096704c0-1".into(),
            None
        )
    );
}

#[test]
fn a_package_that_conflicts_with_nothing_installed_is_not_refused() {
    let world = real_world("early-real-clean");
    none(world.check(&["core/man-db"], &["core/man-db 2.13.1-2 0"]));
    // And the same plan with a target that is already installed and left
    // alone by `--needed`: not looked at.
    none(world.check(&["extra/jack2", "core/man-db"], &["core/man-db 2.13.1-2 0"]));
}

/// The refusal is shown at the preview, in both languages, without the late
/// sentences.
#[test]
fn the_refusal_reads_like_pacmans_and_carries_no_late_sentence() {
    let world = real_world("early-real-text");
    let refusal = world
        .install("pipewire-jack", "1:1.6.9-1")
        .unwrap()
        .unwrap();
    let en = I18n::builtin_for("en");
    let text = refusal.text(&en, Stage::Preview);
    assert_eq!(
        text.detail,
        "pipewire-jack-1:1.6.9-1 and jack2-1.9.22-2 are in conflict (jack). pacman would have to remove jack2-1.9.22-2, and the Store never does that for you."
    );
    assert_eq!(text.reassurance, None);
    assert_eq!(text.advice, None);
    assert!(!text.basic.is_empty());
    let fr = refusal.text(&I18n::builtin_for("fr"), Stage::Preview);
    assert!(fr.detail.contains("pipewire-jack-1:1.6.9-1") && fr.reassurance.is_none());
    // The commit-time version of the same conflict does carry them.
    let late = refusal.text(&en, Stage::Commit);
    assert!(late.reassurance.is_some() && late.advice.is_some());
}

// ------------------------------------------------------------ sure conflicts

#[test]
fn an_installed_package_that_names_the_target_in_its_own_conflicts_refuses() {
    // `new` has no conflicts of its own; the installed `old` names it.
    let world = world(
        "early-reverse-name",
        &[p("new", "1-1")],
        &[p("old", "1-1").conflicts(&["new"])],
    );
    assert_eq!(
        conflict(world.install("new", "1-1")),
        ("new-1-1".into(), "old-1-1".into(), None)
    );
}

#[test]
fn an_installed_package_that_names_a_provision_of_the_target_refuses() {
    let world = world(
        "early-reverse-provides",
        &[p("new", "1-1").provides(&["virt", "libnew.so=1-64"])],
        &[p("old", "1-1").conflicts(&["virt"])],
    );
    assert_eq!(
        conflict(world.install("new", "1-1")),
        ("new-1-1".into(), "old-1-1".into(), Some("virt".into()))
    );
}

#[test]
fn a_package_of_the_closure_counts_like_a_target() {
    let world = world(
        "early-closure",
        &[
            p("app", "1-1"),
            p("lib", "2-1").conflicts(&["old"]),
            p("other", "1-1"),
        ],
        &[p("old", "1-1")],
    );
    let result = world.check(
        &["extra/app"],
        &["extra/app 1-1 0", "extra/other 1-1 0", "extra/lib 2-1 0"],
    );
    assert_eq!(conflict(result), ("lib-2-1".into(), "old-1-1".into(), None));
}

#[test]
fn targets_are_checked_before_the_rest_of_the_plan() {
    let world = world(
        "early-order",
        &[
            p("app", "1-1").conflicts(&["b"]),
            p("dep", "1-1").conflicts(&["a"]),
        ],
        &[p("a", "1-1"), p("b", "1-1")],
    );
    // The dependency is first in the plan, the target first in the check.
    let result = world.check(&["extra/app"], &["extra/dep 1-1 0", "extra/app 1-1 0"]);
    assert_eq!(conflict(result).0, "app-1-1");
}

#[test]
fn a_provider_of_a_conflicted_name_is_found_among_several_in_name_order() {
    let world = world(
        "early-several",
        &[p("new", "1-1").conflicts(&["virt"])],
        &[
            p("zeta", "1-1").provides(&["virt"]),
            p("beta", "1-1").provides(&["virt"]),
        ],
    );
    assert_eq!(conflict(world.install("new", "1-1")).1, "beta-1-1");
}

// ------------------------------------------------------------ never refused

#[test]
fn an_installed_package_the_plan_upgrades_is_left_alone() {
    // `app` conflicts `lib`, installed, but `lib` is upgraded in the plan.
    let world = world(
        "early-upgraded",
        &[p("app", "1-1").conflicts(&["lib"]), p("lib", "2-1")],
        &[p("lib", "1-1")],
    );
    none(world.check(&["extra/app"], &["extra/app 1-1 0", "extra/lib 2-1 0"]));
    // The reverse direction: the installed one names the target.
    let world = world_reverse_upgraded();
    none(world.check(&["extra/app"], &["extra/app 1-1 0", "extra/old 2-1 0"]));
}

fn world_reverse_upgraded() -> World {
    world(
        "early-upgraded-reverse",
        &[p("app", "1-1"), p("old", "2-1")],
        &[p("old", "1-1").conflicts(&["app"])],
    )
}

#[test]
fn the_same_package_upgrading_is_not_a_conflict_with_itself() {
    // The real shape: `pipewire-jack` conflicts `jack` and provides it; the
    // installed old version provides `jack` too.
    let world = world(
        "early-self",
        &[p("pipewire-jack", "2-1")
            .provides(&["jack"])
            .conflicts(&["jack"])],
        &[p("pipewire-jack", "1-1")
            .provides(&["jack"])
            .conflicts(&["jack"])],
    );
    none(world.install("pipewire-jack", "2-1"));
}

#[test]
fn a_package_that_replaces_the_installed_one_is_not_refused() {
    // By name, the usual shape: `new` replaces and conflicts `old`.
    let by_name = world(
        "early-replaces-name",
        &[p("new", "1-1").replaces(&["old"]).conflicts(&["old"])],
        &[p("old", "1-1")],
    );
    none(by_name.install("new", "1-1"));
    // By a provision of the installed package: wider than pacman, whose
    // replacers match the name only, so pacman aborts at the commit instead.
    // An accepted false negative: nothing is refused when unsure.
    let by_provides = world(
        "early-replaces-provides",
        &[p("new", "1-1").replaces(&["virt"]).conflicts(&["old"])],
        &[p("old", "1-1").provides(&["virt"])],
    );
    none(by_provides.install("new", "1-1"));
    // With a version constraint: not understood, so not refused (pacman may
    // not replace, the commit-time guard catches it).
    let constrained = world(
        "early-replaces-versioned",
        &[p("new", "1-1").replaces(&["old<2"]).conflicts(&["old"])],
        &[p("old", "1-1")],
    );
    none(constrained.install("new", "1-1"));
    // An item with a description after ": ", as libalpm cuts it: it names
    // `old`, which is replaced. (Dropped as invalid, the conflict would show.)
    let described = world(
        "early-replaces-described",
        &[p("new", "1-1")
            .replaces(&["old: renamed upstream"])
            .conflicts(&["old"])],
        &[p("old", "1-1")],
    );
    none(described.install("new", "1-1"));
    // Said by another package of the plan, not by the one that conflicts.
    let other = world(
        "early-replaces-other",
        &[
            p("new", "1-1").conflicts(&["old"]),
            p("successor", "1-1").replaces(&["old"]),
        ],
        &[p("old", "1-1")],
    );
    none(other.check(
        &["extra/new"],
        &["extra/new 1-1 0", "extra/successor 1-1 0"],
    ));
    // The installed package's own conflict, with the incoming one replacing it.
    let reverse = world(
        "early-replaces-reverse",
        &[p("new", "1-1").replaces(&["old"])],
        &[p("old", "1-1").conflicts(&["new"])],
    );
    none(reverse.install("new", "1-1"));
}

#[test]
fn a_conflict_with_a_version_constraint_defers_in_both_directions() {
    for constraint in ["old<2.0", "old>0.5", "old=1-1", "old<=1", "old>=1"] {
        let forward = world(
            "early-constrained",
            &[p("new", "1-1").conflicts(&[constraint])],
            &[p("old", "1-1")],
        );
        none(forward.install("new", "1-1"));
    }
    let reverse = world(
        "early-constrained-reverse",
        &[p("new", "1-1")],
        &[p("old", "1-1").conflicts(&["new<2"])],
    );
    none(reverse.install("new", "1-1"));
    // A constrained entry does not hide an unconstrained one beside it.
    let both = world(
        "early-constrained-beside",
        &[p("new", "1-1").conflicts(&["old<2.0", "other"])],
        &[p("old", "1-1"), p("other", "1-1")],
    );
    assert_eq!(conflict(both.install("new", "1-1")).1, "other-1-1");
}

#[test]
fn a_conflict_with_something_not_installed_is_nothing() {
    let world = world(
        "early-not-installed",
        &[p("new", "1-1").conflicts(&["absent", "virt"])],
        &[p("unrelated", "1-1")],
    );
    none(world.install("new", "1-1"));
}

#[test]
fn a_target_that_is_installed_and_not_in_the_plan_is_up_to_date() {
    // `--needed` leaves it: the plan is empty, and its conflicts do not count.
    let world = world(
        "early-needed",
        &[p("app", "1-1").conflicts(&["old"])],
        &[p("app", "1-1"), p("old", "1-1")],
    );
    none(world.check(&["extra/app"], &[]));
}

/// Two incoming packages that conflict with each other: pacman may drop one
/// of them before it checks what is installed (`_alpm_sync_prepare`), so the
/// check gives up, even when one of them also conflicts with an installed
/// package. An accepted false negative, caught at the commit.
#[test]
fn a_conflict_between_two_incoming_packages_gives_the_check_up() {
    let installed = [p("old", "1-1")];
    // Alone, `a` against the installed `old` is a sure conflict...
    let alone = world(
        "early-inner-alone",
        &[p("a", "1-1").conflicts(&["old"]), p("b", "1-1")],
        &installed,
    );
    assert_eq!(
        conflict(alone.check(&["extra/a", "extra/b"], &["extra/a 1-1 0", "extra/b 1-1 0"])).1,
        "old-1-1"
    );
    // ...and with `a` conflicting `b` too, by name, nothing is refused.
    let by_name = world(
        "early-inner-name",
        &[p("a", "1-1").conflicts(&["old", "b"]), p("b", "1-1")],
        &installed,
    );
    none(by_name.check(&["extra/a", "extra/b"], &["extra/a 1-1 0", "extra/b 1-1 0"]));
    // By a provision, and the other way round (the later one conflicts).
    let by_provides = world(
        "early-inner-provides",
        &[
            p("a", "1-1").conflicts(&["old"]),
            p("b", "1-1").provides(&["virt"]).conflicts(&["unrelated"]),
            p("c", "1-1").conflicts(&["virt"]),
        ],
        &installed,
    );
    none(by_provides.check(
        &["extra/a"],
        &["extra/a 1-1 0", "extra/b 1-1 0", "extra/c 1-1 0"],
    ));
    // A constrained conflict between them is no inner conflict (it is not
    // understood); the sure one with the installed package stands.
    let constrained = world(
        "early-inner-constrained",
        &[p("a", "1-1").conflicts(&["old", "b<2"]), p("b", "1-1")],
        &installed,
    );
    assert_eq!(
        conflict(constrained.check(&["extra/a", "extra/b"], &["extra/a 1-1 0", "extra/b 1-1 0"])).1,
        "old-1-1"
    );
}

// -------------------------------------------------------- cannot be sure

fn is_sync_error(result: Result<Option<Refusal>, EarlyError>, kind: &str) -> bool {
    let Err(EarlyError::Sync(err)) = result else {
        return false;
    };
    match kind {
        "unsupported" => matches!(err.kind, DbReadKind::Unsupported(_)),
        "corrupt" => matches!(err.kind, DbReadKind::Corrupt(_)),
        "bound" => matches!(err.kind, DbReadKind::Bound(_)),
        "duplicate" => matches!(err.kind, DbReadKind::Duplicate(_)),
        _ => false,
    }
}

/// The conflict is real, but the database that says so is not readable: no
/// refusal, an error the caller treats as "not known".
#[test]
fn a_database_that_is_not_readable_defers() {
    let installed = [p("old", "1-1")];
    let good = db_of(&[p("new", "1-1").conflicts(&["old"])]);
    let installed_world =
        |label: &str, extra: Vec<u8>| world_from_bytes(label, &[("extra", extra)], &installed);

    // The same bytes, readable, do refuse.
    let ok = installed_world("early-readable", good.clone());
    assert!(ok.install("new", "1-1").unwrap().is_some());

    // zstd (what a repository may use), xz, plain tar.
    let zstd = [&[0x28, 0xb5, 0x2f, 0xfd][..], &good].concat();
    assert!(is_sync_error(
        installed_world("early-zstd", zstd).install("new", "1-1"),
        "unsupported"
    ));
    let xz = [&[0xfd, b'7', b'z', b'X', b'Z', 0][..], &good].concat();
    assert!(is_sync_error(
        installed_world("early-xz", xz).install("new", "1-1"),
        "unsupported"
    ));
    // Truncated, and with its checksum damaged.
    assert!(is_sync_error(
        installed_world("early-truncated", good[..good.len() - 10].to_vec()).install("new", "1-1"),
        "corrupt"
    ));
    let mut damaged = good.clone();
    let at = damaged.len() - 6;
    damaged[at] ^= 0xff;
    assert!(is_sync_error(
        installed_world("early-damaged", damaged).install("new", "1-1"),
        "corrupt"
    ));
    // Over a bound: a desc larger than any real one.
    let big = format!(
        "{}{}",
        p("new", "1-1").conflicts(&["old"]).desc(),
        "%DESC%\n".to_string() + &"x".repeat(70_000)
    );
    let big_db = gzip(&Tar::new().package("new", "1-1", &big).finish());
    assert!(is_sync_error(
        installed_world("early-big", big_db).install("new", "1-1"),
        "bound"
    ));
    // The same name twice.
    let twice = gzip(
        &Tar::new()
            .package("new", "1-1", &p("new", "1-1").conflicts(&["old"]).desc())
            .package("new", "2-1", &p("new", "2-1").desc())
            .finish(),
    );
    assert!(is_sync_error(
        installed_world("early-twice", twice).install("new", "1-1"),
        "duplicate"
    ));
}

/// One unreadable database among readable ones defers the whole check: the
/// plan may hold a package of the one that cannot be read, which could be
/// what replaces the installed one.
#[test]
fn one_unreadable_database_among_several_defers_all() {
    let world = world_from_bytes(
        "early-one-bad",
        &[
            ("extra", db_of(&[p("new", "1-1").conflicts(&["old"])])),
            ("custom", vec![0x28, 0xb5, 0x2f, 0xfd, 0, 0]),
        ],
        &[p("old", "1-1")],
    );
    assert!(is_sync_error(world.install("new", "1-1"), "unsupported"));
}

/// The conflicting package is only present at paths the reader never trusts:
/// to the check it is not in the copy at all.
#[test]
fn a_package_hidden_at_a_hostile_path_is_not_found() {
    let hostile = p("new", "1-1").conflicts(&["old"]).desc();
    for path in ["../new-1-1/desc", "/new-1-1/desc", "a/new-1-1/desc"] {
        let bytes = gzip(
            &Tar::new()
                .entry(path.as_bytes(), EntryType::Regular, hostile.as_bytes())
                .finish(),
        );
        let world = world_from_bytes("early-hostile", &[("extra", bytes)], &[p("old", "1-1")]);
        match world.install("new", "1-1") {
            Err(EarlyError::NotInIndex(missing)) => assert_eq!(missing, pkg("extra/new")),
            other => panic!("{path}: {other:?}"),
        }
    }
    // A symlink entry named `new-1-1/desc`.
    let bytes = gzip(
        &Tar::new()
            .entry(b"new-1-1/desc", EntryType::Symlink, b"")
            .finish(),
    );
    let world = world_from_bytes(
        "early-hostile-link",
        &[("extra", bytes)],
        &[p("old", "1-1")],
    );
    assert!(matches!(
        world.install("new", "1-1"),
        Err(EarlyError::NotInIndex(_))
    ));
}

/// A tar libalpm would read differently from this reader (an extension
/// header, a `depends` or `files` that may hold the `%REPLACES%` which clears
/// the conflict) is an error, whatever else the database says.
#[test]
fn a_database_libalpm_reads_differently_defers() {
    let conflicting = p("new", "1-1").conflicts(&["old"]);
    let installed = [p("old", "1-1")];
    for (why, tar) in [
        (
            "depends",
            Tar::new().package("new", "1-1", &conflicting.desc()).entry(
                b"new-1-1/depends",
                EntryType::Regular,
                b"%REPLACES%\nold\n",
            ),
        ),
        (
            "files",
            Tar::new().package("new", "1-1", &conflicting.desc()).entry(
                b"new-1-1/files",
                EntryType::Regular,
                b"%FILES%\n",
            ),
        ),
        (
            "pax size",
            Tar::new().package("new", "1-1", &conflicting.desc()).entry(
                b"pax",
                EntryType::XHeader,
                b"13 size=1024\n",
            ),
        ),
        (
            "gnu long name",
            Tar::new()
                .entry(b"long", EntryType::GNULongName, b"new-1-1/desc\0")
                .package("new", "1-1", &conflicting.desc()),
        ),
    ] {
        let world = world_from_bytes(
            "early-differs",
            &[("extra", gzip(&tar.finish()))],
            &installed,
        );
        assert!(
            is_sync_error(world.install("new", "1-1"), "unsupported"),
            "{why}"
        );
    }
}

#[test]
fn a_plan_the_copy_does_not_match_defers() {
    let world = world(
        "early-mismatch",
        &[p("new", "2-1").conflicts(&["old"]), p("dep", "1-1")],
        &[p("old", "1-1")],
    );
    // The plan was made at 1-1 and the copy now says 2-1.
    match world.install("new", "1-1") {
        Err(EarlyError::VersionDiffers {
            package,
            planned,
            listed,
        }) => {
            assert_eq!(package, pkg("extra/new"));
            assert_eq!((planned.as_str(), listed.as_str()), ("1-1", "2-1"));
        }
        other => panic!("{other:?}"),
    }
    // A package of the closure the copy does not list.
    let result = world.check(&["extra/dep"], &["extra/dep 1-1 0", "extra/ghost 1-1 0"]);
    match result {
        Err(EarlyError::NotInIndex(missing)) => assert_eq!(missing, pkg("extra/ghost")),
        other => panic!("{other:?}"),
    }
    // A target nobody lists, plan empty.
    assert!(matches!(
        world.check(&["extra/ghost"], &[]),
        Err(EarlyError::NotInIndex(_))
    ));
    // The right repository matters.
    assert!(matches!(
        world.check(&["core/dep"], &["core/dep 1-1 0"]),
        Err(EarlyError::NotInIndex(_))
    ));
}

#[test]
fn a_missing_local_database_defers() {
    let scratch = Scratch::new("early-no-local");
    let base = scratch.path().join("system");
    fs::create_dir_all(base.join("var/lib/pacman/sync")).unwrap();
    fs::write(
        base.join("var/lib/pacman/sync/extra.db"),
        db_of(&[p("new", "1-1")]),
    )
    .unwrap();
    let root = SystemRoot::sandbox(base).unwrap();
    let copy = RuntimeDbCopy::prepare(&runtime_fixture(&scratch), &root).unwrap();
    let targets = [pinned_target("extra/new")];
    let result = early_conflict(&copy, &root, &targets, &plan(&["extra/new 1-1 0"]));
    assert!(matches!(result, Err(EarlyError::Local(_))));
}

#[test]
fn every_error_says_which_check_could_not_answer() {
    let world = world("early-errors", &[p("new", "2-1")], &[p("old", "1-1")]);
    let mismatch = world.install("new", "1-1").unwrap_err();
    let missing = world.install("ghost", "1-1").unwrap_err();
    let local = EarlyError::Local(DbReadError::new("/x", DbReadKind::NotRegularFile));
    let sync = EarlyError::Sync(DbReadError::new("/y", DbReadKind::Unsupported("zstd")));
    for (err, words) in [
        (&mismatch, "planned at 1-1, listed at 2-1"),
        (&missing, "extra/ghost is in no database"),
        (&local, "local database"),
        (&sync, "zstd"),
    ] {
        let text = err.to_string();
        assert!(
            text.starts_with("early conflict check") && text.contains(words),
            "{text}"
        );
    }
    assert!(std::error::Error::source(&local).is_some());
    assert!(std::error::Error::source(&sync).is_some());
    assert!(std::error::Error::source(&mismatch).is_none());
}

/// A target that names the package alone has no repository: the check cannot
/// say which package it adds, so it gives no answer (it never guesses one).
#[test]
fn an_unpinned_target_defers_the_early_check() {
    let world = world(
        "early-unpinned",
        &[p("new", "1-1").conflicts(&["old"])],
        &[p("old", "1-1")],
    );
    let lines = plan(&["extra/new 1-1 0"]);
    // The same plan with the pinned target is a sure conflict.
    assert!(early_conflict(
        &world.copy,
        &world.root,
        &[pinned_target("extra/new")],
        &lines
    )
    .unwrap()
    .is_some());
    let bare = InstallTarget::ByName("new".parse().unwrap());
    let result = early_conflict(&world.copy, &world.root, &[bare], &lines);
    match result {
        Err(EarlyError::Unpinned(name)) => assert_eq!(name.as_str(), "new"),
        other => panic!("{other:?}"),
    }
    let text = EarlyError::Unpinned("new".parse().unwrap()).to_string();
    assert!(text.starts_with("early conflict check") && text.contains("names no repository"));
}

// ----------------------------------------------------------------- the cache

/// The cached entry point answers as the plain one does, on a refusal, on
/// no refusal and on an error, and a second call with the copy unchanged
/// reuses the index.
#[test]
fn the_cached_check_answers_like_the_plain_one() {
    let world = real_world("early-cached");
    let mut cache = SyncIndexCache::new();
    let target = pinned_target("extra/pipewire-jack");
    let lines = plan(&["extra/pipewire-jack 1:1.6.9-1 0"]);
    let plain = early_conflict(
        &world.copy,
        &world.root,
        std::slice::from_ref(&target),
        &lines,
    );
    let first = early_conflict_cached(
        &mut cache,
        &world.copy,
        &world.root,
        std::slice::from_ref(&target),
        &lines,
    );
    let again = early_conflict_cached(&mut cache, &world.copy, &world.root, &[target], &lines);
    let (plain, first, again) = (conflict(plain), conflict(first), conflict(again));
    assert_eq!(plain, first);
    assert_eq!(plain, again);

    // A plan the copy does not match is the same error, cached or not.
    let missing = pinned_target("extra/not-there");
    let lines = plan(&["extra/not-there 1-1 0"]);
    let result = early_conflict_cached(&mut cache, &world.copy, &world.root, &[missing], &lines);
    assert!(matches!(result, Err(EarlyError::NotInIndex(_))));
}

/// A database that stops being readable is an error from the cached check
/// too, even after it answered from memory.
#[test]
fn the_cached_check_defers_when_the_copy_breaks() {
    let installed = [p("old", "1-1")];
    let world = world(
        "early-cached-break",
        &[p("new", "1-1").conflicts(&["old"])],
        &installed,
    );
    let mut cache = SyncIndexCache::new();
    let targets = [pinned_target("extra/new")];
    let lines = plan(&["extra/new 1-1 0"]);
    assert!(
        early_conflict_cached(&mut cache, &world.copy, &world.root, &targets, &lines)
            .unwrap()
            .is_some()
    );
    fs::write(
        world.copy.sync_dir().join("extra.db"),
        [0x28, 0xb5, 0x2f, 0xfd, 0, 0],
    )
    .unwrap();
    let result = early_conflict_cached(&mut cache, &world.copy, &world.root, &targets, &lines);
    assert!(is_sync_error(result, "unsupported"));
}
