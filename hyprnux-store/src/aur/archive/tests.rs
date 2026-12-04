use super::*;
use crate::aur::fixture::{archive, entry, gz};

fn names(archive: &Archive) -> Vec<&str> {
    archive.packages.iter().map(|p| p.name.as_str()).collect()
}

#[test]
fn an_entry_reads_every_field_it_knows() {
    let read = read(&archive(&[entry("aurpaint", "Paint program")])).unwrap();
    assert_eq!(read.dropped, 0);
    let package = &read.packages[0];
    assert_eq!(package.name.as_str(), "aurpaint");
    assert_eq!(package.base.as_str(), "aurpaint");
    assert_eq!(package.version, "1.2.3-1");
    assert_eq!(package.description.as_deref(), Some("Paint program"));
    assert_eq!(
        package.upstream.as_deref(),
        Some("https://example.org/aurpaint")
    );
    assert_eq!(package.votes, 42);
    assert_eq!(package.popularity, 1.25);
    assert_eq!(package.out_of_date, None);
    assert_eq!(package.maintainer.as_deref(), Some("alice"));
    assert_eq!(package.first_submitted, 1_500_000_000);
    assert_eq!(package.last_modified, 1_700_000_000);
    assert_eq!(package.licenses, ["MIT"]);
    assert_eq!(package.keywords, ["drawing"]);
}

#[test]
fn an_empty_archive_reads_as_no_package() {
    assert_eq!(read(&gz(b"[]")).unwrap(), Archive::default());
    assert_eq!(read(&gz(b"  [ ]\n")).unwrap(), Archive::default());
}

#[test]
fn an_orphan_has_no_maintainer() {
    let orphan = entry("lonely", "x").replace(r#""Maintainer":"alice""#, r#""Maintainer":null"#);
    let read = read(&archive(&[orphan])).unwrap();
    assert_eq!(read.packages[0].maintainer, None);
    // A maintainer of nothing but controls is none too.
    let blank = entry("blank", "x").replace(r#""Maintainer":"alice""#, r#""Maintainer":"\u0007 ""#);
    assert_eq!(
        super::read(&archive(&[blank])).unwrap().packages[0].maintainer,
        None
    );
}

#[test]
fn an_out_of_date_flag_keeps_its_date() {
    let flagged = entry("stale", "x").replace(r#""OutOfDate":null"#, r#""OutOfDate":1690000000"#);
    let read = read(&archive(&[flagged])).unwrap();
    assert_eq!(read.packages[0].out_of_date, Some(1_690_000_000));
}

#[test]
fn a_malformed_entry_is_dropped_and_counted_and_the_rest_is_read() {
    let bad = [
        // Not an object.
        "42".to_string(),
        r#""aurpaint""#.to_string(),
        "[1,2]".to_string(),
        "null".to_string(),
        // A name that is not a package name.
        entry("Bad Name", "x"),
        entry("-dash", "x"),
        // A field of the wrong type.
        entry("wrongvotes", "x").replace(r#""NumVotes":42"#, r#""NumVotes":"many""#),
        entry("negative", "x").replace(r#""NumVotes":42"#, r#""NumVotes":-1"#),
        entry("fraction", "x").replace(r#""NumVotes":42"#, r#""NumVotes":1.5"#),
        entry("objlicense", "x").replace(r#""License":["MIT"]"#, r#""License":{"a":1}"#),
        // A required field missing.
        entry("noversion", "x").replace(r#""Version":"1.2.3-1","#, ""),
        entry("nopop", "x").replace(r#""Popularity":1.25,"#, ""),
        // Out of bounds.
        entry("future", "x").replace(
            r#""LastModified":1700000000"#,
            r#""LastModified":99999999999"#,
        ),
        entry("popular", "x").replace(r#""Popularity":1.25"#, r#""Popularity":1e9"#),
        entry("spacever", "x").replace(r#""Version":"1.2.3-1""#, r#""Version":"1 2""#),
        entry("longdesc", &"d".repeat(MAX_DESCRIPTION_BYTES + 1)),
        entry("manykw", "x").replace(
            r#""Keywords":["drawing"]"#,
            &format!(
                r#""Keywords":[{}]"#,
                vec![r#""k""#; MAX_LIST_LEN + 1].join(",")
            ),
        ),
        entry("ctrlkw", "x").replace(r#""Keywords":["drawing"]"#, r#""Keywords":["a\u202eb"]"#),
        // A field given twice.
        entry("twice", "x").replace(
            r#""Version":"1.2.3-1""#,
            r#""Version":"1.2.3-1","Version":"9-1""#,
        ),
    ];
    let mut entries = vec![entry("first", "x")];
    entries.extend(bad.iter().cloned());
    entries.push(entry("last", "x"));
    let read = read(&archive(&entries)).unwrap();
    assert_eq!(names(&read), ["first", "last"]);
    assert_eq!(read.dropped, bad.len());
}

#[test]
fn unknown_fields_and_their_contents_are_skipped() {
    let extra = entry("extra", "x").replace(
        r#""ID":1,"#,
        r#""ID":1,"Future":{"deep":[[{"a":"b"}]]},"Depends":["x","y"],"#,
    );
    let read = read(&archive(&[extra])).unwrap();
    assert_eq!(names(&read), ["extra"]);
    assert_eq!(read.dropped, 0);
}

#[test]
fn text_is_shown_plain_and_a_link_only_when_it_is_a_web_address() {
    let tricky = entry("tricky", r"Paint\u202e\u0000 tool\n\tnow");
    let read = read(&archive(&[tricky])).unwrap();
    assert_eq!(
        read.packages[0].description.as_deref(),
        Some("Paint tool now")
    );
    for url in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "ftp://example.org/",
        "https:///nohost",
        "https://exa mple.org/",
        "https://é.example/",
        "",
    ] {
        let linked = entry("linked", "x").replace("https://example.org/linked", url);
        let read = super::read(&archive(&[linked])).unwrap();
        assert_eq!(read.packages[0].upstream, None, "{url}");
    }
    let plain = entry("plain", "x").replace("https://example.org/plain", "http://example.org/");
    let read = super::read(&archive(&[plain])).unwrap();
    assert_eq!(
        read.packages[0].upstream.as_deref(),
        Some("http://example.org/")
    );
}

#[test]
fn a_body_past_the_compressed_cap_is_refused_unread() {
    let big = vec![0u8; MAX_COMPRESSED_BYTES as usize + 1];
    assert_eq!(read(&big), Err(ArchiveError::CompressedTooLarge));
}

#[test]
fn json_past_the_decompressed_cap_is_refused_whole() {
    let entries: Vec<String> = (0..50).map(|n| entry(&format!("pkg{n}"), "x")).collect();
    let json = format!("[{}]", entries.join(","));
    let bytes = gz(json.as_bytes());
    let size = json.len() as u64;
    assert_eq!(read_bounded(&bytes, size).unwrap().packages.len(), 50);
    assert_eq!(read_bounded(&bytes, size - 1), Err(ArchiveError::TooLarge));
}

#[test]
fn a_gzip_bomb_stops_at_the_cap() {
    // 16 MiB of spaces inside an array: a few kilobytes of gzip.
    let mut json = vec![b'['];
    json.resize(16 * 1024 * 1024, b' ');
    json.push(b']');
    let bomb = gz(&json);
    assert!(bomb.len() < 1024 * 1024);
    assert_eq!(
        read_bounded(&bomb, 1024 * 1024),
        Err(ArchiveError::TooLarge)
    );
}

#[test]
fn not_gzip_or_not_an_array_is_refused() {
    assert_eq!(read(b"[]"), Err(ArchiveError::Gzip));
    let mut cut = gz(b"[]");
    cut.truncate(cut.len() - 4);
    assert!(matches!(
        read(&cut),
        Err(ArchiveError::Gzip | ArchiveError::Json)
    ));
    assert_eq!(read(&gz(b"{}")), Err(ArchiveError::Json));
    assert_eq!(read(&gz(b"[{}")), Err(ArchiveError::Json));
    assert_eq!(read(&gz(b"[] []")), Err(ArchiveError::Json));
}

#[test]
fn entries_past_the_cap_are_skipped_unread_and_counted() {
    let mut entries: Vec<String> = ["one", "two", "three", "four"]
        .iter()
        .map(|name| entry(name, "x"))
        .collect();
    // Past the cap even a malformed element is only counted.
    entries.push("42".to_string());
    let read = read_with(&archive(&entries), MAX_DECOMPRESSED_BYTES, 2).unwrap();
    assert_eq!(names(&read), ["one", "two"]);
    assert_eq!(read.over_cap, 3);
    assert_eq!(read.dropped, 0);
}

// ------------------------------------------------------------ RPC info

const INFO: &[u8] = include_bytes!("../../../tests/fixtures/aur/rpc/info-zqxpaint.json");

#[test]
fn an_info_answer_reads_its_result_with_the_archive_s_rules() {
    let read = read_info(INFO).unwrap();
    assert_eq!(read.len(), 1);
    let package = &read[0];
    assert_eq!(package.name.as_str(), "zqxpaint");
    assert_eq!(package.base.as_str(), "zqxpaint");
    assert_eq!(package.first_submitted, 1_500_000_000);
    assert_eq!(package.version, "1.2.3-1");
    assert_eq!(package.maintainer.as_deref(), Some("alice"));
}

#[test]
fn an_info_answer_with_no_result_or_a_dropped_one_lists_none() {
    let empty = br#"{"resultcount":0,"results":[],"type":"multiinfo","version":5}"#;
    assert_eq!(read_info(empty), Ok(Vec::new()));
    // A result out of the rules is dropped, as in the archive.
    let bad =
        entry("zqxpaint", "x").replace(r#""FirstSubmitted":1500000000"#, r#""FirstSubmitted":-1"#);
    let answer = format!(r#"{{"results":[{bad}],"type":"multiinfo"}}"#);
    assert_eq!(read_info(answer.as_bytes()), Ok(Vec::new()));
}

#[test]
fn an_info_answer_out_of_bounds_or_an_error_is_refused() {
    let error = br#"{"error":"Incorrect request type specified.","resultcount":0,"results":[],"type":"error","version":5}"#;
    assert_eq!(read_info(error), Err(InfoError::Refused));
    for broken in [
        &b"not json"[..],
        b"[]",
        br#"{"results":[]}"#,
        br#"{"type":"multiinfo","results":{}}"#,
        br#"{"type":"multiinfo","type":"multiinfo","results":[]}"#,
    ] {
        assert_eq!(
            read_info(broken),
            Err(InfoError::Json),
            "{}",
            String::from_utf8_lossy(broken)
        );
    }
    let many = vec![entry("zqxpaint", "x"); MAX_INFO_RESULTS + 1].join(",");
    let answer = format!(r#"{{"results":[{many}],"type":"multiinfo"}}"#);
    assert_eq!(read_info(answer.as_bytes()), Err(InfoError::Json));
    let full = vec![entry("zqxpaint", "x"); MAX_INFO_RESULTS].join(",");
    let answer = format!(r#"{{"results":[{full}],"type":"multiinfo"}}"#);
    assert_eq!(
        read_info(answer.as_bytes()).unwrap().len(),
        MAX_INFO_RESULTS
    );
    let large = format!(
        r#"{{"results":[],"type":"multiinfo","pad":"{}"}}"#,
        "x".repeat(MAX_INFO_BYTES)
    );
    assert_eq!(read_info(large.as_bytes()), Err(InfoError::TooLarge));
}
