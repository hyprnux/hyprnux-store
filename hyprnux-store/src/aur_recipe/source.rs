//! One `source` entry of a recipe, typed, with its checksums.
//!
//! The grammar is makepkg's (pacman 7.1, `scripts/libmakepkg/source.sh`
//! and `util/source.sh`): an optional `name::` (the saved file name), then
//! a location. A location without `://` is a local file of the recipe. A
//! scheme `vcs+transport` (`git+https`) or a bare VCS scheme (`git://`)
//! is a VCS source, whose `#fragment` names a commit, a tag or a branch and
//! whose `?signed` asks for a signature check. Anything else is a download
//! by URL.
//!
//! Parsing never fails: an entry the store cannot take becomes
//! [`SourceKind::Unsupported`] with why, and [`super::policy`] refuses it.
//! The text is never interpreted beyond that split.

use std::fmt;

use crate::ident::SourceFileName;
use crate::url::{Url, UrlError, UrlRules};

use super::sum::Checksum;

/// A URL scheme as written, checked to be a plain one
/// (`[a-z][a-z0-9+.-]*`, at most 32 bytes), so it can be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemeName(String);

const SCHEME_MAX: usize = 32;

impl SchemeName {
    fn parse(text: &str) -> Option<Self> {
        let mut bytes = text.bytes();
        let first_ok = bytes.next().is_some_and(|b| b.is_ascii_lowercase());
        let rest_ok = bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'+' | b'.' | b'-')
        });
        (first_ok && rest_ok && text.len() <= SCHEME_MAX).then(|| Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SchemeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The version control systems makepkg fetches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vcs {
    Git,
    Svn,
    Hg,
    Bzr,
    Fossil,
}

impl Vcs {
    const ALL: [Self; 5] = [Self::Git, Self::Svn, Self::Hg, Self::Bzr, Self::Fossil];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Svn => "svn",
            Self::Hg => "hg",
            Self::Bzr => "bzr",
            Self::Fossil => "fossil",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|vcs| vcs.name() == name)
    }
}

pub use crate::ident::GitRef;

/// Why an entry is not one the store can take, before any policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsupported {
    /// A download by a scheme other than `https` (`http`, `ftp`, `file`,
    /// `rsync`, `scp`...).
    Scheme(SchemeName),
    /// A VCS source: one other than git, or git over a transport other than
    /// https (`git://`, `git+ssh`, `git+http`, `git+file`). `scheme` is the
    /// whole scheme as written.
    Vcs { vcs: Vcs, scheme: SchemeName },
    /// An `https` location that is not a URL the store fetches: the
    /// grammar, or a user name, an IP literal or a local name.
    Url(UrlError),
    /// No usable file name: a bad `name::`, a location whose name is not a
    /// [`SourceFileName`] (a path, `../x`, `/etc/x`, `.hidden`, `-rf`, a
    /// URL query, an scp-like `host:path`), a `name::` on a local file.
    FileName,
    /// A fragment or query makepkg would read that the store does not take
    /// (an unknown git fragment, a query other than `?signed`).
    Fragment,
}

/// Where a source comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceKind {
    /// A file downloaded over https.
    Https(Url),
    /// A git repository over https; `signed` is makepkg's `?signed`.
    Git {
        url: Url,
        reference: GitRef,
        signed: bool,
    },
    /// A file of the recipe itself.
    Local(SourceFileName),
    Unsupported(Unsupported),
}

/// One source with the entries of every checksum array at its index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// The entry as written: untrusted, for display only.
    raw: String,
    /// The name makepkg saves it under in `SRCDEST` (`name::`, else from
    /// the location; a git source's folder); `None` when there is no usable
    /// one.
    pub name: Option<SourceFileName>,
    pub kind: SourceKind,
    pub sums: Vec<Checksum>,
}

impl Source {
    /// Reads one `source` entry; its sums are added by the `.SRCINFO`
    /// reader, which pairs the arrays.
    pub fn parse(raw: &str) -> Self {
        let (name, kind) = classify(raw);
        Self {
            raw: raw.to_string(),
            name,
            kind,
            sums: Vec::new(),
        }
    }

    /// The entry as written, for display only.
    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn is_git(&self) -> bool {
        matches!(self.kind, SourceKind::Git { .. })
    }
}

fn unsupported(why: Unsupported) -> (Option<SourceFileName>, SourceKind) {
    (None, SourceKind::Unsupported(why))
}

fn classify(raw: &str) -> (Option<SourceFileName>, SourceKind) {
    let (given, location) = match raw.split_once("::") {
        Some((name, location)) => match name.parse::<SourceFileName>() {
            Ok(name) => (Some(name), location),
            Err(_) => return unsupported(Unsupported::FileName),
        },
        None => (None, raw),
    };
    let Some((scheme, _)) = location.split_once("://") else {
        if given.is_some() {
            return unsupported(Unsupported::FileName);
        }
        return match location.parse::<SourceFileName>() {
            Ok(file) => (Some(file.clone()), SourceKind::Local(file)),
            Err(_) => unsupported(Unsupported::FileName),
        };
    };
    let Some(scheme_name) = SchemeName::parse(scheme) else {
        return unsupported(Unsupported::Url(UrlError::Scheme));
    };
    let vcs = match scheme.split_once('+') {
        Some((vcs, _)) => match Vcs::from_name(vcs) {
            Some(vcs) => Some(vcs),
            None => return unsupported(Unsupported::Scheme(scheme_name)),
        },
        None => Vcs::from_name(scheme),
    };
    match vcs {
        Some(Vcs::Git) if scheme == "git+https" => git(given, &location["git+".len()..]),
        Some(vcs) => unsupported(Unsupported::Vcs {
            vcs,
            scheme: scheme_name,
        }),
        None if scheme == "https" => https(given, location),
        None => unsupported(Unsupported::Scheme(scheme_name)),
    }
}

fn public_url(text: &str) -> Result<Url, Unsupported> {
    let url = Url::parse(text).map_err(Unsupported::Url)?;
    UrlRules::PUBLIC.check(&url).map_err(Unsupported::Url)?;
    Ok(url)
}

fn https(given: Option<SourceFileName>, location: &str) -> (Option<SourceFileName>, SourceKind) {
    let url = match public_url(location) {
        Ok(url) => url,
        Err(why) => return unsupported(why),
    };
    // makepkg's `get_filename`: the text after the last `/`, query included.
    let name = match given {
        Some(name) => name,
        None => match location.rsplit('/').next().unwrap_or("").parse() {
            Ok(name) => name,
            Err(_) => return unsupported(Unsupported::FileName),
        },
    };
    (Some(name), SourceKind::Https(url))
}

fn git(given: Option<SourceFileName>, location: &str) -> (Option<SourceFileName>, SourceKind) {
    let (url_part, fragment) = match location.split_once('#') {
        Some((url_part, fragment)) => (url_part, Some(fragment)),
        None => (location, None),
    };
    let mut signed = false;
    let mut take_query = |text: &str| -> Option<String> {
        match text.split_once('?') {
            Some((before, "signed")) => {
                signed = true;
                Some(before.to_string())
            }
            Some(_) => None,
            None => Some(text.to_string()),
        }
    };
    let Some(url_text) = take_query(url_part) else {
        return unsupported(Unsupported::Fragment);
    };
    let fragment = match fragment.map(&mut take_query) {
        Some(Some(fragment)) => Some(fragment),
        Some(None) => return unsupported(Unsupported::Fragment),
        None => None,
    };
    let url = match public_url(&url_text) {
        Ok(url) => url,
        Err(why) => return unsupported(why),
    };
    let reference = match fragment.as_deref() {
        None => GitRef::Default,
        Some(fragment) => {
            let parsed = match fragment.split_once('=') {
                Some(("commit", rev)) => rev.parse().ok().map(GitRef::Commit),
                Some(("tag", tag)) => tag.parse().ok().map(GitRef::Tag),
                Some(("branch", branch)) => branch.parse().ok().map(GitRef::Branch),
                _ => None,
            };
            match parsed {
                Some(reference) => reference,
                None => return unsupported(Unsupported::Fragment),
            }
        }
    };
    // makepkg's folder: the last path segment, a trailing `/` and `.git` cut.
    let name = match given {
        Some(name) => name,
        None => {
            let path = url.path().trim_end_matches('/');
            let last = path.rsplit('/').next().unwrap_or("");
            match last.strip_suffix(".git").unwrap_or(last).parse() {
                Ok(name) => name,
                Err(_) => return unsupported(Unsupported::FileName),
            }
        }
    };
    (
        Some(name),
        SourceKind::Git {
            url,
            reference,
            signed,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(raw: &str) -> SourceKind {
        Source::parse(raw).kind
    }

    fn name(raw: &str) -> Option<String> {
        Source::parse(raw)
            .name
            .map(|name| name.as_str().to_string())
    }

    #[test]
    fn an_https_download_keeps_its_url_and_file_name() {
        let raw = "https://github.com/Jguer/yay/releases/download/v12.4.2/yay_12.4.2_x86_64.tar.gz";
        assert!(matches!(kind(raw), SourceKind::Https(_)));
        assert_eq!(name(raw).as_deref(), Some("yay_12.4.2_x86_64.tar.gz"));
        let named = "foo-1.0.tar.gz::https://example.org/archive/v1.0.tar.gz";
        assert!(matches!(kind(named), SourceKind::Https(_)));
        assert_eq!(name(named).as_deref(), Some("foo-1.0.tar.gz"));
    }

    #[test]
    fn a_git_source_over_https_reads_its_fragment_and_signed_query() {
        let full = "0123abcd0123abcd0123abcd0123abcd0123abcd";
        let source = Source::parse(&format!("git+https://github.com/foo/bar.git#commit={full}"));
        assert_eq!(source.name.unwrap().as_str(), "bar");
        let SourceKind::Git {
            url,
            reference,
            signed,
        } = source.kind
        else {
            panic!("not git");
        };
        assert_eq!(url, Url::parse("https://github.com/foo/bar.git").unwrap());
        assert_eq!(reference, GitRef::Commit(full.parse().unwrap()));
        assert!(!signed);

        for (raw, expected) in [
            ("git+https://h.org/a/b", GitRef::Default),
            (
                "git+https://h.org/a/b.git#tag=v1.2.3",
                GitRef::Tag("v1.2.3".parse().unwrap()),
            ),
            (
                "git+https://h.org/a/b.git#branch=release/2",
                GitRef::Branch("release/2".parse().unwrap()),
            ),
        ] {
            let SourceKind::Git { reference, .. } = kind(raw) else {
                panic!("{raw}");
            };
            assert_eq!(reference, expected, "{raw}");
        }
        for raw in [
            "git+https://h.org/a/b.git#tag=v1?signed",
            "git+https://h.org/a/b.git?signed#tag=v1",
            "git+https://h.org/a/b.git?signed",
        ] {
            let SourceKind::Git { signed, .. } = kind(raw) else {
                panic!("{raw}");
            };
            assert!(signed, "{raw}");
        }
        assert_eq!(
            name("mydir::git+https://h.org/a/b.git").as_deref(),
            Some("mydir")
        );
        assert_eq!(name("git+https://h.org/a/b/").as_deref(), Some("b"));
    }

    #[test]
    fn a_local_file_is_a_plain_name_without_a_scheme() {
        assert_eq!(
            kind("fix-build.patch"),
            SourceKind::Local("fix-build.patch".parse().unwrap())
        );
        for raw in [
            "../etc/passwd",
            "../x",
            "/etc/x",
            "sub/dir.patch",
            "-rf",
            ".hidden",
            "a\u{2215}b",
            "a\u{ff0f}b",
            "a\0b",
            "x::local.patch",
            "",
            // scp-like and git's ext:: transport: no `://`, so a local name,
            // which they are not.
            "user@host:repo.git",
            "host.org:repo.git",
            "ext::sh -c touch% /tmp/pwned",
        ] {
            assert_eq!(
                kind(raw),
                SourceKind::Unsupported(Unsupported::FileName),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn every_other_scheme_is_unsupported_and_named() {
        for (raw, scheme) in [
            ("http://example.org/a.tar.gz", "http"),
            ("ftp://example.org/a.tar.gz", "ftp"),
            ("file:///etc/passwd", "file"),
            ("rsync://example.org/a", "rsync"),
            ("scp://example.org/a", "scp"),
            ("ssh://git@example.org/a.git", "ssh"),
            ("sftp://example.org/a", "sftp"),
            ("data://text", "data"),
            ("foo+https://example.org/a", "foo+https"),
        ] {
            assert_eq!(
                kind(raw),
                SourceKind::Unsupported(Unsupported::Scheme(SchemeName(scheme.into()))),
                "{raw}"
            );
        }
        for (raw, vcs, scheme) in [
            ("git://example.org/a.git", Vcs::Git, "git"),
            ("git+ssh://example.org/a.git", Vcs::Git, "git+ssh"),
            ("git+http://example.org/a.git", Vcs::Git, "git+http"),
            ("git+file:///srv/a.git", Vcs::Git, "git+file"),
            ("git+git://example.org/a.git", Vcs::Git, "git+git"),
            ("git+ext://sh", Vcs::Git, "git+ext"),
            ("svn+https://example.org/a", Vcs::Svn, "svn+https"),
            ("hg+https://example.org/a", Vcs::Hg, "hg+https"),
            ("bzr+https://example.org/a", Vcs::Bzr, "bzr+https"),
            ("fossil+https://example.org/a", Vcs::Fossil, "fossil+https"),
        ] {
            assert_eq!(
                kind(raw),
                SourceKind::Unsupported(Unsupported::Vcs {
                    vcs,
                    scheme: SchemeName(scheme.into())
                }),
                "{raw}"
            );
        }
    }

    #[test]
    fn an_https_url_the_store_would_not_fetch_is_unsupported() {
        for (raw, why) in [
            ("https://user:pw@example.org/a.tar.gz", UrlError::Userinfo),
            ("https://127.0.0.1/a.tar.gz", UrlError::IpLiteral),
            ("https://localhost/a.tar.gz", UrlError::LocalName),
            ("https://nas.local/a.tar.gz", UrlError::LocalName),
            ("https://example.org/a.tar.gz#frag", UrlError::Fragment),
            ("HTTPS://example.org/a.tar.gz", UrlError::Scheme),
            ("git+https://192.168.1.2/a.git", UrlError::IpLiteral),
        ] {
            assert_eq!(
                kind(raw),
                SourceKind::Unsupported(Unsupported::Url(why)),
                "{raw}"
            );
        }
        for raw in [
            // makepkg splits `name::` at the first `::`, an IPv6 literal's
            // included: no file name, refused all the same.
            "https://[::1]/a.tar.gz",
            "https://example.org/download?file=a.tar.gz",
            "https://example.org/",
            "bad name::https://example.org/a.tar.gz",
            "../x::https://example.org/a.tar.gz",
            "/etc/x::https://example.org/a.tar.gz",
            "-rf::https://example.org/a.tar.gz",
            ".hidden::https://example.org/a.tar.gz",
            "a\u{2215}b::https://example.org/a.tar.gz",
            "https://example.org/.hidden",
            "https://example.org/-rf",
            "https://example.org/..",
            "https://example.org/a%2F..%2Fb",
            "git+https://example.org/.git",
            "git+https://example.org/-x.git",
            "../up::git+https://example.org/a.git",
        ] {
            assert_eq!(
                kind(raw),
                SourceKind::Unsupported(Unsupported::FileName),
                "{raw}"
            );
        }
        let sha256_commit = "ab".repeat(32);
        let SourceKind::Git { reference, .. } =
            kind(&format!("git+https://h.org/a.git#commit={sha256_commit}"))
        else {
            panic!("a SHA-256 commit");
        };
        assert_eq!(reference, GitRef::Commit(sha256_commit.parse().unwrap()));
        for raw in [
            "git+https://h.org/a.git#revision=12",
            "git+https://h.org/a.git#commit=XYZ",
            "git+https://h.org/a.git#commit=0123abcd",
            "git+https://h.org/a.git#commit=0123abcd0123abcd0123abcd0123abcd0123abc",
            "git+https://h.org/a.git#commit=0123abcd0123abcd0123abcd0123abcd0123abcd0",
            "git+https://h.org/a.git#commit=0123ABCD0123ABCD0123ABCD0123ABCD0123ABCD",
            "git+https://h.org/a.git#tag=-x",
            "git+https://h.org/a.git#tag=a..b",
            "git+https://h.org/a.git#",
            "git+https://h.org/a.git?foo",
            "git+https://h.org/a.git#tag=v1?unsigned",
        ] {
            assert_eq!(
                kind(raw),
                SourceKind::Unsupported(Unsupported::Fragment),
                "{raw}"
            );
        }
    }
}
