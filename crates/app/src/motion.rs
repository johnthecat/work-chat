//! Small motions shared by the whole app, so that everything moves alike:
//! things appear by fading in, those in the flow also rise a few pixels,
//! side panels slide in a little. All are short and ease out; none plays
//! again while its element stays on screen.
//!
//! When the system asks for less motion, nothing rises or slides: things
//! still fade, which moves nothing, and panels and columns are in place at
//! once.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationElement, AnimationExt as _, ElementId, IntoElement, Pixels, Styled, Window, ease_out_quint, px,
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

/// Whether the system asks for less motion.
static REDUCED: AtomicBool = AtomicBool::new(false);

/// Read the system's reduce motion setting. Once, at start: a change
/// applies from the next start.
pub fn init() {
    #[cfg(target_os = "macos")]
    REDUCED.store(
        objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion(),
        Ordering::Relaxed,
    );
    #[cfg(windows)]
    REDUCED.store(windows_reduces_motion(), Ordering::Relaxed);
    // GNOME's switch, which the other desktops' settings follow too. Off
    // the main thread: it starts a program.
    #[cfg(target_os = "linux")]
    std::thread::spawn(|| {
        let output = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "enable-animations"])
            .output();
        let off = output.is_ok_and(|output| output.status.success() && output.stdout.trim_ascii() == b"false");
        REDUCED.store(off, Ordering::Relaxed);
    });
}

/// "Show animations in Windows", off.
#[cfg(windows)]
fn windows_reduces_motion() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut animate = windows::core::BOOL(1);
    // SAFETY: for SPI_GETCLIENTAREAANIMATION the call writes one BOOL
    // through `pvparam`, which points at `animate`, alive for the call.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut animate).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && !animate.as_bool()
}

fn reduced() -> bool {
    REDUCED.load(Ordering::Relaxed)
}

/// How far a motion travels: nothing when the system asks for less.
fn travel(distance: f32) -> f32 {
    if reduced() { 0. } else { distance }
}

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
        element.relative().top(px(travel(RISE) * (1. - delta))).opacity(delta)
    })
}

/// How far along, eased from 0 to 1, a motion begun at `start` is; until
/// it is done it asks for the next frame.
///
/// For moving a view (or anything else keeping state), which the
/// animations above must not wrap: they add an element with an id, and an
/// element keeps its state (a running fade, a scroll bar's, a scrolled
/// offset) by its place among the elements with ids, so a wrapper coming
/// or going starts all of it over. The caller keeps `start` instead.
pub fn progress(start: Instant, duration: Duration, window: &mut Window) -> f32 {
    let done = start.elapsed().as_secs_f32() / duration.as_secs_f32();
    if done >= 1. || reduced() {
        return 1.;
    }
    window.request_animation_frame();
    ease_out_quint()(done)
}

/// Fading in while sliding in from the right, `progress` along: a panel at
/// the right edge. Only for elements in the flow.
pub fn slid_in<E: Styled>(element: E, progress: f32) -> E {
    element.relative().left(px(travel(SLIDE) * (1. - progress))).opacity(progress)
}

/// How far from its place a column pushed on or taken off a narrow window
/// is, `progress` along its slide across `width`: from `from` pixels in
/// to its place, or (`out`) out past the right edge.
pub fn slide_across(progress: f32, width: Pixels, from: f32, out: bool) -> f32 {
    let to = if out { f32::from(width) } else { 0. };
    from + (to - from) * progress
}

/// A slow, endless breathing of opacity: something is going on (recording,
/// sending, typing). A slow fade needs few frames, and it can run for
/// minutes in a busy room, so it is drawn at a capped rate.
pub fn pulse<E: IntoElement + Styled + 'static>(id: impl Into<ElementId>, element: E) -> AnimationElement<E> {
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(1200))
            .repeat()
            .with_max_fps(15.)
            .with_easing(gpui::pulsating_between(0.35, 1.)),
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
