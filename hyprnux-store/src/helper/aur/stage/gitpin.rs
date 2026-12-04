//! The pin check of a `-git` source's mirror in `Build` (MUST a,
//! `docs/privileged-helper.md` section 9.4), on what git answered:
//!
//! - the mirror's refs are exactly `refs/heads/<branch>` and tags;
//! - none of them is outside the pin's history (`--no-merged` is empty);
//! - `HEAD` names the branch;
//! - the ref makepkg checks out resolves to the pinned commit, whose
//!   tree is the pinned tree.

use crate::ident::GitObjectId;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PinError {
    #[error("the mirror holds the ref {0}")]
    ExtraRef(String),
    #[error("the mirror has no branch {0}")]
    NoBranch(String),
    #[error("the ref {0} is not in the pin's history")]
    Foreign(String),
    #[error("HEAD is not the branch")]
    Head,
    #[error("the checked-out commit is not the pin")]
    Commit,
    #[error("the commit's tree is not the pin's")]
    Tree,
    #[error("the bundle is not the one fetched")]
    Bundle,
    #[error("git's answer is not an object name")]
    Answer,
    #[error("the mirror could not be made")]
    Mirror,
}

/// The refs the mirror lists (`for-each-ref --format=%(refname)`).
pub fn check_refs(listing: &str, branch: &str) -> Result<(), PinError> {
    let want = format!("refs/heads/{branch}");
    let mut seen = false;
    for line in listing.lines() {
        if line == want {
            seen = true;
        } else if super::argv::tag_ref(line).as_deref() != Some(line) {
            return Err(PinError::ExtraRef(line.to_string()));
        }
    }
    seen.then_some(()).ok_or(PinError::NoBranch(want))
}

/// The refs not merged into the pin: none.
pub fn check_unmerged(listing: &str) -> Result<(), PinError> {
    match listing.lines().find(|line| !line.is_empty()) {
        Some(line) => Err(PinError::Foreign(line.to_string())),
        None => Ok(()),
    }
}

/// `symbolic-ref HEAD`'s answer.
pub fn check_head(answer: &str, branch: &str) -> Result<(), PinError> {
    (answer.trim_end_matches('\n') == format!("refs/heads/{branch}"))
        .then_some(())
        .ok_or(PinError::Head)
}

/// An object name answered by `rev-parse --verify`: one line, full hex.
pub fn object(answer: &[u8]) -> Result<GitObjectId, PinError> {
    let text = std::str::from_utf8(answer).map_err(|_| PinError::Answer)?;
    let line = text.strip_suffix('\n').unwrap_or(text);
    line.parse().map_err(|_| PinError::Answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mirror_holds_its_branch_and_tags_only() {
        assert_eq!(
            check_refs("refs/heads/main\nrefs/tags/v1.0\nrefs/tags/v1.1\n", "main"),
            Ok(())
        );
        assert_eq!(check_refs("refs/heads/feature/x\n", "feature/x"), Ok(()));
        for (listing, why) in [
            (
                "refs/heads/main\nrefs/heads/other\n",
                PinError::ExtraRef("refs/heads/other".into()),
            ),
            (
                "refs/heads/main\nrefs/remotes/origin/main\n",
                PinError::ExtraRef("refs/remotes/origin/main".into()),
            ),
            (
                "refs/heads/main\nrefs/hyprnux/fetched\n",
                PinError::ExtraRef("refs/hyprnux/fetched".into()),
            ),
            (
                "refs/heads/main\nrefs/tags/-x\n",
                PinError::ExtraRef("refs/tags/-x".into()),
            ),
            (
                "refs/tags/v1\n",
                PinError::NoBranch("refs/heads/main".into()),
            ),
            ("", PinError::NoBranch("refs/heads/main".into())),
        ] {
            assert_eq!(check_refs(listing, "main"), Err(why), "{listing:?}");
        }
    }

    #[test]
    fn a_tag_or_branch_outside_the_pin_refuses() {
        assert_eq!(check_unmerged(""), Ok(()));
        assert_eq!(
            check_unmerged("refs/tags/foreign\n"),
            Err(PinError::Foreign("refs/tags/foreign".into()))
        );
    }

    #[test]
    fn head_and_object_answers_are_exact() {
        assert_eq!(check_head("refs/heads/main\n", "main"), Ok(()));
        assert_eq!(
            check_head("refs/heads/master\n", "main"),
            Err(PinError::Head)
        );
        let hex = "1111111111111111111111111111111111111111";
        assert_eq!(
            object(format!("{hex}\n").as_bytes()),
            Ok(hex.parse().unwrap())
        );
        for bad in [
            &b"1111\n"[..],
            b"",
            b"\xff",
            b"1111111111111111111111111111111111111111\n\n",
        ] {
            assert_eq!(object(bad), Err(PinError::Answer), "{bad:?}");
        }
    }
}
