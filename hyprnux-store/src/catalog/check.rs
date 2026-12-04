//! `--check-catalog`: the catalog the app builds, printed as JSON with no
//! window. Numbers and fixed words only, like `--check-sources`: never a
//! package name, an app id, a file name or an error's own sentence, so the
//! output can be shared as is.
//!
//! It detects pacman as the app does (which runs `pacman-conf` and copies
//! the databases under `$XDG_RUNTIME_DIR`, both read-only), reads its
//! index once, reads the AppStream data the app would (the system's, or
//! the user's cache's when newer: [`AppStreamSource`]) and builds one
//! [`Snapshot`] with the editorial file's marks ([`EditorialSource`]). With
//! a QA folder (`--qa-appstream-dir` or `--qa-editorial-dir`, debug builds)
//! that is missing or refused, nothing is built: the check never falls back
//! to the system's.

use std::collections::BTreeMap;

use serde::Serialize;

use super::categories::Category;
use super::editorial::{EditorialSource, Matched};
use super::snapshot::{Snapshot, SystemGroup};
use super::source::{self, AppStreamSource};
use super::swcatalog::State;
use super::Lang;
use crate::backend::registry::RegistryError;
use crate::sources::{Sources, System};

/// Why no report was printed (exit 1).
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error("the sources cannot be listed: {0}")]
    Registry(#[from] RegistryError),
    #[error("the AppStream folder given is {0}: nothing is read instead")]
    QaFolder(&'static str),
    #[error("the editorial file given is {0}: nothing is read instead")]
    QaEditorial(&'static str),
    #[error("the report cannot be written: {0}")]
    Json(#[from] serde_json::Error),
}

/// Runs the check on `system` in `lang`, the AppStream catalogs read from
/// `appstream` for the system package pacman says is installed, the picks
/// from `editorial`. Returns a JSON object and a newline.
pub fn check(
    system: &System,
    appstream: &AppStreamSource,
    editorial: &EditorialSource,
    lang: &Lang,
) -> Result<String, CheckError> {
    let file = editorial.read();
    if let Some(word) = editorial.qa_refusal_of(&file) {
        return Err(CheckError::QaEditorial(word));
    }
    let config = system.config.load();
    let sources = Sources::detect(&system.probe, &config, None)?;
    let rows = sources.pacman().map(|backend| backend.catalog_rows());
    let installed = match &rows {
        Some(Ok((_, rows))) => source::installed_version(rows),
        _ => None,
    };
    let read = appstream.read(appstream.pick(installed));
    if appstream.is_qa() && !matches!(read.catalog.state, State::Present) {
        return Err(CheckError::QaFolder(read.catalog.state.word()));
    }
    let mut catalog = read.catalog;
    catalog.retain_language(lang);

    let (pacman, snapshot) = match rows {
        None => (
            PacmanReport::Absent,
            Snapshot::build_with(&[], &catalog, &file.editorial, lang, 0, None, None),
        ),
        Some(Ok((generation, rows))) => (
            PacmanReport::Ready,
            Snapshot::build_with(
                &rows,
                &catalog,
                &file.editorial,
                lang,
                generation,
                None,
                None,
            ),
        ),
        Some(Err(why)) => (
            PacmanReport::Failed { error: why.kind() },
            Snapshot::build_with(
                &[],
                &catalog,
                &file.editorial,
                lang,
                0,
                Some(why.kind()),
                None,
            ),
        ),
    };
    let mut misses: BTreeMap<&'static str, usize> = BTreeMap::new();
    for miss in &snapshot.editorial.unmatched {
        *misses.entry(miss.why.word()).or_default() += 1;
    }

    let mut unread: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (_, why) in &catalog.unread {
        *unread.entry(why.kind()).or_default() += 1;
    }
    let report = Report {
        lang: lang.as_str().to_string(),
        appstream: AppStreamReport {
            folder: read.place.word(),
            state: catalog.state.word(),
            error: match &catalog.state {
                State::Unreadable(why) => Some(why.kind()),
                _ => None,
            },
            collections: catalog.collections.len(),
            components: catalog
                .collections
                .iter()
                .map(|(_, collection)| collection.components.len())
                .sum(),
            components_skipped: catalog
                .collections
                .iter()
                .flat_map(|(_, collection)| collection.skipped.iter().map(|(_, n)| n))
                .sum(),
            unread,
        },
        pacman,
        editorial: EditorialReport {
            state: file.state.word(),
            error: file.state.error(),
            entries: file.editorial.entries().len(),
            matched: snapshot.editorial.matched,
            unmatched: misses,
        },
        counts: snapshot.counts.clone(),
        installed_system: SystemGroup::ALL
            .iter()
            .map(|group| {
                let count = snapshot.installed.system.get(group).map_or(0, Vec::len);
                (*group, count)
            })
            .collect(),
        categories: Category::ALL
            .iter()
            .map(|category| (category.id(), snapshot.by_category[category.index()].len()))
            .collect(),
        recent: snapshot.recent.len(),
    };
    let mut text = serde_json::to_string_pretty(&report)?;
    text.push('\n');
    Ok(text)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    lang: String,
    appstream: AppStreamReport,
    pacman: PacmanReport,
    editorial: EditorialReport,
    counts: super::snapshot::Counts,
    /// Installed system components by group.
    installed_system: BTreeMap<SystemGroup, usize>,
    /// Apps and tools by category, by the category's word.
    categories: BTreeMap<&'static str, usize>,
    recent: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppStreamReport {
    /// `system`, `cache` (the user's, newer), or `qa` for
    /// `--qa-appstream-dir`.
    folder: &'static str,
    state: &'static str,
    error: Option<&'static str>,
    collections: usize,
    components: usize,
    components_skipped: usize,
    /// Files not read, by why.
    unread: BTreeMap<&'static str, usize>,
}

/// The editorial file: counts and fixed words, never an id.
#[derive(Serialize)]
struct EditorialReport {
    /// `missing`, `refused` or `present`.
    state: &'static str,
    /// Why it was refused.
    error: Option<&'static str>,
    entries: usize,
    matched: Matched,
    /// The entries that mark nothing, by why.
    unmatched: BTreeMap<&'static str, usize>,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum PacmanReport {
    Absent,
    Ready,
    Failed { error: &'static str },
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::config::fixture::Fixture;
    use crate::test_support::{
        catalog_root, conf_dump_all, pacman_sandbox, PacmanSandbox, Scratch, TestPkg,
    };

    /// Names found nowhere else, so a report that leaks one is caught.
    const OFFERED: &str = "zqxofferedapp";
    const INSTALLED: &str = "zqxinstalledtool";

    struct Bench {
        sandbox: PacmanSandbox,
        settings: Fixture,
    }

    fn bench(label: &str) -> Bench {
        // GIMP joins the fixture catalog's component; the others join
        // nothing.
        let sandbox = pacman_sandbox(
            label,
            &[(
                "extra",
                &[
                    TestPkg::sync("gimp", "3.0-2", "zqx summary of an app"),
                    TestPkg::sync(OFFERED, "1.0-1", "zqx summary of a package"),
                ],
            )],
            &[
                TestPkg::local("gimp", "3.0-1", "zqx installed summary", Some("0")),
                TestPkg::local(INSTALLED, "1.0-1", "zqx installed summary", Some("0")),
            ],
        );
        let settings = Fixture::over(&sandbox.root);
        Bench { sandbox, settings }
    }

    impl Bench {
        fn system(&self) -> System {
            System::sandboxed(
                self.sandbox.root.clone(),
                conf_dump_all(&["extra"]),
                self.sandbox.runtime().path().to_owned(),
                self.settings.source(),
            )
        }

        /// The sandbox's own editorial file, missing unless a test writes it.
        fn editorial(&self) -> EditorialSource {
            EditorialSource::system(&self.sandbox.root)
        }
    }

    fn json(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn the_report_counts_the_catalog_and_names_nothing() {
        let bench = bench("catalog-check");
        let dir = catalog_root().swcatalog_xml_dir();
        let text = check(
            &bench.system(),
            &AppStreamSource::qa(dir),
            &bench.editorial(),
            &"fr".parse().unwrap(),
        )
        .unwrap();
        for leak in [
            OFFERED, INSTALLED, "zqx", "gimp", "GIMP", "extra", "xml.gz", "firefox",
        ] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
        let report = json(&text);
        assert_eq!(report["lang"], "fr");
        assert_eq!(report["pacman"]["state"], "ready");
        assert_eq!(report["appstream"]["folder"], "qa");
        assert_eq!(report["appstream"]["state"], "present");
        assert_eq!(report["appstream"]["collections"], 3);
        let counts = &report["counts"];
        assert_eq!(counts["packages"], 3);
        assert_eq!(counts["items"], 3);
        // GIMP is an app; the two lone packages are system components.
        assert_eq!(counts["apps"], 1);
        assert_eq!(counts["system"], 2);
        assert_eq!(counts["installedApps"], 1);
        assert_eq!(counts["installedSystem"], 1);
        assert_eq!(counts["updates"], 1);
        assert_eq!(counts["componentsDropped"], 5);
        assert_eq!(counts["componentsFolded"], 0);
        // The name + upstream suggestions are counted: none
        // without the Flatpak data this check builds without.
        #[cfg(feature = "net")]
        assert_eq!(counts["suggestions"], 0);
        assert_eq!(report["categories"]["graphics"], 1);
        assert_eq!(report["installedSystem"]["other"], 1);
        assert_eq!(report["editorial"]["state"], "missing");
        assert_eq!(report["editorial"]["entries"], 0);
    }

    /// GIMP's `extra/gimp` pick marks it; an id no item has, and the same
    /// app on a repository it is not in, are counted by their fixed word,
    /// never named.
    #[test]
    fn the_report_counts_the_editorial_marks_and_names_nothing() {
        let bench = bench("catalog-check-editorial");
        crate::test_support::editorial_in_root(
            &bench.sandbox.root,
            br#"{"version": 1, "entries": [
                {"id": "org.gimp.GIMP", "kind": "pick",
                 "sources": [{"pacman": {"repo": "extra", "package": "gimp"}}]},
                {"id": "org.gimp.GIMP", "kind": "starter",
                 "sources": [{"pacman": {"repo": "zqxrepo", "package": "gimp"}}]},
                {"id": "org.zqx.Nowhere", "kind": "pick",
                 "sources": [{"pacman": {"repo": "extra", "package": "zqxnowhere"}}]}]}"#,
        );
        let dir = catalog_root().swcatalog_xml_dir();
        let text = check(
            &bench.system(),
            &AppStreamSource::qa(dir),
            &bench.editorial(),
            &"en".parse().unwrap(),
        )
        .unwrap();
        for leak in ["zqx", "gimp", "GIMP", "extra", "Nowhere"] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
        let editorial = &json(&text)["editorial"];
        assert_eq!(editorial["state"], "present");
        assert_eq!(editorial["error"], serde_json::Value::Null);
        assert_eq!(editorial["entries"], 3);
        assert_eq!(editorial["matched"]["pick"], 1);
        assert_eq!(editorial["matched"]["starter"], 0);
        assert_eq!(editorial["unmatched"]["no-app"], 1);
        assert_eq!(editorial["unmatched"]["no-source"], 1);
    }

    /// A QA editorial folder with no file, or a refused one, stops the
    /// check, even with a valid file in the sandbox's system place.
    #[test]
    fn a_qa_editorial_file_that_is_missing_or_refused_stops_the_check() {
        use crate::catalog::editorial::EditorialSource;
        let bench = bench("catalog-check-editorial-qa");
        let valid = br#"{"version": 1, "entries": []}"#;
        crate::test_support::editorial_in_root(&bench.sandbox.root, valid);
        let appstream = AppStreamSource::system(&bench.sandbox.root);
        let lang = "en".parse().unwrap();
        let empty = Scratch::new("catalog-check-editorial-empty");
        let qa = EditorialSource::qa(empty.path().to_path_buf());
        let err = check(&bench.system(), &appstream, &qa, &lang).unwrap_err();
        assert!(matches!(err, CheckError::QaEditorial("missing")), "{err}");
        let bad = crate::test_support::editorial_qa_dir(
            "catalog-check-editorial-bad",
            br#"{"version": 2, "entries": []}"#,
        );
        let qa = EditorialSource::qa(bad.path().to_path_buf());
        let err = check(&bench.system(), &appstream, &qa, &lang).unwrap_err();
        assert!(matches!(err, CheckError::QaEditorial("version")), "{err}");
        // The sandbox's own file is read when no QA folder is given.
        let report = json(&check(&bench.system(), &appstream, &bench.editorial(), &lang).unwrap());
        assert_eq!(report["editorial"]["state"], "present");
    }

    #[test]
    fn the_system_folder_is_read_when_no_qa_folder_is_given() {
        let bench = bench("catalog-check-system");
        let appstream = AppStreamSource::system(&bench.sandbox.root);
        let report = json(
            &check(
                &bench.system(),
                &appstream,
                &bench.editorial(),
                &"en".parse().unwrap(),
            )
            .unwrap(),
        );
        // The sandbox has no AppStream data: pacman's packages alone.
        assert_eq!(report["appstream"]["folder"], "system");
        assert_eq!(report["appstream"]["state"], "missing");
        assert_eq!(report["counts"]["apps"], 0);
        assert_eq!(report["counts"]["items"], 3);
    }

    #[cfg(feature = "net")]
    #[test]
    fn the_report_says_when_the_cache_s_newer_tree_is_read() {
        use crate::cache_dir::CacheDir;

        let bench = bench("catalog-check-cache");
        let cache = bench.sandbox.root.base().join("cache");
        crate::test_support::appstream_cache_tree(&cache, "20261001-1");
        let appstream =
            AppStreamSource::system(&bench.sandbox.root).with_cache(CacheDir::Sandbox(cache));
        let text = check(
            &bench.system(),
            &appstream,
            &bench.editorial(),
            &"en".parse().unwrap(),
        )
        .unwrap();
        assert!(!text.contains("20261001"), "{text}");
        let report = json(&text);
        assert_eq!(report["appstream"]["folder"], "cache");
        assert_eq!(report["appstream"]["collections"], 1);
        assert_eq!(report["counts"]["apps"], 1);
    }

    #[test]
    fn a_qa_folder_that_is_missing_or_refused_stops_the_check() {
        let bench = bench("catalog-check-refused");
        let scratch = Scratch::new("catalog-check-qa");
        let missing = scratch.path().join("absent");
        let qa = |dir: &std::path::Path| AppStreamSource::qa(dir.to_path_buf());
        let err = check(
            &bench.system(),
            &qa(&missing),
            &bench.editorial(),
            &"en".parse().unwrap(),
        )
        .unwrap_err();
        assert!(matches!(err, CheckError::QaFolder("missing")));
        let link = scratch.path().join("linked");
        symlink(catalog_root().swcatalog_xml_dir(), &link).unwrap();
        let err = check(
            &bench.system(),
            &qa(&link),
            &bench.editorial(),
            &"en".parse().unwrap(),
        )
        .unwrap_err();
        assert!(matches!(err, CheckError::QaFolder("unreadable")));
        // And the sandbox's own folder is never read in its place.
        let own = bench.sandbox.root.swcatalog_xml_dir();
        fs::create_dir_all(&own).unwrap();
        fs::copy(
            catalog_root().swcatalog_xml_dir().join("extra.xml.gz"),
            own.join("extra.xml.gz"),
        )
        .unwrap();
        assert!(check(
            &bench.system(),
            &qa(&missing),
            &bench.editorial(),
            &"en".parse().unwrap()
        )
        .is_err());
    }
}
