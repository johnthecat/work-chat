//! The verification dialog: accept a request, then either let the other
//! device scan a QR code or compare seven emoji, and confirm or reject.

use gpui::{
    AnyElement, Context, Div, EventEmitter, Image, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Task, Window, div, px,
};
use gpui_component::{
    Disableable as _, Icon,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use std::sync::Arc;
use work_chat_core::verification::{Verification, VerificationStep};

use super::modal::{self, Modal, text};
use super::qr_login::{code_image, code_tile};
use super::ui::{self, waiting};
use crate::theme::TextScale as _;
use crate::{runtime, theme};

pub enum VerificationEvent {
    Close,
}

pub struct VerificationDialog {
    verification: Verification,
    /// Who is on the other side, for a different person.
    other: SharedString,
    step: Option<VerificationStep>,
    /// The QR code being shown, decoded once.
    qr_image: Option<Arc<Image>>,
    busy: bool,
    error: Option<SharedString>,
    _steps: Task<()>,
}

impl EventEmitter<VerificationEvent> for VerificationDialog {}

impl VerificationDialog {
    pub fn new(verification: Verification, cx: &mut Context<Self>) -> Self {
        let steps_task = runtime::follow(
            cx,
            || verification.steps(),
            move |this, step, cx| {
                if this.step.as_ref() != Some(&step) {
                    // A new step answers whatever we were waiting for.
                    this.busy = false;
                    if let VerificationStep::ShowQr(svg) = &step {
                        this.qr_image = Some(code_image(svg));
                    }
                    this.step = Some(step);
                    cx.notify();
                }
            },
        );
        Self {
            other: verification.other_user_id().to_string().into(),
            verification,
            step: None,
            qr_image: None,
            busy: false,
            error: None,
            _steps: steps_task,
        }
    }

    fn finished(&self) -> bool {
        self.step.as_ref().is_some_and(VerificationStep::is_final)
    }

    /// Close the dialog, cancelling the verification if it is still going.
    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.finished() {
            let verification = self.verification.clone();
            runtime::spawn(cx, async move { verification.cancel().await }).detach();
        }
        cx.emit(VerificationEvent::Close);
    }

    fn act(&mut self, answer: Answer, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let verification = self.verification.clone();
        let work = async move {
            match answer {
                Answer::Accept => verification.accept().await,
                Answer::Confirm => verification.confirm().await,
                Answer::Mismatch => verification.mismatch().await,
                Answer::UseEmoji => verification.use_emoji().await,
            }
        };
        runtime::run(cx, work, move |this, result, cx| {
            if let Err(error) = result {
                this.busy = false;
                this.error = Some(format!("{error:#}").into());
            }
            cx.notify();
        })
        .detach();
    }

    fn title(&self) -> SharedString {
        self.whom(t!("verify-title-self"), |name| t!("verify-title", name = name)).into()
    }

    /// `own` when verifying one's own device, else what `other` says
    /// about the other person.
    fn whom(&self, own: String, other: impl FnOnce(&str) -> String) -> String {
        if self.verification.is_self_verification() { own } else { other(&self.other) }
    }

    fn body(&self) -> AnyElement {
        match &self.step {
            None | Some(VerificationStep::Starting) => waiting(t!("verify-preparing")).into_any_element(),
            Some(VerificationStep::ShowQr(_)) => v_flex()
                .gap_3()
                .items_center()
                .child(text(self.whom(t!("verify-scan-self"), |name| t!("verify-scan", name = name))))
                .children(self.qr_image.clone().map(|image| code_tile(image, 220.)))
                .into_any_element(),
            Some(VerificationStep::QrScanned) => {
                text(self.whom(t!("verify-scanned-self"), |name| t!("verify-scanned", name = name))).into_any_element()
            }
            Some(VerificationStep::Waiting) => {
                waiting(self.whom(t!("verify-waiting-self"), |name| t!("verify-waiting", name = name)))
                    .into_any_element()
            }
            Some(VerificationStep::Incoming { device }) => {
                let device = device.as_ref().map(|device| match &device.name {
                    Some(name) => format!("{name} · {}", device.id),
                    None => device.id.clone(),
                });
                let device = device.map(|device| {
                    let icon = Icon::new(Lucide::Monitor).size(px(18.));
                    well().flex().items_center().gap_2().child(icon).child(div().text_body().child(device))
                });
                v_flex()
                    .gap_3()
                    .child(text(self.whom(t!("verify-incoming-self"), |name| t!("verify-incoming", name = name))))
                    .children(device)
                    .into_any_element()
            }
            Some(VerificationStep::Compare(emoji)) => v_flex()
                .gap_4()
                .child(text(t!("verify-compare")))
                .child(h_flex().justify_center().gap_1().children(emoji.iter().map(|emoji| {
                    v_flex()
                        .w(px(56.))
                        .items_center()
                        .gap_1()
                        .child(div().text_size(theme::font::EMOJI_LARGE).child(emoji.symbol))
                        .child(ui::caption(emoji.description))
                })))
                .into_any_element(),
            Some(VerificationStep::Confirmed) => waiting(t!("verify-confirming")).into_any_element(),
            Some(VerificationStep::Done) => v_flex()
                .items_center()
                .gap_3()
                .py_2()
                .child(Icon::new(Lucide::ShieldCheck).size(px(48.)).text_color(theme::success()))
                .child(text(self.whom(t!("verify-done-self"), |name| t!("verify-done", name = name))))
                .into_any_element(),
            Some(VerificationStep::Cancelled { reason, by_us }) => v_flex()
                .gap_2()
                .child(text(if *by_us { t!("verify-cancelled") } else { t!("verify-cancelled-by-them") }))
                .children(crate::summary::cancel_reason(*reason).map(ui::caption))
                .into_any_element(),
        }
    }

    /// A button that gives `answer`, held while one is on its way.
    fn answer(&self, id: &'static str, label: String, answer: Answer, cx: &mut Context<Self>) -> Button {
        Button::new(id)
            .label(label)
            .disabled(self.busy)
            .on_click(cx.listener(move |this, _, _, cx| this.act(answer, cx)))
    }

    fn buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.busy;
        let close = cx.listener(|this, _, _, cx| this.close(cx));
        let row = ui::buttons();
        match &self.step {
            Some(VerificationStep::Incoming { .. }) => row
                .child(Button::new("decline").ghost().label(t!("common-decline")).disabled(busy).on_click(close))
                .child(self.answer("accept", t!("common-accept"), Answer::Accept, cx).primary().loading(busy)),
            Some(VerificationStep::Compare(_)) => row
                .child(self.answer("mismatch", t!("verify-mismatch"), Answer::Mismatch, cx).danger())
                .child(self.answer("match", t!("verify-match"), Answer::Confirm, cx).primary().loading(busy)),
            Some(VerificationStep::ShowQr(_)) => row
                .child(ui::cancel_button("cancel").on_click(close))
                .child(self.answer("use-emoji", t!("verify-use-emoji"), Answer::UseEmoji, cx).outline().loading(busy)),
            Some(VerificationStep::QrScanned) => row
                .child(self.answer("qr-no", t!("verify-no"), Answer::Mismatch, cx).danger())
                .child(self.answer("qr-yes", t!("verify-yes"), Answer::Confirm, cx).primary().loading(busy)),
            Some(VerificationStep::Done | VerificationStep::Cancelled { .. }) => {
                row.child(Button::new("close").primary().label(t!("common-close")).on_click(close))
            }
            _ => row.child(ui::cancel_button("cancel").on_click(close)),
        }
        .into_any_element()
    }
}

/// What the user answers the other side.
#[derive(Clone, Copy)]
enum Answer {
    Accept,
    Confirm,
    Mismatch,
    UseEmoji,
}

/// A box set into a dialog's text, holding what it is about: a device's
/// name, a recovery key.
pub(super) fn well() -> Div {
    div().p_3().rounded_lg().bg(theme::hover())
}

impl Render for VerificationDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Modal::new("verification", modal::call(cx, |this, _, cx| this.close(cx)))
            .title(self.title())
            .icon(Lucide::Shield)
            .width(px(460.))
            .gap_4()
            .child(self.body())
            .error(self.error.clone())
            .footer(self.buttons(cx))
    }
}
