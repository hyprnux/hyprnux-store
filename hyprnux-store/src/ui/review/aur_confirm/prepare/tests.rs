//! The check of the moment of a row installed outside the store, held to
//! the AUR's `info` answer of the fixture (`zqxpaint`, its own base, first
//! submitted at 1 500 000 000) and to a fake sync list.

use std::cell::Cell;

use super::*;
use crate::aur::archive::{read_info, InfoError};
use crate::sources::updates::community::Exclusion;

const INFO: &[u8] = include_bytes!("../../../../../tests/fixtures/aur/rpc/info-zqxpaint.json");
const SUBMITTED: u64 = 1_500_000_000;

fn answer() -> Vec<AurPackage> {
    read_info(INFO).expect("the fixture reads")
}

fn check(base: Option<&str>, date: Option<u64>, group: bool) -> HandCheck {
    HandCheck {
        name: "zqxpaint".parse().unwrap(),
        local_base: base.map(|base| base.parse().unwrap()),
        install_date: date,
        group,
    }
}

fn why(refusal: Result<(), HandRefusal>) -> Exclusion {
    match refusal {
        Err(HandRefusal::NotEligible { why, .. }) => why,
        other => panic!("not a refusal of eligibility: {other:?}"),
    }
}

#[test]
fn the_group_takes_only_the_recipe_installed_still_the_aurs() {
    let answer = answer();
    // The same base, the recipe there at the install: eligible.
    assert!(check(Some("zqxpaint"), Some(SUBMITTED), true)
        .fresh(&answer)
        .is_ok());
    // What the AUR says now decides, not what the archive said.
    assert_eq!(
        why(check(Some("zqxpaint"), Some(SUBMITTED - 1), true).fresh(&answer)),
        Exclusion::Recreated
    );
    assert_eq!(
        why(check(Some("zqxother"), Some(SUBMITTED), true).fresh(&answer)),
        Exclusion::OtherRecipe
    );
    assert_eq!(
        why(check(None, Some(SUBMITTED), true).fresh(&answer)),
        Exclusion::OtherRecipe
    );
    assert_eq!(
        why(check(Some("zqxpaint"), None, true).fresh(&answer)),
        Exclusion::Unknown
    );
}

#[test]
fn a_name_the_aur_does_not_list_gets_no_review() {
    for group in [false, true] {
        let refused = check(Some("zqxpaint"), Some(SUBMITTED), group).fresh(&[]);
        assert!(
            matches!(&refused, Err(HandRefusal::NotListed(name)) if name.as_str() == "zqxpaint"),
            "{refused:?}"
        );
        // Another name's answer is not this one's.
        let mut other = answer();
        other[0].name = "zqxtool".parse().unwrap();
        assert!(matches!(
            check(Some("zqxpaint"), Some(SUBMITTED), group).fresh(&other),
            Err(HandRefusal::NotListed(_))
        ));
    }
}

/// Its own line (not the group's) asks only that the AUR answers and lists
/// it: the person chose that app, and its review says the rest.
#[test]
fn its_own_line_needs_only_the_aurs_answer() {
    let answer = answer();
    for (base, date) in [
        (Some("zqxother"), Some(SUBMITTED)),
        (Some("zqxpaint"), Some(1)),
        (None, None),
    ] {
        assert!(check(base, date, false).fresh(&answer).is_ok());
    }
}

#[test]
fn a_recipe_declaring_a_package_a_repository_lists_is_refused() {
    let declared: Vec<PackageName> = ["zqxpaint", "zqxpaint-data", "zqxlib"]
        .iter()
        .map(|name| name.parse().unwrap())
        .collect();
    let refused = HandCheck::sync_repos(&declared, |name| name.as_str() == "zqxlib");
    assert!(
        matches!(&refused, Err(HandRefusal::SyncRepo(name)) if name.as_str() == "zqxlib"),
        "{refused:?}"
    );
    assert!(HandCheck::sync_repos(&declared, |_| false).is_ok());
    assert!(HandCheck::sync_repos(&[], |_| true).is_ok());
}

// These tests reach the check through `check_hand` only: `RealPreparer::prepare`,
// which calls it, uses the real network, so removing that call fails no test.

/// The refusals `fresh` can give, each with the check that gives it.
fn refusals() -> Vec<(HandCheck, HandRefusal)> {
    let eligible = |why| HandRefusal::NotEligible {
        name: "zqxpaint".parse().unwrap(),
        why,
    };
    vec![
        (
            check(Some("zqxpaint"), Some(SUBMITTED - 1), true),
            eligible(Exclusion::Recreated),
        ),
        (
            check(Some("zqxother"), Some(SUBMITTED), true),
            eligible(Exclusion::OtherRecipe),
        ),
        (
            check(Some("zqxpaint"), None, true),
            eligible(Exclusion::Unknown),
        ),
    ]
}

/// What the check of the moment answers with the AUR's `answer`, and how
/// many times it asked the AUR.
fn run_check(hand: &HandCheck, answer: Vec<AurPackage>) -> (Result<(), PrepareFailure>, u32) {
    let calls = Cell::new(0);
    let result = check_hand(hand, || {
        calls.set(calls.get() + 1);
        Ok(answer)
    });
    (result, calls.get())
}

#[test]
fn a_fresh_answer_passes_the_check_after_one_fetch() {
    for group in [false, true] {
        let (result, calls) = run_check(&check(Some("zqxpaint"), Some(SUBMITTED), group), answer());
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(calls, 1);
    }
}

#[test]
fn each_refusal_of_the_answer_is_the_prepares_failure() {
    for (hand, refusal) in refusals() {
        let (result, calls) = run_check(&hand, answer());
        assert_eq!(calls, 1);
        match (result, refusal) {
            (
                Err(PrepareFailure::Hand(HandRefusal::NotEligible { name, why })),
                HandRefusal::NotEligible {
                    name: wanted_name,
                    why: wanted_why,
                },
            ) => {
                assert_eq!(name, wanted_name);
                assert_eq!(why, wanted_why);
            }
            (other, wanted) => panic!("{other:?} is not {wanted:?}"),
        }
    }
    // A name the AUR does not list, with or without the group's check.
    for group in [false, true] {
        let (result, _) = run_check(&check(Some("zqxpaint"), Some(SUBMITTED), group), Vec::new());
        assert!(
            matches!(&result, Err(PrepareFailure::Hand(HandRefusal::NotListed(name)))
                if name.as_str() == "zqxpaint"),
            "{result:?}"
        );
    }
}

/// An answer that could not be had is not an empty one: it is told as
/// itself, not as a name the AUR does not list.
#[test]
fn a_fetch_that_fails_is_the_prepares_failure() {
    for group in [false, true] {
        let hand = check(Some("zqxpaint"), Some(SUBMITTED), group);
        let calls = Cell::new(0);
        let result = check_hand(&hand, || {
            calls.set(calls.get() + 1);
            Err(HandRefusal::Answer {
                name: "zqxpaint".parse().unwrap(),
                why: InfoError::Refused,
            })
        });
        assert_eq!(calls.get(), 1);
        assert!(
            matches!(&result, Err(PrepareFailure::Hand(HandRefusal::Answer {
                name,
                why: InfoError::Refused,
            })) if name.as_str() == "zqxpaint"),
            "{result:?}"
        );
    }
}
