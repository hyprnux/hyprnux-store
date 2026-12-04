use std::fs::{self, File};
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::fs::symlink;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::*;
use crate::aur::local::fixture::{name, node, Spec};
use crate::test_support::Scratch;

fn folder(dir: &Path) -> OwnedFd {
    rustix::fs::openat(
        rustix::fs::CWD,
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap()
}

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn sha_of(bytes: &[u8]) -> String {
    crate::hex::hex(&Sha256::digest(bytes))
}

#[test]
fn a_built_package_is_read_with_the_fingerprint_of_its_bytes() {
    let scratch = Scratch::new("built-ok");
    let spec = Spec::new("tool", "1.2-1", "tool");
    spec.write_in(scratch.path());
    let made = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool"], &[]),
    )
    .unwrap();
    assert_eq!(made.len(), 1);
    let package = &made[0];
    assert_eq!(package.name, name("tool"));
    assert_eq!(package.version.as_str(), "1.2-1");
    assert!(!package.has_install);
    assert_eq!(package.sha256.to_hex(), sha_of(&spec.bytes()));
    assert_eq!(package.size, spec.bytes().len() as u64);
}

#[test]
fn a_package_with_an_install_script_says_so() {
    let scratch = Scratch::new("built-install");
    Spec::new("tool", "1.0-1", "tool")
        .install()
        .write_in(scratch.path());
    let made = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool"], &[]),
    )
    .unwrap();
    assert!(made[0].has_install);
}

#[test]
fn the_stream_is_the_file_that_was_hashed_from_its_start() {
    let scratch = Scratch::new("built-stream");
    let spec = Spec::new("tool", "1.0-1", "tool");
    spec.write_in(scratch.path());
    let made = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool"], &[]),
    )
    .unwrap();
    // Twice, as the position is the file's own and must not carry over.
    for _ in 0..2 {
        let mut bytes = Vec::new();
        made[0].stream().unwrap().read_to_end(&mut bytes).unwrap();
        assert_eq!(sha_of(&bytes), made[0].sha256.to_hex());
        assert_eq!(bytes, spec.bytes());
    }
}

#[test]
fn the_stream_survives_the_file_being_replaced_by_name() {
    let scratch = Scratch::new("built-swap");
    let spec = Spec::new("tool", "1.0-1", "tool");
    spec.write_in(scratch.path());
    let made = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool"], &[]),
    )
    .unwrap();
    fs::remove_file(scratch.path().join(spec.file_name())).unwrap();
    fs::write(scratch.path().join(spec.file_name()), b"another").unwrap();
    let mut bytes = Vec::new();
    made[0].stream().unwrap().read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, spec.bytes());
}

#[test]
fn a_link_in_the_folder_is_refused_not_followed() {
    let scratch = Scratch::new("built-link");
    let spec = Spec::new("tool", "1.0-1", "tool");
    let elsewhere = Scratch::new("built-link-target");
    spec.write_in(elsewhere.path());
    symlink(
        elsewhere.path().join(spec.file_name()),
        scratch.path().join(spec.file_name()),
    )
    .unwrap();
    let refused = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool"], &[]),
    )
    .unwrap_err();
    assert_eq!(refused, BuiltRefusal::Link(spec.file_name()));
}

#[test]
fn a_file_that_is_not_regular_is_refused() {
    let scratch = Scratch::new("built-notregular");
    let spec = Spec::new("tool", "1.0-1", "tool");
    // A folder with the name of a package.
    fs::create_dir(scratch.path().join(spec.file_name())).unwrap();
    let refused = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool"], &[]),
    )
    .unwrap_err();
    assert!(
        matches!(
            refused,
            BuiltRefusal::NotRegular(_) | BuiltRefusal::Unreadable { .. }
        ),
        "{refused:?}"
    );
    // A FIFO: opened without blocking, then refused for what it is.
    let scratch = Scratch::new("built-fifo");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        scratch.path().join(spec.file_name()),
        rustix::fs::FileType::Fifo,
        Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    let refused = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool"], &[]),
    )
    .unwrap_err();
    assert_eq!(refused, BuiltRefusal::NotRegular(spec.file_name()));
}

#[test]
fn a_file_of_another_owner_is_refused() {
    let scratch = Scratch::new("built-owner");
    let spec = Spec::new("tool", "1.0-1", "tool");
    spec.write_in(scratch.path());
    let refused = read(
        &folder(scratch.path()),
        uid().wrapping_add(1),
        &node("tool", &["tool"], &[]),
    )
    .unwrap_err();
    assert_eq!(refused, BuiltRefusal::NotRegular(spec.file_name()));
}

#[test]
fn an_empty_file_and_something_that_is_not_a_package_are_refused() {
    let scratch = Scratch::new("built-empty");
    let file_name = Spec::new("tool", "1.0-1", "tool").file_name();
    File::create(scratch.path().join(&file_name)).unwrap();
    assert_eq!(
        read(
            &folder(scratch.path()),
            uid(),
            &node("tool", &["tool"], &[])
        )
        .unwrap_err(),
        BuiltRefusal::Size(file_name.clone())
    );
    fs::write(scratch.path().join(&file_name), b"not a package at all").unwrap();
    assert!(matches!(
        read(
            &folder(scratch.path()),
            uid(),
            &node("tool", &["tool"], &[])
        )
        .unwrap_err(),
        BuiltRefusal::Package { .. }
    ));
}

#[test]
fn a_package_of_another_base_is_refused() {
    let scratch = Scratch::new("built-base");
    Spec::new("tool", "1.0-1", "other").write_in(scratch.path());
    let refused = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool"], &[]),
    )
    .unwrap_err();
    assert!(
        matches!(refused, BuiltRefusal::WrongBase { .. }),
        "{refused:?}"
    );
}

#[test]
fn a_package_for_another_machine_is_refused_and_any_is_taken() {
    let scratch = Scratch::new("built-arch");
    Spec::new("tool", "1.0-1", "tool")
        .arch("aarch64")
        .write_in(scratch.path());
    assert!(matches!(
        read(
            &folder(scratch.path()),
            uid(),
            &node("tool", &["tool"], &[])
        )
        .unwrap_err(),
        BuiltRefusal::Arch { .. }
    ));
    let scratch = Scratch::new("built-any");
    Spec::new("tool", "1.0-1", "tool")
        .arch("any")
        .write_in(scratch.path());
    assert_eq!(
        read(
            &folder(scratch.path()),
            uid(),
            &node("tool", &["tool"], &[])
        )
        .unwrap()
        .len(),
        1
    );
}

#[test]
fn a_debug_package_is_left_out_and_a_missing_one_refuses() {
    let scratch = Scratch::new("built-debug");
    Spec::new("tool", "1.0-1", "tool").write_in(scratch.path());
    Spec::new("tool-debug", "1.0-1", "tool").write_in(scratch.path());
    let made = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool"], &[]),
    )
    .unwrap();
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].name, name("tool"));
    // The recipe makes two; the build made one.
    let refused = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool", "tool-extra"], &[]),
    )
    .unwrap_err();
    assert_eq!(refused, BuiltRefusal::Missing(name("tool-extra")));
}

#[test]
fn a_package_made_twice_refuses_and_the_order_is_the_installs() {
    let scratch = Scratch::new("built-twice");
    Spec::new("tool", "1.0-1", "tool").write_in(scratch.path());
    Spec::new("tool", "1.0-1", "tool")
        .arch("any")
        .write_in(scratch.path());
    assert_eq!(
        read(
            &folder(scratch.path()),
            uid(),
            &node("tool", &["tool"], &[])
        )
        .unwrap_err(),
        BuiltRefusal::Twice(name("tool"))
    );
    let scratch = Scratch::new("built-order");
    Spec::new("a", "1.0-1", "tool").write_in(scratch.path());
    Spec::new("b", "1.0-1", "tool").write_in(scratch.path());
    let mut wanted = node("tool", &["a", "b"], &[]);
    wanted.install = vec![name("b"), name("a")];
    let made = read(&folder(scratch.path()), uid(), &wanted).unwrap();
    assert_eq!(
        made.iter()
            .map(|package| package.name.clone())
            .collect::<Vec<_>>(),
        vec![name("b"), name("a")]
    );
}

#[test]
fn a_file_that_is_not_a_package_name_is_not_looked_at() {
    let scratch = Scratch::new("built-other");
    Spec::new("tool", "1.0-1", "tool").write_in(scratch.path());
    fs::write(scratch.path().join("tool.log"), b"log").unwrap();
    let made = read(
        &folder(scratch.path()),
        uid(),
        &node("tool", &["tool"], &[]),
    )
    .unwrap();
    assert_eq!(made.len(), 1);
}
