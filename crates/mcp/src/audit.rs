//! A log of what each agent asked: one file per agent the user let in,
//! one JSON line per message it sent. Requests only: never what the app
//! answered (names of chats and people), and never tokens.

use std::{
    fs::{File, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde_json::{Map, Value, json};

use crate::{oauth::Agent, protocol::Incoming};

/// When a log grows past this, it is moved aside (replacing the one moved
/// before) and a new one begins.
const MAX_BYTES: u64 = 10 * 1024 * 1024;

pub struct AuditLog {
    dir: PathBuf,
    /// One write at a time, so lines never interleave.
    writing: Mutex<()>,
}

impl AuditLog {
    /// Logs in `dir`, which should be readable only by this user.
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, writing: Mutex::new(()) }
    }

    /// The log of the agent with this ID.
    pub fn path(&self, agent: &str) -> PathBuf {
        self.dir.join(format!("{agent}.log"))
    }

    /// Note a message `agent` sent: `body` as received, `message` as read.
    pub fn record(&self, agent: &Agent, body: &[u8], message: &Incoming) {
        let mut entry = Map::new();
        entry.insert("time".into(), now().into());
        match message {
            Incoming::Request { id, method, params } => {
                entry.insert("id".into(), id.clone());
                entry.insert("method".into(), method.as_str().into());
                insert_params(&mut entry, params);
            }
            Incoming::Notification { method, params } => {
                entry.insert("notification".into(), method.as_str().into());
                insert_params(&mut entry, params);
            }
            // A client answering the server, which never asks it anything.
            Incoming::Response => {
                entry.insert("response".into(), true.into());
            }
            // Only its size: it may hold a message the agent tried to send.
            Incoming::Invalid(_) => {
                entry.insert("invalid".into(), true.into());
                entry.insert("bytes".into(), body.len().into());
            }
        }
        if let Err(error) = self.append(agent, &Value::Object(entry)) {
            tracing::warn!("could not write an AI agent's log: {}", error.kind());
        }
    }

    fn append(&self, agent: &Agent, entry: &Value) -> std::io::Result<()> {
        let _writing = self.writing.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = self.path(&agent.id);
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_BYTES) {
            std::fs::rename(&path, path.with_extension("1.log"))?;
        }
        let (mut file, new) = open(&path)?;
        let mut text = String::new();
        if new {
            // Whose log this is.
            let header = json!({
                "time": now(),
                "agent": agent.name,
                "verified_host": agent.verified_host,
                "agent_id": agent.id,
            });
            text.push_str(&header.to_string());
            text.push('\n');
        }
        text.push_str(&entry.to_string());
        text.push('\n');
        file.write_all(text.as_bytes())
    }
}

/// The parameters, without what every request repeats (`_meta`), but with
/// the client's name and version from it.
fn insert_params(entry: &mut Map<String, Value>, params: &Map<String, Value>) {
    let mut params = params.clone();
    if let Some(client) = params.remove("_meta").and_then(|meta| meta.get(crate::protocol::META_CLIENT_INFO).cloned()) {
        entry.insert("client".into(), client);
    }
    // A message an agent sends is message content: only its length is kept.
    if params.get("name").and_then(Value::as_str) == Some("send_message")
        && let Some(text) = params.get_mut("arguments").and_then(|arguments| arguments.get_mut("text"))
        && let Some(length) = text.as_str().map(|text| text.chars().count())
    {
        *text = format!("[{length} characters, not logged]").into();
    }
    if !params.is_empty() {
        entry.insert("params".into(), params.into());
    }
}

/// Open `path` to append, readable only by this user; whether it is new.
fn open(path: &Path) -> std::io::Result<(File, bool)> {
    // Signing out deletes the folder; the next account's agents log anew.
    if let Some(dir) = path.parent() {
        let mut folder = std::fs::DirBuilder::new();
        folder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder.create(dir)?;
    }
    let mut options = OpenOptions::new();
    options.append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.clone().create_new(true).open(path) {
        Ok(file) => Ok((file, true)),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok((options.open(path)?, false)),
        Err(error) => Err(error),
    }
}

fn now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
}
