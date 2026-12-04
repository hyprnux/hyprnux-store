//! What the session's actions add up to: where each one sits on the Activity
//! screen ([`Group`]) and what the header's indicator says ([`Summary`]).
//!
//! Nothing here reads a file or draws: the screens read these values. The
//! session's actions are the engine's, in memory, and an end is "seen" only
//! in memory too (`ActionsState::see`): a person who has not looked at a
//! failure keeps being told about it, and a person who has is not. How
//! serious an end is, is [`EndText`]'s weight, the one the action's own panel
//! draws: the indicator never weighs an end again.

use std::collections::BTreeSet;

use hyprnux_ui::components::AlertVariant;

use super::outcome::EndText;
use super::Shown;
use crate::ident::ActionId;
use crate::planner::action::ActionState;

/// Where an action sits on the Activity screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// Under way: planning, asking for the password, running, stopping.
    Running,
    /// Waiting its turn in its lane.
    Waiting,
    /// Over, whatever the end.
    Finished,
}

impl Group {
    pub fn of(state: &ActionState) -> Self {
        match state {
            ActionState::Queued => Self::Waiting,
            ActionState::Planning
            | ActionState::WaitingForPassword
            | ActionState::Running { .. }
            | ActionState::Cancelling => Self::Running,
            ActionState::Done { .. } | ActionState::Failed(_) | ActionState::Cancelled { .. } => {
                Self::Finished
            }
        }
    }
}

/// One thing the indicator says, from the most urgent to the least.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// An action waits for the person's password.
    Password,
    /// Actions that ended badly (the weight Danger) and were not seen yet.
    Failed(u32),
    /// Actions that ended with something to look at (the weight Warning:
    /// partly done, with problems) and were not seen yet.
    Attention(u32),
    /// Actions under way.
    Running(u32),
    /// Actions waiting their turn.
    Queued(u32),
    /// Actions that ended well and were not seen yet.
    Done(u32),
}

/// How the actions of the session add up.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Summary {
    running: u32,
    /// The share downloaded by the one action that runs, when it is the
    /// only one and knows it; `None` for several (their shares do not add
    /// up to one) or an unknown extent.
    fraction: Option<f32>,
    queued: u32,
    password: u32,
    failed: u32,
    attention: u32,
    done: u32,
}

impl Summary {
    /// The sum of `actions`, the ends in `seen` left out. An end counts by
    /// its weight: Danger is a failure, Warning needs a look, Success went
    /// well, and Info (a choice of the person, a plan to make again) says
    /// nothing.
    pub fn tally<'a>(actions: impl Iterator<Item = Shown<'a>>, seen: &BTreeSet<ActionId>) -> Self {
        let mut sum = Self::default();
        for shown in actions {
            let action = shown.action;
            let state = action.state();
            match Group::of(state) {
                Group::Waiting => sum.queued += 1,
                Group::Running if matches!(state, ActionState::WaitingForPassword) => {
                    sum.password += 1
                }
                Group::Running => {
                    sum.running += 1;
                    sum.fraction = (sum.running == 1)
                        .then(|| shown.display.fraction())
                        .flatten();
                }
                Group::Finished => {
                    if seen.contains(action.id()) {
                        continue;
                    }
                    let end = EndText::of(state, action.marks(), action.intent(), shown.display);
                    match end.map(|end| end.weight) {
                        Some(AlertVariant::Danger) => sum.failed += 1,
                        Some(AlertVariant::Warning) => sum.attention += 1,
                        Some(AlertVariant::Success) => sum.done += 1,
                        Some(AlertVariant::Info) | None => {}
                    }
                }
            }
        }
        sum
    }

    /// What there is to say, most urgent first; empty when nothing is going
    /// on and no end waits to be seen.
    pub fn parts(&self) -> Vec<Part> {
        let mut parts = Vec::new();
        if self.password > 0 {
            parts.push(Part::Password);
        }
        for (count, part) in [
            (self.failed, Part::Failed as fn(u32) -> Part),
            (self.attention, Part::Attention),
            (self.running, Part::Running),
            (self.queued, Part::Queued),
            (self.done, Part::Done),
        ] {
            if count > 0 {
                parts.push(part(count));
            }
        }
        parts
    }

    /// The most urgent thing: what the indicator shows.
    pub fn lead(&self) -> Option<Part> {
        self.parts().first().copied()
    }

    /// How far the work under way is, when one action runs and says it.
    pub fn fraction(&self) -> Option<f32> {
        self.fraction
    }

    /// How many actions are not over: under way, waiting, or asking for the
    /// password.
    pub fn pending(&self) -> u32 {
        self.running + self.queued + self.password
    }
}

#[cfg(test)]
mod tests;
