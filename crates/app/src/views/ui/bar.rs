//! Bars across a column.

use gpui::{Div, ParentElement as _, Styled as _, px};
use gpui_component::h_flex;

use super::super::{layout::HEADER_HEIGHT, window};
use crate::theme;

/// A column's header: as tall as the others beside it so their edges line
/// up, a divider below, and the window moves by it where it is empty.
pub fn header_bar() -> Div {
    h_flex()
        .relative()
        .h(px(HEADER_HEIGHT))
        .flex_none()
        .border_b_1()
        .border_color(theme::divider())
        .child(window::drag::area())
}

/// A bar across the top of a pane about something to see or act on (a
/// pinned message, a join request, a warning): what is before it, its
/// title and detail, then its buttons as children.
pub fn banner(id: impl Into<gpui::ElementId>) -> super::ListItem {
    use gpui::prelude::FluentBuilder as _;
    super::ListItem::new(id).flex_none().px_4().py_2().map(theme::top_bar)
}
