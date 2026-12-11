//! A two-finger sideways swipe on the trackpad, as on a phone: a message
//! pulled to the left to reply to it, a column pulled to the right to take
//! it off. The fingers' first few pixels decide whether it is a swipe or a
//! scroll. Trackpad gestures only: a mouse wheel never swipes.

use gpui::{Pixels, Point, TouchPhase};

/// How far the travel must go before the gesture counts as sideways or not.
const DECIDE: f32 = 8.;

/// The way a swipe pulls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toward {
    Left,
    Right,
}

/// What a move was to the gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    /// Not the swipe's (too little travel yet to tell, a scroll, a swipe
    /// the other way): it scrolls what is under it.
    Scroll,
    /// The swipe's: it pulls further, or less far.
    Pulled,
    /// The momentum after letting go of a swipe: taken, so it scrolls
    /// nothing, and moves nothing either.
    Coasting,
}

impl Moved {
    /// Whether the swipe keeps the move from what is under it.
    pub fn taken(self) -> bool {
        self != Self::Scroll
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Deciding,
    Sideways,
    Scroll,
    /// Let go of after going sideways: the rest is momentum.
    Released,
}

/// One gesture, from the fingers touching down until they next do.
#[derive(Debug)]
pub struct Swipe {
    toward: Toward,
    /// How far it must be pulled for letting go to act.
    distance: f32,
    /// How far the fingers have travelled since the gesture began.
    dx: f32,
    dy: f32,
    stage: Stage,
}

impl Swipe {
    pub fn new(toward: Toward, distance: f32) -> Self {
        Self { toward, distance, dx: 0., dy: 0., stage: Stage::Deciding }
    }

    /// The fingers moved, or the momentum after them. A light tap from the
    /// trackpad marks the moment a swipe is pulled far enough to act.
    pub fn moved(&mut self, delta: Point<Pixels>) -> Moved {
        match self.stage {
            Stage::Scroll => return Moved::Scroll,
            Stage::Released => return Moved::Coasting,
            Stage::Deciding | Stage::Sideways => {}
        }
        let armed = self.armed();
        self.dx += f32::from(delta.x);
        self.dy += f32::from(delta.y);
        if self.stage == Stage::Deciding {
            if self.dx.abs().max(self.dy.abs()) < DECIDE {
                return Moved::Scroll;
            }
            // The swipe's way and mostly sideways; anything else scrolls.
            let along = self.along();
            if along <= 0. || along <= self.dy.abs() * 1.5 {
                self.stage = Stage::Scroll;
                return Moved::Scroll;
            }
            self.stage = Stage::Sideways;
        }
        if self.armed() && !armed {
            tick();
        }
        Moved::Pulled
    }

    /// The fingers lifted (`Ended`) or the system took the gesture: how far
    /// the swipe was pulled, and whether it acts. None when it was no swipe.
    pub fn release(&mut self, phase: TouchPhase) -> Option<(f32, bool)> {
        let pull = self.pull()?;
        let acts = self.armed() && phase == TouchPhase::Ended;
        self.stage = Stage::Released;
        Some((pull, acts))
    }

    /// How far it is pulled the way it goes, in pixels, while it is a swipe
    /// held.
    pub fn pull(&self) -> Option<f32> {
        (self.stage == Stage::Sideways).then(|| self.along().max(0.))
    }

    /// Pulled far enough that letting go acts.
    pub fn armed(&self) -> bool {
        self.pull().is_some_and(|pull| pull >= self.distance)
    }

    fn along(&self) -> f32 {
        match self.toward {
            Toward::Left => -self.dx,
            Toward::Right => self.dx,
        }
    }
}

/// A light tap from the trackpad.
fn tick() {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{
            NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime,
            NSHapticFeedbackPerformer as _,
        };
        NSHapticFeedbackManager::defaultPerformer().performFeedbackPattern_performanceTime(
            NSHapticFeedbackPattern::Alignment,
            NSHapticFeedbackPerformanceTime::Now,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    fn moved(swipe: &mut Swipe, x: f32, y: f32) -> Moved {
        swipe.moved(point(px(x), px(y)))
    }

    #[test]
    fn a_few_pixels_decide_between_a_swipe_and_a_scroll() {
        let mut swipe = Swipe::new(Toward::Left, 64.);
        assert_eq!(moved(&mut swipe, -4., 0.), Moved::Scroll);
        assert_eq!(swipe.pull(), None);
        assert_eq!(moved(&mut swipe, -6., 1.), Moved::Pulled);
        assert_eq!(swipe.pull(), Some(10.));

        let mut scroll = Swipe::new(Toward::Left, 64.);
        assert_eq!(moved(&mut scroll, -6., 9.), Moved::Scroll);
        // Decided: a scroll stays one, however sideways it goes on.
        assert_eq!(moved(&mut scroll, -100., 0.), Moved::Scroll);
        assert_eq!(scroll.release(TouchPhase::Ended), None);

        let mut wrong_way = Swipe::new(Toward::Right, 120.);
        assert_eq!(moved(&mut wrong_way, -10., 0.), Moved::Scroll);
    }

    #[test]
    fn it_acts_once_pulled_its_distance_and_not_after_going_back() {
        let mut swipe = Swipe::new(Toward::Right, 120.);
        moved(&mut swipe, 100., 0.);
        assert!(!swipe.armed());
        moved(&mut swipe, 30., 0.);
        assert!(swipe.armed());
        moved(&mut swipe, -200., 0.);
        assert!(!swipe.armed());
        assert_eq!(swipe.release(TouchPhase::Ended), Some((0., false)));

        let mut cancelled = Swipe::new(Toward::Right, 120.);
        moved(&mut cancelled, 130., 0.);
        assert_eq!(cancelled.release(TouchPhase::Cancelled), Some((130., false)));
    }

    #[test]
    fn its_momentum_after_letting_go_is_taken() {
        let mut swipe = Swipe::new(Toward::Right, 120.);
        moved(&mut swipe, 130., 0.);
        assert_eq!(swipe.release(TouchPhase::Ended), Some((130., true)));
        assert_eq!(moved(&mut swipe, 40., 0.), Moved::Coasting);
        assert_eq!(swipe.pull(), None);
    }
}
