use super::*;
use crate::aur_recipe::srcinfo::ErrorKind;
use crate::aurcheck::answer::read_srcinfo_answer;
use crate::ident::{GitRef, SourceSum};

const SHA256: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

/// A recipe with one source per line of `sources` (each `SKIP` unless
/// `sums` gives its sha256) on `arch`.
fn recipe(arch: &[&str], sources: &[&str], sums: &[&str], extra: &str) -> String {
    let mut text = String::from("pkgbase = foo-src\n\tpkgver = 1.2\n\tpkgrel = 3\n\tepoch = 1\n");
    for arch in arch {
        text += &format!("\tarch = {arch}\n");
    }
    text += extra;
    for source in sources {
        text += &format!("\tsource = {source}\n");
    }
    for (i, _) in sources.iter().enumerate() {
        text += &format!(
            "\tsha256sums = {}\n",
            sums.get(i).copied().unwrap_or("SKIP")
        );
    }
    text + "\npkgname = foo\n\npkgname = foo-docs\n"
}

fn answer(text: &str) -> SrcinfoAnswer {
    check_srcinfo(text.as_bytes()).expect(text)
}

#[test]
fn a_recipe_is_answered_with_its_names_version_and_arches() {
    let got = answer(&recipe(&["x86_64", "aarch64"], &[], &[], ""));
    assert_eq!(got.pkgbase.as_str(), "foo-src");
    assert_eq!(got.version.as_str(), "1:1.2-3");
    let names: Vec<_> = got.pkgnames.as_slice().iter().map(|n| n.as_str()).collect();
    assert_eq!(names, ["foo", "foo-docs"]);
    let arches: Vec<_> = got.arch.as_slice().iter().map(|a| a.as_str()).collect();
    assert_eq!(arches, ["x86_64", "aarch64"]);
    assert!(got.sources.as_slice().is_empty());
    assert!(!got.validpgpkeys);
}

/// Each kind of entry is answered as it reads, sums as written: no rule
/// is applied here.
#[test]
fn every_source_is_answered_as_its_entry_reads() {
    let sources = [
        "fix.patch",
        "https://example.org/foo-1.2.tar.gz",
        "renamed.tgz::https://example.org/dl/latest",
        "foo::git+https://example.org/foo.git#tag=v1.2",
        "git+https://example.org/bar.git?signed",
        "http://example.org/plain.tar.gz",
        "git://example.org/foo.git",
        "https://user@example.org/a.tar.gz",
        "git+https://example.org/foo.git#nope=1",
        "/etc/passwd",
    ];
    let got = answer(&recipe(&["x86_64"], &sources, &["SKIP", SHA256], ""));
    let got = got.sources.as_slice();
    assert_eq!(got.len(), sources.len());
    assert!(matches!(&got[0], SourceAnswer::Local { name } if name.as_str() == "fix.patch"));
    match &got[1] {
        SourceAnswer::Https { name, url, sum } => {
            assert_eq!(name.as_str(), "foo-1.2.tar.gz");
            assert_eq!(
                String::from(url.clone()),
                "https://example.org/foo-1.2.tar.gz"
            );
            assert!(
                matches!(sum, Some(SourceSum::Sha256(_))),
                "the sha256 pins it"
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(
        matches!(&got[2], SourceAnswer::Https { name, sum: None, .. } if name.as_str() == "renamed.tgz"),
        "{:?}",
        got[2]
    );
    match &got[3] {
        SourceAnswer::Git {
            name,
            fragment,
            signed,
            ..
        } => {
            assert_eq!(name.as_str(), "foo");
            assert!(matches!(fragment, GitRef::Tag(tag) if tag.as_str() == "v1.2"));
            assert!(!signed);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        &got[4],
        SourceAnswer::Git {
            signed: true,
            fragment: GitRef::Default,
            ..
        }
    ));
    let why: Vec<_> = got[5..]
        .iter()
        .map(|source| match source {
            SourceAnswer::Unsupported { why } => *why,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        why,
        [
            UnsupportedSource::Scheme,
            UnsupportedSource::Scheme,
            UnsupportedSource::Url,
            UnsupportedSource::Fragment,
            UnsupportedSource::FileName,
        ]
    );
}

/// makepkg on x86_64 uses the plain array then `source_x86_64`; another
/// architecture's array is not answered.
#[test]
fn only_the_sources_used_on_x86_64_are_answered() {
    let extra = "\tsource_x86_64 = https://example.org/x64.tar.gz\n\
                 \tsha256sums_x86_64 = SKIP\n\
                 \tsource_aarch64 = https://example.org/arm.tar.gz\n\
                 \tsha256sums_aarch64 = SKIP\n";
    let got = answer(&recipe(&["x86_64", "aarch64"], &["a.patch"], &[], extra));
    let names: Vec<_> = got
        .sources
        .as_slice()
        .iter()
        .map(|source| match source {
            SourceAnswer::Local { name } | SourceAnswer::Https { name, .. } => name.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(names, ["a.patch", "x64.tar.gz"]);
}

#[test]
fn needs_keep_their_constraints_and_keys_are_only_said_to_exist() {
    let extra = "\tdepends = glibc>=2.40\n\tmakedepends = cargo\n\tvalidpgpkeys = \
                 ABCDEF0123456789ABCDEF0123456789ABCDEF01\n";
    let got = answer(&recipe(&["x86_64"], &[], &[], extra));
    let needs: Vec<_> = got
        .needs
        .as_slice()
        .iter()
        .map(|need| {
            let constraint = need.constraint.as_ref().map(|c| c.as_str()).unwrap_or("");
            format!("{}{constraint}", need.name)
        })
        .collect();
    assert_eq!(needs, ["glibc>=2.40", "cargo"]);
    assert!(got.validpgpkeys);
    let line = serde_json::to_vec(&got).unwrap();
    assert!(!String::from_utf8(line).unwrap().contains("ABCDEF"));
}

#[test]
fn the_answer_reads_back_as_root_reads_it() {
    let got = answer(&recipe(
        &["any"],
        &["https://example.org/foo-1.2.tar.gz", "fix.patch"],
        &[SHA256],
        "\tmakedepends = go\n",
    ));
    let mut line = serde_json::to_vec(&got).unwrap();
    line.push(b'\n');
    assert_eq!(read_srcinfo_answer(&line), Some(got));
}

/// The strict reader's refusals stay refusals: the cap on the whole file,
/// a line too long, too many values, an unknown key.
#[test]
fn a_recipe_the_reader_refuses_is_not_answered() {
    let big = vec![b'#'; SRCINFO_MAX_BYTES + 1];
    assert_eq!(check_srcinfo(&big[..]), Err(SrcinfoRefusal::TooLarge));
    let long = recipe(
        &["x86_64"],
        &[],
        &[],
        &format!("\tpkgdesc = {}\n", "a".repeat(5000)),
    );
    assert!(matches!(
        check_srcinfo(long.as_bytes()),
        Err(SrcinfoRefusal::Srcinfo(e)) if e.kind == ErrorKind::LineTooLong
    ));
    let many: String = (0..300).map(|i| format!("\tdepends = dep{i}\n")).collect();
    assert!(matches!(
        check_srcinfo(recipe(&["x86_64"], &[], &[], &many).as_bytes()),
        Err(SrcinfoRefusal::Srcinfo(e)) if e.kind == ErrorKind::TooManyValues
    ));
    assert!(matches!(
        check_srcinfo(recipe(&["x86_64"], &[], &[], "\tfrobnicate = x\n").as_bytes()),
        Err(SrcinfoRefusal::Srcinfo(e)) if e.kind == ErrorKind::UnknownKey
    ));
}

/// A `pkgbase` that is not an AUR base, or a `.SRCINFO` with none, is
/// never answered: root would have no base to hold it to.
#[test]
fn a_bad_base_is_refused() {
    for base in ["../etc", "-rf", "Foo Bar", ""] {
        let text = recipe(&["x86_64"], &[], &[], "")
            .replace("pkgbase = foo-src", &format!("pkgbase = {base}"));
        assert!(
            matches!(
                check_srcinfo(text.as_bytes()),
                Err(SrcinfoRefusal::Srcinfo(_))
            ),
            "{base:?}"
        );
    }
    let text = recipe(&["x86_64"], &[], &[], "").replace("pkgbase = foo-src\n", "");
    assert!(matches!(
        check_srcinfo(text.as_bytes()),
        Err(SrcinfoRefusal::Srcinfo(_))
    ));
}

/// An architecture the reader takes but the answer's word does not (upper
/// case) is refused, never answered changed.
#[test]
fn an_arch_outside_the_answer_word_is_refused() {
    let text = recipe(&["X86_64"], &[], &[], "");
    assert_eq!(
        check_srcinfo(text.as_bytes()),
        Err(SrcinfoRefusal::Value("architecture"))
    );
}

/// Each package's install script is the file its own `install` names,
/// else the base's: whatever its name, it is the one pacman runs as root.
#[test]
fn each_package_is_answered_with_the_file_its_install_names() {
    let text = "pkgbase = foo-src\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n\
                \tinstall = foo.dat\n\npkgname = foo\n\npkgname = foo-docs\n\
                \tinstall = docs.sh\n";
    let got: Vec<(String, String)> = answer(text)
        .installs
        .as_slice()
        .iter()
        .map(|install| {
            (
                install.pkgname.as_str().to_string(),
                install.file.as_str().to_string(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("foo".to_string(), "foo.dat".to_string()),
            ("foo-docs".to_string(), "docs.sh".to_string()),
        ]
    );
    assert!(answer(&recipe(&["x86_64"], &[], &[], ""))
        .installs
        .as_slice()
        .is_empty());
}
