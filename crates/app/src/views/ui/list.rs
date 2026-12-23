//! Rows of a list, and the boxes rows are grouped in.

use gpui::{
    AbsoluteLength, AnyElement, App, ClickEvent, DefiniteLength, Div, ElementId, InteractiveElement, Interactivity,
    IntoElement, ParentElement, RenderOnce, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Window, div,
    prelude::FluentBuilder as _, px, relative,
};
use gpui_component::{Icon, h_flex, v_flex};
use gpui_kit_assets::IconName as Lucide;

use super::text::muted;
use crate::theme::{self, TextScale as _};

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
    /// A line above it, from where its text starts (see [`GroupRow`]).
    line_above: bool,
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
            line_above: false,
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
    fn render(mut self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let wrap = self.wrap;
        let text = self.title.map(|title| {
            v_flex()
                .flex_1()
                .min_w_0()
                .when(wrap, |text| text.gap_0p5())
                .child(div().when(!wrap, |title| title.truncate()).child(title))
                .children(self.detail.map(|detail| muted(detail).when(!wrap, |detail| detail.truncate())))
        });
        let leading = self.leading.map(|leading| div().flex_none().child(leading));
        let style = self.base.style();
        let (gap, padding_top) = (style.gap.width, style.padding.top);
        let row = self
            .base
            .when(self.pressable, |row| row.cursor_pointer())
            .when(self.pressable || self.selected, theme::selectable(self.selected))
            .children(leading);
        if !self.line_above {
            return row.children(text).children(self.trailing);
        }
        // The text and what follows it, as tall as the row inside its
        // padding, with the line along the row's top edge over them.
        let mut side = h_flex().flex_1().min_w_0().self_stretch().relative();
        side.style().gap.width = gap;
        let line = super::divider().absolute().left_0().right_0().top(negated(padding_top));
        row.child(side.children(text).children(self.trailing).child(line))
    }
}

/// `length` the other way, for reaching back over a padding of it.
fn negated(length: Option<DefiniteLength>) -> DefiniteLength {
    match length {
        Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(pixels))) => px(-pixels.as_f32()).into(),
        Some(DefiniteLength::Absolute(AbsoluteLength::Rems(rems))) => gpui::rems(-rems.0).into(),
        Some(DefiniteLength::Fraction(fraction)) => DefiniteLength::Fraction(-fraction),
        None => px(0.).into(),
    }
}

/// A row a [`group`] can hold, and how it is set apart from the row above.
pub trait GroupRow: IntoElement + Styled {
    /// The row with a line above it.
    fn with_line_above(self) -> Vec<AnyElement>;
}

impl GroupRow for ListItem {
    /// The line starts where its text does: whatever leads the row (an
    /// icon, an avatar, a checkbox) stands in the margin, as in the
    /// system's lists.
    fn with_line_above(mut self) -> Vec<AnyElement> {
        self.line_above = true;
        vec![self.into_any_element()]
    }
}

impl GroupRow for Div {
    fn with_line_above(self) -> Vec<AnyElement> {
        vec![super::divider().mx_4().into_any_element(), self.into_any_element()]
    }
}

impl GroupRow for Stateful<Div> {
    fn with_line_above(self) -> Vec<AnyElement> {
        vec![super::divider().mx_4().into_any_element(), self.into_any_element()]
    }
}

/// Rows in a rounded box, divided by lines. The first and last rows get the
/// box's corners, so one that highlights fills them: the box doesn't clip
/// its rows to its rounded corners.
pub fn group<E: GroupRow>(rows: impl IntoIterator<Item = E>) -> Div {
    let mut rows = rows.into_iter().peekable();
    let mut group = v_flex().rounded_xl().bg(theme::list_bg());
    let mut first = true;
    while let Some(row) = rows.next() {
        let row = if first { row.rounded_t_xl() } else { row };
        let row = if rows.peek().is_none() { row.rounded_b_xl() } else { row };
        group = if first { group.child(row) } else { group.children(row.with_line_above()) };
        first = false;
    }
    group
}

/// A row of a [`group`] that tells one thing: what it is on the left, the
/// value on the right. Either goes on to more lines when it is long; the
/// value has at least half the row.
pub fn value_row(label: impl IntoElement, value: impl IntoElement) -> Div {
    let value = muted(value).text_body().flex_1().min_w(relative(0.5)).text_right();
    h_flex().items_start().gap_4().px_4().py_2p5().child(div().min_w_0().text_body().child(label)).child(value)
}

/// A radio button's circle.
pub fn radio(checked: bool) -> Div {
    let circle = div().size(px(18.)).flex_none().rounded_full().border_2().flex().items_center().justify_center();
    circle
        .border_color(if checked { theme::accent() } else { theme::text_muted() })
        .when(checked, |this| this.child(div().size(px(8.)).rounded_full().bg(theme::accent())))
}

/// The arrow at a row's end that says it leads somewhere.
pub fn chevron() -> Icon {
    Icon::new(Lucide::ChevronRight).flex_none().size(px(16.)).text_color(theme::text_muted())
}
