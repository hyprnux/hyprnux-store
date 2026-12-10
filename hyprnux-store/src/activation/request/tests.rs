use super::*;
use crate::activation::testing::{demo, id, other};

fn loaded() -> Vec<Entry> {
    vec![demo(), other()]
}

fn parse_with(text: &str, running: Option<&str>) -> Result<Request, RequestError> {
    let running = running.map(id);
    parse(text.as_bytes(), &loaded(), running.as_ref())
}

fn ask(text: &str) -> Result<Request, RequestError> {
    parse_with(text, None)
}

#[test]
fn an_install_and_a_plan_name_a_loaded_entry() {
    assert_eq!(
        ask(r#"{"v":1,"op":"install","entry":"demo"}"#),
        Ok(Request {
            op: Op::Install,
            entry: Some(id("demo"))
        })
    );
    assert_eq!(
        ask(r#"{"v":1,"op":"plan","entry":"other"}"#),
        Ok(Request {
            op: Op::Plan,
            entry: Some(id("other"))
        })
    );
    // The order of the keys is not part of the grammar.
    assert_eq!(
        ask(r#"{"entry":"demo","op":"install","v":1}"#),
        Ok(Request {
            op: Op::Install,
            entry: Some(id("demo"))
        })
    );
}

#[test]
fn an_entry_that_is_not_loaded_is_refused_whatever_its_shape() {
    for text in [
        r#"{"v":1,"op":"install","entry":"absent"}"#,
        r#"{"v":1,"op":"plan","entry":"nobody"}"#,
        // Not even an id.
        r#"{"v":1,"op":"install","entry":"../demo"}"#,
        r#"{"v":1,"op":"install","entry":"Demo"}"#,
        r#"{"v":1,"op":"install","entry":""}"#,
        r#"{"v":1,"op":"install","entry":"hyprnux-demo"}"#,
    ] {
        assert_eq!(ask(text), Err(RequestError::EntryUnknown), "{text}");
    }
}

#[test]
fn an_install_or_a_plan_needs_its_entry() {
    for op in ["install", "plan"] {
        assert_eq!(
            ask(&format!(r#"{{"v":1,"op":"{op}"}}"#)),
            Err(RequestError::EntryMissing)
        );
        assert_eq!(
            ask(&format!(r#"{{"v":1,"op":"{op}","entry":null}}"#)),
            Err(RequestError::EntryMissing)
        );
    }
}

#[test]
fn a_cancellation_names_the_running_entry_or_none() {
    let any = Ok(Request {
        op: Op::Cancel,
        entry: None,
    });
    assert_eq!(ask(r#"{"v":1,"op":"cancel"}"#), any);
    assert_eq!(parse_with(r#"{"v":1,"op":"cancel"}"#, Some("demo")), any);
    assert_eq!(
        parse_with(r#"{"v":1,"op":"cancel","entry":"demo"}"#, Some("demo")),
        Ok(Request {
            op: Op::Cancel,
            entry: Some(id("demo"))
        })
    );
    // Another loaded entry, or nothing running: not a cancellation of it.
    assert_eq!(
        parse_with(r#"{"v":1,"op":"cancel","entry":"other"}"#, Some("demo")),
        Err(RequestError::NotRunning)
    );
    assert_eq!(
        ask(r#"{"v":1,"op":"cancel","entry":"demo"}"#),
        Err(RequestError::NotRunning)
    );
    // An entry that is not loaded is refused before that.
    assert_eq!(
        parse_with(r#"{"v":1,"op":"cancel","entry":"absent"}"#, Some("demo")),
        Err(RequestError::EntryUnknown)
    );
}

#[test]
fn the_grammar_is_closed() {
    for (text, why) in [
        ("", RequestError::Empty),
        ("  ", RequestError::NotAnObject),
        (
            " {\"v\":1,\"op\":\"plan\",\"entry\":\"demo\"}",
            RequestError::NotAnObject,
        ),
        ("\"install\"", RequestError::NotAnObject),
        ("[1]", RequestError::NotAnObject),
        ("null", RequestError::NotAnObject),
        ("{", RequestError::Grammar),
        ("{}", RequestError::Grammar),
        (r#"{"v":1}"#, RequestError::Grammar),
        (r#"{"op":"plan","entry":"demo"}"#, RequestError::Grammar),
        (
            r#"{"v":1,"op":"plan","entry":"demo","extra":1}"#,
            RequestError::Grammar,
        ),
        (
            r#"{"v":"1","op":"plan","entry":"demo"}"#,
            RequestError::Grammar,
        ),
        (r#"{"v":1,"op":7,"entry":"demo"}"#, RequestError::Grammar),
        (r#"{"v":1,"op":"plan","entry":3}"#, RequestError::Grammar),
        (
            r#"{"v":1,"op":"plan","entry":"demo"} {"v":1}"#,
            RequestError::Grammar,
        ),
        (
            r#"{"v":2,"op":"plan","entry":"demo"}"#,
            RequestError::Format,
        ),
        (
            r#"{"v":0,"op":"plan","entry":"demo"}"#,
            RequestError::Format,
        ),
        (
            r#"{"v":1,"op":"remove","entry":"demo"}"#,
            RequestError::Operation,
        ),
        (
            r#"{"v":1,"op":"Install","entry":"demo"}"#,
            RequestError::Operation,
        ),
        (
            r#"{"v":1,"op":"install-demo","entry":"demo"}"#,
            RequestError::Operation,
        ),
    ] {
        assert_eq!(ask(text), Err(why), "{text}");
    }
}

#[test]
fn a_request_is_bounded() {
    let padded = format!(
        r#"{{"v":1,"op":"plan","entry":"demo","pad":"{}"}}"#,
        "x".repeat(600)
    );
    assert_eq!(ask(&padded), Err(RequestError::TooLarge));
    // Exactly the cap is read, and refused for what it is.
    let at_cap = vec![b'{'; REQUEST_BYTES_MAX as usize];
    assert_eq!(parse(&at_cap, &loaded(), None), Err(RequestError::Grammar));
    let over = vec![b'{'; REQUEST_BYTES_MAX as usize + 1];
    assert_eq!(parse(&over, &loaded(), None), Err(RequestError::TooLarge));
}

#[test]
fn bytes_that_are_not_text_are_refused() {
    assert_eq!(
        parse(&[0xff, 0xfe, b'{'], &loaded(), None),
        Err(RequestError::NotAnObject)
    );
    assert_eq!(
        parse(b"{\xff}", &loaded(), None),
        Err(RequestError::Grammar)
    );
}

#[test]
fn no_operation_word_is_written_in_the_code_of_an_entry() {
    // The grammar knows the three operations, never an action name: no
    // `install-<id>` word is ever accepted, a loaded id or not.
    assert_eq!(
        ask(r#"{"v":1,"op":"install-demo","entry":"demo"}"#),
        Err(RequestError::Operation)
    );
    assert_eq!(
        [Op::Install, Op::Plan, Op::Cancel].map(Op::word),
        ["install", "plan", "cancel"]
    );
}
