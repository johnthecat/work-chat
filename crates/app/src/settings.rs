//! Device preferences, readable from any view.

use gpui::{App, Global};
use work_chat_core::settings::Settings;

/// The settings, as a global a view can observe to hear of changes.
pub struct AppSettings(Settings);

impl Global for AppSettings {}

pub fn init(cx: &mut App) {
    cx.set_global(AppSettings(Settings::load()));
}

pub fn get(cx: &App) -> &Settings {
    &cx.global::<AppSettings>().0
}

/// Change the settings, save them, and redraw.
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let settings = &mut cx.global_mut::<AppSettings>().0;
    let theme = settings.theme;
    let before = serde_json::to_value(&*settings);
    change(settings);
    log_changes(before.ok(), serde_json::to_value(&*settings).ok());
    if let Err(error) = settings.save() {
        tracing::warn!("{error:#}");
    }
    let new_theme = settings.theme;
    if new_theme != theme {
        crate::theme::apply(new_theme, cx);
    }
    crate::mcp::settings_changed(cx);
    cx.refresh_windows();
}

/// Log the settings the user changed, with their new values: choices and
/// switches, nothing personal. Not the window's size and place, which
/// change as it moves.
fn log_changes(before: Option<serde_json::Value>, after: Option<serde_json::Value>) {
    let (Some(serde_json::Value::Object(before)), Some(serde_json::Value::Object(after))) = (before, after) else {
        return;
    };
    for (key, value) in after.iter().filter(|(key, _)| !matches!(key.as_str(), "window" | "chat_list_width")) {
        if before.get(key) == Some(value) {
            continue;
        }
        // A folder's path can name people or projects.
        if key == "download_dir" {
            let to = if value.is_null() { "the default" } else { "another folder" };
            tracing::info!(target: work_chat_core::activity::TARGET, "setting {key}: {to}");
        } else {
            tracing::info!(target: work_chat_core::activity::TARGET, "setting {key}: {value}");
        }
    }
}
