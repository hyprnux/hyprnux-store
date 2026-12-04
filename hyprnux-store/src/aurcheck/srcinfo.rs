//! `srcinfo` mode (`docs/privileged-helper.md` section 9.4): a recipe's
//! `.SRCINFO` on stdin, the reviewed one (B5) or `makepkg --printsrcinfo`'s
//! output (B8), read strictly ([`crate::aur_recipe::srcinfo`]: pacman 7.1's
//! keys only, any unknown key refuses, the per-architecture arrays kept)
//! and answered for x86_64 as a [`SrcinfoAnswer`].
//!
//! The checker reads; it judges nothing. Root applies the source rules to
//! the answer, every value parsed again on the way in.

use std::io::Read;

use super::answer::{
    ArchName, Capped, PackageInstall, Relation, SourceAnswer, SrcinfoAnswer, UnsupportedSource,
};
use crate::aur_recipe::source::{Source, SourceKind, Unsupported};
use crate::aur_recipe::srcinfo::{Srcinfo, SRCINFO_MAX_BYTES};
use crate::url::PublicUrl;

/// The only architecture the store builds for (the app's
/// `aur_recipe::BUILD_ARCH`; the checker does not hold that module).
const BUILD_ARCH: &str = "x86_64";

/// Why the input is not a `.SRCINFO` the checker answers for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SrcinfoRefusal {
    #[error("reading stdin")]
    Read,
    #[error("more than {SRCINFO_MAX_BYTES} bytes")]
    TooLarge,
    #[error("not a .SRCINFO: {0}")]
    Srcinfo(#[from] crate::aur_recipe::srcinfo::SrcinfoError),
    /// A value the reader took that the answer's type does not (an
    /// architecture name in upper case, a version or a relation of another
    /// shape), or more of something than the answer holds.
    #[error("not answerable: {0}")]
    Value(&'static str),
}

/// Reads `.SRCINFO` from `input`, at most [`SRCINFO_MAX_BYTES`].
pub fn check_srcinfo<R: Read>(input: R) -> Result<SrcinfoAnswer, SrcinfoRefusal> {
    let mut bytes = Vec::new();
    input
        .take(SRCINFO_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| SrcinfoRefusal::Read)?;
    if bytes.len() > SRCINFO_MAX_BYTES {
        return Err(SrcinfoRefusal::TooLarge);
    }
    answer_of(&Srcinfo::parse(&bytes)?)
}

/// The answer for `srcinfo`, every value in its answer type.
pub fn answer_of(srcinfo: &Srcinfo) -> Result<SrcinfoAnswer, SrcinfoRefusal> {
    let value = SrcinfoRefusal::Value;
    let pkgnames = srcinfo
        .packages
        .iter()
        .map(|package| package.name.clone())
        .collect();
    let arch = srcinfo
        .arch
        .iter()
        .map(|arch| arch.as_str().parse::<ArchName>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| value("architecture"))?;
    let needs = srcinfo
        .build_needs(BUILD_ARCH)
        .iter()
        .map(|(dep, _)| Relation::parse(&dep.to_string()).ok_or(value("relation")))
        .collect::<Result<Vec<_>, _>>()?;
    let sources = srcinfo
        .sources_for(BUILD_ARCH)
        .into_iter()
        .map(source_answer)
        .collect::<Vec<_>>();
    let installs = srcinfo
        .packages
        .iter()
        .filter_map(|package| {
            srcinfo.install_of(package).map(|file| PackageInstall {
                pkgname: package.name.clone(),
                file: file.clone(),
            })
        })
        .collect();
    let answer = SrcinfoAnswer {
        pkgbase: srcinfo.base.clone(),
        version: srcinfo
            .version
            .to_string()
            .parse()
            .map_err(|_| value("version"))?,
        pkgnames: Capped::new(pkgnames).ok_or(value("too many packages"))?,
        arch: Capped::new(arch).ok_or(value("too many architectures"))?,
        sources: Capped::new(sources).ok_or(value("too many sources"))?,
        needs: Capped::new(needs).ok_or(value("too many needs"))?,
        validpgpkeys: !srcinfo.validpgpkeys.is_empty(),
        installs: Capped::new(installs).ok_or(value("too many packages"))?,
    };
    Ok(answer)
}

/// One source as its entry reads.
fn source_answer(source: &Source) -> SourceAnswer {
    let unsupported = |why| SourceAnswer::Unsupported { why };
    match (&source.kind, &source.name) {
        (SourceKind::Local(name), _) => SourceAnswer::Local { name: name.clone() },
        (SourceKind::Https(url), Some(name)) => match PublicUrl::new(url.clone()).ok() {
            Some(url) => SourceAnswer::Https {
                name: name.clone(),
                url,
                sum: source.sums.iter().find_map(|sum| sum.content_sum()),
            },
            None => unsupported(UnsupportedSource::Url),
        },
        (
            SourceKind::Git {
                url,
                reference,
                signed,
            },
            Some(name),
        ) => match PublicUrl::new(url.clone()).ok() {
            Some(url) => SourceAnswer::Git {
                name: name.clone(),
                url,
                fragment: reference.clone(),
                signed: *signed,
            },
            None => unsupported(UnsupportedSource::Url),
        },
        (SourceKind::Https(_) | SourceKind::Git { .. }, None) => {
            unsupported(UnsupportedSource::FileName)
        }
        (SourceKind::Unsupported(why), _) => unsupported(match why {
            Unsupported::Scheme(_) | Unsupported::Vcs { .. } => UnsupportedSource::Scheme,
            Unsupported::Url(_) => UnsupportedSource::Url,
            Unsupported::FileName => UnsupportedSource::FileName,
            Unsupported::Fragment => UnsupportedSource::Fragment,
        }),
    }
}

#[cfg(test)]
mod tests;
