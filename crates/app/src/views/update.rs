//! "Check for Updates…": a dialog that follows the updater (crate::update)
//! from checking to "Restart now", and the chat list's banner for an update
//! found by an automatic check.

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _,
    px,
};
use gpui_component::{
    Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    progress::Progress,
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;

use super::modal::{self, Modal};
use crate::theme::TextScale as _;
use crate::{
    theme,
    update::{self, Phase, Updater},
};

pub struct UpdateClosed;

pub struct UpdateDialog {
    updater: Entity<Updater>,
}

impl EventEmitter<UpdateClosed> for UpdateDialog {}

impl UpdateDialog {
    /// Opens the dialog and checks at once.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let updater = update::updater(cx);
        cx.observe(&updater, |_, _, cx| cx.notify()).detach();
        updater.update(cx, |updater, cx| updater.check(cx));
        Self { updater }
    }
}

/// "Check for Updates…" again with the dialog open.
pub fn check_again(cx: &mut App) {
    update::updater(cx).update(cx, |updater, cx| updater.check(cx));
}

fn megabytes(bytes: u64) -> String {
    t!("update-megabytes", size = format!("{:.1}", bytes as f64 / 1_000_000.))
}

impl Render for UpdateDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let phase = self.updater.read(cx).phase().clone();
        let current = update::VERSION;
        let close = cx.listener(|_, _, _, cx| cx.emit(UpdateClosed));
        let (icon, headline, detail): (Option<Lucide>, String, Option<String>) = match &phase {
            Phase::Off => (Some(Lucide::Info), t!("update-off"), Some(t!("update-off-description"))),
            Phase::Idle | Phase::Checking => (None, t!("update-checking"), None),
            Phase::UpToDate => (Some(Lucide::CircleCheck), t!("update-up-to-date", version = current), None),
            Phase::Available { release, why } => (
                Some(Lucide::Download),
                t!("update-available", version = release.version.to_string()),
                Some(t!("update-available-description", current = current, why = why.as_str())),
            ),
            Phase::Downloading { release, received, total } => (
                None,
                t!("update-downloading", version = release.version.to_string()),
                Some(t!("update-downloaded-of", received = megabytes(*received), total = megabytes(*total))),
            ),
            Phase::Ready { release } => (
                Some(Lucide::CircleCheck),
                t!("update-ready", version = release.version.to_string()),
                Some(t!("update-ready-description")),
            ),
            Phase::Failed(error) => (Some(Lucide::TriangleAlert), error.clone(), None),
        };
        let has_page = matches!(phase, Phase::Available { .. } | Phase::Downloading { .. } | Phase::Ready { .. });
        let updater = self.updater.clone();
        let open_page = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            if let Some(page) = updater.read(cx).page() {
                cx.open_url(page.as_str());
            }
        };

        let mut buttons: Vec<AnyElement> = Vec::new();
        if has_page {
            buttons.push(
                Button::new("update-notes")
                    .ghost()
                    .label(t!("update-whats-new"))
                    .on_click(open_page.clone())
                    .into_any_element(),
            );
            buttons.push(div().flex_1().into_any_element());
        }
        match &phase {
            Phase::Available { .. } => {
                buttons.push(
                    Button::new("update-later").ghost().label(t!("update-later")).on_click(close).into_any_element(),
                );
                buttons.push(
                    Button::new("update-download")
                        .primary()
                        .label(t!("update-download"))
                        .on_click(open_page)
                        .into_any_element(),
                );
            }
            Phase::Ready { .. } => {
                buttons.push(
                    Button::new("update-later").ghost().label(t!("update-later")).on_click(close).into_any_element(),
                );
                let updater = self.updater.clone();
                buttons.push(
                    Button::new("update-restart")
                        .primary()
                        .label(t!("update-restart-now"))
                        .on_click(move |_, _, cx| updater.update(cx, |updater, cx| updater.restart(cx)))
                        .into_any_element(),
                );
            }
            Phase::Failed(_) => {
                buttons.push(
                    Button::new("update-close").ghost().label(t!("common-close")).on_click(close).into_any_element(),
                );
                let updater = self.updater.clone();
                buttons.push(
                    Button::new("update-retry")
                        .primary()
                        .label(t!("update-try-again"))
                        .on_click(move |_, _, cx| updater.update(cx, |updater, cx| updater.check(cx)))
                        .into_any_element(),
                );
            }
            Phase::Downloading { .. } => {
                // It carries on in the background.
                buttons.push(
                    Button::new("update-hide").ghost().label(t!("common-hide")).on_click(close).into_any_element(),
                );
            }
            _ => buttons
                .push(Button::new("update-ok").primary().label(t!("common-ok")).on_click(close).into_any_element()),
        }

        Modal::new("software-update", modal::emit(cx, || UpdateClosed))
            .title(t!("update-title"))
            .width(px(420.))
            .child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(match icon {
                        Some(icon) => Icon::new(icon)
                            .size(px(28.))
                            .text_color(match phase {
                                Phase::Failed(_) => theme::danger(),
                                Phase::UpToDate | Phase::Ready { .. } => theme::success(),
                                _ => theme::accent(),
                            })
                            .into_any_element(),
                        None => Spinner::new().with_size(px(28.)).into_any_element(),
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(headline))
                            .when_some(detail, |this, detail| {
                                this.child(div().text_small().text_color(theme::text_muted()).child(detail))
                            }),
                    ),
            )
            .when_some(
                match &phase {
                    Phase::Downloading { received, total, .. } => Some(update::percent(*received, *total)),
                    _ => None,
                },
                |this, percent| this.child(Progress::new("update-progress").value(percent as f32)),
            )
            .when(!buttons.is_empty(), |this| this.footer(h_flex().gap_2().children(buttons)))
    }
}

/// The chat list's foot while an update waits: "Restart to update" once it
/// is staged, or a pointer to the dialog when it can't install itself.
pub fn banner(cx: &App) -> Option<AnyElement> {
    let updater = update::updater(cx);
    let (label, ready) = match updater.read(cx).phase() {
        Phase::Ready { release } => (t!("update-banner-ready", version = release.version.to_string()), true),
        Phase::Available { release, .. } => (t!("update-available", version = release.version.to_string()), false),
        _ => return None,
    };
    Some(
        h_flex()
            .id("update-banner")
            .flex_none()
            .m_2()
            .px_3()
            .py_2()
            .gap_2()
            .rounded_lg()
            .cursor_pointer()
            .bg(theme::accent())
            .text_color(theme::on_accent())
            .text_body()
            .font_weight(FontWeight::SEMIBOLD)
            .hover(|this| this.opacity(0.9))
            .child(Icon::new(if ready { Lucide::RefreshCw } else { Lucide::Download }).size(px(16.)))
            .child(div().flex_1().truncate().child(label))
            .on_click(move |_, window, cx| {
                if ready {
                    updater.update(cx, |updater, cx| updater.restart(cx));
                } else {
                    window.dispatch_action(Box::new(super::CheckForUpdates), cx);
                }
            })
            .into_any_element(),
    )
}
