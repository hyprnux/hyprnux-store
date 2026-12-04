//! The AUR entry points, `hyprnux-store-helper-build` and
//! `hyprnux-store-helper-install-aur` (`docs/privileged-helper.md` sections
//! 9.1, 9.2 and 9.7), which speak [`protocol`] `aur.1`.
//!
//! In this version each one, for one transaction:
//!
//! 1. [`env::check`]: no argument, the debug-only test variable check, the
//!    caller's uid.
//! 2. Its `hello`, then the app's `hello` and `request`, within one
//!    [`START_WAIT`] deadline ([`serve`]).
//! 3. The scope, the verb and its body ([`request::check_entry`]).
//! 4. The `assumed` values and the administrator's locks, read again
//!    ([`admit`]): `sources.aur.enabled` must be assumed true (and
//!    `sources.pacman.enabled` for `install_aur`, and
//!    `sources.aur.buildNetwork` when a node asks for the network), a
//!    request that asks for the build network is then refused whole, no
//!    lock may say otherwise, and no source of the verb may be locked off
//!    (`policy`, exit 4).
//! 5. The body's values ([`request::check_body`]).
//! 6. The verb: `build` runs [`build::verb::serve`] (whose own steps
//!    refuse `build_check`, `not_implemented` past B2 in this version);
//!    `install_aur` is refused ([`unavailable`], exit 2: since 2026-10-09
//!    the AUR is built under the person's account, section 9bis), and
//!    [`install`]'s run is reached by its tests only; `install_local`, the
//!    `install-aur` entry point's second verb, is run by [`local`].
//!
//! This module starts no process and reads no recipe byte: the verbs do,
//! in their own modules. It never falls back to another verb or entry
//! point.

pub mod account;
pub mod build;
pub mod checker;
pub mod install;
pub mod journal;
pub mod local;
pub mod net;
pub mod outcome;
pub mod output;
pub mod protocol;
pub mod record;
pub mod request;
pub mod stage;

use std::io::Write;
use std::os::fd::AsFd;
use std::time::Instant;

use serde_json::Value;

use super::exit::Exit;
use super::policy::{self, PolicyRefusal};
use super::protocol::{LineError, LineReader, NoFields};
use super::request::Scope;
use super::{env, Family, Protocol, START_WAIT};
use protocol::{
    AurAssumed, AurClientMessage, AurDetail, AurHelperHello, AurHelperMessage, AurLockKey,
    AurReason, AurRefusal, AurRefusalCode, AurRequest, ProtocolId, PROTOCOL_ID,
};
use request::{Body, ValidBody};

/// An AUR entry point's `main`.
// The entry points' alone: the tests run `run`.
#[cfg_attr(test, allow(dead_code))]
pub fn main(family: Family) -> ! {
    // What the helper will make gets at most 0644/0755, whatever umask
    // pkexec passed on.
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let args = std::env::args_os().count();
    let euid = rustix::process::geteuid().as_raw();
    let caller = match env::check(args, euid, &env::ProcessEnv) {
        Ok(caller) => caller,
        Err(why) => {
            eprintln!("{}: {why}", family.program());
            why.exit().exit()
        }
    };
    // Always before any other thread starts (the build's namespaces
    // start some): one started earlier keeps the cancelling signals.
    let mut signals = match super::signals::Signals::block() {
        Ok(signals) => signals,
        Err(why) => {
            eprintln!("{}: blocking the signals: {why}", family.program());
            Exit::Internal.exit()
        }
    };
    let deadline = Instant::now() + START_WAIT;
    let mut lines = LineReader::new(std::io::stdin());
    let mut out = std::io::stdout().lock();
    run(
        family,
        &mut lines,
        &mut out,
        deadline,
        policy::read_system,
        |lines, out, request, valid| match valid {
            ValidBody::Build(nodes) => {
                let seams = match super::seams(euid) {
                    Ok(seams) => seams,
                    Err(exit) => return exit,
                };
                let built = build::verb::serve(
                    lines,
                    out,
                    signals.fd(),
                    &seams.root,
                    &seams.exec,
                    &nodes,
                    caller.uid(),
                );
                answer_build(out, built)
            }
            // Installing a build account's output (section 9) is not
            // offered in this build: refused before anything past the
            // request is read.
            ValidBody::InstallAur { .. } => unavailable(out),
            ValidBody::InstallLocal(header) => local::entry(
                install::Start {
                    lines,
                    out,
                    signals: &mut signals,
                    caller: caller.uid(),
                    euid,
                    request,
                },
                &header,
            ),
        },
    )
    .exit()
}

/// One transaction of `family`'s entry point on `lines` and `out`, the locks
/// read by `read_locks` once the request's entry checks passed, then the
/// checked body handed to `verb`. A family of protocol 1 is an internal
/// failure: nothing is written.
pub fn run<F: AsFd, W: Write>(
    family: Family,
    lines: &mut LineReader<F>,
    out: &mut W,
    deadline: Instant,
    read_locks: impl FnOnce() -> Result<Option<hyprnux_policy::Locks>, hyprnux_policy::Error>,
    verb: impl FnOnce(&mut LineReader<F>, &mut W, &AurRequest, ValidBody) -> Exit,
) -> Exit {
    if family.protocol() != Protocol::Aur1 {
        eprintln!("{}: not an AUR entry point", family.program());
        return Exit::Internal;
    }
    let request = match serve(lines, out, deadline) {
        AurServed::Request(request) => request,
        AurServed::Ended(exit) => return exit,
    };
    let body = match request::check_entry(family, &request) {
        Ok(body) => body,
        Err(why) => return send_refusal(out, why.refusal()),
    };
    if let Err(refusal) = admit(family, &request.assumed, body, read_locks()) {
        return send_refusal(out, *refusal);
    }
    match request::check_body(body) {
        Ok(valid) => verb(lines, out, &request, valid),
        Err(why) => send_refusal(out, why.refusal()),
    }
}

/// The fixed words `install_aur`'s refusal writes to stderr; the release
/// gate looks for them in the packaged entry point.
pub const INSTALL_AUR_UNAVAILABLE: &str = "install_aur is unavailable in this build";

/// `install_aur`, refused: `request`, `unavailable`, exit 2. Nothing past
/// the request is read; nothing is made, locked or logged.
pub fn unavailable<W: Write>(out: &mut W) -> Exit {
    eprintln!(
        "{}: {INSTALL_AUR_UNAVAILABLE}",
        Family::InstallAur.program()
    );
    refuse(
        out,
        AurRefusalCode::Request,
        because(AurReason::Unavailable),
    )
}

/// A verb that is not there yet: `build_check`, `not_implemented`.
pub fn not_yet<W: Write>(out: &mut W) -> Exit {
    refuse(
        out,
        AurRefusalCode::BuildCheck,
        because(AurReason::NotImplemented),
    )
}

/// How a build ended, answered on `out`: `refused` or `cancelled` (an
/// internal failure answers nothing). `built` was the build's own last
/// line.
pub fn answer_build<W: Write>(out: &mut W, ended: Result<(), build::Stop>) -> Exit {
    match ended {
        Ok(()) => Exit::Done,
        Err(build::Stop::Refused(refusal)) => send_refusal(out, *refusal),
        Err(build::Stop::Cancelled) => cancelled(out),
        Err(build::Stop::Internal(why)) => {
            eprintln!("{}: {why}", Family::Build.program());
            Exit::Internal
        }
    }
}

/// The values a verb needs assumed true: the AUR's switch, pacman's for
/// `install_aur`, and the build network's when a node asks for it (then
/// refused all the same: [`refuse_build_network`]).
fn needed(family: Family, body: Body<'_>) -> Vec<AurLockKey> {
    let mut keys = vec![AurLockKey::AurEnabled];
    if family == Family::InstallAur {
        keys.insert(0, AurLockKey::PacmanEnabled);
    }
    if body.wants_network() {
        keys.push(AurLockKey::AurBuildNetwork);
    }
    keys
}

/// The build network is refused whole in this version: no administrator
/// can forbid it yet (`sources.aur.buildNetwork` is not a key of the
/// Store's lock schema, so a lock file that names it is unusable). A node
/// that asks for the network, or an `assumed` that says it is on, refuses
/// the request (`policy`, `source_off` on `sources.aur.buildNetwork`,
/// exit 4) once the locks were read and the needed values checked, whatever
/// the locks say. It is never built without the network instead.
fn refuse_build_network(assumed: &AurAssumed, body: Body<'_>) -> Result<(), Box<AurRefusal>> {
    if body.wants_network() || assumed.aur_build_network == Some(true) {
        return Err(policy_refusal(
            AurReason::SourceOff,
            AurLockKey::AurBuildNetwork,
        ));
    }
    Ok(())
}

/// What the app assumed, by key. Destructured whole: a key added to
/// [`AurAssumed`] does not build until it is listed.
fn assumed_values(assumed: &AurAssumed) -> [(AurLockKey, Option<bool>); 3] {
    let AurAssumed {
        pacman_enabled,
        aur_enabled,
        aur_build_network,
    } = *assumed;
    [
        (AurLockKey::PacmanEnabled, pacman_enabled),
        (AurLockKey::AurEnabled, aur_enabled),
        (AurLockKey::AurBuildNetwork, aur_build_network),
    ]
}

/// Rule 2: lock files that cannot be used refuse (`locks_unusable`); a
/// value the verb needs that the app did not assume true refuses
/// (`not_assumed`), then the build network ([`refuse_build_network`]), an
/// assumed value a lock fixes otherwise (`contradiction`) and a source of
/// the verb locked off (`source_off`): `policy`, exit 4 every time.
pub fn admit(
    family: Family,
    assumed: &AurAssumed,
    body: Body<'_>,
    read: Result<Option<hyprnux_policy::Locks>, hyprnux_policy::Error>,
) -> Result<(), Box<AurRefusal>> {
    let locks = read.map_err(|why| {
        eprintln!("{}: the locks: {why}", family.program());
        Box::new(AurRefusal {
            code: AurRefusalCode::LocksUnusable,
            detail: AurDetail::default(),
        })
    })?;
    let values = assumed_values(assumed);
    for key in needed(family, body) {
        let value = values
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, v)| *v);
        if value != Some(Some(true)) {
            return Err(policy_refusal(AurReason::NotAssumed, key));
        }
    }
    refuse_build_network(assumed, body)?;
    if let Some(locks) = locks.as_ref() {
        for (key, value) in values {
            let (Some(value), Some(locked)) = (value, locks.values.get(key.as_str())) else {
                continue;
            };
            if *locked != Value::Bool(value) {
                return Err(policy_refusal(AurReason::Contradiction, key));
            }
        }
    }
    policy::policy(family, Scope::System, &[], locks.as_ref()).map_err(|why| {
        let (reason, key) = match why {
            PolicyRefusal::SourceOff(key) => (AurReason::SourceOff, key),
            PolicyRefusal::Contradiction(key) => (AurReason::Contradiction, key),
        };
        Box::new(AurRefusal {
            code: AurRefusalCode::Policy,
            detail: AurDetail {
                reason: Some(reason),
                key: AurLockKey::from_name(key.as_str()),
                ..AurDetail::default()
            },
        })
    })
}

fn policy_refusal(reason: AurReason, key: AurLockKey) -> Box<AurRefusal> {
    Box::new(AurRefusal {
        code: AurRefusalCode::Policy,
        detail: AurDetail {
            reason: Some(reason),
            key: Some(key),
            ..AurDetail::default()
        },
    })
}

/// How the start of the protocol went.
#[derive(Debug, PartialEq, Eq)]
pub enum AurServed {
    /// The handshake passed and a request came.
    Request(AurRequest),
    /// The helper answered and stops with this exit.
    Ended(Exit),
}

/// The handshake and the request, within one deadline: the helper's
/// `hello`, the app's `hello` (`aur.1`, nothing else), then its `request`.
/// Every way out but a request writes its last line (`refused` or
/// `cancelled`) before it returns.
pub fn serve<F: AsFd, W: Write>(
    lines: &mut LineReader<F>,
    out: &mut W,
    deadline: Instant,
) -> AurServed {
    let hello = AurHelperMessage::Hello(AurHelperHello::current());
    if super::protocol::send(out, &hello).is_err() {
        // Nobody reads: the app is gone, nothing was done.
        return AurServed::Ended(Exit::Cancelled);
    }

    let line = match lines.next_line(deadline) {
        Ok(line) => line,
        Err(error) => {
            return AurServed::Ended(answer_lost_line(out, error, AurRefusalCode::Protocol))
        }
    };
    match super::protocol::parse::<AurClientMessage>(&line) {
        Ok(AurClientMessage::Hello(hello)) if hello.protocol == PROTOCOL_ID => {}
        Ok(AurClientMessage::Hello(_)) => {
            return AurServed::Ended(refuse(out, AurRefusalCode::Protocol, protocol_detail(None)))
        }
        Ok(_) => {
            return AurServed::Ended(refuse(
                out,
                AurRefusalCode::Protocol,
                protocol_detail(Some(AurReason::UnexpectedMessage)),
            ))
        }
        Err(_) => {
            return AurServed::Ended(refuse(
                out,
                AurRefusalCode::Protocol,
                protocol_detail(Some(AurReason::BadMessage)),
            ))
        }
    }

    let line = match lines.next_line(deadline) {
        Ok(line) => line,
        Err(error) => {
            return AurServed::Ended(answer_lost_line(out, error, AurRefusalCode::Request))
        }
    };
    match super::protocol::parse::<AurClientMessage>(&line) {
        Ok(AurClientMessage::Request(request)) => AurServed::Request(request),
        Ok(AurClientMessage::Cancel(_)) => AurServed::Ended(cancelled(out)),
        Ok(_) => AurServed::Ended(refuse(
            out,
            AurRefusalCode::Request,
            because(AurReason::UnexpectedMessage),
        )),
        Err(_) => AurServed::Ended(refuse(
            out,
            AurRefusalCode::Request,
            because(AurReason::BadMessage),
        )),
    }
}

/// No line came: the app went away, said nothing in time, or broke a
/// bound. `code` is the refusal for a line that broke a bound.
fn answer_lost_line<W: Write>(out: &mut W, error: LineError, code: AurRefusalCode) -> Exit {
    match error {
        LineError::Eof => cancelled(out),
        LineError::Timeout => refuse(out, AurRefusalCode::Timeout, AurDetail::default()),
        LineError::TooLong => refuse(out, code, because(AurReason::LineTooLong)),
        LineError::TooMany => refuse(out, code, because(AurReason::TooManyLines)),
        LineError::Io(_) => Exit::Internal,
    }
}

fn protocol_detail(reason: Option<AurReason>) -> AurDetail {
    AurDetail {
        helper_protocol: Some(ProtocolId::Aur1),
        reason,
        ..AurDetail::default()
    }
}

fn because(reason: AurReason) -> AurDetail {
    AurDetail {
        reason: Some(reason),
        ..AurDetail::default()
    }
}

/// Sends `refused` and gives its exit. A failed write changes nothing: the
/// exit says the same.
fn refuse<W: Write>(out: &mut W, code: AurRefusalCode, detail: AurDetail) -> Exit {
    send_refusal(out, AurRefusal { code, detail })
}

fn send_refusal<W: Write>(out: &mut W, refusal: AurRefusal) -> Exit {
    let exit = Exit::for_aur_refusal(refusal.code);
    let _ = super::protocol::send(out, &AurHelperMessage::Refused(refusal));
    exit
}

fn cancelled<W: Write>(out: &mut W) -> Exit {
    let _ = super::protocol::send(out, &AurHelperMessage::Cancelled(NoFields {}));
    Exit::Cancelled
}

#[cfg(test)]
mod tests;
