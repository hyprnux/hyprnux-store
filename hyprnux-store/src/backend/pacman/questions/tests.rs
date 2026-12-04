//! Tests of the question layer, over **recorded** pacman runs.
//!
//! `tests/fixtures/pacman/questions/real/` holds transcripts recorded in a
//! throwaway Arch container (see `PROVENANCE.md` there): each is
//! `<case>.<mode>.{cmd,stdout,stderr}.txt` and `.status`. The tables below
//! name every one the tests read, and a test holds the folder to exactly
//! that set. The synthesized transcripts beside them (`providers-*.txt`,
//! `group-select.txt`) cover only what could not be recorded, and
//! `guarded/` holds the commit as it runs now (no `--noconfirm`, prompts
//! on stderr with the guard's answers), recorded in a throwaway VM
//! (`recorded.rs` reads them; `replay.rs` feeds them to the guard).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::recorded::{Recorded, CASES as GUARDED, KEYRING_CASES};
use super::walk::{is_prompt_like, walk, Event};
use super::*;
use crate::backend::pacman::argv::SyncInstall;
use crate::backend::pacman::index::InstallTarget;
use crate::backend::pacman::PlanParseError;
use crate::i18n::I18n;
use crate::ident::{PackageName, RepoName};
use crate::test_support::fixture_copy;

/// Download step: `pacman --dbpath /priv -Syuw --needed --noconfirm -- ...`,
/// plus ` --ask 64` for the cases in [`ASK64`].
const DOWNLOAD: &[&str] = &[
    "clean",
    "clean-uptodate",
    "conflict",
    "conflict2",
    "conflict3",
    "ignore",
    "ignore-dep",
    "ignore-upgrade",
    "replace",
    "providers",
    "unresolvable",
    "unresolvable-upgrade",
    "corrupted",
    "import-key",
    "notfound-in-repo",
    "notfound-repo",
    "import-key-ask64",
    "clean-ask64",
];

/// The download recordings made with the step's current command, `--ask 64`
/// included. The others predate the flag; `--ask 64` changes only the answer
/// to the key import (`clean-ask64` is byte-identical to `clean` in both
/// streams), so they stay as the record of every other question.
const ASK64: &[&str] = &["import-key-ask64", "clean-ask64"];

/// Commit runs: `-Su` (after a download step) and `-S` (cold).
const COMMIT: &[(&str, &str)] = &[
    ("conflict", "step3-Su"),
    ("conflict", "step3-S"),
    ("conflict2", "step3-Su"),
    ("conflict2", "step3-S"),
    ("conflict3", "step3-Su"),
    ("conflict3", "step3-S"),
    ("providers", "step3-Su"),
    ("providers", "step3-S"),
    ("ignore", "step3-Su"),
    ("ignore", "step3-S"),
    ("ignore-dep", "step3-Su"),
    ("replace", "step3-Su"),
    ("unresolvable-upgrade", "step3-Su"),
];

/// Print plans: `pacman -Sup --needed --print-format '%r/%n %v %s' -- ...`.
const PRINT: &[(&str, &str)] = &[
    ("clean", "print"),
    ("clean", "print-after-w"),
    ("clean-uptodate", "print"),
    ("providers", "print"),
    ("conflict", "print"),
    ("replace", "print"),
    ("ignore", "print"),
    ("notfound", "print"),
    ("notfound-in-repo", "print"),
    ("notfound-repo", "print"),
    ("unresolvable", "print"),
    ("unresolvable-upgrade", "print"),
];

/// The one merged capture kept, to show why the streams are read apart.
const MERGED_EXAMPLE: &str = "conflict.step3-Su.merged.txt";

fn kept() -> Vec<(&'static str, &'static str)> {
    DOWNLOAD
        .iter()
        .map(|case| (*case, "w-private"))
        .chain(COMMIT.iter().copied())
        .chain(PRINT.iter().copied())
        .collect()
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pacman/questions")
}

/// A captured run.
struct Run {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exit: Exit,
}

impl Run {
    fn download(&self) -> DownloadOutcome {
        parse_download(&self.stdout, &self.stderr, self.exit)
    }

    fn commit(&self) -> CommitReport {
        parse_commit(&self.stdout, &self.stderr, self.exit)
    }

    fn plan(&self) -> Result<crate::backend::pacman::EstimatedPlan, Refusal> {
        parse_print_plan(&self.stdout, &self.stderr, self.exit)
    }

    fn stdout_text(&self) -> String {
        String::from_utf8(self.stdout.clone()).unwrap()
    }
}

/// A recorded run; the (case, mode) must be in the tables above, and its
/// command line must be the one the mode stands for.
fn real(case: &str, mode: &str) -> Run {
    assert!(
        kept().contains(&(case, mode)),
        "{case}.{mode} is not in the tables"
    );
    let base = fixtures().join("real").join(format!("{case}.{mode}"));
    let read = |ext: &str| {
        let path = format!("{}.{ext}", base.display());
        fs::read(&path).unwrap_or_else(|why| panic!("{path}: {why}"))
    };
    let cmd = String::from_utf8(read("cmd.txt")).unwrap();
    let expected_start = match mode {
        "w-private" if ASK64.contains(&case) => {
            "pacman --dbpath /priv -Syuw --needed --noconfirm --ask 64 -- "
        }
        "w-private" => "pacman --dbpath /priv -Syuw --needed --noconfirm -- ",
        "step3-Su" => "pacman -Su --needed --noconfirm -- ",
        "step3-S" => "pacman -S --needed --noconfirm -- ",
        _ => "pacman -Sup --needed --print-format ",
    };
    assert!(cmd.starts_with(expected_start), "{case}.{mode}: {cmd}");
    let status: i32 = String::from_utf8(read("status"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    Run {
        stdout: read("stdout.txt"),
        stderr: read("stderr.txt"),
        exit: Exit::Code(status),
    }
}

/// A commit run under the guard, as recorded in the VM: its streams
/// rebuilt from the events, and pacman's exit code.
fn guarded(case: &str) -> Run {
    let recorded = Recorded::load(case);
    Run {
        stdout: recorded.stdout(),
        stderr: recorded.stderr(),
        exit: Exit::Code(recorded.exit()),
    }
}

fn synthesized(file: &str) -> Run {
    let text = fs::read(fixtures().join(file)).unwrap();
    Run {
        stdout: text,
        stderr: Vec::new(),
        exit: Exit::Code(0),
    }
}

fn inline(stdout: &str, stderr: &str, code: i32) -> Run {
    Run {
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
        exit: Exit::Code(code),
    }
}

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

fn shown(text: &str) -> ShownText {
    ShownText::new(text)
}

fn pv(package: &str, version: &str) -> PkgVersion {
    PkgVersion {
        name: name(package),
        version: shown(version),
    }
}

fn option(repo: &str, package: &str) -> ProviderOption {
    ProviderOption {
        repo: Some(repo.parse::<RepoName>().unwrap()),
        name: name(package),
    }
}

fn missing_linux() -> Refusal {
    Refusal::Unresolvable {
        packages: vec![name("acpi_call")],
        missing: vec![MissingDep {
            dependency: shown("linux"),
            required_by: name("acpi_call"),
        }],
    }
}

/// The recorded `unresolvable` run: a stand-in package whose dependency is
/// in no repository.
fn missing_recorder() -> Refusal {
    Refusal::Unresolvable {
        packages: vec![name("recorder-plug")],
        missing: vec![MissingDep {
            dependency: shown("recorder-missing"),
            required_by: name("recorder-plug"),
        }],
    }
}

const JAVA_PROVIDERS: [&str; 11] = [
    "jdk-openjdk",
    "jdk11-openjdk",
    "jdk17-openjdk",
    "jdk21-openjdk",
    "jdk25-openjdk",
    "jre-openjdk",
    "jre11-openjdk",
    "jre17-openjdk",
    "jre21-openjdk",
    "jre25-openjdk",
    "jre8-openjdk",
];

fn replaced_man() -> Replacement {
    Replacement {
        old: name("man"),
        new: "core/man-db".parse().unwrap(),
    }
}

fn clear_with(replacements: Vec<Replacement>, outcome: DownloadOutcome) {
    match outcome {
        DownloadOutcome::Clear {
            replacements: got, ..
        } => assert_eq!(got, replacements),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_recorded_folder_holds_exactly_what_the_tests_read() {
    let mut want: BTreeSet<String> =
        BTreeSet::from(["meta.txt".to_string(), MERGED_EXAMPLE.into()]);
    for (case, mode) in kept() {
        for ext in ["cmd.txt", "stdout.txt", "stderr.txt", "status"] {
            want.insert(format!("{case}.{mode}.{ext}"));
        }
    }
    let have: BTreeSet<String> = fs::read_dir(fixtures().join("real"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    let missing: Vec<_> = want.difference(&have).collect();
    let extra: Vec<_> = have.difference(&want).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "missing {missing:?}, unused {extra:?}"
    );

    let top: BTreeSet<String> = fs::read_dir(fixtures())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    let mut guarded_want = BTreeSet::new();
    for case in GUARDED {
        for ext in ["events.jsonl", "cmd.json", "plan.json"] {
            guarded_want.insert(format!("{case}.{ext}"));
        }
        // The keyring `-U` has no target, so no print-mode run.
        if !KEYRING_CASES.contains(&case) {
            for ext in ["cmd.txt", "stdout.txt", "stderr.txt", "status"] {
                guarded_want.insert(format!("{case}.print.{ext}"));
            }
        }
    }
    let guarded_have: BTreeSet<String> = fs::read_dir(fixtures().join("guarded"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(guarded_have, guarded_want);

    let want_top: BTreeSet<String> = [
        "PROVENANCE.md",
        "group-select.txt",
        "guarded",
        "providers-singular.txt",
        "providers-two-repos.txt",
        "real",
    ]
    .map(String::from)
    .into();
    assert_eq!(top, want_top);
}

/// Print mode never asks: not one recorded print run shows a question, yet
/// the plans carry the silent choices.
#[test]
fn print_mode_never_asks_and_its_plans_hide_the_choices() {
    for (case, mode) in PRINT {
        let run = real(case, mode);
        let lines = scan::scan(&run.stdout).lines;
        // A failed plan names what it could not satisfy; that is no question.
        let asked = walk(&lines)
            .found
            .iter()
            .any(|found| !matches!(found.event, Event::Unsatisfied(_)));
        assert!(
            !asked && !lines.iter().any(|line| is_prompt_like(line)),
            "{case}.{mode}"
        );
    }

    // Eleven providers, the first one taken without a word: a 424 MB
    // download that only the sizes give away. (The size is fixture data: it
    // is what the mirror served the day of the recording.)
    let plan = real("providers", "print").plan().unwrap();
    let jdk = plan
        .packages()
        .iter()
        .find(|p| p.package.name().as_str() == "jdk-openjdk")
        .expect("the silently chosen provider is in the plan");
    assert_eq!(jdk.download_bytes, 424_609_923);

    // The conflict is not evaluated: the plan adds pipewire-jack and says
    // nothing about removing jack2.
    let plan = real("conflict", "print").plan().unwrap();
    let names: Vec<_> = plan
        .packages()
        .iter()
        .map(|p| p.package.to_string())
        .collect();
    assert!(names.contains(&"extra/pipewire-jack".to_string()));
    assert!(!names.iter().any(|n| n.contains("jack2")));

    // A replacement lists the replacer only; an ignored target is planned.
    let plan = real("replace", "print").plan().unwrap();
    let names: Vec<_> = plan
        .packages()
        .iter()
        .map(|p| p.package.to_string())
        .collect();
    assert!(names.contains(&"core/man-db".to_string()));
    let plan = real("ignore", "print").plan().unwrap();
    assert!(plan
        .packages()
        .iter()
        .any(|p| p.package.to_string() == "extra/tree"));
}

#[test]
fn a_print_plan_is_read_with_its_sizes() {
    let plan = real("clean", "print").plan().unwrap();
    assert_eq!(plan.packages().len(), 7);
    assert_eq!(plan.packages()[0].package.to_string(), "core/tzdata");
    // Fixture data, as recorded.
    assert_eq!(plan.packages()[0].download_bytes, 312_965);
    assert_eq!(plan.packages()[2].version, "2.3.2-1");

    // After the download step the files are cached: every size is zero.
    let plan = real("clean", "print-after-w").plan().unwrap();
    assert_eq!(plan.packages().len(), 7);
    assert!(plan.packages().iter().all(|p| p.download_bytes == 0));

    let plan = real("clean-uptodate", "print").plan().unwrap();
    assert_eq!(plan.packages().len(), 1);
    assert_eq!(plan.packages()[0].download_bytes, 44_562);

    // A success is not a failure.
    for (case, mode) in PRINT
        .iter()
        .filter(|(c, _)| !c.starts_with("not") && !c.starts_with("unres"))
    {
        let run = real(case, mode);
        assert_eq!(
            parse_plan_failure(&run.stdout, &run.stderr, run.exit),
            None,
            "{case}"
        );
    }
}

#[test]
fn a_print_plan_that_failed_says_why() {
    let refusal = |case| real(case, "print").plan().unwrap_err();
    assert_eq!(
        refusal("notfound"),
        Refusal::NotFound {
            target: shown("nosuchapp")
        }
    );
    assert_eq!(
        refusal("notfound-in-repo"),
        Refusal::NotFound {
            target: shown("nosuchapp")
        }
    );
    assert_eq!(
        refusal("notfound-repo"),
        Refusal::UnknownRepo {
            repo: shown("nosuchrepo")
        }
    );
    // The same failure with or without a pending upgrade of its own.
    assert_eq!(refusal("unresolvable"), missing_linux());
    assert_eq!(refusal("unresolvable-upgrade"), missing_linux());
    let run = real("unresolvable", "print");
    assert_eq!(
        parse_plan_failure(&run.stdout, &run.stderr, run.exit),
        Some(missing_linux())
    );
}

#[test]
fn a_successful_print_run_that_is_not_a_plan_is_refused_whole() {
    for (stdout, line) in [
        ("extra/tree 2.3.2-1\n", 1),
        ("extra/tree 2.3.2-1 4\n:: Proceed? [Y/n] \n", 2),
        ("not a plan\n", 1),
    ] {
        let Err(Refusal::Unreadable(OutputProblem::BadPlan(
            crate::backend::pacman::PlanParseError::BadLine(got),
        ))) = inline(stdout, "", 0).plan()
        else {
            panic!("{stdout:?} (line {line})")
        };
        assert_eq!(got, line, "{stdout:?}");
    }
    assert_eq!(inline("", "", 0).plan().unwrap().packages().len(), 0);
}

#[test]
fn a_clean_download_step_is_clear() {
    for case in ["clean", "clean-uptodate", "ignore-dep", "ignore-upgrade"] {
        clear_with(vec![], real(case, "w-private").download());
    }
}

/// Conflicts do not exist at this step: `-w` forces pacman's no-conflict
/// flag. Three real conflicts download cleanly, which is why they are caught
/// at the commit run.
#[test]
fn the_download_step_cannot_see_conflicts() {
    for case in ["conflict", "conflict2", "conflict3"] {
        clear_with(vec![], real(case, "w-private").download());
    }
}

/// An `IgnorePkg` target is accepted without a word at this step, so it has
/// to be caught beforehand.
#[test]
fn the_download_step_accepts_an_ignored_target_in_silence() {
    let run = real("ignore", "w-private");
    assert!(!run.stdout_text().contains("IgnorePkg"));
    clear_with(vec![], run.download());
}

#[test]
fn ignored_dependencies_and_upgrades_are_the_users_setting_not_a_choice() {
    for case in ["ignore-dep", "ignore-upgrade"] {
        let run = real(case, "w-private");
        assert!(String::from_utf8_lossy(&run.stderr).contains("ignoring package upgrade"));
        let DownloadOutcome::Clear { ignored_lines, .. } = run.download() else {
            panic!()
        };
        // The warning is skipped but counted, with the table.
        assert!(ignored_lines > 10, "{ignored_lines}");
    }
}

#[test]
fn a_replacement_is_surfaced_not_refused() {
    clear_with(
        vec![replaced_man()],
        real("replace", "w-private").download(),
    );
}

#[test]
fn providers_are_refused_with_the_list_and_the_default() {
    let DownloadOutcome::Refused(Refusal::Providers {
        for_,
        options,
        default,
    }) = real("providers", "w-private").download()
    else {
        panic!()
    };
    assert_eq!(for_, shown("java-runtime"));
    assert_eq!(
        options,
        JAVA_PROVIDERS
            .iter()
            .map(|package| option("extra", package))
            .collect::<Vec<_>>()
    );
    assert_eq!(default, name("jdk-openjdk"));
}

#[test]
fn what_cannot_be_upgraded_is_refused_with_what_is_missing() {
    for case in ["unresolvable", "unresolvable-upgrade"] {
        assert_eq!(
            real(case, "w-private").download(),
            DownloadOutcome::Refused(missing_linux()),
            "{case}"
        );
    }
}

#[test]
fn a_corrupted_cache_file_is_refused() {
    assert_eq!(
        real("corrupted", "w-private").download(),
        DownloadOutcome::Refused(Refusal::Corrupted {
            file: shown("/var/cache/pacman/pkg/tree-2.3.2-1-x86_64.pkg.tar.zst"),
            reason: shown("invalid or corrupted package (PGP signature)"),
        })
    );
}

/// The run exits 0 and pacman has already said yes: the refusal is the
/// store's, the key is in the key ring.
#[test]
fn a_key_import_is_refused_although_the_run_succeeded() {
    let run = real("import-key", "w-private");
    assert_eq!(run.exit, Exit::Code(0));
    assert_eq!(
        run.download(),
        DownloadOutcome::Refused(Refusal::KeyImport {
            key_id: shown("C06086337C50773E"),
            uid: Some(shown("Jelle van der Waa <jelle@archlinux.org>")),
        })
    );
}

/// With `--ask 64` pacman answers the import No: the run fails (exit 1), the
/// question line is still printed on stdout with its key and uid, and stderr
/// says the key is missing. The refusal is the same as when the run exited 0.
#[test]
fn a_declined_key_import_is_refused_with_its_key_and_uid() {
    let run = real("import-key-ask64", "w-private");
    assert_eq!(run.exit, Exit::Code(1));
    assert!(String::from_utf8(run.stderr.clone())
        .unwrap()
        .contains("error: required key missing from keyring\n"));
    let refusal = Refusal::KeyImport {
        key_id: shown("C06086337C50773E"),
        uid: Some(shown("Jelle van der Waa <jelle@archlinux.org>")),
    };
    assert_eq!(run.download(), DownloadOutcome::Refused(refusal.clone()));
    // The same refusal whatever the exit code: the question decides, not
    // the status.
    for code in [0, 1, 2] {
        let again = Run {
            exit: Exit::Code(code),
            ..real("import-key-ask64", "w-private")
        };
        assert_eq!(again.download(), DownloadOutcome::Refused(refusal.clone()));
    }
}

/// `--ask 64` touches nothing but that answer: the clean run is the same
/// bytes as the one recorded without it.
#[test]
fn ask_64_changes_nothing_else_in_a_clean_run() {
    let with = real("clean-ask64", "w-private");
    let without = real("clean", "w-private");
    assert_eq!(with.stdout, without.stdout);
    assert_eq!(with.stderr, without.stderr);
    assert_eq!(with.exit, without.exit);
    assert!(matches!(with.download(), DownloadOutcome::Clear { .. }));
}

/// A failure is never read as a clear run, whatever the transcript before it
/// says: the clean transcript with any non-zero exit (or a signal), with or
/// without an `error:` line, is refused.
#[test]
fn a_failed_exit_after_a_clean_transcript_is_never_clear() {
    let clean = real("clean-ask64", "w-private");
    for exit in [Exit::Code(1), Exit::Code(2), Exit::Code(127), Exit::Signal] {
        for stderr in [
            Vec::new(),
            b"error: required key missing from keyring\nerror: failed to commit transaction (unexpected error)\n".to_vec(),
        ] {
            let run = Run {
                stdout: clean.stdout.clone(),
                stderr,
                exit,
            };
            assert!(
                matches!(
                    run.download(),
                    DownloadOutcome::Refused(Refusal::Failed { .. })
                ),
                "{exit:?}"
            );
        }
    }
    // The key import transcript with no exit code at all is refused too.
    let key = real("import-key-ask64", "w-private");
    let killed = Run {
        exit: Exit::Signal,
        ..key
    };
    assert!(matches!(
        killed.download(),
        DownloadOutcome::Refused(Refusal::KeyImport { .. })
    ));
}

#[test]
fn unknown_targets_and_repositories_are_refused_by_name() {
    assert_eq!(
        real("notfound-in-repo", "w-private").download(),
        DownloadOutcome::Refused(Refusal::NotFound {
            target: shown("nosuchapp")
        })
    );
    assert_eq!(
        real("notfound-repo", "w-private").download(),
        DownloadOutcome::Refused(Refusal::UnknownRepo {
            repo: shown("nosuchrepo")
        })
    );
}

#[test]
fn a_failure_nobody_explains_is_failed_with_its_error_lines() {
    assert_eq!(
        inline("", "error: something odd\nwarning: x\nerror: second\n", 1).download(),
        DownloadOutcome::Refused(Refusal::Failed {
            errors: vec![shown("something odd"), shown("second")],
            exit: Exit::Code(1),
        })
    );
    let killed = Run {
        stdout: Vec::new(),
        stderr: Vec::new(),
        exit: Exit::Signal,
    };
    assert_eq!(
        killed.download(),
        DownloadOutcome::Refused(Refusal::Failed {
            errors: vec![],
            exit: Exit::Signal
        })
    );
}

#[test]
fn providers_across_two_repositories_continue_their_numbering() {
    let DownloadOutcome::Refused(Refusal::Providers {
        for_,
        options,
        default,
    }) = synthesized("providers-two-repos.txt").download()
    else {
        panic!()
    };
    assert_eq!(for_, shown("java-runtime-headless"));
    assert_eq!(
        options,
        [
            option("extra", "jre-openjdk-headless"),
            option("extra", "jre21-openjdk-headless"),
            option("custom", "jre-custom-headless"),
        ]
    );
    assert_eq!(default, name("jre-openjdk-headless"));
}

/// pacman does not ask for a lone provider; if the singular form ever shows
/// up it is still a choice, refused.
#[test]
fn a_singular_provider_line_is_still_a_menu() {
    let DownloadOutcome::Refused(Refusal::Providers {
        options, default, ..
    }) = synthesized("providers-singular.txt").download()
    else {
        panic!()
    };
    assert_eq!(options, [option("extra", "jre-openjdk-headless")]);
    assert_eq!(default, name("jre-openjdk-headless"));
}

/// The store refuses group names, so this never comes up; if it did, the
/// prompt is unknown and the run is refused.
#[test]
fn a_group_selection_fails_closed() {
    assert_eq!(
        synthesized("group-select.txt").download(),
        DownloadOutcome::Refused(Refusal::UnknownQuestion {
            line: shown("Enter a selection (default=all):")
        })
    );
}

#[test]
fn a_conflict_aborts_the_commit_with_nothing_installed() {
    for mode in ["step3-Su", "step3-S"] {
        for (case, a, b, reason) in [
            (
                "conflict",
                pv("pipewire-jack", "1:1.6.9-1"),
                pv("jack2", "1.9.22-2"),
                Some(shown("jack")),
            ),
            (
                "conflict2",
                pv("jack2", "1.9.22-2"),
                pv("pipewire-jack", "1:1.6.9-1"),
                Some(shown("jack")),
            ),
            // The reason is the installed package's own name: the short form.
            (
                "conflict3",
                pv("pipewire-pulse", "1:1.6.9-1"),
                pv("pulseaudio", "17.0+r98+gb096704c0-1"),
                None,
            ),
        ] {
            let refusal = Refusal::Conflict { a, b, reason };
            assert!(refusal.leaves_system_unchanged());
            assert_eq!(
                real(case, mode).commit(),
                CommitReport::Aborted(refusal),
                "{case}.{mode}"
            );
        }
    }
}

#[test]
fn what_cannot_be_upgraded_aborts_the_commit_too() {
    assert_eq!(
        real("unresolvable-upgrade", "step3-Su").commit(),
        CommitReport::Aborted(missing_linux())
    );
}

/// The commit is a report: a provider pacman picked is shown, not a gate.
#[test]
fn a_provider_pacman_picked_is_reported() {
    for mode in ["step3-Su", "step3-S"] {
        let run = real("providers", mode);
        // Optional dependencies are only printed, never chosen.
        if mode == "step3-Su" {
            assert!(run.stdout_text().contains("Optional dependencies for"));
        }
        let CommitReport::Done {
            chosen,
            output_problem,
            ..
        } = run.commit()
        else {
            panic!()
        };
        assert_eq!(output_problem, None);
        assert_eq!(
            chosen,
            [Chosen::Provider {
                for_: shown("java-runtime"),
                picked: name("jdk-openjdk"),
                options: JAVA_PROVIDERS.iter().map(|p| name(p)).collect(),
            }]
        );
    }
}

#[test]
fn an_ignored_target_pacman_installed_is_reported() {
    for mode in ["step3-Su", "step3-S"] {
        let CommitReport::Done { chosen, .. } = real("ignore", mode).commit() else {
            panic!()
        };
        assert_eq!(
            chosen,
            [Chosen::IgnoredInstalled {
                package: name("tree")
            }]
        );
    }
}

#[test]
fn a_replacement_and_an_ignored_upgrade_in_the_commit() {
    let CommitReport::Done { chosen, .. } = real("replace", "step3-Su").commit() else {
        panic!()
    };
    assert_eq!(chosen, [Chosen::Replaced(replaced_man())]);

    // An ignored dependency is a warning on stderr, not a question.
    let CommitReport::Done { chosen, .. } = real("ignore-dep", "step3-Su").commit() else {
        panic!()
    };
    assert_eq!(chosen, []);
}

#[test]
fn the_commit_reports_unknown_questions_and_fails_closed_when_it_stopped() {
    let asked = ":: Surprise? [Y/n] \nlooking for conflicting packages...\n";
    let CommitReport::Done { chosen, .. } = inline(asked, "", 0).commit() else {
        panic!()
    };
    assert_eq!(
        chosen,
        [Chosen::Unknown {
            line: shown(":: Surprise? [Y/n]")
        }]
    );
    assert_eq!(
        inline(asked, "error: failed to prepare transaction (x)\n", 1).commit(),
        CommitReport::Aborted(Refusal::UnknownQuestion {
            line: shown(":: Surprise? [Y/n]")
        })
    );
    // Stopped, no question, no reason: a plain failure, which cannot
    // promise that nothing was installed.
    let CommitReport::Aborted(failed) = inline(
        "",
        "error: failed to commit transaction (conflicting files)\n",
        1,
    )
    .commit() else {
        panic!()
    };
    assert!(matches!(failed, Refusal::Failed { .. }));
    assert!(!failed.leaves_system_unchanged());
    // A key import the commit accepted.
    let key = ":: Import PGP key C06086337C50773E? [Y/n] \n";
    let CommitReport::Done { chosen, .. } = inline(key, "", 0).commit() else {
        panic!()
    };
    assert_eq!(
        chosen,
        [Chosen::KeyImported {
            key_id: shown("C06086337C50773E"),
            uid: None
        }]
    );
}

#[test]
fn a_merged_capture_loses_the_conflict_question() {
    let merged = fs::read(fixtures().join("real").join(MERGED_EXAMPLE)).unwrap();
    let text = String::from_utf8(merged.clone()).unwrap();
    // The error lines sit on the question line.
    assert!(
        text.contains("Remove jack2? [y/N] error: unresolvable package conflicts detected"),
        "{text}"
    );
    let from_merged = parse_commit(&merged, b"", Exit::Code(1));
    let from_streams = real("conflict", "step3-Su").commit();
    assert_ne!(from_merged, from_streams);
    // Only the closing summary line is left: no reason, no question.
    assert!(matches!(
        from_merged,
        CommitReport::Aborted(Refusal::Conflict { reason: None, .. })
    ));
}

/// Valid names that spell parts of pacman's sentences, in a transcript that
/// is otherwise a clean download step: no false question.
#[test]
fn package_names_with_trigger_text_create_no_question() {
    let stdout = "\
:: Synchronizing package databases...
:: Starting full system upgrade...
resolving dependencies...

Package (5)                         New Version  Net Change  Download Size

extra/providers-available-for-x     1.0-1          0.10 MiB       0.01 MiB
extra/Proceed-with-download         1.0-1          0.10 MiB       0.01 MiB
extra/Replace-a-with-b              1.0-1          0.10 MiB       0.01 MiB
extra/are-in-conflict-Remove-jack2  1.0-1          0.10 MiB       0.01 MiB
extra/IgnorePkg-IgnoreGroup         1.0-1          0.10 MiB       0.01 MiB

Total Download Size:  0.05 MiB

:: Proceed with download? [Y/n]
:: Retrieving packages...
 providers-available-for-x-1.0-1-x86_64 downloading...
 Proceed-with-download-1.0-1-x86_64 downloading...
 Replace-a-with-b-1.0-1-x86_64 downloading...
 are-in-conflict-Remove-jack2-1.0-1-x86_64 downloading...
 IgnorePkg-IgnoreGroup-1.0-1-x86_64 downloading...
checking keyring...
checking package integrity...
";
    let outcome = inline(stdout, "", 0).download();
    let DownloadOutcome::Clear {
        replacements,
        ignored_lines,
        nothing_to_do,
    } = outcome
    else {
        panic!("{outcome:?}")
    };
    assert!(replacements.is_empty());
    assert!(ignored_lines > 15);
    assert!(!nothing_to_do);
    let CommitReport::Done { chosen, .. } = inline(stdout, "", 0).commit() else {
        panic!()
    };
    assert!(chosen.is_empty());
}

/// A key's user id is free text from whoever made the key. One that carries
/// line breaks and fake questions can only add refusals.
#[test]
fn a_hostile_key_user_id_cannot_make_a_refusal_clear() {
    for uid in [
        "evil\nEnter a number (default=1): \n:: Proceed with download? [Y/n] ",
        "evil\"? [Y/n] \n:: Replace a with b/c? [Y/n] ",
        "evil\n:: tree is in IgnorePkg/IgnoreGroup. Install anyway? [Y/n] \n",
        "\n",
        "",
    ] {
        let stdout = format!(":: Import PGP key C06086337C50773E, \"{uid}\"? [Y/n] \nchecking package integrity...\n");
        let outcome = inline(&stdout, "", 0).download();
        assert!(
            matches!(outcome, DownloadOutcome::Refused(_)),
            "{uid:?}: {outcome:?}"
        );
    }
    // Whole and plain it is the key import.
    assert!(matches!(
        inline(":: Import PGP key C06086337C50773E, \"x\"? [Y/n] \n", "", 0).download(),
        DownloadOutcome::Refused(Refusal::KeyImport { .. })
    ));
}

#[test]
fn a_question_hidden_behind_escape_sequences_is_still_found() {
    let stdout = "\x1b[1m:: Import PGP key C06086337C50773E, \"x\"? [Y/n] \x1b[0m\n";
    assert!(matches!(
        inline(stdout, "", 0).download(),
        DownloadOutcome::Refused(Refusal::KeyImport { .. })
    ));
}

#[test]
fn a_huge_line_is_refused_not_read() {
    let mut stdout = b":: Proceed with download? [Y/n] \n".to_vec();
    stdout.extend(std::iter::repeat_n(b'a', MAX_LINE_BYTES * 2));
    stdout.extend_from_slice(b" [Y/n] \n");
    let run = Run {
        stdout,
        stderr: Vec::new(),
        exit: Exit::Code(0),
    };
    assert_eq!(
        run.download(),
        DownloadOutcome::Refused(Refusal::Unreadable(OutputProblem::LongLine))
    );
    let CommitReport::Done { output_problem, .. } = run.commit() else {
        panic!()
    };
    assert_eq!(output_problem, Some(OutputProblem::LongLine));
    assert_eq!(
        run.plan().unwrap_err(),
        Refusal::Unreadable(OutputProblem::LongLine)
    );
}

#[test]
fn a_million_lines_are_cut_and_refused() {
    let run = Run {
        stdout: b"x\n".repeat(1_000_000),
        stderr: b"error: y\n".repeat(1_000_000),
        exit: Exit::Code(0),
    };
    assert_eq!(
        run.download(),
        DownloadOutcome::Refused(Refusal::Unreadable(OutputProblem::TooManyLines))
    );
    let CommitReport::Done {
        ignored_lines,
        output_problem,
        ..
    } = run.commit()
    else {
        panic!()
    };
    assert_eq!(output_problem, Some(OutputProblem::TooManyLines));
    // Bounded: the counts stop at the caps.
    assert!(ignored_lines <= 2 * MAX_LINES);

    // A failed run with that many error lines keeps only a handful.
    let failed = Run {
        exit: Exit::Code(1),
        ..run
    };
    assert!(matches!(
        failed.commit(),
        CommitReport::Aborted(Refusal::Failed { errors, .. }) if errors.len() == 20
    ));
}

#[test]
fn more_than_the_byte_cap_is_refused() {
    let run = Run {
        stdout: vec![b'x'; MAX_STREAM_BYTES + 1],
        stderr: Vec::new(),
        exit: Exit::Code(0),
    };
    assert_eq!(
        run.download(),
        DownloadOutcome::Refused(Refusal::Unreadable(OutputProblem::TooManyBytes))
    );
}

#[test]
fn nul_and_escapes_are_refused_in_the_download_step_and_reported_in_the_commit() {
    let stdout = ":: Proceed with download? [Y/n] \nchecking\0 keyring...\n\x1b[31mred\x1b[0m\n";
    let run = inline(stdout, "", 0);
    assert_eq!(
        run.download(),
        DownloadOutcome::Refused(Refusal::Unreadable(OutputProblem::ControlBytes))
    );
    let CommitReport::Done {
        chosen,
        output_problem,
        ..
    } = run.commit()
    else {
        panic!()
    };
    assert!(chosen.is_empty());
    assert_eq!(output_problem, Some(OutputProblem::ControlBytes));
    // A specific refusal wins over the cleanliness of the output.
    let key = ":: Import PGP key C06086337C50773E? [Y/n] \x1b[0m\0\n";
    assert!(matches!(
        inline(key, "", 0).download(),
        DownloadOutcome::Refused(Refusal::KeyImport { .. })
    ));
}

#[test]
fn invalid_utf8_and_direction_overrides_are_cleaned_and_counted() {
    let run = Run {
        stdout: b"abc \xff\xfe \xe2\x80\xae def\n".to_vec(),
        stderr: Vec::new(),
        exit: Exit::Code(0),
    };
    assert_eq!(
        run.download(),
        DownloadOutcome::Refused(Refusal::Unreadable(OutputProblem::ControlBytes))
    );
    // And the error lines that reach the screen carry none of it.
    let CommitReport::Aborted(Refusal::Failed { errors, .. }) = parse_commit(
        b"",
        "error: a\u{202e}b\x1b[0m\x07\n".as_bytes(),
        Exit::Code(1),
    ) else {
        panic!()
    };
    assert_eq!(errors, [shown("ab")]);
}

/// Random damage to real transcripts: nothing panics, and a download step
/// that comes out clear has no prompt left unexplained.
#[test]
fn damaged_transcripts_never_panic_and_never_clear_a_question() {
    let seeds: Vec<Run> = [
        real("providers", "w-private"),
        real("unresolvable", "w-private"),
        real("corrupted", "w-private"),
        real("import-key", "w-private"),
        real("import-key-ask64", "w-private"),
        real("replace", "w-private"),
        real("clean", "w-private"),
        real("conflict", "step3-Su"),
        real("providers", "step3-Su"),
        real("unresolvable", "print"),
        real("clean", "print"),
    ]
    .into();
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let interesting: &[&[u8]] = &[
        b"[Y/n] ",
        b"[y/N] ",
        b"Enter a number (default=1): ",
        b":: Replace a with b/c? [Y/n] ",
        b"\n",
        b"\0",
        b"\x1b[",
        b"\xff",
        b"-",
        b" and ",
    ];
    let mut cleared = 0;
    for round in 0..600 {
        let seed = &seeds[round % seeds.len()];
        for stream in 0..2 {
            let mut bytes = if stream == 0 {
                seed.stdout.clone()
            } else {
                seed.stderr.clone()
            };
            for _ in 0..1 + next() % 4 {
                let at = if bytes.is_empty() {
                    0
                } else {
                    (next() as usize) % bytes.len()
                };
                match next() % 5 {
                    0 if !bytes.is_empty() => bytes[at] = next() as u8,
                    1 if !bytes.is_empty() => {
                        let end = (at + (next() as usize) % 40).min(bytes.len());
                        bytes.drain(at..end);
                    }
                    2 => {
                        let piece = interesting[(next() as usize) % interesting.len()];
                        bytes.splice(at..at, piece.iter().copied());
                    }
                    3 => bytes.truncate(at),
                    _ if !bytes.is_empty() => {
                        let end = (at + (next() as usize) % 200).min(bytes.len());
                        let copy = bytes[at..end].to_vec();
                        bytes.splice(at..at, copy);
                    }
                    _ => {}
                }
            }
            let (stdout, stderr) = if stream == 0 {
                (bytes, seed.stderr.clone())
            } else {
                (seed.stdout.clone(), bytes)
            };
            let exit = if next() % 3 == 0 {
                Exit::Code(1)
            } else {
                Exit::Code(0)
            };
            let _ = parse_commit(&stdout, &stderr, exit);
            let _ = parse_print_plan(&stdout, &stderr, exit);
            let _ = parse_plan_failure(&stdout, &stderr, exit);
            if let DownloadOutcome::Clear { replacements, .. } =
                parse_download(&stdout, &stderr, exit)
            {
                cleared += 1;
                let lines = scan::scan(&stdout).lines;
                let prompts = lines.iter().filter(|line| is_prompt_like(line)).count();
                let explained = walk(&lines)
                    .found
                    .iter()
                    .filter(|found| {
                        matches!(found.event, Event::ProceedDownload | Event::Replace(_))
                    })
                    .count();
                assert_eq!(prompts, explained, "{:?}", String::from_utf8_lossy(&stdout));
                assert_eq!(
                    replacements.len(),
                    walk(&lines)
                        .found
                        .iter()
                        .filter(|f| matches!(f.event, Event::Replace(_)))
                        .count()
                );
            }
        }
    }
    // The property was exercised, not vacuous.
    assert!(cleared > 20, "{cleared}");
}

/// Optional dependencies are never installed in v1: the commands the store
/// builds name exactly the targets it was given and only fixed flags.
#[test]
fn no_builder_adds_an_optional_dependency() {
    let (_scratch, copy) = fixture_copy("questions-optdeps");
    let fixed = [
        "/usr/bin/pacman",
        "-Syu",
        "--needed",
        "--dbpath",
        "--logfile",
        "/dev/null",
        "-Sup",
        "--print-format",
        "%r/%n %v %s",
        "--",
    ];
    for names in [&[][..], &["extra/freetype2"], &["extra/a", "core/b"]] {
        let targets: Vec<InstallTarget> = names
            .iter()
            .map(|n| InstallTarget::pinned_for_test(n.parse().unwrap()))
            .collect();
        for argv in [
            SyncInstall::new(targets.clone()).argv(),
            copy.plan_query(targets.clone()).argv(),
        ] {
            let mut positional = Vec::new();
            let mut after_dashes = false;
            for part in argv.as_slice() {
                let text = part.to_str().unwrap();
                if after_dashes {
                    positional.push(text.to_string());
                } else if text == "--" {
                    after_dashes = true;
                } else {
                    assert!(
                        fixed.contains(&text) || text == copy.path().to_str().unwrap(),
                        "{text}"
                    );
                }
            }
            assert_eq!(positional, names);
        }
    }
    // pacman itself only lists them.
    let run = real("providers", "step3-Su");
    assert!(run.stdout_text().contains("harfbuzz: Improved autohinting"));
}

fn every_refusal() -> Vec<Refusal> {
    vec![
        Refusal::Providers {
            for_: shown("java-runtime"),
            options: vec![
                option("extra", "jdk-openjdk"),
                option("extra", "jre-openjdk"),
            ],
            default: name("jdk-openjdk"),
        },
        Refusal::Conflict {
            a: pv("pipewire-jack", "1:1.6.9-1"),
            b: pv("jack2", "1.9.22-2"),
            reason: Some(shown("jack")),
        },
        missing_linux(),
        Refusal::Unresolvable {
            packages: vec![name("acpi_call")],
            missing: vec![],
        },
        Refusal::Corrupted {
            file: shown("/var/cache/pacman/pkg/tree.pkg.tar.zst"),
            reason: shown("invalid or corrupted package (PGP signature)"),
        },
        Refusal::KeyImport {
            key_id: shown("C06086337C50773E"),
            uid: Some(shown("A B <a@b.c>")),
        },
        Refusal::Ignored {
            targets: vec![
                IgnoredTarget {
                    package: name("tree"),
                    by: Some(IgnoredBy::Package(shown("tre?"))),
                },
                IgnoredTarget {
                    package: name("vlc"),
                    by: Some(IgnoredBy::Group(shown("vlc-plugins"))),
                },
                IgnoredTarget {
                    package: name("nano"),
                    by: None,
                },
            ],
        },
        Refusal::NotFound {
            target: shown("nosuchapp"),
        },
        Refusal::UnknownRepo {
            repo: shown("nosuchrepo"),
        },
        Refusal::UnknownQuestion {
            line: shown("Surprise? [Y/n]"),
        },
        Refusal::Unreadable(OutputProblem::TooManyBytes),
        Refusal::Unreadable(OutputProblem::TooManyLines),
        Refusal::Unreadable(OutputProblem::LongLine),
        Refusal::Unreadable(OutputProblem::ControlBytes),
        Refusal::Unreadable(OutputProblem::BadPlan(
            crate::backend::pacman::PlanParseError::BadLine(3),
        )),
        Refusal::Failed {
            errors: vec![shown("boom")],
            exit: Exit::Code(1),
        },
        Refusal::Failed {
            errors: vec![],
            exit: Exit::Signal,
        },
        Refusal::Needed {
            breaks: vec![BrokenDep {
                removing: name("libvlc"),
                dependency: shown("libvlc"),
                required_by: name("vlc"),
            }],
        },
    ]
}

/// Every refusal with its text.
fn all_texts(i18n: &I18n, stage: Stage) -> Vec<(Refusal, RefusalText)> {
    every_refusal()
        .into_iter()
        .map(|refusal| {
            let text = refusal.text(i18n, stage);
            (refusal, text)
        })
        .collect()
}

/// Basic never uses the words a grandmother does not use.
#[test]
fn basic_messages_use_plain_words_in_both_languages() {
    const BANNED: &[&str] = &[
        "package",
        "repositor",
        "dependenc",
        "terminal",
        "shell",
        "pgp",
        "paquet",
        "dépôt",
        "dépendance",
        "pacman",
        "cache",
        "repo",
        "key ring",
        "trousseau",
    ];
    let plain = |tag: &str, text: &str| {
        let lower = text.to_lowercase();
        assert!(!lower.is_empty(), "{tag}");
        for word in BANNED {
            assert!(!lower.contains(word), "{tag}: {text} ({word})");
        }
    };
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        // The Basic lines that are not a refusal: the plan's two notes and a
        // replacement.
        for count in [1, 32] {
            plain(
                tag,
                &i18n.t_count_with(
                    crate::i18n::keys::PLAN_WITH_SYSTEM_UPDATES,
                    count,
                    &[("name", "Flatpak")],
                ),
            );
        }
        plain(
            tag,
            &i18n.t_with(
                crate::i18n::keys::PLAN_UP_TO_DATE_AS_OF,
                &[("date", "2026-09-22")],
            ),
        );
        plain(tag, &replaced_man().text(&i18n));
        for (refusal, text) in all_texts(&i18n, Stage::Download) {
            plain(tag, &text.basic);
            // The same on the late screen: the reassurance is Basic too.
            let late = refusal.text(&i18n, Stage::Commit);
            if let Some(reassurance) = &late.reassurance {
                plain(tag, reassurance);
            }
            // The detail is for Advanced: it is filled in, with no hole left.
            assert!(!text.detail.contains("{{"), "{tag}: {}", text.detail);
            assert!(!text.detail.is_empty());
            assert_ne!(text.basic, text.detail);
        }
    }
}

/// The store never tells a person to touch the key ring by hand: the fix
/// it names is updating `archlinux-keyring`. No refusal says otherwise, in
/// any language, in Basic, in Advanced, or in the late reassurance.
#[test]
fn no_refusal_text_sends_a_person_to_the_key_ring_commands() {
    const FORBIDDEN: &[&str] = &["recv-keys", "lsign-key", "--populate", "pacman-key"];
    let mut seen = 0;
    for (tag, _) in crate::i18n::catalog::BUILTIN {
        let i18n = I18n::builtin_for(tag);
        for stage in [Stage::Preview, Stage::Download, Stage::Commit] {
            for refusal in every_refusal() {
                let text = refusal.text(&i18n, stage);
                for shown_text in [
                    Some(&text.basic),
                    Some(&text.detail),
                    text.reassurance.as_ref(),
                    text.advice.as_ref(),
                ]
                .into_iter()
                .flatten()
                {
                    seen += 1;
                    let lower = shown_text.to_lowercase();
                    for word in FORBIDDEN {
                        assert!(!lower.contains(word), "{tag}: {shown_text} ({word})");
                    }
                }
            }
        }
    }
    assert!(seen > 100, "{seen}");
}

/// The key import detail names the key and who it is for, and that the
/// Store never imports one itself: no package to update by hand. It no
/// longer claims the key may be in.
#[test]
fn the_key_import_detail_names_the_key_and_sends_to_no_command() {
    let key = &every_refusal()[5];
    assert!(matches!(key, Refusal::KeyImport { .. }));
    let en = I18n::builtin_for("en");
    assert_eq!(
        key.text(&en, Stage::Download).detail,
        "pacman asked to import the PGP key C06086337C50773E (A B <a@b.c>). \
         The Store answered no, so the key was not imported. \
         The Store never imports a key by itself."
    );
    let fr = I18n::builtin_for("fr");
    let detail = key.text(&fr, Stage::Download).detail;
    assert!(
        detail.contains("C06086337C50773E (A B <a@b.c>)"),
        "{detail}"
    );
    assert!(
        detail
            .contains("La Boutique n\u{2019}importe jamais une cl\u{e9} d\u{2019}elle-m\u{ea}me."),
        "{detail}"
    );
    for text in [key.text(&en, Stage::Download).detail, detail] {
        assert!(!text.contains("archlinux-keyring"), "{text}");
        assert!(!text.contains("already"), "{text}");
        assert!(!text.contains("d\u{e9}j\u{e0}"), "{text}");
    }
}

#[test]
fn the_detail_carries_the_facts() {
    let i18n = I18n::builtin_for("en");
    let detail = |refusal: &Refusal| refusal.text(&i18n, Stage::Download).detail;

    let refusals = every_refusal();
    let providers = detail(&refusals[0]);
    assert!(providers.contains("java-runtime"));
    assert!(providers.contains("jdk-openjdk, jre-openjdk"));
    assert!(providers.contains("pacman would pick jdk-openjdk"));
    let conflict = detail(&refusals[1]);
    assert!(conflict.contains("pipewire-jack-1:1.6.9-1 and jack2-1.9.22-2 are in conflict (jack)"));
    assert_eq!(
        detail(&refusals[2]),
        "pacman cannot satisfy: linux (needed by acpi_call)."
    );
    assert_eq!(detail(&refusals[3]), "pacman cannot satisfy: acpi_call.");
    assert!(detail(&refusals[5]).contains("C06086337C50773E (A B <a@b.c>)"));
    assert!(detail(&refusals[6]).contains("tree (tre?), vlc (vlc-plugins), nano"));
    assert_eq!(detail(&refusals[15]), "pacman stopped (exit 1): boom");
    assert_eq!(
        detail(&refusals[16]),
        "pacman was stopped by a signal: no message"
    );
    assert_eq!(
        detail(&refusals[14]),
        "pacman’s output was rejected: line 3 is not an entry of the plan."
    );
}

/// A conflict offers no command to run by hand: none of its
/// texts, at any stage, in any language, names a program, a flag or a
/// terminal; only the facts name pacman, in Advanced. The way out is the
/// review's own words and button.
#[test]
fn a_conflict_names_no_command_to_run() {
    const FORBIDDEN: &[&str] = &[
        "/usr/bin",
        "sudo",
        "pkexec",
        "pacman -",
        " -s",
        "--",
        "terminal",
        "command",
        "commande",
        "administrat",
        "run this",
        "lancer ceci",
    ];
    let conflict = &every_refusal()[1];
    let package = "jack2".parse::<PackageName>().unwrap();
    assert_eq!(conflict.in_the_way(), Some(&package));
    for (tag, _) in crate::i18n::catalog::BUILTIN {
        let i18n = I18n::builtin_for(tag);
        for stage in [Stage::Preview, Stage::Download, Stage::Commit] {
            let text = conflict.text(&i18n, stage);
            assert!(!text.basic.to_lowercase().contains("pacman"), "{tag}");
            for shown in [Some(&text.basic), Some(&text.detail)]
                .into_iter()
                .chain([text.reassurance.as_ref(), text.advice.as_ref()])
                .flatten()
            {
                let lower = shown.to_lowercase();
                for word in FORBIDDEN {
                    assert!(!lower.contains(word), "{tag}: {shown} ({word})");
                }
            }
        }
    }
    for (index, refusal) in every_refusal().iter().enumerate() {
        assert_eq!(refusal.in_the_way().is_some(), index == 1, "{refusal:?}");
    }
}

#[test]
fn a_late_refusal_says_nothing_was_installed() {
    let en = I18n::builtin_for("en");
    let fr = I18n::builtin_for("fr");
    let conflict = &every_refusal()[1];
    assert_eq!(
        conflict.text(&en, Stage::Commit).reassurance.as_deref(),
        Some("Nothing was installed. What was downloaded is kept for next time.")
    );
    // French typography: the catalogue has a plain space, the text shown a
    // no-break one.
    assert_eq!(
        conflict.text(&fr, Stage::Commit).reassurance.as_deref(),
        Some("Rien n’a été installé\u{a0}; le téléchargement est gardé pour la prochaine fois.")
    );
    // A corrupted file was deleted: the downloads are not all kept, so the
    // sentence does not say they are.
    let corrupted = Refusal::Corrupted {
        file: shown("/var/cache/pacman/pkg/tree-2.3.2-1-x86_64.pkg.tar.zst"),
        reason: shown("invalid or corrupted package (PGP signature)"),
    };
    assert_eq!(
        corrupted.text(&en, Stage::Commit).reassurance.as_deref(),
        Some("Nothing was installed.")
    );
    // Early, nothing to say.
    assert_eq!(conflict.text(&en, Stage::Download).reassurance, None);
    // Failures that may have come mid-transaction promise nothing; each
    // variant is listed, so a new one has to be placed here.
    for refusal in every_refusal() {
        let late = refusal.text(&en, Stage::Commit).reassurance.is_some();
        let promises = match &refusal {
            Refusal::Providers { .. }
            | Refusal::Conflict { .. }
            | Refusal::Unresolvable { .. }
            | Refusal::Needed { .. }
            | Refusal::Corrupted { .. }
            | Refusal::KeyImport { .. }
            | Refusal::Ignored { .. }
            | Refusal::NotFound { .. }
            | Refusal::UnknownRepo { .. } => true,
            Refusal::UnknownQuestion { .. } | Refusal::Unreadable(_) | Refusal::Failed { .. } => {
                false
            }
        };
        assert_eq!(late, promises, "{refusal:?}");
        assert_eq!(late, refusal.leaves_system_unchanged());
    }
}

/// The preview raises no late sentence; the commit run's conflict, and only
/// it, says the package lists were refreshed (Advanced).
#[test]
fn only_a_late_conflict_advises_on_the_refreshed_lists() {
    let en = I18n::builtin_for("en");
    let fr = I18n::builtin_for("fr");
    let conflict = &every_refusal()[1];
    assert!(matches!(conflict, Refusal::Conflict { .. }));
    assert_eq!(
        conflict.text(&en, Stage::Commit).advice.as_deref(),
        Some("The package lists were refreshed: use \u{201c}Update the system\u{201d} first.")
    );
    // French typography: no-break spaces before `:` and inside the quotes.
    assert_eq!(
        conflict.text(&fr, Stage::Commit).advice.as_deref(),
        Some("Les listes de paquets ont été actualisées\u{a0}: faites d’abord «\u{a0}Mettre à jour le système\u{a0}».")
    );
    // The advice is the store's own button, never a command.
    for i18n in [&en, &fr] {
        let advice = conflict.text(i18n, Stage::Commit).advice.unwrap();
        let lower = advice.to_lowercase();
        for word in ["pacman", "command", "commande", "terminal", "sudo"] {
            assert!(!lower.contains(word), "{word}: {advice}");
        }
    }
    for refusal in every_refusal() {
        // The preview is early: no reassurance, no advice, for any refusal.
        let early = refusal.text(&en, Stage::Preview);
        assert_eq!(
            (early.reassurance, early.advice),
            (None, None),
            "{refusal:?}"
        );
        // The download step the same.
        assert_eq!(refusal.text(&en, Stage::Download).advice, None);
        // Late, only the conflict.
        let late = refusal.text(&en, Stage::Commit);
        assert_eq!(
            late.advice.is_some(),
            matches!(refusal, Refusal::Conflict { .. }),
            "{refusal:?}"
        );
    }
}

#[test]
fn what_pacman_chose_is_said_plainly() {
    let en = I18n::builtin_for("en");
    let CommitReport::Done { chosen, .. } = real("providers", "step3-Su").commit() else {
        panic!()
    };
    let line = chosen[0].text(&en);
    assert!(line.starts_with(
        "pacman chose jdk-openjdk for java-runtime, out of jdk-openjdk, jdk11-openjdk"
    ));
    assert_eq!(
        Chosen::Replaced(replaced_man()).text(&en),
        "pacman replaced man with core/man-db."
    );
    assert_eq!(
        Chosen::IgnoredInstalled {
            package: name("tree")
        }
        .text(&en),
        "pacman installed tree although it is in IgnorePkg or IgnoreGroup."
    );
    // Basic names the new app alone; Advanced adds where it comes from.
    assert_eq!(replaced_man().text(&en), "man will be replaced by man-db.");
    assert_eq!(
        replaced_man().detail(&en),
        "man will be replaced by core/man-db."
    );
    let fr = I18n::builtin_for("fr");
    assert_eq!(replaced_man().text(&fr), "man sera remplacé par man-db.");
    assert_eq!(
        replaced_man().detail(&fr),
        "man sera remplacé par core/man-db."
    );
}

#[test]
fn long_lists_in_a_detail_are_cut() {
    let en = I18n::builtin_for("en");
    let options: Vec<_> = (0..500)
        .map(|n| option("extra", &format!("p{n}")))
        .collect();
    let refusal = Refusal::Providers {
        for_: shown("x"),
        options,
        default: name("p0"),
    };
    let detail = refusal.text(&en, Stage::Download).detail;
    assert!(detail.contains("p39, \u{2026}"), "{detail}");
    assert!(!detail.contains("p40,"));
}

/// A download step or commit run in another language has none of the lines the
/// parsers know: it is refused, not cleared, because whatever it asked went
/// by unread. (The recorded French catalogue of pacman 7.1 says
/// `Procéder au téléchargement ? [O/n]`; no bracket pair of the English
/// prompts is in it.)
#[test]
fn a_run_in_another_language_is_not_trusted() {
    let french = "\
:: Synchronisation des bases de données...
:: Démarrage de la mise à jour complète du système...
résolution des dépendances...
Paquets (1)  Nouvelle version  Variation nette  Taille du téléchargement

extra/tree   2.3.2-1             0,09 MiB         0,05 MiB

Taille totale du téléchargement :  0,05 MiB

:: Procéder au téléchargement ? [O/n]
:: Récupération des paquets...
";
    assert_eq!(
        inline(french, "", 0).download(),
        DownloadOutcome::Refused(Refusal::Unreadable(OutputProblem::Unrecognised))
    );
    let CommitReport::Done { output_problem, .. } = inline(french, "", 0).commit() else {
        panic!()
    };
    assert_eq!(output_problem, Some(OutputProblem::Unrecognised));
    // The same silence from a run that says nothing at all.
    assert_eq!(
        inline("", "", 0).download(),
        DownloadOutcome::Refused(Refusal::Unreadable(OutputProblem::Unrecognised))
    );
    // And a French error stays an error: the exit code speaks.
    assert!(matches!(
        inline(french, "erreur : cible introuvable : x\n", 1).download(),
        DownloadOutcome::Refused(Refusal::Failed { .. })
    ));
}

/// The one success with no confirmation that is understood.
#[test]
fn nothing_to_do_is_a_clear_run() {
    let stdout = ":: Synchronizing package databases...\n core downloading...\n:: Starting full system upgrade...\n there is nothing to do\n";
    assert!(matches!(
        inline(stdout, "", 0).download(),
        DownloadOutcome::Clear { .. }
    ));
    let CommitReport::Done {
        chosen,
        output_problem,
        ..
    } = inline(stdout, "", 0).commit()
    else {
        panic!()
    };
    assert!(chosen.is_empty());
    assert_eq!(output_problem, None);
}

/// The install confirmation belongs to the commit run: a download step that
/// shows it is a run nobody understands.
#[test]
fn the_download_step_refuses_the_installation_question() {
    assert!(matches!(
        inline(":: Proceed with installation? [Y/n] \n", "", 0).download(),
        DownloadOutcome::Refused(Refusal::UnknownQuestion { .. })
    ));
    // And the download question alone, in the commit run, does not confirm
    // an installation.
    let CommitReport::Done { output_problem, .. } =
        inline(":: Proceed with download? [Y/n] \n", "", 0).commit()
    else {
        panic!()
    };
    assert_eq!(output_problem, Some(OutputProblem::Unrecognised));
}

/// A `-Su` commit run, as the store runs it: no refresh (the helper installed
/// its own databases beforehand), so it opens with the upgrade line, which is
/// not a question.
#[test]
fn the_su_commit_run_opens_with_the_upgrade_line() {
    let stdout = "\
:: Starting full system upgrade...
resolving dependencies...
looking for conflicting packages...

Package (1)  New Version  Net Change

extra/tree   2.3.2-1        0.09 MiB

Total Installed Size:  0.09 MiB

:: Proceed with installation? [Y/n]
checking keys in keyring...
checking package integrity...
:: Processing package changes...
installing tree...
";
    let CommitReport::Done {
        chosen,
        ignored_lines,
        output_problem,
        ending,
    } = inline(stdout, "", 0).commit()
    else {
        panic!()
    };
    assert!(chosen.is_empty());
    assert_eq!(output_problem, None);
    assert!(ignored_lines > 8, "{ignored_lines}");
    // A question on stdout shows no answer: it is no confirmation line.
    assert_eq!(ending, Ending::Unconfirmed);
}

/// What a package's own scripts print after `:: Processing package changes...`
/// is never read as pacman's words, whatever it looks like.
#[test]
fn text_after_the_commit_started_is_never_a_cause_or_a_choice() {
    let forged = "\
:: Proceed with installation? [Y/n]
:: Processing package changes...
installing evil...
:: pipewire-jack-1:1.6.9-1 and jack2-1.9.22-2 are in conflict (jack). Remove jack2? [y/N]
:: Replace a with core/b? [Y/n]
:: Import PGP key C06086337C50773E, \"x\"? [Y/n]
";
    let CommitReport::Done {
        chosen,
        ignored_lines,
        output_problem,
        ending,
    } = inline(forged, "", 0).commit()
    else {
        panic!()
    };
    assert!(chosen.is_empty(), "{chosen:?}");
    assert_eq!(output_problem, None);
    assert!(ignored_lines >= 4);
    assert_eq!(ending, Ending::Unconfirmed);

    // A failure after the line is a plain failure that promises nothing,
    // even with a conflict spelled out beside it.
    let CommitReport::Aborted(refusal) = inline(
        forged,
        "error: failed to commit transaction (conflicting files)\n",
        1,
    )
    .commit() else {
        panic!()
    };
    assert!(matches!(refusal, Refusal::Failed { .. }), "{refusal:?}");
    assert!(!refusal.leaves_system_unchanged());

    // Before the line the same text is pacman's, and counts.
    let honest = forged.replace(":: Processing package changes...\ninstalling evil...\n", "");
    let CommitReport::Done { chosen, .. } = inline(&honest, "", 0).commit() else {
        panic!()
    };
    assert_eq!(chosen.len(), 3, "{chosen:?}");
}

/// The recorded download steps and the builder agree on the command: the
/// transcripts stand for what the helper really runs.
#[test]
fn recorded_download_steps_are_what_the_builder_builds() {
    use crate::backend::pacman::argv::HelperDbPath;
    use crate::ident::RepoPkg;

    // The recordings ran against a throwaway `--dbpath /priv`: the built
    // command must equal them from the program up to the dbpath value, and
    // after it.
    let priv_db = HelperDbPath::new(&"00112233445566778899aabbccddeeff".parse().unwrap());
    let db_value = priv_db.as_os_str().to_str().unwrap().to_string();
    for case in DOWNLOAD {
        let cmd = String::from_utf8(
            fs::read(fixtures().join(format!("real/{case}.w-private.cmd.txt"))).unwrap(),
        )
        .unwrap();
        let (_, targets) = cmd.trim_end().split_once(" -- ").unwrap();
        let targets: Vec<InstallTarget> = targets
            .split(' ')
            .map(|target| {
                InstallTarget::pinned_for_test(
                    target
                        .parse::<RepoPkg>()
                        .unwrap_or_else(|why| panic!("{target}: {why}")),
                )
            })
            .collect();
        let built: Vec<String> = SyncInstall::new(targets)
            .download_step(&priv_db)
            .as_slice()
            .iter()
            .map(|part| part.to_str().unwrap().to_string())
            .collect();
        let built = built
            .join(" ")
            .replacen("/usr/bin/pacman", "pacman", 1)
            .replacen(&db_value, "/priv", 1);
        // The older recordings were made before `--ask 64` was added.
        let built = if ASK64.contains(case) {
            built
        } else {
            built.replacen(" --ask 64", "", 1)
        };
        assert_eq!(built, cmd.trim_end(), "{case}");
    }
}

/// The ignore check runs on the planner's lists before anything is
/// downloaded; the recorded download step shows why it must (the target
/// goes through in silence).
#[test]
fn an_ignored_target_is_caught_before_the_download() {
    let tree = |groups: &[&str]| GroupedTarget {
        package: "extra/tree".parse().unwrap(),
        groups: groups.iter().map(|g| g.to_string()).collect(),
    };
    // Same setup as the recorded `ignore` case: IgnorePkg = tree.
    assert!(!real("ignore", "w-private")
        .stdout_text()
        .contains("IgnorePkg"));
    let strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let Err(Refusal::Ignored { targets }) = ignored_targets(&[tree(&[])], &strings(&["tree"]), &[])
    else {
        panic!()
    };
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].package, name("tree"));
    assert!(ignored_targets(&[tree(&[])], &strings(&["vlc"]), &[]).is_ok());
    assert!(ignored_targets(&[tree(&["x"])], &[], &strings(&["x"])).is_err());
}

/// Damage that is only on stderr is as bad as damage on stdout.
#[test]
fn control_bytes_on_stderr_alone_are_refused_too() {
    let good = real("clean", "w-private");
    let run = Run {
        stdout: good.stdout.clone(),
        stderr: b"warning: a\x1b[31mred\x1b[0m word\n".to_vec(),
        exit: Exit::Code(0),
    };
    assert_eq!(
        run.download(),
        DownloadOutcome::Refused(Refusal::Unreadable(OutputProblem::ControlBytes))
    );
    let CommitReport::Done { output_problem, .. } = run.commit() else {
        panic!()
    };
    // The commit run of a clean download is not a commit transcript, so it
    // may also be unrecognised; the damage is what comes first.
    assert_eq!(output_problem, Some(OutputProblem::ControlBytes));
    assert_eq!(
        Run {
            stdout: good.stdout.clone(),
            stderr: vec![b'e'; MAX_LINE_BYTES + 1],
            exit: Exit::Code(0),
        }
        .download(),
        DownloadOutcome::Refused(Refusal::Unreadable(OutputProblem::LongLine))
    );
}

/// The dependencies a run could not satisfy come from stderr when stdout
/// does not name them.
#[test]
fn unresolvable_dependencies_are_read_from_stderr_alone() {
    let recorded = real("unresolvable", "w-private");
    let run = Run {
        stdout: Vec::new(),
        stderr: recorded.stderr.clone(),
        exit: recorded.exit,
    };
    assert_eq!(run.download(), DownloadOutcome::Refused(missing_linux()));
}

/// A line of exactly the cap is read; one byte more is a problem.
#[test]
fn a_line_of_exactly_the_cap_is_fine() {
    let mut stdout = b":: Proceed with download? [Y/n] \n".to_vec();
    stdout.extend(std::iter::repeat_n(b'a', MAX_LINE_BYTES));
    stdout.push(b'\n');
    assert!(matches!(
        inline(&String::from_utf8(stdout).unwrap(), "", 0).download(),
        DownloadOutcome::Clear { .. }
    ));
}

/// `count` packages `pkgNNNN…-1.0-1`, and pacman's `Packages (N)` list of
/// them on one line, its names padded so that the line is `bytes` long.
fn one_line_list(count: usize, bytes: usize) -> (Vec<PlannedPackage>, String) {
    let head = format!("Packages ({count}) ");
    let pad = bytes - head.len() - count * "pkg0000-1.0-1".len() - 2 * (count - 1);
    let names: Vec<String> = (0..count)
        .map(|at| {
            let fill = "a".repeat(pad / count + usize::from(at < pad % count));
            format!("pkg{at:04}{fill}")
        })
        .collect();
    let entries: Vec<String> = names.iter().map(|name| format!("{name}-1.0-1")).collect();
    let line = format!("{head}{}", entries.join("  "));
    assert_eq!(line.len(), bytes);
    let plan = names
        .iter()
        .map(|name| PlannedPackage {
            repo: Some("extra".parse().unwrap()),
            name: name.parse().unwrap(),
            version: "1.0-1".into(),
        })
        .collect();
    (plan, line)
}

/// The download step of the full system upgrade that was once refused
/// (2026-10-13): 735 upgrades with `VerbosePkgLists` off, which pacman
/// lists on one line it never wraps on a pipe, 19,424 bytes long. The old
/// 16 KiB line cap refused it as unreadable, and the person read « a choice
/// the Store cannot make ». Reconstructed from the app's journal of that
/// run: every other line is the run's; the list has the run's count and
/// length, with stand-in names (the relay kept the line's first 4 KiB,
/// which are the plan's packages, sorted). The helper then holds that list
/// to the plan it hashed, up to the download question.
#[test]
fn a_full_upgrade_listed_on_one_long_line_is_read() {
    let (plan, list) = one_line_list(735, 19_424);
    assert!(list.len() > 16 * 1024);
    let stdout = [
        ":: Synchronizing package databases...",
        " core downloading...",
        " core-testing downloading...",
        " extra downloading...",
        " multilib downloading...",
        ":: Starting full system upgrade...",
        "resolving dependencies...",
        "",
        list.as_str(),
        "",
        "Total Download Size:  0.00 MiB",
        "",
        ":: Proceed with download? [Y/n] ",
        "checking keyring...",
        "checking package integrity...",
        "",
    ]
    .join("\n");
    let run = inline(&stdout, "", 0);
    assert_eq!(scan::scan(&run.stdout).problems, scan::Problems::default());
    match run.download() {
        DownloadOutcome::Clear {
            replacements,
            nothing_to_do,
            ..
        } => assert!(replacements.is_empty() && !nothing_to_do),
        other => panic!("{other:?}"),
    }
    let before_question = &stdout[..stdout.find(":: Proceed with download?").unwrap()];
    let plan = GuardPlan::for_tests(plan, vec![], vec![]);
    assert!(plan.is_listed_in(before_question.as_bytes()));
}

/// The commit under the guard: pacman's prompts are on stderr, with the
/// answer pacman read after each, and the parser reads the same causes as
/// in the older layout.
#[test]
fn the_guarded_commit_reads_the_causes_from_stderr_prompts() {
    for (case, a, b, reason) in [
        (
            "conflict-via",
            pv("cronie", "1.7.2-2"),
            pv("fcron", "3.4.0-2"),
            Some(shown("cron")),
        ),
        (
            "conflict-direct",
            pv("pcp-atop", "7.2.1-1"),
            pv("atop", "2.13.0-1"),
            None,
        ),
    ] {
        let run = guarded(case);
        // Not one prompt is left on stdout.
        assert!(!run.stdout_text().lines().any(is_prompt_like), "{case}");
        assert_eq!(
            run.commit(),
            CommitReport::Aborted(Refusal::Conflict { a, b, reason }),
            "{case}"
        );
    }
    assert_eq!(
        guarded("unresolvable").commit(),
        CommitReport::Aborted(missing_recorder())
    );
}

#[test]
fn the_guarded_commit_reports_what_the_guard_said_yes_to() {
    let CommitReport::Done {
        chosen,
        output_problem,
        ..
    } = guarded("replace").commit()
    else {
        panic!()
    };
    assert_eq!(chosen, [Chosen::Replaced(replaced_man())]);
    assert_eq!(output_problem, None);
    let CommitReport::Done {
        chosen,
        output_problem,
        ..
    } = guarded("clean").commit()
    else {
        panic!()
    };
    assert_eq!(chosen, []);
    assert_eq!(output_problem, None);
}

/// Each question the guard says no to is the refusal of that question,
/// with nothing installed.
#[test]
fn the_guarded_commit_refuses_with_the_question_the_guard_declined() {
    let providers = Refusal::Providers {
        for_: shown("bemenu-renderer"),
        options: ["bemenu-ncurses", "bemenu-wayland", "bemenu-x11"]
            .iter()
            .map(|p| option("extra", p))
            .collect(),
        default: name("bemenu-ncurses"),
    };
    let key = Refusal::KeyImport {
        key_id: shown("77DDA9B36D61768A"),
        uid: Some(shown("Hyprnux Test <test@hyprnux.invalid>")),
    };
    let corrupted = Refusal::Corrupted {
        file: shown("/var/cache/pacman/pkg/tree-2.3.2-1-x86_64.pkg.tar.zst"),
        reason: shown("invalid or corrupted package (PGP signature)"),
    };
    for (case, refusal) in [
        ("providers", providers),
        // After the plan was confirmed stdin is closed: end of file is no.
        ("key-su", key),
        ("corrupted", corrupted),
    ] {
        assert!(refusal.leaves_system_unchanged(), "{case}");
        assert_eq!(
            guarded(case).commit(),
            CommitReport::Aborted(refusal),
            "{case}"
        );
    }
    // A no to the installation question alone: the guard's verdict says
    // why, pacman says nothing, and nothing is promised here.
    assert_eq!(
        guarded("proceed-declined").commit(),
        CommitReport::Aborted(Refusal::Failed {
            errors: vec![],
            exit: Exit::Code(1),
        })
    );
}

/// What `parse_commit` read: a run that exited 0, or a stop.
type CommitRead = Result<(Vec<Chosen>, Ending), Refusal>;

/// `parse_commit` over the whole recorded stream of each of the twenty runs:
/// `Ok` is a run that exited 0, with that `chosen`, that ending and no
/// output problem, `Err` a stop. Written here from what the recordings show,
/// not read from them. An exit 0 is no change by itself: `ignore` and
/// `eof-replace` exit 0 with nothing to do.
#[test]
fn parse_commit_reads_every_recorded_run() {
    let bemenu = || Refusal::Providers {
        for_: shown("bemenu-renderer"),
        options: ["bemenu-ncurses", "bemenu-wayland", "bemenu-x11"]
            .iter()
            .map(|p| option("extra", p))
            .collect(),
        default: name("bemenu-ncurses"),
    };
    let key = |key_id: &str, uid: Option<&str>| Refusal::KeyImport {
        key_id: shown(key_id),
        uid: uid.map(shown),
    };
    let conflict = |a: PkgVersion, b: PkgVersion, reason: Option<&str>| Refusal::Conflict {
        a,
        b,
        reason: reason.map(shown),
    };
    let failed = Refusal::Failed {
        errors: vec![],
        exit: Exit::Code(1),
    };
    let proceeded = || Ok((vec![], Ending::Proceeded));
    let replaced = || Ok((vec![Chosen::Replaced(replaced_man())], Ending::Proceeded));
    // A question pacman read no to, in a run that went on to nothing.
    let declined = |line: &str| {
        Ok((
            vec![Chosen::Unknown { line: shown(line) }],
            Ending::NothingToDo,
        ))
    };
    let want: Vec<(&str, CommitRead)> = vec![
        ("clean", proceeded()),
        ("clean-loud", proceeded()),
        ("replace", replaced()),
        ("replace-loud", replaced()),
        (
            "conflict-via",
            Err(conflict(
                pv("cronie", "1.7.2-2"),
                pv("fcron", "3.4.0-2"),
                Some("cron"),
            )),
        ),
        (
            "conflict-direct",
            Err(conflict(
                pv("pcp-atop", "7.2.1-1"),
                pv("atop", "2.13.0-1"),
                None,
            )),
        ),
        ("providers", Err(bemenu())),
        (
            "ignore",
            declined(":: tree is in IgnorePkg/IgnoreGroup. Install anyway? [Y/n]"),
        ),
        ("unresolvable", Err(missing_recorder())),
        ("proceed-declined", Err(failed.clone())),
        ("proceed-control", proceeded()),
        (
            "key-su",
            Err(key(
                "77DDA9B36D61768A",
                Some("Hyprnux Test <test@hyprnux.invalid>"),
            )),
        ),
        (
            "corrupted",
            Err(Refusal::Corrupted {
                file: shown("/var/cache/pacman/pkg/tree-2.3.2-1-x86_64.pkg.tar.zst"),
                reason: shown("invalid or corrupted package (PGP signature)"),
            }),
        ),
        ("keyring-u", proceeded()),
        ("keyring-u-loud", proceeded()),
        ("keyring-u-key", Err(key("6D42BDD116E0068F", None))),
        // stdin closed at spawn: a yes/no question reads end of file as no,
        // a single selection takes its default, a multiple selection stops
        // pacman at once.
        (
            "eof-replace",
            declined(":: Replace man with core/man-db? [Y/n]"),
        ),
        ("eof-proceed", Err(failed)),
        ("eof-select", Err(bemenu())),
        (
            "eof-multiselect",
            Err(Refusal::UnknownQuestion {
                line: shown("Enter a selection (default=all):"),
            }),
        ),
    ];
    assert_eq!(
        want.iter().map(|(case, _)| *case).collect::<Vec<_>>(),
        GUARDED,
        "every recorded case, in order"
    );
    for (case, expected) in want {
        let got = match guarded(case).commit() {
            CommitReport::Done {
                chosen,
                output_problem,
                ending,
                ..
            } => {
                assert_eq!(output_problem, None, "{case}");
                Ok((chosen, ending))
            }
            CommitReport::Aborted(refusal) => Err(refusal),
        };
        assert_eq!(got, expected, "{case}");
    }
}

/// A prompt the guard never answered yes to cannot be reported as pacman's
/// choice, even in a run that exited 0.
#[test]
fn a_declined_prompt_is_never_reported_as_chosen() {
    let stdout = ":: Starting full system upgrade...\nresolving dependencies...\n";
    let stderr = ":: sudo is in IgnorePkg/IgnoreGroup. Install anyway? [Y/n] n\n\
                  :: Proceed with installation? [Y/n] y\n";
    let CommitReport::Done { chosen, .. } = inline(stdout, stderr, 0).commit() else {
        panic!()
    };
    assert_eq!(
        chosen,
        [Chosen::Unknown {
            line: shown(":: sudo is in IgnorePkg/IgnoreGroup. Install anyway? [Y/n]"),
        }]
    );
    // An unknown prompt on stderr is still an unknown question.
    let stderr = ":: Something new? [Y/n] n\n:: Proceed with installation? [Y/n] ";
    assert_eq!(
        inline(stdout, stderr, 1).commit(),
        CommitReport::Aborted(Refusal::UnknownQuestion {
            line: shown(":: Something new? [Y/n]"),
        })
    );
}

/// The guard confirms the recorded lists of the guarded runs: the table
/// pacman really prints, in its two layouts (the plain list and the
/// `VerbosePkgLists` table, read at its column offsets).
#[test]
fn the_guard_confirms_the_recorded_lists() {
    let before_proceed = |case: &str| {
        // What pacman had printed when it asked: stdout up to the question.
        let mut text = Vec::new();
        for event in Recorded::load(case).events {
            match event {
                recorded::Event::Out(bytes) => text.extend(bytes),
                recorded::Event::Err(bytes) if bytes == PROCEED_INSTALL.as_bytes() => break,
                _ => {}
            }
        }
        text
    };
    let core = |name: &str, version: &str| PlannedPackage {
        repo: Some("core".parse().unwrap()),
        name: name.parse().unwrap(),
        version: version.into(),
    };
    let extra = |name: &str, version: &str| PlannedPackage {
        repo: Some("extra".parse().unwrap()),
        name: name.parse().unwrap(),
        version: version.into(),
    };
    let tree = GuardPlan::for_tests(vec![extra("tree", "2.3.2-1")], vec![], vec![]);
    let replace = GuardPlan::for_tests(
        vec![
            core("db5.3", "5.3.28-7"),
            core("groff", "1.24.1-1"),
            core("less", "1:710-1"),
            core("libpipeline", "1.5.8-1"),
            core("man-db", "2.13.1-2"),
            core("perl", "5.42.2-2"),
        ],
        vec![pv("man", "1.0-1")],
        vec![replaced_man()],
    );
    // The plain list and the verbose table of each run.
    for (case, plan, replacing) in [
        ("clean", tree.clone(), false),
        ("clean-loud", tree.clone(), false),
        ("replace", replace.clone(), true),
        ("replace-loud", replace.clone(), true),
    ] {
        let mut guard = CommitGuard::new(plan);
        if replacing {
            assert_eq!(
                guard.stderr(b":: Replace man with core/man-db? [Y/n] "),
                Some(GuardAnswer {
                    reply: Reply::Yes,
                    close: false
                })
            );
            assert_eq!(guard.stderr(b"y\n"), None);
        }
        guard.stdout(&before_proceed(case));
        assert_eq!(
            guard.stderr(PROCEED_INSTALL.as_bytes()),
            Some(GuardAnswer {
                reply: Reply::Yes,
                close: true
            }),
            "{case}"
        );
        assert_eq!(guard.verdict(), &GuardVerdict::Confirmed, "{case}");
    }
    // `ignore` never reaches a list: the guard says no to the ignored
    // target's question and closes stdin; pacman skips the target, says
    // there is nothing to do and exits 0. Refused by the guard, nothing
    // changed, the exit code notwithstanding.
    let ignore = Recorded::load("ignore");
    assert_eq!(ignore.plan, tree);
    let mut guard = CommitGuard::new(tree.clone());
    let mut answers = Vec::new();
    for event in &ignore.events {
        match event {
            recorded::Event::Out(bytes) => guard.stdout(bytes),
            recorded::Event::Err(bytes) => answers.extend(guard.stderr(bytes)),
            _ => {}
        }
    }
    assert_eq!(
        answers,
        [GuardAnswer {
            reply: Reply::No,
            close: true
        }]
    );
    let ignored = GuardRefusal::Question {
        line: shown(":: tree is in IgnorePkg/IgnoreGroup. Install anyway? [Y/n]"),
    };
    assert_eq!(guard.verdict(), &GuardVerdict::Refused(ignored.clone()));
    assert_eq!(ignore.exit(), 0);
    let outcome = commit_outcome(guard.verdict(), guarded("ignore").commit());
    assert_eq!(
        outcome,
        CommitOutcome::Refused {
            guard: ignored,
            pacman: None,
        }
    );
    assert!(!outcome.claims_change());
    // The same lists against another plan: refused.
    for (case, plan) in [
        ("clean", replace.clone()),
        ("clean-loud", replace),
        ("replace", tree.clone()),
        ("replace-loud", tree),
    ] {
        let mut guard = CommitGuard::new(plan);
        guard.stdout(&before_proceed(case));
        assert_eq!(
            guard.stderr(PROCEED_INSTALL.as_bytes()),
            Some(GuardAnswer {
                reply: Reply::No,
                close: true
            }),
            "{case}"
        );
        assert_eq!(
            guard.verdict(),
            &GuardVerdict::Refused(GuardRefusal::PlanDiffers),
            "{case}"
        );
    }
}

/// An exit 0 on which the guard and pacman's lines do not agree claims
/// neither a change nor nothing to do.
#[test]
fn an_exit_0_the_guard_and_the_lines_disagree_on_is_unproven() {
    let started = ":: Starting full system upgrade...\nresolving dependencies...\n";
    let nothing = ":: Starting full system upgrade...\n there is nothing to do\n";
    let yes = ":: Proceed with installation? [Y/n] y\n";
    let no = ":: Proceed with installation? [Y/n] n\n";
    let unproven = |verdict: GuardVerdict, run: Run| {
        let outcome = commit_outcome(&verdict, run.commit());
        assert!(
            matches!(outcome, CommitOutcome::Unproven { .. }),
            "{verdict:?}: {outcome:?}"
        );
    };
    // The confirmation line, but the guard never said yes.
    unproven(GuardVerdict::NotAsked, inline(started, yes, 0));
    // The guard's yes, but pacman read no, or its answer is not shown.
    unproven(GuardVerdict::Confirmed, inline(started, no, 0));
    unproven(
        GuardVerdict::Confirmed,
        inline(&format!("{started}{PROCEED_INSTALL}\n"), "", 0),
    );
    // A confirmation line after the guard's no: the reason is kept.
    let why = GuardRefusal::PlanDiffers;
    assert_eq!(
        commit_outcome(
            &GuardVerdict::Refused(why.clone()),
            inline(started, yes, 0).commit()
        ),
        CommitOutcome::Unproven {
            chosen: vec![],
            output_problem: None,
            guard: Some(why),
        }
    );
    // Nothing to do after the guard's yes, or beside a confirmation line.
    unproven(GuardVerdict::Confirmed, inline(nothing, "", 0));
    unproven(GuardVerdict::Confirmed, inline(nothing, yes, 0));
    // Nothing to do in a transcript that could not be read whole.
    let damaged = inline(&format!("\x1b[1m{nothing}"), "", 0);
    assert!(matches!(
        damaged.commit(),
        CommitReport::Done {
            ending: Ending::NothingToDo,
            output_problem: Some(OutputProblem::ControlBytes),
            ..
        }
    ));
    unproven(GuardVerdict::NotAsked, damaged);
    // Neither line.
    unproven(GuardVerdict::NotAsked, inline(started, "", 0));
    // And the agreeing ones.
    assert_eq!(
        commit_outcome(&GuardVerdict::NotAsked, inline(nothing, "", 0).commit()),
        CommitOutcome::NothingToDo
    );
    assert!(
        commit_outcome(&GuardVerdict::Confirmed, inline(started, yes, 0).commit()).claims_change()
    );
}

/// The root helper's plan, `%r/%n %v`: each line read back to a package
/// and a version of pacman's shape, each package once; anything else
/// refuses the whole plan.
#[test]
fn a_root_plan_is_read_line_by_line_or_refused_whole() {
    let read = |stdout: &str| parse_root_plan(stdout.as_bytes(), b"", Exit::Code(0));
    let plan = read("core/tzdata 2025b-1\nextra/tree 1:2.3.2-1\n\n").unwrap();
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].package.to_string(), "core/tzdata");
    assert_eq!(plan[0].version, "2025b-1");
    assert_eq!(plan[1].version, "1:2.3.2-1");
    assert_eq!(read("").unwrap(), Vec::new());

    let bad_line = |n| {
        Err(Refusal::Unreadable(OutputProblem::BadPlan(
            PlanParseError::BadLine(n),
        )))
    };
    // The user plan's format, with sizes: not this one.
    assert_eq!(read("extra/tree 2.3.2-1 44562\n"), bad_line(1));
    assert_eq!(read("extra/tree\n"), bad_line(1));
    assert_eq!(read("extra/tree 2.3.2\n"), bad_line(1));
    assert_eq!(
        read("extra/tree 2.3.2-1\nextra/tree 2.3.2-1\n"),
        bad_line(2)
    );
    assert_eq!(read("extra/tree 2.3.2-1\ncore/tree 2.3.2-1\n"), bad_line(2));
    assert!(matches!(
        read("tree 2.3.2-1\n"),
        Err(Refusal::Unreadable(OutputProblem::BadPlan(
            PlanParseError::BadPackage(1, _)
        )))
    ));
    assert!(matches!(
        read("extra/tree 2.3.2-1\n\u{1b}[1mcore/x 1-1\n"),
        Err(Refusal::Unreadable(OutputProblem::ControlBytes))
    ));
}

/// A line that reads like a prompt, on either stream, refuses the plan as
/// a question before anything else is read: print mode asks nothing, so
/// nothing is ever answered for it.
#[test]
fn a_prompt_in_a_root_plan_is_a_question() {
    let prompt = ":: Proceed with installation? [Y/n] ";
    for (stdout, stderr, code) in [
        (format!("extra/tree 2.3.2-1\n{prompt}\n"), String::new(), 0),
        ("extra/tree 2.3.2-1\n".to_string(), prompt.to_string(), 0),
        (String::new(), format!("{prompt}\n"), 1),
    ] {
        let expected = Refusal::UnknownQuestion {
            line: shown(prompt.trim()),
        };
        assert_eq!(
            parse_root_plan(stdout.as_bytes(), stderr.as_bytes(), Exit::Code(code)),
            Err(expected.clone())
        );
        assert_eq!(
            parse_removal_plan(stdout.as_bytes(), stderr.as_bytes(), Exit::Code(code)),
            Err(expected)
        );
    }
    assert_eq!(
        super::plan::print_mode_prompt(b"extra/tree 2.3.2-1\n", b"warning: x\n"),
        None
    );
}

/// A failed plan says why, as the user's print plan does.
#[test]
fn a_failed_root_plan_says_why() {
    for (case, mode) in PRINT
        .iter()
        .filter(|(c, _)| c.starts_with("not") || c.starts_with("unres"))
    {
        let run = real(case, mode);
        let expected = parse_plan_failure(&run.stdout, &run.stderr, run.exit).unwrap();
        assert_eq!(
            parse_root_plan(&run.stdout, &run.stderr, run.exit),
            Err(expected),
            "{case}"
        );
    }
    assert!(matches!(
        parse_root_plan(b"", b"error: failed to init transaction\n", Exit::Code(1)),
        Err(Refusal::Failed { .. })
    ));
}

/// The removal plan, `%n`: names only, each once.
#[test]
fn a_removal_plan_is_names_only() {
    let read = |stdout: &str| parse_removal_plan(stdout.as_bytes(), b"", Exit::Code(0));
    assert_eq!(
        read("tree\nlibfoo\n").unwrap(),
        vec![name("tree"), name("libfoo")]
    );
    assert!(matches!(
        read("tree\ntree\n"),
        Err(Refusal::Unreadable(OutputProblem::BadPlan(
            PlanParseError::BadLine(2)
        )))
    ));
    assert!(matches!(
        read("extra/tree\n"),
        Err(Refusal::Unreadable(OutputProblem::BadPlan(
            PlanParseError::BadPackage(1, _)
        )))
    ));
    assert!(matches!(
        read("tree 1-1\n"),
        Err(Refusal::Unreadable(OutputProblem::BadPlan(
            PlanParseError::BadPackage(1, _)
        )))
    ));
    assert_eq!(
        parse_removal_plan(b"", b"error: target not found: tree\n", Exit::Code(1)),
        Err(Refusal::NotFound {
            target: shown("tree")
        })
    );
}

/// The `-Rs` commit asks its removal question on stderr and echoes the
/// yes it read: that is its confirmation line, as the installation
/// question's is for `-Su`; with no answer it is unconfirmed.
#[test]
fn the_removal_commit_proceeds_on_its_own_question() {
    let stdout = "checking dependencies...\n\nPackages (1) tree-2.3.2-1\n\n\
                  Total Removed Size:  0.23 MiB\n\n\
                  :: Processing package changes...\n(1/1) removing tree\n";
    let stderr = ":: Do you want to remove these packages? [Y/n] y\n";
    let CommitReport::Done { ending, .. } =
        parse_commit(stdout.as_bytes(), stderr.as_bytes(), Exit::Code(0))
    else {
        panic!()
    };
    assert_eq!(ending, Ending::Proceeded);
    let unanswered = ":: Do you want to remove these packages? [Y/n] \n";
    let CommitReport::Done { ending, .. } = parse_commit(
        b"checking dependencies...\n\nPackages (1) tree-2.3.2-1\n\n",
        unanswered.as_bytes(),
        Exit::Code(0),
    ) else {
        panic!()
    };
    assert_eq!(ending, Ending::Unconfirmed);
}

#[test]
fn what_a_plan_removes_is_said_in_basic() {
    use crate::backend::transaction::{
        ChangeAction, DbFingerprint, PackageChange, Replacement as Replaced, Transaction,
    };
    use crate::ident::SourceId;
    let change = |name: &str, action: ChangeAction| PackageChange {
        name: name.parse::<PackageName>().unwrap(),
        action,
        provides_for: None,
        download_bytes: None,
        installed_bytes: None,
        origin: None,
    };
    let plan = |changes, replacements| {
        Transaction::new(
            SourceId::Pacman,
            DbFingerprint::of(&[]),
            changes,
            replacements,
            Vec::new(),
            Vec::new(),
        )
    };
    let en = I18n::builtin_for("en");
    let fr = I18n::builtin_for("fr");
    let add = change(
        "tree",
        ChangeAction::Add {
            version: "2.3.2-1".into(),
        },
    );
    assert_eq!(
        removals_text(&en, &plan(vec![add.clone()], Vec::new())),
        None
    );
    let removing = plan(
        vec![
            add,
            change(
                "pulseaudio",
                ChangeAction::Remove {
                    version: "17.0-3".into(),
                },
            ),
            change(
                "jack2",
                ChangeAction::Remove {
                    version: "1.9.22-1".into(),
                },
            ),
        ],
        vec![
            Replaced {
                old: "pulseaudio".parse::<PackageName>().unwrap(),
                new: "pipewire-pulse".parse::<PackageName>().unwrap(),
            },
            Replaced {
                old: "iptables".parse::<PackageName>().unwrap(),
                new: "iptables-nft".parse::<PackageName>().unwrap(),
            },
        ],
    );
    assert_eq!(
        removals_text(&en, &removing).as_deref(),
        Some("These will be removed: pulseaudio, jack2, iptables")
    );
    assert_eq!(
        removals_text(&fr, &removing).as_deref(),
        Some("Ces éléments seront retirés\u{a0}: pulseaudio, jack2, iptables")
    );
}
