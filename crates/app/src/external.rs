//! Handing addresses and files to other apps. Errors are logged by kind
//! only: their text would carry the address or file name.

use std::{ffi::OsStr, path::Path};

/// Whether `url` is a web or mail address, the only links given to other
/// apps (never `file:`, custom schemes or anything else).
pub fn is_web(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    ["https://", "http://", "mailto:"].iter().any(|scheme| lower.starts_with(scheme))
}

/// Open a web or mail address in the default app; anything else is refused.
pub fn open_web(url: &str) {
    if is_web(url) {
        tracing::info!(target: work_chat_core::activity::TARGET, "open a link in the browser");
        open(url, "link");
    } else {
        tracing::warn!("refused to open a link that is not a web or mail address");
    }
}

/// Open a file this app wrote, in the default app for its type.
pub fn open_file(path: &Path) {
    tracing::info!(target: work_chat_core::activity::TARGET, "open a file in another app");
    open(path, "file");
}

fn open(target: impl AsRef<OsStr>, what: &str) {
    if let Err(error) = open::that_detached(target) {
        tracing::warn!("could not open a {what}: {:?}", error.kind());
    }
}
