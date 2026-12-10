//! Linux: the call in a GTK window. WebKitGTK only lives in GTK widgets, and
//! a GTK widget can't join a Wayland window of another toolkit, so the call
//! gets a window of its own (on X11 too, for one way of doing it).
//!
//! gpui runs its own event loop, so GTK's is pumped from gpui's main thread,
//! only while a call is open. GTK is set up the first time.

use std::{collections::HashMap, rc::Rc, sync::Arc, time::Duration};

use gpui::{App, AppContext as _, Global, Task};
use gtk::{glib, prelude::*};
use work_chat_core::{
    OwnedRoomId, Session,
    call::{CallBundle, CallIntent, CallWidget},
};
use wry::{WebView, WebViewBuilder, WebViewBuilderExtUnix as _};

use super::{PageEvent, configure, post, prepare, web_context};
use crate::runtime;

/// How often GTK's events are handled while a call is open.
const PUMP: Duration = Duration::from_millis(8);

struct Call {
    window: gtk::Window,
    /// Set once the call app is ready.
    webview: Option<Rc<WebView>>,
    /// Keeps the widget driver running.
    _widget: Option<CallWidget>,
    _tasks: Vec<Task<()>>,
}

/// Open calls by room, and whether GTK is pumped.
#[derive(Default)]
struct Calls {
    rooms: HashMap<OwnedRoomId, Call>,
    gtk_ready: bool,
    pumping: bool,
}
impl Global for Calls {}

pub fn open(session: Session, room_id: OwnedRoomId, room_name: String, intent: CallIntent, cx: &mut App) {
    if let Some(call) = cx.default_global::<Calls>().rooms.get(&room_id) {
        call.window.present();
        return;
    }
    if let Err(error) = init_gtk(cx) {
        tracing::warn!("could not open the call window: {error:#}");
        return;
    }

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title(&format!("Call \u{2014} {room_name}"));
    window.set_default_size(1000, 680);
    window.set_size_request(480, 360);
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let status = gtk::Label::new(Some("Starting the call\u{2026}"));
    container.pack_start(&status, true, true, 0);
    window.add(&container);

    let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
    // Closing the window leaves the call.
    let closed = events_tx.clone();
    window.connect_delete_event(move |_, _| {
        let _ = closed.send(PageEvent::Close);
        glib::Propagation::Proceed
    });
    window.show_all();

    let prepare = runtime::spawn(cx, prepare(session, room_id.clone(), intent));
    let room = room_id.clone();
    let start = cx.spawn(async move |cx| {
        let prepared = prepare.await.and_then(|r| r);
        cx.update(|cx| match prepared {
            Ok((bundle, widget)) => attach(&room, bundle, widget, &container, &status, events_tx, cx),
            Err(error) => {
                tracing::warn!("could not start the call: {error:#}");
                status.set_text(&format!("{error:#}"));
            }
        });
    });
    let room = room_id.clone();
    let close = cx.spawn(async move |cx| {
        if let Some(PageEvent::Close) = events_rx.recv().await {
            cx.update(|cx| leave(&room, cx));
        }
    });
    cx.default_global::<Calls>()
        .rooms
        .insert(room_id, Call { window, webview: None, _widget: None, _tasks: vec![start, close] });
    pump(cx);
}

/// Put the call app in the window, and connect it to the widget.
fn attach(
    room_id: &OwnedRoomId,
    bundle: Arc<CallBundle>,
    widget: CallWidget,
    container: &gtk::Box,
    status: &gtk::Label,
    events: tokio::sync::mpsc::UnboundedSender<PageEvent>,
    cx: &mut App,
) {
    // The window was closed while the call got ready.
    if !cx.default_global::<Calls>().rooms.contains_key(room_id) {
        return;
    }
    let mut context = web_context();
    let built =
        configure(WebViewBuilder::new_with_web_context(&mut context), bundle, &widget, events).build_gtk(container);
    let webview = match built {
        Ok(webview) => Rc::new(webview),
        Err(error) => {
            status.set_text(&format!("The call view didn\u{2019}t start: {error}"));
            return;
        }
    };
    container.remove(status);
    container.show_all();

    // Messages from the widget API to the page.
    let handle = widget.handle.clone();
    let page = Rc::downgrade(&webview);
    let forward = cx.spawn(async move |_| {
        while let Some(message) = handle.recv().await {
            let Some(webview) = page.upgrade() else { break };
            post(&webview, &message);
        }
    });
    if let Some(call) = cx.default_global::<Calls>().rooms.get_mut(room_id) {
        call.webview = Some(webview);
        call._widget = Some(widget);
        call._tasks.push(forward);
    }
}

/// End a room's call: the widget stops, the web view and window go away.
fn leave(room_id: &OwnedRoomId, cx: &mut App) {
    let Some(call) = cx.default_global::<Calls>().rooms.remove(room_id) else { return };
    let Call { window, webview, _widget, _tasks } = call;
    drop(webview);
    drop(_widget);
    // Closing again from here finds no call and does nothing more.
    window.close();
}

/// Set GTK up once, on gpui's main thread, with the app's id so the
/// desktop groups the call window with the app.
fn init_gtk(cx: &mut App) -> anyhow::Result<()> {
    if cx.default_global::<Calls>().gtk_ready {
        return Ok(());
    }
    glib::set_prgname(Some(crate::APP_ID));
    glib::set_application_name(crate::APP_NAME);
    gtk::init().map_err(|error| anyhow::anyhow!("GTK didn\u{2019}t start: {error}"))?;
    cx.default_global::<Calls>().gtk_ready = true;
    Ok(())
}

/// Handle GTK's events while any call window is open.
fn pump(cx: &mut App) {
    let calls = cx.default_global::<Calls>();
    if calls.pumping {
        return;
    }
    calls.pumping = true;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(PUMP).await;
            while gtk::events_pending() {
                gtk::main_iteration_do(false);
            }
            let open = cx.update(|cx| {
                let calls = cx.default_global::<Calls>();
                calls.pumping = !calls.rooms.is_empty();
                calls.pumping
            });
            if !open {
                // Let the closed window finish going away.
                while gtk::events_pending() {
                    gtk::main_iteration_do(false);
                }
                break;
            }
        }
    })
    .detach();
}
