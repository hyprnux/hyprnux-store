//! The rules a recipe's sources must meet before a build
//! (section 9.4 step 2, and the decisions of 2026-10-08).
//!
//! For each source of the build architecture ([`BUILD_ARCH`]):
//!
//! - **https only.** A download is `https://` to a public name: no `http`,
//!   `ftp`, `file`, `rsync`, `scp` or `ssh`, no user name, IP literal or
//!   local name. A VCS source is git over https (`git+https://`) only:
//!   `git://`, `git+ssh`, `git+http`, `git+file`, svn, hg, bzr and fossil
//!   are refused. An scp-like `host:path` or an `ext::` command is no
//!   file name and is refused too.
//! - **Pinned content.** A download with a sha256, sha512 or b2 sum is
//!   checked against it. One with none, `SKIP` alone, or only weak sums
//!   (md5, sha1, ck, and sha224 or sha384, which are outside that list)
//!   [`Decision::NeedsPin`]: root pins the sha256 of the bytes it fetched,
//!   and the person confirms that pin for this source alone on the build
//!   plan ([`SourceVerdict::pin_reason`] says why). makepkg still checks the
//!   weak sums of the pinned file in the build.
//! - **git** takes `SKIP` or any sum, because it is pinned another way: it
//!   [`Decision::NeedsPin`], the commit and tree the person confirms
//!   ([`super::pin`]), before any build. `#commit=` takes a full object
//!   name only; `?signed` refuses it: v1 checks no signature.
//! - **Local files** come from the reviewed snapshot only, whose bytes the
//!   review hashed: that hash pins them, whatever their sums say.
//! - Two sources saved under one name, or a download named like a file of
//!   the recipe, refuse the second.
//!
//! And for the recipe: it must build for x86_64 (or `any`), list no
//! `validpgpkeys` (v1 fetches no key), and fetch at most
//! [`MAX_REMOTE_SOURCES`] remote sources, [`MAX_GIT_SOURCES`] of them git.
//! [`check_evaluation`] then holds the sources the sandboxed
//! `makepkg --printsrcinfo` declares to those of the reviewed `.SRCINFO`
//! ([`RecipeRefusal::SourcesMismatch`]).
//!
//! Every refusal is a typed reason with a Basic sentence (plain words, no
//! technical term), an Advanced detail, as catalog keys, and the closed-set
//! code of section 9.2's refusals ([`Refusal::code`]).

use std::collections::BTreeSet;

use crate::i18n::keys::{self, Key};
use crate::url::UrlError;

use super::source::{SchemeName, Source, SourceKind, Unsupported, Vcs};
use super::srcinfo::Srcinfo;
use super::sum::SumAlgo;
use super::{Recipe, BUILD_ARCH};

/// Most remote sources (downloads and git) of one recipe (section 9.4).
pub const MAX_REMOTE_SOURCES: usize = 32;
/// Most git sources of one recipe. The build-wide cap of 16 is the
/// caller's: it sees every node.
pub const MAX_GIT_SOURCES: usize = 16;

/// Why a source is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A scheme other than https (`http`, `ftp`, `file`, `git://`,
    /// `git+ssh`...).
    NotHttps(SchemeName),
    /// A VCS other than git.
    UnsupportedVcs(Vcs),
    /// An `https` location outside the URL grammar.
    MalformedUrl(UrlError),
    /// An `https` URL with a user name, an IP literal or a local name.
    UnsafeHost(UrlError),
    /// No usable file name.
    BadFileName,
    /// A fragment or a query the store does not take.
    BadFragment,
    /// A local file the reviewed snapshot does not hold.
    NotInRecipe,
    /// A name already used by another source or by a file of the recipe.
    DuplicateFile,
    /// No checksum at all. Not a refusal of [`check_sources`]: the reason
    /// of a [`Decision::NeedsPin`] ([`SourceVerdict::pin_reason`]).
    NoChecksum,
    /// `SKIP` and no sum that pins the content.
    SkippedChecksum,
    /// Only sums that do not pin the content, by algorithm.
    WeakChecksum(Vec<SumAlgo>),
    /// A git source with `?signed`.
    SignedSource,
}

/// Why the recipe as a whole is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecipeRefusal {
    /// Neither x86_64 nor `any` in `arch`; the architectures it lists.
    Architecture(Vec<String>),
    /// `validpgpkeys` is not empty; the fingerprints.
    SigningKeys(Vec<String>),
    /// More than [`MAX_REMOTE_SOURCES`] remote sources; how many.
    TooManySources(usize),
    /// More than [`MAX_GIT_SOURCES`] git sources; how many.
    TooManyGit(usize),
    /// The evaluated recipe declares other sources than its reviewed
    /// `.SRCINFO` (entries, order, names, URLs, fragments, sums or
    /// `validpgpkeys`): the `.SRCINFO` is out of date, or the recipe's code
    /// computes its sources. Each list is the entries as written, with
    /// their sums, untrusted text for the Advanced detail.
    SourcesMismatch {
        reviewed: Vec<String>,
        evaluated: Vec<String>,
    },
}

/// What happens to one source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allowed,
    /// Allowed once pinned and that pin confirmed: a git source by its
    /// commit and tree, a download with no strong sum by the sha256 root
    /// computes over the bytes it fetched.
    NeedsPin,
    Refused(Refusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceVerdict {
    pub source: Source,
    pub decision: Decision,
}

impl SourceVerdict {
    /// Why a download needs root's pin: [`Refusal::NoChecksum`],
    /// [`Refusal::SkippedChecksum`] or [`Refusal::WeakChecksum`]. `None`
    /// for any other source or decision (a git source is pinned by its
    /// commit, not for a missing sum).
    pub fn pin_reason(&self) -> Option<Refusal> {
        match (&self.decision, &self.source.kind) {
            (Decision::NeedsPin, SourceKind::Https(_)) => checksum_refusal(&self.source),
            _ => None,
        }
    }
}

/// The verdict on a recipe's sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// Every source of the build architecture, in makepkg's order.
    pub sources: Vec<SourceVerdict>,
    pub recipe: Vec<RecipeRefusal>,
}

impl Verdict {
    /// A source or the recipe is refused: no pin can make it buildable.
    pub fn is_refused(&self) -> bool {
        !self.recipe.is_empty()
            || self
                .sources
                .iter()
                .any(|verdict| matches!(verdict.decision, Decision::Refused(_)))
    }

    /// The sources a build waits for a pin of: git sources, and downloads
    /// with no strong sum.
    pub fn needing_pins(&self) -> impl Iterator<Item = &Source> {
        self.sources
            .iter()
            .filter(|verdict| verdict.decision == Decision::NeedsPin)
            .map(|verdict| &verdict.source)
    }

    /// Nothing refused and nothing to pin.
    pub fn is_allowed(&self) -> bool {
        !self.is_refused() && self.needing_pins().next().is_none()
    }
}

/// Judges every source of `recipe` for [`BUILD_ARCH`] (see the module
/// docs).
pub fn check_sources(recipe: &Recipe) -> Verdict {
    let srcinfo = recipe.srcinfo();
    let mut recipe_refusals = Vec::new();
    if !srcinfo.builds_for(BUILD_ARCH) {
        recipe_refusals.push(RecipeRefusal::Architecture(
            srcinfo
                .arch
                .iter()
                .map(|arch| arch.as_str().to_string())
                .collect(),
        ));
    }
    if !srcinfo.validpgpkeys.is_empty() {
        recipe_refusals.push(RecipeRefusal::SigningKeys(srcinfo.validpgpkeys.clone()));
    }
    let declared = srcinfo.sources_for(BUILD_ARCH);
    let remote = declared
        .iter()
        .filter(|source| !matches!(source.kind, SourceKind::Local(_)))
        .count();
    if remote > MAX_REMOTE_SOURCES {
        recipe_refusals.push(RecipeRefusal::TooManySources(remote));
    }
    let git = declared.iter().filter(|source| source.is_git()).count();
    if git > MAX_GIT_SOURCES {
        recipe_refusals.push(RecipeRefusal::TooManyGit(git));
    }
    let mut names = BTreeSet::new();
    let sources = declared
        .into_iter()
        .map(|source| {
            let mut decision = decide(recipe, source);
            if let Some(name) = &source.name {
                let local = matches!(source.kind, SourceKind::Local(_));
                let taken = !names.insert(name.clone())
                    || (!local && recipe.has_file(&name.as_recipe_file()));
                if taken && !matches!(decision, Decision::Refused(_)) {
                    decision = Decision::Refused(Refusal::DuplicateFile);
                }
            }
            SourceVerdict {
                source: source.clone(),
                decision,
            }
        })
        .collect();
    Verdict {
        sources,
        recipe: recipe_refusals,
    }
}

fn decide(recipe: &Recipe, source: &Source) -> Decision {
    match &source.kind {
        SourceKind::Unsupported(why) => Decision::Refused(unsupported(why)),
        SourceKind::Git { signed: true, .. } => Decision::Refused(Refusal::SignedSource),
        SourceKind::Git { .. } => Decision::NeedsPin,
        SourceKind::Local(file) if !recipe.has_file(&file.as_recipe_file()) => {
            Decision::Refused(Refusal::NotInRecipe)
        }
        SourceKind::Local(_) => Decision::Allowed,
        SourceKind::Https(_) => match checksum_refusal(source) {
            Some(_) => Decision::NeedsPin,
            None => Decision::Allowed,
        },
    }
}

fn unsupported(why: &Unsupported) -> Refusal {
    match why {
        Unsupported::Scheme(scheme) => Refusal::NotHttps(scheme.clone()),
        Unsupported::Vcs {
            vcs: Vcs::Git,
            scheme,
        } => Refusal::NotHttps(scheme.clone()),
        Unsupported::Vcs { vcs, .. } => Refusal::UnsupportedVcs(*vcs),
        Unsupported::Url(
            why @ (UrlError::Userinfo | UrlError::IpLiteral | UrlError::LocalName),
        ) => Refusal::UnsafeHost(*why),
        Unsupported::Url(why) => Refusal::MalformedUrl(*why),
        Unsupported::FileName => Refusal::BadFileName,
        Unsupported::Fragment => Refusal::BadFragment,
    }
}

/// `None` when a sum pins the content.
fn checksum_refusal(source: &Source) -> Option<Refusal> {
    if source.sums.iter().any(|sum| sum.pins_content()) {
        return None;
    }
    if source.sums.is_empty() {
        return Some(Refusal::NoChecksum);
    }
    let mut weak: Vec<SumAlgo> = source
        .sums
        .iter()
        .filter(|sum| !sum.is_skip())
        .map(|sum| sum.algo())
        .collect();
    weak.dedup();
    Some(if weak.is_empty() {
        Refusal::SkippedChecksum
    } else {
        Refusal::WeakChecksum(weak)
    })
}

/// Holds the sources an evaluation declares (`makepkg --printsrcinfo` in
/// the sandbox, offline) to those of the reviewed `.SRCINFO` the fetch used
/// (section 9.4 step 5): the [`BUILD_ARCH`] sources must be equal entry for
/// entry, in order, each with the same sums, and `validpgpkeys` too.
/// Anything else is [`RecipeRefusal::SourcesMismatch`]; dependencies and
/// package names may differ (the caller takes them from the evaluation).
pub fn check_evaluation(reviewed: &Srcinfo, evaluated: &Srcinfo) -> Result<(), RecipeRefusal> {
    let declared = |srcinfo: &Srcinfo| -> Vec<String> {
        let mut lines: Vec<String> = srcinfo
            .sources_for(BUILD_ARCH)
            .into_iter()
            .map(source_line)
            .collect();
        lines.extend(
            srcinfo
                .validpgpkeys
                .iter()
                .map(|key| format!("validpgpkeys={key}")),
        );
        lines
    };
    let same = reviewed.sources_for(BUILD_ARCH) == evaluated.sources_for(BUILD_ARCH)
        && reviewed.validpgpkeys == evaluated.validpgpkeys;
    if same {
        Ok(())
    } else {
        Err(RecipeRefusal::SourcesMismatch {
            reviewed: declared(reviewed),
            evaluated: declared(evaluated),
        })
    }
}

/// One source as written, with its sums: `a.tar.gz::https://… sha256=…`.
fn source_line(source: &Source) -> String {
    let mut line = source.raw().to_string();
    for sum in &source.sums {
        line.push(' ');
        line.push_str(&sum.to_string());
    }
    line
}

impl Refusal {
    /// The reason's code in the closed set of section 9.2's `build_check`
    /// refusals (`unsupported_source`, `unpinned_source`, `git_fragment`,
    /// `signed_source`...).
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotHttps(_)
            | Self::UnsupportedVcs(_)
            | Self::MalformedUrl(_)
            | Self::UnsafeHost(_)
            | Self::BadFileName => "unsupported_source",
            Self::BadFragment => "git_fragment",
            Self::NotInRecipe => "not_in_recipe",
            Self::DuplicateFile => "duplicate_file",
            Self::NoChecksum | Self::SkippedChecksum | Self::WeakChecksum(_) => "unpinned_source",
            Self::SignedSource => "signed_source",
        }
    }

    /// The Basic sentence: what happened, in plain words.
    pub fn basic_key(&self) -> Key {
        self.keys().0
    }

    /// The Advanced detail, filled by [`Self::detail_args`].
    pub fn detail_key(&self) -> Key {
        self.keys().1
    }

    fn keys(&self) -> (Key, Key) {
        match self {
            Self::NotHttps(_) => (
                keys::RECIPE_REFUSED_NOT_HTTPS_BASIC,
                keys::RECIPE_REFUSED_NOT_HTTPS_DETAIL,
            ),
            Self::UnsupportedVcs(_) => (
                keys::RECIPE_REFUSED_UNSUPPORTED_VCS_BASIC,
                keys::RECIPE_REFUSED_UNSUPPORTED_VCS_DETAIL,
            ),
            Self::MalformedUrl(_) => (
                keys::RECIPE_REFUSED_MALFORMED_URL_BASIC,
                keys::RECIPE_REFUSED_MALFORMED_URL_DETAIL,
            ),
            Self::UnsafeHost(_) => (
                keys::RECIPE_REFUSED_UNSAFE_HOST_BASIC,
                keys::RECIPE_REFUSED_UNSAFE_HOST_DETAIL,
            ),
            Self::BadFileName => (
                keys::RECIPE_REFUSED_BAD_FILE_NAME_BASIC,
                keys::RECIPE_REFUSED_BAD_FILE_NAME_DETAIL,
            ),
            Self::BadFragment => (
                keys::RECIPE_REFUSED_BAD_FRAGMENT_BASIC,
                keys::RECIPE_REFUSED_BAD_FRAGMENT_DETAIL,
            ),
            Self::NotInRecipe => (
                keys::RECIPE_REFUSED_NOT_IN_RECIPE_BASIC,
                keys::RECIPE_REFUSED_NOT_IN_RECIPE_DETAIL,
            ),
            Self::DuplicateFile => (
                keys::RECIPE_REFUSED_DUPLICATE_FILE_BASIC,
                keys::RECIPE_REFUSED_DUPLICATE_FILE_DETAIL,
            ),
            Self::NoChecksum => (
                keys::RECIPE_REFUSED_NO_CHECKSUM_BASIC,
                keys::RECIPE_REFUSED_NO_CHECKSUM_DETAIL,
            ),
            Self::SkippedChecksum => (
                keys::RECIPE_REFUSED_SKIPPED_CHECKSUM_BASIC,
                keys::RECIPE_REFUSED_SKIPPED_CHECKSUM_DETAIL,
            ),
            Self::WeakChecksum(_) => (
                keys::RECIPE_REFUSED_WEAK_CHECKSUM_BASIC,
                keys::RECIPE_REFUSED_WEAK_CHECKSUM_DETAIL,
            ),
            Self::SignedSource => (
                keys::RECIPE_REFUSED_SIGNED_SOURCE_BASIC,
                keys::RECIPE_REFUSED_SIGNED_SOURCE_DETAIL,
            ),
        }
    }

    /// The detail's placeholders: always `source` (the entry as written,
    /// untrusted text), and the facts of the reason.
    pub fn detail_args(&self, source: &Source) -> Vec<(&'static str, String)> {
        let mut args = vec![("source", source.raw().to_string())];
        match self {
            Self::NotHttps(scheme) => args.push(("scheme", scheme.as_str().to_string())),
            Self::UnsupportedVcs(vcs) => args.push(("vcs", vcs.name().to_string())),
            Self::WeakChecksum(algos) => args.push((
                "algorithms",
                algos
                    .iter()
                    .map(|algo| algo.name())
                    .collect::<Vec<_>>()
                    .join(", "),
            )),
            Self::DuplicateFile => args.push((
                "file",
                source
                    .name
                    .as_ref()
                    .map(|name| name.as_str().to_string())
                    .unwrap_or_default(),
            )),
            _ => {}
        }
        args
    }

    /// The exact reason in English, for logs and reports: fixed words and
    /// typed facts, never the entry's text.
    pub fn technical(&self) -> String {
        match self {
            Self::NotHttps(scheme) => format!("scheme {scheme} is not https"),
            Self::UnsupportedVcs(vcs) => format!("VCS {} is not supported", vcs.name()),
            Self::MalformedUrl(why) => format!("malformed https URL: {why}"),
            Self::UnsafeHost(why) => format!("URL not public: {why}"),
            Self::BadFileName => "no valid file name".to_string(),
            Self::BadFragment => "unsupported fragment or query".to_string(),
            Self::NotInRecipe => "local file not in the reviewed recipe".to_string(),
            Self::DuplicateFile => "file name already used".to_string(),
            Self::NoChecksum => "no checksum".to_string(),
            Self::SkippedChecksum => "checksum SKIP on a non-git source".to_string(),
            Self::WeakChecksum(algos) => format!(
                "only {} checksums (sha256, sha512 or b2 needed)",
                algos
                    .iter()
                    .map(|algo| algo.name())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::SignedSource => "git source asks for ?signed".to_string(),
        }
    }
}

impl RecipeRefusal {
    /// The closed-set code (section 9.2): `architecture`, `signed_source`,
    /// `too_many_sources`, `sources_mismatch`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Architecture(_) => "architecture",
            Self::SigningKeys(_) => "signed_source",
            Self::TooManySources(_) | Self::TooManyGit(_) => "too_many_sources",
            Self::SourcesMismatch { .. } => "sources_mismatch",
        }
    }

    pub fn basic_key(&self) -> Key {
        match self {
            Self::Architecture(_) => keys::RECIPE_REFUSED_ARCHITECTURE_BASIC,
            Self::SigningKeys(_) => keys::RECIPE_REFUSED_SIGNING_KEYS_BASIC,
            Self::TooManySources(_) => keys::RECIPE_REFUSED_TOO_MANY_SOURCES_BASIC,
            Self::TooManyGit(_) => keys::RECIPE_REFUSED_TOO_MANY_GIT_BASIC,
            Self::SourcesMismatch { .. } => keys::RECIPE_REFUSED_SOURCES_MISMATCH_BASIC,
        }
    }

    pub fn detail_key(&self) -> Key {
        match self {
            Self::Architecture(_) => keys::RECIPE_REFUSED_ARCHITECTURE_DETAIL,
            Self::SigningKeys(_) => keys::RECIPE_REFUSED_SIGNING_KEYS_DETAIL,
            Self::TooManySources(_) => keys::RECIPE_REFUSED_TOO_MANY_SOURCES_DETAIL,
            Self::TooManyGit(_) => keys::RECIPE_REFUSED_TOO_MANY_GIT_DETAIL,
            Self::SourcesMismatch { .. } => keys::RECIPE_REFUSED_SOURCES_MISMATCH_DETAIL,
        }
    }

    pub fn detail_args(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::Architecture(arch) => vec![("architectures", arch.join(", "))],
            Self::SigningKeys(keys) => vec![("fingerprints", keys.join(", "))],
            Self::TooManySources(count) => vec![
                ("count", count.to_string()),
                ("max", MAX_REMOTE_SOURCES.to_string()),
            ],
            Self::TooManyGit(count) => vec![
                ("count", count.to_string()),
                ("max", MAX_GIT_SOURCES.to_string()),
            ],
            Self::SourcesMismatch {
                reviewed,
                evaluated,
            } => vec![
                ("reviewed", reviewed.join("; ")),
                ("evaluated", evaluated.join("; ")),
            ],
        }
    }

    pub fn technical(&self) -> String {
        match self {
            Self::Architecture(arch) => format!("arch is {}, not {BUILD_ARCH}", arch.join(" ")),
            Self::SigningKeys(keys) => format!("{} validpgpkeys", keys.len()),
            Self::TooManySources(count) => {
                format!("{count} remote sources, more than {MAX_REMOTE_SOURCES}")
            }
            Self::TooManyGit(count) => format!("{count} git sources, more than {MAX_GIT_SOURCES}"),
            Self::SourcesMismatch {
                reviewed,
                evaluated,
            } => format!(
                "evaluated sources differ from .SRCINFO ({} entries reviewed, {} evaluated)",
                reviewed.len(),
                evaluated.len()
            ),
        }
    }
}

/// One of each reason, for the tests that hold them to the catalogs.
#[cfg(test)]
pub(super) fn every_refusal() -> Vec<Refusal> {
    vec![
        Refusal::NotHttps(
            match super::source::Source::parse("http://example.org/a").kind {
                SourceKind::Unsupported(Unsupported::Scheme(scheme)) => scheme,
                other => panic!("{other:?}"),
            },
        ),
        Refusal::UnsupportedVcs(Vcs::Svn),
        Refusal::MalformedUrl(UrlError::BadHost),
        Refusal::UnsafeHost(UrlError::IpLiteral),
        Refusal::BadFileName,
        Refusal::BadFragment,
        Refusal::NotInRecipe,
        Refusal::DuplicateFile,
        Refusal::NoChecksum,
        Refusal::SkippedChecksum,
        Refusal::WeakChecksum(vec![SumAlgo::Md5]),
        Refusal::SignedSource,
    ]
}

#[cfg(test)]
pub(super) fn every_recipe_refusal() -> Vec<RecipeRefusal> {
    vec![
        RecipeRefusal::Architecture(vec!["aarch64".into()]),
        RecipeRefusal::SigningKeys(vec!["0".repeat(40)]),
        RecipeRefusal::TooManySources(MAX_REMOTE_SOURCES + 1),
        RecipeRefusal::TooManyGit(MAX_GIT_SOURCES + 1),
        RecipeRefusal::SourcesMismatch {
            reviewed: vec!["a.tar.gz".into()],
            evaluated: vec![],
        },
    ]
}
