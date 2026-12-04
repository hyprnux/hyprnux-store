//! What the checker answers in `package` mode (`docs/privileged-helper.md`
//! section 9.7) and in `srcinfo` mode (section 9.4), as closed JSON: the
//! one file both sides compile. The
//! checker writes it; root reads it with `deny_unknown_fields`, at most
//! [`ANSWER_MAX_BYTES`], every value parsed again by its newtype on the way
//! in, and checks it again itself ([`crate::helper::aur::checker`]).
//!
//! Every digest is a [`Sha256Hex`]. A relation's name is a
//! [`RelationName`] (a provide may be a soname such as `libGL.so`, outside
//! [`PackageName`]'s grammar); its version constraint a bounded
//! [`Constraint`]. Nothing here is ever an argv.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::ident::{
    AurBase, GitRef, PackageFileName, PackageName, PackageVersion, RecipeFileName, Sha256Hex,
    SourceFileName, SourceSum,
};
use crate::url::PublicUrl;

/// Text a person can read: UTF-8 with no NUL. The one rule the review
/// (what it shows as text), B5 (the file an `install` names) and the
/// checker (a package's `.INSTALL`) share, since the script pacman runs as
/// root must be one the person could read.
pub fn is_text(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|text| !text.contains('\0'))
}

/// The checker's exit when its unit lets it open a socket: its sandbox is
/// not in place, and it read nothing (`aurcheck::CheckExit::Sandbox`, a
/// test holds them equal). Root refuses it as `checker_sandbox`.
pub const SANDBOX_EXIT: i32 = 7;

/// The most bytes of JSON the checker may print.
pub const ANSWER_MAX_BYTES: usize = 256 * 1024;
/// The most entries of one relation list (`depend`, `provides`, ...).
pub const RELATIONS_MAX: usize = 512;
/// The longest relation name, in bytes.
pub const RELATION_NAME_MAX: usize = 256;
/// The longest version constraint, operator included, in bytes.
pub const CONSTRAINT_MAX: usize = 160;
/// The longest `arch` value read.
pub const ARCH_MAX: usize = 32;

/// A list of at most `MAX` items: a longer one refuses the whole answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Capped<T, const MAX: usize>(Vec<T>);

impl<T, const MAX: usize> Capped<T, MAX> {
    pub fn new(items: Vec<T>) -> Option<Self> {
        (items.len() <= MAX).then_some(Self(items))
    }

    pub fn as_slice(&self) -> &[T] {
        &self.0
    }
}

impl<'de, T: Deserialize<'de>, const MAX: usize> Deserialize<'de> for Capped<T, MAX> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Items<T, const MAX: usize>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const MAX: usize> serde::de::Visitor<'de> for Items<T, MAX> {
            type Value = Capped<T, MAX>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a list of at most {MAX} items")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    if items.len() == MAX {
                        return Err(serde::de::Error::invalid_length(MAX + 1, &self));
                    }
                    items.push(item);
                }
                Ok(Capped(items))
            }
        }
        deserializer.deserialize_seq(Items::<T, MAX>(std::marker::PhantomData))
    }
}

/// Not a value of its type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a {0}")]
pub struct AnswerValueError(&'static str);

/// The name of a relation (`depend`, `provides`, `conflict`, `replaces`):
/// 1 to [`RELATION_NAME_MAX`] bytes of `[A-Za-z0-9@._+-]`, not starting with
/// `-` or `.`. Wider than [`PackageName`] (upper case for sonames); a name
/// that is not also a [`PackageName`] cannot be a package's.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RelationName(String);

impl RelationName {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name as a package name, when it is one.
    pub fn as_package_name(&self) -> Option<PackageName> {
        self.0.parse().ok()
    }
}

impl FromStr for RelationName {
    type Err = AnswerValueError;

    fn from_str(text: &str) -> Result<Self, AnswerValueError> {
        let good = !text.is_empty()
            && text.len() <= RELATION_NAME_MAX
            && !text.starts_with(['-', '.'])
            && text.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b'+' | b'-')
            });
        good.then(|| Self(text.to_string()))
            .ok_or(AnswerValueError("relation name"))
    }
}

impl TryFrom<String> for RelationName {
    type Error = AnswerValueError;

    fn try_from(text: String) -> Result<Self, AnswerValueError> {
        text.parse()
    }
}

impl From<RelationName> for String {
    fn from(name: RelationName) -> String {
        name.0
    }
}

impl fmt::Display for RelationName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A version constraint as `.PKGINFO` writes it after the name: `<`, `<=`,
/// `=`, `>=` or `>`, then 1 or more bytes of `[A-Za-z0-9._+:~-]`, at most
/// [`CONSTRAINT_MAX`] bytes in all. Shown, never compared or run.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Constraint(String);

impl Constraint {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Constraint {
    type Err = AnswerValueError;

    fn from_str(text: &str) -> Result<Self, AnswerValueError> {
        let bad = AnswerValueError("version constraint");
        if text.len() > CONSTRAINT_MAX {
            return Err(bad);
        }
        let version = ["<=", ">=", "<", ">", "="]
            .iter()
            .find_map(|op| text.strip_prefix(op))
            .ok_or(bad)?;
        let good = !version.is_empty()
            && version.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b':' | b'~' | b'-')
            });
        good.then(|| Self(text.to_string())).ok_or(bad)
    }
}

impl TryFrom<String> for Constraint {
    type Error = AnswerValueError;

    fn try_from(text: String) -> Result<Self, AnswerValueError> {
        text.parse()
    }
}

impl From<Constraint> for String {
    fn from(constraint: Constraint) -> String {
        constraint.0
    }
}

/// One relation: a name and, when `.PKGINFO` gives one, its constraint.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relation {
    pub name: RelationName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraint: Option<Constraint>,
}

impl Relation {
    /// `name[op version]`, as `.PKGINFO` writes a relation: split at the
    /// first `<`, `>` or `=`.
    pub fn parse(text: &str) -> Option<Self> {
        let at = text.find(['<', '>', '=']);
        let (name, constraint) = match at {
            Some(at) => (&text[..at], Some(text[at..].parse().ok()?)),
            None => (text, None),
        };
        Some(Self {
            name: name.parse().ok()?,
            constraint,
        })
    }
}

/// The architecture a package says it is for: `x86_64`, `any`, or another
/// word of at most [`ARCH_MAX`] bytes of `[a-z0-9_]`, which root refuses.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ArchName(String);

impl ArchName {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this computer installs it: `x86_64` or `any`.
    pub fn is_installable(&self) -> bool {
        matches!(self.0.as_str(), "x86_64" | "any")
    }
}

impl FromStr for ArchName {
    type Err = AnswerValueError;

    fn from_str(text: &str) -> Result<Self, AnswerValueError> {
        let good = !text.is_empty()
            && text.len() <= ARCH_MAX
            && text
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        good.then(|| Self(text.to_string()))
            .ok_or(AnswerValueError("architecture"))
    }
}

impl TryFrom<String> for ArchName {
    type Error = AnswerValueError;

    fn try_from(text: String) -> Result<Self, AnswerValueError> {
        text.parse()
    }
}

impl From<ArchName> for String {
    fn from(arch: ArchName) -> String {
        arch.0
    }
}

/// `package` mode's answer: what `.PKGINFO` says, the `.INSTALL`'s sha256
/// (`null` when there is none), and the counts the review shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageAnswer {
    pub pkgname: PackageName,
    pub pkgbase: AurBase,
    pub pkgver: PackageVersion,
    pub arch: ArchName,
    pub depends: Capped<Relation, RELATIONS_MAX>,
    pub provides: Capped<Relation, RELATIONS_MAX>,
    pub conflicts: Capped<Relation, RELATIONS_MAX>,
    pub replaces: Capped<Relation, RELATIONS_MAX>,
    /// Required, `null` included: a missing field refuses.
    #[serde(deserialize_with = "Option::deserialize")]
    pub install_script: Option<Sha256Hex>,
    /// Entries with the setuid or setgid bit.
    pub setid_entries: u64,
    /// Entries outside `usr/` (the metadata files not counted).
    pub outside_usr: u64,
    pub systemd_units: u64,
    pub pacman_hooks: u64,
    /// Every entry of the archive, the metadata files included.
    pub entries: u64,
}

/// The most packages of one `.SRCINFO` (its reader's cap).
pub const PKGNAMES_MAX: usize = 64;
/// The most `arch` values of one `.SRCINFO` answered.
pub const ARCHES_MAX: usize = 32;
/// The most x86_64 sources of one `.SRCINFO` answered: the reader's cap
/// per array, for the plain array and the x86_64 one.
pub const SOURCES_MAX: usize = 512;

/// `srcinfo` mode's answer: a `.SRCINFO` read strictly (pacman 7.1's
/// `--printsrcinfo` keys), for x86_64. Root applies the source rules to it
/// (section 9.4); the checker only reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SrcinfoAnswer {
    pub pkgbase: AurBase,
    /// `[epoch:]pkgver-pkgrel`.
    pub version: PackageVersion,
    pub pkgnames: Capped<PackageName, PKGNAMES_MAX>,
    /// As written; root decides whether it builds here.
    pub arch: Capped<ArchName, ARCHES_MAX>,
    /// The sources makepkg uses on x86_64, in its order: the plain array,
    /// then `source_x86_64`.
    pub sources: Capped<SourceAnswer, SOURCES_MAX>,
    /// What the build needs installed on x86_64: the base's `depends` and
    /// `makedepends` and every package's `depends`, each once.
    pub needs: Capped<Relation, RELATIONS_MAX>,
    /// `validpgpkeys` is not empty.
    pub validpgpkeys: bool,
    /// Each package that gets an install script, with the recipe file its
    /// `install` names (its own, else the base's), in `pkgnames` order.
    pub installs: Capped<PackageInstall, PKGNAMES_MAX>,
}

/// A package's install script: the recipe file `install` names for it,
/// which pacman runs as root. The built package's `.INSTALL` must be
/// exactly this file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageInstall {
    pub pkgname: PackageName,
    pub file: RecipeFileName,
}

/// One source as its entry reads, before any rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceAnswer {
    /// A file of the recipe.
    Local { name: SourceFileName },
    /// A download over https, saved as `name`. `sum`: the first of its
    /// sums that pins the content (sha256, sha512 or b2), `null` when none
    /// does (none, `SKIP`, or only weak ones). Required, `null` included.
    Https {
        name: SourceFileName,
        url: PublicUrl,
        #[serde(deserialize_with = "Option::deserialize")]
        sum: Option<SourceSum>,
    },
    /// A git repository over https, saved as `name`; `signed` is makepkg's
    /// `?signed`.
    Git {
        name: SourceFileName,
        url: PublicUrl,
        fragment: GitRef,
        signed: bool,
    },
    /// An entry the store cannot take as written.
    Unsupported { why: UnsupportedSource },
}

/// Why an entry is not one the store takes, before any rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsupportedSource {
    /// A scheme other than `https` or `git+https` (`http`, `ftp`, `git://`,
    /// `git+ssh`, svn...).
    Scheme,
    /// An https location outside the URL grammar, or not public (a user
    /// name, an IP literal, a local name).
    Url,
    /// No usable file name.
    FileName,
    /// A fragment or a query the store does not take.
    Fragment,
}

/// Reads a whole `srcinfo` answer, as [`read_answer`] does.
pub fn read_srcinfo_answer(bytes: &[u8]) -> Option<SrcinfoAnswer> {
    if bytes.len() > ANSWER_MAX_BYTES {
        return None;
    }
    let text = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    serde_json::from_slice(text).ok()
}

/// `plan` mode's input on stdin: the files of the install, in its order.
/// The checker reads it with the same rules and builds pacman's argv from
/// the parsed names only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanInput {
    pub files: Capped<PackageFileName, 8>,
}

/// The most bytes of `plan` mode's input.
pub const PLAN_INPUT_MAX_BYTES: usize = 4096;

/// Reads a whole answer: at most [`ANSWER_MAX_BYTES`], one JSON object,
/// nothing after it but a newline.
pub fn read_answer(bytes: &[u8]) -> Option<PackageAnswer> {
    if bytes.len() > ANSWER_MAX_BYTES {
        return None;
    }
    let text = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    serde_json::from_slice(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relation_splits_at_its_first_operator() {
        let r = Relation::parse("glibc>=2.40").unwrap();
        assert_eq!(r.name.as_str(), "glibc");
        assert_eq!(r.constraint.unwrap().as_str(), ">=2.40");
        let r = Relation::parse("libGL.so=1-64").unwrap();
        assert_eq!(r.name.as_str(), "libGL.so");
        assert_eq!(
            r.name.as_package_name().map(|n| n.as_str().to_string()),
            Some("libGL.so".to_string())
        );
        assert_eq!(Relation::parse("bash").unwrap().constraint, None);
        for bad in ["", "-x", ".x", "a b", "a>=", "a=>1", "a<=1 2", "a\n", "=1"] {
            assert!(Relation::parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn an_architecture_is_one_lowercase_word() {
        assert!("x86_64".parse::<ArchName>().unwrap().is_installable());
        assert!("any".parse::<ArchName>().unwrap().is_installable());
        assert!(!"aarch64".parse::<ArchName>().unwrap().is_installable());
        for bad in ["", "X86_64", "x86-64", "a b", &"a".repeat(ARCH_MAX + 1)] {
            assert!(bad.parse::<ArchName>().is_err(), "{bad:?}");
        }
    }

    fn sample() -> PackageAnswer {
        PackageAnswer {
            pkgname: "foo".parse().unwrap(),
            pkgbase: "foo".parse().unwrap(),
            pkgver: "1.0-1".parse().unwrap(),
            arch: "x86_64".parse().unwrap(),
            depends: Capped::new(vec![Relation::parse("glibc").unwrap()]).unwrap(),
            provides: Capped::new(Vec::new()).unwrap(),
            conflicts: Capped::new(Vec::new()).unwrap(),
            replaces: Capped::new(Vec::new()).unwrap(),
            install_script: Some(Sha256Hex::from_bytes([7; 32])),
            setid_entries: 0,
            outside_usr: 1,
            systemd_units: 0,
            pacman_hooks: 0,
            entries: 12,
        }
    }

    #[test]
    fn an_answer_round_trips_and_its_reader_is_closed() {
        let answer = sample();
        let line = serde_json::to_vec(&answer).unwrap();
        assert_eq!(read_answer(&line), Some(answer.clone()));
        let mut with_newline = line.clone();
        with_newline.push(b'\n');
        assert_eq!(read_answer(&with_newline), Some(answer));
        let mut value: serde_json::Value = serde_json::from_slice(&line).unwrap();
        value["extra"] = serde_json::json!(1);
        assert_eq!(read_answer(&serde_json::to_vec(&value).unwrap()), None);
        let mut trailing = line.clone();
        trailing.extend_from_slice(b"\n{}");
        assert_eq!(read_answer(&trailing), None);
        assert_eq!(read_answer(&vec![b' '; ANSWER_MAX_BYTES + 1]), None);
    }

    /// Every field is parsed again by its type on the way in: a bad value
    /// in any one refuses the whole answer.
    #[test]
    fn every_field_is_revalidated() {
        let good: serde_json::Value = serde_json::to_value(sample()).unwrap();
        let bad: &[(&str, serde_json::Value)] = &[
            ("pkgname", serde_json::json!("-foo")),
            ("pkgname", serde_json::json!("../x")),
            ("pkgbase", serde_json::json!("-x")),
            ("pkgver", serde_json::json!("1.0")),
            ("arch", serde_json::json!("X")),
            ("depends", serde_json::json!([{"name": "a b"}])),
            (
                "provides",
                serde_json::json!([{"name": "a", "constraint": "~1"}]),
            ),
            ("conflicts", serde_json::json!([{"name": "a", "other": 1}])),
            (
                "replaces",
                serde_json::json!(vec![serde_json::json!({"name": "a"}); RELATIONS_MAX + 1]),
            ),
            ("install_script", serde_json::json!("00")),
            ("install_script", serde_json::json!("A".repeat(64))),
            ("setid_entries", serde_json::json!(-1)),
            ("entries", serde_json::json!("1")),
        ];
        for (field, value) in bad {
            let mut answer = good.clone();
            answer[*field] = value.clone();
            let bytes = serde_json::to_vec(&answer).unwrap();
            assert_eq!(read_answer(&bytes), None, "{field}: {value}");
        }
        for field in good.as_object().unwrap().keys() {
            let mut answer = good.clone();
            answer.as_object_mut().unwrap().remove(field);
            let bytes = serde_json::to_vec(&answer).unwrap();
            assert_eq!(read_answer(&bytes), None, "without {field}");
        }
    }
}
