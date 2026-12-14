//! Small shapes that carry a meaning: a disc behind an icon, a counter, a
//! pill, a quote's edge, a progress bar, a dividing line.

use gpui::{Div, FontWeight, Hsla, IntoElement, ParentElement as _, Styled as _, div, px, relative};
use gpui_component::{Icon, v_flex};
use gpui_kit_assets::IconName as Lucide;

use crate::theme::{self, TextScale as _};

/// An icon in a round tile `size` across, standing in for an avatar or
/// marking a file, a call, a play button. Set its colours on the tile: the
/// icon takes the text colour.
pub fn icon_disc(icon: Lucide, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px((size / 2.).round())))
}

/// A count on the accent colour: unread messages.
pub fn badge(count: impl IntoElement) -> Div {
    div()
        .min_w(px(18.))
        .h(px(18.))
        .px_1()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme::accent())
        .text_color(theme::on_accent())
        .text_caption()
        .child(count)
}

/// A short label floating over the chat: a day's date.
pub fn pill(content: impl IntoElement) -> Div {
    div()
        .px_3()
        .py(px(4.))
        .rounded_xl()
        .bg(theme::pill_bg())
        .text_small()
        .font_weight(FontWeight::MEDIUM)
        .child(content)
}

/// What is being answered, edited or pinned: whose, then one line of it,
/// behind an accent edge.
pub fn quote(title: impl IntoElement, text: impl IntoElement) -> Div {
    v_flex()
        .min_w_0()
        .border_l_2()
        .border_color(theme::accent())
        .pl_2()
        .text_small()
        .child(div().truncate().font_weight(FontWeight::SEMIBOLD).text_color(theme::link()).child(title))
        .child(div().truncate().child(text))
}

/// A thin bar filled to `fraction` (0 to 1) in `fill`, on a track of the
/// divider colour (set another as its background).
pub fn progress(fraction: f32, fill: Hsla) -> Div {
    div()
        .h(px(4.))
        .rounded_full()
        .bg(theme::divider())
        .child(div().h_full().rounded_full().bg(fill).w(relative(fraction.clamp(0., 1.))))
}

/// A hairline across, between rows.
pub fn divider() -> Div {
    div().h(px(1.)).flex_none().bg(theme::divider())
}
