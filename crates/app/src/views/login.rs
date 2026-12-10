use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Task, Window, div, px,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    v_flex,
};
use work_chat_core::{Session, login, qr_login};

use super::qr_login::{QrMode, QrOutcome, QrPanel};
use crate::theme::TextScale as _;
use crate::{runtime, theme};

pub struct LoggedIn(pub Session);

pub struct LoginView {
    homeserver: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    status: Status,
    notice: Option<SharedString>,
    /// Fires (or is dropped) to abandon a browser sign-in in progress.
    cancel_browser: Option<tokio::sync::oneshot::Sender<()>>,
    /// Signing in with a QR code, while it runs.
    qr: Option<Entity<QrPanel<Session>>>,
    _task: Option<Task<()>>,
}

enum Status {
    Idle,
    Busy(&'static str),
    Failed(SharedString),
}

impl EventEmitter<LoggedIn> for LoginView {}

impl LoginView {
    pub fn new(notice: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let homeserver = cx.new(|cx| InputState::new(window, cx).placeholder("Homeserver").default_value("matrix.org"));
        let username = cx.new(|cx| InputState::new(window, cx).placeholder("Username or @user:server"));
        let password = cx.new(|cx| InputState::new(window, cx).placeholder("Password").masked(true));
        cx.subscribe_in(&password, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.login_password(cx);
            }
        })
        .detach();
        username.update(cx, |input, cx| input.focus(window, cx));
        Self {
            homeserver,
            username,
            password,
            status: Status::Idle,
            notice: notice.map(Into::into),
            cancel_browser: None,
            qr: None,
            _task: None,
        }
    }

    fn login_qr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.qr.is_some() {
            return;
        }
        let homeserver = self.homeserver(cx);
        let panel = cx.new(|cx| QrPanel::new(QrMode::SignIn, move || qr_login::login(homeserver), window, cx));
        cx.subscribe(&panel, |this, _, outcome: &QrOutcome<Session>, cx| {
            this.qr = None;
            match outcome {
                QrOutcome::Done(session) => cx.emit(LoggedIn(session.clone())),
                QrOutcome::Failed(error) => this.status = Status::Failed(error.clone()),
                QrOutcome::Cancelled => this.status = Status::Idle,
            }
            cx.notify();
        })
        .detach();
        self.status = Status::Idle;
        self.notice = None;
        self.qr = Some(panel);
        cx.notify();
    }

    fn busy(&self) -> bool {
        matches!(self.status, Status::Busy(_))
    }

    /// Homeserver from the field, or from a full `@user:server` username.
    fn homeserver(&self, cx: &App) -> String {
        let field = self.homeserver.read(cx).value().trim().to_owned();
        let username = self.username.read(cx).value();
        match username.trim().strip_prefix('@').and_then(|id| id.split_once(':')) {
            Some((_, server)) if field.is_empty() || field == "matrix.org" => server.to_owned(),
            _ => field,
        }
    }

    fn login_password(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let homeserver = self.homeserver(cx);
        let username = self.username.read(cx).value().trim().to_owned();
        let password = self.password.read(cx).value().to_string();
        if username.is_empty() || password.is_empty() {
            self.status = Status::Failed("Enter your username and password.".into());
            cx.notify();
            return;
        }
        let task = runtime::spawn(cx, async move { login::login_password(&homeserver, &username, &password).await });
        self.run(task, "Signing in…", cx);
    }

    fn login_browser(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let homeserver = self.homeserver(cx);
        let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
        let task = runtime::spawn(cx, async move {
            let open_url = |url: url::Url| crate::external::open_web(url.as_str());
            // Resolves on Cancel, or when the view (and so the sender) is dropped.
            let cancelled = async move {
                let _ = cancelled.await;
            };
            login::login_browser(&homeserver, open_url, cancelled).await
        });
        self.cancel_browser = Some(cancel);
        self.run(task, "Finish signing in in your browser, or cancel.", cx);
    }

    fn cancel_browser(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.cancel_browser.take() {
            let _ = cancel.send(());
            self.status = Status::Busy("Cancelling…");
            cx.notify();
        }
    }

    fn run(
        &mut self,
        task: Task<anyhow::Result<anyhow::Result<Session>>>,
        label: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.status = Status::Busy(label);
        self.notice = None;
        cx.notify();
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|r| r);
            this.update(cx, |this, cx| {
                this.cancel_browser = None;
                match result {
                    Ok(session) => cx.emit(LoggedIn(session)),
                    Err(error) => this.status = Status::Failed(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .ok();
        }));
    }
}

use gpui::App;

impl Render for LoginView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(qr) = self.qr.clone() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::chat_bg())
                .child(v_flex().w(px(380.)).p_8().rounded_xl().bg(theme::panel_bg()).child(qr))
                .into_any_element();
        }
        let busy = self.busy();
        let message = match &self.status {
            Status::Idle => None,
            Status::Busy(label) => Some((SharedString::from(*label), theme::text_muted())),
            Status::Failed(error) => Some((error.clone(), theme::danger())),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::chat_bg())
            .child(
                v_flex()
                    .w(px(380.))
                    .gap_3()
                    .p_8()
                    .rounded_xl()
                    .bg(theme::panel_bg())
                    .child(div().text_display().font_weight(FontWeight::SEMIBOLD).child("Sign in to Matrix"))
                    .child(
                        div()
                            .text_small()
                            .text_color(theme::text_muted())
                            .child("Use your organisation's homeserver account."),
                    )
                    .children(
                        self.notice.clone().map(|notice| div().text_small().text_color(theme::link()).child(notice)),
                    )
                    .child(Input::new(&self.homeserver).disabled(busy))
                    .child(Input::new(&self.username).disabled(busy))
                    .child(Input::new(&self.password).disabled(busy))
                    .child(
                        Button::new("login-password")
                            .primary()
                            .label("Sign in")
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.login_password(cx))),
                    )
                    .child(
                        Button::new("login-browser")
                            .outline()
                            .label("Sign in with browser (SSO)")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.login_browser(cx))),
                    )
                    .child(
                        Button::new("login-qr")
                            .outline()
                            .label("Sign in with QR code")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.login_qr(window, cx))),
                    )
                    .children(message.map(|(text, color)| div().text_body().text_color(color).child(text)))
                    .children(self.cancel_browser.is_some().then(|| {
                        Button::new("login-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_browser(cx)))
                    })),
            )
            .into_any_element()
    }
}
