//! The print-mode plan: `pacman --dbpath <copy> -Sup --needed --print-format
//! '%r/%n %v %s' -- <targets>`, run by the user (design, section 2a).
//!
//! Print mode **never asks**: pacman answers every question itself and
//! prints nothing (a recorded run picks the first of eleven providers, a
//! 400 MB package, without a word, and does not evaluate conflicts at all).
//! So a successful plan holds no question to find, and the questions come
//! from the download step ([`parse_download`](super::parse_download)). What print
//! mode does report is a failure: an unknown target or repository, or
//! dependencies it cannot satisfy.

use super::failure::from_failure;
use super::refusal::{Exit, OutputProblem, Refusal};
use super::scan::scan;
use super::shown::ShownText;
use super::walk::{is_prompt_like, pkg_version, walk};
use crate::backend::pacman::{EstimatedPlan, PlanParseError};
use crate::ident::{PackageName, RepoName, RepoPkg};

/// Why a print-mode run failed, or `None` when it did not.
///
/// Plugs in where the planner has run [`PlanQuery`](crate::backend::pacman::argv::PlanQuery)'s
/// argv through the exec seam; use [`parse_print_plan`] to get the plan
/// itself as well.
pub fn parse_plan_failure(stdout: &[u8], stderr: &[u8], exit: Exit) -> Option<Refusal> {
    if exit.success() {
        return None;
    }
    let out = scan(stdout);
    let err = scan(stderr);
    let walked = walk(&out.lines);
    Some(from_failure(&walked.found, &err.lines, exit))
}

/// The estimated plan of a print-mode run, or why there is none.
///
/// A success whose output is not exactly `repo/name version size` lines is
/// refused whole ([`OutputProblem::BadPlan`]), never half-read.
pub fn parse_print_plan(
    stdout: &[u8],
    stderr: &[u8],
    exit: Exit,
) -> Result<EstimatedPlan, Refusal> {
    if let Some(refusal) = parse_plan_failure(stdout, stderr, exit) {
        return Err(refusal);
    }
    let out = scan(stdout);
    if let Some(problem) = out.problems.first() {
        return Err(Refusal::Unreadable(problem));
    }
    EstimatedPlan::parse(&out.lines.join("\n"))
        .map_err(|why| Refusal::Unreadable(OutputProblem::BadPlan(why)))
}

/// One line of the root helper's own plan, `pacman --dbpath <id>/db -Sup
/// --needed --print-format '%r/%n %v'`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootPlanLine {
    pub package: RepoPkg,
    /// `[epoch:]pkgver-pkgrel`, held to the shape pacman's own versions
    /// have (as in `name-version-release`).
    pub version: String,
}

/// The first line of a print-mode run that reads like a prompt, on either
/// stream. Print mode answers its questions itself and prints none, so such
/// a line means the run is not one this reader knows: the root helper
/// refuses it as a question, never reads past it.
pub fn print_mode_prompt(stdout: &[u8], stderr: &[u8]) -> Option<ShownText> {
    [stdout, stderr].into_iter().find_map(|stream| {
        scan(stream)
            .lines
            .iter()
            .find(|line| is_prompt_like(line))
            .map(|line| ShownText::new(line.trim()))
    })
}

/// The root helper's plan: a prompt anywhere refuses first
/// ([`Refusal::UnknownQuestion`]), then a failure as
/// [`parse_plan_failure`] reads it; a success must be `repo/name version`
/// lines only, each package once, or it is refused whole
/// ([`OutputProblem::BadPlan`]).
pub fn parse_root_plan(
    stdout: &[u8],
    stderr: &[u8],
    exit: Exit,
) -> Result<Vec<RootPlanLine>, Refusal> {
    let lines = print_lines(stdout, stderr, exit)?;
    let mut plan: Vec<RootPlanLine> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let number = index + 1;
        if line.trim().is_empty() {
            continue;
        }
        let bad = || Refusal::Unreadable(OutputProblem::BadPlan(PlanParseError::BadLine(number)));
        let (target, version) = line.split_once(' ').ok_or_else(bad)?;
        let package: RepoPkg = target.parse().map_err(|why| {
            Refusal::Unreadable(OutputProblem::BadPlan(PlanParseError::BadPackage(
                number, why,
            )))
        })?;
        let checked = pkg_version(&format!("{}-{version}", package.name())).ok_or_else(bad)?;
        if checked.name != *package.name()
            || checked.version.as_str() != version
            || plan
                .iter()
                .any(|seen| seen.package.name() == package.name())
        {
            return Err(bad());
        }
        plan.push(RootPlanLine {
            package,
            version: version.to_string(),
        });
    }
    Ok(plan)
}

/// One line of the AUR install's plan, the checker's `pacman -Up
/// --print-format '%r/%n %v'` (`docs/privileged-helper.md` section 9.7):
/// `repo` is `None` for a file given to `-U`, which pacman prints as the
/// repository `local` (no [`RepoName`] is `local`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltPlanLine {
    pub repo: Option<RepoName>,
    pub name: PackageName,
    /// `[epoch:]pkgver-pkgrel`, held to the shape pacman's own versions
    /// have, as in [`RootPlanLine`].
    pub version: String,
}

/// The repository pacman prints for a package that has no database.
const NO_REPO: &str = "local";

/// The AUR install's plan, read as [`parse_root_plan`] reads the root
/// plan: a prompt anywhere refuses, then a failure; a success must be
/// `repo/name version` lines only, `local` or a [`RepoName`] for `repo`,
/// each package once, or it is refused whole.
pub fn parse_built_plan(
    stdout: &[u8],
    stderr: &[u8],
    exit: Exit,
) -> Result<Vec<BuiltPlanLine>, Refusal> {
    let lines = print_lines(stdout, stderr, exit)?;
    let mut plan: Vec<BuiltPlanLine> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let number = index + 1;
        if line.trim().is_empty() {
            continue;
        }
        let bad = || Refusal::Unreadable(OutputProblem::BadPlan(PlanParseError::BadLine(number)));
        let (target, version) = line.split_once(' ').ok_or_else(bad)?;
        let (repo, name) = target.split_once('/').ok_or_else(bad)?;
        let repo = if repo == NO_REPO {
            None
        } else {
            Some(repo.parse::<RepoName>().map_err(|_| bad())?)
        };
        let name: PackageName = name.parse().map_err(|why| {
            Refusal::Unreadable(OutputProblem::BadPlan(PlanParseError::BadPackage(
                number, why,
            )))
        })?;
        let checked = pkg_version(&format!("{name}-{version}")).ok_or_else(bad)?;
        if checked.name != name
            || checked.version.as_str() != version
            || plan.iter().any(|seen| seen.name == name)
        {
            return Err(bad());
        }
        plan.push(BuiltPlanLine {
            repo,
            name,
            version: version.to_string(),
        });
    }
    Ok(plan)
}

/// The removal plan, `pacman --logfile /dev/null -Rsp --print-format %n`:
/// read as [`parse_root_plan`] reads its plan, one package name per line,
/// each once.
pub fn parse_removal_plan(
    stdout: &[u8],
    stderr: &[u8],
    exit: Exit,
) -> Result<Vec<PackageName>, Refusal> {
    let lines = print_lines(stdout, stderr, exit)?;
    let mut names: Vec<PackageName> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let number = index + 1;
        if line.trim().is_empty() {
            continue;
        }
        let name: PackageName = line.parse().map_err(|why| {
            Refusal::Unreadable(OutputProblem::BadPlan(PlanParseError::BadPackage(
                number, why,
            )))
        })?;
        if names.contains(&name) {
            return Err(Refusal::Unreadable(OutputProblem::BadPlan(
                PlanParseError::BadLine(number),
            )));
        }
        names.push(name);
    }
    Ok(names)
}

/// The lines of a print-mode run that succeeded and showed no prompt.
fn print_lines(stdout: &[u8], stderr: &[u8], exit: Exit) -> Result<Vec<String>, Refusal> {
    if let Some(line) = print_mode_prompt(stdout, stderr) {
        return Err(Refusal::UnknownQuestion { line });
    }
    if let Some(refusal) = parse_plan_failure(stdout, stderr, exit) {
        return Err(refusal);
    }
    let out = scan(stdout);
    if let Some(problem) = out.problems.first() {
        return Err(Refusal::Unreadable(problem));
    }
    Ok(out.lines)
}
