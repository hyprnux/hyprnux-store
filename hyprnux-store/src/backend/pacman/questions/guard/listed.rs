//! What pacman printed before the installation question, read back and
//! compared with the confirmed plan (list and table layouts).

use super::super::refusal::PkgVersion;
use super::super::scan::scan;
use super::super::walk::pkg_version;
use super::GuardPlan;
use crate::ident::{PackageName, RepoName};

/// One entry of the list pacman prints before the installation question.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Listed {
    /// The table's repository, when it shows one.
    repo: Option<String>,
    name: String,
    version: String,
    /// Known removal (a table row with no new version, or `[removal]`).
    removal: bool,
}

/// The lines pacman prints after the list and before the question: its
/// size totals (`_display_targets` in `src/pacman/util.c`).
const TOTALS: [&str; 4] = [
    "Total Download Size:",
    "Total Installed Size:",
    "Total Removed Size:",
    "Net Upgrade Size:",
];

/// Whether stdout ends with exactly one package list, followed only by the
/// totals and blank lines, and that list is `plan`.
pub(super) fn listed_plan(stdout: &[u8], plan: &GuardPlan) -> bool {
    let out = scan(stdout);
    if out.problems.first().is_some() {
        return false;
    }
    let lines = out.lines;
    let headers: Vec<usize> = (0..lines.len())
        .filter(|&at| lines[at].starts_with("Packages (") || lines[at].starts_with("Package ("))
        .collect();
    let [header] = headers[..] else {
        return false;
    };
    let read = if lines[header].starts_with("Packages (") {
        read_list(&lines[header..])
    } else {
        read_table(&lines[header..])
    };
    let Some((listed, used, table)) = read else {
        return false;
    };
    let tail_is_totals = lines[header + used..]
        .iter()
        .all(|line| line.trim().is_empty() || TOTALS.iter().any(|total| line.starts_with(total)));
    tail_is_totals && same_as_plan(listed, plan, table)
}

/// `Package (N)` or `Packages (N)`: the count `N`, and what follows it.
fn count_of<'a>(line: &'a str, title: &str) -> Option<(usize, &'a str)> {
    let rest = line.strip_prefix(title)?.strip_prefix(" (")?;
    let (count, rest) = rest.split_once(')')?;
    if !count.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((count.parse::<usize>().ok()?, rest))
}

/// The list layout: `Packages (N) a-1-1  b-2-1 [removal]`, continued on
/// indented lines when it wraps, ended by a blank line. The entries, the
/// lines used, and `false` (no repository shown).
fn read_list(lines: &[String]) -> Option<(Vec<Listed>, usize, bool)> {
    let (count, first) = count_of(&lines[0], "Packages")?;
    let mut tokens: Vec<&str> = first.split_whitespace().collect();
    let mut used = 1;
    while let Some(line) = lines.get(used) {
        if line.trim().is_empty() || !line.starts_with(' ') {
            break;
        }
        tokens.extend(line.split_whitespace());
        used += 1;
    }
    let mut listed: Vec<Listed> = Vec::new();
    for token in tokens {
        if token == "[removal]" {
            listed.last_mut()?.removal = true;
            continue;
        }
        let PkgVersion { name, version } = pkg_version(token)?;
        listed.push(Listed {
            repo: None,
            name: name.as_str().to_string(),
            version: version.as_str().to_string(),
            removal: false,
        });
    }
    (listed.len() == count).then_some((listed, used, false))
}

/// The table layout (`VerbosePkgLists`): a header naming the columns that
/// have data, a blank line, one row per package, a blank line. Columns are
/// read at the header's offsets: pacman pads every cell to its column's
/// width, two spaces apart. The entries, the lines used, and `true` (the
/// name cell shows the repository).
fn read_table(lines: &[String]) -> Option<(Vec<Listed>, usize, bool)> {
    let header = &lines[0];
    let (count, columns) = count_of(header, "Package")?;
    let offset = header.len() - columns.len();
    let column = |title: &str| columns.find(title).map(|at| offset + at);
    let starts = [
        column("Old Version"),
        column("New Version"),
        column("Net Change"),
        column("Download Size"),
    ];
    let known = ["Old Version", "New Version", "Net Change", "Download Size"];
    let rebuilt: String = known
        .iter()
        .zip(starts)
        .filter(|(_, start)| start.is_some())
        .map(|(title, _)| *title)
        .collect::<Vec<_>>()
        .join(" ");
    // Nothing but those titles, in that order, after the count.
    if columns.split_whitespace().collect::<Vec<_>>().join(" ") != rebuilt
        || starts[2].is_none()
        || !lines.get(1)?.trim().is_empty()
    {
        return None;
    }
    let mut edges: Vec<usize> = starts.iter().flatten().copied().collect();
    if edges.windows(2).any(|pair| pair[0] >= pair[1]) {
        return None;
    }
    edges.insert(0, 0);
    let cell = |row: &str, start: Option<usize>| -> Option<String> {
        let Some(start) = start else {
            return Some(String::new());
        };
        let at = edges.iter().position(|edge| *edge == start)?;
        let end = edges
            .get(at + 1)
            .copied()
            .unwrap_or(row.len())
            .min(row.len());
        Some(row.get(start.min(end)..end)?.trim().to_string())
    };
    let mut listed = Vec::new();
    let mut used = 2;
    while let Some(row) = lines.get(used) {
        if row.trim().is_empty() {
            break;
        }
        if !row.is_ascii() || row.starts_with(' ') {
            return None;
        }
        let name_cell = row.get(..edges[1].min(row.len()))?.trim();
        let (repo, name) = match name_cell.split_once('/') {
            Some((repo, name)) => (Some(repo.parse::<RepoName>().ok()?.to_string()), name),
            None => (None, name_cell),
        };
        let name = name.parse::<PackageName>().ok()?;
        let (old, new) = (cell(row, starts[0])?, cell(row, starts[1])?);
        let (version, removal) = if new.is_empty() {
            (old, true)
        } else {
            (new, false)
        };
        // The version as pacman's `name-version-release` would read.
        let checked = pkg_version(&format!("{name}-{version}"))?;
        if checked.version.as_str() != version || (removal && repo.is_some()) {
            return None;
        }
        listed.push(Listed {
            repo,
            name: name.to_string(),
            version,
            removal,
        });
        used += 1;
    }
    (listed.len() == count && used > 2).then_some((listed, used, true))
}

/// Whether what pacman listed is exactly the plan: the same entries, no
/// more, no fewer. The table shows each repository and whether a row is a
/// removal; the list shows neither (only a `[removal]` mark when something
/// is also installed), so only names and versions are compared there, and
/// a marked removal must be one of the plan's.
fn same_as_plan(mut listed: Vec<Listed>, plan: &GuardPlan, table: bool) -> bool {
    let mut expected: Vec<Listed> = plan
        .installs
        .iter()
        .map(|package| Listed {
            repo: package.repo.as_ref().map(|repo| repo.as_str().to_string()),
            name: package.name.as_str().to_string(),
            version: package.version.clone(),
            removal: false,
        })
        .chain(plan.removals.iter().map(|removed| Listed {
            repo: None,
            name: removed.name.as_str().to_string(),
            version: removed.version.as_str().to_string(),
            removal: true,
        }))
        .collect();
    if !table {
        let marked_ok = listed.iter().filter(|entry| entry.removal).all(|entry| {
            plan.removals.iter().any(|removed| {
                removed.name.as_str() == entry.name && removed.version.as_str() == entry.version
            })
        });
        if !marked_ok {
            return false;
        }
        for entry in listed.iter_mut().chain(expected.iter_mut()) {
            entry.repo = None;
            entry.removal = false;
        }
    }
    listed.sort();
    expected.sort();
    listed == expected
}
