use super::*;
use crate::activation::state::PlanState;

#[test]
fn a_size_is_rounded_up_to_the_megabyte() {
    for (bytes, mb) in [
        (0, 0),
        (1, 1),
        (999_999, 1),
        (1_000_000, 1),
        (1_000_001, 2),
        (44_562, 1),
        (13_000_000, 13),
        (u64::MAX, u64::MAX.div_ceil(1_000_000)),
    ] {
        assert_eq!(megabytes(bytes), mb, "{bytes}");
    }
}

#[test]
fn a_ready_plan_carries_its_size_and_an_installed_one_nothing_to_download() {
    assert_eq!(
        read(r#"{"version":1,"state":"ready","downloadBytes":12500001,"packages":3,"upgrades":0}"#),
        Plan::ready(Some(13))
    );
    assert_eq!(
        read(r#"{"version":1,"state":"ready","downloadBytes":null,"packages":1,"upgrades":0}"#),
        Plan::ready(None)
    );
    assert_eq!(
        read("{\"version\":1,\"state\":\"installed\"}\n"),
        Plan::ready(Some(0))
    );
}

#[test]
fn everything_else_is_a_failed_plan() {
    for line in [
        r#"{"version":1,"state":"refused","cause":"rule","reason":"updates_pending"}"#,
        r#"{"version":1,"state":"failed","cause":"plan"}"#,
        r#"{"version":2,"state":"ready","downloadBytes":1}"#,
        r#"{"state":"ready","downloadBytes":1}"#,
        r#"{"version":1,"state":"later"}"#,
        r#"{"version":1,"state":7}"#,
        r#"[]"#,
        "",
        "not json",
    ] {
        assert_eq!(read(line).state, PlanState::Failed, "{line}");
    }
}

#[test]
fn a_size_that_is_not_a_number_is_not_a_size() {
    assert_eq!(
        read(r#"{"version":1,"state":"ready","downloadBytes":"7"}"#),
        Plan::ready(None)
    );
}
