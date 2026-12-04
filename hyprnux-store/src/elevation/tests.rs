use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use super::*;
use crate::helper::root::ROOT_UID;
use crate::test_support::{fixtures_dir, Scratch};

/// The shipped policy file.
const POLICY: &str = include_str!("../../data/polkit/org.hyprnux.store.policy");

/// Each action: its id, its entry point, what an active session is asked
/// (`allow_active`) and its English and French prompts. Two keep the
/// administrator's password, for the session: `update`, which takes nothing
/// from the caller, no package and no repository, and `install-aur`, which
/// installs one package the person built and confirmed, after root's own
/// checks of its copy. Every other action asks each time. The AUR build's
/// action is not shipped, nor is `maintain`'s until its `unlock` verb is
/// written (`docs/privileged-helper.md` section 4).
const ACTIONS: [(&str, Family, &str, &str, &str); 4] = [
    (
        "org.hyprnux.store.update",
        Family::Update,
        "auth_admin_keep",
        "Hyprnux Store needs your password to update the computer",
        "La Boutique Hyprnux a besoin de votre mot de passe pour mettre à jour l’ordinateur",
    ),
    (
        "org.hyprnux.store.install",
        Family::Install,
        "auth_admin",
        "Hyprnux Store needs your password to install apps",
        "La Boutique Hyprnux a besoin de votre mot de passe pour installer des apps",
    ),
    (
        "org.hyprnux.store.remove",
        Family::Remove,
        "auth_admin",
        "Hyprnux Store needs your password to remove apps",
        "La Boutique Hyprnux a besoin de votre mot de passe pour désinstaller des apps",
    ),
    (
        "org.hyprnux.store.install-aur",
        Family::InstallAur,
        "auth_admin_keep",
        "Hyprnux Store needs your password to install software built on this computer and not checked by Hyprnux",
        "La Boutique Hyprnux a besoin de votre mot de passe pour installer un logiciel construit sur cet ordinateur et non vérifié par Hyprnux",
    ),
];

/// One element of the policy: its name, its attributes in order, its text
/// and its children.
#[derive(Debug, Default)]
struct Element {
    name: String,
    attributes: Vec<(String, String)>,
    text: String,
    children: Vec<Element>,
}

impl Element {
    fn open(start: &BytesStart<'_>) -> Result<Self, String> {
        let name = String::from_utf8(start.name().as_ref().to_vec()).map_err(|e| e.to_string())?;
        let mut attributes = Vec::new();
        for attribute in start.attributes() {
            let attribute = attribute.map_err(|e| e.to_string())?;
            let key =
                String::from_utf8(attribute.key.as_ref().to_vec()).map_err(|e| e.to_string())?;
            let value = attribute.unescape_value().map_err(|e| e.to_string())?;
            attributes.push((key, value.into_owned()));
        }
        Ok(Self {
            name,
            attributes,
            ..Self::default()
        })
    }

    fn names(&self) -> Vec<&str> {
        self.children.iter().map(|c| c.name.as_str()).collect()
    }

    /// A leaf: no child, these attributes, this text.
    fn is_leaf(&self, attributes: &[(&str, &str)], text: &str) -> bool {
        self.children.is_empty()
            && self.text == text
            && self
                .attributes
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .eq(attributes.iter().copied())
    }
}

/// The policy as a tree, read strictly: the declaration, the doctype and
/// comments are skipped; an entity reference, CDATA, a processing
/// instruction or text outside the root element is refused.
fn parse(text: &str) -> Result<Element, String> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut open: Vec<Element> = Vec::new();
    let mut root = None;
    let close = |element: Element, open: &mut Vec<Element>, root: &mut Option<Element>| {
        match open.last_mut() {
            Some(parent) => parent.children.push(element),
            None if root.is_none() => *root = Some(element),
            None => return Err("a second root element".to_string()),
        }
        Ok(())
    };
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Decl(_) | Event::DocType(_) | Event::Comment(_) => {}
            Event::Start(start) => open.push(Element::open(&start)?),
            Event::Empty(start) => close(Element::open(&start)?, &mut open, &mut root)?,
            Event::End(_) => {
                let element = open.pop().ok_or("a closing tag with nothing open")?;
                close(element, &mut open, &mut root)?;
            }
            Event::Text(text) => {
                let element = open.last_mut().ok_or("text outside the root")?;
                element.text += &text.decode().map_err(|e| e.to_string())?;
            }
            Event::Eof => break,
            other => return Err(format!("not allowed in the policy: {other:?}")),
        }
    }
    root.ok_or_else(|| "no root element".to_string())
}

fn expect(holds: bool, what: &str) -> Result<(), String> {
    holds.then_some(()).ok_or_else(|| what.to_string())
}

/// The whole policy, frozen: the five actions in order and nothing else;
/// each bound to its entry point by `exec.path` alone; no remote or
/// inactive session; an administrator's password at every prompt, kept for
/// the session by `update` and `install-aur` alone (`auth_admin_keep`) and
/// by no other action (`auth_admin`); fixed English and French messages.
/// No `yes` and no self-authentication anywhere in the file, comments
/// included, and two `_keep` in all of it: those two grants.
fn check_policy(text: &str) -> Result<(), String> {
    for word in [">yes<", "auth_self"] {
        expect(!text.contains(word), word)?;
    }
    expect(
        text.matches("_keep").count() == KEPT.len(),
        "two _keep, update's and install-aur's",
    )?;
    let root = parse(text)?;
    expect(
        root.name == "policyconfig" && root.attributes.is_empty() && root.text.is_empty(),
        "the root element",
    )?;
    expect(
        root.names()
            == [
                "vendor",
                "vendor_url",
                "action",
                "action",
                "action",
                "action",
            ],
        "the root's children",
    )?;
    expect(root.children[0].is_leaf(&[], "Hyprnux"), "the vendor")?;
    expect(
        root.children[1].is_leaf(&[], "https://hyprnux.org"),
        "the vendor's URL",
    )?;
    for (action, expected) in root.children[2..].iter().zip(ACTIONS) {
        check_action(action, expected)?;
    }
    Ok(())
}

fn check_action(
    action: &Element,
    (id, family, grant, en, fr): (&str, Family, &str, &str, &str),
) -> Result<(), String> {
    expect(
        action.attributes == [("id".to_string(), id.to_string())] && action.text.is_empty(),
        id,
    )?;
    expect(
        action.names()
            == [
                "description",
                "description",
                "message",
                "message",
                "icon_name",
                "defaults",
                "annotate",
            ],
        &format!("{id}: its elements"),
    )?;
    let [description, description_fr, message, message_fr, icon, defaults, annotate] =
        &action.children[..]
    else {
        unreachable!("seven elements, checked above");
    };
    let fr_lang = [("xml:lang", "fr")];
    expect(
        !description.text.is_empty() && description.is_leaf(&[], &description.text),
        &format!("{id}: the description"),
    )?;
    expect(
        !description_fr.text.is_empty() && description_fr.is_leaf(&fr_lang, &description_fr.text),
        &format!("{id}: the French description"),
    )?;
    expect(message.is_leaf(&[], en), &format!("{id}: the message"))?;
    expect(
        message_fr.is_leaf(&fr_lang, fr),
        &format!("{id}: the French message"),
    )?;
    // polkit fills `$(program)` and `$(command_line)` in from pkexec's
    // request: no message may name them.
    for text in [description, description_fr, message, message_fr] {
        expect(!text.text.contains('$'), &format!("{id}: a substitution"))?;
    }
    expect(
        icon.is_leaf(&[], "system-software-install"),
        &format!("{id}: the icon"),
    )?;
    expect(
        defaults.attributes.is_empty()
            && defaults.text.is_empty()
            && defaults.names() == ["allow_any", "allow_inactive", "allow_active"]
            && defaults.children[0].is_leaf(&[], "no")
            && defaults.children[1].is_leaf(&[], "no")
            && defaults.children[2].is_leaf(&[], grant),
        &format!("{id}: the defaults"),
    )?;
    expect(
        annotate.is_leaf(
            &[("key", "org.freedesktop.policykit.exec.path")],
            entry_point(family).to_str().unwrap(),
        ),
        &format!("{id}: the program"),
    )
}

#[test]
fn the_policy_binds_each_action_to_its_entry_point_with_a_password() {
    assert_eq!(check_policy(POLICY), Ok(()));
}

/// The actions whose password polkit keeps for the session.
const KEPT: [&str; 2] = ["org.hyprnux.store.update", "org.hyprnux.store.install-aur"];

/// The shipped file, read on its own (not through the frozen tree): the
/// password is kept for the session by `update` and `install-aur` alone,
/// and every other action asks each time, with no `_keep` anywhere in its
/// block.
#[test]
fn only_update_and_install_aur_keep_the_password_for_the_session() {
    for (id, _, grant, _, _) in ACTIONS {
        let block = action_block(POLICY, id);
        let active = format!("<allow_active>{grant}</allow_active>");
        assert!(block.contains(&active), "{id}: allow_active is {grant}");
        if KEPT.contains(&id) {
            assert_eq!(grant, "auth_admin_keep", "{id}");
            assert_eq!(block.matches("_keep").count(), 1, "{id}");
        } else {
            assert_eq!(grant, "auth_admin", "{id}");
            assert!(!block.contains("_keep"), "{id}: a kept grant");
        }
    }
    assert_eq!(POLICY.matches("<allow_active>").count(), ACTIONS.len());
    assert_eq!(POLICY.matches("_keep").count(), KEPT.len());
    // The AUR build's action is not shipped, nor maintain's
    // (`docs/privileged-helper.md` section 4).
    assert!(!POLICY.contains("org.hyprnux.store.build"));
    assert!(!POLICY.contains("helper-build"));
    assert!(!POLICY.contains("org.hyprnux.store.maintain"));
    assert!(!POLICY.contains("helper-maintain"));
}

/// The text of one action in the policy file, from its opening tag to its
/// closing one.
fn action_block<'a>(policy: &'a str, id: &str) -> &'a str {
    let start = policy
        .find(&format!(r#"<action id="{id}">"#))
        .unwrap_or_else(|| panic!("{id}: no such action"));
    let end = policy[start..].find("</action>").expect("a closing tag") + start;
    &policy[start..end]
}

/// Each action's `allow_active` is held to its own value: every other
/// value, on every action, is caught, so a `_keep` cannot move to another
/// action, update cannot go back to a plain password, and the person's own
/// password (kept or not) is never accepted.
#[test]
fn every_other_grant_on_every_action_is_caught() {
    for (id, _, grant, _, _) in ACTIONS {
        let block = action_block(POLICY, id);
        let active = format!("<allow_active>{grant}</allow_active>");
        for other in [
            "auth_admin",
            "auth_admin_keep",
            "auth_self",
            "auth_self_keep",
            "admin_auth_keep",
            "yes",
            "no",
            "",
        ] {
            let changed_block =
                block.replacen(&active, &format!("<allow_active>{other}</allow_active>"), 1);
            let changed = POLICY.replacen(block, &changed_block, 1);
            let result = check_policy(&changed);
            if other == grant {
                assert_eq!(result, Ok(()), "{id}: {other} is its own grant");
            } else {
                assert!(result.is_err(), "{id}: {other} instead of {grant}");
            }
        }
    }
}

/// Each change to a frozen part of the policy fails its check: the check
/// reads what it claims to.
#[test]
fn every_change_to_the_policy_is_caught() {
    let remove_path = r#"<annotate key="org.freedesktop.policykit.exec.path">/usr/lib/hyprnux-store/hyprnux-store-helper-remove</annotate>"#;
    let gui = format!(
        r#"{remove_path}<annotate key="org.freedesktop.policykit.exec.allow_gui">true</annotate>"#
    );
    let argv1 = format!(
        r#"{remove_path}<annotate key="org.freedesktop.policykit.exec.argv1">install</annotate>"#
    );
    let fifth = r#"<action id="org.hyprnux.store.commit"><description>x</description></action></policyconfig>"#;
    let install_aur_path = "<annotate key=\"org.freedesktop.policykit.exec.path\">/usr/lib/hyprnux-store/hyprnux-store-helper-install-aur";
    let install_aur_kept = format!(
        "<allow_active>auth_admin_keep</allow_active>\n    </defaults>\n    {install_aur_path}"
    );
    let install_aur_each =
        format!("<allow_active>auth_admin</allow_active>\n    </defaults>\n    {install_aur_path}");
    let build_back = format!(
        "{}</policyconfig>",
        action_block(POLICY, "org.hyprnux.store.install-aur")
            .replace("store.install-aur", "store.build")
            .replace("helper-install-aur", "helper-build")
            + "</action>\n"
    );
    let maintain_back = format!(
        "{}</policyconfig>",
        action_block(POLICY, "org.hyprnux.store.remove")
            .replace("store.remove", "store.maintain")
            .replace("helper-remove", "helper-maintain")
            + "</action>\n"
    );
    let active = "<allow_active>auth_admin</allow_active>";
    for (what, from, to) in [
        // The first `auth_admin` is install's: update's is a keep.
        (
            "install keeps its grant",
            active,
            "<allow_active>auth_admin_keep</allow_active>",
        ),
        (
            "update asks each time",
            "<allow_active>auth_admin_keep</allow_active>",
            active,
        ),
        ("no password", active, "<allow_active>yes</allow_active>"),
        (
            "the person's own password",
            active,
            "<allow_active>auth_self</allow_active>",
        ),
        (
            "no prompt at all",
            active,
            "<allow_active>no</allow_active>",
        ),
        (
            "a remote session",
            "<allow_any>no</allow_any>",
            "<allow_any>auth_admin</allow_any>",
        ),
        (
            "an inactive session",
            "<allow_inactive>no</allow_inactive>",
            "<allow_inactive>auth_admin</allow_inactive>",
        ),
        (
            "a default missing",
            "<allow_inactive>no</allow_inactive>",
            "",
        ),
        (
            "another program",
            "helper-install</annotate>",
            "helper-installer</annotate>",
        ),
        (
            "a program swapped",
            "helper-update</annotate>",
            "helper-remove</annotate>",
        ),
        ("the GUI flag", remove_path, &gui),
        ("an argument bound", remove_path, &argv1),
        ("no program", remove_path, ""),
        (
            "the French message gone",
            r#"<message xml:lang="fr">La Boutique Hyprnux a besoin de votre mot de passe pour installer des apps</message>"#,
            "",
        ),
        (
            "an empty message",
            "to update the computer</message>",
            "</message>",
        ),
        (
            "a message changed",
            "to remove apps</message>",
            "to remove software</message>",
        ),
        (
            "the command line shown",
            "to install apps</message>",
            "to run $(command_line)</message>",
        ),
        (
            "an action renamed",
            r#""org.hyprnux.store.remove""#,
            r#""org.hyprnux.store.uninstall""#,
        ),
        ("a fifth action", "</policyconfig>", fifth),
        (
            "install-aur asks each time",
            &install_aur_kept,
            &install_aur_each,
        ),
        (
            "the AUR build's action back",
            "</policyconfig>",
            &build_back,
        ),
        (
            "maintain's action back before its unlock exists",
            "</policyconfig>",
            &maintain_back,
        ),
        (
            "install-aur bound to the build's program",
            "helper-install-aur</annotate>",
            "helper-build</annotate>",
        ),
        (
            "an AUR action gone",
            r#"<action id="org.hyprnux.store.install-aur">"#,
            r#"<action id="org.hyprnux.store.install_aur">"#,
        ),
        (
            "the install-aur message softened",
            "built on this computer and not checked by Hyprnux</message>",
            "built on this computer</message>",
        ),
        (
            "an entity",
            "Hyprnux Store needs",
            "Hyprnux Store &amp; needs",
        ),
    ] {
        assert!(POLICY.contains(from), "{what}");
        let changed = POLICY.replacen(from, to, 1);
        assert!(check_policy(&changed).is_err(), "{what}");
    }
}

/// A test build never elevates: `from_env` reads nothing and refuses, and
/// a refusing elevation starts no entry point.
#[test]
fn a_test_build_refuses_and_starts_nothing() {
    assert_eq!(Elevation::from_env(), Elevation::Refuse);
    for family in Family::ALL {
        assert_eq!(
            Elevation::Refuse.launch(family),
            Err(ElevationError::Refused)
        );
    }
}

/// The table of the module's doc, whole: a test build refuses whatever it
/// is given; a debug build outside a test takes the real pkexec as the
/// package does, whatever its features, and the stand-in when given an
/// override; a release build takes pkexec with the `pkexec` feature alone
/// and refuses any override. An override never reaches the real pkexec.
/// Fails while a debug build without an override refuses.
#[test]
fn the_build_and_its_override_decide_the_elevation() {
    for debug in [true, false] {
        for pkexec in [true, false] {
            for given in [Given::Nothing, Given::Override] {
                let way = decide(true, debug, pkexec, given);
                assert_eq!(way, Way::Refuse, "test {debug} {pkexec} {given:?}");
                if given == Given::Override {
                    assert_ne!(decide(false, debug, pkexec, given), Way::Pkexec);
                }
            }
            assert_eq!(decide(false, true, pkexec, Given::Nothing), Way::Pkexec);
            assert_eq!(decide(false, true, pkexec, Given::Override), Way::StandIn);
            assert_eq!(decide(false, false, pkexec, Given::Override), Way::Refuse);
        }
    }
    assert_eq!(decide(false, false, true, Given::Nothing), Way::Pkexec);
    assert_eq!(decide(false, false, false, Given::Nothing), Way::Refuse);
}

/// `cargo test --release`: a release build refuses, with or without a
/// test override, until the helper is turned on, which the `pkexec`
/// feature alone does; an override refuses even then. Its bytes say which
/// it is.
#[cfg(not(debug_assertions))]
#[test]
fn a_release_build_refuses_until_the_helper_is_turned_on() {
    assert_eq!(RELEASE_PKEXEC, cfg!(feature = "pkexec"));
    let turned_on = if cfg!(feature = "pkexec") {
        Elevation::Pkexec
    } else {
        Elevation::Refuse
    };
    assert_eq!(Elevation::release(false), turned_on);
    assert_eq!(Elevation::release(true), Elevation::Refuse);
    assert_eq!(
        RELEASE_PKEXEC_WORDS.ends_with(" is on"),
        cfg!(feature = "pkexec")
    );
}

/// The window gate runs the real pkexec: a build with it has `pkexec` too.
#[cfg(feature = "window-gate")]
const _: () = assert!(cfg!(feature = "pkexec"));

/// The features, as `Cargo.toml` declares them: `pkexec` turns nothing
/// else on, `window-gate` turns on `pkexec` and nothing else, and neither
/// is a default feature, directly or through another. Fails while the
/// release switch is the window gate's.
#[test]
fn pkexec_is_its_own_feature_and_the_window_gate_implies_it() {
    let manifest = include_str!("../../Cargo.toml");
    let features = cargo_features(manifest);
    let of = |name: &str| -> Vec<String> {
        features
            .iter()
            .find(|(feature, _)| feature == name)
            .unwrap_or_else(|| panic!("no feature {name}"))
            .1
            .clone()
    };
    assert_eq!(of("pkexec"), Vec::<String>::new());
    assert_eq!(of("window-gate"), ["pkexec"]);
    // Every feature of this crate `default` turns on, transitively (an
    // optional dependency, `dep:name`, is not one).
    let mut on = vec!["default".to_string()];
    let mut next = 0;
    while next < on.len() {
        for implied in of(&on[next]) {
            if !implied.starts_with("dep:") && !on.contains(&implied) {
                on.push(implied);
            }
        }
        next += 1;
    }
    assert!(on.contains(&"net".to_string()), "{on:?}");
    for never in ["pkexec", "window-gate"] {
        assert!(
            !on.contains(&never.to_string()),
            "{never} is on by default: {on:?}"
        );
    }
}

/// `[features]` of `manifest`: each feature with what it turns on, from its
/// one-line `name = [..]`. Only what `Cargo.toml` writes is read.
fn cargo_features(manifest: &str) -> Vec<(String, Vec<String>)> {
    let section = manifest
        .split("\n[features]\n")
        .nth(1)
        .expect("a [features] section");
    let section = section.split("\n[").next().unwrap();
    section
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (name, list) = line.split_once('=').expect(line);
            let list = list
                .trim()
                .strip_prefix('[')
                .and_then(|list| list.strip_suffix(']'))
                .expect(line);
            let implied = list
                .split(',')
                .map(|item| item.trim().trim_matches('"').to_string())
                .filter(|item| !item.is_empty())
                .collect();
            (name.trim().to_string(), implied)
        })
        .collect()
}

/// Release builds: every `HYPRNUX_STORE_` variable is an override, and
/// nothing else is.
#[cfg(not(debug_assertions))]
#[test]
fn a_release_build_sees_any_store_variable_as_an_override() {
    for name in [
        "HYPRNUX_STORE_ELEVATE_CMD",
        "HYPRNUX_STORE_ROOT",
        "HYPRNUX_STORE_",
        "HYPRNUX_STORE_ANYTHING",
    ] {
        assert!(is_override(std::ffi::OsStr::new(name)), "{name}");
    }
    for name in [
        "HYPRNUX_STORE",
        "hyprnux_store_root",
        "PKEXEC_UID",
        "XDG_RUNTIME_DIR",
    ] {
        assert!(!is_override(std::ffi::OsStr::new(name)), "{name}");
    }
}

fn fake_pkexec() -> PathBuf {
    fixtures_dir().join("fake-pkexec")
}

/// An executable script at `dir/name`, with `mode`.
fn program(dir: &Path, name: &str, mode: u32) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

/// Debug builds: with neither variable, the real pkexec, as the package
/// (nothing said); the stand-in only with both variables, both absolute,
/// and a stand-in that passes; any other override refuses with a word,
/// never falling back to the real pkexec.
#[cfg(debug_assertions)]
#[test]
fn a_debug_build_takes_the_stand_in_only_with_both_variables() {
    let scratch = Scratch::new("elevation-vars");
    let command = Some(fake_pkexec().into_os_string());
    let sandbox = Some(scratch.path().as_os_str().to_owned());

    assert_eq!(Elevation::from_vars(None, None), (Elevation::Pkexec, None));
    let (elevation, note) = Elevation::from_vars(command.clone(), sandbox.clone());
    assert_eq!(
        elevation,
        Elevation::Helper {
            program: fake_pkexec(),
            sandbox: scratch.path().to_owned()
        }
    );
    assert!(note.is_some());

    for (command, sandbox) in [
        (command.clone(), None),
        (None, sandbox.clone()),
        (Some("fake-pkexec".into()), sandbox.clone()),
        (command.clone(), Some("sandbox".into())),
        (Some(PKEXEC.into()), sandbox.clone()),
        (Some("/usr/bin/sudo".into()), sandbox.clone()),
    ] {
        let (elevation, note) = Elevation::from_vars(command.clone(), sandbox.clone());
        assert_eq!(elevation, Elevation::Refuse, "{command:?} {sandbox:?}");
        assert!(note.is_some(), "{command:?} {sandbox:?}");
    }
}

/// A stand-in that is, or resolves to, a real elevation tool, or that is
/// setuid or setgid, relative, missing or not a file, is refused.
#[test]
fn a_stand_in_that_could_elevate_or_cannot_be_checked_is_refused() {
    let scratch = Scratch::new("elevation-stand-in");
    let dir = scratch.path();
    for tool in ELEVATION_TOOLS {
        let path = program(dir, tool, 0o755);
        assert_eq!(
            check_stand_in(&path),
            Err(StandInRefused::ElevationTool),
            "{tool}"
        );
        let link = dir.join(format!("fake-{tool}"));
        symlink(&path, &link).unwrap();
        assert_eq!(
            check_stand_in(&link),
            Err(StandInRefused::ElevationTool),
            "a link to {tool}"
        );
    }
    let real = dir.join("fake-real-pkexec");
    symlink(PKEXEC, &real).unwrap();
    assert!(check_stand_in(&real).is_err());
    // `run0` is a link to `systemd-run`, which elevates by any name.
    if let Ok(run0) = Path::new("/usr/bin/run0").canonicalize() {
        let link = dir.join("fake-run");
        symlink(&run0, &link).unwrap();
        assert_eq!(check_stand_in(&link), Err(StandInRefused::ElevationTool));
    }
    for mode in [0o4755, 0o2755] {
        let path = program(dir, &format!("fake-setid-{mode:o}"), mode);
        assert_eq!(
            check_stand_in(&path),
            Err(StandInRefused::SetId),
            "{mode:o}"
        );
    }
    for relative in ["fake-pkexec", "./fake-pkexec", "tests/fixtures/fake-pkexec"] {
        assert_eq!(
            check_stand_in(Path::new(relative)),
            Err(StandInRefused::Relative),
            "{relative}"
        );
    }
    assert_eq!(
        check_stand_in(&dir.join("missing")),
        Err(StandInRefused::Unresolved)
    );
    assert_eq!(check_stand_in(dir), Err(StandInRefused::NotARegularFile));

    assert_eq!(check_stand_in(&fake_pkexec()), Ok(()));
    assert_eq!(check_stand_in(&program(dir, "fake", 0o755)), Ok(()));
}

/// The stand-in gets `pkexec`'s argv tail and the sandbox, and is checked
/// again when it starts: one that became setuid since is refused.
#[test]
fn the_stand_in_gets_the_entry_point_and_the_sandbox_and_is_checked_again() {
    let scratch = Scratch::new("elevation-stand-in-launch");
    let sandbox = scratch.path().join("root");
    let stand_in = program(scratch.path(), "fake", 0o755);
    let elevation = Elevation::stand_in(stand_in.clone(), sandbox.clone()).unwrap();
    let launch = elevation.launch(Family::Install).unwrap();
    assert_eq!(
        launch.argv(),
        [
            stand_in.clone().into_os_string(),
            "/usr/lib/hyprnux-store/hyprnux-store-helper-install".into()
        ]
    );
    assert_eq!(
        launch.stand_in_env(),
        Some(("HYPRNUX_STORE_ROOT", sandbox.as_path()))
    );

    fs::set_permissions(&stand_in, fs::Permissions::from_mode(0o4755)).unwrap();
    assert_eq!(
        elevation.launch(Family::Install),
        Err(ElevationError::StandIn(
            stand_in.clone(),
            StandInRefused::SetId
        ))
    );
    assert_eq!(
        Elevation::stand_in(stand_in.clone(), sandbox),
        Err(ElevationError::StandIn(stand_in, StandInRefused::SetId))
    );
}

/// A sandbox standing in for `/` with the four entry points installed:
/// every folder 0755 and every program 0755, owned by the test's user.
struct Installed {
    scratch: Scratch,
}

impl Installed {
    fn new(label: &str) -> Self {
        let installed = Self {
            scratch: Scratch::new(label),
        };
        let mut here = installed.base();
        fs::create_dir(&here).unwrap();
        fs::set_permissions(&here, fs::Permissions::from_mode(0o755)).unwrap();
        for part in ["usr", "lib", "hyprnux-store"] {
            here.push(part);
            fs::create_dir(&here).unwrap();
            fs::set_permissions(&here, fs::Permissions::from_mode(0o755)).unwrap();
        }
        for family in Family::ALL {
            program(&installed.dir(), family.program(), 0o755);
        }
        installed
    }

    fn base(&self) -> PathBuf {
        self.scratch.path().join("root")
    }

    fn dir(&self) -> PathBuf {
        self.base().join("usr/lib/hyprnux-store")
    }

    fn entry(&self, family: Family) -> PathBuf {
        self.dir().join(family.program())
    }

    fn root(&self) -> HelperRoot {
        HelperRoot::sandbox(&self.base(), rustix::process::geteuid().as_raw()).unwrap()
    }

    fn launch(&self, family: Family) -> Result<Launch, ElevationError> {
        Elevation::Pkexec.launch_in(&self.root(), family)
    }
}

/// The whole argv: `pkexec` by its absolute path, then the entry point's
/// installed path, and nothing else.
#[test]
fn pkexec_runs_the_installed_entry_point_alone() {
    let installed = Installed::new("elevation-argv");
    for (family, path) in [
        (
            Family::Update,
            "/usr/lib/hyprnux-store/hyprnux-store-helper-update",
        ),
        (
            Family::Install,
            "/usr/lib/hyprnux-store/hyprnux-store-helper-install",
        ),
        (
            Family::Remove,
            "/usr/lib/hyprnux-store/hyprnux-store-helper-remove",
        ),
        (
            Family::Build,
            "/usr/lib/hyprnux-store/hyprnux-store-helper-build",
        ),
        (
            Family::InstallAur,
            "/usr/lib/hyprnux-store/hyprnux-store-helper-install-aur",
        ),
    ] {
        let launch = installed.launch(family).unwrap();
        assert_eq!(launch.argv(), ["/usr/bin/pkexec", path], "{family:?}");
        assert_eq!(launch.stand_in_env(), None);
    }
}

#[test]
fn a_missing_entry_point_or_folder_is_refused() {
    let installed = Installed::new("elevation-missing");
    fs::remove_file(installed.entry(Family::Remove)).unwrap();
    assert_eq!(
        installed.launch(Family::Remove),
        Err(ElevationError::Missing(installed.entry(Family::Remove)))
    );
    assert!(installed.launch(Family::Install).is_ok());
    for family in Family::ALL {
        if family != Family::Remove {
            fs::remove_file(installed.entry(family)).unwrap();
        }
    }
    fs::remove_dir(installed.dir()).unwrap();
    assert_eq!(
        installed.launch(Family::Install),
        Err(ElevationError::Folder(DirRefused::Missing(installed.dir())))
    );
}

/// The helper is not installed when an entry point the app starts (an
/// install's, a removal's or the system update's), or a folder on the way
/// to it, is missing; one that is there but fails its check is installed
/// (its launch refuses as `unsafe_install`). Fails while a missing helper
/// is told apart from nothing else, or while one of the three entry points
/// is not looked at (a missing update entry point would leave « Mettre à
/// jour le système » on, its run failing only at the launch).
#[test]
fn a_missing_helper_is_not_installed_and_a_broken_one_is() {
    let installed = Installed::new("elevation-installed");
    assert!(helper_installed_in(&installed.root()));
    // The entry point the app never starts, missing as the package ships it
    // (`maintain`, not shipped): still installed.
    fs::remove_file(installed.entry(Family::Maintain)).unwrap();
    assert!(helper_installed_in(&installed.root()));
    for family in [Family::Install, Family::Remove, Family::Update] {
        let one = Installed::new(&format!("elevation-installed-{family:?}"));
        fs::remove_file(one.entry(family)).unwrap();
        let missing = one.launch(family).unwrap_err();
        assert!(missing.is_not_installed(), "{family:?}: {missing:?}");
        assert!(!helper_installed_in(&one.root()), "{family:?}");
    }
    for family in Family::ALL {
        let _ = fs::remove_file(installed.entry(family));
    }
    fs::remove_dir(installed.dir()).unwrap();
    let no_folder = installed.launch(Family::Install).unwrap_err();
    assert!(no_folder.is_not_installed(), "{no_folder:?}");
    assert!(!helper_installed_in(&installed.root()));

    let broken = Installed::new("elevation-installed-broken");
    let entry = broken.entry(Family::Install);
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o777)).unwrap();
    let untrusted = broken.launch(Family::Install).unwrap_err();
    assert!(!untrusted.is_not_installed(), "{untrusted:?}");
    assert!(helper_installed_in(&broken.root()));
    for refusal in [
        ElevationError::Refused,
        ElevationError::Symlink(entry.clone()),
        ElevationError::NotARegularFile(entry.clone()),
        ElevationError::Io(entry.clone(), 5),
        ElevationError::Folder(DirRefused::Symlink(broken.dir())),
        ElevationError::Folder(DirRefused::NotADirectory(broken.dir())),
    ] {
        assert!(!refusal.is_not_installed(), "{refusal:?}");
    }
}

/// What is missing of AUR building is named by the entry points' installed
/// paths, in their order, and read where the elevation would start them:
/// the stand-in's sandbox for the stand-in (a sandbox that cannot be read
/// counts as missing), nothing for an elevation that starts nothing.
#[test]
fn missing_aur_building_names_its_entry_points_where_they_would_start() {
    let build = "/usr/lib/hyprnux-store/hyprnux-store-helper-build";
    let install = "/usr/lib/hyprnux-store/hyprnux-store-helper-install-aur";
    let installed = Installed::new("elevation-aur-missing-paths");
    assert!(aur_build_missing_in(&installed.root()).is_empty());
    let stand_in = || Elevation::stand_in(fake_pkexec(), installed.base()).unwrap();
    assert!(!stand_in().aur_build_missing());
    assert!(!stand_in().install_aur_missing());
    fs::remove_file(installed.entry(Family::InstallAur)).unwrap();
    assert_eq!(
        aur_build_missing_in(&installed.root()),
        [PathBuf::from(install)]
    );
    assert_eq!(
        install_aur_missing_in(&installed.root()),
        [PathBuf::from(install)]
    );
    assert!(stand_in().aur_build_missing());
    assert!(stand_in().install_aur_missing());
    fs::remove_file(installed.entry(Family::Build)).unwrap();
    assert_eq!(
        aur_build_missing_in(&installed.root()),
        [PathBuf::from(build), PathBuf::from(install)]
    );
    assert!(stand_in().aur_build_missing());
    assert!(!Elevation::Refuse.aur_build_missing());
    assert!(!Elevation::Refuse.install_aur_missing());
    let elsewhere = Elevation::stand_in(fake_pkexec(), PathBuf::from("relative")).unwrap();
    assert!(elsewhere.aur_build_missing());
    assert!(elsewhere.install_aur_missing());
}

/// AUR building is installed when both AUR entry points are there (one
/// that fails its check counts, its launch refusing), and its absence
/// never reads as no helper: the root helper's own query does not look at
/// them, nor theirs at the helper's. The AUR install needs `install-aur`
/// alone: `build` missing, as the release ships it, leaves it there.
#[test]
fn aur_building_is_its_own_package_and_never_the_helpers_absence() {
    assert_eq!(AUR_BUILD_FAMILIES, [Family::Build, Family::InstallAur]);
    assert!(AUR_BUILD_FAMILIES
        .iter()
        .all(|family| !APP_FAMILIES.contains(family)));
    let installed = Installed::new("elevation-aur-installed");
    assert!(aur_build_installed_in(&installed.root()));
    assert!(install_aur_installed_in(&installed.root()));
    for family in AUR_BUILD_FAMILIES {
        let one = Installed::new(&format!("elevation-aur-missing-{family:?}"));
        fs::remove_file(one.entry(family)).unwrap();
        assert!(!aur_build_installed_in(&one.root()), "{family:?}");
        assert_eq!(
            install_aur_installed_in(&one.root()),
            family == Family::Build,
            "{family:?}"
        );
        assert!(helper_installed_in(&one.root()), "{family:?}");
    }
    let helper_only = Installed::new("elevation-aur-helper-only");
    for family in AUR_BUILD_FAMILIES {
        fs::remove_file(helper_only.entry(family)).unwrap();
    }
    assert!(!aur_build_installed_in(&helper_only.root()));
    assert!(!install_aur_installed_in(&helper_only.root()));
    assert!(helper_installed_in(&helper_only.root()));
    let aur_only = Installed::new("elevation-aur-only");
    for family in APP_FAMILIES {
        fs::remove_file(aur_only.entry(family)).unwrap();
    }
    assert!(aur_build_installed_in(&aur_only.root()));
    assert!(!helper_installed_in(&aur_only.root()));
    let broken = Installed::new("elevation-aur-broken");
    for family in AUR_BUILD_FAMILIES {
        let entry = broken.entry(family);
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(!broken.launch(family).unwrap_err().is_not_installed());
    }
    assert!(aur_build_installed_in(&broken.root()));
    assert!(install_aur_installed_in(&broken.root()));
    for family in Family::ALL {
        let _ = fs::remove_file(broken.entry(family));
    }
    fs::remove_dir(broken.dir()).unwrap();
    assert!(!aur_build_installed_in(&broken.root()));
    assert!(!install_aur_installed_in(&broken.root()));
}

/// A link to an entry point that would pass, as the program or as its
/// folder, is refused.
#[test]
fn a_link_as_the_entry_point_or_its_folder_is_refused() {
    let installed = Installed::new("elevation-link");
    let entry = installed.entry(Family::Update);
    let real = installed.dir().join("real");
    fs::rename(&entry, &real).unwrap();
    symlink(&real, &entry).unwrap();
    assert_eq!(
        installed.launch(Family::Update),
        Err(ElevationError::Symlink(entry))
    );

    let installed = Installed::new("elevation-dir-link");
    let lib = installed.base().join("usr/lib");
    fs::rename(installed.dir(), lib.join("real")).unwrap();
    symlink("real", installed.dir()).unwrap();
    assert_eq!(
        installed.launch(Family::Update),
        Err(ElevationError::Folder(DirRefused::Symlink(installed.dir())))
    );
}

#[test]
fn an_entry_point_that_is_not_a_regular_file_is_refused() {
    let installed = Installed::new("elevation-not-file");
    let entry = installed.entry(Family::Remove);
    fs::remove_file(&entry).unwrap();
    fs::create_dir(&entry).unwrap();
    assert_eq!(
        installed.launch(Family::Remove),
        Err(ElevationError::NotARegularFile(entry))
    );
}

#[test]
fn a_writable_entry_point_or_folder_is_refused() {
    for mode in [0o775, 0o757, 0o777] {
        let installed = Installed::new("elevation-writable");
        let entry = installed.entry(Family::Install);
        fs::set_permissions(&entry, fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            installed.launch(Family::Install),
            Err(ElevationError::Untrusted(entry, Untrusted::Writable)),
            "{mode:o}"
        );
    }
    for (mode, at) in [
        (0o775, "usr/lib/hyprnux-store"),
        (0o757, "usr/lib"),
        (0o777, ""),
    ] {
        let installed = Installed::new("elevation-writable-dir");
        let dir = if at.is_empty() {
            installed.base()
        } else {
            installed.base().join(at)
        };
        fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            installed.launch(Family::Install),
            Err(ElevationError::Folder(DirRefused::Untrusted(
                dir,
                Untrusted::Writable
            ))),
            "{at} {mode:o}"
        );
    }
}

/// Root is expected and the test's user owns the files: refused, at the
/// first folder of the walk, and for the entry point's own file.
#[test]
fn an_entry_point_not_owned_by_the_expected_owner_is_refused() {
    let euid = rustix::process::geteuid().as_raw();
    assert_ne!(euid, ROOT_UID, "the tests never run as root");
    let installed = Installed::new("elevation-owner");
    let other = HelperRoot::sandbox(&installed.base(), euid + 1).unwrap();
    assert_eq!(
        Elevation::Pkexec.launch_in(&other, Family::Update),
        Err(ElevationError::Folder(DirRefused::Untrusted(
            installed.base(),
            Untrusted::Owner
        )))
    );

    let entry = installed.entry(Family::Update);
    let stat = rustix::fs::stat(&entry).unwrap();
    assert_eq!(
        check_entry_stat(&entry, &stat, ROOT_UID),
        Err(ElevationError::Untrusted(entry.clone(), Untrusted::Owner))
    );
    assert_eq!(check_entry_stat(&entry, &stat, euid), Ok(()));
}

/// The packaged pkexec on a system whose helper lacks only the update
/// entry point: the helper counts as missing, so the build is
/// [`Runners::NoHelper`](crate::runners::Runners::NoHelper). Every confirm
/// is off with the missing assistant as its reason (the review's words:
/// `ui::review` tests), and a run forced past it starts nothing. Fails
/// while the update's entry point is not looked for, which would leave
/// « Mettre à jour le système » on and fail only at the launch.
#[test]
fn no_update_entry_point_means_no_helper_and_nothing_starts() {
    use crate::runners::{ConfirmBlocked, Runners};

    let installed = Installed::new("elevation-no-update-entry");
    fs::remove_file(installed.entry(Family::Update)).unwrap();
    assert!(installed.launch(Family::Install).is_ok());
    let missing = installed.launch(Family::Update).unwrap_err();
    assert!(missing.is_not_installed(), "{missing:?}");
    let runners =
        Runners::with_helper(Elevation::Pkexec, || helper_installed_in(&installed.root()));
    assert_eq!(runners, Runners::NoHelper);
    assert_eq!(runners.can_confirm(), Err(ConfirmBlocked::NoHelper));
}
