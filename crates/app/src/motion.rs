//! Small motions shared by the whole app, so that everything moves alike:
//! things appear by fading in, those in the flow also rise a few pixels,
//! side panels slide in a little. All are short and ease out; none plays
//! again while its element stays on screen.

use std::time::Duration;

use gpui::{
    Animation, AnimationElement, AnimationExt as _, ElementId, IntoElement, Pixels, Styled, ease_out_quint, px,
};

/// Appearing: menus, banners, messages, toasts.
pub const QUICK: Duration = Duration::from_millis(160);
/// Dialogs and side panels, a touch slower as they cover more.
pub const SOFT: Duration = Duration::from_millis(200);
/// A column pushed on or taken off a narrow window, as on a phone.
pub const PUSH: Duration = Duration::from_millis(280);
/// How far something rising travels.
const RISE: f32 = 6.;
/// How far a side panel slides.
const SLIDE: f32 = 16.;

fn eased(duration: Duration) -> Animation {
    Animation::new(duration).with_easing(ease_out_quint())
}

/// Something let go of easing back into place (a swiped message).
pub fn settle() -> Animation {
    eased(QUICK)
}

/// Fade in. For anything, including absolutely placed overlays.
pub fn fade_in<E: IntoElement + Styled + 'static>(
    id: impl Into<ElementId>,
    duration: Duration,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(id, eased(duration), |element, delta| element.opacity(delta))
}

/// Fade in while rising into place. Only for elements in the flow: it
/// positions the element relatively.
pub fn rise_in<E: IntoElement + Styled + 'static>(id: impl Into<ElementId>, element: E) -> AnimationElement<E> {
    element.with_animation(id, eased(QUICK), |element, delta| {
        element.relative().top(px(RISE * (1. - delta))).opacity(delta)
    })
}

/// Fade in while sliding in from the right, for panels at the right edge.
/// Only for elements in the flow.
pub fn slide_in<E: IntoElement + Styled + 'static>(id: impl Into<ElementId>, element: E) -> AnimationElement<E> {
    element.with_animation(id, eased(SOFT), |element, delta| {
        element.relative().left(px(SLIDE * (1. - delta))).opacity(delta)
    })
}

/// How far from its place a column pushed on or taken off a narrow window
/// is, `elapsed` into its slide across `width`: from `from` pixels in
/// to its place, or (`out`) out past the right edge.
///
/// The caller places the column itself, rather than wrapping it in an
/// animation element: state such as a running fade or a scroll bar's is
/// kept by an element's place among the elements with ids, so a column
/// coming out of a wrapper would start all of it over.
pub fn slide_across(elapsed: Duration, width: Pixels, from: f32, out: bool) -> f32 {
    let to = if out { f32::from(width) } else { 0. };
    let delta = ease_out_quint()((elapsed.as_secs_f32() / PUSH.as_secs_f32()).min(1.));
    from + (to - from) * delta
}

/// A slow, endless breathing of opacity: something is going on (recording,
/// sending, typing).
pub fn pulse<E: IntoElement + Styled + 'static>(id: impl Into<ElementId>, element: E) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(1200)).repeat().with_easing(gpui::pulsating_between(0.35, 1.)),
        |element, delta| element.opacity(delta),
    )
}

/// How long a highlighted message takes to fade back.
pub const HIGHLIGHT: Duration = Duration::from_millis(1600);

/// A background that starts at `color` and fades away, for a message jumped to.
pub fn fade_highlight<E: IntoElement + Styled + 'static>(
    id: impl Into<ElementId>,
    color: gpui::Hsla,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(id, Animation::new(HIGHLIGHT).with_easing(gpui::ease_in_out), move |element, delta| {
        element.bg(color.opacity(1. - delta))
    })
}
