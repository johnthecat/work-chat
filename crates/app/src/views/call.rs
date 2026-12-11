//! A call, in its own window: Element Call in a web view, served from the
//! pinned bundle in memory and connected to the session through the widget
//! API. Closing the window leaves the call.
//!
//! On macOS and Windows the web view sits in a window of the app. On Linux
//! it needs a GTK window of its own (WebKitGTK can't join a Wayland window
//! of another toolkit), see `gtk_call`.

use std::{borrow::Cow, sync::Arc};

use gpui::App;
use work_chat_core::{
    OwnedRoomId, Session,
    call::{CallBundle, CallIntent, CallWidget},
};
use wry::{
    PermissionKind, PermissionResponse, WebView, WebViewBuilder,
    http::{Request, Response, header},
};

#[cfg(not(target_os = "linux"))]
mod app_window;
#[cfg(target_os = "linux")]
mod gtk_call;

/// Where the call app is served from inside the web view. WebView2 serves
/// custom protocols from `https://<protocol>.localhost`; the handler still
/// sees `ec://localhost/...`.
#[cfg(windows)]
const APP_ORIGIN: &str = "https://ec.localhost/";
#[cfg(not(windows))]
const APP_ORIGIN: &str = "ec://localhost/";

fn app_url() -> String {
    format!("{APP_ORIGIN}index.html")
}

/// The bridge between the page and the widget API: messages the page posts
/// to its parent (itself, in a top-level web view) go to the app, and the
/// page's answers to the app's requests too.
const BRIDGE: &str = r#"
window.addEventListener('message', function (event) {
  var data = event.data;
  if (!data || typeof data !== 'object') return;
  var fromWidget = data.api === 'fromWidget' && !data.response;
  var answer = data.api === 'toWidget' && data.response;
  if (fromWidget || answer) window.ipc.postMessage(JSON.stringify(data));
});
"#;

/// Only the call app's own files, the homeserver and the media servers it
/// is told about; no other scripts, frames or plug-ins.
const CSP: &str = "default-src 'self'; \
    script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval' blob:; \
    worker-src 'self' blob:; \
    style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: blob: https:; \
    media-src 'self' data: blob: mediastream:; \
    font-src 'self' data:; \
    connect-src 'self' https: wss:; \
    object-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none'";

/// What the page asked the app to do.
enum PageEvent {
    /// The user left the call.
    Close,
}

/// Open a call window for a room, or bring its open one forward.
pub fn open(session: Session, room_id: OwnedRoomId, room_name: String, intent: CallIntent, cx: &mut App) {
    #[cfg(target_os = "linux")]
    {
        gtk_call::open(session, room_id, room_name, intent, cx);
    }
    #[cfg(not(target_os = "linux"))]
    app_window::open(session, room_id, room_name, intent, cx);
}

/// The pinned call app and a widget connected to the room's call.
async fn prepare(
    session: Session,
    room_id: OwnedRoomId,
    intent: CallIntent,
) -> anyhow::Result<(Arc<CallBundle>, CallWidget)> {
    let url = app_url();
    let (bundle, widget) =
        tokio::try_join!(CallBundle::load_cached(), session.call_widget(&room_id, &url, intent, true))?;
    Ok((Arc::new(bundle), widget))
}

/// Where the web view keeps its working files: its own folder on Windows,
/// the system's default elsewhere.
fn web_context() -> wry::WebContext {
    let folder = if cfg!(windows) { work_chat_core::webview_dir().ok() } else { None };
    wry::WebContext::new(folder)
}

/// The call web view, on every platform: the call app from memory, private
/// browsing, the widget API bridge, camera and microphone only, links in
/// the browser.
fn configure<'a>(
    builder: WebViewBuilder<'a>,
    bundle: Arc<CallBundle>,
    widget: &CallWidget,
    events: tokio::sync::mpsc::UnboundedSender<PageEvent>,
) -> WebViewBuilder<'a> {
    let handle = widget.handle.clone();
    let builder = builder
        .with_url(widget.url.as_str())
        // Nothing the call stores outlives the window.
        .with_incognito(true)
        .with_background_color((0x17, 0x21, 0x2b, 0xff))
        .with_initialization_script(BRIDGE)
        .with_custom_protocol("ec".to_owned(), move |_, request| serve(&bundle, &request))
        .with_ipc_handler(move |request: Request<String>| {
            let message = request.into_body();
            if is_close(&message) {
                let _ = events.send(PageEvent::Close);
            }
            handle.send(message);
        })
        .with_permission_handler(|kind| match kind {
            PermissionKind::Microphone | PermissionKind::Camera => PermissionResponse::Allow,
            _ => PermissionResponse::Deny,
        })
        // Links open in the browser, never inside the call window.
        .with_navigation_handler(|url| {
            let inside = url.starts_with(APP_ORIGIN);
            if !inside {
                crate::external::open_web(&url);
            }
            inside
        })
        .with_new_window_req_handler(|url, _| {
            crate::external::open_web(&url);
            wry::NewWindowResponse::Deny
        });
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows as _;
        // A secure context, which the camera and microphone need.
        builder.with_https_scheme(true)
    };
    builder
}

/// Pass a widget API message to the page.
fn post(webview: &WebView, message: &str) {
    if let Err(error) = webview.evaluate_script(&format!("window.postMessage({message}, '*');")) {
        tracing::warn!(%error, "could not pass a message to the call");
    }
}

/// The page asks to close: the user hung up or left.
fn is_close(message: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(message).is_ok_and(|value| {
        matches!(value.get("action").and_then(|a| a.as_str()), Some("io.element.close" | "im.vector.hangup"))
    })
}

fn serve(bundle: &CallBundle, request: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let path = request.uri().path();
    let Some(body) = bundle.file(path) else {
        return Response::builder().status(404).body(Cow::Borrowed(&[][..])).unwrap_or_default();
    };
    let mime = mime_guess::from_path(path.trim_start_matches('/')).first_raw().unwrap_or(if path == "/" {
        "text/html"
    } else {
        "application/octet-stream"
    });
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header("Content-Security-Policy", CSP)
        .header("X-Content-Type-Options", "nosniff")
        .body(Cow::Owned(body.to_vec()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::is_close;

    #[test]
    fn recognises_hang_up() {
        assert!(is_close(r#"{"api":"fromWidget","action":"im.vector.hangup","data":{}}"#));
        assert!(is_close(r#"{"api":"fromWidget","action":"io.element.close","data":{}}"#));
        assert!(!is_close(r#"{"api":"fromWidget","action":"send_event","data":{}}"#));
        assert!(!is_close("not json"));
    }
}
