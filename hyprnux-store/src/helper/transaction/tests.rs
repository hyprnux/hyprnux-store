use super::*;
use crate::backend::pacman::questions::{PkgVersion, ShownText};
use crate::helper::protocol::RemoveMode;
use crate::helper::protocol::{Action, Assumed, PlanPackage, Request, Route};
use crate::ident::PackageName;

const SHIPPED: &[u8] = include_bytes!("../../../data/helper/protected-packages.json");

fn shipped() -> ProtectedList {
    ProtectedList::parse(SHIPPED).unwrap()
}

/// A list that also protects `tree`, as if the administrator's list
/// changed between `outcome` and `confirm`.
fn protecting_tree() -> ProtectedList {
    let text = String::from_utf8(SHIPPED.to_vec()).unwrap().replacen(
        "\"hyprland\"",
        "\"hyprland\", \"tree\"",
        1,
    );
    ProtectedList::parse(text.as_bytes()).unwrap()
}

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

fn valid(family: Family, targets: &[&str], pacman_enabled: Option<bool>) -> ValidRequest {
    let request = Request {
        verb: family.verb().into(),
        scope: "system".into(),
        targets: targets.iter().map(|t| t.to_string()).collect(),
        assumed: Assumed { pacman_enabled },
        remove_mode: RemoveMode::default(),
    };
    crate::helper::request::check(family, &request, &Exec::Refuse).unwrap()
}

fn sealed(plan: &[(&str, &str, &str)], removals: &[(&str, &str)]) -> HashedOutcome {
    HashedOutcome::seal(Outcome {
        id: "0123456789abcdef0123456789abcdef".parse().unwrap(),
        verb: "install".into(),
        targets: vec!["tree".into()],
        plan: plan
            .iter()
            .map(|(repo, pkg, version)| PlanPackage {
                repo: repo.parse().unwrap(),
                name: name(pkg),
                version: version.to_string(),
                action: Action::Install,
                third_party: None,
            })
            .collect(),
        replacements: Vec::new(),
        removals: removals
            .iter()
            .map(|(pkg, version)| PlanRemoval {
                name: name(pkg),
                version: version.to_string(),
            })
            .collect(),
        download_bytes: 0,
        commit_argv: Vec::new(),
    })
}

fn pacman_lock(enabled: bool) -> Option<Locks> {
    Some(Locks {
        source: "/etc/hyprnux/store-locks.json".into(),
        values: [(
            crate::helper::policy::PACMAN_ENABLED.to_string(),
            serde_json::Value::Bool(enabled),
        )]
        .into(),
    })
}

/// After `confirm`, the protected list read again applies to the hashed
/// plan: a package it now protects, taken from another repository, or
/// removed, refuses; an unusable list refuses.
#[test]
fn the_protected_list_read_again_applies_to_the_hashed_plan() {
    let install = valid(Family::Install, &["tree"], Some(true));
    let hashed = sealed(&[("other", "tree", "2.3.2-1")], &[]);
    assert_eq!(
        recheck(Family::Install, &install, &hashed, Ok(shipped()), Ok(None)),
        Ok(())
    );
    let refused = recheck(
        Family::Install,
        &install,
        &hashed,
        Ok(protecting_tree()),
        Ok(None),
    )
    .unwrap_err();
    assert_eq!(refused.code, RefusalCode::Protected);
    assert_eq!(refused.detail.name, Some(name("tree")));
    assert_eq!(refused.detail.route, Some(Route::OtherRepository));

    let remove = valid(Family::Remove, &["tree"], Some(true));
    let hashed = sealed(&[], &[("tree", "2.3.2-1")]);
    assert_eq!(
        recheck(Family::Remove, &remove, &hashed, Ok(shipped()), Ok(None)),
        Ok(())
    );
    let refused = recheck(
        Family::Remove,
        &remove,
        &hashed,
        Ok(protecting_tree()),
        Ok(None),
    )
    .unwrap_err();
    assert_eq!(refused.code, RefusalCode::Protected);
    assert_eq!(refused.detail.route, Some(Route::Direct));

    let unusable = Err(Unusable::Content("changed".into()));
    let refused = recheck(Family::Remove, &remove, &hashed, unusable, Ok(None)).unwrap_err();
    assert_eq!(refused.code, RefusalCode::UnsafeInstall);
    assert_eq!(refused.detail.reason, Some(Reason::ProtectedList));
}

/// After `confirm`, the locks read again apply: one that now contradicts
/// what the app assumed, or locks the source off, refuses.
#[test]
fn the_locks_read_again_apply_after_confirm() {
    let install = valid(Family::Install, &["tree"], Some(true));
    let hashed = sealed(&[("extra", "tree", "2.3.2-1")], &[]);
    assert_eq!(
        recheck(
            Family::Install,
            &install,
            &hashed,
            Ok(shipped()),
            Ok(pacman_lock(true))
        ),
        Ok(())
    );
    let refused = recheck(
        Family::Install,
        &install,
        &hashed,
        Ok(shipped()),
        Ok(pacman_lock(false)),
    )
    .unwrap_err();
    assert_eq!(refused.code, RefusalCode::Policy);
}

/// A plan or download refusal as the protocol answers it.
#[test]
fn plan_refusals_map_to_their_codes() {
    let list = shipped();
    let code = |refusal| match plan_refusal(refusal, Some(&list)) {
        End::Refused(refusal) => (refusal.code, refusal.detail.reason),
        other => panic!("{other:?}"),
    };
    let text = ShownText::new;
    assert_eq!(
        code(PlanRefusal::UnknownQuestion { line: text("?") }),
        (RefusalCode::Question, None)
    );
    assert_eq!(
        code(PlanRefusal::Unreadable(
            crate::backend::pacman::questions::OutputProblem::TooManyBytes
        )),
        (RefusalCode::Question, Some(Reason::Unreadable))
    );
    assert_eq!(
        code(PlanRefusal::KeyImport {
            key_id: text("ABCD"),
            uid: None
        }),
        (RefusalCode::Key, None)
    );
    assert_eq!(
        code(PlanRefusal::NotFound { target: text("x") }),
        (RefusalCode::Request, Some(Reason::UnknownTarget))
    );
    assert_eq!(
        code(PlanRefusal::UnknownRepo { repo: text("x") }),
        (RefusalCode::Request, Some(Reason::UnknownRepository))
    );
    assert_eq!(
        code(PlanRefusal::Failed {
            errors: Vec::new(),
            exit: crate::backend::pacman::questions::Exit::Code(1)
        }),
        (RefusalCode::Failed, None)
    );
    let needed = PlanRefusal::Needed {
        breaks: vec![crate::backend::pacman::questions::BrokenDep {
            removing: name("libtree"),
            dependency: text("libtree>=1"),
            required_by: name("tree"),
        }],
    };
    let End::Refused(refused) = plan_refusal(needed, Some(&list)) else {
        panic!()
    };
    assert_eq!(refused.code, RefusalCode::Request);
    assert_eq!(refused.detail.reason, Some(Reason::Needed));
    assert_eq!(refused.detail.name, Some(name("libtree")));
    let conflict = |with: &str| PlanRefusal::Conflict {
        a: PkgVersion {
            name: name("new"),
            version: text("1-1"),
        },
        b: PkgVersion {
            name: name(with),
            version: text("1-1"),
        },
        reason: None,
    };
    assert_eq!(code(conflict("tree")), (RefusalCode::Question, None));
    let End::Refused(refused) = plan_refusal(conflict("sudo"), Some(&list)) else {
        panic!()
    };
    assert_eq!(refused.code, RefusalCode::Protected);
    assert_eq!(refused.detail.route, Some(Route::Conflict));
    // No usable list: a question, never a pass.
    let End::Refused(refused) = plan_refusal(conflict("sudo"), None) else {
        panic!()
    };
    assert_eq!(refused.code, RefusalCode::Question);
}

fn transcript(stdout: &str) -> Transcript {
    Transcript {
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
        exit: crate::backend::pacman::questions::Exit::Code(0),
    }
}

const DOWNLOAD: &str = "\
:: Synchronizing package databases...
:: Starting full system upgrade...
resolving dependencies...
looking for conflicting packages...

Packages (2) man-db-2.13-1  tree-2.3.2-1

Total Download Size:   1.00 MiB

:: Proceed with download? [Y/n]
:: Retrieving packages...
Packages (1) not-a-list-1-1
";

/// The hashed plan is the one the download listed, read up to its
/// download question; an empty plan matches a download with no list.
#[test]
fn the_hashed_plan_must_be_the_downloads_list() {
    let plan = [("extra", "tree", "2.3.2-1"), ("core", "man-db", "2.13-1")];
    assert!(download_listed(&sealed(&plan, &[]), &transcript(DOWNLOAD)));
    let other = [("extra", "tree", "2.3.3-1"), ("core", "man-db", "2.13-1")];
    assert!(!download_listed(
        &sealed(&other, &[]),
        &transcript(DOWNLOAD)
    ));
    assert!(!download_listed(
        &sealed(&plan[..1], &[]),
        &transcript(DOWNLOAD)
    ));
    // A removal the download did not list.
    assert!(!download_listed(
        &sealed(&plan, &[("man", "1.6-1")]),
        &transcript(DOWNLOAD)
    ));

    let nothing = " there is nothing to do\n";
    assert!(download_listed(&sealed(&[], &[]), &transcript(nothing)));
    assert!(!download_listed(&sealed(&[], &[]), &transcript(DOWNLOAD)));
    assert!(!download_listed(&sealed(&plan, &[]), &transcript(nothing)));
}

#[test]
fn the_download_question_cuts_stdout_at_its_line() {
    let cut = before_download_question(DOWNLOAD.as_bytes());
    assert!(cut.ends_with(b"Total Download Size:   1.00 MiB\n\n"));
    assert_eq!(before_download_question(b"a\nb\n"), b"a\nb\n");
}
