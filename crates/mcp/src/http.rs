//! Streamable HTTP (MCP 2026-07-28) on 127.0.0.1, with the OAuth endpoints
//! that let agents in.
//!
//! - `POST /mcp`: one JSON-RPC message per request, answered with JSON.
//!   Every request needs a bearer token.
//! - `/.well-known/oauth-protected-resource[/mcp]` (RFC 9728) and
//!   `/.well-known/oauth-authorization-server` (RFC 8414): where to get one.
//! - `/register`, `/authorize`, `/token`, `/revoke`: the authorization
//!   server ([`crate::oauth`]).
//!
//! Requests must name this server as their host, and may come from no web
//! page but its own: a website can't reach it by DNS rebinding. Connections
//! are few and short, so no program can hold them all.

use std::{collections::HashMap, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Form, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{sync::Semaphore, task::JoinSet};

use crate::{
    audit::AuditLog,
    oauth::{Authority, AuthorizeError, AuthorizeParams, OAuthError, SCOPE, Wait},
    protocol::{self, Incoming},
    server::Server,
    tools::Backend,
};

/// Largest request body taken.
const MAX_BODY: usize = 1024 * 1024;
/// Connections open at once; more are closed as they come.
const MAX_CONNECTIONS: usize = 32;
/// How long a client has to send a request's headers.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a request may take, its body and the answer included (a tool
/// has 30 seconds).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a connection stays open, busy or idle.
const CONNECTION_LIFETIME: Duration = Duration::from_secs(10 * 60);
const HEADER_MISMATCH: i64 = -32020;

struct Shared<B> {
    server: Arc<Server<B>>,
    authority: Arc<Authority>,
    log: Option<Arc<AuditLog>>,
    port: u16,
}

/// The server's routes, for a listener on 127.0.0.1:`port`; what agents
/// ask is written to `log`.
fn router<B: Backend>(
    server: Arc<Server<B>>,
    authority: Arc<Authority>,
    log: Option<Arc<AuditLog>>,
    port: u16,
) -> Router {
    let shared = Arc::new(Shared { server, authority, log, port });
    Router::new()
        .route("/mcp", post(mcp::<B>).get(not_allowed).delete(not_allowed))
        .route("/.well-known/oauth-protected-resource", get(resource_metadata))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource_metadata))
        .route("/.well-known/oauth-authorization-server", get(server_metadata))
        .route("/register", post(register::<B>))
        .route("/authorize", get(authorize::<B>))
        .route("/authorize/wait", get(wait::<B>))
        .route("/token", post(token::<B>))
        .route("/revoke", post(revoke::<B>))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn(time_limit))
        .layer(middleware::from_fn_with_state(port, local_only))
        .with_state(shared)
}

/// Serve on `listener` (bound to 127.0.0.1) until the future is dropped,
/// which ends every connection.
pub async fn serve<B: Backend>(
    listener: tokio::net::TcpListener,
    server: Arc<Server<B>>,
    authority: Arc<Authority>,
    log: Option<Arc<AuditLog>>,
) -> std::io::Result<()> {
    let port = listener.local_addr()?.port();
    tracing::info!(port, "AI agents can connect");
    let router = router(server, authority, log, port);
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    loop {
        let stream = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(error) => {
                    // Out of file descriptors, say: wait for some to close.
                    tracing::debug!(%error, "AI agents: a connection could not be accepted");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            Some(_) = connections.join_next() => continue,
        };
        // All taken: closed rather than kept waiting.
        let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
        let service = TowerToHyperService::new(router.clone());
        connections.spawn(async move {
            let connection = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service);
            tokio::time::timeout(CONNECTION_LIFETIME, connection).await.ok();
            drop(slot);
        });
    }
}

/// A request taking too long (a body sent a byte at a time) is cut off.
async fn time_limit(request: Request, next: Next) -> Response {
    match tokio::time::timeout(REQUEST_TIMEOUT, next.run(request)).await {
        Ok(response) => response,
        Err(_) => (StatusCode::REQUEST_TIMEOUT, "Request timeout").into_response(),
    }
}

/// The ways this server is addressed: its host as clients write it.
fn hosts(port: u16) -> [String; 2] {
    [format!("127.0.0.1:{port}"), format!("localhost:{port}")]
}

/// Every address this server's MCP endpoint goes by; tokens for any of them
/// are for this server.
fn resources(port: u16) -> Vec<String> {
    hosts(port).iter().map(|host| format!("http://{host}/mcp")).collect()
}

/// Refuse requests for another host (a DNS rebinding website) or from a
/// web page other than this server's own.
async fn local_only(State(port): State<u16>, request: Request, next: Next) -> Response {
    let hosts = hosts(port);
    let host = request.headers().get(header::HOST).and_then(|host| host.to_str().ok());
    if !host.is_some_and(|host| hosts.iter().any(|ours| ours == host)) {
        return (StatusCode::FORBIDDEN, "Unknown host").into_response();
    }
    if let Some(origin) = request.headers().get(header::ORIGIN) {
        let origin = origin.to_str().unwrap_or_default();
        if !hosts.iter().any(|ours| origin == format!("http://{ours}")) {
            let body = protocol::error(&Value::Null, protocol::INVALID_REQUEST, "Forbidden origin", None);
            return (StatusCode::FORBIDDEN, Json(body)).into_response();
        }
    }
    next.run(request).await
}

/// This server's address as the request reached it, without a trailing
/// slash (it was checked by [`local_only`]).
fn base(headers: &HeaderMap) -> String {
    let host = headers.get(header::HOST).and_then(|host| host.to_str().ok()).unwrap_or_default();
    format!("http://{host}")
}

async fn not_allowed() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}

async fn resource_metadata(headers: HeaderMap) -> Response {
    let base = base(&headers);
    no_store(Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": [SCOPE],
        "bearer_methods_supported": ["header"],
        "resource_name": "Work Chat",
    })))
}

async fn server_metadata(headers: HeaderMap) -> Response {
    let base = base(&headers);
    no_store(Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "revocation_endpoint": format!("{base}/revoke"),
        "scopes_supported": [SCOPE],
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "authorization_response_iss_parameter_supported": true,
        "client_id_metadata_document_supported": true,
    })))
}

async fn register<B: Backend>(State(shared): State<Arc<Shared<B>>>, body: Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return oauth_error(OAuthError {
            status: 400,
            error: "invalid_client_metadata",
            description: "not JSON".into(),
        });
    };
    match shared.authority.register(&request) {
        Ok(client) => (StatusCode::CREATED, no_store(Json(client))).into_response(),
        Err(error) => oauth_error(error),
    }
}

async fn authorize<B: Backend>(
    State(shared): State<Arc<Shared<B>>>,
    headers: HeaderMap,
    Query(params): Query<AuthorizeParams>,
) -> Response {
    // An agent opens this in the browser itself (`none`); a website sending
    // the browser here would bury the user in approval dialogs.
    let site = headers.get("sec-fetch-site").map(HeaderValue::as_bytes);
    if site.is_some_and(|site| !matches!(site, b"none" | b"same-origin" | b"same-site")) {
        let why = "A website sent you here. Only an agent on this computer can ask to connect.";
        return page(StatusCode::FORBIDDEN, "Can't connect this agent", why, false);
    }
    let base = base(&headers);
    match shared.authority.authorize(&params, &base, &resources(shared.port)).await {
        Ok(id) => Redirect::to(&format!("/authorize/wait?request={id}")).into_response(),
        Err(AuthorizeError::Redirect(url)) => Redirect::to(&url).into_response(),
        Err(AuthorizeError::Page(why)) => page(StatusCode::BAD_REQUEST, "Can't connect this agent", &why, false),
    }
}

#[derive(Deserialize)]
struct WaitParams {
    request: String,
}

/// The page the browser shows while the user decides in the app; it looks
/// again every second, then goes back to the agent.
async fn wait<B: Backend>(State(shared): State<Arc<Shared<B>>>, Query(params): Query<WaitParams>) -> Response {
    match shared.authority.wait(&params.request) {
        Some(Wait::Done(url)) => Redirect::to(&url).into_response(),
        Some(Wait::Waiting) => page(
            StatusCode::OK,
            "Approve in Work Chat",
            "Work Chat is asking whether to let this agent in. Switch to Work Chat to answer; this page \
             continues by itself.",
            true,
        ),
        None => page(StatusCode::NOT_FOUND, "This request has ended", "Connect the agent again.", false),
    }
}

async fn token<B: Backend>(
    State(shared): State<Arc<Shared<B>>>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    match shared.authority.token(&form) {
        Ok(tokens) => no_store(Json(tokens)),
        Err(error) => oauth_error(error),
    }
}

async fn revoke<B: Backend>(
    State(shared): State<Arc<Shared<B>>>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    if let Some(token) = form.get("token") {
        shared.authority.revoke(token);
    }
    StatusCode::OK.into_response()
}

async fn mcp<B: Backend>(State(shared): State<Arc<Shared<B>>>, headers: HeaderMap, body: Bytes) -> Response {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer ")));
    let agent = token.and_then(|token| shared.authority.check(token.trim(), &resources(shared.port)));
    let Some(agent) = agent else {
        let base = base(&headers);
        let mut challenge =
            format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\", scope=\"{SCOPE}\"");
        if token.is_some() {
            challenge.push_str(", error=\"invalid_token\"");
        }
        let mut response = (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
        if let Ok(value) = HeaderValue::from_str(&challenge) {
            response.headers_mut().insert(header::WWW_AUTHENTICATE, value);
        }
        return response;
    };

    let message = match std::str::from_utf8(&body) {
        Ok(text) => Incoming::parse(text),
        Err(_) => Incoming::Invalid(protocol::error(&Value::Null, protocol::PARSE_ERROR, "Parse error", None)),
    };
    // Before it is handled, so even a request that never ends is noted.
    if let Some(log) = &shared.log {
        log.record(&agent, &body, &message);
    }
    match message {
        Incoming::Request { id, method, params } => {
            if method != "initialize"
                && let Err(mismatch) = check_headers(&headers, &method, &params)
            {
                return reply(protocol::error(&id, HEADER_MISMATCH, &mismatch, None));
            }
            reply(shared.server.request(&agent, &id, &method, &params).await)
        }
        // None are defined over HTTP in this revision; taken and dropped.
        Incoming::Notification { .. } => StatusCode::ACCEPTED.into_response(),
        Incoming::Response => {
            reply(protocol::error(&Value::Null, protocol::INVALID_REQUEST, "Clients don't send responses", None))
        }
        Incoming::Invalid(error) => reply(error),
    }
}

/// The headers that mirror the body must be there and agree with it.
fn check_headers(headers: &HeaderMap, method: &str, params: &serde_json::Map<String, Value>) -> Result<(), String> {
    let get = |name: &str| headers.get(name).map(|value| value.to_str().map_err(|_| format!("{name} is not text")));
    let version = get("mcp-protocol-version").ok_or("Missing MCP-Protocol-Version header")??;
    let body_version = params.get("_meta").and_then(|meta| meta.get(protocol::META_VERSION)).and_then(Value::as_str);
    if body_version.is_some_and(|body| body != version) {
        return Err(format!("Header mismatch: MCP-Protocol-Version {version} does not match the body"));
    }
    let header_method = get("mcp-method").ok_or("Missing Mcp-Method header")??;
    if header_method != method {
        return Err(format!("Header mismatch: Mcp-Method {header_method} does not match the body's {method}"));
    }
    if method == "tools/call" {
        let name = decode(get("mcp-name").ok_or("Missing Mcp-Name header")??)?;
        if params.get("name").and_then(Value::as_str) != Some(name.as_str()) {
            return Err("Header mismatch: Mcp-Name does not match the body's tool name".into());
        }
    }
    Ok(())
}

/// A header value, decoded if sent as `=?base64?…?=`.
fn decode(value: &str) -> Result<String, String> {
    match value.strip_prefix("=?base64?").and_then(|rest| rest.strip_suffix("?=")) {
        Some(encoded) => STANDARD
            .decode(encoded)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or_else(|| "Mcp-Name is not valid base64".to_owned()),
        None => Ok(value.to_owned()),
    }
}

/// A JSON-RPC reply, with the HTTP status its error calls for.
fn reply(message: Value) -> Response {
    let status = match message["error"]["code"].as_i64() {
        None => StatusCode::OK,
        Some(protocol::METHOD_NOT_FOUND) => StatusCode::NOT_FOUND,
        Some(_) => StatusCode::BAD_REQUEST,
    };
    (status, Json(message)).into_response()
}

fn oauth_error(error: OAuthError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_REQUEST);
    (status, no_store(Json(error.body()))).into_response()
}

/// Token responses and metadata are not to be cached by anyone.
fn no_store(body: impl IntoResponse) -> Response {
    let mut response = body.into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// A small page for the browser, in plain HTML; `refresh` reloads it every
/// second.
fn page(status: StatusCode, title: &str, text: &str, refresh: bool) -> Response {
    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let refresh = if refresh { r#"<meta http-equiv="refresh" content="1">"# } else { "" };
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">{refresh}<title>{title}</title>\
         <style>body{{font:16px -apple-system,system-ui,sans-serif;max-width:32em;margin:15vh auto;padding:0 1em;\
         color:#1c1c1e}}@media(prefers-color-scheme:dark){{body{{background:#1c1c1e;color:#f2f2f7}}}}</style>\
         </head><body><h1>{title}</h1><p>{text}</p></body></html>",
        title = escape(title),
        text = escape(text),
    );
    let mut response = (status, Html(html)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers
        .insert("content-security-policy", HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'"));
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    response
}
