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
    change(settings);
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
