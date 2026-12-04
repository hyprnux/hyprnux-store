//! The recorded guarded runs, read back for the tests.
//!
//! `tests/fixtures/pacman/questions/guarded/` holds twenty real runs of the
//! commit as the root helper starts it (`PROVENANCE.md` there says how they
//! were recorded). One run is `<case>.events.jsonl`, the source of truth:
//! every chunk pacman wrote on stdout and on stderr, every write on its
//! stdin and the close of stdin, in the order the recorder saw them, then
//! the exit. Beside it: `<case>.cmd.json` (the argv and environment that were
//! run), `<case>.plan.json` (the plan the guard of that run is given) and,
//! for a case with a target, `<case>.print.*` (the print-mode run that made
//! the plan).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use base64::Engine;

use super::{GuardPlan, PkgVersion, PlannedPackage, Replacement, ShownText};
use crate::ident::PackageName;

/// Every recorded case, in the order of `PROVENANCE.md`.
pub(super) const CASES: [&str; 20] = [
    "clean",
    "clean-loud",
    "replace",
    "replace-loud",
    "conflict-via",
    "conflict-direct",
    "providers",
    "ignore",
    "unresolvable",
    "proceed-declined",
    "proceed-control",
    "key-su",
    "corrupted",
    "keyring-u",
    "keyring-u-loud",
    "keyring-u-key",
    "eof-replace",
    "eof-proceed",
    "eof-select",
    "eof-multiselect",
];

/// The cases of the keyring `-U`: they have no print-mode run.
pub(super) const KEYRING_CASES: [&str; 3] = ["keyring-u", "keyring-u-loud", "keyring-u-key"];

/// What a recorded run asked for, as `cmd.json` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    /// `-Su --needed -- <targets>` (`SyncInstall::commit_step`).
    Commit,
    /// `-Su --needed`, no target.
    Sysupgrade,
    /// `-U -- <file>` (`KeyringUpdate::install_step`).
    Keyring,
}

/// One entry of `events.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Event {
    /// A chunk read from pacman's stdout.
    Out(Vec<u8>),
    /// A chunk read from pacman's stderr.
    Err(Vec<u8>),
    /// A write on pacman's stdin.
    In(Vec<u8>),
    /// stdin closed.
    InClose,
    Exit(i32),
}

/// One recorded run.
#[derive(Debug, Clone)]
pub(super) struct Recorded {
    pub case: &'static str,
    pub events: Vec<Event>,
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub form: Form,
    pub targets: Vec<String>,
    /// The case closed stdin before pacman started (no guard).
    pub stdin_closed_at_spawn: bool,
    pub plan: GuardPlan,
    /// The plan's installs as `repo/name version` (a keyring file has no
    /// repository: `name version`), for the checks that compare them.
    pub plan_installs: Vec<String>,
    /// How many replacements the plan confirms.
    pub plan_replacements: usize,
}

pub(super) fn guarded_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pacman/questions/guarded")
}

fn read(case: &str, ext: &str) -> Vec<u8> {
    let path = guarded_dir().join(format!("{case}.{ext}"));
    fs::read(&path).unwrap_or_else(|why| panic!("{}: {why}", path.display()))
}

fn json(case: &str, ext: &str) -> serde_json::Value {
    serde_json::from_slice(&read(case, ext)).unwrap_or_else(|why| panic!("{case}.{ext}: {why}"))
}

fn strings(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap().to_string())
        .collect()
}

fn chunk(case: &str, record: &serde_json::Value) -> Vec<u8> {
    match (record.get("text"), record.get("b64")) {
        (Some(text), None) => text.as_str().unwrap().as_bytes().to_vec(),
        (None, Some(b64)) => base64::engine::general_purpose::STANDARD
            .decode(b64.as_str().unwrap())
            .unwrap(),
        _ => panic!("{case}: a chunk with no text or two"),
    }
}

fn plan_of(value: &serde_json::Value) -> GuardPlan {
    let installs = value["installs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| PlannedPackage {
            repo: item["repo"].as_str().map(|repo| repo.parse().unwrap()),
            name: item["name"].as_str().unwrap().parse().unwrap(),
            version: item["version"].as_str().unwrap().to_string(),
        })
        .collect();
    let removals = value["removals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| PkgVersion {
            name: item["name"]
                .as_str()
                .unwrap()
                .parse::<PackageName>()
                .unwrap(),
            version: ShownText::new(item["version"].as_str().unwrap()),
        })
        .collect();
    let replacements = value["replacements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| Replacement {
            old: item["old"].as_str().unwrap().parse().unwrap(),
            new: item["new"].as_str().unwrap().parse().unwrap(),
        })
        .collect();
    GuardPlan::for_tests(installs, removals, replacements)
}

impl Recorded {
    /// The recorded run of `case`, which must be one of [`CASES`].
    pub fn load(case: &str) -> Self {
        let case = *CASES
            .iter()
            .find(|known| **known == case)
            .unwrap_or_else(|| panic!("{case} is not a recorded case"));
        let events = String::from_utf8(read(case, "events.jsonl"))
            .unwrap()
            .lines()
            .map(|line| {
                let record: serde_json::Value = serde_json::from_str(line).unwrap();
                match record.get("fd").and_then(|fd| fd.as_str()) {
                    Some("out") => Event::Out(chunk(case, &record)),
                    Some("err") => Event::Err(chunk(case, &record)),
                    Some("in") => Event::In(chunk(case, &record)),
                    Some("in-close") => Event::InClose,
                    Some(other) => panic!("{case}: stream {other}"),
                    None => match record.get("exit").and_then(|code| code.as_i64()) {
                        Some(code) => Event::Exit(i32::try_from(code).unwrap()),
                        None => panic!("{case}: {line}"),
                    },
                }
            })
            .collect();
        let cmd = json(case, "cmd.json");
        let form = match cmd["form"].as_str().unwrap() {
            "C" => Form::Commit,
            "S" => Form::Sysupgrade,
            "U" => Form::Keyring,
            other => panic!("{case}: form {other}"),
        };
        let plan_json = json(case, "plan.json");
        let plan_installs = plan_json["installs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                let repo = item["repo"].as_str().map(|repo| format!("{repo}/"));
                format!(
                    "{}{} {}",
                    repo.unwrap_or_default(),
                    item["name"].as_str().unwrap(),
                    item["version"].as_str().unwrap()
                )
            })
            .collect();
        Self {
            case,
            events,
            argv: strings(&cmd["argv"]),
            env: cmd["env"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, value)| (key.clone(), value.as_str().unwrap().to_string()))
                .collect(),
            form,
            targets: strings(&cmd["targets"]),
            stdin_closed_at_spawn: cmd["stdin_closed_at_spawn"].as_bool().unwrap(),
            plan: plan_of(&plan_json),
            plan_installs,
            plan_replacements: plan_json["replacements"].as_array().unwrap().len(),
        }
    }

    /// Everything pacman wrote on stdout, in order.
    pub fn stdout(&self) -> Vec<u8> {
        self.stream(|event| match event {
            Event::Out(bytes) => Some(bytes),
            _ => None,
        })
    }

    /// Everything pacman wrote on stderr, in order.
    pub fn stderr(&self) -> Vec<u8> {
        self.stream(|event| match event {
            Event::Err(bytes) => Some(bytes),
            _ => None,
        })
    }

    fn stream<'a>(&'a self, pick: impl Fn(&'a Event) -> Option<&'a Vec<u8>>) -> Vec<u8> {
        self.events
            .iter()
            .filter_map(pick)
            .flat_map(|bytes| bytes.iter().copied())
            .collect()
    }

    /// pacman's exit code: the last event of every recording.
    pub fn exit(&self) -> i32 {
        match self.events.last() {
            Some(Event::Exit(code)) => *code,
            other => panic!(
                "{}: the run does not end with an exit: {other:?}",
                self.case
            ),
        }
    }

    /// The print-mode run that made the plan: stdout, stderr, status.
    pub fn print(&self) -> (Vec<u8>, Vec<u8>, i32) {
        let status = String::from_utf8(read(self.case, "print.status")).unwrap();
        (
            read(self.case, "print.stdout.txt"),
            read(self.case, "print.stderr.txt"),
            status.trim().parse().unwrap(),
        )
    }
}
