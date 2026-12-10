//! A plan, as the page shows it: the answer of `headless::run::plan` read
//! back into the three words `loading`, `ready` and `failed`, and a size in
//! megabytes. The plan line is the service's own (it calls the function in
//! process), but it is read like any text: a field that is not there or not
//! a number means `failed`.

use serde_json::Value;

use super::state::Plan;

/// One megabyte, as a page counts it (10^6 bytes, not 2^20).
const MEGABYTE: u64 = 1_000_000;

/// `ceil(bytes / 10^6)`: a download is never shown as smaller than it is.
pub fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(MEGABYTE)
}

/// The plan in `line` (`{"version":1,"state":"ready","downloadBytes":N,...}`):
///
/// - `ready` is ready, with its size when the line has one;
/// - `installed` is ready with nothing to download;
/// - `refused`, `failed`, and anything else, is failed.
pub fn read(line: &str) -> Plan {
    let Ok(Value::Object(object)) = serde_json::from_str::<Value>(line) else {
        return Plan::FAILED;
    };
    if object.get("version").and_then(Value::as_u64) != Some(1) {
        return Plan::FAILED;
    }
    match object.get("state").and_then(Value::as_str) {
        Some("ready") => Plan::ready(
            object
                .get("downloadBytes")
                .and_then(Value::as_u64)
                .map(megabytes),
        ),
        Some("installed") => Plan::ready(Some(0)),
        _ => Plan::FAILED,
    }
}

#[cfg(test)]
mod tests;
