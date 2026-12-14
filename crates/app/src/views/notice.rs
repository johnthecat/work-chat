//! A short line rising from the bottom of a window for a few seconds: what
//! just happened, or why it failed. Each window shows its own.

use std::time::Duration;

use gpui::{Context, IntoElement, ParentElement as _, SharedString, Styled as _, Task, div, px};

use crate::motion;
use crate::theme::{self, TextScale as _};

/// How long a notice stays.
const SHOWN_FOR: Duration = Duration::from_secs(6);

#[derive(Default)]
pub struct Notice {
    text: Option<SharedString>,
    /// Hides it; a newer notice replaces it, and so its timer.
    timer: Option<Task<()>>,
}

impl Notice {
    /// Show `text` in place of any notice before it. `slot` finds this notice
    /// in its view again, to hide it.
    pub fn show<V: 'static>(
        &mut self,
        text: impl Into<SharedString>,
        slot: fn(&mut V) -> &mut Notice,
        cx: &mut Context<V>,
    ) {
        self.text = Some(text.into());
        cx.notify();
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOWN_FOR).await;
            this.update(cx, |view, cx| {
                slot(view).text = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Laid over the window, above its bottom edge.
    pub fn render(&self) -> Option<impl IntoElement + use<>> {
        let text = self.text.clone()?;
        let id = SharedString::from(format!("notice-{text}"));
        Some(
            div().absolute().bottom(px(90.)).left_0().right_0().flex().justify_center().child(motion::rise_in(
                id,
                div()
                    .max_w(px(520.))
                    .px_4()
                    .py_2()
                    .rounded_lg()
                    .bg(theme::pill_bg())
                    .border_1()
                    .border_color(theme::divider())
                    .text_body()
                    .child(text),
            )),
        )
    }
}
