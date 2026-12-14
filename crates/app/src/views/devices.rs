//! Where the account is signed in, and signing out the sessions that
//! shouldn't be there: the settings window's Devices section.

use gpui::{
    AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    Styled as _, Window, div, prelude::FluentBuilder as _, px,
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

use super::settings::{group, note};
use crate::theme::TextScale as _;
use crate::{format, runtime, theme};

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

pub struct DevicesList {
    session: Session,
    devices: Option<Vec<DeviceInfo>>,
    loading: bool,
    busy: bool,
    pending: Option<Pending>,
    password: Entity<InputState>,
    error: Option<String>,
}

impl DevicesList {
    pub fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let password = cx.new(|cx| InputState::new(window, cx).placeholder(t!("devices-password")).masked(true));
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

    pub fn reload(&mut self, cx: &mut Context<Self>) {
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
                    crate::external::open_web(url.as_str());
                    this.pending = Some(Pending::Browser { device, session });
                }
                Ok(SignOut::OnAccountPage(url)) => {
                    crate::external::open_web(url.as_str());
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

    fn device_row(
        &self,
        ix: usize,
        device: &DeviceInfo,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + gpui::Styled + use<> {
        let name = device.label().to_owned();
        let (shield, shield_color, trust) = match device.is_verified {
            Some(true) => (Lucide::ShieldCheck, theme::accent(), t!("common-verified")),
            Some(false) => (Lucide::ShieldAlert, theme::danger(), t!("common-not-verified")),
            None => (Lucide::ShieldAlert, theme::text_muted(), t!("devices-unknown")),
        };
        let mut details = vec![device.id.to_string()];
        if let Some(seen) = device.last_seen {
            details.push(t!("devices-last-active", time = format::list_time(seen)));
        }
        if let Some(ip) = &device.last_seen_ip {
            details.push(ip.clone());
        }
        let target = device.clone();
        h_flex()
            .id(("device", ix))
            .gap_3()
            .px_4()
            .py_2()
            .child(Icon::new(Lucide::Monitor).size(px(22.)).text_color(theme::text_muted()))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(h_flex().gap_2().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name)).when(
                        device.is_current,
                        |this| {
                            this.child(div().text_caption().text_color(theme::link()).child(t!("devices-this-device")))
                        },
                    ))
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
                        .label(t!("common-sign-out"))
                        .disabled(self.busy || self.pending.is_some())
                        .on_click(cx.listener(move |this, _, _, cx| this.sign_out(target.clone(), None, cx))),
                )
            })
    }

    fn pending_step(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let pending = self.pending.as_ref()?;
        let (text, with_password) = match pending {
            Pending::Password { device, .. } => (t!("devices-sign-out-password", name = device.label()), true),
            Pending::Browser { device, .. } => (t!("devices-sign-out-browser", name = device.label()), false),
            Pending::AccountPage => (t!("devices-sign-out-account-page"), false),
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
                        .child(Button::new("devices-step-cancel").ghost().small().label(t!("common-cancel")).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.pending = None;
                                cx.notify();
                            }),
                        ))
                        .child(
                            Button::new("devices-step-continue")
                                .primary()
                                .small()
                                .label(if with_password { t!("common-sign-out") } else { t!("common-continue") })
                                .loading(self.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                        ),
                ),
        )
    }
}

impl Render for DevicesList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The password is kept only while it is asked for: once that step
        // is done or cancelled, the field is emptied.
        if !matches!(self.pending, Some(Pending::Password { .. })) && !self.password.read(cx).value().is_empty() {
            self.password.update(cx, |input, cx| input.set_value("", window, cx));
        }
        let devices = self.devices.as_deref().unwrap_or_default();
        let unverified = devices.iter().filter(|d| d.is_verified == Some(false)).count();
        let rows: Vec<_> = devices.iter().enumerate().map(|(ix, d)| self.device_row(ix, d, cx)).collect();
        let step = self.pending_step(cx);
        v_flex()
            .gap_1p5()
            .child(note(t!("devices-description")))
            .when(unverified > 0, |this| {
                this.child(
                    h_flex()
                        .px_1()
                        .gap_2()
                        .text_small()
                        .text_color(theme::danger())
                        .child(Icon::new(Lucide::ShieldAlert).size(px(16.)))
                        .child(t!("devices-unverified", count = unverified)),
                )
            })
            .children(step)
            .children(self.error.clone().map(|error| note(error).text_color(theme::danger())))
            .child(if self.loading && self.devices.is_none() {
                group([h_flex().justify_center().p_4().child(Spinner::new())])
            } else {
                group(rows)
            })
    }
}
