//! The release tools for updates (docs/RELEASING.md, "Updates"):
//!
//! - `update-keygen` makes the project's update signing key, once.
//! - `update-sign` signs a release's update files and writes `latest.json`.
//!
//! A crate of their own, apart from work-chat-core, so the release workflow
//! builds them quickly.

use semver::Version;

/// What the signature of `file` in `version` says: the app checks it
/// (work-chat-core's `update::trusted_comment`, kept the same by its tests).
pub fn trusted_comment(version: &Version, file: &str) -> String {
    format!("work-chat {version} {file}")
}
