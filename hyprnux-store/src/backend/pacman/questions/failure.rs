//! Why a pacman run failed, read from its two streams.
//!
//! Shared by the print plan, the download step and the commit run: the
//! failures that matter are the same text in all three.

use super::refusal::{BrokenDep, Exit, IgnoredTarget, MissingDep, ProviderOption, Refusal};
use super::shown::ShownText;
use super::walk::{Event, Found};
use crate::ident::PackageName;

/// Most `error:` lines kept in a [`Refusal::Failed`].
const MAX_ERROR_LINES: usize = 20;

/// The `error:` lines of a stderr, without their prefix.
pub(super) fn error_lines(stderr: &[String]) -> impl Iterator<Item = &str> {
    stderr
        .iter()
        .filter_map(|line| line.strip_prefix("error: "))
}

/// Refusal for a run that exited with a failure and raised no question of
/// its own: a target or repository pacman does not know, dependencies it
/// cannot satisfy, or just a failure. (A refused conflict is a question of
/// its own: [`abort_reason`](super::commit) takes it from the commit's
/// output before it gets here, and the other runs cannot see conflicts.)
/// A removal whose target another installed package needs fails the same
/// way, with its `:: removing X breaks dependency` lines on stdout.
pub(super) fn from_failure(found: &[Found], stderr: &[String], exit: Exit) -> Refusal {
    for error in error_lines(stderr) {
        if let Some(target) = error.strip_prefix("target not found: ") {
            return Refusal::NotFound {
                target: ShownText::new(target),
            };
        }
        if let Some(repo) = error.strip_prefix("database not found: ") {
            return Refusal::UnknownRepo {
                repo: ShownText::new(repo),
            };
        }
    }
    let said = |text: &str| error_lines(stderr).any(|error| error.starts_with(text));
    if said("failed to prepare transaction (could not satisfy dependencies)") {
        let missing = missing_deps(found, stderr);
        if !missing.is_empty() {
            return unresolvable(Vec::new(), missing);
        }
        let breaks = broken_deps(found);
        if !breaks.is_empty() {
            return Refusal::Needed { breaks };
        }
    }
    failed(stderr, exit)
}

/// A plain [`Refusal::Failed`]: the `error:` lines, bounded.
pub(super) fn failed(stderr: &[String], exit: Exit) -> Refusal {
    Refusal::Failed {
        errors: error_lines(stderr)
            .take(MAX_ERROR_LINES)
            .map(ShownText::new)
            .collect(),
        exit,
    }
}

/// What a question stands for once the run is known to be one that must
/// not have chosen anything: the refusal of every event that is a question
/// or a failed one. `None` for the lines that are not (the download
/// confirmation, a replacement, the facts printed after a failure).
pub(super) fn refusal_of(found: &Found, all: &[Found], stderr: &[String]) -> Option<Refusal> {
    Some(match &found.event {
        Event::ProceedDownload
        | Event::Replace(_)
        | Event::Unsatisfied(_)
        | Event::Breaks(_)
        | Event::ConflictSummary { .. } => return None,
        Event::Providers(menu) => match menu.default_option() {
            Some(ProviderOption { name, .. }) => Refusal::Providers {
                for_: menu.for_.clone(),
                options: menu.options.clone(),
                default: name.clone(),
            },
            None => unknown(found),
        },
        Event::Unresolvable { packages } => {
            unresolvable(packages.clone(), missing_deps(all, stderr))
        }
        Event::Corrupted { file, reason } => Refusal::Corrupted {
            file: file.clone(),
            reason: reason.clone(),
        },
        Event::KeyImport { key_id, uid } => Refusal::KeyImport {
            key_id: key_id.clone(),
            uid: uid.clone(),
        },
        Event::IgnoreInstall { package } => Refusal::Ignored {
            targets: vec![IgnoredTarget {
                package: package.clone(),
                by: None,
            }],
        },
        Event::Conflict { .. } => return conflict_of(&found.event),
        // Asked in a run that must not install, or not understood.
        Event::ProceedInstall | Event::Unknown => unknown(found),
    })
}

fn unknown(found: &Found) -> Refusal {
    Refusal::UnknownQuestion {
        line: found.line.clone(),
    }
}

/// The conflict an event describes, with or without the question.
pub(super) fn conflict_of(event: &Event) -> Option<Refusal> {
    match event {
        Event::Conflict { a, b, reason } | Event::ConflictSummary { a, b, reason } => {
            Some(Refusal::Conflict {
                a: a.clone(),
                b: b.clone(),
                reason: reason.clone(),
            })
        }
        _ => None,
    }
}

/// An [`Refusal::Unresolvable`]; the packages are the ones the missing
/// dependencies are for when the list is not given.
pub(super) fn unresolvable(mut packages: Vec<PackageName>, missing: Vec<MissingDep>) -> Refusal {
    if packages.is_empty() {
        for dep in &missing {
            if !packages.contains(&dep.required_by) {
                packages.push(dep.required_by.clone());
            }
        }
    }
    Refusal::Unresolvable { packages, missing }
}

/// The dependencies pacman said it could not satisfy: its
/// `:: unable to satisfy dependency` lines on stdout, else its
/// `warning: cannot resolve "D", a dependency of "P"` lines on stderr.
pub(super) fn missing_deps(found: &[Found], stderr: &[String]) -> Vec<MissingDep> {
    let from_stdout = found.iter().filter_map(|found| match &found.event {
        Event::Unsatisfied(dep) => Some(dep.clone()),
        _ => None,
    });
    let mut missing: Vec<MissingDep> = Vec::new();
    for dep in from_stdout {
        if !missing.contains(&dep) && missing.len() < MAX_ERROR_LINES {
            missing.push(dep);
        }
    }
    if missing.is_empty() {
        for dep in stderr.iter().filter_map(|line| cannot_resolve(line)) {
            if !missing.contains(&dep) && missing.len() < MAX_ERROR_LINES {
                missing.push(dep);
            }
        }
    }
    missing
}

/// The packages a removal would break: its
/// `:: removing X breaks dependency 'D' required by P` lines, bounded.
fn broken_deps(found: &[Found]) -> Vec<BrokenDep> {
    let mut breaks: Vec<BrokenDep> = Vec::new();
    for found in found {
        if let Event::Breaks(broken) = &found.event {
            if !breaks.contains(broken) && breaks.len() < MAX_ERROR_LINES {
                breaks.push(broken.clone());
            }
        }
    }
    breaks
}

/// `warning: cannot resolve "D", a dependency of "P"`
fn cannot_resolve(line: &str) -> Option<MissingDep> {
    let rest = line.strip_prefix("warning: cannot resolve \"")?;
    let (dependency, rest) = rest.split_once("\", a dependency of \"")?;
    Some(MissingDep {
        dependency: ShownText::new(dependency),
        required_by: rest.trim_end().strip_suffix('"')?.parse().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stderr(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    #[test]
    fn the_warning_line_names_the_missing_dependency() {
        let dep =
            cannot_resolve("warning: cannot resolve \"linux>=6\", a dependency of \"acpi_call\"")
                .unwrap();
        assert_eq!(dep.dependency.as_str(), "linux>=6");
        assert_eq!(dep.required_by.as_str(), "acpi_call");
        assert!(cannot_resolve("warning: something else").is_none());
        assert!(cannot_resolve("warning: cannot resolve \"x\", a dependency of \"-y\"").is_none());
    }

    #[test]
    fn a_plain_failure_keeps_its_error_lines_bounded() {
        let many = (0..100)
            .map(|n| format!("error: line {n}\n"))
            .collect::<String>();
        let Refusal::Failed { errors, exit } = from_failure(&[], &stderr(&many), Exit::Code(1))
        else {
            panic!()
        };
        assert_eq!(errors.len(), MAX_ERROR_LINES);
        assert_eq!(exit, Exit::Code(1));
        assert_eq!(errors[0].as_str(), "line 0");
    }

    /// pacman's `-Rp` (or `-Rsp`) when another installed package needs a
    /// target: the error on stderr, one `:: removing` line per broken
    /// dependency on stdout, exit 1. A refusal by name, never a bare
    /// failure.
    #[test]
    fn a_removal_another_package_needs_is_refused_by_name() {
        let stdout = stderr(
            ":: removing libvlc breaks dependency 'libvlc' required by vlc\n\
             :: removing libvlc breaks dependency 'libvlc>=3' required by obs-studio\n\
             :: removing libvlc breaks dependency 'libvlc' required by vlc",
        );
        let found = super::super::walk::walk(&stdout).found;
        let refusal = from_failure(
            &found,
            &stderr("error: failed to prepare transaction (could not satisfy dependencies)"),
            Exit::Code(1),
        );
        let Refusal::Needed { breaks } = refusal else {
            panic!("{refusal:?}")
        };
        let shown: Vec<(&str, &str, &str)> = breaks
            .iter()
            .map(|b| {
                (
                    b.removing.as_str(),
                    b.dependency.as_str(),
                    b.required_by.as_str(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("libvlc", "libvlc", "vlc"),
                ("libvlc", "libvlc>=3", "obs-studio")
            ]
        );
        // The same lines without pacman's error are no refusal of theirs.
        assert!(matches!(
            from_failure(&found, &[], Exit::Code(1)),
            Refusal::Failed { .. }
        ));
        // Missing dependencies, when both are printed, say more.
        let mixed = stderr(
            ":: unable to satisfy dependency 'linux' required by acpi_call\n\
             :: removing libvlc breaks dependency 'libvlc' required by vlc",
        );
        assert!(matches!(
            from_failure(
                &super::super::walk::walk(&mixed).found,
                &stderr("error: failed to prepare transaction (could not satisfy dependencies)"),
                Exit::Code(1),
            ),
            Refusal::Unresolvable { .. }
        ));
    }

    #[test]
    fn not_found_beats_everything() {
        let refusal = from_failure(
            &[],
            &stderr("error: target not found: x\nerror: failed to prepare transaction (could not satisfy dependencies)"),
            Exit::Code(1),
        );
        assert!(matches!(refusal, Refusal::NotFound { .. }));
    }
}
