//! The QR sign-in panel: shows the code, asks for the check code from the
//! other device, then waits for approval. Used by the sign-in screen (this
//! app is the new device) and by Settings → Link a new device. The sign-in
//! screen also uses it to sign in in another device's browser.

use std::sync::Arc;

use gpui::{
    AppContext as _, Context, Div, Entity, EventEmitter, FontWeight, Image, ImageFormat, ImageSource, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Task, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use work_chat_core::{
    Feed,
    qr_login::{CheckCode, QrEvent, QrStep, SignInLink},
};

use super::ui;
use crate::theme::TextScale as _;
use crate::{runtime, theme};

/// Which side of the sign-in this app is on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QrMode {
    /// This app is signing in; an app already signed in scans the code.
    SignIn,
    /// This app is signed in; a new device scans the code.
    LinkDevice,
    /// This app is signing in; the user approves on a page they open on
    /// another device.
    Elsewhere,
}

/// How the QR sign-in ended.
pub enum QrOutcome<T> {
    Done(T),
    Failed(SharedString),
    Cancelled,
}

pub struct QrPanel<T> {
    mode: QrMode,
    step: QrStep,
    code_image: Option<Arc<Image>>,
    check: Entity<InputState>,
    checking: bool,
    error: Option<SharedString>,
    _feed: Task<()>,
    _send: Option<Task<()>>,
    _marker: std::marker::PhantomData<T>,
}

impl<T: Send + 'static> EventEmitter<QrOutcome<T>> for QrPanel<T> {}

impl<T: Send + 'static> QrPanel<T> {
    /// `start` begins the sign-in on the tokio runtime and returns its feed.
    pub fn new(
        mode: QrMode,
        start: impl FnOnce() -> Feed<QrEvent<T>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut feed = runtime::enter(cx, start);
        let check = cx.new(|cx| InputState::new(window, cx).placeholder("00"));
        cx.subscribe_in(&check, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.send_check_code(cx);
            }
        })
        .detach();
        let feed_task = cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = feed.next().await {
                let finished = matches!(event, QrEvent::Done(_));
                let updated = this.update_in(cx, |this, window, cx| this.handle(event, window, cx));
                if updated.is_err() || finished {
                    break;
                }
            }
        });
        Self {
            mode,
            step: QrStep::Preparing,
            code_image: None,
            check,
            checking: false,
            error: None,
            _feed: feed_task,
            _send: None,
            _marker: std::marker::PhantomData,
        }
    }

    fn handle(&mut self, event: QrEvent<T>, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            QrEvent::Step(step) => {
                match &step {
                    QrStep::ShowCode(svg) | QrStep::OpenLink(SignInLink { qr: svg, .. }) => {
                        self.code_image = Some(code_image(svg))
                    }
                    QrStep::EnterCheckCode(_) => self.check.update(cx, |input, cx| input.focus(window, cx)),
                    QrStep::ApproveInBrowser(url) => crate::external::open_web(url.as_str()),
                    _ => {}
                }
                self.checking = false;
                self.step = step;
            }
            QrEvent::Done(Ok(value)) => cx.emit(QrOutcome::Done(value)),
            QrEvent::Done(Err(error)) => cx.emit(QrOutcome::Failed(format!("{error:#}").into())),
        }
        cx.notify();
    }

    fn send_check_code(&mut self, cx: &mut Context<Self>) {
        let QrStep::EnterCheckCode(sender) = &self.step else { return };
        let typed = self.check.read(cx).value().trim().to_owned();
        let Some(code) = parse_check_code(&typed) else {
            self.error = Some(t!("qr-check-code-invalid").into());
            cx.notify();
            return;
        };
        let sender: CheckCode = sender.clone();
        self.error = None;
        self.checking = true;
        self._send = Some(runtime::run(cx, async move { sender.send(code).await }, |this, result, cx| {
            if let Err(error) = result {
                this.checking = false;
                this.error = Some(format!("{error:#}").into());
                cx.notify();
            }
        }));
        cx.notify();
    }

    fn instructions(&self) -> (String, String) {
        match self.mode {
            QrMode::SignIn => (t!("qr-sign-in-title"), t!("qr-sign-in-hint")),
            QrMode::LinkDevice => (t!("qr-link-title"), t!("qr-link-hint")),
            QrMode::Elsewhere => (t!("qr-elsewhere-title"), t!("qr-elsewhere-hint")),
        }
    }
}

/// A QR code's SVG, decoded once to be drawn with [`code_tile`].
pub(super) fn code_image(svg: &[u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.to_vec()))
}

/// A QR code `size` across on a white tile: a scanner needs the light
/// margin around it, in a dark theme too.
pub(super) fn code_tile(image: Arc<Image>, size: f32) -> Div {
    div().p_2().rounded_lg().bg(theme::white()).child(img(ImageSource::Image(image)).size(px(size)))
}

/// The check code is two digits, 00 to 99.
fn parse_check_code(typed: &str) -> Option<u8> {
    (typed.len() == 2 && typed.bytes().all(|b| b.is_ascii_digit())).then(|| typed.parse().ok())?
}

impl<T: Send + 'static> Render for QrPanel<T> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, scan_hint) = self.instructions();
        let mono = gpui_component::ActiveTheme::theme(&**cx).mono_font_family.clone();
        // Centred, with room above and below: the step's whole body.
        let waiting = |text: String| ui::waiting(text).py_6().justify_center().into_any_element();
        let check = Button::new("qr-check").primary().label(t!("common-continue")).loading(self.checking);
        let check = check.disabled(self.checking).on_click(cx.listener(|this, _, _, cx| this.send_check_code(cx)));
        let field = div().w(px(96.)).child(Input::new(&self.check).disabled(self.checking));
        let body = match &self.step {
            QrStep::Preparing => waiting(t!("qr-preparing")),
            QrStep::ShowCode(_) => v_flex()
                .gap_3()
                .items_center()
                .child(ui::muted(scan_hint))
                .children(self.code_image.clone().map(|image| code_tile(image, 240.)))
                .into_any_element(),
            QrStep::OpenLink(link) => v_flex()
                .gap_3()
                .items_center()
                .child(ui::muted(scan_hint))
                .children(self.code_image.clone().map(|image| code_tile(image, 200.)))
                .child(div().text_body().text_center().child(link.url.to_string()))
                .child(div().text_title().font_family(mono).child(link.code.clone()))
                .into_any_element(),
            QrStep::EnterCheckCode(_) => v_flex()
                .gap_3()
                .child(ui::muted(t!("qr-check-code-prompt")))
                .child(h_flex().gap_2().child(field).child(check))
                .into_any_element(),
            QrStep::ApproveOnOtherDevice => waiting(t!("qr-approve-on-other-device")),
            QrStep::ApproveInBrowser(_) => waiting(t!("qr-approve-in-browser")),
            QrStep::SyncingSecrets => waiting(t!("qr-syncing-secrets")),
        };
        v_flex()
            .gap_3()
            .child(div().text_title().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(body)
            .when_some(self.error.clone(), |this, error| this.child(ui::error(error)))
            .child(ui::cancel_button("qr-cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(QrOutcome::Cancelled))))
    }
}

#[cfg(test)]
mod tests {
    use super::parse_check_code;

    #[test]
    fn check_codes_are_two_digits() {
        assert_eq!(parse_check_code("07"), Some(7));
        assert_eq!(parse_check_code("99"), Some(99));
        assert_eq!(parse_check_code("7"), None);
        assert_eq!(parse_check_code("100"), None);
        assert_eq!(parse_check_code("a1"), None);
    }
}
