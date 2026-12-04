//! Finds pacman's questions in a clean stdout.
//!
//! One pass over the lines, turning each known construct into an [`Event`]:
//! a provider menu, the "cannot be upgraded" list, a corrupted file, a key
//! import, an ignored target, a replacement, a conflict. Every shape is
//! matched **whole** (a package name cannot contain a space, so it cannot
//! forge the words around it) and every name inside is validated.
//!
//! The rule that makes the layer fail closed: a line that *ends* like a
//! prompt (`[Y/n]`, `[y/N]`, `(default=...):`) and is not one of the shapes
//! above is an [`Event::Unknown`], never ignored.
//!
//! The wording is pacman 7.1's, in the C locale, checked against recorded
//! runs (`tests/fixtures/pacman/questions/PROVENANCE.md`). The runs are
//! started with `LC_ALL=C`, but the parsers do not rely on it: a run that
//! succeeded must also show a line it positively knows (the confirmation, or
//! "there is nothing to do", see [`Walked::confirmed`]), so a transcript in
//! another language or with other wording is refused instead of read as
//! "nothing was asked".

use super::refusal::{BrokenDep, MissingDep, PkgVersion, ProviderOption, Replacement};
use super::shown::ShownText;
use crate::ident::{PackageName, RepoName, RepoPkg};

/// Most entries read from one provider menu.
const MAX_OPTIONS: usize = 10_000;

/// A recognised construct of stdout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Event {
    /// `:: Proceed with download? [Y/n]`
    ProceedDownload,
    /// `:: Proceed with installation? [Y/n]`, or for `-Rs` its counterpart
    /// `:: Do you want to remove these packages? [Y/n]`: the commit's one
    /// proceed question.
    ProceedInstall,
    Replace(Replacement),
    Providers(ProviderMenu),
    /// The list of packages that cannot be upgraded and the question about
    /// skipping them.
    Unresolvable {
        packages: Vec<PackageName>,
    },
    Corrupted {
        file: ShownText,
        reason: ShownText,
    },
    KeyImport {
        key_id: ShownText,
        uid: Option<ShownText>,
    },
    /// `:: X is in IgnorePkg/IgnoreGroup. Install anyway?`
    IgnoreInstall {
        package: PackageName,
    },
    /// The conflict question (`... Remove Y? [y/N]`).
    Conflict {
        a: PkgVersion,
        b: PkgVersion,
        reason: Option<ShownText>,
    },
    /// The line pacman prints after a refused conflict
    /// (`:: A and B are in conflict`), without the question.
    ConflictSummary {
        a: PkgVersion,
        b: PkgVersion,
        reason: Option<ShownText>,
    },
    /// `:: unable to satisfy dependency 'D' required by P`
    Unsatisfied(MissingDep),
    /// `:: removing X breaks dependency 'D' required by P`
    Breaks(BrokenDep),
    /// Ends like a prompt, matches nothing known.
    Unknown,
}

/// A provider menu as printed, with the number its prompt defaults to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProviderMenu {
    pub for_: ShownText,
    pub options: Vec<ProviderOption>,
    /// 1-based, as in the prompt.
    pub default: usize,
}

impl ProviderMenu {
    /// The entry `--noconfirm` takes.
    pub fn default_option(&self) -> Option<&ProviderOption> {
        self.options.get(self.default.checked_sub(1)?)
    }
}

/// An event and the (trimmed) line it started on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found {
    pub line: ShownText,
    pub event: Event,
}

/// Everything [`walk`] found.
#[derive(Debug, Default)]
pub(super) struct Walked {
    pub found: Vec<Found>,
    /// Lines that belong to no recognised construct and were skipped (table
    /// rows, progress lines, hook output: nearly every line of a normal
    /// run). A count, never a decision.
    pub ignored_lines: usize,
    /// pacman said ` there is nothing to do` (its sentence for an empty
    /// transaction, printed instead of the confirmation).
    pub nothing_to_do: bool,
}

impl Walked {
    /// Whether the run showed positive evidence that it was understood: the
    /// confirmation `which` ([`Event::ProceedDownload`] for the download
    /// step, [`Event::ProceedInstall`] for the commit), or the empty
    /// transaction's sentence. A transcript in another language has neither,
    /// and no prompt it holds would have been recognised either.
    pub fn confirmed(&self, which: &Event) -> bool {
        self.nothing_to_do || self.found.iter().any(|found| &found.event == which)
    }
}

/// Reads every question out of `lines`, in order.
pub(super) fn walk(lines: &[String]) -> Walked {
    let mut walked = Walked::default();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index].as_str();
        match recognise(line, &lines[index + 1..]) {
            Some((event, used)) => {
                walked.found.push(Found {
                    line: ShownText::new(line.trim()),
                    event,
                });
                index += 1 + used;
            }
            None => {
                walked.nothing_to_do |= line.trim() == "there is nothing to do";
                walked.ignored_lines += 1;
                index += 1;
            }
        }
    }
    walked
}

/// The event `line` starts, and how many following lines it consumed.
fn recognise(line: &str, rest: &[String]) -> Option<(Event, usize)> {
    if let Some(header) = provider_header(line) {
        return Some(match read_menu(header, rest) {
            Some((menu, used)) => (Event::Providers(menu), used),
            None => (Event::Unknown, 0),
        });
    }
    if is_unresolvable_header(line) {
        return Some(match read_unresolvable(rest) {
            Some((packages, used)) => (Event::Unresolvable { packages }, used),
            None => (Event::Unknown, 0),
        });
    }
    if let Some((file, reason)) = corrupted_header(line) {
        let used = usize::from(rest.first().is_some_and(|next| is_delete_prompt(next)));
        return Some((Event::Corrupted { file, reason }, used));
    }
    if is_prompt_like(line) {
        return Some((yes_no_event(line).unwrap_or(Event::Unknown), 0));
    }
    if let Some((a, b, reason)) = conflict_summary(line) {
        return Some((Event::ConflictSummary { a, b, reason }, 0));
    }
    if let Some(broken) = breaks(line) {
        return Some((Event::Breaks(broken), 0));
    }
    unsatisfied(line).map(|missing| (Event::Unsatisfied(missing), 0))
}

/// Whether a line ends the way one of pacman's prompts does. The test is
/// on the end of the line, after trailing spaces: the question text in
/// front of it does not matter.
pub(super) fn is_prompt_like(line: &str) -> bool {
    let text = line.trim_end();
    text.ends_with("[Y/n]")
        || text.ends_with("[y/N]")
        || (text.contains("(default=") && text.ends_with("):"))
}

pub(super) fn yes_no_event(line: &str) -> Option<Event> {
    let text = line.trim_end();
    let (body, default_yes) = match text.strip_suffix("[Y/n]") {
        Some(body) => (body.trim_end(), true),
        None => (text.strip_suffix("[y/N]")?.trim_end(), false),
    };
    let body = body.strip_prefix(":: ")?;
    if default_yes {
        if body == "Proceed with download?" {
            return Some(Event::ProceedDownload);
        }
        if body == "Proceed with installation?" || body == "Do you want to remove these packages?" {
            return Some(Event::ProceedInstall);
        }
        if let Some(replacement) = replace_question(body) {
            return Some(Event::Replace(replacement));
        }
        if let Some(name) = body.strip_suffix(" is in IgnorePkg/IgnoreGroup. Install anyway?") {
            return Some(Event::IgnoreInstall {
                package: name.parse().ok()?,
            });
        }
        if let Some(rest) = body.strip_prefix("Import PGP key ") {
            let (key_id, uid) = key_import_question(rest)?;
            return Some(Event::KeyImport { key_id, uid });
        }
        None
    } else {
        let (a, b, reason, tail) = conflict_parts(body)?;
        // pacman always offers to remove the second package.
        let removed = tail
            .strip_prefix(". Remove ")?
            .strip_suffix('?')?
            .parse::<PackageName>()
            .ok()?;
        (removed == b.name).then_some(Event::Conflict { a, b, reason })
    }
}

/// `Replace old with repo/new?`, after the `:: `.
fn replace_question(body: &str) -> Option<Replacement> {
    let (old, new) = body
        .strip_prefix("Replace ")?
        .strip_suffix('?')?
        .split_once(" with ")?;
    Some(Replacement {
        old: old.parse().ok()?,
        new: new.parse::<RepoPkg>().ok()?,
    })
}

/// `KEYID, "uid"?` or `KEYID?`, after `Import PGP key `. The key id is hex.
fn key_import_question(rest: &str) -> Option<(ShownText, Option<ShownText>)> {
    let rest = rest.strip_suffix('?')?;
    let (id, uid) = match rest.split_once(", \"") {
        // An empty user id is no user id (it would render as " ()").
        Some((id, uid)) => (
            id,
            Some(uid.strip_suffix('"')?).filter(|uid| !uid.is_empty()),
        ),
        None => (rest, None),
    };
    let hex = (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit());
    hex.then(|| (ShownText::new(id), uid.map(ShownText::new)))
}

/// `A and B are in conflict[ (reason)]` followed by what is left of the
/// line.
fn conflict_parts(body: &str) -> Option<(PkgVersion, PkgVersion, Option<ShownText>, &str)> {
    let (a, rest) = body.split_once(" and ")?;
    let (b, rest) = rest.split_once(" are in conflict")?;
    let (reason, tail) = match rest.strip_prefix(" (") {
        Some(inside) => {
            let (reason, tail) = inside.split_once(')')?;
            (Some(ShownText::new(reason)), tail)
        }
        None => (None, rest),
    };
    Some((pkg_version(a)?, pkg_version(b)?, reason, tail))
}

fn conflict_summary(line: &str) -> Option<(PkgVersion, PkgVersion, Option<ShownText>)> {
    let (a, b, reason, tail) = conflict_parts(line.strip_prefix(":: ")?.trim_end())?;
    tail.is_empty().then_some((a, b, reason))
}

/// `name-version-release` into its parts. A version never holds a `-`, so
/// the two last dashes split it.
pub(super) fn pkg_version(text: &str) -> Option<PkgVersion> {
    let mut parts = text.rsplitn(3, '-');
    let (release, version, name) = (parts.next()?, parts.next()?, parts.next()?);
    if !is_version(version) || !is_release(release) {
        return None;
    }
    Some(PkgVersion {
        name: name.parse().ok()?,
        version: ShownText::new(&format!("{version}-{release}")),
    })
}

/// `[epoch:]pkgver`, as makepkg's `check_pkgver` allows it: any printable
/// ASCII except `-`, `/`, `:` and space, with a numeric epoch before the one
/// `:` (so `1.0@rc` and `1.0!` are versions).
fn is_version(text: &str) -> bool {
    let (epoch, pkgver) = match text.split_once(':') {
        Some((epoch, pkgver)) => (Some(epoch), pkgver),
        None => (None, text),
    };
    epoch.is_none_or(|epoch| !epoch.is_empty() && epoch.bytes().all(|b| b.is_ascii_digit()))
        && !pkgver.is_empty()
        && pkgver
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'-' | b'/' | b':'))
}

/// The release: makepkg wants digits with an optional `.digits`; pacman
/// builds in other tools write letters too, so any of `[A-Za-z0-9._+]`.
fn is_release(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+'))
}

/// `:: There are N providers available for X:` (the singular, which pacman
/// does not print for a lone provider, has no colon): `(N, X)`.
pub(super) fn provider_header(line: &str) -> Option<(usize, &str)> {
    let rest = line.strip_prefix(":: There ")?;
    let rest = rest
        .strip_prefix("are ")
        .or_else(|| rest.strip_prefix("is "))?;
    let (count, rest) = rest.split_once(' ')?;
    let what = rest
        .strip_prefix("providers available for ")
        .or_else(|| rest.strip_prefix("provider available for "))?;
    let what = what.trim_end().trim_end_matches(':');
    (!what.is_empty() && !what.contains(char::is_whitespace)).then_some(())?;
    Some((count.parse().ok()?, what))
}

/// The menu after its header: `:: Repository R` headings, numbered entries
/// (numbering continues across repositories), blank lines, then the prompt.
/// `None` if anything else turns up first, the count of the header is not
/// the count of entries, or the prompt's default is not an entry.
fn read_menu(header: (usize, &str), rest: &[String]) -> Option<(ProviderMenu, usize)> {
    let (count, what) = header;
    let mut options: Vec<ProviderOption> = Vec::new();
    let mut repo: Option<RepoName> = None;
    for (used, line) in rest.iter().enumerate() {
        if let Some(name) = line.strip_prefix(":: Repository ") {
            repo = Some(name.trim_end().parse().ok()?);
        } else if line.trim().is_empty() {
            continue;
        } else if let Some(default) = enter_number(line) {
            let valid = count == options.len() && (1..=options.len()).contains(&default);
            return valid.then(|| {
                (
                    ProviderMenu {
                        for_: ShownText::new(what),
                        options,
                        default,
                    },
                    used + 1,
                )
            });
        } else {
            let mut tokens = line.split_whitespace();
            while let Some(number) = tokens.next() {
                let expected = options.len() + 1;
                if number.strip_suffix(')')?.parse::<usize>().ok()? != expected
                    || expected > MAX_OPTIONS
                {
                    return None;
                }
                options.push(ProviderOption {
                    repo: repo.clone(),
                    name: tokens.next()?.parse().ok()?,
                });
            }
        }
    }
    None
}

/// The default of `Enter a number (default=N): `.
fn enter_number(line: &str) -> Option<usize> {
    line.trim_end()
        .strip_prefix("Enter a number (default=")?
        .strip_suffix("):")?
        .parse()
        .ok()
}

pub(super) fn is_unresolvable_header(line: &str) -> bool {
    matches!(
        line.trim_end(),
        ":: The following package cannot be upgraded due to unresolvable dependencies:"
            | ":: The following packages cannot be upgraded due to unresolvable dependencies:"
    )
}

/// The names under the header, a blank line and the skip question. `None`
/// if the list is empty or holds anything but names.
fn read_unresolvable(rest: &[String]) -> Option<(Vec<PackageName>, usize)> {
    let mut packages = Vec::new();
    for (used, line) in rest.iter().enumerate() {
        if matches!(
            line.trim_end(),
            ":: Do you want to skip the above package for this upgrade? [y/N]"
                | ":: Do you want to skip the above packages for this upgrade? [y/N]"
        ) {
            return (!packages.is_empty()).then_some((packages, used + 1));
        }
        for token in line.split_whitespace() {
            packages.push(token.parse().ok()?);
            if packages.len() > MAX_OPTIONS {
                return None;
            }
        }
    }
    None
}

/// `:: File F is corrupted (reason).`
pub(super) fn corrupted_header(line: &str) -> Option<(ShownText, ShownText)> {
    let rest = line.strip_prefix(":: File ")?;
    let (file, rest) = rest.split_once(" is corrupted (")?;
    let reason = rest.trim_end().strip_suffix(").")?;
    (!file.is_empty()).then(|| (ShownText::new(file), ShownText::new(reason)))
}

pub(super) fn is_delete_prompt(line: &str) -> bool {
    line.trim_end() == "Do you want to delete it? [Y/n]"
}

/// `:: unable to satisfy dependency 'D' required by P`
fn unsatisfied(line: &str) -> Option<MissingDep> {
    let rest = line.strip_prefix(":: unable to satisfy dependency '")?;
    let (dependency, required_by) = rest.split_once("' required by ")?;
    Some(MissingDep {
        dependency: ShownText::new(dependency),
        required_by: required_by.trim_end().parse().ok()?,
    })
}

/// `:: removing X breaks dependency 'D' required by P`
fn breaks(line: &str) -> Option<BrokenDep> {
    let rest = line.strip_prefix(":: removing ")?;
    let (removing, rest) = rest.split_once(" breaks dependency '")?;
    let (dependency, required_by) = rest.split_once("' required by ")?;
    Some(BrokenDep {
        removing: removing.parse().ok()?,
        dependency: ShownText::new(dependency),
        required_by: required_by.trim_end().parse().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    fn events(text: &str) -> Vec<Event> {
        walk(&lines(text))
            .found
            .into_iter()
            .map(|found| found.event)
            .collect()
    }

    #[test]
    fn a_broken_dependency_is_read_whole_or_not_at_all() {
        let walked = walk(&lines(
            ":: removing libvlc breaks dependency 'libvlc>=3' required by vlc",
        ));
        assert_eq!(
            walked.found[0].event,
            Event::Breaks(BrokenDep {
                removing: "libvlc".parse().unwrap(),
                dependency: ShownText::new("libvlc>=3"),
                required_by: "vlc".parse().unwrap(),
            })
        );
        for line in [
            ":: removing -x breaks dependency 'd' required by vlc",
            ":: removing libvlc breaks dependency 'd' required by -y",
            ":: removing libvlc breaks dependency d required by vlc",
            "removing libvlc breaks dependency 'd' required by vlc",
        ] {
            assert!(
                !walk(&lines(line))
                    .found
                    .iter()
                    .any(|found| matches!(found.event, Event::Breaks(_))),
                "{line}"
            );
        }
    }

    #[test]
    fn a_prompt_is_recognised_by_its_end() {
        for yes in [
            "x [Y/n] ",
            "x [y/N]",
            "Enter a number (default=1): ",
            "Enter a selection (default=all): ",
            ":: Whatever? [Y/n]   ",
        ] {
            assert!(is_prompt_like(yes), "{yes:?}");
        }
        for no in [
            "",
            "[Y/n] in the middle of a line",
            "Enter a number",
            "resolving dependencies...",
            " core downloading...",
        ] {
            assert!(!is_prompt_like(no), "{no:?}");
        }
    }

    #[test]
    fn a_menu_is_read_whole_or_not_at_all() {
        let good = ":: There are 3 providers available for foo:\n\
                    :: Repository core\n   1) a  2) b\n:: Repository extra\n   3) c\n\n\
                    Enter a number (default=2): \n";
        let [Event::Providers(menu)] = &events(good)[..] else {
            panic!("{:?}", events(good))
        };
        assert_eq!(menu.options.len(), 3);
        assert_eq!(menu.options[2].repo.as_ref().unwrap().as_str(), "extra");
        assert_eq!(menu.default_option().unwrap().name.as_str(), "b");

        for (bad, why) in [
            // The header counts 3, the menu lists 2.
            (good.replace("2) b", "").replace("3) c", "2) c"), "count"),
            (
                good.replace("default=2", "default=4"),
                "default out of range",
            ),
            (good.replace("default=2", "default=0"), "default zero"),
            (good.replace("3) c", "5) c"), "numbering"),
            (good.replace("3) c", "3) c d"), "stray token"),
            (good.replace("3) c", "3) -x"), "bad name"),
            (
                good.replace(":: Repository extra", ":: Repository"),
                "bad repo",
            ),
            (
                good.replace("Enter a number (default=2): ", "extra"),
                "no prompt",
            ),
        ] {
            let found = events(&bad);
            assert!(!found.is_empty(), "{why}");
            assert!(
                found.iter().all(|e| !matches!(e, Event::Providers(_))),
                "{why}: {found:?}"
            );
            assert!(found.contains(&Event::Unknown), "{why}: {found:?}");
        }
        // A menu cut short by EOF.
        assert_eq!(
            events(":: There are 2 providers available for foo:\n   1) a  2) b\n"),
            [Event::Unknown]
        );
    }

    #[test]
    fn a_standalone_prompt_is_unknown() {
        assert_eq!(events("Enter a number (default=1): \n"), [Event::Unknown]);
        assert_eq!(
            events("Enter a selection (default=all): \n"),
            [Event::Unknown]
        );
        assert_eq!(events(":: Surprise? [y/N] \n"), [Event::Unknown]);
        // The right words with the wrong default are not the known question.
        assert_eq!(
            events(":: Proceed with download? [y/N] \n"),
            [Event::Unknown]
        );
        assert_eq!(
            events(":: Replace a with extra/b? [y/N] \n"),
            [Event::Unknown]
        );
    }

    #[test]
    fn conflicts_with_and_without_a_reason() {
        let with = ":: pipewire-jack-1:1.6.9-1 and jack2-1.9.22-2 are in conflict (jack). Remove jack2? [y/N] ";
        let [Event::Conflict { a, b, reason }] = &events(with)[..] else {
            panic!()
        };
        assert_eq!(a.name.as_str(), "pipewire-jack");
        assert_eq!(a.version.as_str(), "1:1.6.9-1");
        assert_eq!(b.name.as_str(), "jack2");
        assert_eq!(reason.as_ref().unwrap().as_str(), "jack");

        let without = ":: a-1-1 and b-2-1 are in conflict. Remove b? [y/N] ";
        assert!(matches!(
            &events(without)[..],
            [Event::Conflict { reason: None, .. }]
        ));
        // pacman removes the second package: any other name is not its
        // question.
        assert_eq!(
            events(":: a-1-1 and b-2-1 are in conflict. Remove a? [y/N] "),
            [Event::Unknown]
        );
        // A version needs its release.
        assert_eq!(
            events(":: a-1 and b-2-1 are in conflict. Remove b? [y/N] "),
            [Event::Unknown]
        );
        // The summary line after a refused conflict.
        assert!(matches!(
            &events(":: a-1-1 and b-2-1 are in conflict")[..],
            [Event::ConflictSummary { reason: None, .. }]
        ));
        assert!(matches!(
            &events(":: a-1-1 and b-2-1 are in conflict (jack)")[..],
            [Event::ConflictSummary {
                reason: Some(_),
                ..
            }]
        ));
    }

    #[test]
    fn versions_follow_makepkgs_rule() {
        for yes in [
            "1.0",
            "1:1.6.9",
            "1.0@rc",
            "1.0!",
            "17.0+r98+gb096704c0",
            "2026d",
            "0",
        ] {
            assert!(is_version(yes), "{yes}");
        }
        for no in [
            "",
            "1:",
            ":1",
            "a:1",
            "1:2:3",
            "1-0",
            "1/0",
            "1 0",
            "1.0\u{e9}",
            "1\t",
        ] {
            assert!(!is_version(no), "{no:?}");
        }
        for yes in ["1", "1.1", "2_b", "1+x"] {
            assert!(is_release(yes), "{yes}");
        }
        for no in ["", "1-1", "1/1", "1 1"] {
            assert!(!is_release(no), "{no:?}");
        }
    }

    /// A key id is 8 to 64 hex digits, not more, not fewer.
    #[test]
    fn key_ids_are_bounded() {
        let key = |id: &str| events(&format!(":: Import PGP key {id}? [Y/n] "));
        assert!(matches!(&key("ABCD1234")[..], [Event::KeyImport { .. }]));
        assert!(matches!(
            &key(&"a".repeat(64))[..],
            [Event::KeyImport { .. }]
        ));
        assert_eq!(key("ABCD123"), [Event::Unknown]);
        assert_eq!(key(&"a".repeat(65)), [Event::Unknown]);
    }

    /// A menu with more options than the cap is not read as a menu.
    #[test]
    fn a_menu_over_the_option_cap_is_an_unknown_question() {
        let menu = |count: usize| {
            let mut text =
                format!(":: There are {count} providers available for foo:\n:: Repository core\n");
            for n in 1..=count {
                text.push_str(&format!("   {n}) p{n}\n"));
            }
            text.push_str("\nEnter a number (default=1): \n");
            text
        };
        let [Event::Providers(read)] = &events(&menu(MAX_OPTIONS))[..] else {
            panic!()
        };
        assert_eq!(read.options.len(), MAX_OPTIONS);
        assert!(!events(&menu(MAX_OPTIONS + 1))
            .iter()
            .any(|event| matches!(event, Event::Providers(_))));
    }

    #[test]
    fn keys_files_and_ignored_targets() {
        let [Event::KeyImport { key_id, uid }] =
            &events(":: Import PGP key C06086337C50773E, \"A B <a@b.c>\"? [Y/n] ")[..]
        else {
            panic!()
        };
        assert_eq!(key_id.as_str(), "C06086337C50773E");
        assert_eq!(uid.as_ref().unwrap().as_str(), "A B <a@b.c>");
        assert!(matches!(
            &events(":: Import PGP key C06086337C50773E? [Y/n] ")[..],
            [Event::KeyImport { uid: None, .. }]
        ));
        // A key id is hex.
        assert_eq!(events(":: Import PGP key nothex? [Y/n] "), [Event::Unknown]);

        let corrupted = ":: File /var/cache/pacman/pkg/t.pkg.tar.zst is corrupted (invalid or corrupted package (PGP signature)).\nDo you want to delete it? [Y/n] \n";
        let [Event::Corrupted { file, reason }] = &events(corrupted)[..] else {
            panic!()
        };
        assert_eq!(file.as_str(), "/var/cache/pacman/pkg/t.pkg.tar.zst");
        assert_eq!(
            reason.as_str(),
            "invalid or corrupted package (PGP signature)"
        );
        // The delete question alone is a prompt nobody explained.
        assert_eq!(
            events("Do you want to delete it? [Y/n] \n"),
            [Event::Unknown]
        );

        assert!(matches!(
            &events(":: tree is in IgnorePkg/IgnoreGroup. Install anyway? [Y/n] ")[..],
            [Event::IgnoreInstall { .. }]
        ));
    }

    #[test]
    fn the_unresolvable_list_needs_names_and_its_question() {
        let good = ":: The following packages cannot be upgraded due to unresolvable dependencies:\n      a  b\n      c\n\n:: Do you want to skip the above packages for this upgrade? [y/N] \n";
        let [Event::Unresolvable { packages }] = &events(good)[..] else {
            panic!()
        };
        assert_eq!(packages.len(), 3);
        assert_eq!(
            events(&good.replace("      c", "      -c")),
            [Event::Unknown, Event::Unknown]
        );
        // No question after the list.
        assert_eq!(events(good.split("\n\n").next().unwrap()), [Event::Unknown]);
    }

    #[test]
    fn names_with_trigger_words_make_no_question() {
        // Valid names that spell parts of pacman's sentences. They sit in
        // table rows, download lines and hook lines, never at the end of a
        // line shaped like a prompt.
        let text = "\
core/providers-available-for-x  1.0-1   0.1 MiB
extra/Proceed-with-download     1.0-1   0.1 MiB
 Replace-a-with-b-1.0-1-x86_64 downloading...
installing Remove-jack2...
extra/y-N 1.0-1 0.1 MiB
";
        assert!(events(text).is_empty(), "{:?}", events(text));
    }
}
