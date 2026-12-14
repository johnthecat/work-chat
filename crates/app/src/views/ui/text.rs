//! Text in its roles: what explains, what qualifies, what went wrong, what
//! heads a section.

use gpui::{Div, FontWeight, IntoElement, ParentElement as _, Styled as _, div, px};
use gpui_component::{Icon, h_flex, v_flex};
use gpui_kit_assets::IconName as Lucide;

use crate::theme::{self, TextScale as _};

/// A line that explains or qualifies the main text: a hint, a detail, a
/// note under a block, a list's empty message.
pub fn muted(content: impl IntoElement) -> Div {
    div().text_small().text_color(theme::text_muted()).child(content)
}

/// A line under a block (a group of rows) about it, in line with its text.
pub fn note(content: impl IntoElement) -> Div {
    muted(content).px_1()
}

/// A smaller muted line: a time, a count, metadata.
pub fn caption(content: impl IntoElement) -> Div {
    div().text_caption().text_color(theme::text_muted()).child(content)
}

/// What went wrong, or what is about to.
pub fn error(content: impl IntoElement) -> Div {
    div().text_small().text_color(theme::danger()).child(content)
}

/// A section's small heading.
pub fn section_title(content: impl IntoElement) -> Div {
    div().text_small().font_weight(FontWeight::SEMIBOLD).text_color(theme::text_muted()).child(content)
}

/// `content` under a [`section_title`].
pub fn titled(title: impl IntoElement, content: impl IntoElement) -> Div {
    v_flex().gap_1p5().child(section_title(title).px_1()).child(content)
}

/// A value over what it is: "@ann:example.org" over "Username".
pub fn field(label: impl IntoElement, value: impl IntoElement) -> Div {
    v_flex().gap_0p5().child(div().text_body().child(value)).child(muted(label))
}

/// A small icon before a muted line: "🔒 Invite only".
pub fn icon_line(icon: Lucide, content: impl IntoElement) -> Div {
    h_flex()
        .gap_1()
        .text_small()
        .text_color(theme::text_muted())
        .child(Icon::new(icon).flex_none().size(px(14.)))
        .child(content)
}

/// Text that does something when pressed, in the link colour.
pub fn link(content: impl IntoElement) -> Div {
    div().text_color(theme::link()).cursor_pointer().child(content)
}

/// Who or what a page is about, at its top: the picture over the name,
/// centred. Further lines (an address, a topic) go after as children.
pub fn hero(picture: impl IntoElement, name: impl IntoElement) -> Div {
    v_flex()
        .items_center()
        .gap_2()
        .text_center()
        .child(picture)
        .child(div().text_display().font_weight(FontWeight::SEMIBOLD).child(name))
}
