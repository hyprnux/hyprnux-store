//! `/hyprnux/plan.json`, which root writes for one step and binds
//! read-only (`docs/privileged-helper.md` section 9.3): typed, at most
//! [`PLAN_MAX`] bytes, every field a checked type, no field unknown.
//!
//! The stage program trusts no value of it beyond its type: a URL is only
//! ever an argument after `--` of `curl` or `git`, inside the container;
//! a name is one path component; an index is a number.

use serde::{Deserialize, Serialize};

use crate::helper::aur::net::netlink::NetnsCookie;

use crate::ident::{
    CommitId, GitRef, PackageFileName, PackageName, RecipeFileName, Sha256Hex, SourceFileName,
    TreeHash,
};

/// The largest plan.
pub const PLAN_MAX: u64 = 64 << 10;
/// The most remote sources of a node (section 9.4).
pub const SOURCES_MAX: usize = 32;
/// The most git sources of a node.
pub const GIT_SOURCES_MAX: usize = 16;
/// The most files of a recipe (the request's cap).
pub const RECIPE_FILES_MAX: usize = 64;
/// The most repository packages one `Prep` installs.
pub const PACKAGES_MAX: usize = 1024;
/// The most AUR dependency packages one `Build` installs: every other
/// node of the request (`MAX_NODES - 1`) with its most exports
/// (`EXPORT_FILES_MAX`), 7 × 16. The stage program does not link the
/// protocol; the build's tests hold the two equal.
pub const AUR_DEPS_MAX: usize = 112;
/// The longest URL.
pub const URL_MAX: usize = 4096;
/// The most jobs `MAKEFLAGS` names.
pub const JOBS_MAX: u32 = 1024;

/// One step's plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub enum StagePlan {
    Init,
    Prep(PrepPlan),
    Fetch(FetchPlan),
    Evaluate(EvaluatePlan),
    Build(BuildPlan),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrepPlan {
    /// Signed repository packages, from the bound run cache.
    pub packages: Vec<PackageName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchPlan {
    pub sources: Vec<FetchItem>,
}

/// A declared remote source, by its index in the node's source list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchItem {
    pub index: u32,
    pub url: HttpsUrl,
    /// `None` for a tarball; the fragment for a `-git` source.
    pub git: Option<GitRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluatePlan {
    pub recipe: Vec<PlanFile>,
    pub network: NetRule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildPlan {
    pub recipe: Vec<PlanFile>,
    pub network: NetRule,
    pub sources: Vec<BuildSource>,
    /// The node's AUR dependencies' packages, in `/hyprnux/aurdeps`.
    pub aur_deps: Vec<PackageFileName>,
    /// `MAKEFLAGS=-j<jobs>`.
    pub jobs: u32,
    /// `makepkg --ignorearch`: the request's node asked for it, for a
    /// recipe whose `arch` has neither x86_64 nor `any`.
    pub ignore_arch: bool,
}

/// A recipe file and its reviewed sum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanFile {
    pub name: RecipeFileName,
    pub sha256: Sha256Hex,
}

/// The network a recipe-code step must find (MUST h).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetRule {
    /// The fetch namespace's cookie, recorded at the cut, if one was made.
    pub fetch_cookie: Option<NetnsCookie>,
    /// A ticked `Build`'s own namespace cookie; `None`: `lo` only.
    pub optin_cookie: Option<NetnsCookie>,
}

/// A source of a `Build`, in `/hyprnux/src`, as root copied it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BuildSource {
    /// A tarball: `/hyprnux/src/<name>`, copied as `SRCDEST/<name>`.
    File {
        name: SourceFileName,
        sha256: Sha256Hex,
    },
    /// A `-git` source: `/hyprnux/src/bundle-<index>`, made into the
    /// mirror `SRCDEST/<dir>`.
    Git {
        index: u32,
        dir: SourceFileName,
        url: HttpsUrl,
        fragment: GitRef,
        commit: CommitId,
        tree: TreeHash,
        bundle_sha256: Sha256Hex,
    },
}

/// An `https://` URL of at most [`URL_MAX`] printable ASCII bytes, with a
/// host. Never parsed further here: `curl --proto =https` and git's
/// `protocol.allow` hold the scheme again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HttpsUrl(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not an https URL")]
pub struct NotHttps;

impl HttpsUrl {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for HttpsUrl {
    type Error = NotHttps;

    fn try_from(text: String) -> Result<Self, NotHttps> {
        let host = text.strip_prefix("https://").ok_or(NotHttps)?;
        let printable = text.bytes().all(|byte| byte.is_ascii_graphic());
        if text.len() > URL_MAX || !printable || host.is_empty() || host.starts_with('/') {
            return Err(NotHttps);
        }
        Ok(Self(text))
    }
}

impl From<HttpsUrl> for String {
    fn from(url: HttpsUrl) -> String {
        url.0
    }
}

/// serde lets a unit variant of an internally tagged enum carry any
/// field: `init`'s plan is the tag alone.
fn init_only(bytes: &[u8]) -> Result<(), PlanError> {
    let map: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(bytes).map_err(|why| PlanError::Json(why.to_string()))?;
    if map.len() == 1 {
        Ok(())
    } else {
        Err(PlanError::Json("init takes no field".into()))
    }
}

/// The plan is not one this program runs.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("the plan is over {PLAN_MAX} bytes")]
    TooLarge,
    #[error("the plan: {0}")]
    Json(String),
    #[error("the plan is over a cap or repeats a name")]
    Caps,
}

impl StagePlan {
    /// Reads `bytes` and holds the plan to its caps.
    pub fn parse(bytes: &[u8]) -> Result<Self, PlanError> {
        if bytes.len() as u64 > PLAN_MAX {
            return Err(PlanError::TooLarge);
        }
        let plan: Self =
            serde_json::from_slice(bytes).map_err(|why| PlanError::Json(why.to_string()))?;
        if plan == Self::Init {
            init_only(bytes)?;
        }
        plan.check_caps()?;
        Ok(plan)
    }

    fn check_caps(&self) -> Result<(), PlanError> {
        let fine = match self {
            Self::Init => true,
            Self::Prep(prep) => prep.packages.len() <= PACKAGES_MAX,
            Self::Fetch(fetch) => {
                let git = fetch.sources.iter().filter(|s| s.git.is_some()).count();
                !fetch.sources.is_empty()
                    && fetch.sources.len() <= SOURCES_MAX
                    && git <= GIT_SOURCES_MAX
                    && distinct(fetch.sources.iter().map(|s| s.index))
            }
            Self::Evaluate(evaluate) => recipe_fine(&evaluate.recipe),
            Self::Build(build) => {
                let git = build
                    .sources
                    .iter()
                    .filter(|s| matches!(s, BuildSource::Git { .. }))
                    .count();
                recipe_fine(&build.recipe)
                    && build.sources.len() <= SOURCES_MAX
                    && git <= GIT_SOURCES_MAX
                    && distinct(build.sources.iter().map(BuildSource::srcdest_name))
                    && distinct(build.sources.iter().filter_map(BuildSource::git_index))
                    && build.aur_deps.len() <= AUR_DEPS_MAX
                    && distinct(build.aur_deps.iter().map(|f| f.as_str().to_string()))
                    && (1..=JOBS_MAX).contains(&build.jobs)
            }
        };
        fine.then_some(()).ok_or(PlanError::Caps)
    }
}

impl BuildSource {
    /// Its name in `SRCDEST`.
    pub fn srcdest_name(&self) -> String {
        match self {
            Self::File { name, .. } => name.as_str().to_string(),
            Self::Git { dir, .. } => dir.as_str().to_string(),
        }
    }

    fn git_index(&self) -> Option<u32> {
        match self {
            Self::File { .. } => None,
            Self::Git { index, .. } => Some(*index),
        }
    }
}

fn recipe_fine(recipe: &[PlanFile]) -> bool {
    !recipe.is_empty()
        && recipe.len() <= RECIPE_FILES_MAX
        && distinct(recipe.iter().map(|f| f.name.as_str().to_string()))
}

fn distinct<T: Ord>(items: impl Iterator<Item = T>) -> bool {
    let mut all: Vec<T> = items.collect();
    let len = all.len();
    all.sort();
    all.dedup();
    all.len() == len
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUM: &str = "0000000000000000000000000000000000000000000000000000000000000001";
    const COMMIT: &str = "1111111111111111111111111111111111111111";
    const TREE: &str = "2222222222222222222222222222222222222222";

    fn build_json(extra: &str) -> String {
        format!(
            r#"{{"step":"build","recipe":[{{"name":"PKGBUILD","sha256":"{SUM}"}}],
            "network":{{"fetch_cookie":7,"optin_cookie":null}},
            "sources":[{{"kind":"file","name":"foo-1.tar.gz","sha256":"{SUM}"}},
              {{"kind":"git","index":1,"dir":"foo","url":"https://example.org/foo.git",
                "fragment":{{"kind":"tag","value":"v1"}},"commit":"{COMMIT}","tree":"{TREE}",
                "bundle_sha256":"{SUM}"}}],
            "aur_deps":["libfoo-1-1-x86_64.pkg.tar.zst"],"jobs":3,"ignore_arch":false{extra}}}"#
        )
    }

    #[test]
    fn every_step_reads_back() {
        assert_eq!(StagePlan::parse(br#"{"step":"init"}"#), Ok(StagePlan::Init));
        assert!(matches!(
            StagePlan::parse(br#"{"step":"init","x":1}"#),
            Err(PlanError::Json(_))
        ));
        let plan = StagePlan::parse(build_json("").as_bytes()).unwrap();
        let StagePlan::Build(build) = plan else {
            panic!("{plan:?}")
        };
        assert_eq!(build.jobs, 3);
        assert!(!build.ignore_arch);
        assert_eq!(build.network.fetch_cookie, Some(NetnsCookie::of(7)));
        assert_eq!(build.sources[1].srcdest_name(), "foo");
        let fetch = r#"{"step":"fetch","sources":[{"index":0,"url":"https://example.org/a.tar.gz","git":null},
            {"index":2,"url":"https://example.org/b.git","git":{"kind":"default"}}]}"#;
        assert!(matches!(
            StagePlan::parse(fetch.as_bytes()),
            Ok(StagePlan::Fetch(_))
        ));
        let prep = br#"{"step":"prep","packages":["gcc","make"]}"#;
        assert!(matches!(StagePlan::parse(prep), Ok(StagePlan::Prep(_))));
    }

    #[test]
    fn an_unknown_field_a_bad_value_or_a_cap_refuses() {
        assert!(StagePlan::parse(build_json(r#","more":1"#).as_bytes()).is_err());
        for (from, to) in [
            ("\"jobs\":3", "\"jobs\":0"),
            ("\"ignore_arch\":false", "\"ignore_arch\":null"),
            (",\"ignore_arch\":false", ""),
            ("https://example.org/foo.git", "http://example.org/foo.git"),
            ("https://example.org/foo.git", "https://"),
            ("https://example.org/foo.git", "https://a b"),
            ("\"dir\":\"foo\"", "\"dir\":\"../foo\""),
            ("\"dir\":\"foo\"", "\"dir\":\"foo-1.tar.gz\""),
            ("\"name\":\"foo-1.tar.gz\"", "\"name\":\".hidden\""),
            ("\"name\":\"PKGBUILD\"", "\"name\":\"a/b\""),
            ("x86_64.pkg.tar.zst", "x86_64.pkg.tar.zst/../x"),
            (COMMIT, "abc"),
        ] {
            let json = build_json("").replace(from, to);
            assert!(StagePlan::parse(json.as_bytes()).is_err(), "{to}");
        }
        // No repository dependency: an empty `Prep`, its tree only.
        assert!(StagePlan::parse(br#"{"step":"prep","packages":[]}"#).is_ok());
        let over: Vec<String> = (0..=PACKAGES_MAX).map(|i| format!("\"p{i}\"")).collect();
        let over = format!(r#"{{"step":"prep","packages":[{}]}}"#, over.join(","));
        assert_eq!(StagePlan::parse(over.as_bytes()), Err(PlanError::Caps));
        assert!(StagePlan::parse(br#"{"step":"prep","packages":["-rf"]}"#).is_err());
        assert!(StagePlan::parse(br#"{"step":"other"}"#).is_err());
        let big = vec![b' '; PLAN_MAX as usize + 1];
        assert_eq!(StagePlan::parse(&big), Err(PlanError::TooLarge));
        let many: Vec<String> = (0..=SOURCES_MAX)
            .map(|i| format!(r#"{{"index":{i},"url":"https://e.org/{i}","git":null}}"#))
            .collect();
        let json = format!(r#"{{"step":"fetch","sources":[{}]}}"#, many.join(","));
        assert_eq!(StagePlan::parse(json.as_bytes()), Err(PlanError::Caps));
        let twice = r#"{"step":"fetch","sources":[{"index":1,"url":"https://e.org/a","git":null},
            {"index":1,"url":"https://e.org/b","git":null}]}"#;
        assert_eq!(StagePlan::parse(twice.as_bytes()), Err(PlanError::Caps));
    }
}
