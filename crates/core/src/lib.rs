//! Matrix client logic for Work Chat, independent of any UI toolkit.
//!
//! Everything here runs on a tokio runtime: call these async functions from a
//! tokio task. Live data (room list, timelines) is handed out as a [`Feed`]: a
//! runtime-agnostic channel of diffs that any executor can consume, so the UI
//! never polls an SDK stream itself.

mod actions;
pub mod activity;
pub mod agent_messages;
pub mod alerts;
pub mod call;
#[cfg(feature = "demo")]
pub mod demo;
pub mod devices;
mod feed;
pub mod key_export;
pub mod link_preview;
pub mod links;
pub mod live_location;
pub mod login;
pub mod media;
mod message_cache;
pub mod people;
pub mod pins;
pub mod preview;
pub mod qr_login;
pub mod recovery;
pub mod reporting;
pub mod room_settings;
pub mod rooms;
pub mod search;
mod session;
pub mod settings;
pub mod spaces;
pub mod status;
mod store;
pub mod threads;
pub mod timeline;
pub mod update;
pub mod verification;
pub mod voice;

pub use feed::Feed;
pub use session::{Connection, RecoveryStatus, Session};
pub use store::{
    Migration, agent_logs_dir, icon_file, load_agents, lock_single_instance, logs_dir, migrate_from_old_name,
    save_agents, webview_dir, wipe_opened_files,
};

/// Re-exported so the UI can apply diffs without depending on the SDK directly.
pub use eyeball_im::VectorDiff;
pub use imbl::Vector;
pub use matrix_sdk::ruma::{OwnedEventId, OwnedRoomId, OwnedRoomOrAliasId, OwnedServerName, OwnedUserId, RoomId};

/// Name shown for this client's device in other clients' session lists.
pub const DEVICE_DISPLAY_NAME: &str = "Work Chat (desktop)";
