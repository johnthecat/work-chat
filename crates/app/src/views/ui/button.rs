//! Buttons as the app uses them.

use gpui::{Div, ElementId, SharedString, Styled as _, px};
use gpui_component::{
    Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
};
use gpui_kit_assets::IconName as Lucide;

/// A button that is only an icon, saying what it does on hover.
pub fn icon_button(id: impl Into<ElementId>, icon: Lucide, tip: impl Into<SharedString>) -> Button {
    Button::new(id).ghost().icon(Icon::new(icon)).on_hover(super::super::float::tip(tip))
}

/// The ✕ that closes a panel or dialog.
pub fn close_button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(Icon::new(Lucide::X).size(px(18.)))
        .on_hover(super::super::float::tip(t!("common-close")))
}

/// "Cancel", beside a dialog's main button.
pub fn cancel_button(id: impl Into<ElementId>) -> Button {
    Button::new(id).ghost().label(t!("common-cancel"))
}

/// A dialog's buttons, at its end: the dismissing one first, the main one
/// last.
pub fn buttons() -> Div {
    h_flex().justify_end().gap_2()
}
