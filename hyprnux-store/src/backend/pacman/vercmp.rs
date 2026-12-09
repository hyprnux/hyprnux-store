//! pacman's version comparison and dependency matching, ported from
//! libalpm (pacman 7.1): [`vercmp`] is `alpm_pkg_vercmp`
//! (`lib/libalpm/version.c`), [`Depend`] is `alpm_dep_from_string` and
//! `_alpm_depcmp` (`lib/libalpm/deps.c`).
//!
//! The ported code is derived from pacman and libalpm (`version.c`,
//! `deps.c`): Copyright (c) 2006-2025 Pacman Development Team
//! <pacman-dev@lists.archlinux.org>, Copyright (c) 2002-2006 by Judd Vinet
//! <jvinet@zeroflux.org>, Copyright (c) 2005 by Aurelien Foret
//! <orelien@chez.com>, Copyright (c) 2005, 2006 by Miklos Vajna
//! <vmiklos@frugalware.org>. The test vectors come from
//! `test/util/vercmptest.sh`: Copyright (c) 2009-2025 by Pacman Development
//! Team <pacman-dev@lists.archlinux.org>, Copyright (c) 2008 by Dan McGee
//! <dan@archlinux.org>. The original code is
//! SPDX-License-Identifier: GPL-2.0-or-later.
//!
//! The port is exact, segment rules and oddities included (`1.5` equals
//! `1.5-1`, `2.0` equals `2_0`, `1.0a` is older than `1.0`), because a
//! check that disagrees with pacman would be a check of something else. The
//! test vectors are pacman's own (`test/util/vercmptest.sh`).
//!
//! Character classes are C's in the C locale: ASCII only, every other byte
//! is a separator. Nothing here allocates.

use std::cmp::Ordering;

use crate::ident::PackageName;

/// `alpm_pkg_vercmp`: compares two `[epoch:]version[-release]` strings.
///
/// The epoch defaults to `0`. The release is compared only when **both**
/// sides have one, so `1.5` and `1.5-1` are equal: a dependency on `foo>=1.5`
/// is met by `1.5-1`, and one on `foo=1.5` by any release of `1.5`.
pub fn vercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (epoch1, version1, release1) = parse_evr(a.as_bytes());
    let (epoch2, version2, release2) = parse_evr(b.as_bytes());
    rpmvercmp(epoch1, epoch2)
        .then_with(|| rpmvercmp(version1, version2))
        .then_with(|| match (release1, release2) {
            (Some(release1), Some(release2)) => rpmvercmp(release1, release2),
            _ => Ordering::Equal,
        })
}

/// `parseEVR`: the epoch is the leading digits when a `:` follows them (an
/// empty one is `0`), the release is what follows the last `-` after those
/// digits.
fn parse_evr(evr: &[u8]) -> (&[u8], &[u8], Option<&[u8]>) {
    let digits = evr
        .iter()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(evr.len());
    let last_dash = evr[digits..]
        .iter()
        .rposition(|byte| *byte == b'-')
        .map(|at| digits + at);
    let (epoch, version_start) = if evr.get(digits) == Some(&b':') {
        let epoch = &evr[..digits];
        (if epoch.is_empty() { &b"0"[..] } else { epoch }, digits + 1)
    } else {
        (&b"0"[..], 0)
    };
    match last_dash {
        Some(dash) => (epoch, &evr[version_start..dash], Some(&evr[dash + 1..])),
        None => (epoch, &evr[version_start..], None),
    }
}

/// `rpmvercmp`: alternating runs of digits and of letters, compared run by
/// run; separators only count by their length.
fn rpmvercmp(a: &[u8], b: &[u8]) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    // C strings: past the end reads as NUL.
    let at = |text: &[u8], index: usize| text.get(index).copied().unwrap_or(0);
    let (mut one, mut two) = (0, 0);
    let (mut ptr1, mut ptr2) = (0, 0);
    while at(a, one) != 0 && at(b, two) != 0 {
        while at(a, one) != 0 && !at(a, one).is_ascii_alphanumeric() {
            one += 1;
        }
        while at(b, two) != 0 && !at(b, two).is_ascii_alphanumeric() {
            two += 1;
        }
        if at(a, one) == 0 || at(b, two) == 0 {
            break;
        }
        // Separators of different lengths decide.
        if one - ptr1 != two - ptr2 {
            return (one - ptr1).cmp(&(two - ptr2));
        }
        ptr1 = one;
        ptr2 = two;
        let numeric = at(a, ptr1).is_ascii_digit();
        let in_run = |byte: u8| {
            if numeric {
                byte.is_ascii_digit()
            } else {
                byte.is_ascii_alphabetic()
            }
        };
        while in_run(at(a, ptr1)) {
            ptr1 += 1;
        }
        while in_run(at(b, ptr2)) {
            ptr2 += 1;
        }
        // `a` has a run here, by the loop's test above.
        if one == ptr1 {
            return Ordering::Less;
        }
        // One numeric run against an alphabetic one: the number is newer.
        if two == ptr2 {
            return if numeric {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        let (mut run1, mut run2) = (&a[one..ptr1], &b[two..ptr2]);
        if numeric {
            run1 = trim_zeros(run1);
            run2 = trim_zeros(run2);
            match run1.len().cmp(&run2.len()) {
                Ordering::Equal => {}
                longer => return longer,
            }
        }
        match run1.cmp(run2) {
            Ordering::Equal => {}
            other => return other,
        }
        one = ptr1;
        two = ptr2;
    }
    if at(a, one) == 0 && at(b, two) == 0 {
        return Ordering::Equal;
    }
    // What is left decides: a remaining letter run never beats the end.
    if (at(a, one) == 0 && !at(b, two).is_ascii_alphabetic()) || at(a, one).is_ascii_alphabetic() {
        Ordering::Less
    } else {
        Ordering::Greater
    }
}

fn trim_zeros(run: &[u8]) -> &[u8] {
    let zeros = run.iter().take_while(|byte| **byte == b'0').count();
    &run[zeros..]
}

/// The operator of a versioned dependency, provision or conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepOp {
    Eq,
    Ge,
    Le,
    Lt,
    Gt,
}

impl DepOp {
    fn as_str(self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::Ge => ">=",
            Self::Le => "<=",
            Self::Lt => "<",
            Self::Gt => ">",
        }
    }
}

/// Longest version kept in a [`Depend`]: real ones are under 40 bytes.
pub const MAX_DEP_VERSION_BYTES: usize = 128;

/// One entry of `%DEPENDS%`, `%PROVIDES%`, `%CONFLICTS%` or `%REPLACES%`:
/// `name`, or `name<op>version`, with an optional `": description"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Depend {
    pub name: PackageName,
    /// `None` for an unversioned entry (libalpm's `ALPM_DEP_MOD_ANY`).
    pub constraint: Option<(DepOp, String)>,
}

/// A dependency string without its description: libalpm
/// (`alpm_dep_from_string`) cuts at the first `": "` before it looks for an
/// operator, so `old: renamed upstream` is `old` and a `=` in the
/// description is not a constraint. The one cut every reader of these
/// strings makes ([`Depend::parse`] and the early check's name readers in
/// `syncdb/desc.rs`), so that they cannot disagree on where the name ends.
pub(super) fn without_description(text: &str) -> &str {
    text.split_once(": ")
        .map_or(text, |(dependency, _)| dependency)
}

impl Depend {
    /// `alpm_dep_from_string`: the description is cut at the first `": "`
    /// (the space keeps an epoch's `:` in), then the operator is the first
    /// `<` anywhere (`<=` when `=` follows), else the first `>` (`>=`), else
    /// the first `=`. `None` when the name is not a [`PackageName`] or the
    /// version is empty or not plain (ASCII letters, digits, `. _ + ~ : -`,
    /// at most [`MAX_DEP_VERSION_BYTES`]): such an entry is not understood,
    /// and the callers fail closed on it.
    pub fn parse(text: &str) -> Option<Self> {
        let text = without_description(text);
        let bytes = text.as_bytes();
        let after = |at: usize| bytes.get(at + 1) == Some(&b'=');
        let found = if let Some(at) = text.find('<') {
            Some(if after(at) {
                (at, DepOp::Le, at + 2)
            } else {
                (at, DepOp::Lt, at + 1)
            })
        } else if let Some(at) = text.find('>') {
            Some(if after(at) {
                (at, DepOp::Ge, at + 2)
            } else {
                (at, DepOp::Gt, at + 1)
            })
        } else {
            text.find('=').map(|at| (at, DepOp::Eq, at + 1))
        };
        let Some((end, op, version_start)) = found else {
            return Some(Self {
                name: text.parse().ok()?,
                constraint: None,
            });
        };
        let version = &text[version_start..];
        let plain = !version.is_empty()
            && version.len() <= MAX_DEP_VERSION_BYTES
            && version
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._+~:-".contains(&byte));
        plain.then_some(())?;
        Some(Self {
            name: text[..end].parse().ok()?,
            constraint: Some((op, version.to_string())),
        })
    }

    /// `dep_vercmp`: whether `version` meets this entry's constraint (an
    /// unversioned entry is met by any version).
    pub fn accepts_version(&self, version: &str) -> bool {
        let Some((op, wanted)) = &self.constraint else {
            return true;
        };
        let cmp = vercmp(version, wanted);
        match op {
            DepOp::Eq => cmp == Ordering::Equal,
            DepOp::Ge => cmp != Ordering::Less,
            DepOp::Le => cmp != Ordering::Greater,
            DepOp::Lt => cmp == Ordering::Less,
            DepOp::Gt => cmp == Ordering::Greater,
        }
    }

    /// `_alpm_depcmp`: whether the package `name` at `version`, which
    /// provides `provides`, meets this dependency. By its name and version,
    /// or by a provision of the same name: an unversioned dependency takes
    /// any provision, a versioned one only a provision with `=` whose
    /// version meets it. An unversioned provision never meets a versioned
    /// dependency.
    pub fn is_met_by(&self, name: &PackageName, version: &str, provides: &[Depend]) -> bool {
        if *name == self.name && self.accepts_version(version) {
            return true;
        }
        provides.iter().any(|provision| {
            provision.name == self.name
                && match (&self.constraint, &provision.constraint) {
                    (None, _) => true,
                    (Some(_), Some((DepOp::Eq, provided))) => self.accepts_version(provided),
                    (Some(_), _) => false,
                }
        })
    }
}

impl std::fmt::Display for Depend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.constraint {
            Some((op, version)) => write!(f, "{}{}{version}", self.name, op.as_str()),
            None => write!(f, "{}", self.name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// pacman's own vectors: `test/util/vercmptest.sh` at pacman v7.1.0
    /// (commit 5683f8477a0afcc6b331766175a83445b2dcfe89,
    /// gitlab.archlinux.org/pacman/pacman), every `tap_runtest` line in
    /// order. Like the script, each pair is also run mirrored.
    const UPSTREAM: &[(&str, &str, i32)] = &[
        // all similar length, no pkgrel
        ("1.5.0", "1.5.0", 0),
        ("1.5.1", "1.5.0", 1),
        // mixed length
        ("1.5.1", "1.5", 1),
        // with pkgrel, simple
        ("1.5.0-1", "1.5.0-1", 0),
        ("1.5.0-1", "1.5.0-2", -1),
        ("1.5.0-1", "1.5.1-1", -1),
        ("1.5.0-2", "1.5.1-1", -1),
        // with pkgrel, mixed lengths
        ("1.5-1", "1.5.1-1", -1),
        ("1.5-2", "1.5.1-1", -1),
        ("1.5-2", "1.5.1-2", -1),
        // mixed pkgrel inclusion
        ("1.5", "1.5-1", 0),
        ("1.5-1", "1.5", 0),
        ("1.1-1", "1.1", 0),
        ("1.0-1", "1.1", -1),
        ("1.1-1", "1.0", 1),
        // alphanumeric versions
        ("1.5b-1", "1.5-1", -1),
        ("1.5b", "1.5", -1),
        ("1.5b-1", "1.5", -1),
        ("1.5b", "1.5.1", -1),
        // from the manpage
        ("1.0a", "1.0alpha", -1),
        ("1.0alpha", "1.0b", -1),
        ("1.0b", "1.0beta", -1),
        ("1.0beta", "1.0rc", -1),
        ("1.0rc", "1.0", -1),
        // going crazy? alpha-dotted versions
        ("1.5.a", "1.5", 1),
        ("1.5.b", "1.5.a", 1),
        ("1.5.1", "1.5.b", 1),
        // alpha dots and dashes
        ("1.5.b-1", "1.5.b", 0),
        ("1.5-1", "1.5.b", -1),
        // same/similar content, differing separators
        ("2.0", "2_0", 0),
        ("2.0_a", "2_0.a", 0),
        ("2.0a", "2.0.a", -1),
        ("2___a", "2_a", 1),
        // epoch included version comparisons
        ("0:1.0", "0:1.0", 0),
        ("0:1.0", "0:1.1", -1),
        ("1:1.0", "0:1.0", 1),
        ("1:1.0", "0:1.1", 1),
        ("1:1.0", "2:1.1", -1),
        // epoch + sometimes present pkgrel
        ("1:1.0", "0:1.0-1", 1),
        ("1:1.0-1", "0:1.1-1", 1),
        // epoch included on one version
        ("0:1.0", "1.0", 0),
        ("0:1.0", "1.1", -1),
        ("0:1.1", "1.0", 1),
        ("1:1.0", "1.0", 1),
        ("1:1.0", "1.1", 1),
        ("1:1.1", "1.1", 1),
    ];

    fn ord(expected: i32) -> Ordering {
        expected.cmp(&0)
    }

    #[test]
    fn the_upstream_vectors_hold_both_ways() {
        // The script's `tap_plan 92`: 46 pairs, each run twice.
        assert_eq!(UPSTREAM.len() * 2, 92);
        for (a, b, expected) in UPSTREAM {
            assert_eq!(vercmp(a, b), ord(*expected), "{a} {b}");
            assert_eq!(vercmp(b, a), ord(-*expected), "{b} {a}");
        }
    }

    /// Cases the upstream table does not spell out, worked through the C.
    #[test]
    fn edge_cases_follow_the_c_code() {
        for (a, b, expected) in [
            // Long numbers never overflow: compared by length, then digits.
            ("100000000000000000000000", "99999999999999999999999", 1),
            ("1.0010", "1.10", 0),
            // A release only counts when both sides have one.
            ("1.0-2", "1.0", 0),
            ("1.0-2", "1.0-10", -1),
            // An empty epoch is 0; a `:` after a non-digit is in the version.
            (":1.0", "0:1.0", 0),
            ("a:1", "1", -1),
            // Real Arch versions.
            ("20260909-1", "20250101-1", 1),
            ("2.42+r1-1", "2.42-3", 1),
            ("1:1.6.9-1", "1.7-1", 1),
            // A trailing separator is more.
            ("1.", "1", 1),
            ("", "", 0),
            ("", "1", -1),
            // Bytes that are not ASCII are separators (two of them here,
            // and the longer separator wins).
            ("1\u{e9}2", "1.2", 1),
            ("1\u{e9}2", "1..2", 0),
        ] {
            assert_eq!(vercmp(a, b), ord(expected), "{a} {b}");
            assert_eq!(vercmp(b, a), ord(-expected), "{b} {a}");
        }
    }

    fn dep(text: &str) -> Depend {
        Depend::parse(text).unwrap_or_else(|| panic!("{text}"))
    }

    fn name(text: &str) -> PackageName {
        text.parse().unwrap()
    }

    #[test]
    fn a_dependency_string_is_read_as_libalpm_reads_it() {
        assert_eq!(dep("pacman").constraint, None);
        for (text, want_name, op, version) in [
            ("glibc>=2.42", "glibc", DepOp::Ge, "2.42"),
            ("glibc<=2.42", "glibc", DepOp::Le, "2.42"),
            ("glibc<2", "glibc", DepOp::Lt, "2"),
            ("glibc>2", "glibc", DepOp::Gt, "2"),
            ("libjack.so=0-64", "libjack.so", DepOp::Eq, "0-64"),
            ("foo=1:2.0-1", "foo", DepOp::Eq, "1:2.0-1"),
            // The description goes first, at `": "` only.
            ("foo>=1: needed for bar=2", "foo", DepOp::Ge, "1"),
        ] {
            let parsed = dep(text);
            assert_eq!(parsed.name, name(want_name), "{text}");
            assert_eq!(parsed.constraint, Some((op, version.to_string())), "{text}");
            assert_eq!(Depend::parse(&parsed.to_string()), Some(parsed.clone()));
        }
        assert_eq!(dep("old: renamed upstream").constraint, None);
        // `<` is looked for before `=`: this name is not one.
        assert_eq!(Depend::parse("foo=1<2"), None);
        for bad in [
            "",
            "foo>=",
            "foo=",
            ">=1",
            "foo bar",
            "-foo",
            "foo>=1 2",
            "foo>=1\u{e9}",
        ] {
            assert_eq!(Depend::parse(bad), None, "{bad:?}");
        }
        let long = format!("foo={}", "1".repeat(MAX_DEP_VERSION_BYTES + 1));
        assert_eq!(Depend::parse(&long), None);
        let edge = format!("foo={}", "1".repeat(MAX_DEP_VERSION_BYTES));
        assert!(Depend::parse(&edge).is_some());
    }

    #[test]
    fn a_dependency_is_met_by_name_and_version() {
        let pacman = name("pacman");
        for (text, version, met) in [
            ("pacman", "7.1.0-1", true),
            ("pacman>=7", "7.1.0-1", true),
            ("pacman>=7.2", "7.1.0-1", false),
            ("pacman<8", "7.1.0-1", true),
            ("pacman>7.1.0-1", "7.1.0-1", false),
            ("pacman<=7.1.0-1", "7.1.0-1", true),
            // A constraint without a release matches every release.
            ("pacman=7.1.0", "7.1.0-4", true),
            ("pacman>=7.1.0", "7.1.0-1", true),
            ("pacman>7.1.0", "7.1.0-9", false),
            // With a release, the release counts.
            ("pacman=7.1.0-2", "7.1.0-1", false),
            ("pacman", "1:0", true),
            ("pacman>=1:1", "7.1.0-1", false),
        ] {
            assert_eq!(
                dep(text).is_met_by(&pacman, version, &[]),
                met,
                "{text} by {version}"
            );
        }
        // Another name is not met by the package itself.
        assert!(!dep("libalpm.so").is_met_by(&pacman, "7.1.0-1", &[]));
    }

    #[test]
    fn a_dependency_is_met_by_a_provision_as_libalpm_matches_it() {
        let pacman = name("pacman");
        let provides = [dep("libalpm.so=15-64"), dep("unversioned")];
        for (text, met) in [
            ("libalpm.so", true),
            ("libalpm.so=15-64", true),
            ("libalpm.so>=15", true),
            ("libalpm.so>=16", false),
            // An unversioned provision only meets an unversioned dependency.
            ("unversioned", true),
            ("unversioned>=1", false),
            ("unversioned=0", false),
            ("other", false),
        ] {
            assert_eq!(
                dep(text).is_met_by(&pacman, "7.1.0-1", &provides),
                met,
                "{text}"
            );
        }
        // A provision with another operator than `=` is no version.
        let odd = [dep("libfoo>=2")];
        assert!(!dep("libfoo>=1").is_met_by(&pacman, "1", &odd));
        assert!(dep("libfoo").is_met_by(&pacman, "1", &odd));
    }
}
