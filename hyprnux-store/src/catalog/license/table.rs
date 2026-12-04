//! The table the classifier reads: what each known license id is called in a
//! card and whether it is free. Small on purpose: a license that is not here
//! is `Unknown`, which is always the safe answer.
//!
//! **Where it comes from.** The ids are those of the SPDX license list that
//! Arch's packages use (`/usr/share/licenses/spdx`, the `%LICENSE%` of the
//! official repositories), kept to the ones in use. *Free* is: approved by the
//! Open Source Initiative, or listed as free by the Free Software Foundation
//! (the "isOsiApproved" and "isFsfLibre" flags of the SPDX list), so the
//! GNU family, the permissive ones, the Creative Commons ones that allow
//! changes and commercial use, and the font and documentation licenses the
//! FSF accepts. A license both bodies leave out stays out, even a harmless
//! looking one: it shows as unknown, never as free. *Non free* is only what
//! the id itself states: the Creative Commons "NonCommercial" and
//! "NoDerivatives" families (by prefix), and the source-available licenses
//! the OSI rejected. A `LicenseRef-*` or `custom` entry is the packager's own
//! text, with no convention to read a verdict from, so it is never here.
//!
//! Ids compare without case, as SPDX says. The legacy names Arch used before
//! it adopted SPDX (`GPL2`, `Apache`, `PerlArtistic`...) are rows too, with
//! the version they stood for; a name that did not pin one (`GPL`, `BSD`) is
//! free whatever the version. Add an id with its source and a test line.

use super::LicenseKind::{self, Free, NonFree};

/// One known license.
pub(super) struct Row {
    pub id: &'static str,
    /// What a card shows.
    pub text: &'static str,
    pub kind: LicenseKind,
}

const fn row(id: &'static str, text: &'static str, kind: LicenseKind) -> Row {
    Row { id, text, kind }
}

pub(super) static LICENSES: &[Row] = &[
    // The GNU licenses. The bare and `+` ids are SPDX's deprecated spellings
    // of `-only` and `-or-later`, still on Arch packages.
    row("GPL-1.0-only", "GPL 1", Free),
    row("GPL-1.0-or-later", "GPL 1+", Free),
    row("GPL-1.0", "GPL 1", Free),
    row("GPL-1.0+", "GPL 1+", Free),
    row("GPL-2.0-only", "GPL 2", Free),
    row("GPL-2.0-or-later", "GPL 2+", Free),
    row("GPL-2.0", "GPL 2", Free),
    row("GPL-2.0+", "GPL 2+", Free),
    row("GPL-3.0-only", "GPL 3", Free),
    row("GPL-3.0-or-later", "GPL 3+", Free),
    row("GPL-3.0", "GPL 3", Free),
    row("GPL-3.0+", "GPL 3+", Free),
    row("LGPL-2.0-only", "LGPL 2", Free),
    row("LGPL-2.0-or-later", "LGPL 2+", Free),
    row("LGPL-2.0", "LGPL 2", Free),
    row("LGPL-2.0+", "LGPL 2+", Free),
    row("LGPL-2.1-only", "LGPL 2.1", Free),
    row("LGPL-2.1-or-later", "LGPL 2.1+", Free),
    row("LGPL-2.1", "LGPL 2.1", Free),
    row("LGPL-2.1+", "LGPL 2.1+", Free),
    row("LGPL-3.0-only", "LGPL 3", Free),
    row("LGPL-3.0-or-later", "LGPL 3+", Free),
    row("LGPL-3.0", "LGPL 3", Free),
    row("LGPL-3.0+", "LGPL 3+", Free),
    row("AGPL-3.0-only", "AGPL 3", Free),
    row("AGPL-3.0-or-later", "AGPL 3+", Free),
    row("AGPL-3.0", "AGPL 3", Free),
    row("AGPL-3.0+", "AGPL 3+", Free),
    row("GFDL-1.1-only", "GFDL 1.1", Free),
    row("GFDL-1.1-or-later", "GFDL 1.1+", Free),
    row("GFDL-1.2-only", "GFDL 1.2", Free),
    row("GFDL-1.2-or-later", "GFDL 1.2+", Free),
    row("GFDL-1.3-only", "GFDL 1.3", Free),
    row("GFDL-1.3-or-later", "GFDL 1.3+", Free),
    row("GFDL-1.3", "GFDL 1.3", Free),
    // The others, by id.
    row("0BSD", "0BSD", Free),
    row("AFL-2.0", "AFL 2.0", Free),
    row("AFL-2.1", "AFL 2.1", Free),
    row("AFL-3.0", "AFL 3.0", Free),
    row("Apache-2.0", "Apache 2.0", Free),
    row("APSL-2.0", "APSL 2.0", Free),
    row("Artistic-1.0", "Artistic 1.0", Free),
    row("Artistic-1.0-Perl", "Artistic 1.0 (Perl)", Free),
    row("Artistic-2.0", "Artistic 2.0", Free),
    row("BlueOak-1.0.0", "Blue Oak 1.0", Free),
    row("BSD-1-Clause", "BSD 1-Clause", Free),
    row("BSD-2-Clause", "BSD 2-Clause", Free),
    row("BSD-2-Clause-Patent", "BSD 2-Clause + Patent", Free),
    row("BSD-3-Clause", "BSD 3-Clause", Free),
    row("BSD-3-Clause-LBNL", "BSD 3-Clause (LBNL)", Free),
    row("BSD-4-Clause", "BSD 4-Clause", Free),
    row("BSL-1.0", "Boost 1.0", Free),
    row("CC0-1.0", "CC0 1.0", Free),
    row("CC-BY-3.0", "CC BY 3.0", Free),
    row("CC-BY-4.0", "CC BY 4.0", Free),
    row("CC-BY-SA-3.0", "CC BY-SA 3.0", Free),
    row("CC-BY-SA-4.0", "CC BY-SA 4.0", Free),
    row("CDDL-1.0", "CDDL 1.0", Free),
    row("CDDL-1.1", "CDDL 1.1", Free),
    row("CECILL-2.1", "CeCILL 2.1", Free),
    row("CECILL-B", "CeCILL-B", Free),
    row("CECILL-C", "CeCILL-C", Free),
    row("CPL-1.0", "CPL 1.0", Free),
    row("EPL-1.0", "EPL 1.0", Free),
    row("EPL-2.0", "EPL 2.0", Free),
    row("EUPL-1.1", "EUPL 1.1", Free),
    row("EUPL-1.2", "EUPL 1.2", Free),
    row("FSFAP", "FSFAP", Free),
    row("FTL", "FreeType", Free),
    row("HPND", "HPND", Free),
    row("ICU", "ICU", Free),
    row("IJG", "IJG", Free),
    row("IPL-1.0", "IPL 1.0", Free),
    row("ISC", "ISC", Free),
    row("LPPL-1.3c", "LPPL 1.3c", Free),
    row("MIT", "MIT", Free),
    row("MIT-0", "MIT-0", Free),
    row("MPL-1.1", "MPL 1.1", Free),
    row("MPL-2.0", "MPL 2.0", Free),
    row("MS-PL", "MS-PL", Free),
    row("MS-RL", "MS-RL", Free),
    row("MulanPSL-2.0", "Mulan PSL 2", Free),
    row("NCSA", "NCSA", Free),
    row("NTP", "NTP", Free),
    row("OFL-1.1", "OFL 1.1", Free),
    // The same text with the Reserved Font Name clause used or not.
    row("OFL-1.1-RFN", "OFL 1.1", Free),
    row("OFL-1.1-no-RFN", "OFL 1.1", Free),
    row("OpenSSL", "OpenSSL", Free),
    row("OSL-3.0", "OSL 3.0", Free),
    row("PHP-3.01", "PHP 3.01", Free),
    row("PostgreSQL", "PostgreSQL", Free),
    row("PSF-2.0", "PSF 2.0", Free),
    row("Python-2.0", "Python 2.0", Free),
    row("Ruby", "Ruby", Free),
    row("SGI-B-2.0", "SGI B 2.0", Free),
    row("Sleepycat", "Sleepycat", Free),
    row("SMLNJ", "SML/NJ", Free),
    row("Ubuntu-font-1.0", "Ubuntu Font 1.0", Free),
    row("Unicode-3.0", "Unicode 3.0", Free),
    row("Unicode-DFS-2016", "Unicode DFS 2016", Free),
    row("Unlicense", "Unlicense", Free),
    row("UPL-1.0", "UPL 1.0", Free),
    row("Vim", "Vim", Free),
    row("W3C", "W3C", Free),
    row("WTFPL", "WTFPL", Free),
    row("X11", "X11", Free),
    row("Zlib", "zlib", Free),
    row("ZPL-2.1", "ZPL 2.1", Free),
    // Arch's names from before SPDX (the repositories still hold some).
    row("GPL", "GPL", Free),
    row("GPL2", "GPL 2", Free),
    row("GPL3", "GPL 3", Free),
    row("LGPL", "LGPL", Free),
    row("LGPL2.1", "LGPL 2.1", Free),
    row("LGPL2_1", "LGPL 2.1", Free),
    row("LGPL3", "LGPL 3", Free),
    row("AGPL", "AGPL", Free),
    row("AGPL3", "AGPL 3", Free),
    row("FDL", "GFDL", Free),
    row("Apache", "Apache 2.0", Free),
    row("Apache2", "Apache 2.0", Free),
    row("BSD", "BSD", Free),
    row("BSD2", "BSD 2-Clause", Free),
    row("Boost", "Boost 1.0", Free),
    row("EPL", "EPL", Free),
    row("MPL", "MPL", Free),
    row("MPL2", "MPL 2.0", Free),
    row("OFL", "OFL", Free),
    row("PerlArtistic", "Artistic 1.0 (Perl)", Free),
    row("Artistic2.0", "Artistic 2.0", Free),
    row("PHP", "PHP", Free),
    row("PSF", "PSF", Free),
    // What the id itself states is not free: source-available licenses the
    // OSI rejected. The Creative Commons NonCommercial and NoDerivatives
    // families are matched by prefix (`NON_FREE_PREFIXES`).
    row("BUSL-1.1", "BSL 1.1", NonFree),
    row("SSPL-1.0", "SSPL 1.0", NonFree),
    row("Elastic-2.0", "Elastic 2.0", NonFree),
    row("Commons-Clause", "Commons Clause", NonFree),
];

/// SPDX ids that start like these are not free whatever follows (every
/// version and variant of CC BY-NC, BY-NC-SA, BY-NC-ND and BY-ND). Lower case.
pub(super) const NON_FREE_PREFIXES: &[&str] = &["cc-by-nc", "cc-by-nd"];

/// The exceptions a `WITH` may name. Each only adds permissions to the
/// license before it, so a free license stays free; one that is not here
/// (or a `LicenseRef-*`) leaves the whole unknown.
pub(super) const EXCEPTIONS: &[&str] = &[
    "Autoconf-exception-2.0",
    "Autoconf-exception-3.0",
    "Autoconf-exception-generic-3.0",
    "Bison-exception-2.2",
    "Classpath-exception-2.0",
    "FLTK-exception",
    "Font-exception-2.0",
    "GCC-exception-2.0",
    "GCC-exception-3.1",
    "GPL-3.0-linking-exception",
    "LGPL-3.0-linking-exception",
    "Libtool-exception",
    "Linux-syscall-note",
    "LLVM-exception",
    "PCRE2-exception",
    "Qt-GPL-exception-1.0",
];
