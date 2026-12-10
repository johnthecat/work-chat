//! Setting up key backup with a recovery key, or starting over when the
//! recovery key is lost. Ends by showing the new key once.

use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Task, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use work_chat_core::{
    Session,
    recovery::{IdentityReset, ResetApproval},
};

use super::modal::{self, Modal};
use crate::theme::TextScale as _;
use crate::{runtime, theme};

pub enum RecoveryEvent {
    /// Closed; `true` once a new recovery key was made.
    Close(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RecoveryMode {
    /// The account has no key backup yet.
    SetUp,
    /// The recovery key is lost: start over.
    Reset,
}

enum Stage {
    /// Explain, and wait for the user to go ahead.
    Intro,
    Working(&'static str),
    /// The server wants the account password to confirm the reset.
    Password(IdentityReset),
    /// Approving the reset in the browser.
    Browser(IdentityReset),
    /// The new recovery key, shown once.
    Key(SharedString),
}

pub struct RecoveryDialog {
    session: Session,
    mode: RecoveryMode,
    stage: Stage,
    password: Entity<InputState>,
    copied: bool,
    error: Option<SharedString>,
    _task: Option<Task<()>>,
}

impl EventEmitter<RecoveryEvent> for RecoveryDialog {}

impl RecoveryDialog {
    pub fn new(session: Session, mode: RecoveryMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let password = cx.new(|cx| InputState::new(window, cx).placeholder("Password").masked(true));
        cx.subscribe_in(&password, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.finish_reset(cx);
            }
        })
        .detach();
        Self { session, mode, stage: Stage::Intro, password, copied: false, error: None, _task: None }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let session = self.session.clone();
        match self.mode {
            RecoveryMode::SetUp => {
                self.stage = Stage::Working("Backing up your keys\u{2026}");
                let task = runtime::spawn(cx, async move { session.enable_recovery().await });
                self.await_key(task, cx);
            }
            RecoveryMode::Reset => {
                self.stage = Stage::Working("Resetting\u{2026}");
                self._task =
                    Some(runtime::run(cx, async move { session.reset_identity().await }, move |this, result, cx| {
                        match result {
                            Ok(reset) => match reset.approval() {
                                ResetApproval::None => this.finish(reset, None, cx),
                                ResetApproval::Password => this.stage = Stage::Password(reset),
                                ResetApproval::Browser(url) => {
                                    crate::external::open_web(url.as_str());
                                    this.finish(reset.clone(), None, cx);
                                    this.stage = Stage::Browser(reset);
                                }
                            },
                            Err(error) => this.failed(error, cx),
                        }
                        cx.notify();
                    }));
            }
        }
        cx.notify();
    }

    fn finish_reset(&mut self, cx: &mut Context<Self>) {
        let Stage::Password(reset) = &self.stage else { return };
        let password = self.password.read(cx).value().to_string();
        if password.is_empty() {
            self.error = Some("Enter your password.".into());
            cx.notify();
            return;
        }
        let reset = reset.clone();
        self.finish(reset, Some(password), cx);
        self.stage = Stage::Working("Confirming\u{2026}");
        cx.notify();
    }

    fn finish(&mut self, reset: IdentityReset, password: Option<String>, cx: &mut Context<Self>) {
        self.error = None;
        let task = runtime::spawn(cx, async move { reset.finish(password).await });
        self.await_key(task, cx);
    }

    fn await_key(&mut self, task: Task<anyhow::Result<anyhow::Result<String>>>, cx: &mut Context<Self>) {
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|r| r);
            this.update(cx, |this, cx| {
                match result {
                    Ok(key) => this.stage = Stage::Key(key.into()),
                    Err(error) => this.failed(error, cx),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn failed(&mut self, error: anyhow::Error, cx: &mut Context<Self>) {
        // A reset has already deleted the old backup; trying again is safe.
        self.stage = Stage::Intro;
        self.error = Some(format!("{error:#}").into());
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if let Stage::Browser(reset) | Stage::Password(reset) = &self.stage {
            let reset = reset.clone();
            runtime::spawn(cx, async move { reset.cancel().await }).detach();
        }
        cx.emit(RecoveryEvent::Close(matches!(self.stage, Stage::Key(_))));
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Stage::Key(key) = &self.stage {
            cx.write_to_clipboard(ClipboardItem::new_string(key.to_string()));
            self.copied = true;
            cx.notify();
        }
    }

    fn title(&self) -> &'static str {
        match (&self.stage, self.mode) {
            (Stage::Key(_), _) => "Your recovery key",
            (_, RecoveryMode::SetUp) => "Back up your encryption keys",
            (_, RecoveryMode::Reset) => "Reset your encryption identity",
        }
    }

    /// `mono`: the theme’s monospace font, for the key.
    fn body(&self, mono: gpui::SharedString) -> gpui::AnyElement {
        let waiting = |text: &'static str| {
            h_flex()
                .gap_3()
                .py_2()
                .child(Spinner::new())
                .child(div().text_small().text_color(theme::text_muted()).child(text))
                .into_any_element()
        };
        match &self.stage {
            Stage::Intro => match self.mode {
                RecoveryMode::SetUp => text(
                    "Your encryption keys are kept on the server, locked with a recovery key that \
                     only you have. With it you can read your message history on a new device, \
                     or if you lose this one.",
                )
                .into_any_element(),
                RecoveryMode::Reset => v_flex()
                    .gap_2()
                    .child(text(
                        "Do this only if you have no other signed-in device and lost your \
                         recovery key.",
                    ))
                    .child(div().text_small().line_height(px(20.)).text_color(theme::danger()).child(
                        "Messages you can\u{2019}t read on this device now will stay \
                                 unreadable. Your other devices and the people you verified \
                                 will have to verify you again.",
                    ))
                    .into_any_element(),
            },
            Stage::Working(label) => waiting(label),
            Stage::Password(_) => v_flex()
                .gap_2()
                .child(text("Enter your account password to confirm."))
                .child(Input::new(&self.password))
                .into_any_element(),
            Stage::Browser(_) => waiting("Approve the reset on the page that opened in your browser."),
            Stage::Key(key) => v_flex()
                .gap_3()
                .child(text(
                    "Save this key somewhere safe, such as a password manager. It is shown only \
                     once, and nobody can recover it for you.",
                ))
                .child(
                    div()
                        .id("recovery-key")
                        .p_3()
                        .rounded_lg()
                        .bg(theme::hover())
                        .font_family(mono.clone())
                        .text_body()
                        .line_height(px(22.))
                        .child(key.clone()),
                )
                .when(self.copied, |this| {
                    this.child(
                        div()
                            .text_caption()
                            .text_color(theme::text_muted())
                            .child("Copied. Clear your clipboard once it\u{2019}s saved."),
                    )
                })
                .into_any_element(),
        }
    }

    fn buttons(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let row = h_flex().justify_end().gap_2();
        let cancel = Button::new("recovery-cancel")
            .ghost()
            .label("Cancel")
            .on_click(cx.listener(|this, _, _, cx| this.close(cx)));
        match &self.stage {
            Stage::Intro => row.child(cancel).child(
                match self.mode {
                    RecoveryMode::SetUp => Button::new("recovery-start").primary().label("Set up"),
                    RecoveryMode::Reset => Button::new("recovery-start").danger().label("Reset"),
                }
                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            ),
            Stage::Working(_) => row.child(cancel.disabled(true)),
            Stage::Password(_) => row.child(cancel).child(
                Button::new("recovery-confirm")
                    .danger()
                    .label("Confirm reset")
                    .on_click(cx.listener(|this, _, _, cx| this.finish_reset(cx))),
            ),
            Stage::Browser(_) => row.child(cancel),
            Stage::Key(_) => row
                .child(
                    Button::new("recovery-copy")
                        .outline()
                        .label("Copy")
                        .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                )
                .child(
                    Button::new("recovery-done")
                        .primary()
                        .label("I saved it")
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                ),
        }
        .into_any_element()
    }
}

fn text(content: &'static str) -> impl IntoElement {
    div().text_body().line_height(px(20.)).child(content)
}

impl Render for RecoveryDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Modal::new("recovery", modal::call(cx, |this, _, cx| this.close(cx)))
            .title(self.title())
            .width(px(460.))
            .keep_on_backdrop_press()
            .gap_4()
            .child(self.body(gpui_component::ActiveTheme::theme(&**cx).mono_font_family.clone()))
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_small().text_color(theme::danger()).child(error))
            })
            .child(self.buttons(cx))
    }
}
