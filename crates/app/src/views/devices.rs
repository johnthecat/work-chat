//! Where the account is signed in, and signing out the sessions that
//! shouldn't be there.

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _,
    px,
};
use gpui_component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    Session,
    devices::{Confirmation, DeviceInfo, SignOut},
};

use super::modal::{self, Modal};
use crate::theme::TextScale as _;
use crate::{format, runtime, theme};

pub enum DevicesEvent {
    Close,
}

/// A sign-out waiting for the user to confirm it's them.
enum Pending {
    Password {
        device: DeviceInfo,
        session: Option<String>,
    },
    Browser {
        device: DeviceInfo,
        session: String,
    },
    /// Finishing on the sign-in provider's page.
    AccountPage,
}

pub struct DevicesDialog {
    session: Session,
    devices: Option<Vec<DeviceInfo>>,
    loading: bool,
    busy: bool,
    pending: Option<Pending>,
    password: Entity<InputState>,
    error: Option<String>,
}

impl EventEmitter<DevicesEvent> for DevicesDialog {}

impl DevicesDialog {
    pub fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let password = cx.new(|cx| InputState::new(window, cx).placeholder("Your account password").masked(true));
        cx.subscribe(&password, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.confirm(cx);
            }
        })
        .detach();
        let mut this =
            Self { session, devices: None, loading: false, busy: false, pending: None, password, error: None };
        this.reload(cx);
        this
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        let session = self.session.clone();
        runtime::run(cx, async move { session.devices().await }, move |this, result, cx| {
            this.loading = false;
            match result {
                Ok(devices) => this.devices = Some(devices),
                Err(error) => this.error = Some(format!("{error:#}")),
            }
            cx.notify();
        })
        .detach();
        cx.notify();
    }

    fn sign_out(&mut self, device: DeviceInfo, confirmation: Option<Confirmation>, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let session = self.session.clone();
        let id = device.id.clone();
        runtime::run(cx, async move { session.sign_out_device(&id, confirmation).await }, move |this, result, cx| {
            this.busy = false;
            match result {
                Ok(SignOut::Done) => {
                    this.pending = None;
                    this.reload(cx);
                }
                Ok(SignOut::NeedsPassword { session }) => {
                    this.pending = Some(Pending::Password { device, session });
                }
                Ok(SignOut::NeedsBrowser { url, session }) => {
                    open_in_browser(url.as_str());
                    this.pending = Some(Pending::Browser { device, session });
                }
                Ok(SignOut::OnAccountPage(url)) => {
                    open_in_browser(url.as_str());
                    this.pending = Some(Pending::AccountPage);
                }
                Err(error) => this.error = Some(format!("{error:#}")),
            }
            cx.notify();
        })
        .detach();
        cx.notify();
    }

    /// The user confirmed (typed the password, or finished in the browser).
    fn confirm(&mut self, cx: &mut Context<Self>) {
        // A second Enter while the first is on its way would reuse the
        // same confirmation and fail.
        if self.busy {
            return;
        }
        match self.pending.take() {
            Some(Pending::Password { device, session }) => {
                let password = self.password.read(cx).value().to_string();
                if password.is_empty() {
                    self.pending = Some(Pending::Password { device, session });
                    return;
                }
                // Keep the step on screen in case the password is wrong.
                self.pending = Some(Pending::Password { device: device.clone(), session: session.clone() });
                self.sign_out(device, Some(Confirmation::Password { password, session }), cx);
            }
            Some(Pending::Browser { device, session }) => {
                self.sign_out(device, Some(Confirmation::Browser { session }), cx);
            }
            Some(Pending::AccountPage) | None => {
                self.pending = None;
                self.reload(cx);
            }
        }
    }

    fn device_row(&self, ix: usize, device: &DeviceInfo, cx: &mut Context<Self>) -> impl IntoElement {
        let name = device.name.clone().unwrap_or_else(|| device.id.to_string());
        let (shield, shield_color, trust) = match device.is_verified {
            Some(true) => (Lucide::ShieldCheck, theme::accent(), "Verified"),
            Some(false) => (Lucide::ShieldAlert, theme::danger(), "Not verified"),
            None => (Lucide::ShieldAlert, theme::text_muted(), "Unknown"),
        };
        let mut details = vec![device.id.to_string()];
        if let Some(seen) = device.last_seen {
            details.push(format!("last active {}", format::list_time(seen)));
        }
        if let Some(ip) = &device.last_seen_ip {
            details.push(ip.clone());
        }
        let target = device.clone();
        h_flex()
            .id(("device", ix))
            .gap_3()
            .px_2()
            .py_2()
            .rounded_lg()
            .child(Icon::new(Lucide::Monitor).size(px(22.)).text_color(theme::text_muted()))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name))
                            .when(device.is_current, |this| {
                                this.child(div().text_caption().text_color(theme::link()).child("This device"))
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .text_caption()
                            .text_color(shield_color)
                            .child(Icon::new(shield).size(px(12.)))
                            .child(trust),
                    )
                    .child(
                        div().truncate().text_caption().text_color(theme::text_muted()).child(details.join(" \u{b7} ")),
                    ),
            )
            .when(!device.is_current, |this| {
                this.child(
                    Button::new(("device-sign-out", ix))
                        .ghost()
                        .small()
                        .label("Sign out")
                        .disabled(self.busy || self.pending.is_some())
                        .on_click(cx.listener(move |this, _, _, cx| this.sign_out(target.clone(), None, cx))),
                )
            })
    }

    fn pending_step(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let pending = self.pending.as_ref()?;
        let (text, with_password) = match pending {
            Pending::Password { device, .. } => (
                format!(
                    "Enter your password to sign out \u{201c}{}\u{201d}.",
                    device.name.as_deref().unwrap_or(device.id.as_str())
                ),
                true,
            ),
            Pending::Browser { device, .. } => (
                format!(
                    "Confirm in the browser window that opened, then press Continue to sign out \u{201c}{}\u{201d}.",
                    device.name.as_deref().unwrap_or(device.id.as_str())
                ),
                false,
            ),
            Pending::AccountPage => (
                "Your account is managed by your sign-in provider. Finish signing the session out on the page that opened, then press Continue.".to_owned(),
                false,
            ),
        };
        Some(
            v_flex()
                .gap_2()
                .p_3()
                .rounded_lg()
                .bg(theme::hover())
                .child(div().text_body().child(text))
                .when(with_password, |this| this.child(Input::new(&self.password)))
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(Button::new("devices-step-cancel").ghost().small().label("Cancel").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.pending = None;
                                cx.notify();
                            }),
                        ))
                        .child(
                            Button::new("devices-step-continue")
                                .primary()
                                .small()
                                .label(if with_password { "Sign out" } else { "Continue" })
                                .loading(self.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                        ),
                ),
        )
    }
}

fn open_in_browser(url: &str) {
    crate::external::open_web(url);
}

impl Render for DevicesDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The password is kept only while it is asked for: once that step
        // is done or cancelled, the field is emptied.
        if !matches!(self.pending, Some(Pending::Password { .. })) && !self.password.read(cx).value().is_empty() {
            self.password.update(cx, |input, cx| input.set_value("", window, cx));
        }
        let devices = self.devices.clone().unwrap_or_default();
        let unverified = devices.iter().filter(|d| d.is_verified == Some(false)).count();
        let rows: Vec<_> =
            devices.iter().enumerate().map(|(ix, d)| self.device_row(ix, d, cx).into_any_element()).collect();
        let step = self.pending_step(cx);
        Modal::new("devices", modal::emit(cx, || DevicesEvent::Close))
            .title("Devices")
            .width(px(520.))
            .height(px(620.))
            .child(
                div()
                    .flex_none()
                    .text_small()
                    .text_color(theme::text_muted())
                    .child("Everywhere your account is signed in. Sign out any session you don\u{2019}t recognise."),
            )
            .when(unverified > 0, |this| {
                this.child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .text_small()
                        .text_color(theme::danger())
                        .child(Icon::new(Lucide::ShieldAlert).size(px(16.)))
                        .child(if unverified == 1 {
                            "1 session is not verified.".to_owned()
                        } else {
                            format!("{unverified} sessions are not verified.")
                        }),
                )
            })
            .children(step.map(|step| div().flex_none().child(step)))
            .when_some(self.error.clone(), |this, error| {
                this.child(div().flex_none().text_small().text_color(theme::danger()).child(error))
            })
            .child(
                v_flex()
                    .id("devices-list")
                    .flex_auto()
                    .min_h(px(120.))
                    .overflow_y_scroll()
                    .when(self.loading && self.devices.is_none(), |this| {
                        this.child(h_flex().justify_center().p_4().child(Spinner::new()))
                    })
                    .children(rows),
            )
            .child(
                h_flex().flex_none().justify_end().child(
                    Button::new("devices-close")
                        .ghost()
                        .label("Close")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(DevicesEvent::Close))),
                ),
            )
    }
}
