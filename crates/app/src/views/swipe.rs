//! A two-finger sideways swipe on the trackpad, as on a phone: a message
//! pulled to the left to reply to it, a column pulled to the right to take
//! it off. The fingers' first few pixels decide whether it is a swipe or a
//! scroll. Trackpad gestures only: a mouse wheel never swipes.

use gpui::{Pixels, Point};

/// How far the travel must go before the gesture counts as sideways or not.
const DECIDE: f32 = 8.;

/// The way a swipe pulls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toward {
    Left,
    Right,
}

/// What a move made of the gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    /// Too little travel yet to tell.
    Undecided,
    /// A swipe: it takes the move, so nothing under it scrolls.
    Swiping,
    /// A scroll, or a swipe the other way: let it go.
    NotSwipe,
}

/// One gesture, from the fingers touching down.
#[derive(Debug)]
pub struct Swipe {
    toward: Toward,
    /// How far it must be pulled for letting go to act.
    distance: f32,
    /// How far the fingers have travelled since the gesture began.
    dx: f32,
    dy: f32,
    sideways: bool,
}

impl Swipe {
    pub fn new(toward: Toward, distance: f32) -> Self {
        Self { toward, distance, dx: 0., dy: 0., sideways: false }
    }

    /// The fingers moved. A light tap from the trackpad marks the moment a
    /// swipe is pulled far enough to act.
    pub fn moved(&mut self, delta: Point<Pixels>) -> Moved {
        let armed = self.armed();
        self.dx += f32::from(delta.x);
        self.dy += f32::from(delta.y);
        if !self.sideways {
            if self.dx.abs().max(self.dy.abs()) < DECIDE {
                return Moved::Undecided;
            }
            // The swipe's way and mostly sideways; anything else scrolls.
            let along = self.along();
            if along <= 0. || along <= self.dy.abs() * 1.5 {
                return Moved::NotSwipe;
            }
            self.sideways = true;
        }
        if self.armed() && !armed {
            tick();
        }
        Moved::Swiping
    }

    /// Whether it was found to be a swipe.
    pub fn is_sideways(&self) -> bool {
        self.sideways
    }

    /// How far it is pulled the way it goes, in pixels.
    pub fn pull(&self) -> f32 {
        if self.sideways { self.along().max(0.) } else { 0. }
    }

    /// Pulled far enough that letting go acts.
    pub fn armed(&self) -> bool {
        self.sideways && self.pull() >= self.distance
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
        assert_eq!(moved(&mut swipe, -4., 0.), Moved::Undecided);
        assert_eq!(moved(&mut swipe, -6., 1.), Moved::Swiping);
        assert_eq!(swipe.pull(), 10.);

        let mut scroll = Swipe::new(Toward::Left, 64.);
        assert_eq!(moved(&mut scroll, -6., 9.), Moved::NotSwipe);

        let mut wrong_way = Swipe::new(Toward::Right, 120.);
        assert_eq!(moved(&mut wrong_way, -10., 0.), Moved::NotSwipe);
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
        assert_eq!(swipe.pull(), 0.);
    }
}
