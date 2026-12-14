//! A small form over the window: a title, a few text fields, Save.
//! Used to rename a room or yourself, set alert keywords, change the
//! password, and write a poll.

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Window, div, px,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    v_flex,
};

use super::modal::{self, Modal};
use crate::theme;
use crate::theme::TextScale as _;

pub enum EditEvent {
    /// The fields' values, in order.
    Save(Vec<String>),
    Close,
}

/// One text field of the form.
pub struct Field {
    pub label: SharedString,
    pub value: String,
    pub placeholder: SharedString,
    /// Typed text shows as dots (passwords).
    pub masked: bool,
}

impl Field {
    pub fn text(label: impl Into<SharedString>, value: impl Into<String>) -> Self {
        Self { label: label.into(), value: value.into(), placeholder: SharedString::default(), masked: false }
    }

    pub fn secret(label: impl Into<SharedString>) -> Self {
        Self { label: label.into(), value: String::new(), placeholder: SharedString::default(), masked: true }
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }
}

pub struct EditDialog {
    title: SharedString,
    /// A line under the title saying what the form does.
    description: Option<SharedString>,
    save_label: SharedString,
    fields: Vec<(SharedString, Entity<InputState>)>,
    /// Yes/no choices under the fields.
    checks: Vec<(SharedString, bool)>,
    pub busy: bool,
    pub error: Option<SharedString>,
    focused: bool,
}

impl EventEmitter<EditEvent> for EditDialog {}

impl EditDialog {
    /// Saving failed: take input again, showing why.
    pub fn fail(&mut self, error: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(error.into());
        cx.notify();
    }

    pub fn with_fields(
        title: impl Into<SharedString>,
        fields: Vec<Field>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let fields = fields
            .into_iter()
            .map(|field| {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(field.placeholder)
                        .masked(field.masked)
                        .default_value(field.value)
                });
                (field.label, input)
            })
            .collect();
        Self {
            title: title.into(),
            description: None,
            save_label: t!("common-save").into(),
            fields,
            checks: Vec::new(),
            busy: false,
            error: None,
            focused: false,
        }
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Add a yes/no choice; read it with `checked` when saving.
    pub fn check(mut self, label: impl Into<SharedString>, value: bool) -> Self {
        self.checks.push((label.into(), value));
        self
    }

    /// The choice added `ix`-th with `check`.
    pub fn checked(&self, ix: usize) -> bool {
        self.checks.get(ix).is_some_and(|(_, value)| *value)
    }

    pub fn save_label(mut self, label: impl Into<SharedString>) -> Self {
        self.save_label = label.into();
        self
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let values = self.fields.iter().map(|(_, input)| input.read(cx).value().to_string()).collect();
        self.busy = true;
        self.error = None;
        cx.emit(EditEvent::Save(values));
        cx.notify();
    }
}

impl Render for EditDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused {
            self.focused = true;
            if let Some((_, first)) = self.fields.first() {
                first.update(cx, |input, cx| input.focus(window, cx));
            }
        }
        Modal::new("edit-dialog", modal::emit(cx, || EditEvent::Close))
            .title(self.title.clone())
            .width(px(440.))
            .children(
                self.description
                    .clone()
                    .map(|description| div().text_small().text_color(theme::text_muted()).child(description)),
            )
            .children(self.fields.iter().map(|(label, input)| {
                v_flex()
                    .gap_1()
                    .child(div().text_small().text_color(theme::text_muted()).child(label.clone()))
                    .child(Input::new(input))
            }))
            .children(self.checks.iter().enumerate().map(|(ix, (label, value))| {
                Checkbox::new(("edit-check", ix)).checked(*value).label(label.clone()).on_click(cx.listener(
                    move |this, checked: &bool, _, cx| {
                        if let Some(check) = this.checks.get_mut(ix) {
                            check.1 = *checked;
                        }
                        cx.notify();
                    },
                ))
            }))
            .error(self.error.clone())
            .footer(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("edit-cancel")
                            .ghost()
                            .label(t!("common-cancel"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(EditEvent::Close))),
                    )
                    .child(
                        Button::new("edit-save")
                            .primary()
                            .label(self.save_label.clone())
                            .loading(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}
