//! The package's signature: the very check of a refreshed database
//! ([`verify_sealed`], `sigcheck`: one `gpgv` run whose status lines are
//! read as a whitelist, the primary key in a `*-trusted` list, neither key
//! in a `*-revoked` one), applied to the sealed package and its decoded
//! `%PGPSIG%`. The seals are read back before the extraction
//! ([`Sealed::is_sealed`](crate::backend::pacman::sigcheck::Sealed::is_sealed)).

use crate::backend::pacman::sigcheck::{verify_sealed, DbSigFault, Sealed, SignedBy};
use crate::helper::root::HelperRoot;
use crate::process::Exec;

/// Why the signature is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureFault {
    /// gpgv did not say exactly one good signature, could not run, or the
    /// key lists could not be read or trust nothing.
    Signature,
    /// A good signature by a key whose primary is in no trusted list.
    UntrustedKey,
    /// A good signature by a key pacman revoked.
    RevokedKey,
}

/// Checks `signature` over `data` against the key lists under `trust`.
pub fn verify(
    exec: &Exec,
    data: &Sealed,
    signature: &Sealed,
    trust: &HelperRoot,
    now: u64,
) -> Result<SignedBy, SignatureFault> {
    verify_sealed(exec, data, signature, trust, now).map_err(|fault| match fault {
        DbSigFault::Untrusted => SignatureFault::UntrustedKey,
        DbSigFault::Revoked => SignatureFault::RevokedKey,
        DbSigFault::Missing | DbSigFault::Bad | DbSigFault::Unavailable => {
            SignatureFault::Signature
        }
    })
}
