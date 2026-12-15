//! Desktop notifications, the unread badge on the app icon, and clicks on
//! notifications.
//!
//! macOS uses the User Notifications framework, which only works for an app
//! bundle; an unbundled binary (plain `cargo run`) bounces the Dock icon
//! instead. Delivered notifications of a room are withdrawn once the room is
//! opened, and all of them at sign-out, so the notification center keeps as
//! little as possible.

use gpui::{App, AppContext as _, Entity, EventEmitter, Global};
use work_chat_core::OwnedRoomId;

/// What a notification shows. `room` groups it and is what a click opens.
pub struct DesktopNotification {
    pub title: String,
    pub body: String,
    pub room: Option<OwnedRoomId>,
}

/// Emitted when the user clicks a notification of a room.
pub struct NotificationClicked(pub OwnedRoomId);

pub struct Clicks;

impl EventEmitter<NotificationClicked> for Clicks {}

struct ClickHub(Entity<Clicks>);

impl Global for ClickHub {}

/// Set up the platform side; call once at startup.
pub fn init(cx: &mut App) {
    let hub = cx.new(|_| Clicks);
    cx.set_global(ClickHub(hub.clone()));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    platform::init(sender);
    cx.spawn(async move |cx| {
        while let Some(room) = receiver.recv().await {
            let Ok(room) = OwnedRoomId::try_from(room) else { continue };
            hub.update(cx, |_, cx| cx.emit(NotificationClicked(room)));
        }
    })
    .detach();
}

/// The entity that emits [`NotificationClicked`].
pub fn clicks(cx: &App) -> Entity<Clicks> {
    cx.global::<ClickHub>().0.clone()
}

pub fn show(notification: DesktopNotification) {
    platform::show(notification);
}

/// Withdraw the delivered notifications of a room.
pub fn clear_room(room: &OwnedRoomId) {
    platform::clear_room(room.as_str());
}

/// Withdraw every delivered notification and the badge (sign-out).
pub fn clear_all() {
    platform::clear_all();
    set_badge(0);
}

/// The number on the app icon; 0 hides it. Set on every room list update,
/// so the system is only asked when the number changes.
pub fn set_badge(count: u64) {
    static SHOWN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if SHOWN.swap(count, std::sync::atomic::Ordering::Relaxed) != count {
        platform::set_badge(count);
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::{
        collections::HashMap,
        sync::{
            Mutex, OnceLock,
            atomic::{AtomicU64, Ordering},
        },
    };

    use block2::RcBlock;
    use objc2::{
        AllocAnyThread as _, DefinedClass as _, MainThreadMarker, define_class, msg_send,
        rc::Retained,
        runtime::{Bool, ProtocolObject},
    };
    use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};
    use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationPresentationOptions,
        UNNotificationRequest, UNNotificationResponse, UNNotificationSound, UNUserNotificationCenter,
        UNUserNotificationCenterDelegate,
    };

    use super::DesktopNotification;

    type Sender = tokio::sync::mpsc::UnboundedSender<String>;

    pub struct Ivars {
        clicks: Sender,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "WorkChatNotificationDelegate"]
        #[ivars = Ivars]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            /// Show notifications even while the app is in front: the app
            /// only sends them when the message is not already on screen.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                handler.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                handler: &block2::DynBlock<dyn Fn()>,
            ) {
                let room = response.notification().request().content().threadIdentifier();
                if room.length() > 0 {
                    let _ = self.ivars().clicks.send(room.to_string());
                }
                handler.call(());
            }
        }
    );

    struct State {
        center: Retained<UNUserNotificationCenter>,
        _delegate: Retained<Delegate>,
        /// Identifiers of delivered notifications, per room.
        delivered: Mutex<HashMap<String, Vec<String>>>,
    }

    // SAFETY: UNUserNotificationCenter is documented as thread-safe; the
    // delegate is only read by the framework, and its one ivar is a channel
    // sender, which is Send. `delivered` is behind a Mutex.
    unsafe impl Send for State {}
    // SAFETY: as for Send: no field is mutated through a shared reference
    // except `delivered`, which the Mutex guards.
    unsafe impl Sync for State {}

    static STATE: OnceLock<Option<State>> = OnceLock::new();
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    pub fn init(clicks: Sender) {
        STATE.get_or_init(|| {
            // The framework raises an exception for a process without a
            // bundle identifier.
            if NSBundle::mainBundle().bundleIdentifier().is_none() {
                tracing::info!("not running from an app bundle: notifications only bounce the Dock icon");
                return None;
            }
            let center = UNUserNotificationCenter::currentNotificationCenter();
            let delegate = Delegate::alloc().set_ivars(Ivars { clicks });
            // SAFETY: `delegate` is freshly allocated with its ivars set, and
            // NSObject's `init` takes no arguments and returns the same object.
            let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
            center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            let done = RcBlock::new(|granted: Bool, _error: *mut NSError| {
                if !granted.as_bool() {
                    tracing::info!("notifications are not allowed for this app");
                }
            });
            center.requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound | UNAuthorizationOptions::Badge,
                &done,
            );
            Some(State { center, _delegate: delegate, delivered: Mutex::default() })
        });
    }

    fn state() -> Option<&'static State> {
        STATE.get().and_then(Option::as_ref)
    }

    pub fn show(notification: DesktopNotification) {
        let Some(state) = state() else {
            if let Some(mtm) = MainThreadMarker::new() {
                NSApplication::sharedApplication(mtm)
                    .requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
            }
            return;
        };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notification.title));
        content.setBody(&NSString::from_str(&notification.body));
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        let room = notification.room.as_ref().map_or_default(|room| room.to_string());
        content.setThreadIdentifier(&NSString::from_str(&room));
        let id = format!("work-chat-{}", NEXT_ID.fetch_add(1, Ordering::Relaxed));
        let request =
            UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&id), &content, None);
        state.center.addNotificationRequest_withCompletionHandler(&request, None);
        if let Ok(mut delivered) = state.delivered.lock() {
            delivered.entry(room).or_default().push(id);
        }
    }

    pub fn clear_room(room: &str) {
        let Some(state) = state() else { return };
        let ids = state.delivered.lock().ok().and_then(|mut d| d.remove(room));
        if let Some(ids) = ids {
            let ids: Vec<Retained<NSString>> = ids.iter().map(|id| NSString::from_str(id)).collect();
            state.center.removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(&ids));
        }
    }

    pub fn clear_all() {
        let Some(state) = state() else { return };
        state.center.removeAllDeliveredNotifications();
        if let Ok(mut delivered) = state.delivered.lock() {
            delivered.clear();
        }
    }

    pub fn set_badge(count: u64) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let label =
            (count > 0).then(|| NSString::from_str(&if count > 99 { "99+".to_owned() } else { count.to_string() }));
        NSApplication::sharedApplication(mtm).dockTile().setBadgeLabel(label.as_deref());
    }
}

/// Linux and Windows: the system's notifications through notify-rust. A
/// thread per notification waits for its click. On Linux a room's
/// notifications are withdrawn like on macOS; Windows keeps them in its
/// notification center until the user clears them.
#[cfg(not(target_os = "macos"))]
mod platform {
    use std::sync::{Mutex, OnceLock};

    use notify_rust::NotificationResponse;

    use super::DesktopNotification;

    static CLICKS: OnceLock<tokio::sync::mpsc::UnboundedSender<String>> = OnceLock::new();

    /// Notifications on screen, by room: (room, the server's id). A new one
    /// for a room replaces the room's last, so at most one per room waits.
    #[cfg(target_os = "linux")]
    static SHOWN: Mutex<Vec<(String, u32)>> = Mutex::new(Vec::new());

    pub fn init(clicks: tokio::sync::mpsc::UnboundedSender<String>) {
        let _ = CLICKS.set(clicks);
        #[cfg(windows)]
        register_identity();
    }

    /// The app's identity on Windows (AppUserModelID): notifications show
    /// its name and icon, and the taskbar groups its windows by it. The dev
    /// build has its own, as on macOS.
    #[cfg(windows)]
    const AUMID: &str = if cfg!(debug_assertions) { "dev.workchat.WorkChat.dev" } else { crate::APP_ID };

    #[cfg(windows)]
    const ICON: &[u8] = include_bytes!("../../../packaging/icons/windows/work-chat.ico");

    /// Windows shows a notification under the identity it is sent for. An
    /// app run from a folder rather than installed has none until it
    /// registers one, under the user's own classes: without it, its
    /// notifications would show as Windows PowerShell's. Every start, so a
    /// moved folder or a new icon takes effect.
    #[cfg(windows)]
    fn register_identity() {
        use windows::{
            Win32::{
                System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW},
                UI::Shell::SetCurrentProcessExplicitAppUserModelID,
            },
            core::HSTRING,
        };
        let icon = work_chat_core::icon_file()
            .ok()
            .filter(|path| std::fs::read(path).is_ok_and(|bytes| bytes == ICON) || std::fs::write(path, ICON).is_ok());
        let key = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{AUMID}"));
        let set = |name: &str, value: &str| {
            let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
            let Ok(size) = u32::try_from(data.len() * 2) else { return };
            // SAFETY: the key and value names are NUL-terminated wide
            // strings, alive for the call; `data` is a NUL-terminated wide
            // string of `size` bytes, as REG_SZ wants.
            let status = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    &key,
                    &HSTRING::from(name),
                    REG_SZ.0,
                    Some(data.as_ptr().cast()),
                    size,
                )
            };
            if let Err(error) = status.ok() {
                tracing::warn!(%error, "could not register the app for notifications");
            }
        };
        set("DisplayName", crate::APP_NAME);
        if let Some(icon) = icon {
            set("IconUri", &icon.to_string_lossy());
        }
        // SAFETY: the ID is a NUL-terminated wide string, alive for the call.
        if let Err(error) = unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(AUMID)) } {
            tracing::warn!(%error, "could not set the app's identity");
        }
    }

    pub fn show(notification: DesktopNotification) {
        let room = notification.room.as_ref().map(|room| room.to_string());
        #[cfg(target_os = "linux")]
        if let Some(room) = &room {
            clear_room(room);
        }
        std::thread::spawn(move || {
            let mut shown = notify_rust::Notification::new();
            shown.appname(crate::APP_NAME).summary(&notification.title).body(&notification.body);
            if room.is_some() {
                shown.action("default", &t!("common-open"));
            }
            #[cfg(windows)]
            shown.app_id(AUMID);
            #[cfg(target_os = "linux")]
            shown
                .hint(notify_rust::Hint::DesktopEntry(crate::APP_ID.to_owned()))
                .hint(notify_rust::Hint::Category("im.received".to_owned()));
            let handle = match shown.show() {
                Ok(handle) => handle,
                Err(error) => {
                    tracing::warn!(%error, "could not show a notification");
                    return;
                }
            };
            let Some(room) = room else { return };
            #[cfg(target_os = "linux")]
            let id = handle.id();
            #[cfg(target_os = "linux")]
            if let Ok(mut shown) = SHOWN.lock() {
                shown.push((room.clone(), id));
            }
            let clicked = Mutex::new(false);
            let _ = handle.wait_for_response(|response: &NotificationResponse| {
                let opened = match response {
                    NotificationResponse::Default => true,
                    NotificationResponse::Action(action) => action == "default",
                    _ => false,
                };
                if let Ok(mut clicked) = clicked.lock() {
                    *clicked = opened;
                }
            });
            #[cfg(target_os = "linux")]
            if let Ok(mut shown) = SHOWN.lock() {
                shown.retain(|(_, shown)| *shown != id);
            }
            if clicked.into_inner().unwrap_or(false)
                && let Some(clicks) = CLICKS.get()
            {
                let _ = clicks.send(room);
            }
        });
    }

    #[cfg(target_os = "linux")]
    pub fn clear_room(room: &str) {
        let ids: Vec<u32> = match SHOWN.lock() {
            Ok(mut shown) => {
                let (gone, kept) = std::mem::take(&mut *shown).into_iter().partition(|(shown, _)| shown == room);
                *shown = kept;
                gone.into_iter().map(|(_, id)| id).collect()
            }
            Err(_) => return,
        };
        close(ids);
    }

    #[cfg(target_os = "linux")]
    pub fn clear_all() {
        let ids = SHOWN.lock().map_or_default(|mut shown| std::mem::take(&mut *shown));
        close(ids.into_iter().map(|(_, id)| id).collect());
    }

    /// Withdraw notifications from the screen and the notification list.
    #[cfg(target_os = "linux")]
    fn close(ids: Vec<u32>) {
        if ids.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            let closed = zbus::blocking::Connection::session().and_then(|bus| {
                let server = zbus::blocking::Proxy::new(
                    &bus,
                    "org.freedesktop.Notifications",
                    "/org/freedesktop/Notifications",
                    "org.freedesktop.Notifications",
                )?;
                for id in ids {
                    server.call::<_, _, ()>("CloseNotification", &(id,))?;
                }
                Ok(())
            });
            if let Err(error) = closed {
                tracing::debug!(%error, "could not withdraw notifications");
            }
        });
    }

    #[cfg(windows)]
    pub fn clear_room(_room: &str) {}

    #[cfg(windows)]
    pub fn clear_all() {}

    /// Neither has a badge on the app icon that an app sets this way.
    pub fn set_badge(_count: u64) {}
}
