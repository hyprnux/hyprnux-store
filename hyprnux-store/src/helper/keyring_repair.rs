//! The keyring repair as the helper and the commit runner run it
//! (`docs/privileged-helper.md` section 7, step 4b; design:
//! `docs/architecture.md` section 2a). The download step stopped on a
//! missing key, the first time in the transaction, while
//! `archlinux-keyring` is already current: a newer keyring cannot help, so
//! the system's keys are reloaded from the installed key packages, after
//! the person's consent. The checks are the library's
//! (`backend::pacman::keyring::repair`); the root runs are the fixed
//! [`ROOT_CALLS`](crate::process::ROOT_CALLS), never one with a value read
//! here in its argv.
//!
//! 1. The plan ([`plan`]): both key packages installed (the local
//!    database, by descriptor from `/`); pacman's keyring set up, never
//!    `--init` ([`check_initialised`]); `pacman -Qkk` of both packages
//!    exit 0 (their files are what the packages hold); their three files
//!    each read by root by descriptor and parsed ([`read_key_files`]);
//!    each `.gpg` listed by `gpg --show-keys` in a throwaway folder of the
//!    run, and every trusted fingerprint a primary key there. A subkey or
//!    an absent key stops it before anything is offered: the populate
//!    would sign it.
//! 2. `keyring_repair_offer`, serialized once ([`HashedRepairOffer::seal`]),
//!    then one wait for `keyring_consent`, its hash compared once.
//! 3. `cancellable` false, then the transient commit unit ([`run_unit`]),
//!    whose runner ([`run_repair`]) takes `db.lck` by an exclusive create,
//!    plans again from what it reads itself (its own throwaway folder),
//!    must seal the very line consented to (else `changed`), runs
//!    `pacman-key --populate archlinux hyprnux` within its bounds, then the
//!    check `hyprnux-keyring` ships for each key package (exit 0 and
//!    nothing on stdout), and lets go of `db.lck`. It writes how it ended
//!    in `<id>/keyring.json` ([`KeyringRepairEnd`]).
//! 4. Repaired: `cancellable` true and the download step runs again; a
//!    second key refusal is the plain fallback (one attempt per
//!    transaction). Any other end goes straight to its terminal line.
//!
//! Before the populate nothing changed: a missing package or keyring is
//! `keyring_fallback`, a file or listing that fails a check
//! `keyring_files`. From the populate on the keys may have changed: a
//! populate that failed, ran too long or printed too much, and a check that
//! still finds a problem, are `keyring_uncertain`, never the fallback. The
//! reason goes to stderr only.

use std::io::{self, Write};
use std::os::fd::AsFd;
use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::commit::{DbLock, Ended, PACMAN_DIR, PROGRAM as RUNNER};
use super::download::{unexpected, wait_for_answer, End, Wire};
use super::exit::Exit;
use super::follow::{end_unit, run_unit, Phases};
use super::keyring::keyring_fallback;
use super::local::LocalDb;
use super::protected::ResolvedPlan;
use super::protocol::{
    self, to_line, Cancellable, ClientMessage, HelperMessage, KeyringRepairOffer, OfferedKey,
    OfferedKeyFiles, OfferedKeyring, RefusalCode,
};
use super::root::HelperRoot;
use super::run_dir::RunDir;
use super::transaction::{check_plan, Context};
use super::unit::{KeyringRepairEnd, KeyringRepairPlanFile, PlanFile, KEYRING_END_FILE};
use crate::backend::pacman::argv::ARCH_KEYRING;
use crate::backend::pacman::keyring::repair::{
    check_initialised, check_passed, check_primaries, primary_fingerprints, read_key_files,
    KeyFiles, KeyringName, RepairProblem,
};
use crate::backend::pacman::keyring::MissingKey;
use crate::backend::pacman::questions::ShownText;
use crate::hex::hex;
use crate::ident::{PackageName, TransactionId};
use crate::process::{
    Exec, GpgHomeLeaf, RootCall, KEYRING_FILES_CHECK, POPULATE_ARCHLINUX_HYPRNUX,
};

/// One installed key package, checked: its files and its version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedKeyring {
    pub files: KeyFiles,
    pub version: String,
}

/// The repair, checked and ready for consent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairPlan {
    key: MissingKey,
    keyrings: Vec<PlannedKeyring>,
}

impl RepairPlan {
    fn names(&self) -> Vec<KeyringName> {
        self.keyrings
            .iter()
            .map(|keyring| keyring.files.name)
            .collect()
    }

    /// The populate: always the one constant, both key packages (the
    /// plan requires both installed).
    pub fn populate(&self) -> RootCall {
        POPULATE_ARCHLINUX_HYPRNUX
    }

    fn offer(&self, id: &TransactionId) -> KeyringRepairOffer {
        let populate = self
            .populate()
            .argv(None)
            .expect("a populate names no GnuPG folder");
        KeyringRepairOffer {
            id: id.clone(),
            key: OfferedKey {
                id: self.key.key_id.to_string(),
                uid: self.key.uid.as_ref().map(ToString::to_string),
            },
            keyrings: self
                .keyrings
                .iter()
                .map(|keyring| OfferedKeyring {
                    name: keyring.files.name,
                    package: keyring.files.name.package().to_string(),
                    version: keyring.version.clone(),
                    files: OfferedKeyFiles {
                        gpg: keyring.files.gpg.clone(),
                        trusted: keyring.files.trusted_sha256.clone(),
                        revoked: keyring.files.revoked_sha256.clone(),
                    },
                    trusted: keyring
                        .files
                        .trusted
                        .iter()
                        .map(|fpr| fpr.as_str().to_string())
                        .collect(),
                })
                .collect(),
            commands: vec![populate],
        }
    }
}

/// Plans the repair, as the module says, in the run's throwaway folder
/// `leaf`. Every problem stops it.
pub fn plan(
    root: &HelperRoot,
    exec: &Exec,
    run: &RunDir,
    leaf: GpgHomeLeaf,
    key: MissingKey,
) -> Result<RepairPlan, RepairProblem> {
    let local = LocalDb::read(root).map_err(|why| RepairProblem::LocalDb(why.to_string()))?;
    let mut versions = Vec::with_capacity(KeyringName::ALL.len());
    for name in KeyringName::ALL {
        let package: PackageName = name
            .package()
            .parse()
            .expect("a key package's name is a valid name");
        let version = local
            .version(&package)
            .ok_or(RepairProblem::NotInstalled(name))?;
        versions.push((name, version.to_string()));
    }
    check_initialised(root)?;
    let checked = exec
        .run_root(&KEYRING_FILES_CHECK, None, None)
        .map_err(|why| RepairProblem::PackageCheck(why.to_string()))?;
    if !checked.status.is_success() {
        return Err(RepairProblem::PackageCheck(format!(
            "pacman -Qkk: {:?}",
            checked.status
        )));
    }
    let home = run
        .make_gpg_home(leaf)
        .map_err(|why| RepairProblem::Listing(why.to_string()))?;
    let mut keyrings = Vec::with_capacity(versions.len());
    for (name, version) in versions {
        let files = read_key_files(root, name)?;
        let listing = exec
            .run_root(&name.show_call(), Some(&home), None)
            .map_err(|why| RepairProblem::Listing(why.to_string()))?;
        if !listing.status.is_success() {
            return Err(RepairProblem::Listing(format!(
                "gpg --show-keys {}: {:?}",
                name.as_str(),
                listing.status
            )));
        }
        check_primaries(&files.trusted, &primary_fingerprints(&listing.stdout)?)?;
        keyrings.push(PlannedKeyring { files, version });
    }
    Ok(RepairPlan { key, keyrings })
}

/// A [`RepairPlan`] with the exact bytes of its `keyring_repair_offer` line
/// and their sha256. Only [`seal`](Self::seal) makes one.
#[derive(Debug)]
pub struct HashedRepairOffer {
    plan: RepairPlan,
    /// The line, without its newline: what the hash is of.
    line: Vec<u8>,
    /// Lowercase hex.
    sha256: String,
}

/// The person's consent to one repair offer: only
/// [`HashedRepairOffer::consent`] and [`HashedRepairOffer::consent_to_line`]
/// make one, by consuming the offer. Not `Clone`.
#[derive(Debug)]
pub struct RepairConsent {
    plan: RepairPlan,
    line: Vec<u8>,
}

impl RepairConsent {
    pub fn plan(&self) -> &RepairPlan {
        &self.plan
    }

    pub fn line(&self) -> &[u8] {
        &self.line
    }
}

impl HashedRepairOffer {
    /// Serializes the offer of `plan` for the transaction `id`, once, and
    /// hashes it: the key, each key package's version, file checksums and
    /// trusted primary keys, and the one populate.
    pub fn seal(plan: RepairPlan, id: &TransactionId) -> Self {
        let mut line = to_line(&HelperMessage::KeyringRepairOffer(plan.offer(id)));
        line.pop();
        let sha256 = hex(&Sha256::digest(&line));
        Self { plan, line, sha256 }
    }

    /// Writes the line, newline included, and flushes it.
    pub fn send<W: Write>(&self, out: &mut W) -> io::Result<()> {
        out.write_all(&self.line)?;
        out.write_all(b"\n")?;
        out.flush()
    }

    /// The consent, when `hash` is the sha256 of the line exactly as sent.
    /// The offer is consumed either way.
    pub fn consent(self, hash: &str) -> Option<RepairConsent> {
        (hash == self.sha256).then_some(RepairConsent {
            plan: self.plan,
            line: self.line,
        })
    }

    /// The runner's consent: the offer it sealed from its own plan must be,
    /// byte for byte, the line the helper took the consent to.
    pub fn consent_to_line(self, line: &[u8]) -> Option<RepairConsent> {
        (line == self.line).then_some(RepairConsent {
            plan: self.plan,
            line: self.line,
        })
    }
}

/// The code of a problem found before the populate: `keyring_files` for
/// a key file or listing, else `keyring_fallback`. The reason is logged.
fn refuse(program: &str, problem: &RepairProblem) -> End {
    eprintln!("{program}: the keyring repair: {problem:?}");
    if problem.is_key_files() {
        End::code(RefusalCode::KeyringFiles)
    } else {
        keyring_fallback()
    }
}

/// The most bytes `<id>/keyring.json` holds.
const REPAIR_END_MAX: u64 = 1024;

/// The repair for a transaction whose download stopped on `key` while the
/// keyring is current, as the module says. `Ok` once the keys are
/// repaired: the download step runs again.
pub fn prestep<F: AsFd, W: Write>(
    ctx: &Context<'_>,
    run: &RunDir,
    wire: &mut Wire<'_, F, W>,
    key: MissingKey,
) -> Result<(), End> {
    let program = ctx.family.program();
    let plan = plan(ctx.root, ctx.exec, run, GpgHomeLeaf::Helper, key)
        .map_err(|problem| refuse(program, &problem))?;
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
    let offer = HashedRepairOffer::seal(plan, run.id());
    offer.send(wire.out).map_err(|_| End::Cancelled)?;
    let consent = match wait_for_answer(wire)? {
        ClientMessage::KeyringConsent(answer) => offer
            .consent(&answer.hash)
            .ok_or_else(|| End::code(RefusalCode::Hash))?,
        _ => return Err(unexpected()),
    };

    // The repair, in the commit unit, not cancellable.
    wire.send(&HelperMessage::Cancellable(Cancellable { value: false }))?;
    let offer = String::from_utf8(consent.line().to_vec())
        .map_err(|_| End::Internal("an offer that is not text".to_string()))?;
    let unit = run_unit(
        ctx.exec,
        run,
        wire,
        &PlanFile::KeyringRepair(KeyringRepairPlanFile { offer }),
        Phases::None,
    );
    let read = end_unit(program, run, |run| {
        run.read_private(KEYRING_END_FILE, REPAIR_END_MAX)
    });
    let status = unit?;
    let end = match read {
        Some(Ok(Some(bytes))) => serde_json::from_slice::<KeyringRepairEnd>(&bytes).ok(),
        Some(Ok(None)) | None => None,
        Some(Err(why)) => {
            eprintln!("{program}: the keyring repair's end: {why}");
            None
        }
    };
    // No end: whether the populate ran is unknown.
    let end = end.unwrap_or_else(|| {
        eprintln!("{program}: the keyring repair left no end, the unit {status:?}");
        KeyringRepairEnd::KeyringUncertain
    });
    match end {
        KeyringRepairEnd::Repaired => {
            if let Err(why) = run.share_again() {
                eprintln!("{program}: the run folder after the keyring repair: {why}");
                return Err(End::code(RefusalCode::KeyringChanged));
            }
        }
        KeyringRepairEnd::Changed => return Err(End::code(RefusalCode::Changed)),
        KeyringRepairEnd::Locked => return Err(End::code(RefusalCode::Locked)),
        KeyringRepairEnd::KeyringFiles => return Err(End::code(RefusalCode::KeyringFiles)),
        KeyringRepairEnd::KeyringUncertain => return Err(End::code(RefusalCode::KeyringUncertain)),
        KeyringRepairEnd::Fallback => return Err(keyring_fallback()),
    }
    wire.send(&HelperMessage::Cancellable(Cancellable { value: true }))
}

/// The commit runner's repair, as the module says: writes its end to
/// `<id>/keyring.json` and gives the exit. `inactivity` is the runner's
/// watchdog, which may only shorten the populate's own.
pub fn run_repair(
    root: &HelperRoot,
    exec: &Exec,
    run: &RunDir,
    plan: &KeyringRepairPlanFile,
    inactivity: Duration,
) -> Exit {
    let end = repair_end(root, exec, run, plan, inactivity);
    let bytes = serde_json::to_vec(&end).expect("a repair end always serializes");
    if let Err(why) = run.write_private(KEYRING_END_FILE, &bytes) {
        eprintln!("{RUNNER}: {KEYRING_END_FILE}: {why}");
        return Exit::Internal;
    }
    match end {
        KeyringRepairEnd::Repaired => Exit::Done,
        KeyringRepairEnd::Changed => Exit::for_refusal(RefusalCode::Changed),
        KeyringRepairEnd::Locked => Exit::for_refusal(RefusalCode::Locked),
        KeyringRepairEnd::KeyringFiles => Exit::for_refusal(RefusalCode::KeyringFiles),
        KeyringRepairEnd::KeyringUncertain => Exit::for_refusal(RefusalCode::KeyringUncertain),
        KeyringRepairEnd::Fallback => Exit::for_refusal(RefusalCode::KeyringFallback),
    }
}

fn repair_end(
    root: &HelperRoot,
    exec: &Exec,
    run: &RunDir,
    plan: &KeyringRepairPlanFile,
    inactivity: Duration,
) -> KeyringRepairEnd {
    let id = run.id();
    let line = plan.offer.as_bytes();
    let offer = match protocol::parse::<HelperMessage>(line) {
        Ok(HelperMessage::KeyringRepairOffer(offer)) if offer.id == *id => offer,
        _ => {
            eprintln!("{RUNNER}: the plan's offer is not this transaction's");
            return KeyringRepairEnd::Fallback;
        }
    };
    let key = MissingKey {
        key_id: ShownText::new(&offer.key.id),
        uid: offer.key.uid.as_deref().map(ShownText::new),
    };

    // `db.lck` first: no pacman runs while the keys are checked again and
    // reloaded.
    let pacman_dir = match root.open_dir(Path::new(PACMAN_DIR)) {
        Ok(dir) => dir,
        Err(why) => {
            eprintln!("{RUNNER}: {PACMAN_DIR}: {why}");
            return KeyringRepairEnd::Fallback;
        }
    };
    let lock = match DbLock::take(&pacman_dir) {
        Ok(lock) => lock,
        Err(Ended::Refused(refusal)) if refusal.code == RefusalCode::Locked => {
            return KeyringRepairEnd::Locked
        }
        Err(ended) => {
            eprintln!("{RUNNER}: the lock: {ended:?}");
            return KeyringRepairEnd::Fallback;
        }
    };
    let planned = match self::plan(root, exec, run, GpgHomeLeaf::Runner, key) {
        Ok(planned) => planned,
        Err(problem) => {
            eprintln!("{RUNNER}: the keyring repair: {problem:?}");
            return if problem.is_key_files() {
                KeyringRepairEnd::KeyringFiles
            } else {
                KeyringRepairEnd::Fallback
            };
        }
    };
    let Some(consent) = HashedRepairOffer::seal(planned, id).consent_to_line(line) else {
        // What the runner reads now is not what was offered.
        return KeyringRepairEnd::Changed;
    };

    // From here the keys may change.
    match exec.run_root(&consent.plan().populate(), None, Some(inactivity)) {
        Ok(ran) if ran.status.is_success() => {}
        Ok(ran) => {
            eprintln!("{RUNNER}: the populate: {:?}", ran.status);
            return KeyringRepairEnd::KeyringUncertain;
        }
        Err(why) => {
            eprintln!("{RUNNER}: the populate: {why}");
            return KeyringRepairEnd::KeyringUncertain;
        }
    }
    for name in consent.plan().names() {
        match exec.run_root(&name.check_call(), None, None) {
            Ok(ran) if check_passed(&ran) => {}
            Ok(ran) => {
                eprintln!(
                    "{RUNNER}: the check of {} after the populate: {:?}, {} bytes of findings",
                    name.as_str(),
                    ran.status,
                    ran.stdout.len()
                );
                return KeyringRepairEnd::KeyringUncertain;
            }
            Err(why) => {
                eprintln!(
                    "{RUNNER}: the check of {} after the populate: {why}",
                    name.as_str()
                );
                return KeyringRepairEnd::KeyringUncertain;
            }
        }
    }
    if let Err(why) = lock.release() {
        eprintln!("{RUNNER}: {why}");
        return KeyringRepairEnd::KeyringUncertain;
    }
    KeyringRepairEnd::Repaired
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::pacman::keyring::repair::Fingerprint;
    use crate::process::PACMAN_KEY_ARGVS;

    fn keyring(name: KeyringName, fpr: &str) -> PlannedKeyring {
        PlannedKeyring {
            files: KeyFiles {
                name,
                gpg: "aa".repeat(32),
                trusted_sha256: "bb".repeat(32),
                revoked_sha256: "cc".repeat(32),
                trusted: vec![Fingerprint::parse(fpr.as_bytes()).unwrap()],
            },
            version: "20260101-1".into(),
        }
    }

    /// A key whose id is a trusted fingerprint's end and whose uid holds
    /// options and a fingerprint.
    fn hostile(keyrings: Vec<PlannedKeyring>) -> RepairPlan {
        RepairPlan {
            key: MissingKey {
                key_id: ShownText::new("3DA59F85B9821E2C"),
                uid: Some(ShownText::new(
                    "--recv-keys BF3FA18AE63F226028A83A2E3DA59F85B9821E2C --init",
                )),
            },
            keyrings,
        }
    }

    fn id() -> TransactionId {
        "0123456789abcdef0123456789abcdef".parse().unwrap()
    }

    /// The offer's command is the one constant populate, whatever the key
    /// and the files say: nothing read reaches it.
    #[test]
    fn the_offers_command_is_a_constant_whatever_the_key() {
        let fpr = "BF3FA18AE63F226028A83A2E3DA59F85B9821E2C";
        let both = hostile(vec![
            keyring(KeyringName::Archlinux, fpr),
            keyring(KeyringName::Hyprnux, fpr),
        ]);
        let arch = hostile(vec![keyring(KeyringName::Archlinux, fpr)]);
        for plan in [both, arch] {
            let argv = PACMAN_KEY_ARGVS[0];
            let offer = plan.offer(&id());
            let expected: Vec<String> = argv.iter().map(ToString::to_string).collect();
            assert_eq!(offer.commands, [expected]);
            assert_eq!(offer.key.id, "3DA59F85B9821E2C");
        }
    }

    /// The consent is the sha256 of the exact line, compared once (the
    /// offer is consumed); the runner's is the very line, byte for byte.
    #[test]
    fn the_consent_is_bound_to_the_exact_line() {
        let fpr = "BF3FA18AE63F226028A83A2E3DA59F85B9821E2C";
        let plan = || hostile(vec![keyring(KeyringName::Hyprnux, fpr)]);
        let offer = HashedRepairOffer::seal(plan(), &id());
        let mut sent = Vec::new();
        offer.send(&mut sent).unwrap();
        assert_eq!(sent.pop(), Some(b'\n'));
        let hash = hex(&Sha256::digest(&sent));
        assert!(HashedRepairOffer::seal(plan(), &id())
            .consent(&"0".repeat(64))
            .is_none());
        let consent = offer.consent(&hash).unwrap();
        assert_eq!(consent.line(), &sent[..]);
        assert!(HashedRepairOffer::seal(plan(), &id())
            .consent_to_line(&sent)
            .is_some());
        let mut other = plan();
        other.keyrings[0].version = "20260102-1".into();
        assert!(HashedRepairOffer::seal(other, &id())
            .consent_to_line(&sent)
            .is_none());
    }
}
