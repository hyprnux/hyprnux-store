use hyprnux_ui::theme::HyprnuxTheme;

use super::*;
use crate::aur::{archive, fixture};
use crate::catalog::community::Community;
use crate::catalog::merge::Entry;
use crate::catalog::search::DocId;
use crate::catalog::PackageKey;

use VariantKind::{Binary, Build, Nightly};

const UP: &str = "https://github.com/author/foo";

/// The picker of the one item `names` form (all from one upstream), with
/// `preferred`.
fn picker(names: &[&str], preferred: VariantKind) -> VariantPicker {
    let entries: Vec<String> = names
        .iter()
        .map(|name| {
            fixture::entry(name, "Foo").replace(
                &format!(r#""URL":"https://example.org/{name}""#),
                &format!(r#""URL":"{UP}""#),
            )
        })
        .collect();
    let read = archive::read(&fixture::archive(&entries)).unwrap();
    let community = Community::build(read, &"en".parse().unwrap());
    let key = PackageKey::Aur {
        name: names[0].parse().unwrap(),
    };
    let item = community.item(&DocId::Package(key)).unwrap();
    let Entry::Aur(entry) = &item.entry else {
        panic!("not an AUR item");
    };
    assert_eq!(entry.variants().count(), names.len(), "one item");
    VariantPicker::new(entry, preferred)
}

#[test]
fn the_preferred_variant_is_preselected() {
    let picker = picker(&["foo", "foo-bin", "foo-git"], Nightly);
    assert_eq!(picker.kinds(), [Build, Binary, Nightly]);
    assert_eq!(picker.chosen(), Some(Nightly));
    assert_eq!(
        picker.segments(),
        [(Build, false), (Binary, false), (Nightly, true)]
    );
    assert_eq!(picker.note(), None);
}

#[test]
fn install_takes_the_preferred_variant_without_asking() {
    let mut picker = picker(&["foo", "foo-bin"], Binary);
    assert_eq!(picker.update(PickerMsg::Install), Some(Binary));
    assert!(!picker.is_asking());
}

#[test]
fn a_clicked_segment_is_the_one_installed() {
    let mut picker = picker(&["foo", "foo-bin"], Binary);
    assert_eq!(picker.update(PickerMsg::Choose(Build)), None);
    assert_eq!(picker.segments(), [(Build, true), (Binary, false)]);
    assert_eq!(picker.update(PickerMsg::Install), Some(Build));
    // A kind the app does not have is never chosen.
    assert_eq!(picker.update(PickerMsg::Choose(Nightly)), None);
    assert_eq!(picker.chosen(), Some(Build));
}

#[test]
fn without_the_preferred_variant_install_asks_and_never_refuses() {
    let mut picker = picker(&["foo", "foo-git"], Binary);
    assert_eq!(picker.chosen(), None);
    assert_eq!(picker.segments(), [(Build, false), (Nightly, false)]);
    assert_eq!(picker.update(PickerMsg::Install), None);
    assert!(picker.is_asking());
    assert_eq!(picker.on_escape(), Some(PickerMsg::Dismiss));
    // Only a kind the app has is picked from the question.
    assert_eq!(picker.update(PickerMsg::Pick(Binary)), None);
    assert!(picker.is_asking());
    assert_eq!(picker.update(PickerMsg::Pick(Nightly)), Some(Nightly));
    assert!(!picker.is_asking());
    assert_eq!(picker.chosen(), Some(Nightly));
    assert_eq!(picker.update(PickerMsg::Install), Some(Nightly));
}

#[test]
fn dismissing_the_question_installs_nothing() {
    let mut picker = picker(&["foo-bin", "foo-git"], Build);
    assert_eq!(picker.update(PickerMsg::Install), None);
    assert_eq!(picker.update(PickerMsg::Dismiss), None);
    assert!(!picker.is_asking());
    assert_eq!(picker.on_escape(), None);
    assert_eq!(picker.chosen(), None);
    // A pick with no question on screen does nothing.
    assert_eq!(picker.update(PickerMsg::Pick(Nightly)), None);
    assert_eq!(picker.chosen(), None);
}

#[test]
fn a_single_variant_shows_no_segments_and_installs_at_once() {
    let mut picker = picker(&["foo-git"], Binary);
    assert_eq!(picker.segments(), []);
    assert_eq!(picker.update(PickerMsg::Install), Some(Nightly));
    assert!(!picker.is_asking());
}

#[test]
fn the_authors_binary_says_it_is_not_built_here_nor_reviewed() {
    let mut picker = picker(&["foo", "foo-bin"], Binary);
    assert_eq!(picker.note(), Some(keys::VARIANT_BINARY_NOTE));
    picker.update(PickerMsg::Choose(Build));
    assert_eq!(picker.note(), None);
    // Also alone: the page still says it.
    assert_eq!(
        self::picker(&["foo-bin"], Build).note(),
        Some(keys::VARIANT_BINARY_NOTE)
    );
    let fr = I18n::builtin_for("fr").t(keys::VARIANT_BINARY_NOTE);
    let en = I18n::builtin_for("en").t(keys::VARIANT_BINARY_NOTE);
    for (text, words) in [
        (fr, ["auteur", "pas construit", "pas relue"]),
        (en, ["author", "not built", "not reviewed"]),
    ] {
        for word in words {
            assert!(text.contains(word), "{text:?} lacks {word:?}");
        }
    }
}

#[test]
fn each_kind_has_its_own_name() {
    for tag in ["fr", "en"] {
        let i18n = I18n::builtin_for(tag);
        let names: Vec<String> = [Build, Binary, Nightly]
            .map(|kind| i18n.t(kind_key(kind)))
            .into();
        assert!(
            names.iter().all(|name| !name.starts_with("store.")),
            "{names:?}"
        );
        assert!(names[0] != names[1] && names[1] != names[2] && names[0] != names[2]);
    }
}

#[test]
fn the_view_and_the_question_draw() {
    let theme = HyprnuxTheme::new(false);
    let i18n = I18n::builtin_for("fr");
    let mut picker = picker(&["foo", "foo-git"], Binary);
    let _ = picker.view(&i18n, &theme, false);
    let _ = picker.view(&i18n, &theme, true);
    assert!(picker.question(&i18n, &theme).is_none());
    picker.update(PickerMsg::Install);
    assert!(picker.question(&i18n, &theme).is_some());
}

#[test]
fn advanced_names_the_package_the_chosen_variant_installs() {
    let mut chosen = picker(&["foo", "foo-bin", "foo-git"], Binary);
    assert_eq!(chosen.package(), Some("foo-bin"));
    chosen.update(PickerMsg::Choose(Nightly));
    assert_eq!(chosen.package(), Some("foo-git"));
    // Nothing chosen yet: no package to name.
    let asking = picker(&["foo-bin", "foo-git"], Build);
    assert_eq!(asking.package(), None);
}
