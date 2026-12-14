//! The verification dialog: accept a request, then either let the other
//! device scan a QR code or compare seven emoji, and confirm or reject.

use gpui::{
    AnyElement, Context, EventEmitter, Image, ImageFormat, ImageSource, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Task, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _, Icon,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use std::sync::Arc;
use work_chat_core::verification::{Verification, VerificationStep};

use super::modal::{self, Modal, text, waiting};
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
                        this.qr_image = Some(Arc::new(Image::from_bytes(ImageFormat::Svg, svg.to_vec())));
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

    fn act<F, Fut>(&mut self, cx: &mut Context<Self>, action: F)
    where
        F: FnOnce(Verification) -> Fut,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        runtime::run(cx, action(self.verification.clone()), move |this, result, cx| {
            if let Err(error) = result {
                this.busy = false;
                this.error = Some(format!("{error:#}").into());
            }
            cx.notify();
        })
        .detach();
    }

    fn title(&self) -> SharedString {
        if self.verification.is_self_verification() {
            t!("verify-title-self").into()
        } else {
            t!("verify-title", name = self.other.to_string()).into()
        }
    }

    fn body(&self) -> AnyElement {
        let is_self = self.verification.is_self_verification();
        let other = self.other.clone();
        match &self.step {
            None | Some(VerificationStep::Starting) => waiting(t!("verify-preparing")).into_any_element(),
            Some(VerificationStep::ShowQr(_)) => v_flex()
                .gap_3()
                .items_center()
                .child(text(if is_self { t!("verify-scan-self") } else { t!("verify-scan", name = other.to_string()) }))
                .children(self.qr_image.clone().map(|image| {
                    div().p_2().rounded_lg().bg(theme::white()).child(img(ImageSource::Image(image)).size(px(220.)))
                }))
                .into_any_element(),
            Some(VerificationStep::QrScanned) => {
                text(if is_self { t!("verify-scanned-self") } else { t!("verify-scanned", name = other.to_string()) })
                    .into_any_element()
            }
            Some(VerificationStep::Waiting) => waiting(if is_self {
                t!("verify-waiting-self")
            } else {
                t!("verify-waiting", name = other.to_string())
            })
            .into_any_element(),
            Some(VerificationStep::Incoming { device }) => {
                let device = device.as_ref().map(|device| match &device.name {
                    Some(name) => format!("{name} · {}", device.id),
                    None => device.id.clone(),
                });
                v_flex()
                    .gap_3()
                    .child(text(if is_self {
                        t!("verify-incoming-self")
                    } else {
                        t!("verify-incoming", name = other.to_string())
                    }))
                    .when_some(device, |this, device| {
                        this.child(
                            h_flex()
                                .gap_2()
                                .p_3()
                                .rounded_lg()
                                .bg(theme::hover())
                                .child(Icon::new(Lucide::Monitor).size(px(18.)))
                                .child(div().text_body().child(device)),
                        )
                    })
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
                        .child(div().text_caption().text_color(theme::text_muted()).child(emoji.description))
                })))
                .into_any_element(),
            Some(VerificationStep::Confirmed) => waiting(t!("verify-confirming")).into_any_element(),
            Some(VerificationStep::Done) => v_flex()
                .items_center()
                .gap_3()
                .py_2()
                .child(Icon::new(Lucide::ShieldCheck).size(px(48.)).text_color(theme::success()))
                .child(text(if is_self { t!("verify-done-self") } else { t!("verify-done", name = other.to_string()) }))
                .into_any_element(),
            Some(VerificationStep::Cancelled { reason, by_us }) => v_flex()
                .gap_2()
                .child(text(if *by_us { t!("verify-cancelled") } else { t!("verify-cancelled-by-them") }))
                .children(
                    crate::summary::cancel_reason(*reason)
                        .map(|reason| div().text_caption().text_color(theme::text_muted()).child(reason)),
                )
                .into_any_element(),
        }
    }

    fn buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.busy;
        let row = h_flex().justify_end().gap_2();
        match &self.step {
            Some(VerificationStep::Incoming { .. }) => row
                .child(
                    Button::new("decline")
                        .ghost()
                        .label(t!("common-decline"))
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                )
                .child(
                    Button::new("accept")
                        .primary()
                        .label(t!("common-accept"))
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.accept().await }))),
                ),
            Some(VerificationStep::Compare(_)) => row
                .child(
                    Button::new("mismatch")
                        .danger()
                        .label(t!("verify-mismatch"))
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.mismatch().await }))),
                )
                .child(
                    Button::new("match")
                        .primary()
                        .label(t!("verify-match"))
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.confirm().await }))),
                ),
            Some(VerificationStep::ShowQr(_)) => row
                .child(
                    Button::new("cancel")
                        .ghost()
                        .label(t!("common-cancel"))
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                )
                .child(
                    Button::new("use-emoji")
                        .outline()
                        .label(t!("verify-use-emoji"))
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.use_emoji().await }))),
                ),
            Some(VerificationStep::QrScanned) => row
                .child(
                    Button::new("qr-no")
                        .danger()
                        .label(t!("verify-no"))
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.mismatch().await }))),
                )
                .child(
                    Button::new("qr-yes")
                        .primary()
                        .label(t!("verify-yes"))
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.confirm().await }))),
                ),
            Some(VerificationStep::Done | VerificationStep::Cancelled { .. }) => row.child(
                Button::new("close")
                    .primary()
                    .label(t!("common-close"))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            ),
            _ => row.child(
                Button::new("cancel")
                    .ghost()
                    .label(t!("common-cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            ),
        }
        .into_any_element()
    }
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
