//! A frame-time probe for scrolling, in debug builds only.
//!
//! With `HYPRNUX_STORE_QA_SCROLL_PROBE=<px>` set, the page's body scrolls
//! itself once the page has settled: one wheel event of `<px>` per frame
//! down to the bottom, then back up to the top, then down again with the
//! layout made stale at every frame (`relayout`: what a page pays while a
//! message arrives each frame, a progress tick or an icon). Each pass
//! prints one line to stderr with, per frame, the time the body took to
//! handle the wheel (`update`), to draw (`draw`) and the time between two
//! frames (`interval`), each as p50, p95 and max in milliseconds, plus the
//! layouts of the body that ran during the pass and their times. Before
//! the first pass, one `settle` line gives the layouts the page took while
//! it was built. Then `store-scroll-probe: done`.
//!
//! The wheel is sent at the page's left edge, in its gutter, so it scrolls
//! the page and not a shelf. Only the body is timed: the window's chrome,
//! the GPU and the compositor are not. A release build holds none of this
//! (`scripts/check-release-no-sim.sh` looks for the variable's name).

use iced::Element;

/// `content` (the page's scrollable), timed and scrolled when the probe is
/// asked for; as it is otherwise.
pub fn wrap<'a, Message: 'a>(content: Element<'a, Message>) -> Element<'a, Message> {
    #[cfg(debug_assertions)]
    if let Some(step) = imp::step() {
        return Element::new(imp::Probe { content, step });
    }
    content
}

#[cfg(debug_assertions)]
mod imp {
    use std::cell::RefCell;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use iced::advanced::layout::{self, Layout};
    use iced::advanced::widget::{tree, Operation, Tree, Widget};
    use iced::advanced::{mouse, overlay, renderer, Clipboard, Shell};
    use iced::{Element, Event, Length, Point, Rectangle, Size, Vector};

    /// The variable that turns the probe on, with the pixels per frame.
    const VARIABLE: &str = "HYPRNUX_STORE_QA_SCROLL_PROBE";
    /// Frames the page must keep the same height before the first pass:
    /// the catalog and its icons have arrived.
    const SETTLE_FRAMES: u32 = 90;
    /// Frames without a move that end a pass.
    const STILL_FRAMES: u32 = 3;

    /// The pixels per frame the variable asks for, read once.
    pub(super) fn step() -> Option<f32> {
        static STEP: OnceLock<Option<f32>> = OnceLock::new();
        *STEP.get_or_init(|| {
            let step: f32 = std::env::var(VARIABLE).ok()?.trim().parse().ok()?;
            (step.is_finite() && step > 0.0).then_some(step)
        })
    }

    pub(super) struct Probe<'a, Message> {
        pub(super) content: Element<'a, Message>,
        pub(super) step: f32,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    enum Phase {
        #[default]
        Settling,
        Down,
        Up,
        Relayout,
        Done,
    }

    #[derive(Default)]
    struct Pass {
        update: Vec<Duration>,
        interval: Vec<Duration>,
        layouts: Vec<Duration>,
    }

    #[derive(Default)]
    struct State {
        phase: Phase,
        last_frame: Option<Instant>,
        /// The page's offset and content height at the last frame.
        last_offset: Option<f32>,
        last_height: Option<f32>,
        same: u32,
        pass: Pass,
        /// The layouts while the page settled.
        settle: Vec<Duration>,
        /// Drawn through `&Tree`: the draws of the pass so far.
        draws: RefCell<Vec<Duration>>,
    }

    /// The first scrollable's offset, its own height and its content's.
    #[derive(Default)]
    struct ReadScroll(Option<(f32, f32, f32)>);

    impl Operation for ReadScroll {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            if self.0.is_none() {
                operate(self);
            }
        }

        fn scrollable(
            &mut self,
            _id: Option<&iced::widget::Id>,
            bounds: Rectangle,
            content_bounds: Rectangle,
            translation: Vector,
            _state: &mut dyn iced::advanced::widget::operation::Scrollable,
        ) {
            if self.0.is_none() {
                self.0 = Some((translation.y, bounds.height, content_bounds.height));
            }
        }
    }

    fn millis(duration: Duration) -> f64 {
        duration.as_secs_f64() * 1000.0
    }

    /// `p50/p95/max` of `samples`, in milliseconds.
    fn spread(samples: &[Duration]) -> String {
        if samples.is_empty() {
            return "-".to_string();
        }
        let mut sorted = samples.to_vec();
        sorted.sort();
        let at = |share: f64| sorted[((sorted.len() - 1) as f64 * share).round() as usize];
        format!(
            "{:.2}/{:.2}/{:.2}",
            millis(at(0.5)),
            millis(at(0.95)),
            millis(sorted[sorted.len() - 1])
        )
    }

    impl State {
        fn report(&mut self, name: &str, height: f32) {
            let draws = std::mem::take(&mut *self.draws.borrow_mut());
            let pass = std::mem::take(&mut self.pass);
            eprintln!(
                "store-scroll-probe: pass={name} frames={} content_px={height:.0} \
                 update_ms={} draw_ms={} interval_ms={} layouts={} layout_ms={}",
                pass.update.len(),
                spread(&pass.update),
                spread(&draws),
                spread(&pass.interval),
                pass.layouts.len(),
                spread(&pass.layouts),
            );
        }
    }

    impl<Message> Widget<Message, iced::Theme, iced::Renderer> for Probe<'_, Message> {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<State>()
        }

        fn state(&self) -> tree::State {
            tree::State::new(State::default())
        }

        fn children(&self) -> Vec<Tree> {
            vec![Tree::new(&self.content)]
        }

        fn diff(&self, tree: &mut Tree) {
            tree.diff_children(std::slice::from_ref(&self.content));
        }

        fn size(&self) -> Size<Length> {
            self.content.as_widget().size()
        }

        fn layout(
            &mut self,
            tree: &mut Tree,
            renderer: &iced::Renderer,
            limits: &layout::Limits,
        ) -> layout::Node {
            let started = Instant::now();
            let node = self
                .content
                .as_widget_mut()
                .layout(&mut tree.children[0], renderer, limits);
            let state = tree.state.downcast_mut::<State>();
            match state.phase {
                Phase::Settling => state.settle.push(started.elapsed()),
                Phase::Down | Phase::Up | Phase::Relayout => {
                    state.pass.layouts.push(started.elapsed());
                }
                Phase::Done => {}
            }
            node
        }

        fn draw(
            &self,
            tree: &Tree,
            renderer: &mut iced::Renderer,
            theme: &iced::Theme,
            style: &renderer::Style,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
        ) {
            let started = Instant::now();
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
            let state = tree.state.downcast_ref::<State>();
            if matches!(state.phase, Phase::Down | Phase::Up | Phase::Relayout) {
                state.draws.borrow_mut().push(started.elapsed());
            }
        }

        fn operate(
            &mut self,
            tree: &mut Tree,
            layout: Layout<'_>,
            renderer: &iced::Renderer,
            operation: &mut dyn Operation,
        ) {
            self.content.as_widget_mut().operate(
                &mut tree.children[0],
                layout,
                renderer,
                operation,
            );
        }

        fn update(
            &mut self,
            tree: &mut Tree,
            event: &Event,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            renderer: &iced::Renderer,
            clipboard: &mut dyn Clipboard,
            shell: &mut Shell<'_, Message>,
            viewport: &Rectangle,
        ) {
            self.content.as_widget_mut().update(
                &mut tree.children[0],
                event,
                layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
            let Event::Window(iced::window::Event::RedrawRequested(now)) = event else {
                return;
            };
            let now = *now;
            let mut read = ReadScroll::default();
            self.content.as_widget_mut().operate(
                &mut tree.children[0],
                layout,
                renderer,
                &mut read,
            );
            let state = tree.state.downcast_mut::<State>();
            if state.phase == Phase::Done {
                return;
            }
            shell.request_redraw();
            let Some((offset, height, content)) = read.0 else {
                return;
            };
            if let (Some(last), Phase::Down | Phase::Up | Phase::Relayout) =
                (state.last_frame, state.phase)
            {
                state
                    .pass
                    .interval
                    .push(now.saturating_duration_since(last));
            }
            state.last_frame = Some(now);
            let moved = state
                .last_offset
                .is_none_or(|last| (last - offset).abs() > 0.5);
            state.last_offset = Some(offset);
            match state.phase {
                Phase::Settling => {
                    let same = state.last_height == Some(content);
                    state.last_height = Some(content);
                    state.same = if same { state.same + 1 } else { 0 };
                    if state.same < SETTLE_FRAMES {
                        return;
                    }
                    if content <= height {
                        eprintln!(
                            "store-scroll-probe: the page fits its window ({content:.0} px): \
                             nothing to scroll"
                        );
                        state.phase = Phase::Done;
                        eprintln!("store-scroll-probe: done");
                        return;
                    }
                    eprintln!(
                        "store-scroll-probe: settle layouts={} layout_ms={}",
                        state.settle.len(),
                        spread(&state.settle)
                    );
                    state.phase = Phase::Down;
                    state.same = 0;
                    state.draws.borrow_mut().clear();
                }
                Phase::Down | Phase::Up | Phase::Relayout => {
                    state.same = if moved { 0 } else { state.same + 1 };
                    if state.same >= STILL_FRAMES {
                        state.same = 0;
                        match state.phase {
                            Phase::Down => {
                                state.report("down", content);
                                state.phase = Phase::Up;
                            }
                            Phase::Up => {
                                state.report("up", content);
                                state.phase = Phase::Relayout;
                                // The next pass goes down from the top.
                                state.last_offset = None;
                            }
                            _ => {
                                state.report("relayout", content);
                                state.phase = Phase::Done;
                                eprintln!("store-scroll-probe: done");
                                return;
                            }
                        }
                    }
                }
                Phase::Done => return,
            }
            let bounds = layout.bounds();
            let at = Point::new(bounds.x + 2.0, bounds.center_y());
            let delta = if state.phase == Phase::Up {
                self.step
            } else {
                -self.step
            };
            if state.phase == Phase::Relayout {
                shell.invalidate_layout();
            }
            let wheel = Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: delta },
            });
            let started = Instant::now();
            self.content.as_widget_mut().update(
                &mut tree.children[0],
                &wheel,
                layout,
                mouse::Cursor::Available(at),
                renderer,
                clipboard,
                shell,
                viewport,
            );
            let elapsed = started.elapsed();
            tree.state.downcast_mut::<State>().pass.update.push(elapsed);
        }

        fn mouse_interaction(
            &self,
            tree: &Tree,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
            renderer: &iced::Renderer,
        ) -> mouse::Interaction {
            self.content.as_widget().mouse_interaction(
                &tree.children[0],
                layout,
                cursor,
                viewport,
                renderer,
            )
        }

        fn overlay<'b>(
            &'b mut self,
            tree: &'b mut Tree,
            layout: Layout<'b>,
            renderer: &iced::Renderer,
            viewport: &Rectangle,
            translation: Vector,
        ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
            self.content.as_widget_mut().overlay(
                &mut tree.children[0],
                layout,
                renderer,
                viewport,
                translation,
            )
        }
    }
}
