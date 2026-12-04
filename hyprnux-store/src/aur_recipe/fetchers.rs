//! The toolchains with their own downloader a recipe names (`fetchers`,
//! MUST d of `docs/privileged-helper.md` 9.0c): with the network ticked,
//! each pulls in dependencies nobody reviewed, so the opt-in adds its line
//! to the warning.
//!
//! A fetcher is named when a need of the build ([`Srcinfo::build_needs`]:
//! `depends` of the base and of every package, and `makedepends`) is one of
//! [`Fetcher::ALL`] by its package name, whatever its version.

use super::srcinfo::Srcinfo;
pub use crate::helper::aur::protocol::Fetcher;

/// The package name each fetcher is detected by.
pub const fn package_name(fetcher: Fetcher) -> &'static str {
    match fetcher {
        Fetcher::Cargo => "cargo",
        Fetcher::Rust => "rust",
        Fetcher::Rustup => "rustup",
        Fetcher::Go => "go",
        Fetcher::Nodejs => "nodejs",
        Fetcher::Npm => "npm",
        Fetcher::Yarn => "yarn",
        Fetcher::Pnpm => "pnpm",
        Fetcher::Bun => "bun",
    }
}

/// The fetchers `srcinfo` needs on `arch`, each once, in [`Fetcher::ALL`]'s
/// order.
pub fn fetchers(srcinfo: &Srcinfo, arch: &str) -> Vec<Fetcher> {
    let needs = srcinfo.build_needs(arch);
    Fetcher::ALL
        .into_iter()
        .filter(|fetcher| {
            needs
                .iter()
                .any(|(dep, _)| dep.name.as_str() == package_name(*fetcher))
        })
        .collect()
}
