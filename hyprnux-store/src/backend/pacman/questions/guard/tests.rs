//! The commit guard against what pacman 7.1 writes without `--noconfirm`
//! (`src/pacman/util.c`, `src/pacman/sync.c`), C locale, colours off,
//! stdout not a terminal (no wrapping).

use super::*;
use crate::ident::RepoPkg;

fn install(repo: Option<&str>, name: &str, version: &str) -> PlannedPackage {
    PlannedPackage {
        repo: repo.map(|repo| repo.parse().unwrap()),
        name: name.parse().unwrap(),
        version: version.to_string(),
    }
}

fn removal(name: &str, version: &str) -> PkgVersion {
    PkgVersion {
        name: name.parse().unwrap(),
        version: ShownText::new(version),
    }
}

fn replacement(old: &str, new: &str) -> Replacement {
    Replacement {
        old: old.parse().unwrap(),
        new: new.parse::<RepoPkg>().unwrap(),
    }
}

/// Two upgrades from `core`.
fn upgrade_plan() -> GuardPlan {
    GuardPlan::for_tests(
        vec![
            install(Some("core"), "bash", "5.2.037-2"),
            install(Some("core"), "glibc", "2.41+r10-1"),
        ],
        vec![],
        vec![],
    )
}

/// What `_display_targets` prints in list layout: a blank line, the list,
/// a blank line, the totals; then `sync_prepare_execute` adds a blank line.
fn listed(entries: &[&str]) -> String {
    format!(
        ":: Starting full system upgrade...\nresolving dependencies...\n\
         looking for conflicting packages...\n\nPackages ({}) {}\n\n\
         Total Installed Size:  12.34 MiB\nNet Upgrade Size:       0.10 MiB\n\n",
        entries.len(),
        entries.join("  ")
    )
}

/// What `table_display` prints for `VerbosePkgLists`: cells padded to
/// their column's width, two spaces apart, a column with no data left
/// out; the header and names left-aligned, the sizes right-aligned. A row
/// is `[name, old, new, net, download]`.
fn table(rows: &[[&str; 5]]) -> String {
    let header = [
        format!("Package ({})", rows.len()),
        "Old Version".into(),
        "New Version".into(),
        "Net Change".into(),
        "Download Size".into(),
    ];
    let has_data: Vec<bool> = (0..5)
        .map(|col| rows.iter().any(|row| !row[col].is_empty()))
        .collect();
    let widths: Vec<usize> = (0..5)
        .map(|col| {
            rows.iter()
                .map(|row| row[col].len())
                .chain([header[col].len()])
                .max()
                .unwrap()
        })
        .collect();
    let line = |cells: [&str; 5], title: bool| -> String {
        let shown: Vec<String> = (0..5)
            .filter(|&col| has_data[col])
            .map(|col| {
                let width = widths[col];
                if !title && col >= 3 {
                    format!("{:>width$}", cells[col])
                } else {
                    format!("{:<width$}", cells[col])
                }
            })
            .collect();
        shown.join("  ") + "\n"
    };
    let header_cells = [
        header[0].as_str(),
        &header[1],
        &header[2],
        &header[3],
        &header[4],
    ];
    let mut out =
        String::from("resolving dependencies...\nlooking for conflicting packages...\n\n");
    out += &line(header_cells, true);
    out += "\n";
    for row in rows {
        out += &line(*row, false);
    }
    out += "\nTotal Installed Size:  12.34 MiB\nNet Upgrade Size:       0.11 MiB\n\n";
    out
}

fn yes_and_close() -> Option<GuardAnswer> {
    Some(GuardAnswer {
        reply: Reply::Yes,
        close: true,
    })
}

fn no_and_close() -> Option<GuardAnswer> {
    Some(GuardAnswer {
        reply: Reply::No,
        close: true,
    })
}

/// Feeds `stdout`, then asks the installation question.
fn proceed(plan: GuardPlan, stdout: &str) -> (Option<GuardAnswer>, GuardVerdict) {
    let mut guard = CommitGuard::new(plan);
    guard.stdout(stdout.as_bytes());
    let answer = guard.stderr(PROCEED_INSTALL.as_bytes());
    (answer, guard.verdict().clone())
}

fn refused_plan(plan: GuardPlan, stdout: &str) {
    assert_eq!(
        proceed(plan, stdout),
        (
            no_and_close(),
            GuardVerdict::Refused(GuardRefusal::PlanDiffers)
        ),
        "{stdout}"
    );
}

#[test]
fn the_answers_are_one_letter_lines_never_an_empty_one() {
    assert_eq!(Reply::Yes.bytes(), b"y\n");
    assert_eq!(Reply::No.bytes(), b"n\n");
    assert_eq!(
        PROCEED_INSTALL, ":: Proceed with installation? [Y/n] ",
        "sync_prepare_execute: yesno(_(\"Proceed with installation?\"))"
    );
}

#[test]
fn the_confirmed_list_gets_yes_and_stdin_closes() {
    for stdout in [
        listed(&["bash-5.2.037-2", "glibc-2.41+r10-1"]),
        // pacman sorts by name; the guard does not rely on the order.
        listed(&["glibc-2.41+r10-1", "bash-5.2.037-2"]),
        table(&[
            ["core/bash", "5.2.037-1", "5.2.037-2", "0.01 MiB", ""],
            ["core/glibc", "2.41+r9-1", "2.41+r10-1", "0.10 MiB", ""],
        ]),
        // With the download column (a package not in the cache).
        table(&[
            [
                "core/bash",
                "5.2.037-1",
                "5.2.037-2",
                "0.01 MiB",
                "1.80 MiB",
            ],
            ["core/glibc", "2.41+r9-1", "2.41+r10-1", "0.10 MiB", ""],
        ]),
    ] {
        assert_eq!(
            proceed(upgrade_plan(), &stdout),
            (yes_and_close(), GuardVerdict::Confirmed),
            "{stdout}"
        );
    }
}

/// A full system upgrade lists every package on one line, which pacman
/// never wraps on a pipe: 735 upgrades made 19,424 bytes, past
/// the 16 KiB the scanner once read whole, so the guard said no to the very
/// plan the person confirmed. Read whole, it gets yes.
#[test]
fn a_full_upgrade_listed_on_one_long_line_gets_yes() {
    let names: Vec<String> = (0..735)
        .map(|at| format!("upgraded-package-{at:03}"))
        .collect();
    let plan = GuardPlan::for_tests(
        names
            .iter()
            .map(|name| install(Some("extra"), name, "26.04-1"))
            .collect(),
        vec![],
        vec![],
    );
    let entries: Vec<String> = names.iter().map(|name| format!("{name}-26.04-1")).collect();
    let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
    let stdout = listed(&entries);
    assert!(stdout.lines().any(|line| line.len() > 16 * 1024));
    assert_eq!(
        proceed(plan, &stdout),
        (yes_and_close(), GuardVerdict::Confirmed)
    );
}

#[test]
fn any_difference_from_the_plan_gets_no() {
    for stdout in [
        // A package more, one fewer, another version.
        listed(&["bash-5.2.037-2", "glibc-2.41+r10-1", "evil-1-1"]),
        listed(&["bash-5.2.037-2"]),
        listed(&["bash-5.2.037-2", "glibc-2.41+r11-1"]),
        // The same number of packages, one swapped for another.
        listed(&["bash-5.2.037-2", "evil-1-1"]),
        // The same package twice.
        listed(&["bash-5.2.037-2", "bash-5.2.037-2"]),
        // A removal nobody confirmed.
        listed(&["bash-5.2.037-2", "glibc-2.41+r10-1", "sudo-1.9-1 [removal]"]),
        // The count does not match the list.
        listed(&["bash-5.2.037-2", "glibc-2.41+r10-1"]).replace("Packages (2)", "Packages (3)"),
        // Another repository (the table shows it).
        table(&[
            ["core/bash", "5.2.037-1", "5.2.037-2", "0.01 MiB", ""],
            ["evil/glibc", "2.41+r9-1", "2.41+r10-1", "0.10 MiB", ""],
        ]),
        // No repository where the plan has one.
        table(&[
            ["bash", "5.2.037-1", "5.2.037-2", "0.01 MiB", ""],
            ["core/glibc", "2.41+r9-1", "2.41+r10-1", "0.10 MiB", ""],
        ]),
        // Another version (the table).
        table(&[
            ["core/bash", "5.2.037-1", "5.2.037-2", "0.01 MiB", ""],
            ["core/glibc", "2.41+r9-1", "2.41+r11-1", "0.10 MiB", ""],
        ]),
        // A row that is a removal of a planned install.
        table(&[
            ["bash", "5.2.037-2", "", "-0.01 MiB", ""],
            ["core/glibc", "2.41+r9-1", "2.41+r10-1", "0.10 MiB", ""],
        ]),
        // No list at all.
        "resolving dependencies...\n\n".to_string(),
        "".to_string(),
    ] {
        refused_plan(upgrade_plan(), &stdout);
    }
}

#[test]
fn the_list_must_be_the_last_thing_before_the_question() {
    let good = listed(&["bash-5.2.037-2", "glibc-2.41+r10-1"]);
    for stdout in [
        // Two lists.
        format!("{good}{good}"),
        // Text after the totals.
        format!("{good}:: something else\n"),
        // An escape sequence anywhere: the scanner's problems refuse it.
        format!("\x1b[1m{good}"),
        // A list wrapped onto a line that is not indented.
        good.replace("  glibc", "\nglibc"),
    ] {
        refused_plan(upgrade_plan(), &stdout);
    }
    // Too much stdout to keep: the list may have been cut away.
    let mut guard = CommitGuard::new(upgrade_plan());
    guard.stdout(&vec![b'x'; MAX_STREAM_BYTES]);
    guard.stdout(good.as_bytes());
    assert_eq!(guard.stderr(PROCEED_INSTALL.as_bytes()), no_and_close());
    assert_eq!(
        guard.verdict(),
        &GuardVerdict::Refused(GuardRefusal::PlanDiffers)
    );
}

#[test]
fn a_table_must_be_pacmans_own_layout() {
    let good = table(&[
        ["core/bash", "5.2.037-1", "5.2.037-2", "0.01 MiB", ""],
        ["core/glibc", "2.41+r9-1", "2.41+r10-1", "0.10 MiB", ""],
    ]);
    for stdout in [
        // A column title pacman does not print.
        good.replace("Net Change", "Net Chunge"),
        // No blank line after the header.
        good.replacen("Net Change\n\n", "Net Change\n", 1),
        // A row shifted out of its columns.
        good.replace("core/glibc ", " core/glibc"),
        // Something in the version cell that is not a version.
        good.replace("2.41+r10-1", "2.41 r10-1"),
    ] {
        refused_plan(upgrade_plan(), &stdout);
    }
}

#[test]
fn a_confirmed_replacement_gets_yes_once_and_stdin_stays_open() {
    let plan = GuardPlan::for_tests(
        vec![install(Some("extra"), "new-tool", "2.0-1")],
        vec![removal("old-tool", "1.0-1")],
        vec![replacement("old-tool", "extra/new-tool")],
    );
    let mut guard = CommitGuard::new(plan.clone());
    guard.stdout(b":: Starting full system upgrade...\n");
    assert_eq!(
        guard.stderr(b":: Replace old-tool with extra/new-tool? [Y/n] "),
        Some(GuardAnswer {
            reply: Reply::Yes,
            close: false,
        })
    );
    assert!(!guard.is_closed());
    // pacman echoes the answer it read, then lists the plan.
    assert_eq!(guard.stderr(b"y\n"), None);
    guard.stdout(listed(&["new-tool-2.0-1", "old-tool-1.0-1 [removal]"]).as_bytes());
    assert_eq!(guard.stderr(PROCEED_INSTALL.as_bytes()), yes_and_close());
    assert_eq!(guard.verdict(), &GuardVerdict::Confirmed);

    // The table shows the removal as a row with no new version.
    let rows = table(&[
        ["extra/new-tool", "", "2.0-1", "1.00 MiB", ""],
        ["old-tool", "1.0-1", "", "-0.90 MiB", ""],
    ]);
    assert_eq!(
        proceed(plan.clone(), &rows),
        (yes_and_close(), GuardVerdict::Confirmed)
    );

    // Asked a second time: pacman asks once per pair.
    let mut guard = CommitGuard::new(plan);
    let replace = b":: Replace old-tool with extra/new-tool? [Y/n] ";
    assert!(guard.stderr(replace).is_some());
    assert_eq!(guard.stderr(b"y\n"), None);
    assert_eq!(guard.stderr(replace), no_and_close());
    assert!(matches!(
        guard.verdict(),
        GuardVerdict::Refused(GuardRefusal::Question { .. })
    ));
}

#[test]
fn every_other_prompt_gets_no_and_stdin_closes() {
    let plan = GuardPlan::for_tests(
        vec![install(Some("extra"), "new-tool", "2.0-1")],
        vec![],
        vec![replacement("old-tool", "extra/new-tool")],
    );
    for prompt in [
        // A replacement nobody confirmed, another repository, another name.
        ":: Replace sudo with extra/doas? [Y/n] ",
        ":: Replace old-tool with evil/new-tool? [Y/n] ",
        ":: Replace old-tool with extra/new-tool?  [Y/n] ",
        // The download question (`-w`), never this run's.
        ":: Proceed with download? [Y/n] ",
        ":: a-1-1 and b-1-1 are in conflict. Remove b? [y/N] ",
        ":: c-1-1 and d-1-1 are in conflict (d). Remove d? [y/N] ",
        ":: Do you want to skip the above packages for this upgrade? [y/N] ",
        ":: sudo is in IgnorePkg/IgnoreGroup. Install anyway? [Y/n] ",
        ":: Import PGP key 0123456789ABCDEF0123456789ABCDEF01234567, \"Someone <a@b>\"? [Y/n] ",
        "Do you want to delete it? [Y/n] ",
        "\nEnter a number (default=1): ",
        "Enter a selection (default=all): ",
        ":: Something new? [Y/n] ",
        // The installation question with anything around it.
        " :: Proceed with installation? [Y/n] ",
        ":: Proceed with installation?  [Y/n] ",
        ":: Proceed with installation? [y/N] ",
    ] {
        let mut guard = CommitGuard::new(plan.clone());
        assert_eq!(
            guard.stderr(prompt.as_bytes()),
            no_and_close(),
            "{prompt:?}"
        );
        let shown_prompt = prompt.rsplit('\n').next().unwrap();
        assert_eq!(
            guard.verdict(),
            &GuardVerdict::Refused(GuardRefusal::Question {
                line: shown(shown_prompt),
            }),
            "{prompt:?}"
        );
        // Closed: nothing more is answered, the installation question
        // included (pacman reads end of file: no).
        assert_eq!(guard.stderr(b"error: invalid number: n\n"), None);
        guard.stdout(listed(&["new-tool-2.0-1"]).as_bytes());
        assert_eq!(guard.stderr(PROCEED_INSTALL.as_bytes()), None);
        assert!(matches!(guard.verdict(), GuardVerdict::Refused(_)));
    }
}

#[test]
fn a_prompt_is_answered_once_its_last_byte_arrives() {
    let mut guard = CommitGuard::new(upgrade_plan());
    guard.stdout(listed(&["bash-5.2.037-2", "glibc-2.41+r10-1"]).as_bytes());
    assert_eq!(guard.stderr(b":: Proceed with"), None);
    assert_eq!(guard.stderr(b" installation? [Y/n]"), None);
    assert_eq!(guard.stderr(b" "), yes_and_close());
    // A warning line before the prompt, in the same chunk.
    let mut guard = CommitGuard::new(upgrade_plan());
    guard.stdout(listed(&["bash-5.2.037-2", "glibc-2.41+r10-1"]).as_bytes());
    let chunk = format!("warning: bash: local is newer\n{PROCEED_INSTALL}");
    assert_eq!(guard.stderr(chunk.as_bytes()), yes_and_close());
}

#[test]
fn a_prompt_pacman_went_past_is_a_refusal() {
    for chunk in [
        // Text after the prompt on its line: pacman did not wait for us.
        ":: Proceed with installation? [Y/n] error: failed to commit\n",
        ":: Remove b? [y/N] n\n",
        // A line that ends like a prompt, already complete.
        ":: Surprise? [Y/n]\n",
        "Enter a number (default=1):\n",
    ] {
        let mut guard = CommitGuard::new(upgrade_plan());
        guard.stdout(listed(&["bash-5.2.037-2", "glibc-2.41+r10-1"]).as_bytes());
        assert_eq!(guard.stderr(chunk.as_bytes()), no_and_close(), "{chunk:?}");
        assert!(
            matches!(
                guard.verdict(),
                GuardVerdict::Refused(GuardRefusal::Unanswered { .. })
            ),
            "{chunk:?}"
        );
    }
    // Plain lines are no prompt.
    let mut guard = CommitGuard::new(upgrade_plan());
    assert_eq!(
        guard.stderr(b"warning: something (x)\nerror: else [Y/n]?\n"),
        None
    );
    assert_eq!(guard.verdict(), &GuardVerdict::NotAsked);
}

#[test]
fn a_line_too_long_to_read_whole_is_refused_at_once() {
    // A prompt past the cut would never be seen and pacman would wait on
    // stdin: the guard says no as soon as the line is too long.
    let mut guard = CommitGuard::new(upgrade_plan());
    guard.stdout(listed(&["bash-5.2.037-2", "glibc-2.41+r10-1"]).as_bytes());
    assert_eq!(guard.stderr(&vec![b'x'; MAX_STDERR_LINE_BYTES]), None);
    let mut rest = b"x".to_vec();
    rest.extend_from_slice(PROCEED_INSTALL.as_bytes());
    assert_eq!(guard.stderr(&rest), no_and_close());
    assert_eq!(
        guard.verdict(),
        &GuardVerdict::Refused(GuardRefusal::LongLine)
    );
    assert_eq!(guard.stderr(b"\n"), None);
    assert_eq!(guard.stderr(PROCEED_INSTALL.as_bytes()), None);
}

#[test]
fn the_keyring_install_lists_a_file_without_repository() {
    // `-U` packages have no sync database: the table's name cell is the
    // plain name (`create_verbose_row`).
    let plan = GuardPlan::for_tests(
        vec![install(None, "archlinux-keyring", "20250929-1")],
        vec![],
        vec![],
    );
    let rows = table(&[[
        "archlinux-keyring",
        "20250807.1-1",
        "20250929-1",
        "0.02 MiB",
        "",
    ]]);
    assert_eq!(
        proceed(plan.clone(), &rows),
        (yes_and_close(), GuardVerdict::Confirmed)
    );
    assert_eq!(
        proceed(plan.clone(), &listed(&["archlinux-keyring-20250929-1"])),
        (yes_and_close(), GuardVerdict::Confirmed)
    );
    refused_plan(
        plan.clone(),
        &rows
            .replace(" archlinux-keyring", "core/archlinux-keyring")
            .replace("archlinux-keyring  ", "core/archlinux-keyring"),
    );
    refused_plan(plan, &listed(&["archlinux-keyring-20250930-1"]));
}

#[test]
fn nothing_asked_stays_not_asked() {
    let mut guard = CommitGuard::new(upgrade_plan());
    guard.stdout(b" there is nothing to do\n");
    assert_eq!(
        guard.stderr(b"warning: bash-5.2.037-2 is up to date -- skipping\n"),
        None
    );
    assert_eq!(guard.verdict(), &GuardVerdict::NotAsked);
    assert!(!guard.is_closed());
}

/// What `-Rs` prints before its question: the removal list, with no
/// `[removal]` mark when nothing is installed (`_display_targets`).
fn removal_listed(entries: &[&str]) -> String {
    format!(
        "checking dependencies...\n\nPackages ({}) {}\n\n\
         Total Removed Size:  0.23 MiB\n\n",
        entries.len(),
        entries.join("  ")
    )
}

/// A removal plan says yes to the removal question alone, after its list;
/// the installation question gets no, and an install plan says no to the
/// removal question.
#[test]
fn a_removal_answers_only_the_removal_question() {
    assert_eq!(
        PROCEED_REMOVE, ":: Do you want to remove these packages? [Y/n] ",
        "pacman_remove: yesno(_(\"Do you want to remove these packages?\"))"
    );
    let plan = || GuardPlan::removal_for_tests(vec![removal("tree", "2.3.2-1")]);
    let mut guard = CommitGuard::new(plan());
    guard.stdout(removal_listed(&["tree-2.3.2-1"]).as_bytes());
    assert_eq!(guard.stderr(PROCEED_REMOVE.as_bytes()), yes_and_close());
    assert_eq!(guard.verdict(), &GuardVerdict::Confirmed);

    let mut guard = CommitGuard::new(plan());
    guard.stdout(removal_listed(&["tree-2.3.2-1", "libx-1-1"]).as_bytes());
    assert_eq!(guard.stderr(PROCEED_REMOVE.as_bytes()), no_and_close());
    assert_eq!(
        guard.verdict(),
        &GuardVerdict::Refused(GuardRefusal::PlanDiffers)
    );

    let mut guard = CommitGuard::new(plan());
    guard.stdout(removal_listed(&["tree-2.3.2-1"]).as_bytes());
    assert_eq!(guard.stderr(PROCEED_INSTALL.as_bytes()), no_and_close());
    assert!(matches!(
        guard.verdict(),
        GuardVerdict::Refused(GuardRefusal::Question { .. })
    ));

    let mut guard = CommitGuard::new(upgrade_plan());
    guard.stdout(listed(&["bash-5.2.037-2", "glibc-2.41+r10-1"]).as_bytes());
    assert_eq!(guard.stderr(PROCEED_REMOVE.as_bytes()), no_and_close());
    assert!(matches!(
        guard.verdict(),
        GuardVerdict::Refused(GuardRefusal::Question { .. })
    ));
}

/// The watchdog runs only on an unfinished, unanswered stderr line while
/// stdin is open; firing it refuses the run without writing anything.
#[test]
fn the_watchdog_waits_only_on_an_unanswered_line() {
    let mut guard = CommitGuard::new(upgrade_plan());
    assert!(!guard.waits_on_unanswered_line());
    assert_eq!(guard.stderr(b"warning: something\n"), None);
    assert!(!guard.waits_on_unanswered_line());
    assert_eq!(guard.stderr(b"enter a number"), None);
    assert!(guard.waits_on_unanswered_line());
    guard.time_out();
    assert!(guard.is_closed());
    assert!(!guard.waits_on_unanswered_line());
    assert_eq!(
        guard.verdict(),
        &GuardVerdict::Refused(GuardRefusal::Stalled {
            line: ShownText::new("enter a number")
        })
    );

    // A prompt the guard answered is not waited on, nor anything after the
    // yes that closed stdin.
    let mut guard = CommitGuard::new(upgrade_plan());
    guard.stdout(listed(&["bash-5.2.037-2", "glibc-2.41+r10-1"]).as_bytes());
    assert_eq!(guard.stderr(PROCEED_INSTALL.as_bytes()), yes_and_close());
    assert!(!guard.waits_on_unanswered_line());
    assert_eq!(guard.stderr(b"y\n(1/2) checking keys"), None);
    assert!(!guard.waits_on_unanswered_line());
    guard.time_out();
    assert_eq!(guard.verdict(), &GuardVerdict::Confirmed);
}
