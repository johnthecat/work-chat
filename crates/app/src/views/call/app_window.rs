//! macOS and Windows: the call's web view in a window of the app, laid
//! over the window's content.

use std::sync::Arc;

use gpui::{
    App, AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Render, Styled as _, Task, TitlebarOptions,
    Window, WindowBounds, WindowOptions, div, px, size,
};
use work_chat_core::{
    OwnedRoomId, Session,
    call::{CallBundle, CallIntent, CallWidget},
};
use wry::{
    Rect, WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};

use super::{PageEvent, configure, post, prepare, web_context};
use crate::{runtime, theme};

pub struct CallWindow {
    webview: Option<WebView>,
    /// Keeps the widget driver running.
    _widget: Option<CallWidget>,
    error: Option<String>,
    last_size: Option<gpui::Size<gpui::Pixels>>,
    _tasks: Vec<Task<()>>,
}

/// The call windows that are open, by room: a room has at most one. `None`
/// while its window is still opening, so a second click doesn't open another.
#[derive(Default)]
struct OpenCalls(std::collections::HashMap<OwnedRoomId, Option<gpui::AnyWindowHandle>>);
impl gpui::Global for OpenCalls {}

/// Open a call window for a room, or bring its open one forward.
pub fn open(session: Session, room_id: OwnedRoomId, room_name: String, intent: CallIntent, cx: &mut App) {
    match cx.default_global::<OpenCalls>().0.get(&room_id).copied() {
        Some(None) => return,
        Some(Some(handle)) if handle.update(cx, |_, window, _| window.activate_window()).is_ok() => return,
        _ => {}
    }
    cx.default_global::<OpenCalls>().0.insert(room_id.clone(), None);
    let bounds = Bounds::centered(None, size(px(1000.), px(680.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(format!("Call \u{2014} {room_name}").into()),
            ..Default::default()
        }),
        window_min_size: Some(size(px(480.), px(360.))),
        ..Default::default()
    };
    let key = room_id.clone();
    let opened =
        cx.open_window(options, move |window, cx| cx.new(|cx| CallWindow::new(session, room_id, intent, window, cx)));
    cx.spawn(async move |cx| {
        let opened = opened.await;
        cx.update(|cx| {
            let calls = &mut cx.default_global::<OpenCalls>().0;
            match opened {
                Ok(handle) => {
                    calls.insert(key, Some(handle.into()));
                }
                Err(error) => {
                    calls.remove(&key);
                    tracing::warn!("could not open the call window: {error:#}");
                }
            }
        })
    })
    .detach();
}

impl CallWindow {
    fn new(
        session: Session,
        room_id: OwnedRoomId,
        intent: CallIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if !media_allowed_by_bundle() {
            // WebKit hides the camera and microphone from pages unless the
            // app says what it uses them for, which only an app bundle can.
            return Self {
                webview: None,
                _widget: None,
                error: Some(
                    "Calls need the app to run from its bundle (scripts/dev-bundle.sh), \
                     which tells macOS what the camera and microphone are for."
                        .to_owned(),
                ),
                last_size: None,
                _tasks: Vec::new(),
            };
        }
        let prepare = runtime::spawn(cx, prepare(session, room_id, intent));
        let task = cx.spawn_in(window, async move |this, cx| {
            let prepared = prepare.await.and_then(|r| r);
            this.update_in(cx, |this, window, cx| match prepared {
                Ok((bundle, widget)) => this.attach(bundle, widget, window, cx),
                Err(error) => {
                    tracing::warn!("could not start the call: {error:#}");
                    this.error = Some(format!("{error:#}"));
                    cx.notify();
                }
            })
            .ok();
        });
        Self { webview: None, _widget: None, error: None, last_size: None, _tasks: vec![task] }
    }

    fn attach(&mut self, bundle: Arc<CallBundle>, widget: CallWidget, window: &mut Window, cx: &mut Context<Self>) {
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
        let viewport = window.viewport_size();
        let mut context = web_context();
        let built = configure(WebViewBuilder::new_with_web_context(&mut context), bundle, &widget, events_tx)
            .with_bounds(rect(viewport))
            .build_as_child(window);
        let webview = match built {
            Ok(webview) => webview,
            Err(error) => {
                self.error = Some(format!("The call view didn\u{2019}t start: {error}"));
                cx.notify();
                return;
            }
        };
        self.webview = Some(webview);
        self.last_size = Some(viewport);

        // Messages from the widget API to the page.
        let handle = widget.handle.clone();
        self._tasks.push(cx.spawn(async move |this, cx| {
            while let Some(message) = handle.recv().await {
                let sent = this.update(cx, |this, _| {
                    if let Some(webview) = &this.webview {
                        post(webview, &message);
                    }
                });
                if sent.is_err() {
                    break;
                }
            }
        }));
        self._tasks.push(cx.spawn_in(window, async move |_, cx| {
            // The only page event so far is the user leaving the call.
            if let Some(PageEvent::Close) = events_rx.recv().await {
                cx.update(|window, _| window.remove_window()).ok();
            }
        }));
        self._widget = Some(widget);
        cx.notify();
    }
}

impl Render for CallWindow {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        if self.last_size != Some(viewport)
            && let Some(webview) = &self.webview
        {
            if let Err(error) = webview.set_bounds(rect(viewport)) {
                tracing::warn!(%error, "could not resize the call view");
            }
            self.last_size = Some(viewport);
        }
        let message = match (&self.error, &self.webview) {
            (Some(error), _) => Some(error.clone()),
            (None, None) => Some("Starting the call\u{2026}".to_owned()),
            _ => None,
        };
        div()
            .size_full()
            .bg(theme::chat_bg())
            .flex()
            .items_center()
            .justify_center()
            .text_size(theme::font::BODY)
            .text_color(theme::text_muted())
            .children(message)
    }
}

#[cfg(target_os = "macos")]
fn media_allowed_by_bundle() -> bool {
    use objc2_foundation::{NSBundle, ns_string};
    NSBundle::mainBundle().objectForInfoDictionaryKey(ns_string!("NSMicrophoneUsageDescription")).is_some()
}

#[cfg(not(target_os = "macos"))]
fn media_allowed_by_bundle() -> bool {
    true
}

fn rect(size: gpui::Size<gpui::Pixels>) -> Rect {
    Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new(f64::from(f32::from(size.width)), f64::from(f32::from(size.height))).into(),
    }
}
