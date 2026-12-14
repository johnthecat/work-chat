//! Rows of a list, and the boxes rows are grouped in.

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, InteractiveElement, Interactivity, IntoElement, ParentElement,
    RenderOnce, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::{Icon, h_flex, v_flex};
use gpui_kit_assets::IconName as Lucide;

use super::text::muted;
use crate::theme;

/// A row of a list: something before it (an avatar, an icon), its title,
/// a muted line under the title, and whatever follows (children: a time, a
/// button, a chevron). Pressable once it has [`ListItem::on_click`], when
/// it highlights under the pointer; [`ListItem::selected`] marks the one
/// chosen.
///
/// Without a title it lays out only its leading element and children,
/// for rows that arrange their own middle.
#[derive(IntoElement)]
pub struct ListItem {
    base: Stateful<Div>,
    leading: Option<AnyElement>,
    title: Option<AnyElement>,
    detail: Option<AnyElement>,
    trailing: Vec<AnyElement>,
    selected: bool,
    pressable: bool,
    wrap: bool,
}

impl ListItem {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            base: h_flex().id(id).gap_3(),
            leading: None,
            title: None,
            detail: None,
            trailing: Vec::new(),
            selected: false,
            pressable: false,
            wrap: false,
        }
    }

    /// A row of a [`group`], inset from the box's edges.
    pub fn in_group(id: impl Into<ElementId>) -> Self {
        Self::new(id).px_4().py_2p5()
    }

    /// Lets the title and detail run onto more lines, for a description
    /// rather than a name.
    pub fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }

    /// Before the title: an avatar, an icon, a checkbox.
    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    /// The main line, cut short with an ellipsis when it doesn't fit.
    pub fn title(mut self, title: impl IntoElement) -> Self {
        self.title = Some(title.into_any_element());
        self
    }

    /// A muted line under the title, cut short like it.
    pub fn detail(mut self, detail: impl IntoElement) -> Self {
        self.detail = Some(detail.into_any_element());
        self
    }

    /// The row chosen among the list's.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Runs on a press with the primary button and no modifier (a
    /// right-click or ctrl-click is left to a menu).
    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.pressable = true;
        self.base = self.base.on_click(move |event, window, cx| {
            if event.standard_click() {
                handler(event, window, cx);
            }
        });
        self
    }
}

impl Styled for ListItem {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for ListItem {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for ListItem {}

impl ParentElement for ListItem {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.trailing.extend(elements);
    }
}

impl RenderOnce for ListItem {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let wrap = self.wrap;
        let text = self.title.map(|title| {
            v_flex()
                .flex_1()
                .min_w_0()
                .when(wrap, |text| text.gap_0p5())
                .child(div().when(!wrap, |title| title.truncate()).child(title))
                .children(self.detail.map(|detail| muted(detail).when(!wrap, |detail| detail.truncate())))
        });
        self.base
            .when(self.pressable, |row| row.cursor_pointer())
            .when(self.pressable || self.selected, theme::selectable(self.selected))
            .children(self.leading.map(|leading| div().flex_none().child(leading)))
            .children(text)
            .children(self.trailing)
    }
}

/// Rows in a rounded box, divided by lines. The first and last rows get the
/// box's corners, so one that highlights fills them: the box doesn't clip
/// its rows to its rounded corners.
pub fn group<E: IntoElement + Styled>(rows: impl IntoIterator<Item = E>) -> Div {
    let mut rows = rows.into_iter().peekable();
    let mut group = v_flex().rounded_xl().bg(theme::list_bg());
    let mut first = true;
    while let Some(row) = rows.next() {
        if !first {
            group = group.child(super::divider().mx_4());
        }
        let row = if first { row.rounded_t_xl() } else { row };
        group = group.child(if rows.peek().is_none() { row.rounded_b_xl() } else { row });
        first = false;
    }
    group
}

/// A radio button's circle.
pub fn radio(checked: bool) -> Div {
    div()
        .size(px(18.))
        .flex_none()
        .rounded_full()
        .border_2()
        .border_color(if checked { theme::accent() } else { theme::text_muted() })
        .flex()
        .items_center()
        .justify_center()
        .when(checked, |this| this.child(div().size(px(8.)).rounded_full().bg(theme::accent())))
}

/// The arrow at a row's end that says it leads somewhere.
pub fn chevron() -> Icon {
    Icon::new(Lucide::ChevronRight).flex_none().size(px(16.)).text_color(theme::text_muted())
}
