//! The window's side of Activity (`ui::activity`): where its button leads
//! (the `activity` variant), what the sheet's messages do to the app, the
//! indicator the header draws, and which ends the person is looking at, so
//! that the indicator stops telling about them.
//!
//! Nothing here starts, stops or queues an action: Activity only shows
//! what the engine holds. An end is seen when a screen that draws it is
//! open; the indicator then forgets it (in memory, for this session).

use iced::Task;

use super::{Message, StoreApp};
use crate::ui::activity::{self, ActivityMsg, Indicator, PageLook};
use crate::ui::history::Route;
use crate::ui::page;

impl StoreApp {
    /// What the indicator, the screen, the sheet and the review's
    /// « Continuer en arrière-plan » ask for.
    pub(super) fn activity(&mut self, message: ActivityMsg) -> Task<Message> {
        match message {
            ActivityMsg::Open => {
                // The review that led here goes (its action goes on), and
                // the person is taken where the variant says.
                self.close_review();
                let next = self.look.activity.opens();
                self.update(next)
            }
            // Only the variant that has a sheet opens one.
            ActivityMsg::OpenSheet => {
                if self.look.activity.is_sheet() {
                    self.activity.sheet = true;
                }
                Task::none()
            }
            ActivityMsg::CloseSheet => {
                if !self.activity.sheet {
                    return Task::none();
                }
                self.activity.sheet = false;
                iced::widget::operation::focus(self.sheet_return())
            }
            ActivityMsg::ToggleDetails(id) => {
                self.activity.toggle_details(id);
                Task::none()
            }
            ActivityMsg::Log(id, event) => self.activity.log_event(&id, event),
        }
    }

    /// Where the focus goes when the sheet closes: the indicator that
    /// opened it, in either style, while it is on screen. A sheet over ends
    /// alone saw them all, and the indicator went with them: the focus then
    /// goes to the search field, the first stop of the window that is
    /// always drawn (the sidebar's or the rail header's), as Ctrl+F does.
    pub(super) fn sheet_return(&self) -> iced::widget::Id {
        if self.activity_indicator().is_some() {
            activity::indicator_id()
        } else {
            page::search_field_id()
        }
    }

    /// What the screen needs beside the context.
    pub(super) fn activity_look(&self) -> PageLook<'_> {
        PageLook {
            level: self.level,
            state: &self.activity,
        }
    }

    /// The header's button: `None` when there is nothing to say.
    pub(super) fn activity_indicator(&self) -> Option<Indicator> {
        activity::indicator(
            &self.actions.summary(),
            self.look.activity_badge,
            self.look.activity,
            &self.i18n,
        )
    }

    /// Marks as seen the ends that a screen now open draws: all of them on
    /// Activity (page or sheet), the app's own on its page, the system
    /// update's on the screens that show it, and what a review or the AUR
    /// sheet shows of its action.
    pub(super) fn activity_sync(&mut self) {
        // The engine lets go of old ends: their open details go with them.
        let actions = &self.actions;
        self.activity.retain(|id| actions.get(id).is_some());
        self.activity.feed_logs(actions, self.level, &self.i18n);
        if self.activity.sheet || *self.browsing.route() == Route::Activity {
            self.actions.see_finished();
            return;
        }
        let mut seen = Vec::new();
        match self.browsing.route() {
            Route::App(item) => seen.extend(self.actions.of_item(item)),
            Route::Installed | Route::Updates => {
                seen.extend(self.actions.of_system());
            }
            _ => {}
        }
        seen.extend(
            self.reviews
                .open()
                .and_then(|review| review.started_action())
                .and_then(|id| self.actions.get(id)),
        );
        seen.extend(
            self.aur_flow
                .as_ref()
                .filter(|flow| flow.open)
                .and_then(|flow| flow.action())
                .and_then(|id| self.actions.get(id)),
        );
        let ids: Vec<_> = seen.iter().map(|shown| shown.action.id().clone()).collect();
        for id in ids {
            self.actions.see(&id);
        }
    }
}
