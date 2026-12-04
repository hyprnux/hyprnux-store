//! The `.flatpakref` reads a window has asked for, and which link may still
//! open a page. Pure bookkeeping: the app starts each read on a thread of
//! its own and hands every answer back here.
//!
//! - **The last link wins.** Every link (an app, a search, a `.flatpakref`)
//!   gets the next number; a read's answer opens a page or shows a line
//!   only while its link is still the last one.
//! - **A hung read costs one slot.** At most [`IN_FLIGHT_MAX`] reads run at
//!   once. Past that, the newest `.flatpakref` link waits as the one
//!   pending read (a newer link replaces it) and starts when any read
//!   answers, stale or not.

use super::flatpakref::Refusal;
use super::FlatpakRefPath;
use crate::ident::AppId;

/// Reads running at once, at most: enough that a few reads stuck on a dead
/// network mount never block a later link, few enough that links sent in
/// a loop never pile up threads.
pub const IN_FLIGHT_MAX: usize = 4;

/// A read to start: its link's number and the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    pub epoch: u64,
    pub path: FlatpakRefPath,
}

/// What a read's answer means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The app's page.
    Open(AppId),
    /// The line that says why nothing opened.
    Refused(Refusal),
    /// A later link came meanwhile: this one opens nothing.
    Stale,
}

#[derive(Debug, Default)]
pub struct LinkReads {
    /// The last link's number.
    epoch: u64,
    /// Reads started and not answered yet (a hung one stays counted).
    in_flight: usize,
    /// The newest `.flatpakref` link, while every slot is taken.
    pending: Option<Read>,
}

impl LinkReads {
    /// A link that is not a `.flatpakref` (an app, a search): every earlier
    /// link loses, a pending read included.
    pub fn link(&mut self) {
        self.epoch += 1;
        self.pending = None;
    }

    /// A `.flatpakref` link: the read to start now, or `None` when every
    /// slot is taken (it waits as the pending read, over any older one).
    pub fn flatpakref(&mut self, path: FlatpakRefPath) -> Option<Read> {
        self.epoch += 1;
        let read = Read {
            epoch: self.epoch,
            path,
        };
        if self.in_flight < IN_FLIGHT_MAX {
            self.pending = None;
            self.in_flight += 1;
            Some(read)
        } else {
            // The last link wins: it replaces an older pending one.
            self.pending = Some(read);
            None
        }
    }

    /// The read of link `epoch` answered `result`: what it means, and the
    /// pending read to start in the slot it frees, if any.
    pub fn answered(
        &mut self,
        epoch: u64,
        result: Result<AppId, Refusal>,
    ) -> (Answer, Option<Read>) {
        self.in_flight = self.in_flight.saturating_sub(1);
        let answer = match result {
            _ if epoch != self.epoch => Answer::Stale,
            Ok(id) => Answer::Open(id),
            Err(refusal) => Answer::Refused(refusal),
        };
        let next = self.pending.take();
        if next.is_some() {
            self.in_flight += 1;
        }
        (answer, next)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn path(name: &str) -> FlatpakRefPath {
        FlatpakRefPath(PathBuf::from(format!("/srv/{name}.flatpakref")))
    }

    fn id(text: &str) -> AppId {
        text.parse().unwrap()
    }

    #[test]
    fn two_flatpakref_links_in_a_row_open_the_second_one_s_page() {
        let mut reads = LinkReads::default();
        let first = reads.flatpakref(path("first")).expect("a slot");
        let second = reads.flatpakref(path("second")).expect("a slot");
        assert_ne!(first.epoch, second.epoch);
        // Answers in either order: only the second link opens.
        assert_eq!(
            reads.answered(second.epoch, Ok(id("org.second.App"))),
            (Answer::Open(id("org.second.App")), None)
        );
        assert_eq!(
            reads.answered(first.epoch, Ok(id("org.first.App"))),
            (Answer::Stale, None)
        );
    }

    #[test]
    fn a_later_app_link_wins_over_a_slower_flatpakref() {
        let mut reads = LinkReads::default();
        let read = reads.flatpakref(path("slow")).expect("a slot");
        reads.link();
        assert_eq!(
            reads.answered(read.epoch, Ok(id("org.slow.App"))),
            (Answer::Stale, None)
        );
        let read = reads.flatpakref(path("refused")).expect("a slot");
        reads.link();
        assert_eq!(
            reads.answered(read.epoch, Err(Refusal::OtherSource)),
            (Answer::Stale, None),
            "no line over the later page either"
        );
    }

    #[test]
    fn a_read_that_never_answers_does_not_block_a_later_link() {
        let mut reads = LinkReads::default();
        let _hung = reads.flatpakref(path("hung")).expect("a slot");
        let later = reads.flatpakref(path("later")).expect("a slot of its own");
        assert_eq!(
            reads.answered(later.epoch, Ok(id("org.later.App"))),
            (Answer::Open(id("org.later.App")), None)
        );
    }

    #[test]
    fn with_every_slot_hung_the_newest_link_waits_and_opens_when_one_frees() {
        let mut reads = LinkReads::default();
        let hung: Vec<Read> = (0..IN_FLIGHT_MAX)
            .map(|n| reads.flatpakref(path(&format!("hung{n}"))).expect("a slot"))
            .collect();
        assert_eq!(reads.flatpakref(path("older")), None);
        assert_eq!(reads.flatpakref(path("newest")), None);
        // One hung read finally answers (stale): its slot goes to the
        // newest link, not the older one.
        let (answer, next) = reads.answered(hung[0].epoch, Err(Refusal::Unreadable));
        assert_eq!(answer, Answer::Stale);
        let next = next.expect("the pending read starts");
        assert_eq!(next.path, path("newest"));
        assert_eq!(
            reads.answered(next.epoch, Ok(id("org.newest.App"))),
            (Answer::Open(id("org.newest.App")), None)
        );
        // Bounded: the other slots are still held by the hung reads.
        let more: Vec<_> = (0..3)
            .map(|n| reads.flatpakref(path(&format!("m{n}"))))
            .collect();
        assert_eq!(more.iter().filter(|read| read.is_some()).count(), 1);
    }

    #[test]
    fn another_link_drops_the_pending_read() {
        let mut reads = LinkReads::default();
        let hung: Vec<Read> = (0..IN_FLIGHT_MAX)
            .map(|n| reads.flatpakref(path(&format!("hung{n}"))).expect("a slot"))
            .collect();
        assert_eq!(reads.flatpakref(path("pending")), None);
        reads.link();
        let (answer, next) = reads.answered(hung[0].epoch, Ok(id("org.hung.App")));
        assert_eq!((answer, next), (Answer::Stale, None));
    }
}
