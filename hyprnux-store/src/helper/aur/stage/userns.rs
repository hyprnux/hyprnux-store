//! The user-namespace rule a step holds itself to (MUST e,
//! `docs/privileged-helper.md` section 9.0c): a `Contained` step runs only
//! under one mapping of 65536 ids from an unprivileged range nspawn
//! picked; a `Signed` step only with no mapping at all (the identity) and
//! none of the untrusted binds.

/// The lowest first host uid of a range nspawn picks (`0x80000`).
pub const RANGE_MIN: u64 = 0x8_0000;
/// The size of the range.
pub const RANGE_SIZE: u64 = 0x1_0000;
/// The identity map of the initial user namespace.
const IDENTITY: (u64, u64, u64) = (0, 0, 4_294_967_295);

/// The paths a `Signed` step must not find: the recipe, its sources, the
/// AUR dependencies.
pub const UNTRUSTED_BINDS: [&str; 3] = ["/hyprnux/recipe", "/hyprnux/src", "/hyprnux/aurdeps"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UsernsError {
    #[error("uid_map is not one line of three numbers")]
    Malformed,
    #[error("uid_map maps {0} ids, not 65536")]
    Length(u64),
    #[error("uid_map maps container root to {0}, below the picked ranges")]
    LowRange(u64),
    #[error("uid_map is not container root's")]
    NotRoot,
    #[error("a signed step runs in a user namespace")]
    SignedInNamespace,
}

fn lines(uid_map: &str) -> Result<Vec<(u64, u64, u64)>, UsernsError> {
    uid_map
        .lines()
        .map(|line| {
            let fields: Vec<&str> = line.split_ascii_whitespace().collect();
            let [inside, outside, count] = fields.as_slice() else {
                return Err(UsernsError::Malformed);
            };
            let number = |text: &str| text.parse::<u64>().map_err(|_| UsernsError::Malformed);
            Ok((number(inside)?, number(outside)?, number(count)?))
        })
        .collect()
}

/// A `Contained` step: exactly `0 R 65536`, R ≥ [`RANGE_MIN`]. Returns R.
pub fn check_contained(uid_map: &str) -> Result<u64, UsernsError> {
    let lines = lines(uid_map)?;
    let [(inside, outside, count)] = lines.as_slice() else {
        return Err(UsernsError::Malformed);
    };
    if *inside != 0 {
        return Err(UsernsError::NotRoot);
    }
    if *count != RANGE_SIZE {
        return Err(UsernsError::Length(*count));
    }
    if *outside < RANGE_MIN {
        return Err(UsernsError::LowRange(*outside));
    }
    Ok(*outside)
}

/// A `Signed` step: the identity map, so no user namespace.
pub fn check_signed(uid_map: &str) -> Result<(), UsernsError> {
    match lines(uid_map)?.as_slice() {
        [one] if *one == IDENTITY => Ok(()),
        _ => Err(UsernsError::SignedInNamespace),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contained_step_needs_one_picked_range() {
        assert_eq!(
            check_contained("         0     524288      65536\n"),
            Ok(524_288)
        );
        assert_eq!(check_contained("0 1879048192 65536"), Ok(1_879_048_192));
        for (map, why) in [
            ("0 0 4294967295\n", UsernsError::Length(4_294_967_295)),
            ("0 524288 65535\n", UsernsError::Length(65535)),
            ("0 524288 65537\n", UsernsError::Length(65537)),
            ("0 1000 65536\n", UsernsError::LowRange(1000)),
            ("0 524287 65536\n", UsernsError::LowRange(524_287)),
            ("1 524288 65536\n", UsernsError::NotRoot),
            ("0 524288 65536\n0 600000 1\n", UsernsError::Malformed),
            ("", UsernsError::Malformed),
            ("0 524288\n", UsernsError::Malformed),
            ("0 -1 65536\n", UsernsError::Malformed),
        ] {
            assert_eq!(check_contained(map), Err(why), "{map:?}");
        }
    }

    #[test]
    fn a_signed_step_needs_the_identity() {
        assert_eq!(check_signed("         0          0 4294967295\n"), Ok(()));
        for map in [
            "0 524288 65536\n",
            "0 0 4294967294\n",
            "",
            "0 0 4294967295\n1 1 1\n",
        ] {
            assert!(check_signed(map).is_err(), "{map:?}");
        }
    }
}
