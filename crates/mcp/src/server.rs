//! Answering requests. Each one is complete in itself: no state carries
//! over from earlier ones.

use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::{
    protocol::{self, INVALID_PARAMS, METHOD_NOT_FOUND, PROTOCOL_VERSION},
    tools::{self, Backend},
};

/// How long a tool may take before the call fails.
const TOOL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long clients may keep the discovery result and the tool list: they
/// change only with an update of the app.
const LIST_TTL_MS: u64 = 60 * 60 * 1000;

pub struct Server<B> {
    backend: B,
}

impl<B: Backend> Server<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// The reply to one request from `agent` (the name it was approved
    /// under). Each request is complete in itself: no state carries over
    /// from earlier ones.
    pub async fn request(&self, agent: &str, id: &Value, method: &str, params: &Map<String, Value>) -> Value {
        if method == "initialize" {
            // A client of an earlier revision: tell it which one we speak.
            let requested = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
            return protocol::unsupported_version(id, requested);
        }
        if let Err(reply) = protocol::check_meta(id, params) {
            return reply;
        }
        match method {
            "server/discover" => protocol::result(
                id,
                fields(json!({
                    "supportedVersions": [PROTOCOL_VERSION],
                    "capabilities": { "tools": {} },
                    "instructions": tools::INSTRUCTIONS,
                    "ttlMs": LIST_TTL_MS,
                    "cacheScope": "public",
                })),
            ),
            "tools/list" => {
                // One page holds them all.
                if params.get("cursor").is_some_and(|cursor| !cursor.is_null()) {
                    return protocol::error(id, INVALID_PARAMS, "Unknown cursor", None);
                }
                protocol::result(
                    id,
                    fields(json!({ "tools": tools::definitions(), "ttlMs": LIST_TTL_MS, "cacheScope": "public" })),
                )
            }
            "tools/call" => self.call(agent, id, params).await,
            _ => protocol::error(id, METHOD_NOT_FOUND, &format!("Method not found: {method}"), None),
        }
    }

    async fn call(&self, agent: &str, id: &Value, params: &Map<String, Value>) -> Value {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return protocol::error(id, INVALID_PARAMS, "Missing the tool's name", None);
        };
        let empty = Map::new();
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => &empty,
            Some(Value::Object(arguments)) => arguments,
            Some(_) => return protocol::error(id, INVALID_PARAMS, "\"arguments\" must be an object", None),
        };
        let outcome = match tokio::time::timeout(TOOL_TIMEOUT, tools::call(&self.backend, agent, name, arguments)).await
        {
            Ok(Some(outcome)) => outcome,
            Ok(None) => return protocol::error(id, INVALID_PARAMS, &format!("Unknown tool: {name}"), None),
            Err(_) => Err(anyhow::anyhow!("timed out after {} seconds", TOOL_TIMEOUT.as_secs())),
        };
        tracing::debug!(tool = name, ok = outcome.is_ok(), "tool called");
        // Failures are results, so the model sees them and can correct itself.
        let result = match outcome {
            Ok(tools::Output::Structured(structured)) => json!({
                "content": [{ "type": "text", "text": structured.to_string() }],
                "structuredContent": structured,
                "isError": false,
            }),
            Ok(tools::Output::WithContent(structured, block)) => json!({
                "content": [{ "type": "text", "text": structured.to_string() }, block],
                "structuredContent": structured,
                "isError": false,
            }),
            Err(error) => json!({
                "content": [{ "type": "text", "text": format!("{error:#}") }],
                "isError": true,
            }),
        };
        protocol::result(id, fields(result))
    }
}

fn fields(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        _ => unreachable!("results are objects"),
    }
}
