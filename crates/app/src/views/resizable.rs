//! A side panel the user resizes by dragging its edge.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Axis, Context, Div, DragMoveEvent, ElementId, InteractiveElement as _,
    IntoElement, ParentElement, Pixels, Render, RenderOnce, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_base::{HandleEdge, InteractiveElementExt as _, ResizeHandleContext, ResizeHandleState, resize_handle};

use crate::theme;

type OnResize = Rc<dyn Fn(Pixels, &mut Window, &mut App)>;

/// A panel as wide as the caller says, with a handle on its right edge
/// that drags that width within a range. A double click on the handle asks for
/// the default width back.
///
/// The width is the caller's to keep (and to save): it comes in through
/// [`ResizablePanel::new`] and every change goes out through
/// [`ResizablePanel::on_resize`]. The handle is the panel's divider line,
/// so the panel needs no border of its own on that edge.
#[derive(IntoElement)]
pub struct ResizablePanel {
    id: ElementId,
    width: Pixels,
    min: Pixels,
    max: Pixels,
    default: Pixels,
    on_resize: Option<OnResize>,
    base: Div,
}

impl ResizablePanel {
    /// A panel resized from its right edge, held between `min`
    /// and `max`; `default` is the width a double click restores.
    pub fn new(id: impl Into<ElementId>, width: Pixels, min: Pixels, max: Pixels, default: Pixels) -> Self {
        Self { id: id.into(), width, min, max: max.max(min), default, on_resize: None, base: div() }
    }

    /// Called with each new width while the edge is dragged, and with the
    /// default one on a double click.
    pub fn on_resize(mut self, on_resize: impl Fn(Pixels, &mut Window, &mut App) + 'static) -> Self {
        self.on_resize = Some(Rc::new(on_resize));
        self
    }
}

/// The width a pointer at `x` asks for, for a panel starting at `left`,
/// kept within `min..=max` and on whole pixels.
fn wanted_width(x: Pixels, left: Pixels, min: Pixels, max: Pixels) -> Pixels {
    (x - left).round().clamp(min, max)
}

impl RenderOnce for ResizablePanel {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Self { id, width, min, max, default, on_resize, base } = self;
        let drag = ResizeDrag(id.clone());
        let handle = resize_handle::<ResizeDrag, ResizeDrag>(id.clone(), Axis::Horizontal)
            .inside(HandleEdge::Trailing)
            .with_appearance(Rc::new(handle_line))
            .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
            .when_some(on_resize.clone(), |handle, on_resize| {
                handle.on_double_click(move |_, window, cx| on_resize(default, window, cx))
            });
        base.relative()
            .flex_none()
            .h_full()
            .w(width.clamp(min, max))
            .when_some(on_resize, |this, on_resize| {
                this.on_drag_move(move |event: &DragMoveEvent<ResizeDrag>, window, cx| {
                    // Another panel's edge is being dragged.
                    if event.drag(cx).0 != id {
                        return;
                    }
                    let bounds = event.bounds;
                    let wanted = wanted_width(event.event.position.x, bounds.left(), min, max);
                    if wanted != bounds.size.width {
                        on_resize(wanted, window, cx);
                    }
                })
            })
            .child(handle)
    }
}

impl ParentElement for ResizablePanel {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements);
    }
}

impl Styled for ResizablePanel {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        self.base.style()
    }
}

/// What a drag of a panel's edge carries: which panel it is.
#[derive(Clone)]
struct ResizeDrag(ElementId);

impl Render for ResizeDrag {
    /// The edge itself follows the pointer; nothing else is drawn.
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// The handle's line: the panel's divider at rest, the accent colour while
/// the pointer is on it or dragging it.
fn handle_line(handle: &ResizeHandleContext, _: &mut Window, _: &mut App) -> Option<AnyElement> {
    let color = match handle.state() {
        ResizeHandleState::Idle => theme::divider(),
        ResizeHandleState::Hovered => theme::accent().opacity(0.6),
        ResizeHandleState::Pressed | ResizeHandleState::Dragging => theme::accent(),
    };
    Some(div().flex_none().h_full().w(px(1.)).bg(color).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_width_follows_the_pointer_within_its_range() {
        let (min, max) = (px(200.), px(500.));
        let width = |x: f32| wanted_width(px(x), px(80.), min, max);
        assert_eq!(width(380.4), px(300.));
        assert_eq!(width(100.), min);
        assert_eq!(width(900.), max);
    }
}
