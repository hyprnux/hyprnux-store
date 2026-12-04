//! A redirect's `Location`, resolved against the URL that answered (RFC
//! 3986 section 5.2, dot segments removed). The store follows redirects
//! itself, one hop at a time (the library's own following is off), so each
//! hop is checked like a first request: the result goes back through
//! [`Url::parse`] and then the kind's hop rule in `request.rs`.
//!
//! A fragment is dropped (it is never sent). A `Location` with userinfo is
//! refused: a relative reference keeps the base's authority, so mirror
//! credentials stay on their host, and no redirect can add any.

use super::error::PolicyViolation;
use super::url::{Url, UrlError, URL_MAX};

/// RFC 3986 section 5.2.4.
pub(crate) fn remove_dot_segments(path: &str) -> String {
    let mut input = path.to_string();
    let mut output = String::with_capacity(path.len());
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix("../") {
            input = rest.to_string();
        } else if let Some(rest) = input.strip_prefix("./") {
            input = rest.to_string();
        } else if input.starts_with("/./") {
            input.replace_range(..3, "/");
        } else if input == "/." {
            input = "/".to_string();
        } else if input.starts_with("/../") || input == "/.." {
            if input == "/.." {
                input = "/".to_string();
            } else {
                input.replace_range(..4, "/");
            }
            match output.rfind('/') {
                Some(at) => output.truncate(at),
                None => output.clear(),
            }
        } else if input == "." || input == ".." {
            input.clear();
        } else {
            // Move the first segment (with its leading `/`, if any).
            let start = usize::from(input.starts_with('/'));
            let end = input[start..]
                .find('/')
                .map_or(input.len(), |at| at + start);
            output.push_str(&input[..end]);
            input.replace_range(..end, "");
        }
    }
    output
}

/// Whether `reference` starts with a scheme (`ALPHA *( ALPHA / DIGIT / "+"
/// / "-" / "." ) ":"`).
fn has_scheme(reference: &str) -> bool {
    let Some(colon) = reference.find(':') else {
        return false;
    };
    let scheme = &reference[..colon];
    if reference[..colon].contains(['/', '?']) {
        return false;
    }
    let mut bytes = scheme.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn bad(why: UrlError) -> PolicyViolation {
    match why {
        UrlError::Scheme => PolicyViolation::Scheme,
        _ => PolicyViolation::BadLocation,
    }
}

/// `location` resolved against `base`.
pub(crate) fn resolve(base: &Url, location: &str) -> Result<Url, PolicyViolation> {
    if location.len() > URL_MAX
        || !location.is_ascii()
        || location
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
    {
        return Err(PolicyViolation::BadLocation);
    }
    let reference = location.split_once('#').map_or(location, |(kept, _)| kept);
    let target = if has_scheme(reference) {
        // `http:g` is http with no authority: malformed, not another scheme.
        let (scheme, rest) = reference.split_once(':').unwrap_or((reference, ""));
        if ["http", "https"].contains(&scheme.to_ascii_lowercase().as_str())
            && !rest.starts_with("//")
        {
            return Err(PolicyViolation::BadLocation);
        }
        reference.to_string()
    } else if let Some(rest) = reference.strip_prefix("//") {
        format!("{}://{rest}", base.scheme().as_str())
    } else {
        let (ref_path, ref_query) = match reference.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (reference, None),
        };
        let path = if ref_path.is_empty() {
            base.path().to_string()
        } else if ref_path.starts_with('/') {
            remove_dot_segments(ref_path)
        } else {
            let directory = base.path().rfind('/').map_or("", |at| &base.path()[..=at]);
            remove_dot_segments(&format!("{directory}{ref_path}"))
        };
        let query = match (ref_path.is_empty(), ref_query) {
            (_, Some(query)) => Some(query),
            (true, None) => base.query(),
            (false, None) => None,
        };
        let mut text = base.origin_string();
        text.push_str(&path);
        if let Some(query) = query {
            text.push('?');
            text.push_str(query);
        }
        return Url::parse(&text).map_err(bad);
    };
    let url = Url::parse(&target).map_err(bad)?;
    if url.has_userinfo() {
        return Err(PolicyViolation::BadLocation);
    }
    let path = remove_dot_segments(url.path());
    if path == url.path() {
        return Ok(url);
    }
    let mut text = url.origin_string();
    text.push_str(&path);
    if let Some(query) = url.query() {
        text.push('?');
        text.push_str(query);
    }
    Url::parse(&text).map_err(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "http://a/b/c/d;p?q";

    fn resolved(reference: &str) -> Result<String, PolicyViolation> {
        resolve(&Url::parse(BASE).unwrap(), reference).map(|url| url.to_request_string())
    }

    /// RFC 3986 section 5.4.1, with two differences of the HTTP-only
    /// grammar: an empty path is `/` (`//g` gives `http://g/`), and a
    /// fragment is dropped.
    #[test]
    fn the_normal_examples_of_rfc_3986() {
        for (reference, expected) in [
            ("g", "http://a/b/c/g"),
            ("./g", "http://a/b/c/g"),
            ("g/", "http://a/b/c/g/"),
            ("/g", "http://a/g"),
            ("//g", "http://g/"),
            ("?y", "http://a/b/c/d;p?y"),
            ("g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q"),
            ("g#s", "http://a/b/c/g"),
            ("g?y#s", "http://a/b/c/g?y"),
            (";x", "http://a/b/c/;x"),
            ("g;x", "http://a/b/c/g;x"),
            ("g;x?y#s", "http://a/b/c/g;x?y"),
            ("", "http://a/b/c/d;p?q"),
            (".", "http://a/b/c/"),
            ("./", "http://a/b/c/"),
            ("..", "http://a/b/"),
            ("../", "http://a/b/"),
            ("../g", "http://a/b/g"),
            ("../..", "http://a/"),
            ("../../", "http://a/"),
            ("../../g", "http://a/g"),
        ] {
            assert_eq!(
                resolved(reference).as_deref(),
                Ok(expected),
                "{reference:?}"
            );
        }
        // `g:h` names another scheme: refused, never followed.
        assert_eq!(resolved("g:h"), Err(PolicyViolation::Scheme));
    }

    /// RFC 3986 section 5.4.2.
    #[test]
    fn the_abnormal_examples_of_rfc_3986() {
        for (reference, expected) in [
            ("../../../g", "http://a/g"),
            ("../../../../g", "http://a/g"),
            ("/./g", "http://a/g"),
            ("/../g", "http://a/g"),
            ("g.", "http://a/b/c/g."),
            (".g", "http://a/b/c/.g"),
            ("g..", "http://a/b/c/g.."),
            ("..g", "http://a/b/c/..g"),
            ("./../g", "http://a/b/g"),
            ("./g/.", "http://a/b/c/g/"),
            ("g/./h", "http://a/b/c/g/h"),
            ("g/../h", "http://a/b/c/h"),
            ("g;x=1/./y", "http://a/b/c/g;x=1/y"),
            ("g;x=1/../y", "http://a/b/c/y"),
            ("g?y/./x", "http://a/b/c/g?y/./x"),
            ("g?y/../x", "http://a/b/c/g?y/../x"),
            ("g#s/./x", "http://a/b/c/g"),
            ("g#s/../x", "http://a/b/c/g"),
        ] {
            assert_eq!(
                resolved(reference).as_deref(),
                Ok(expected),
                "{reference:?}"
            );
        }
        // The strict reading of `http:g`: a scheme with no authority, which
        // the grammar refuses.
        assert_eq!(resolved("http:g"), Err(PolicyViolation::BadLocation));
    }

    #[test]
    fn absolute_locations_are_parsed_and_their_dots_removed() {
        assert_eq!(
            resolved("https://www.archlinux.org/a/../feeds/news/").as_deref(),
            Ok("https://www.archlinux.org/feeds/news/")
        );
        assert_eq!(
            resolved("//mirror.example.org/x").as_deref(),
            Ok("http://mirror.example.org/x")
        );
    }

    #[test]
    fn garbage_and_credentials_are_refused() {
        for location in [
            "https://user:pw@evil.example/",
            "//user@evil.example/",
            "https://exa mple.org/",
            "https://example.org/\u{0}",
            "https://bücher.example/",
            "/%zz",
            "/<script>",
            "ftp://example.org/",
            "javascript:alert(1)",
        ] {
            assert!(resolved(location).is_err(), "{location:?}");
        }
        let long = format!("/{}", "a".repeat(URL_MAX));
        assert_eq!(resolved(&long), Err(PolicyViolation::BadLocation));
    }

    #[test]
    fn a_relative_location_keeps_the_mirror_credentials_on_their_host() {
        let base = Url::parse("http://user:pw@nas.local/arch/core.db").unwrap();
        let next = resolve(&base, "/mirror/core.db").unwrap();
        assert!(next.has_userinfo());
        assert!(next.same_host(&base));
    }
}
