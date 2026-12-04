use std::collections::HashSet;

use super::table::{EXCEPTIONS, LICENSES, NON_FREE_PREFIXES};
use super::LicenseKind::{Free, NonFree, Unknown};
use super::*;

/// The classified text and kind of one entry.
fn one(entry: &str) -> (String, LicenseKind) {
    let license = classify([entry]).unwrap();
    (license.text, license.kind)
}

fn kind(entry: &str) -> LicenseKind {
    one(entry).1
}

#[test]
fn the_table_is_sound() {
    let mut seen = HashSet::new();
    for row in LICENSES {
        assert!(seen.insert(row.id.to_ascii_lowercase()), "{} twice", row.id);
        assert!(row.id.is_ascii() && !row.id.contains(' '), "{}", row.id);
        assert!(
            !row.text.is_empty() && row.text.chars().count() <= 24 && row.text.is_ascii(),
            "{}",
            row.id
        );
        // The packager's own names carry no verdict, and a free row may not
        // fall under the non free prefixes.
        let lower = row.id.to_ascii_lowercase();
        assert!(!lower.starts_with("licenseref") && !lower.starts_with("custom"));
        if row.kind == Free {
            assert!(!NON_FREE_PREFIXES.iter().any(|p| lower.starts_with(p)));
        }
        assert_ne!(
            row.kind, Unknown,
            "{}: unknown is the absence of a row",
            row.id
        );
    }
    let mut seen = HashSet::new();
    for id in EXCEPTIONS {
        assert!(seen.insert(id.to_ascii_lowercase()), "{id} twice");
        assert!(id.is_ascii() && !id.contains(' '));
        // An exception is not a license: it classifies as nothing alone.
        assert_eq!(kind(id), Unknown, "{id}");
    }
}

#[test]
fn spdx_ids_give_a_short_text_and_a_verdict() {
    assert_eq!(one("GPL-2.0-or-later"), ("GPL 2+".into(), Free));
    assert_eq!(one("GPL-2.0-only"), ("GPL 2".into(), Free));
    assert_eq!(one("LGPL-2.1-or-later"), ("LGPL 2.1+".into(), Free));
    assert_eq!(one("MIT"), ("MIT".into(), Free));
    assert_eq!(one("Apache-2.0"), ("Apache 2.0".into(), Free));
    assert_eq!(one("BSD-3-Clause"), ("BSD 3-Clause".into(), Free));
    assert_eq!(one("CC0-1.0"), ("CC0 1.0".into(), Free));
    assert_eq!(one("OFL-1.1-RFN"), ("OFL 1.1".into(), Free));
    // SPDX ids compare without case.
    assert_eq!(one("bsd-2-clause"), ("BSD 2-Clause".into(), Free));
    assert_eq!(one("ZLIB"), ("zlib".into(), Free));
    // The deprecated spellings still on packages.
    assert_eq!(one("GPL-2.0+"), ("GPL 2+".into(), Free));
    assert_eq!(one("LGPL-2.1"), ("LGPL 2.1".into(), Free));
}

#[test]
fn legacy_arch_names_are_read() {
    assert_eq!(one("GPL2"), ("GPL 2".into(), Free));
    assert_eq!(one("GPL3"), ("GPL 3".into(), Free));
    assert_eq!(one("GPL"), ("GPL".into(), Free));
    assert_eq!(one("LGPL2.1"), ("LGPL 2.1".into(), Free));
    assert_eq!(one("Apache"), ("Apache 2.0".into(), Free));
    assert_eq!(one("APACHE"), ("Apache 2.0".into(), Free));
    assert_eq!(one("PerlArtistic"), ("Artistic 1.0 (Perl)".into(), Free));
    assert_eq!(one("MPL2"), ("MPL 2.0".into(), Free));
    // `custom` says nothing, with or without what the packager wrote.
    assert_eq!(one("custom"), ("Custom".into(), Unknown));
    assert_eq!(one("custom:"), ("Custom".into(), Unknown));
    assert_eq!(one("CUSTOM:Some License"), ("Some License".into(), Unknown));
    assert_eq!(
        one("custom:\"font embedding exception\""),
        ("font embedding exception".into(), Unknown)
    );
    // Even when the rest names a free license: it is the packager's text.
    assert_eq!(one("custom:MIT"), ("MIT".into(), Unknown));
    assert_eq!(kind("custom:BSD"), Unknown);
    // `custom` only as a whole word.
    assert_eq!(
        one("customer-license"),
        ("customer-license".into(), Unknown)
    );
}

#[test]
fn a_license_ref_or_an_unknown_id_is_never_free() {
    assert_eq!(
        one("LicenseRef-Qt-Commercial"),
        ("Qt-Commercial".into(), Unknown)
    );
    assert_eq!(
        one("LicenseRef-Public-Domain"),
        ("Public-Domain".into(), Unknown)
    );
    assert_eq!(one("licenseref-x"), ("x".into(), Unknown));
    assert_eq!(
        one("DocumentRef-spdx-tool-1.2:LicenseRef-MIT-Style-2"),
        ("MIT-Style-2".into(), Unknown)
    );
    assert_eq!(one("LicenseRef-"), ("Custom".into(), Unknown));
    // `proprietary` in a name is the packager's word, not a convention: no
    // verdict either way.
    assert_eq!(kind("LicenseRef-proprietary"), Unknown);
    assert_eq!(
        kind("LicenseRef-Proprietary-Steinberg-VST3-License"),
        Unknown
    );
    // An id the table does not hold, even a real SPDX one.
    assert_eq!(one("Bitstream-Vera"), ("Bitstream-Vera".into(), Unknown));
    assert_eq!(kind("None"), Unknown);
    // `LicenseRef` is no escape from a table id: it is another id.
    assert_eq!(kind("LicenseRef-MIT"), Unknown);
}

#[test]
fn what_an_id_states_is_not_free() {
    assert_eq!(one("CC-BY-NC-ND-4.0"), ("CC-BY-NC-ND-4.0".into(), NonFree));
    assert_eq!(kind("CC-BY-NC-SA-3.0-DE"), NonFree);
    assert_eq!(kind("cc-by-nd-2.0"), NonFree);
    assert_eq!(one("BUSL-1.1"), ("BSL 1.1".into(), NonFree));
    assert_eq!(kind("SSPL-1.0"), NonFree);
    // The permissive Creative Commons ones are free.
    assert_eq!(kind("CC-BY-SA-4.0"), Free);
    assert_eq!(kind("CC-BY-4.0"), Free);
    // The legacy `CCPL` does not say which variant.
    assert_eq!(kind("CCPL"), Unknown);
    assert_eq!(kind("CCPL:by-nc-sa"), Unknown);
}

#[test]
fn or_is_free_when_any_branch_is() {
    assert_eq!(kind("MIT OR Apache-2.0"), Free);
    assert_eq!(kind("MIT OR LicenseRef-foo"), Free);
    assert_eq!(kind("LicenseRef-foo OR MIT"), Free);
    assert_eq!(kind("CC-BY-NC-4.0 OR MIT"), Free);
    assert_eq!(kind("LicenseRef-Proprietary-X OR GPL-3.0-only"), Free);
    // The unknown branch might be the free one: no verdict.
    assert_eq!(kind("LicenseRef-foo OR LicenseRef-bar"), Unknown);
    assert_eq!(kind("LicenseRef-foo OR CC-BY-NC-4.0"), Unknown);
    // Only when every branch is known not free.
    assert_eq!(kind("CC-BY-NC-4.0 OR BUSL-1.1"), NonFree);
    assert_eq!(
        one("MIT OR Apache-2.0 OR GPL-3.0-only"),
        ("MIT / Apache 2.0 / GPL 3".into(), Free)
    );
}

#[test]
fn and_needs_every_part_free() {
    assert_eq!(
        one("MIT AND BSD-3-Clause"),
        ("MIT & BSD 3-Clause".into(), Free)
    );
    assert_eq!(kind("MIT AND LicenseRef-foo"), Unknown);
    assert_eq!(kind("LicenseRef-foo AND MIT"), Unknown);
    // One part that is known not free restricts the whole.
    assert_eq!(kind("MIT AND CC-BY-NC-4.0"), NonFree);
    assert_eq!(kind("LicenseRef-foo AND CC-BY-NC-4.0"), NonFree);
}

#[test]
fn with_needs_a_free_license_and_a_known_exception() {
    assert_eq!(
        one("GPL-2.0-only WITH Linux-syscall-note"),
        ("GPL 2 + Linux-syscall-note".into(), Free)
    );
    assert_eq!(kind("gpl-3.0-or-later with GCC-exception-3.1"), Unknown);
    assert_eq!(kind("GPL-3.0-or-later WITH gcc-exception-3.1"), Free);
    assert_eq!(kind("Apache-2.0 WITH LLVM-exception"), Free);
    // An exception the table does not hold, or a packager's own.
    assert_eq!(
        kind("GPL-2.0-only WITH LicenseRef-OpenSSL-Exception"),
        Unknown
    );
    assert_eq!(kind("GPL-2.0-only WITH Made-up-exception"), Unknown);
    // On a license that is not free it changes nothing.
    assert_eq!(kind("LicenseRef-foo WITH Linux-syscall-note"), Unknown);
    assert_eq!(kind("CC-BY-NC-4.0 WITH Linux-syscall-note"), NonFree);
    // Only an id takes an exception, and an exception is an id.
    assert_eq!(kind("(MIT OR ISC) WITH Linux-syscall-note"), Unknown);
    assert_eq!(kind("MIT WITH"), Unknown);
    assert_eq!(kind("MIT WITH AND"), Unknown);
    assert_eq!(kind("MIT WITH (Linux-syscall-note)"), Unknown);
}

#[test]
fn precedence_and_parentheses_follow_spdx() {
    // WITH binds tighter than AND, which binds tighter than OR.
    assert_eq!(
        one("GPL-2.0-only WITH Linux-syscall-note OR BSD-2-Clause"),
        ("GPL 2 + Linux-syscall-note / BSD 2-Clause".into(), Free)
    );
    // `unknown AND MIT OR GPL`: the AND is one branch, the GPL the other.
    assert_eq!(kind("LicenseRef-a AND MIT OR GPL-3.0-only"), Free);
    // Grouped the other way, the unknown part decides.
    let (text, verdict) = one("LicenseRef-a AND (MIT OR GPL-3.0-only)");
    assert_eq!(verdict, Unknown);
    assert_eq!(text, "a & (MIT / GPL 3)");
    assert_eq!(kind("(MIT AND ISC) OR LicenseRef-a"), Free);
    assert_eq!(kind("((MIT))"), Free);
    assert_eq!(kind("(GPL-2.0-only WITH Linux-syscall-note) AND MIT"), Free);
    assert_eq!(kind("GPL-3.0-only AND (GPL-3.0-only OR CDDL-1.0)"), Free);
    assert_eq!(kind("(BSL-1.0 AND Zlib) OR (BSD-2-Clause AND Zlib)"), Free);
}

#[test]
fn text_that_is_not_an_expression_is_unknown_and_shown_as_written() {
    for text in [
        "CC SA",
        "GPL and MIT",
        "mit or isc",
        "OR",
        "AND",
        "MIT OR",
        "OR MIT",
        "MIT AND AND ISC",
        "()",
        "(MIT",
        "MIT)",
        ") MIT (",
        "MIT, ISC",
        "MIT/ISC",
        "GPL v2",
    ] {
        let (shown, verdict) = one(text);
        assert_eq!(verdict, Unknown, "{text:?}");
        assert_eq!(shown, text);
    }
}

#[test]
fn a_list_reads_as_one_and_shows_its_first_two() {
    let list = |entries: &[&str]| classify(entries.iter().copied()).unwrap();
    let both = list(&["GPL-2.0-or-later", "MIT"]);
    assert_eq!((both.text.as_str(), both.kind), ("GPL 2+ & MIT", Free));
    // Free only when every entry is.
    assert_eq!(list(&["MIT", "custom"]).kind, Unknown);
    assert_eq!(list(&["MIT", "CC-BY-NC-4.0"]).kind, NonFree);
    assert_eq!(list(&["custom", "CC-BY-NC-4.0"]).kind, NonFree);
    // The text shows two and counts the rest.
    let four = list(&["MIT", "ISC", "Zlib", "X11"]);
    assert_eq!((four.text.as_str(), four.kind), ("MIT & ISC +2", Free));
    // An `OR` entry beside another is grouped.
    let grouped = list(&["MIT OR Apache-2.0", "GPL-3.0-only"]);
    assert_eq!(grouped.text, "(MIT / Apache 2.0) & GPL 3");
    // A list of one `OR` alone has no parentheses.
    assert_eq!(list(&["MIT OR Apache-2.0"]).text, "MIT / Apache 2.0");
    // Blank entries are nothing; nothing at all is no license.
    assert_eq!(list(&["", "  ", "MIT"]).text, "MIT");
    assert_eq!(classify(Vec::<&str>::new()), None);
    assert_eq!(classify(["", "   ", "\u{202e}"]), None);
}

#[test]
fn more_entries_than_read_are_never_free() {
    let free: Vec<&str> = vec!["MIT"; MAX_ENTRIES];
    assert_eq!(classify(free.iter().copied()).unwrap().kind, Free);
    let mut more = free.clone();
    more.push("MIT");
    let license = classify(more.iter().copied()).unwrap();
    assert_eq!(license.kind, Unknown);
    // The one that was not read could be the one that is not free.
    more.push("CC-BY-NC-4.0");
    assert_eq!(classify(more.iter().copied()).unwrap().kind, Unknown);
    // A verdict already not free stays so.
    let mut bad = vec!["CC-BY-NC-4.0"];
    bad.extend(vec!["MIT"; MAX_ENTRIES]);
    assert_eq!(classify(bad.iter().copied()).unwrap().kind, NonFree);
}

#[test]
fn the_text_is_bounded_and_the_input_too() {
    // A long text is cut, with an ellipsis.
    let long = ["LicenseRef-abcdefghijklmnopqrstuvwxyz0123"; 2].join(" AND ");
    let (text, _) = one(&long);
    assert_eq!(text.chars().count(), MAX_TEXT_CHARS + 1);
    assert!(text.ends_with('\u{2026}'));
    // An entry over the byte bound is not parsed: unknown, even when it is
    // `MIT` padded to look free.
    let padded = format!("MIT{}", " ".repeat(MAX_ENTRY_BYTES));
    assert_eq!(kind(&padded), Free, "trailing blanks are trimmed first");
    let over = format!("MIT OR {}", "x".repeat(MAX_ENTRY_BYTES));
    let (text, verdict) = one(&over);
    assert_eq!(verdict, Unknown);
    assert_eq!(text.chars().count(), MAX_TEXT_CHARS + 1);
    // Exactly at the bound it is read.
    let at = format!("MIT OR {}", "x".repeat(MAX_ENTRY_BYTES - 7));
    assert_eq!(at.len(), MAX_ENTRY_BYTES);
    assert_eq!(kind(&at), Free);
    // Too many words: MAX_TOKENS words alone parse, one more does not.
    let words = |n: usize| vec!["MIT"; n].join(" OR ");
    // `MIT OR MIT ...` is 2n - 1 tokens.
    assert_eq!(kind(&words(MAX_TOKENS.div_ceil(2))), Free);
    assert_eq!(kind(&words(MAX_TOKENS.div_ceil(2) + 1)), Unknown);
}

#[test]
fn nesting_is_bounded() {
    let nested = |depth: usize| format!("{}MIT{}", "(".repeat(depth), ")".repeat(depth));
    assert_eq!(kind(&nested(MAX_DEPTH)), Free);
    assert_eq!(kind(&nested(MAX_DEPTH + 1)), Unknown);
    // A string of nothing but opening parentheses, at the entry bound.
    assert_eq!(kind(&"(".repeat(MAX_ENTRY_BYTES)), Unknown);
    assert_eq!(kind(&")".repeat(MAX_ENTRY_BYTES)), Unknown);
}

#[test]
fn hostile_text_never_reaches_the_text() {
    // Non-ASCII, a direction override and control characters are dropped
    // from what is shown, and make the entry unknown.
    let (text, verdict) = one("MIT\u{202e}\u{1b}[31m evil");
    assert_eq!(verdict, Unknown);
    assert_eq!(text, "MIT[31m evil");
    assert!(text.is_ascii() && !text.chars().any(char::is_control));
    assert_eq!(one("caf\u{e9}"), ("caf".into(), Unknown));
    // A look-alike id is another id.
    assert_eq!(kind("M\u{399}T"), Unknown);
    // A NUL or a tab inside an id.
    assert_eq!(kind("MIT\0"), Unknown);
    assert_eq!(kind("MIT\tOR\tISC"), Free);
    assert_eq!(classify(["\u{202e}evil"]).unwrap().text, "evil");
}

#[test]
fn the_less_free_of_two_licenses_is_kept() {
    let license = |text: &str, kind| License {
        custom: false,
        text: text.into(),
        kind,
    };
    let free = || license("MIT", Free);
    let unknown = || license("x", Unknown);
    let non_free = || license("NC", NonFree);
    assert_eq!(free().least_free(unknown()), unknown());
    assert_eq!(unknown().least_free(free()), unknown());
    assert_eq!(free().least_free(non_free()), non_free());
    assert_eq!(non_free().least_free(unknown()), non_free());
    // A tie keeps the first.
    assert_eq!(
        license("a", Free).least_free(license("b", Free)),
        license("a", Free)
    );
}

#[test]
fn what_arch_ships_is_classified() {
    // Entries as the official repositories hold them today, with the verdict
    // that is expected; the unknown ones are packager's own words.
    let cases: &[(&str, LicenseKind)] = &[
        ("MIT", Free),
        ("GPL-2.0-or-later OR BSD-3-Clause", Free),
        ("GPL-2.0-only WITH Linux-syscall-note OR BSD-2-Clause", Free),
        (
            "(GPL-2.0-only WITH Linux-syscall-note) OR Linux-OpenIB",
            Free,
        ),
        (
            "Apache-2.0 WITH LLVM-exception AND BSD-3-Clause AND Zlib",
            Free,
        ),
        ("MIT AND BSD-3-Clause AND SGI-B-2.0", Free),
        ("GPL-3.0-only AND (GPL-3.0-only OR CDDL-1.0)", Free),
        ("GPL-3.0-or-later WITH Bison-exception-2.2", Free),
        ("Artistic-1.0-Perl OR GPL-1.0-or-later", Free),
        ("EPL-2.0 OR IPL-1.0", Free),
        ("OFL-1.1-no-RFN", Free),
        ("CC-BY-NC-ND-4.0", NonFree),
        ("BUSL-1.1", NonFree),
        ("LicenseRef-Qt-Commercial", Unknown),
        ("LicenseRef-NVIDIA", Unknown),
        (
            "LicenseRef-Proprietary-Steinberg-VST3-License OR GPL-3.0-only",
            Free,
        ),
        ("custom:Creative Commons, Attribution 3.0 Unported", Unknown),
        ("custom", Unknown),
        ("GPL-3.0-with-GCC-exception", Unknown),
        ("HPND-sell-variant", Unknown),
        ("None", Unknown),
        ("CC SA", Unknown),
    ];
    for (text, expected) in cases {
        assert_eq!(kind(text), *expected, "{text}");
    }
}

#[test]
fn no_short_text_ever_panics() {
    // Every sequence of up to four pieces of the grammar and of what breaks
    // it, through the whole classifier.
    let pieces = [
        "(",
        ")",
        "MIT",
        "OR",
        "AND",
        "WITH",
        "x",
        " ",
        "LicenseRef-a",
        "+",
        "custom:",
        "é",
    ];
    let mut stack: Vec<Vec<usize>> = vec![Vec::new()];
    let mut seen = 0usize;
    while let Some(path) = stack.pop() {
        let text: String = path.iter().map(|at| pieces[*at]).collect();
        let license = classify([text.as_str()]);
        if let Some(license) = license {
            assert!(license.text.chars().count() <= MAX_TEXT_CHARS + 1);
        }
        seen += 1;
        if path.len() < 4 {
            for at in 0..pieces.len() {
                let mut next = path.clone();
                next.push(at);
                stack.push(next);
            }
        }
    }
    assert!(seen > 20_000);
}

#[test]
fn only_a_lone_custom_or_license_ref_entry_is_a_custom_license() {
    let custom = |entries: &[&str]| classify(entries.iter().copied()).unwrap().custom;
    for entry in [
        "custom",
        "Custom",
        "custom:Some License",
        "LicenseRef-Obsidian",
        "licenseref-x",
        "DocumentRef-d:LicenseRef-Foo",
    ] {
        assert!(custom(&[entry]), "{entry}");
    }
    for entry in [
        "MIT",
        "GPL-2.0-only WITH Unknown-exception",
        "MIT OR LicenseRef-x",
        "not an expression (",
        "customer",
    ] {
        assert!(!custom(&[entry]), "{entry}");
    }
    // Beside another entry it is only a part of what was declared.
    assert!(!custom(&["GPL-2.0-only", "custom"]));
    assert!(!custom(&["custom", "custom"]));
}
