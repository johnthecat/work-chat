//! Device preferences, kept in `<data dir>/work-chat/settings.json`
//! (`work-chat-dev` for a debug build).
//! Nothing secret or account-specific goes here.

use std::collections::BTreeSet;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    store::{create_private_dir, data_dir, write_private},
    timeline::ChangeKind,
};

/// How much a desktop notification reveals. The OS keeps delivered
/// notifications in its notification center (on disk, unencrypted, and
/// visible on the lock screen), so the default shows who wrote, never what.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationContent {
    /// No desktop notifications.
    Off,
    /// "New message", without the chat or the sender.
    Hidden,
    /// The chat and the sender, without the message.
    #[default]
    Sender,
    /// The chat, the sender and the start of the message.
    Message,
}

/// The colour theme: Day or Night, or whichever of them matches the system
/// appearance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    Day,
    Night,
    /// Day while the system is light, Night while it is dark.
    #[default]
    // A theme this version no longer has follows the system too, rather
    // than failing to read (and so resetting) every other setting.
    #[serde(other)]
    System,
}

impl ThemeChoice {
    /// Every choice, in the order they are offered.
    pub const ALL: [Self; 3] = [Self::System, Self::Day, Self::Night];
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub notifications: NotificationContent,
    /// Share message keys only with sessions their owner has verified, and
    /// refuse messages sent from sessions nobody verified. A stolen or
    /// planted login then cannot read new messages or pose as its owner.
    /// Read when signing in, so a change applies after a restart.
    pub verified_sessions_only: bool,
    /// Show previews of web links in messages. Off by default: the server
    /// fetches each linked page, so it (and the linked site) learns which
    /// links were read, including links from encrypted chats.
    pub link_previews: bool,
    /// Let AI agents the user approves (MCP clients such as Claude Code,
    /// on this computer) read their chats and open them in the app. Off by
    /// default: what an agent reads can go to the AI service behind it.
    /// Whether they may also send messages is kept in the OS credential
    /// store with the list of agents (crates/mcp), not here, where an agent
    /// with a shell could turn it on.
    pub ai_agents: bool,
    /// The port the MCP server listens on (on 127.0.0.1), kept so agents
    /// set up once keep reaching it; picked when first turned on.
    pub ai_agents_port: Option<u16>,
    pub theme: ThemeChoice,
    /// The language the app is shown in, by its tag (`fr`, `pt-BR`); `None`
    /// to follow the system. A tag the app no longer has falls back the same
    /// way.
    pub language: Option<String>,
    /// A person picked after `@` goes into the composer as a chip, one
    /// block deleted whole, rather than as text that can be edited.
    pub mention_chips: bool,
    /// The kinds of room change (joins, renames…) left out of chats. All
    /// show by default.
    #[serde(deserialize_with = "known_kinds")]
    pub hidden_changes: BTreeSet<ChangeKind>,
    /// Look for new versions now and then, download them in the background
    /// and install them at the next restart (update.rs).
    pub check_for_updates: bool,
    /// The chat list's width in pixels, as the user last dragged it;
    /// `None` for the default.
    pub chat_list_width: Option<u32>,
    /// Where the main window was, as it was last moved or resized; `None`
    /// to open it centered at its default size.
    pub window: Option<WindowPlacement>,
    /// Where received files are downloaded; `None` for the system's
    /// downloads folder (see [`Settings::downloads_folder`]).
    pub download_dir: Option<std::path::PathBuf>,
    /// How much room, in bytes, the media cache (pictures, videos and files
    /// already shown, kept encrypted in the store) may take; `None` for no
    /// limit. Over it, the media unused longest go.
    pub media_cache_limit: Option<u64>,
    /// A frame rate meter over every window, for finding what is slow.
    pub show_fps: bool,
}

/// The media cache limits offered, from the smallest; then no limit.
pub const MEDIA_CACHE_LIMITS: [u64; 5] = [256 << 20, 512 << 20, 1 << 30, 2 << 30, 5 << 30];

/// The main window's place on screen, in the system's logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Maximized: the place is where it goes back to when restored. (A
    /// full-screen window opens back as a window.)
    pub maximized: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            notifications: NotificationContent::default(),
            verified_sessions_only: true,
            link_previews: false,
            ai_agents: false,
            ai_agents_port: None,
            theme: ThemeChoice::default(),
            language: None,
            mention_chips: false,
            hidden_changes: BTreeSet::new(),
            check_for_updates: true,
            chat_list_width: None,
            window: None,
            download_dir: None,
            media_cache_limit: Some(1 << 30),
            show_fps: false,
        }
    }
}

/// The kinds of room change named, without any this version doesn't have
/// (rather than failing to read, and so resetting, every other setting).
fn known_kinds<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeSet<ChangeKind>, D::Error> {
    use serde::de::value::{Error, StringDeserializer};
    let names = Vec::<String>::deserialize(deserializer)?;
    Ok(names
        .into_iter()
        .filter_map(|name| ChangeKind::deserialize(StringDeserializer::<Error>::new(name)).ok())
        .collect())
}

impl Settings {
    /// Where received files go: the folder picked in settings, or the
    /// system's downloads folder (`~/Downloads`; on Linux the XDG one).
    pub fn downloads_folder(&self) -> std::path::PathBuf {
        self.download_dir.clone().unwrap_or_else(default_downloads_folder)
    }

    /// The saved settings, or the defaults.
    pub fn load() -> Self {
        let read = || -> Result<Self> {
            let path = data_dir()?.join("settings.json");
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let (settings, dropped) = Self::parse(&bytes);
                    if !dropped.is_empty() {
                        // Kept as it was, for the next save not to lose it.
                        let aside = path.with_extension("json.unreadable");
                        let kept = write_private(&aside, &bytes);
                        tracing::warn!(?dropped, kept = kept.is_ok(), "settings it can't read are back to defaults");
                    }
                    Ok(settings)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
                Err(error) => Err(error).context("reading settings"),
            }
        };
        read().unwrap_or_else(|error| {
            tracing::warn!("{error:#}; using default settings");
            Self::default()
        })
    }

    /// Settings from saved JSON, setting by setting: one this version can't
    /// read (from a newer version, or a damaged file) takes its default, and
    /// the others are kept. Also the names of those that couldn't be read.
    fn parse(bytes: &[u8]) -> (Self, Vec<String>) {
        let Ok(serde_json::Value::Object(saved)) = serde_json::from_slice(bytes) else {
            return (Self::default(), vec!["(the whole file)".to_owned()]);
        };
        let Ok(serde_json::Value::Object(mut merged)) = serde_json::to_value(Self::default()) else {
            return (Self::default(), Vec::new());
        };
        let mut dropped = Vec::new();
        for (key, value) in saved {
            let previous = merged.insert(key.clone(), value);
            if serde_json::from_value::<Self>(serde_json::Value::Object(merged.clone())).is_err() {
                match previous {
                    Some(previous) => merged.insert(key.clone(), previous),
                    None => merged.remove(&key),
                };
                dropped.push(key);
            }
        }
        let settings = serde_json::from_value(serde_json::Value::Object(merged)).unwrap_or_default();
        (settings, dropped)
    }

    pub fn save(&self) -> Result<()> {
        let dir = data_dir()?;
        create_private_dir(&dir).context("creating the data folder")?;
        write_private(&dir.join("settings.json"), &serde_json::to_vec_pretty(self)?).context("saving settings")
    }
}

/// The system's downloads folder, or one named so in the home folder where
/// the system names none.
pub fn default_downloads_folder() -> std::path::PathBuf {
    dirs::download_dir().unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join("Downloads"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_survive_removed_ones() {
        let theme = |json: &str| serde_json::from_str::<Settings>(json).unwrap().theme;
        assert_eq!(theme(r#"{"theme":"night"}"#), ThemeChoice::Night);
        // A removed theme must not throw away the other settings.
        let settings: Settings = serde_json::from_str(r#"{"theme":"tokyo_day","link_previews":true}"#).unwrap();
        assert_eq!(settings.theme, ThemeChoice::System);
        assert!(settings.link_previews);
    }

    #[test]
    fn hidden_changes_survive_removed_kinds() {
        let settings: Settings =
            serde_json::from_str(r#"{"hidden_changes":["joins","no_longer_a_kind","pins"],"link_previews":true}"#)
                .unwrap();
        assert_eq!(settings.hidden_changes, BTreeSet::from([ChangeKind::Joins, ChangeKind::Pins]));
        assert!(settings.link_previews);
        let saved = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&saved).unwrap(), settings);
    }

    #[test]
    fn one_unreadable_setting_doesnt_reset_the_others() {
        // A value from a newer version, beside security settings that
        // must not fall back to their defaults with it.
        let json = br#"{"notifications":"from_the_future","verified_sessions_only":true,"link_previews":true,
            "media_cache_limit":"lots","language":"fr"}"#;
        let (settings, dropped) = Settings::parse(json);
        assert!(settings.verified_sessions_only);
        assert!(settings.link_previews);
        assert_eq!(settings.language.as_deref(), Some("fr"));
        assert_eq!(settings.notifications, NotificationContent::default());
        assert_eq!(settings.media_cache_limit, Settings::default().media_cache_limit);
        assert_eq!(
            BTreeSet::from_iter(dropped),
            BTreeSet::from(["media_cache_limit".to_owned(), "notifications".to_owned()])
        );
        // Nothing to drop in a file this version wrote.
        let saved = serde_json::to_vec(&settings).unwrap();
        assert_eq!(Settings::parse(&saved), (settings, Vec::new()));
        // Not JSON at all: defaults, and the file is kept aside.
        assert_eq!(Settings::parse(b"{\"cut sho").1.len(), 1);
    }
}
