//! What shows while there is nothing to show yet: loading, waiting, empty.

use gpui::{Div, IntoElement, ParentElement as _, Styled as _, div};
use gpui_component::{h_flex, spinner::Spinner, v_flex};

use super::text::muted;

/// A spinner across a list, where more is loading.
pub fn spinner_row() -> Div {
    h_flex().justify_center().py_3().child(Spinner::new())
}

/// A spinner beside what is being waited for.
pub fn waiting(message: impl IntoElement) -> Div {
    h_flex().gap_3().py_2().child(Spinner::new()).child(muted(message))
}

/// A list's message when it has nothing in it.
pub fn empty(message: impl IntoElement) -> Div {
    muted(message).p_4()
}

/// `content` in the middle of all the room there is, stacked.
pub fn centered(content: impl IntoElement) -> Div {
    v_flex().size_full().items_center().justify_center().gap_3().child(content)
}

/// A layer over its parent, centring what it holds: a play button over a
/// video, a spinner over an image.
pub fn cover() -> Div {
    div().absolute().inset_0().flex().items_center().justify_center()
}
