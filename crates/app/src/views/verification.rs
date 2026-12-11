//! The verification dialog: accept a request, then either let the other
//! device scan a QR code or compare seven emoji, and confirm or reject.

use gpui::{
    AnyElement, Context, EventEmitter, Image, ImageFormat, ImageSource, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Task, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _, Icon,
    button::{Button, ButtonVariants as _},
    h_flex,
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use std::sync::Arc;
use work_chat_core::verification::{Verification, VerificationStep};

use super::modal::{self, Modal};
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
        matches!(self.step, Some(VerificationStep::Done | VerificationStep::Cancelled { .. }))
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
            "Verify device".into()
        } else {
            format!("Verify {}", self.other).into()
        }
    }

    fn body(&self) -> AnyElement {
        let is_self = self.verification.is_self_verification();
        let other = self.other.clone();
        match &self.step {
            None | Some(VerificationStep::Starting) => waiting("Preparing the comparison…").into_any_element(),
            Some(VerificationStep::ShowQr(_)) => v_flex()
                .gap_3()
                .items_center()
                .child(text(if is_self {
                    "On your other device, scan this code.".to_owned()
                } else {
                    format!("Ask {other} to scan this code with their app.")
                }))
                .children(self.qr_image.clone().map(|image| {
                    div().p_2().rounded_lg().bg(theme::white()).child(img(ImageSource::Image(image)).size(px(220.)))
                }))
                .into_any_element(),
            Some(VerificationStep::QrScanned) => text(if is_self {
                "Does your other device say the code was scanned and verified?".to_owned()
            } else {
                format!("Does {other}\u{2019}s app say the code was scanned and verified?")
            })
            .into_any_element(),
            Some(VerificationStep::Waiting) => waiting(if is_self {
                "Open the app on another device signed in to this account and accept the request there.".to_owned()
            } else {
                format!("Waiting for {other} to accept…")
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
                        "Another device signed in to your account asks to verify this one. Accept only if you started this on that device.".to_owned()
                    } else {
                        format!("{other} asks to verify each other. Accept only if you expect it.")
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
                .child(text("Check that the other side shows the same emoji in the same order.".to_owned()))
                .child(h_flex().justify_center().gap_1().children(emoji.iter().map(|emoji| {
                    v_flex()
                        .w(px(56.))
                        .items_center()
                        .gap_1()
                        .child(div().text_size(theme::font::EMOJI_LARGE).child(emoji.symbol))
                        .child(div().text_caption().text_color(theme::text_muted()).child(emoji.description))
                })))
                .into_any_element(),
            Some(VerificationStep::Confirmed) => waiting("Waiting for the other side to confirm…").into_any_element(),
            Some(VerificationStep::Done) => v_flex()
                .items_center()
                .gap_3()
                .py_2()
                .child(Icon::new(Lucide::ShieldCheck).size(px(48.)).text_color(theme::success()))
                .child(text(if is_self {
                    "This device is verified. Your other devices can now share encryption keys with it.".to_owned()
                } else {
                    format!("{other} is verified.")
                }))
                .into_any_element(),
            Some(VerificationStep::Cancelled { reason, by_us }) => v_flex()
                .gap_2()
                .child(text(if *by_us {
                    "Verification was cancelled.".to_owned()
                } else {
                    "The other side cancelled the verification.".to_owned()
                }))
                .child(div().text_caption().text_color(theme::text_muted()).child(reason.clone()))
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
                        .label("Decline")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                )
                .child(
                    Button::new("accept")
                        .primary()
                        .label("Accept")
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.accept().await }))),
                ),
            Some(VerificationStep::Compare(_)) => row
                .child(
                    Button::new("mismatch")
                        .danger()
                        .label("They don't match")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.mismatch().await }))),
                )
                .child(
                    Button::new("match")
                        .primary()
                        .label("They match")
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.confirm().await }))),
                ),
            Some(VerificationStep::ShowQr(_)) => row
                .child(
                    Button::new("cancel")
                        .ghost()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                )
                .child(
                    Button::new("use-emoji")
                        .outline()
                        .label("Compare emoji instead")
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.use_emoji().await }))),
                ),
            Some(VerificationStep::QrScanned) => row
                .child(
                    Button::new("qr-no")
                        .danger()
                        .label("No")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.mismatch().await }))),
                )
                .child(
                    Button::new("qr-yes")
                        .primary()
                        .label("Yes")
                        .loading(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.act(cx, |v| async move { v.confirm().await }))),
                ),
            Some(VerificationStep::Done | VerificationStep::Cancelled { .. }) => row.child(
                Button::new("close").primary().label("Close").on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            ),
            _ => row.child(
                Button::new("cancel").ghost().label("Cancel").on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            ),
        }
        .into_any_element()
    }
}

fn text(content: String) -> impl IntoElement {
    div().text_body().line_height(px(20.)).child(content)
}

fn waiting(message: impl Into<SharedString>) -> impl IntoElement {
    h_flex()
        .gap_3()
        .py_2()
        .child(Spinner::new())
        .child(div().text_small().text_color(theme::text_muted()).child(message.into()))
}

impl Render for VerificationDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Modal::new("verification", modal::call(cx, |this, _, cx| this.close(cx)))
            .title(self.title())
            .icon(Lucide::Shield)
            .width(px(460.))
            .gap_4()
            .child(self.body())
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_caption().text_color(theme::danger()).child(error))
            })
            .footer(self.buttons(cx))
    }
}
