//! An MCP server for Work Chat: AI agents (Claude Code and others) can read
//! the user's chats, open them in the app, send messages labelled as theirs
//! where the user allows it, and ask the user to start a call.
//!
//! It speaks protocol revision 2026-07-28 over Streamable HTTP on
//! 127.0.0.1 ([`http`]), only while the user allows it in Settings. Agents
//! sign in with OAuth 2.1 ([`oauth`]): the app is its own authorization
//! server, and the user approves each agent in the app.
//!
//! The revision is stateless: there is no `initialize` handshake, and every
//! request carries its protocol version and the client's capabilities.
//! Rooms, people and messages are named by Matrix links, the ones people
//! share (`https://matrix.to/#/…`, `matrix:` URIs).

// The SDK's futures nest deep: checking those that await them passes the
// default limit of 128 (the app's crate has the same).
#![recursion_limit = "256"]

mod audit;
mod cimd;
#[cfg(all(test, feature = "demo"))]
mod demo_tests;
pub mod http;
pub mod oauth;
pub mod permissions;
pub mod protocol;
mod server;
mod session;
#[cfg(test)]
mod tests;
pub mod tools;
pub mod types;
pub mod wording;

pub use audit::AuditLog;
pub use oauth::{Agent, Authority, ConsentRequest, Vault};
pub use permissions::{Permissions, Sending};
pub use protocol::PROTOCOL_VERSION;
pub use server::Server;
pub use session::{CallPlace, CallRequest, SessionBackend};
pub use tools::Backend;
