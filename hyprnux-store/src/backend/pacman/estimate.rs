//! [`EstimatedPlan`]: what pacman's print mode says a plan adds or
//! upgrades, and [`PlanParseError`], why its output is not one. Their own
//! file so that the root helper's parsers, which name the error, take them
//! without the rest of the backend.

use std::fmt;

use crate::ident::{IdentError, RepoPkg};

/// What pacman's print mode says an install would add or upgrade: **an
/// estimate**. It was computed against a copy of the databases at one moment
/// and can differ from what the real upgrade does (a mirror moved on, a
/// provider choice, a conflict removal that print mode never reports). The
/// result of the real run lists what was installed; this value is for the
/// preview only, and nothing may treat it as a promise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EstimatedPlan {
    packages: Vec<EstimatedPackage>,
}

/// One line of an [`EstimatedPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EstimatedPackage {
    pub package: RepoPkg,
    /// pacman's version string (`1:3.0.21-2`), shown as is.
    pub version: String,
    /// Bytes still to download, 0 when the file is already cached.
    pub download_bytes: u64,
}

/// Why print-mode output is not a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanParseError {
    /// The line (1-based) is not `repo/name version size`.
    BadLine(usize),
    BadPackage(usize, IdentError),
}

impl fmt::Display for PlanParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadLine(line) => write!(f, "line {line} is not `repo/name version size`"),
            Self::BadPackage(line, why) => write!(f, "line {line}: the package {why}"),
        }
    }
}

impl std::error::Error for PlanParseError {}

impl EstimatedPlan {
    pub fn packages(&self) -> &[EstimatedPackage] {
        &self.packages
    }

    /// Reads the output of a [`PlanQuery`](super::argv::PlanQuery), whose
    /// print format is [`PLAN_PRINT_FORMAT`](super::argv::PLAN_PRINT_FORMAT):
    /// one `repo/name version size` per line.
    /// Blank lines are skipped; anything else that does not fit is refused
    /// whole, never half-read.
    pub fn parse(print_output: &str) -> Result<Self, PlanParseError> {
        let mut packages = Vec::new();
        for (index, line) in print_output.lines().enumerate() {
            let number = index + 1;
            if line.trim().is_empty() {
                continue;
            }
            let mut fields = line.split(' ');
            let (Some(target), Some(version), Some(size), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(PlanParseError::BadLine(number));
            };
            let download_bytes = size.parse().map_err(|_| PlanParseError::BadLine(number))?;
            if version.is_empty() {
                return Err(PlanParseError::BadLine(number));
            }
            packages.push(EstimatedPackage {
                package: target
                    .parse()
                    .map_err(|why| PlanParseError::BadPackage(number, why))?,
                version: version.to_string(),
                download_bytes,
            });
        }
        Ok(Self { packages })
    }
}

#[cfg(test)]
mod tests {
    use super::super::argv;
    use super::*;

    #[test]
    fn a_plan_is_read_from_the_print_format() {
        let plan =
            EstimatedPlan::parse("extra/vlc 3.0.21-8 1048576\ncore/glibc 2.42+r1-1 0\n\n").unwrap();
        assert_eq!(plan.packages().len(), 2);
        assert_eq!(plan.packages()[0].package.to_string(), "extra/vlc");
        assert_eq!(plan.packages()[0].version, "3.0.21-8");
        assert_eq!(plan.packages()[0].download_bytes, 1_048_576);
        assert_eq!(plan.packages()[1].download_bytes, 0);
    }

    #[test]
    fn a_line_that_does_not_fit_refuses_the_whole_plan() {
        for (bad, line) in [
            ("extra/vlc 3.0\n", 1),
            ("extra/vlc 3.0 12 extra\n", 1),
            ("extra/vlc  12\n", 1),
            ("extra/vlc 3.0 twelve\n", 1),
            ("extra/vlc 3.0 -5\n", 1),
            ("extra/ok 1 1\nwarning: something\n", 2),
        ] {
            assert_eq!(
                EstimatedPlan::parse(bad),
                Err(PlanParseError::BadLine(line)),
                "{bad:?}"
            );
        }
        assert!(matches!(
            EstimatedPlan::parse("vlc 1 1\n"),
            Err(PlanParseError::BadPackage(1, IdentError::MissingSlash))
        ));
        assert!(matches!(
            EstimatedPlan::parse("extra/-x 1 1\n"),
            Err(PlanParseError::BadPackage(1, _))
        ));
        assert_eq!(EstimatedPlan::parse("").unwrap().packages().len(), 0);
    }

    /// The format string and the parser are one contract.
    #[test]
    fn the_print_format_has_the_fields_the_parser_reads() {
        assert_eq!(argv::PLAN_PRINT_FORMAT, "%r/%n %v %s");
        // Fill each field the way pacman does and read the line back.
        let line = argv::PLAN_PRINT_FORMAT
            .replace("%r", "extra")
            .replace("%n", "vlc")
            .replace("%v", "3.0.21-8")
            .replace("%s", "1048576");
        let plan = EstimatedPlan::parse(&format!("{line}\n")).unwrap();
        assert_eq!(plan.packages()[0].package.to_string(), "extra/vlc");
        assert_eq!(plan.packages()[0].version, "3.0.21-8");
        assert_eq!(plan.packages()[0].download_bytes, 1_048_576);
        // And no field is left unfilled.
        assert!(!line.contains('%'));
    }
}
