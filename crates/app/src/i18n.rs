//! The app's text in the user's language: Fluent messages in
//! `i18n/<language>/work-chat.ftl`, embedded in the binary. English is the
//! fallback, and `t!` checks every message id and its arguments
//! against it when the app is built.

use std::sync::LazyLock;

use i18n_embed::{
    DesktopLanguageRequester, LanguageLoader as _,
    fluent::{FluentLanguageLoader, fluent_language_loader},
};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "i18n/"]
struct Localizations;

pub static LOADER: LazyLock<FluentLanguageLoader> = LazyLock::new(|| {
    let loader = fluent_language_loader!();
    loader.load_fallback_language(&Localizations).expect("the English text is embedded");
    // Names and other values go in as they are, without the invisible marks
    // that isolate their direction: gpui draws those as missing glyphs.
    loader.set_use_isolating(false);
    loader
});

/// A message in the user's language: `t!("id")`, or `t!("id", name = value)`
/// for one with arguments.
macro_rules! t {
    ($($args:tt)*) => {
        i18n_embed_fl::fl!($crate::i18n::LOADER, $($args)*)
    };
}

/// Use the first of the system's languages the app has, and have the UI
/// library's own text follow it.
pub fn init() {
    let requested = DesktopLanguageRequester::requested_languages();
    if let Err(error) = i18n_embed::select(&*LOADER, &Localizations, &requested) {
        tracing::warn!("could not load the system's language: {error}");
    }
    gpui_component::set_locale(&LOADER.current_language().to_string());
}
