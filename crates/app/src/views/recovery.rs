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
    v_flex,
};
use work_chat_core::{
    Session,
    recovery::{IdentityReset, ResetApproval},
};

use super::modal::{self, Modal, text, waiting};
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
    Working(String),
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
        let password = cx.new(|cx| InputState::new(window, cx).placeholder(t!("common-password")).masked(true));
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
                self.stage = Stage::Working(t!("recovery-backing-up"));
                self.await_key(async move { session.enable_recovery().await }, cx);
            }
            RecoveryMode::Reset => {
                self.stage = Stage::Working(t!("recovery-resetting"));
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
            self.error = Some(t!("recovery-password-empty").into());
            cx.notify();
            return;
        }
        let reset = reset.clone();
        self.finish(reset, Some(password), cx);
        self.stage = Stage::Working(t!("recovery-confirming"));
        cx.notify();
    }

    fn finish(&mut self, reset: IdentityReset, password: Option<String>, cx: &mut Context<Self>) {
        self.error = None;
        self.await_key(async move { reset.finish(password).await }, cx);
    }

    fn await_key(
        &mut self,
        key: impl Future<Output = anyhow::Result<String>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self._task = Some(runtime::run(cx, key, |this, result, cx| {
            match result {
                Ok(key) => this.stage = Stage::Key(key.into()),
                Err(error) => this.failed(error, cx),
            }
            cx.notify();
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

    fn title(&self) -> String {
        match (&self.stage, self.mode) {
            (Stage::Key(_), _) => t!("recovery-key-title"),
            (_, RecoveryMode::SetUp) => t!("common-back-up-keys"),
            (_, RecoveryMode::Reset) => t!("recovery-reset-title"),
        }
    }

    /// `mono`: the theme’s monospace font, for the key.
    fn body(&self, mono: gpui::SharedString) -> gpui::AnyElement {
        match &self.stage {
            Stage::Intro => match self.mode {
                RecoveryMode::SetUp => text(t!("recovery-set-up-description")).into_any_element(),
                RecoveryMode::Reset => v_flex()
                    .gap_2()
                    .child(text(t!("recovery-reset-description")))
                    .child(
                        div()
                            .text_small()
                            .line_height(px(20.))
                            .text_color(theme::danger())
                            .child(t!("recovery-reset-warning")),
                    )
                    .into_any_element(),
            },
            Stage::Working(label) => waiting(label.clone()).into_any_element(),
            Stage::Password(_) => v_flex()
                .gap_2()
                .child(text(t!("recovery-password-prompt")))
                .child(Input::new(&self.password))
                .into_any_element(),
            Stage::Browser(_) => waiting(t!("recovery-approve-in-browser")).into_any_element(),
            Stage::Key(key) => v_flex()
                .gap_3()
                .child(text(t!("recovery-key-description")))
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
                    this.child(div().text_caption().text_color(theme::text_muted()).child(t!("recovery-copied")))
                })
                .into_any_element(),
        }
    }

    fn buttons(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let row = h_flex().justify_end().gap_2();
        let cancel = Button::new("recovery-cancel")
            .ghost()
            .label(t!("common-cancel"))
            .on_click(cx.listener(|this, _, _, cx| this.close(cx)));
        match &self.stage {
            Stage::Intro => row.child(cancel).child(
                match self.mode {
                    RecoveryMode::SetUp => Button::new("recovery-start").primary().label(t!("common-set-up")),
                    RecoveryMode::Reset => Button::new("recovery-start").danger().label(t!("recovery-reset")),
                }
                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            ),
            Stage::Working(_) => row.child(cancel.disabled(true)),
            Stage::Password(_) => row.child(cancel).child(
                Button::new("recovery-confirm")
                    .danger()
                    .label(t!("recovery-confirm"))
                    .on_click(cx.listener(|this, _, _, cx| this.finish_reset(cx))),
            ),
            Stage::Browser(_) => row.child(cancel),
            Stage::Key(_) => row
                .child(
                    Button::new("recovery-copy")
                        .outline()
                        .label(t!("recovery-copy"))
                        .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                )
                .child(
                    Button::new("recovery-done")
                        .primary()
                        .label(t!("recovery-saved"))
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                ),
        }
        .into_any_element()
    }
}

impl Render for RecoveryDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Modal::new("recovery", modal::call(cx, |this, _, cx| this.close(cx)))
            .title(self.title())
            .width(px(460.))
            .keep_on_backdrop_press()
            .gap_4()
            .child(self.body(gpui_component::ActiveTheme::theme(&**cx).mono_font_family.clone()))
            .error(self.error.clone())
            .footer(self.buttons(cx))
    }
}
