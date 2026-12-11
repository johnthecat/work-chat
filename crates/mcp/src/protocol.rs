//! JSON-RPC messages as MCP 2026-07-28 shapes them: every request carries
//! its protocol version and the client's capabilities in `_meta`, and every
//! result says what kind of result it is.

use serde_json::{Map, Value, json};

/// The only protocol revision this server speaks. It has no `initialize`
/// handshake: each request stands on its own.
pub const PROTOCOL_VERSION: &str = "2026-07-28";

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
pub(crate) const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

/// One message from the client (an HTTP request body).
#[derive(Debug, PartialEq)]
pub enum Incoming {
    Request {
        id: Value,
        method: String,
        params: Map<String, Value>,
    },
    Notification {
        method: String,
        params: Map<String, Value>,
    },
    /// Clients don't answer servers in this revision; ignored.
    Response,
    /// Not a message: answer with this error.
    Invalid(Value),
}

impl Incoming {
    pub fn parse(text: &str) -> Self {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return Self::Invalid(error(&Value::Null, PARSE_ERROR, "Parse error", None));
        };
        let Value::Object(mut message) = value else {
            // Arrays were JSON-RPC batches, which MCP does not use.
            return Self::Invalid(error(&Value::Null, INVALID_REQUEST, "Expected one JSON-RPC message", None));
        };
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            let id = message.get("id").filter(|id| is_valid_id(id)).cloned().unwrap_or(Value::Null);
            return Self::Invalid(error(&id, INVALID_REQUEST, "Expected \"jsonrpc\": \"2.0\"", None));
        }
        let params = match message.remove("params") {
            None => Map::new(),
            Some(Value::Object(params)) => params,
            Some(_) => {
                let id = message.get("id").filter(|id| is_valid_id(id)).cloned().unwrap_or(Value::Null);
                return Self::Invalid(error(&id, INVALID_REQUEST, "\"params\" must be an object", None));
            }
        };
        match (message.remove("method"), message.remove("id")) {
            (Some(Value::String(method)), None) => Self::Notification { method, params },
            (Some(Value::String(method)), Some(id)) if is_valid_id(&id) => Self::Request { id, method, params },
            (Some(Value::String(_)), Some(_)) => {
                Self::Invalid(error(&Value::Null, INVALID_REQUEST, "The id must be a string or an integer", None))
            }
            (None, _) if message.contains_key("result") || message.contains_key("error") => Self::Response,
            (_, id) => {
                let id = id.filter(is_valid_id).unwrap_or(Value::Null);
                Self::Invalid(error(&id, INVALID_REQUEST, "Expected a method", None))
            }
        }
    }
}

/// Request IDs are strings or integers, never null.
fn is_valid_id(id: &Value) -> bool {
    match id {
        Value::String(_) => true,
        Value::Number(number) => number.is_i64() || number.is_u64(),
        _ => false,
    }
}

/// Why a request's `_meta` is not acceptable, as the error to answer with.
pub fn check_meta(id: &Value, params: &Map<String, Value>) -> Result<(), Value> {
    let missing = |field: &str| error(id, INVALID_PARAMS, &format!("Missing _meta[\"{field}\"]"), None);
    let meta = params.get("_meta").and_then(Value::as_object).ok_or_else(|| missing(META_VERSION))?;
    let version = meta.get(META_VERSION).and_then(Value::as_str).ok_or_else(|| missing(META_VERSION))?;
    if !meta.get(META_CAPABILITIES).is_some_and(Value::is_object) {
        return Err(missing(META_CAPABILITIES));
    }
    if version != PROTOCOL_VERSION {
        return Err(unsupported_version(id, version));
    }
    Ok(())
}

/// The error for a protocol version this server doesn't speak, naming the
/// one it does.
pub fn unsupported_version(id: &Value, requested: &str) -> Value {
    error(
        id,
        UNSUPPORTED_PROTOCOL_VERSION,
        &format!("Unsupported protocol version; this server speaks MCP {PROTOCOL_VERSION} only"),
        Some(json!({ "supported": [PROTOCOL_VERSION], "requested": requested })),
    )
}

/// Name and version, as `Implementation` has them.
pub fn server_info() -> Value {
    json!({ "name": "work-chat", "title": "Work Chat", "version": env!("CARGO_PKG_VERSION") })
}

/// A complete result: `fields` plus its type and who answered.
pub fn result(id: &Value, mut fields: Map<String, Value>) -> Value {
    fields.insert("resultType".into(), "complete".into());
    fields.insert("_meta".into(), json!({ META_SERVER_INFO: server_info() }));
    json!({ "jsonrpc": "2.0", "id": id, "result": fields })
}

pub fn error(id: &Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut error = json!({ "code": code, "message": message });
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": error })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(version: &str) -> Map<String, Value> {
        json!({ "_meta": { META_VERSION: version, META_CAPABILITIES: {} } }).as_object().unwrap().clone()
    }

    #[test]
    fn requests_notifications_and_garbage() {
        match Incoming::parse(r#"{"jsonrpc":"2.0","id":7,"method":"tools/list","params":{"a":1}}"#) {
            Incoming::Request { id, method, params } => {
                assert_eq!(id, json!(7));
                assert_eq!(method, "tools/list");
                assert_eq!(params["a"], 1);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            Incoming::parse(r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#),
            Incoming::Notification { .. }
        ));
        assert_eq!(Incoming::parse(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#), Incoming::Response);
        for (line, code) in [
            ("{", PARSE_ERROR),
            ("[]", INVALID_REQUEST),
            (r#"{"id":1,"method":"x"}"#, INVALID_REQUEST),
            (r#"{"jsonrpc":"2.0","id":null,"method":"x"}"#, INVALID_REQUEST),
            (r#"{"jsonrpc":"2.0","id":1.5,"method":"x"}"#, INVALID_REQUEST),
            (r#"{"jsonrpc":"2.0","id":1,"method":"x","params":[]}"#, INVALID_REQUEST),
        ] {
            match Incoming::parse(line) {
                Incoming::Invalid(reply) => assert_eq!(reply["error"]["code"], code, "{line}"),
                other => panic!("{line}: {other:?}"),
            }
        }
    }

    #[test]
    fn meta_is_required_and_versioned() {
        let id = json!("a");
        assert!(check_meta(&id, &meta(PROTOCOL_VERSION)).is_ok());

        let reply = check_meta(&id, &meta("2025-11-25")).unwrap_err();
        assert_eq!(reply["error"]["code"], UNSUPPORTED_PROTOCOL_VERSION);
        assert_eq!(reply["error"]["data"], json!({ "supported": [PROTOCOL_VERSION], "requested": "2025-11-25" }));
        assert_eq!(reply["id"], "a");

        let no_capabilities = json!({ "_meta": { META_VERSION: PROTOCOL_VERSION } });
        let reply = check_meta(&id, no_capabilities.as_object().unwrap()).unwrap_err();
        assert_eq!(reply["error"]["code"], INVALID_PARAMS);
        assert_eq!(check_meta(&id, &Map::new()).unwrap_err()["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn results_say_their_type_and_server() {
        let reply = result(&json!(3), Map::new());
        assert_eq!(reply["result"]["resultType"], "complete");
        assert_eq!(reply["result"]["_meta"][META_SERVER_INFO]["name"], "work-chat");
        // One message per line: serialized results never contain a newline.
        let mut fields = Map::new();
        fields.insert("text".into(), "two\nlines".into());
        assert!(!result(&json!(1), fields).to_string().contains('\n'));
    }
}
