//! The keyring pre-step as the helper runs it (`docs/privileged-helper.md`
//! section 6, keyring hash, and section 7, step 4). The checks themselves
//! are the library's (`backend::pacman::keyring`); this module runs them in
//! order, asks for consent and starts the two runs.
//!
//! 1. The plan ([`keyring::plan`]): the keyring's entry read from the
//!    helper's own `db/sync/core.db` by the run folder's descriptor, the
//!    local database by descriptor from `/`. Then the protected list and
//!    the locks on its one line, `core/archlinux-keyring`.
//! 2. `keyring_offer`, serialized once ([`HashedKeyringOffer::seal`]), then
//!    one wait, bounded like the outcome's, for `keyring_consent`. Its hash
//!    is compared once, and the offer is consumed by the comparison
//!    ([`HashedKeyringOffer::consent`]), whatever its result: a consent is
//!    single-use, and the one [`KeyringStep`](crate::backend::pacman::keyring::KeyringStep)
//!    of a transaction never makes a second offer.
//! 3. The keyring download (cancellable like any download), then the file
//!    checks through the `cache/` descriptor and the `.sig` beside it.
//! 4. `cancellable` false, the install (`-U`) in the transient commit unit
//!    ([`run_unit`]), whose runner plans it again, holds the offer it seals
//!    to the consented line byte for byte ([`HashedKeyringOffer::consent_to_line`]),
//!    checks the file again and runs `-U` under the commit guard, its plan
//!    built only from that consent ([`GuardPlan::of_keyring`]): the
//!    `Packages (1)` pacman lists must be the keyring at the offered
//!    version. Nothing stops this run once started: no app line and no
//!    signal is watched. The runner says how it ended in
//!    `<id>/keyring.json` ([`KeyringEnd`]), read once the runner let go of
//!    `<id>/` ([`end_unit`]). Then, only once the keyring is installed,
//!    `cancellable` true; any other end goes straight to its terminal line.
//!
//! Any failed check, run or install is `keyring_fallback`; a guard that
//! said no is `changed`. Once the guard said yes, pacman may have committed
//! whatever its exit, so an install that did not end cleanly is settled by
//! the local database ([`settle_install`]): the offered keyring is
//! `keyring_changed`, the old one `keyring_fallback`, anything else
//! `keyring_uncertain`. The helper settles the same way when the runner
//! left no readable end. The reason goes to stderr only.

use std::io::{self, Write};
use std::os::fd::AsFd;
use std::path::Path;

use rustix::fs::AtFlags;
use rustix::io::Errno;
use sha2::{Digest, Sha256};

use super::commit::{LOCK_FILE, PACMAN_DIR};
use super::download::{mutation, run_step, unexpected, wait_for_answer, End, Wire};
use super::follow::{end_unit, run_unit, Phases};
use super::local::{LocalDb, LOCAL_DB};
use super::protected::ResolvedPlan;
use super::protocol::{
    to_line, Cancellable, ClientMessage, HelperMessage, KeyringOffer, OfferedKey, OfferedPackage,
    RefusalCode,
};
use super::root::HelperRoot;
use super::run_dir::RunDir;
use super::transaction::{argv_strings, check_plan, Context};
use super::unit::{KeyringEnd, KeyringPlanFile, PlanFile, KEYRING_END_FILE};
use crate::backend::pacman::argv::{Stage, ARCH_KEYRING};
use crate::backend::pacman::keyring::{self, Eligible, Fallback, FallbackReason, KeyringPlan};
#[cfg(doc)]
use crate::backend::pacman::questions::GuardPlan;
use crate::backend::pacman::questions::{parse_download, DownloadOutcome, Exit as RunExit};
use crate::backend::pacman::syncdb::{DbReadError, DbReadKind, LocalIndex};
use crate::backend::pacman::vercmp::vercmp;
use crate::hex::hex;
use crate::ident::TransactionId;
use crate::process::MutationStdin;

/// A [`KeyringPlan`] with the exact bytes of its `keyring_offer` line and
/// their sha256. Only [`seal`](Self::seal) makes one.
#[derive(Debug)]
pub struct HashedKeyringOffer {
    plan: KeyringPlan,
    /// The line, without its newline: what the hash is of.
    line: Vec<u8>,
    /// Lowercase hex.
    sha256: String,
}

/// The person's consent to one offer: only
/// [`HashedKeyringOffer::consent`] makes one, by consuming the offer (and
/// in the runner [`HashedKeyringOffer::consent_to_line`]). Not `Clone`.
#[derive(Debug)]
pub struct KeyringConsent {
    plan: KeyringPlan,
    /// The offer's line, without its newline.
    line: Vec<u8>,
}

impl KeyringConsent {
    /// The plan the person consented to.
    pub fn plan(&self) -> &KeyringPlan {
        &self.plan
    }

    /// The `keyring_offer` line consented to, without its newline.
    pub fn line(&self) -> &[u8] {
        &self.line
    }
}

impl HashedKeyringOffer {
    /// Serializes the offer of `plan` for the transaction `id`, once, and
    /// hashes it: the key, the two exact argvs, the version and the
    /// checksum.
    pub fn seal(plan: KeyringPlan, id: &TransactionId) -> Self {
        let key = plan.key();
        let offer = KeyringOffer {
            id: id.clone(),
            key: OfferedKey {
                id: key.key_id.to_string(),
                uid: key.uid.as_ref().map(ToString::to_string),
            },
            commands: vec![
                argv_strings(&plan.download_step()),
                argv_strings(&plan.install_step()),
            ],
            package: OfferedPackage {
                version: plan.offered().to_string(),
                sha256: plan.sha256_hex(),
            },
        };
        let mut line = to_line(&HelperMessage::KeyringOffer(offer));
        line.pop();
        let sha256 = hex(&Sha256::digest(&line));
        Self { plan, line, sha256 }
    }

    /// The line's bytes, without its newline.
    pub fn line(&self) -> &[u8] {
        &self.line
    }

    /// Writes the line, newline included, and flushes it.
    pub fn send<W: Write>(&self, out: &mut W) -> io::Result<()> {
        out.write_all(&self.line)?;
        out.write_all(b"\n")?;
        out.flush()
    }

    /// The consent, when `hash` is the sha256 of the line exactly as sent.
    /// The offer is consumed either way: there is no second try.
    pub fn consent(self, hash: &str) -> Option<KeyringConsent> {
        (hash == self.sha256).then_some(KeyringConsent {
            plan: self.plan,
            line: self.line,
        })
    }

    /// The commit runner's consent: the offer it sealed from its own plan
    /// must be, byte for byte, the line the helper took the consent to.
    pub fn consent_to_line(self, line: &[u8]) -> Option<KeyringConsent> {
        (line == self.line).then_some(KeyringConsent {
            plan: self.plan,
            line: self.line,
        })
    }
}

/// The pre-step for an [`Eligible`] transaction, as the module says. `Ok`
/// once the keyring is installed: the download step runs again.
pub fn prestep<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    run: &RunDir,
    wire: &mut Wire<'_, F, W>,
    eligible: Eligible,
) -> Result<(), End> {
    let program = ctx.family.program();
    let local = match ctx.root.open_dir(Path::new(LOCAL_DB)) {
        Ok(dir) => LocalIndex::read_with_details_in(dir, Path::new(LOCAL_DB)),
        Err(why) => {
            eprintln!("{program}: the local database: {why}");
            Err(DbReadError::new(LOCAL_DB, DbReadKind::NotOwned))
        }
    };
    let plan = match keyring::plan(eligible, run.sync(), ctx.root.owner(), local) {
        Ok(plan) => plan,
        // The keyring is current and a key is still missing: the keys
        // themselves are repaired, the one attempt of the transaction.
        Err(fallback) if is_current(&fallback.reason) => {
            return super::keyring_repair::prestep(ctx, run, wire, fallback.key);
        }
        Err(fallback) => return Err(fall_back(program, &fallback)),
    };
    let resolved = ResolvedPlan {
        lines: vec![ARCH_KEYRING.repo_pkg()],
        ..ResolvedPlan::default()
    };
    check_plan(
        ctx.family,
        ctx.valid,
        ctx.protected,
        super::policy::read_system(),
        &resolved,
    )
    .map_err(End::Refused)?;

    // Consent, bound to the offer's hash.
    let id = run.id();
    let offer = HashedKeyringOffer::seal(plan, id);
    offer.send(wire.out).map_err(|_| End::Cancelled)?;
    let consent = match wait_for_answer(wire)? {
        ClientMessage::KeyringConsent(answer) => offer
            .consent(&answer.hash)
            .ok_or_else(|| End::code(RefusalCode::Hash))?,
        _ => return Err(unexpected()),
    };
    let plan = consent.plan();

    // The download, then the file through the `cache/` descriptor.
    let download = run_step(
        ctx.exec,
        &mutation(
            Stage::KeyringDownload,
            plan.download_step(),
            id,
            MutationStdin::Null,
        )?,
        wire,
    )?;
    match parse_download(&download.stdout, &download.stderr, download.exit) {
        DownloadOutcome::Clear { .. } if download.exit == RunExit::Code(0) => {}
        other => {
            eprintln!("{program}: the keyring download: {other:?}");
            return Err(keyring_fallback());
        }
    }
    plan.check_file_under(&run.cache(), ctx.root)
        .and_then(|()| plan.write_signature(&run.cache()))
        .map_err(|fallback| fall_back(program, &fallback))?;

    // The install, in the commit unit, not cancellable.
    wire.send(&HelperMessage::Cancellable(Cancellable { value: false }))?;
    let offer = String::from_utf8(consent.line().to_vec())
        .map_err(|_| End::Internal("an offer that is not text".to_string()))?;
    let unit = run_unit(
        ctx.exec,
        run,
        wire,
        &PlanFile::Keyring(KeyringPlanFile { offer }),
        Phases::None,
    );
    // Waits for the runner, whatever `systemd-run` did; `None`: the folder
    // is not this run's anymore, and nothing in it is read.
    let read = end_unit(program, run, |run| {
        run.read_private(KEYRING_END_FILE, KEYRING_END_MAX)
    });
    let status = unit?;
    let end = match read {
        Some(Ok(Some(bytes))) => serde_json::from_slice::<KeyringEnd>(&bytes).ok(),
        Some(Ok(None)) | None => None,
        Some(Err(why)) => {
            eprintln!("{program}: the keyring install's end: {why}");
            None
        }
    };
    let end = end.unwrap_or_else(|| {
        // The unit ran and left no end: whether pacman got its `y` is
        // unknown, so the local database says.
        eprintln!("{program}: the keyring install left no end, the unit {status:?}");
        settle_install(program, ctx.root, plan)
    });
    match end {
        KeyringEnd::Installed => {
            // The download step runs again in `<id>/`, and the commit's
            // runner takes its own shared lock on it.
            if let Err(why) = run.share_again() {
                eprintln!("{program}: the run folder after the keyring install: {why}");
                return Err(End::code(RefusalCode::KeyringChanged));
            }
        }
        KeyringEnd::Changed => return Err(End::code(RefusalCode::Changed)),
        KeyringEnd::KeyringChanged => return Err(End::code(RefusalCode::KeyringChanged)),
        KeyringEnd::KeyringUncertain => return Err(End::code(RefusalCode::KeyringUncertain)),
        KeyringEnd::Fallback => {
            eprintln!("{program}: the keyring install: fallback, the unit {status:?}");
            return Err(keyring_fallback());
        }
    }
    wire.send(&HelperMessage::Cancellable(Cancellable { value: true }))
}

/// How a keyring install that may have committed ended: a `db.lck` still
/// there (or one that cannot be checked) is [`KeyringEnd::KeyringUncertain`]
/// before anything else; then by what the system's local database shows
/// now, read again by descriptor from `/` ([`LocalDb::read`]):
/// `archlinux-keyring` at the offered version is
/// [`KeyringEnd::KeyringChanged`], at the version it was planned against
/// [`KeyringEnd::Fallback`] (pacman stopped before its database changed),
/// and an unreadable database, another version or no entry at all (pacman
/// stopped between removing the old entry and writing the new one) is
/// [`KeyringEnd::KeyringUncertain`]. Never the fallback unless the old
/// version is there.
pub fn settle_install(program: &str, root: &HelperRoot, plan: &KeyringPlan) -> KeyringEnd {
    let name = ARCH_KEYRING
        .name
        .parse()
        .expect("a pinned package is a valid name");
    // The helper waited for the runner to let go of `<id>/`
    // (`end_unit`); when that folder was gone, the runner's end is not
    // proven. A `db.lck` then may be pacman still running, else one left
    // after the runner reaped pacman means pacman was killed. Either way,
    // uncertain. Anything but a lock that is not there is also uncertain.
    match lock_state(root) {
        Ok(false) => {}
        Ok(true) => {
            eprintln!("{program}: the keyring install left {PACMAN_DIR}/{LOCK_FILE}");
            return KeyringEnd::KeyringUncertain;
        }
        Err(why) => {
            eprintln!("{program}: {PACMAN_DIR}/{LOCK_FILE} after the keyring install: {why}");
            return KeyringEnd::KeyringUncertain;
        }
    }
    let local = match LocalDb::read(root) {
        Ok(local) => local,
        Err(why) => {
            eprintln!("{program}: the local database after the keyring install: {why}");
            return KeyringEnd::KeyringUncertain;
        }
    };
    match local.version(&name) {
        Some(version) if version == plan.offered().as_str() => KeyringEnd::KeyringChanged,
        Some(version) if version == plan.installed().as_str() => KeyringEnd::Fallback,
        other => {
            eprintln!(
                "{program}: the keyring after its install: {other:?}, offered {}, was {}",
                plan.offered(),
                plan.installed()
            );
            KeyringEnd::KeyringUncertain
        }
    }
}

/// Whether pacman's `db.lck` is there, asked of the pacman folder's
/// descriptor from `/` ([`HelperRoot::open_dir`]), by `statat` without
/// following a link: an entry of any kind is a lock. Not found is no lock;
/// any other error is the caller's to treat as unknown.
fn lock_state(root: &HelperRoot) -> Result<bool, String> {
    let dir = root
        .open_dir(Path::new(PACMAN_DIR))
        .map_err(|why| why.to_string())?;
    match rustix::fs::statat(&dir, LOCK_FILE, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(errno) => Err(errno.to_string()),
    }
}

/// Whether the plan fell back because the offered keyring is the one
/// installed (`NotNewer` at an equal version): the keyring repair's case.
/// An older offer, and every other reason, stays the fallback.
pub fn is_current(reason: &FallbackReason) -> bool {
    matches!(
        reason,
        FallbackReason::NotNewer { offered, installed }
            if vercmp(offered.as_str(), installed.as_str()).is_eq()
    )
}

/// The most bytes `<id>/keyring.json` holds.
const KEYRING_END_MAX: u64 = 1024;

/// `keyring_fallback`, its reason logged.
pub fn fall_back(program: &str, fallback: &Fallback) -> End {
    eprintln!("{program}: the keyring pre-step: {:?}", fallback.reason);
    keyring_fallback()
}

pub fn keyring_fallback() -> End {
    End::code(RefusalCode::KeyringFallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::pacman::questions::GuardPlan;
    use crate::test_support::keyring::planned;

    fn id() -> TransactionId {
        "0123456789abcdef0123456789abcdef".parse().unwrap()
    }

    /// The offer is the line sent, its hash of exactly those bytes, and it
    /// carries the key, the two exact argvs, the version and the checksum.
    #[test]
    fn the_offer_is_serialized_once_and_hashed_as_sent() {
        let plan = planned();
        let offer = HashedKeyringOffer::seal(plan.clone(), &id());
        let mut sent = Vec::new();
        offer.send(&mut sent).unwrap();
        assert_eq!(&sent[..sent.len() - 1], offer.line());
        let value: serde_json::Value = serde_json::from_slice(offer.line()).unwrap();
        assert_eq!(value["t"], "keyring_offer");
        assert_eq!(value["id"], id().to_string());
        assert_eq!(value["key"]["id"], plan.key().key_id.to_string());
        assert_eq!(value["package"]["version"], plan.offered().to_string());
        assert_eq!(value["package"]["sha256"], plan.sha256_hex());
        assert_eq!(
            value["commands"],
            serde_json::json!([
                argv_strings(&plan.download_step()),
                argv_strings(&plan.install_step())
            ])
        );
        let hash = hex(&Sha256::digest(offer.line()));
        let consent = offer.consent(&hash).unwrap();
        assert_eq!(&sent[..sent.len() - 1], consent.line());
    }

    /// The runner's consent: only the very line the offer was sealed as.
    #[test]
    fn the_runner_consents_only_to_the_same_line() {
        let offer = HashedKeyringOffer::seal(planned(), &id());
        let line = offer.line().to_vec();
        assert!(offer.consent_to_line(&line).is_some());
        let other: TransactionId = "fedcba9876543210fedcba9876543210".parse().unwrap();
        let elsewhere = HashedKeyringOffer::seal(planned(), &other);
        assert!(elsewhere.consent_to_line(&line).is_none());
        let mut longer = line.clone();
        longer.push(b' ');
        assert!(HashedKeyringOffer::seal(planned(), &id())
            .consent_to_line(&longer)
            .is_none());
    }

    /// Only the exact hash consents, and the offer is spent by the try.
    #[test]
    fn only_the_exact_hash_consents_once() {
        let offer = HashedKeyringOffer::seal(planned(), &id());
        let good = hex(&Sha256::digest(offer.line()));
        for wrong in [good.to_uppercase(), format!("{good} "), String::new()] {
            let offer = HashedKeyringOffer::seal(planned(), &id());
            assert!(offer.consent(&wrong).is_none(), "{wrong}");
        }
        let consent = offer.consent(&good).expect("the exact hash consents");
        let listed = format!(
            "Packages (1) {}-{}\n\nTotal Installed Size:  1.00 MiB\n",
            ARCH_KEYRING.name,
            consent.plan().offered()
        );
        assert!(GuardPlan::of_keyring(&consent).is_listed_in(listed.as_bytes()));
        let older = format!("Packages (1) {}-20250101-1\n", ARCH_KEYRING.name);
        assert!(!GuardPlan::of_keyring(&consent).is_listed_in(older.as_bytes()));
    }
}
