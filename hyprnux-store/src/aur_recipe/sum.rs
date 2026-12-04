//! The checksums of a source: one typed, fixed-length value per algorithm.
//!
//! Every digest is a newtype over a byte array of its algorithm's length
//! ([`Sha512Sum`] is 64 bytes; sha256 is the crate's [`Sha256Hex`]), read only from lowercase hex of exactly
//! twice that length: makepkg compares with its tools' lowercase output, so
//! upper case would never match and is refused here. `ck` is the decimal CRC
//! of `cksum` ([`CkSum`]). `SKIP` is its own case, never a digest.

use std::fmt;
use std::str::FromStr;

use crate::ident::{Sha256Hex, SourceSum, SourceSumAlgo};

/// The checksum arrays makepkg knows (`known_hash_algos`), each a
/// `<name>sums` key of `.SRCINFO`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SumAlgo {
    Ck,
    Md5,
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
    B2,
}

impl SumAlgo {
    pub const ALL: [Self; 8] = [
        Self::Ck,
        Self::Md5,
        Self::Sha1,
        Self::Sha224,
        Self::Sha256,
        Self::Sha384,
        Self::Sha512,
        Self::B2,
    ];

    /// The algorithm's name, as in `<name>sums`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ck => "ck",
            Self::Md5 => "md5",
            Self::Sha1 => "sha1",
            Self::Sha224 => "sha224",
            Self::Sha256 => "sha256",
            Self::Sha384 => "sha384",
            Self::Sha512 => "sha512",
            Self::B2 => "b2",
        }
    }

    /// The `.SRCINFO` key: `sha256sums`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Ck => "cksums",
            Self::Md5 => "md5sums",
            Self::Sha1 => "sha1sums",
            Self::Sha224 => "sha224sums",
            Self::Sha256 => "sha256sums",
            Self::Sha384 => "sha384sums",
            Self::Sha512 => "sha512sums",
            Self::B2 => "b2sums",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|algo| algo.key() == key)
    }

    /// The sums that pin a download (section 9.4): sha256, sha512 and b2.
    /// The others are weak (`ck`, md5, sha1) or outside that list (sha224,
    /// sha384), and never pin a source alone.
    pub const fn pins_content(self) -> bool {
        matches!(self, Self::Sha256 | Self::Sha512 | Self::B2)
    }
}

/// The protocol's name of a pinning algorithm, as a recipe's.
impl From<SourceSumAlgo> for SumAlgo {
    fn from(algo: SourceSumAlgo) -> Self {
        match algo {
            SourceSumAlgo::Sha256 => Self::Sha256,
            SourceSumAlgo::Sha512 => Self::Sha512,
            SourceSumAlgo::B2 => Self::B2,
        }
    }
}

/// A value that is not of its algorithm's shape (wrong length, not
/// lowercase hex, not a 32-bit decimal for `ck`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a well-formed {} checksum", .algo.name())]
pub struct SumError {
    pub algo: SumAlgo,
}

macro_rules! digest {
    ($(#[$doc:meta])* $name:ident, $algo:ident, $bytes:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        pub struct $name([u8; $bytes]);

        // The fetcher's API: not every digest's accessors have a caller.
        #[allow(dead_code)]
        impl $name {
            pub const ALGO: SumAlgo = SumAlgo::$algo;
            /// The digest's length in bytes.
            pub const LEN: usize = $bytes;

            pub fn as_bytes(&self) -> &[u8; $bytes] {
                &self.0
            }

            pub fn to_hex(self) -> String {
                crate::hex::hex(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = SumError;

            fn from_str(text: &str) -> Result<Self, SumError> {
                let mut bytes = [0u8; $bytes];
                if crate::hex::fill_lower_hex(text, &mut bytes) {
                    Ok(Self(bytes))
                } else {
                    Err(SumError { algo: Self::ALGO })
                }
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.to_hex())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.to_hex())
            }
        }
    };
}

digest!(
    /// An md5 digest: 16 bytes.
    Md5Sum,
    Md5,
    16
);
digest!(
    /// A sha1 digest: 20 bytes.
    Sha1Sum,
    Sha1,
    20
);
digest!(
    /// A sha224 digest: 28 bytes.
    Sha224Sum,
    Sha224,
    28
);
digest!(
    /// A sha384 digest: 48 bytes.
    Sha384Sum,
    Sha384,
    48
);
digest!(
    /// A sha512 digest: 64 bytes.
    Sha512Sum,
    Sha512,
    64
);
digest!(
    /// A BLAKE2b-512 digest (`b2sum`): 64 bytes.
    B2Sum,
    B2,
    64
);

/// A `cksum` CRC: 1 to 10 decimal digits, at most `u32::MAX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CkSum(u32);

#[allow(dead_code)]
impl CkSum {
    pub fn value(self) -> u32 {
        self.0
    }
}

impl FromStr for CkSum {
    type Err = SumError;

    fn from_str(text: &str) -> Result<Self, SumError> {
        let error = SumError { algo: SumAlgo::Ck };
        if text.is_empty() || text.len() > 10 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(error);
        }
        text.parse().map(Self).map_err(|_| error)
    }
}

impl fmt::Display for CkSum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A digest of any algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Digest {
    Ck(CkSum),
    Md5(Md5Sum),
    Sha1(Sha1Sum),
    Sha224(Sha224Sum),
    Sha256(Sha256Hex),
    Sha384(Sha384Sum),
    Sha512(Sha512Sum),
    B2(B2Sum),
}

impl Digest {
    /// One value of `algo`'s shape.
    pub fn parse(algo: SumAlgo, text: &str) -> Result<Self, SumError> {
        Ok(match algo {
            SumAlgo::Ck => Self::Ck(text.parse()?),
            SumAlgo::Md5 => Self::Md5(text.parse()?),
            SumAlgo::Sha1 => Self::Sha1(text.parse()?),
            SumAlgo::Sha224 => Self::Sha224(text.parse()?),
            SumAlgo::Sha256 => Self::Sha256(text.parse().map_err(|_| SumError {
                algo: SumAlgo::Sha256,
            })?),
            SumAlgo::Sha384 => Self::Sha384(text.parse()?),
            SumAlgo::Sha512 => Self::Sha512(text.parse()?),
            SumAlgo::B2 => Self::B2(text.parse()?),
        })
    }

    pub fn algo(&self) -> SumAlgo {
        match self {
            Self::Ck(_) => SumAlgo::Ck,
            Self::Md5(_) => SumAlgo::Md5,
            Self::Sha1(_) => SumAlgo::Sha1,
            Self::Sha224(_) => SumAlgo::Sha224,
            Self::Sha256(_) => SumAlgo::Sha256,
            Self::Sha384(_) => SumAlgo::Sha384,
            Self::Sha512(_) => SumAlgo::Sha512,
            Self::B2(_) => SumAlgo::B2,
        }
    }

    /// The digest when it is one that pins content.
    pub fn content_sum(&self) -> Option<SourceSum> {
        match *self {
            Self::Sha256(sum) => Some(SourceSum::Sha256(*sum.as_bytes())),
            Self::Sha512(sum) => Some(SourceSum::Sha512(*sum.as_bytes())),
            Self::B2(sum) => Some(SourceSum::B2(*sum.as_bytes())),
            _ => None,
        }
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ck(sum) => fmt::Display::fmt(sum, f),
            Self::Md5(sum) => fmt::Display::fmt(sum, f),
            Self::Sha1(sum) => fmt::Display::fmt(sum, f),
            Self::Sha224(sum) => fmt::Display::fmt(sum, f),
            Self::Sha256(sum) => fmt::Display::fmt(sum, f),
            Self::Sha384(sum) => fmt::Display::fmt(sum, f),
            Self::Sha512(sum) => fmt::Display::fmt(sum, f),
            Self::B2(sum) => fmt::Display::fmt(sum, f),
        }
    }
}

/// One entry of a checksum array.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Checksum {
    /// `SKIP` in the array of that algorithm: makepkg checks nothing.
    Skip(SumAlgo),
    Value(Digest),
}

impl Checksum {
    /// One array entry: `SKIP` or a value of `algo`'s shape.
    pub fn parse(algo: SumAlgo, text: &str) -> Result<Self, SumError> {
        if text == "SKIP" {
            Ok(Self::Skip(algo))
        } else {
            Digest::parse(algo, text).map(Self::Value)
        }
    }

    pub fn algo(&self) -> SumAlgo {
        match self {
            Self::Skip(algo) => *algo,
            Self::Value(digest) => digest.algo(),
        }
    }

    pub fn is_skip(&self) -> bool {
        matches!(self, Self::Skip(_))
    }

    /// The digest when it pins the file's content.
    pub fn content_sum(&self) -> Option<SourceSum> {
        match self {
            Self::Skip(_) => None,
            Self::Value(digest) => digest.content_sum(),
        }
    }

    pub fn pins_content(&self) -> bool {
        self.content_sum().is_some()
    }
}

/// `sha256=<hex>`, `md5=SKIP`: for Advanced details and logs.
impl fmt::Display for Checksum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Skip(algo) => write!(f, "{}=SKIP", algo.name()),
            Self::Value(digest) => write!(f, "{}={digest}", digest.algo().name()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The length in hex of each algorithm's values.
    fn hex_len(algo: SumAlgo) -> usize {
        match algo {
            SumAlgo::Ck => unreachable!(),
            SumAlgo::Md5 => 32,
            SumAlgo::Sha1 => 40,
            SumAlgo::Sha224 => 56,
            SumAlgo::Sha256 => 64,
            SumAlgo::Sha384 => 96,
            SumAlgo::Sha512 | SumAlgo::B2 => 128,
        }
    }

    #[test]
    fn each_algorithm_takes_exactly_its_length_in_lowercase_hex() {
        for algo in SumAlgo::ALL.into_iter().filter(|algo| *algo != SumAlgo::Ck) {
            let len = hex_len(algo);
            let good = "0a".repeat(len / 2);
            let digest = Digest::parse(algo, &good).unwrap();
            assert_eq!(digest.algo(), algo);
            assert_eq!(digest.to_string(), good);
            for bad in [
                "0".repeat(len - 1),
                "0".repeat(len + 1),
                "0".repeat(len - 2),
                "0".repeat(len + 2),
                "A".repeat(len),
                "g".repeat(len),
                format!("{} ", "0".repeat(len - 1)),
                String::new(),
                "SKIP ".to_string(),
            ] {
                assert_eq!(
                    Digest::parse(algo, &bad),
                    Err(SumError { algo }),
                    "{algo:?} {bad:?}"
                );
            }
        }
        // A value of another algorithm's length is refused.
        let sha256 = "a".repeat(64);
        for algo in [SumAlgo::Md5, SumAlgo::Sha1, SumAlgo::Sha512, SumAlgo::B2] {
            assert!(Digest::parse(algo, &sha256).is_err(), "{algo:?}");
        }
        assert_eq!(B2Sum::LEN, 64);
    }

    #[test]
    fn ck_is_a_32_bit_decimal() {
        assert_eq!(
            Digest::parse(SumAlgo::Ck, "4294967295").unwrap(),
            Digest::Ck(CkSum(u32::MAX))
        );
        for bad in ["4294967296", "", "12a", "-1", "00000000001", " 1"] {
            assert!(Digest::parse(SumAlgo::Ck, bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn skip_is_its_own_case_and_only_three_algorithms_pin_content() {
        assert_eq!(
            Checksum::parse(SumAlgo::Md5, "SKIP"),
            Ok(Checksum::Skip(SumAlgo::Md5))
        );
        assert!(Checksum::parse(SumAlgo::Md5, "skip").is_err());
        let sha256 = Checksum::parse(SumAlgo::Sha256, &"ab".repeat(32)).unwrap();
        assert_eq!(
            sha256.content_sum().map(|sum| sum.as_bytes().to_vec()),
            Some(vec![0xab; 32])
        );
        assert_eq!(sha256.to_string(), format!("sha256={}", "ab".repeat(32)));
        assert!(!Checksum::Skip(SumAlgo::Sha256).pins_content());
        for algo in SumAlgo::ALL {
            assert_eq!(
                algo.pins_content(),
                matches!(algo, SumAlgo::Sha256 | SumAlgo::Sha512 | SumAlgo::B2)
            );
        }
        assert!(!Checksum::parse(SumAlgo::Sha384, &"a".repeat(96))
            .unwrap()
            .pins_content());
    }
}
