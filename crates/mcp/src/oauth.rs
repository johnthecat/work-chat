//! The authorization server agents get their tokens from: OAuth 2.1 with
//! PKCE, as MCP's authorization spec asks of it.
//!
//! - Agents register by a Client ID Metadata Document (an HTTPS URL that
//!   names them, preferred) or by dynamic registration (RFC 7591).
//! - The user approves each agent in the app, not in the browser, where any
//!   program on the computer could submit the form for them.
//! - Access tokens last an hour; refresh tokens are swapped for new ones on
//!   each use, and a used one coming back revokes the agent (it was
//!   copied). Tokens are bound to this server (RFC 8707).
//! - Only SHA-256 hashes of tokens are kept: the list of agents in the OS
//!   credential store ([`Vault`]), short-lived ones in memory.
//! - An approval is for the Matrix account signed in when it was given.
//! - Where agents may send, and the rooms hidden from them
//!   ([`crate::permissions`]), are kept with the list, not in the settings
//!   file, which an agent with a shell could change.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::sync::{mpsc, oneshot, watch};
use url::Url;

use crate::{cimd, permissions::Sending};

/// The one scope: everything the tools do.
pub const SCOPE: &str = "chats";

const ACCESS_TTL: Duration = Duration::from_secs(60 * 60);
const CODE_TTL: Duration = Duration::from_secs(60);
/// How long the user has to answer the approval dialog.
const CONSENT_TTL: Duration = Duration::from_secs(5 * 60);
/// "Last used" is saved when it is this much newer than the saved one.
const SAVE_USED_EVERY: u64 = 10 * 60;
/// An agent unused this long has to be approved again.
const IDLE_LIMIT: Duration = Duration::from_secs(90 * 24 * 60 * 60);
/// How long a fetched Client ID Metadata Document is trusted.
const DOCUMENT_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_CLIENTS: usize = 100;
/// Redirect URIs a client may register, and how long each may be.
const MAX_REDIRECTS: usize = 5;
const MAX_REDIRECT_LENGTH: usize = 512;
/// Client ID Metadata Documents kept fetched.
const MAX_DOCUMENTS: usize = 20;
const MAX_AGENTS: usize = 50;
/// Approval dialogs waiting at once; more are refused, so nothing can
/// bury the user in them.
const MAX_PENDING: usize = 2;
const MAX_NAME: usize = 80;

/// Where the list of agents is kept between runs.
pub trait Vault: Send + Sync + 'static {
    fn load(&self) -> anyhow::Result<Option<Vec<u8>>>;
    fn save(&self, bytes: &[u8]) -> anyhow::Result<()>;
}

/// An agent asks to be let in: the app asks the user and answers on
/// `reply` (dropping it says no).
pub struct ConsentRequest {
    /// The name the agent gives itself.
    pub name: String,
    /// For an agent named by a Client ID Metadata Document, the website
    /// that vouches for the name (`claude.ai`); `None` when nothing does.
    pub verified_host: Option<String>,
    /// Where the browser goes back to (`localhost` for agents on this
    /// computer).
    pub redirect_host: String,
    /// The browser goes back to this computer, so any program here could be
    /// asking under this name, vouched for or not.
    pub local: bool,
    pub reply: oneshot::Sender<bool>,
}

/// An agent the user let in, as the settings list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub verified_host: Option<String>,
    /// Seconds since the Unix epoch.
    pub last_used_at: u64,
}

impl From<&Grant> for Agent {
    fn from(grant: &Grant) -> Self {
        Self {
            id: grant.id.clone(),
            name: grant.name.clone(),
            verified_host: grant.verified_host.clone(),
            last_used_at: grant.last_used_at,
        }
    }
}

/// An OAuth error: the HTTP status, the error code, and what went wrong.
#[derive(Debug, PartialEq, Eq)]
pub struct OAuthError {
    pub status: u16,
    pub error: &'static str,
    pub description: String,
}

impl OAuthError {
    fn new(status: u16, error: &'static str, description: impl Into<String>) -> Self {
        Self { status, error, description: description.into() }
    }

    fn bad(error: &'static str, description: impl Into<String>) -> Self {
        Self::new(400, error, description)
    }

    pub fn body(&self) -> Value {
        json!({ "error": self.error, "error_description": self.description })
    }
}

/// Why an authorization request can't go on.
#[derive(Debug, PartialEq, Eq)]
pub enum AuthorizeError {
    /// The client or its redirect URI can't be trusted: tell the user,
    /// don't send the browser anywhere.
    Page(String),
    /// Send the browser back to the client with this URL.
    Redirect(String),
}

/// What became of an approval.
#[derive(Debug, PartialEq, Eq)]
pub enum Wait {
    Waiting,
    /// Send the browser back to the client with this URL.
    Done(String),
}

/// The parameters of an authorization request.
#[derive(Debug, Default, Deserialize)]
pub struct AuthorizeParams {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub state: Option<String>,
    pub scope: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub resource: Option<String>,
}

/// The list kept between runs.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Saved {
    /// Clients registered dynamically (saved once let in).
    clients: Vec<Client>,
    agents: Vec<Grant>,
    /// Agents may download the files in messages.
    #[serde(default)]
    files: bool,
    /// Where agents may send messages.
    #[serde(default)]
    sending: Sending,
    /// Rooms (IDs) agents may not see, read or send to.
    #[serde(default)]
    hidden_rooms: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Client {
    id: String,
    name: String,
    redirect_uris: Vec<String>,
    registered_at: u64,
}

/// One approval: an agent, and its refresh token.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Grant {
    id: String,
    /// The Matrix account it was given for; `None` from before this was
    /// kept, taken to be the next one used.
    #[serde(default)]
    account: Option<String>,
    client_id: String,
    name: String,
    verified_host: Option<String>,
    resource: String,
    created_at: u64,
    last_used_at: u64,
    /// The `last_used_at` saved last.
    #[serde(skip)]
    saved_used_at: u64,
    /// Hash of the refresh token.
    refresh: String,
    /// Hash of the one it replaced: seeing it again means it was copied.
    previous_refresh: Option<String>,
}

struct Access {
    agent: String,
    expires: Instant,
}

struct Code {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    resource: String,
    name: String,
    verified_host: Option<String>,
    expires: Instant,
}

struct Pending {
    redirect: Url,
    state: Option<String>,
    issuer: String,
    outcome: Option<Result<String, ()>>,
    started: Instant,
}

/// What an authorization request is about, once checked.
struct Approval {
    client_id: String,
    name: String,
    verified_host: Option<String>,
    redirect_uri: String,
    redirect: Url,
}

#[derive(Default)]
struct State {
    saved: Saved,
    /// By token hash.
    access: HashMap<String, Access>,
    /// By code hash.
    codes: HashMap<String, Code>,
    /// By request ID.
    pending: HashMap<String, Pending>,
    documents: HashMap<String, (cimd::Document, Instant)>,
    /// The Matrix account signed in.
    account: Option<String>,
    /// Why the list could not be saved last time.
    save_error: Option<String>,
    /// Counts snapshots of the list, so an older one is never written over
    /// a newer one.
    generation: u64,
}

/// The saved list at one moment, to write once the state is unlocked.
struct Snapshot {
    generation: u64,
    bytes: serde_json::Result<Vec<u8>>,
}

/// A lock's data even if a thread panicked holding it: every change to it
/// is complete or not made, so none is half-done, and one panic mustn't
/// take every later request and the settings page with it.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl State {
    /// Approval dialogs not answered yet.
    fn waiting(&mut self) -> usize {
        self.pending.retain(|_, pending| pending.started.elapsed() < CONSENT_TTL + CODE_TTL);
        self.pending.values().filter(|pending| pending.outcome.is_none()).count()
    }

    /// The grant with this ID, if it is for the account signed in.
    fn grant_mut(&mut self, matches: impl Fn(&Grant) -> bool) -> Option<&mut Grant> {
        let account = self.account.clone()?;
        let grant = self.saved.agents.iter_mut().find(|grant| matches(grant))?;
        // Approved before accounts were kept: for the one in use now.
        let account = grant.account.get_or_insert(account).clone();
        (Some(account) == self.account).then_some(grant)
    }
}

pub struct Authority {
    state: Mutex<State>,
    vault: Box<dyn Vault>,
    /// Held while writing to the vault, with the generation last written.
    /// Never held with `state`, which the settings page reads on the UI
    /// thread: a keychain write can wait on the user answering a prompt.
    written: Mutex<u64>,
    consent: Mutex<mpsc::UnboundedSender<ConsentRequest>>,
    changed: watch::Sender<u64>,
}

impl Authority {
    /// The agents let in so far, from `vault`; approvals go to `consent`.
    pub fn new(vault: Box<dyn Vault>, consent: mpsc::UnboundedSender<ConsentRequest>) -> Arc<Self> {
        let saved = match vault.load() {
            Ok(Some(bytes)) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!("the saved AI agents can't be read ({error}); starting over");
                Saved::default()
            }),
            Ok(None) => Saved::default(),
            Err(error) => {
                tracing::warn!("{error:#}");
                Saved::default()
            }
        };
        Arc::new(Self {
            state: Mutex::new(State { saved, ..State::default() }),
            vault,
            written: Mutex::new(0),
            consent: Mutex::new(consent),
            changed: watch::Sender::new(0),
        })
    }

    /// Where approvals go from now on (a server started again).
    pub fn set_consent(&self, consent: mpsc::UnboundedSender<ConsentRequest>) {
        *lock(&self.consent) = consent;
    }

    /// Ticks when the list of agents changes.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// The Matrix account signed in (`None` while signed out): agents
    /// let in for another one get nothing until it is back.
    pub fn set_account(&self, account: Option<String>) {
        self.lock_state().account = account;
        self.changed.send_modify(|tick| *tick += 1);
    }

    /// The agents let in for the account signed in, most recently used
    /// first.
    pub fn agents(&self) -> Vec<Agent> {
        let state = self.lock_state();
        let mut agents: Vec<Agent> = state
            .saved
            .agents
            .iter()
            .filter(|grant| grant.account.is_none() || grant.account == state.account)
            .map(Agent::from)
            .collect();
        agents.sort_by_key(|agent| std::cmp::Reverse(agent.last_used_at));
        agents
    }

    /// Let an agent go: its tokens stop working at once.
    pub fn forget(&self, agent: &str) {
        tracing::info!(target: "action", "AI agents: disconnect an agent");
        let mut state = self.lock_state();
        state.saved.agents.retain(|grant| grant.id != agent);
        state.access.retain(|_, access| access.agent != agent);
        let snapshot = self.snapshot(&mut state);
        drop(state);
        self.persist(snapshot).ok();
    }

    /// What agents may do beyond reading messages: download files, where
    /// they may send, and which rooms they may not touch.
    pub fn permissions(&self) -> crate::Permissions {
        let state = self.lock_state();
        crate::Permissions {
            files: state.saved.files,
            sending: state.saved.sending,
            hidden: state.saved.hidden_rooms.iter().cloned().collect(),
        }
    }

    pub fn set_files(&self, files: bool) {
        tracing::info!(target: "action", "AI agents: may download files {files}");
        let mut state = self.lock_state();
        state.saved.files = files;
        let snapshot = self.snapshot(&mut state);
        drop(state);
        self.persist(snapshot).ok();
    }

    pub fn set_sending(&self, sending: Sending) {
        tracing::info!(target: "action", "AI agents: may send {sending:?}");
        let mut state = self.lock_state();
        state.saved.sending = sending;
        let snapshot = self.snapshot(&mut state);
        drop(state);
        self.persist(snapshot).ok();
    }

    /// The rooms (IDs) hidden from agents, in the order they were hidden.
    pub fn hidden_rooms(&self) -> Vec<String> {
        self.lock_state().saved.hidden_rooms.clone()
    }

    /// Hide rooms from agents (saved once for them all).
    pub fn hide_rooms<'a>(&self, room_ids: impl IntoIterator<Item = &'a str>) {
        let mut state = self.lock_state();
        tracing::info!(target: "action", "AI agents: hide rooms");
        let rooms = &mut state.saved.hidden_rooms;
        for room_id in room_ids {
            if !rooms.iter().any(|room| room == room_id) {
                rooms.push(room_id.to_owned());
            }
        }
        let snapshot = self.snapshot(&mut state);
        drop(state);
        self.persist(snapshot).ok();
    }

    /// Show a hidden room to agents again.
    pub fn show_room(&self, room_id: &str) {
        tracing::info!(target: "action", "AI agents: show room {room_id}");
        let mut state = self.lock_state();
        state.saved.hidden_rooms.retain(|room| room != room_id);
        let snapshot = self.snapshot(&mut state);
        drop(state);
        self.persist(snapshot).ok();
    }

    /// Why the list of agents could not be saved, if it couldn't: then
    /// what changed is lost when the app quits.
    pub fn save_error(&self) -> Option<String> {
        self.lock_state().save_error.clone()
    }

    /// The agent `token` is a live access token of, if it is one, for
    /// one of `resources` (the addresses of this server).
    pub fn check(&self, token: &str, resources: &[String]) -> Option<Agent> {
        let mut state = self.lock_state();
        let now = Instant::now();
        state.access.retain(|_, access| access.expires > now);
        let agent = state.access.get(&hash(token))?.agent.clone();
        let grant = state.grant_mut(|grant| grant.id == agent)?;
        if !resources.contains(&grant.resource) {
            return None;
        }
        grant.last_used_at = unix_now();
        let due = grant.last_used_at >= grant.saved_used_at + SAVE_USED_EVERY;
        let agent = Agent::from(&*grant);
        let snapshot = due.then(|| self.snapshot(&mut state));
        drop(state);
        if let Some(snapshot) = snapshot {
            self.persist(snapshot).ok();
        }
        Some(agent)
    }

    /// Dynamic client registration (RFC 7591): the metadata as registered.
    pub fn register(&self, request: &Value) -> Result<Value, OAuthError> {
        let invalid = |what: &str| OAuthError::bad("invalid_client_metadata", what);
        let uris = request
            .get("redirect_uris")
            .and_then(Value::as_array)
            .filter(|uris| !uris.is_empty())
            .ok_or_else(|| OAuthError::bad("invalid_redirect_uri", "redirect_uris is required"))?;
        if uris.len() > MAX_REDIRECTS {
            return Err(OAuthError::bad("invalid_redirect_uri", format!("at most {MAX_REDIRECTS} redirect_uris")));
        }
        let mut redirect_uris = Vec::new();
        for uri in uris {
            let uri = uri.as_str().ok_or_else(|| invalid("redirect_uris must be strings"))?;
            allowed_redirect(uri).map_err(|why| OAuthError::bad("invalid_redirect_uri", why))?;
            redirect_uris.push(uri.to_owned());
        }
        if let Some(types) = request.get("grant_types").and_then(Value::as_array)
            && !types.iter().any(|kind| kind == "authorization_code")
        {
            return Err(invalid("only the authorization_code grant is supported"));
        }
        let name = request.get("client_name").and_then(Value::as_str).map(clean_name);
        let client = Client {
            id: format!("wc-{}", random_token()),
            name: name.filter(|name| !name.is_empty()).unwrap_or_else(|| "Unnamed agent".to_owned()),
            redirect_uris,
            registered_at: unix_now(),
        };
        let mut state = self.lock_state();
        if state.saved.clients.len() >= MAX_CLIENTS {
            // The oldest registration no agent uses.
            let agents = &state.saved.agents;
            let unused = state.saved.clients.iter().position(|client| agents.iter().all(|g| g.client_id != client.id));
            match unused {
                Some(oldest) => {
                    state.saved.clients.remove(oldest);
                }
                None => return Err(OAuthError::new(503, "temporarily_unavailable", "too many registered clients")),
            }
        }
        // Saved once an agent of it is let in.
        state.saved.clients.push(client.clone());
        // Public clients: no secret, whatever was asked for.
        Ok(json!({
            "client_id": client.id,
            "client_id_issued_at": client.registered_at,
            "client_name": client.name,
            "redirect_uris": client.redirect_uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        }))
    }

    /// Check an authorization request and ask the user; the returned ID is
    /// for [`Self::wait`]. `issuer` and `resources` are this server's, as
    /// the client reached it.
    pub async fn authorize(
        self: &Arc<Self>,
        params: &AuthorizeParams,
        issuer: &str,
        resources: &[String],
    ) -> Result<String, AuthorizeError> {
        let busy = || AuthorizeError::Page("Another agent is waiting for approval in Work Chat.".into());
        // Before anything is fetched for it.
        if self.lock_state().waiting() >= MAX_PENDING {
            return Err(busy());
        }
        let approval = self.check_client(params).await?;
        let redirect = approval.redirect.clone();
        let back = |error: &str, description: &str| {
            AuthorizeError::Redirect(redirect_with(
                &redirect,
                &[("error", error), ("error_description", description)],
                params.state.as_deref(),
                issuer,
            ))
        };
        if params.response_type.as_deref() != Some("code") {
            return Err(back("unsupported_response_type", "only response_type=code is supported"));
        }
        let Some(challenge) = params.code_challenge.as_deref().filter(|challenge| is_pkce(challenge)) else {
            return Err(back("invalid_request", "a PKCE code_challenge is required"));
        };
        if params.code_challenge_method.as_deref() != Some("S256") {
            return Err(back("invalid_request", "code_challenge_method must be S256"));
        }
        let resource = match &params.resource {
            Some(resource) if resources.contains(resource) => resource.clone(),
            Some(_) => return Err(back("invalid_target", "tokens are only issued for this server")),
            None => resources[0].clone(),
        };
        if let Some(scope) = &params.scope
            && let Some(unknown) = scope.split_whitespace().find(|s| *s != SCOPE && *s != "offline_access")
        {
            return Err(back("invalid_scope", &format!("unknown scope {unknown}")));
        }

        let id = random_token();
        {
            let mut state = self.lock_state();
            if state.waiting() >= MAX_PENDING {
                return Err(back("temporarily_unavailable", "another agent is waiting for approval"));
            }
            state.pending.insert(
                id.clone(),
                Pending {
                    redirect: redirect.clone(),
                    state: params.state.clone(),
                    issuer: issuer.to_owned(),
                    outcome: None,
                    started: Instant::now(),
                },
            );
        }

        let (reply, answer) = oneshot::channel();
        let request = ConsentRequest {
            name: approval.name.clone(),
            verified_host: approval.verified_host.clone(),
            redirect_host: redirect.host_str().unwrap_or_default().to_owned(),
            local: is_loopback(&redirect),
            reply,
        };
        let allowed = lock(&self.consent).send(request).is_ok();
        let this = self.clone();
        let (id_now, challenge) = (id.clone(), challenge.to_owned());
        tokio::spawn(async move {
            let allowed = allowed && matches!(tokio::time::timeout(CONSENT_TTL, answer).await, Ok(Ok(true)));
            tracing::info!(target: "action", "AI agents: connection allowed {allowed}");
            let mut state = this.lock_state();
            let outcome = if allowed {
                let code = random_token();
                state.codes.insert(
                    hash(&code),
                    Code {
                        client_id: approval.client_id,
                        redirect_uri: approval.redirect_uri,
                        challenge,
                        resource,
                        name: approval.name,
                        verified_host: approval.verified_host,
                        expires: Instant::now() + CODE_TTL,
                    },
                );
                Ok(code)
            } else {
                Err(())
            };
            if let Some(pending) = state.pending.get_mut(&id_now) {
                pending.outcome = Some(outcome);
            }
        });
        Ok(id)
    }

    /// Whether the user has answered request `id`; `None` for no such
    /// request (or one already answered and collected).
    pub fn wait(&self, id: &str) -> Option<Wait> {
        let mut state = self.lock_state();
        let pending = state.pending.get(id)?;
        let Some(outcome) = &pending.outcome else { return Some(Wait::Waiting) };
        let url = match outcome {
            Ok(code) => redirect_with(&pending.redirect, &[("code", code)], pending.state.as_deref(), &pending.issuer),
            Err(()) => redirect_with(
                &pending.redirect,
                &[("error", "access_denied"), ("error_description", "the user did not allow it")],
                pending.state.as_deref(),
                &pending.issuer,
            ),
        };
        state.pending.remove(id);
        Some(Wait::Done(url))
    }

    /// The token endpoint, for a form-encoded request.
    pub fn token(&self, form: &HashMap<String, String>) -> Result<Value, OAuthError> {
        let field = |name: &str| form.get(name).map(String::as_str);
        let required =
            |name: &str| field(name).ok_or_else(|| OAuthError::bad("invalid_request", format!("{name} is required")));
        match field("grant_type") {
            Some("authorization_code") => {
                let code = required("code")?;
                let verifier = required("code_verifier")?;
                let client_id = required("client_id")?;
                let mut state = self.lock_state();
                // A code works once, whatever happens next.
                let code = state.codes.remove(&hash(code)).filter(|code| code.expires > Instant::now());
                let invalid = || OAuthError::bad("invalid_grant", "the code is wrong, used or expired");
                let code = code.ok_or_else(invalid)?;
                if code.client_id != client_id || field("redirect_uri").is_some_and(|uri| uri != code.redirect_uri) {
                    return Err(invalid());
                }
                if !is_pkce(verifier) || pkce_challenge(verifier) != code.challenge {
                    return Err(OAuthError::bad("invalid_grant", "the code_verifier does not match"));
                }
                if field("resource").is_some_and(|resource| resource != code.resource) {
                    return Err(OAuthError::bad("invalid_target", "the code was issued for another resource"));
                }
                let Some(account) = state.account.clone() else {
                    return Err(OAuthError::new(503, "temporarily_unavailable", "Work Chat is not signed in"));
                };
                let refresh = format!("wcr_{}", random_token());
                let now = unix_now();
                let grant = Grant {
                    id: random_token(),
                    account: Some(account),
                    client_id: code.client_id,
                    name: code.name,
                    verified_host: code.verified_host,
                    resource: code.resource,
                    created_at: now,
                    last_used_at: now,
                    saved_used_at: 0,
                    refresh: hash(&refresh),
                    previous_refresh: None,
                };
                if state.saved.agents.len() >= MAX_AGENTS {
                    let oldest =
                        state.saved.agents.iter().enumerate().min_by_key(|(_, g)| g.last_used_at).map(|(i, _)| i);
                    if let Some(oldest) = oldest {
                        let gone = state.saved.agents.remove(oldest);
                        state.access.retain(|_, access| access.agent != gone.id);
                    }
                }
                let id = grant.id.clone();
                let reply = self.issue(&mut state, &id, refresh);
                state.saved.agents.push(grant);
                // Not let in unless it can be let go again after a restart.
                // Nobody has the tokens until this returns.
                let snapshot = self.snapshot(&mut state);
                drop(state);
                if let Err(error) = self.persist(snapshot) {
                    let mut state = self.lock_state();
                    state.saved.agents.retain(|grant| grant.id != id);
                    state.access.retain(|_, access| access.agent != id);
                    return Err(OAuthError::new(503, "temporarily_unavailable", error));
                }
                Ok(reply)
            }
            Some("refresh_token") => {
                let token = hash(required("refresh_token")?);
                let client_id = required("client_id")?;
                let mut state = self.lock_state();
                let invalid = || OAuthError::bad("invalid_grant", "the refresh token is wrong or revoked");
                if let Some(copied) =
                    state.saved.agents.iter().position(|g| g.previous_refresh.as_ref() == Some(&token))
                {
                    // Used before: someone else has it too. Nobody keeps it.
                    let gone = state.saved.agents.remove(copied);
                    state.access.retain(|_, access| access.agent != gone.id);
                    let snapshot = self.snapshot(&mut state);
                    drop(state);
                    self.persist(snapshot).ok();
                    tracing::warn!("an AI agent's refresh token was used twice; it has to be approved again");
                    return Err(invalid());
                }
                let grant = state.grant_mut(|grant| grant.refresh == token).ok_or_else(invalid)?;
                let idle = Duration::from_secs(unix_now().saturating_sub(grant.last_used_at));
                if grant.client_id != client_id || idle > IDLE_LIMIT {
                    return Err(invalid());
                }
                if field("resource").is_some_and(|resource| resource != grant.resource) {
                    return Err(OAuthError::bad("invalid_target", "tokens are only issued for this server"));
                }
                let refresh = format!("wcr_{}", random_token());
                grant.previous_refresh = Some(std::mem::replace(&mut grant.refresh, hash(&refresh)));
                grant.last_used_at = unix_now();
                let id = grant.id.clone();
                let reply = self.issue(&mut state, &id, refresh);
                // Unsaved, the agent has to be let in again after a restart.
                let snapshot = self.snapshot(&mut state);
                drop(state);
                self.persist(snapshot).ok();
                Ok(reply)
            }
            Some(_) => Err(OAuthError::bad("unsupported_grant_type", "use authorization_code or refresh_token")),
            None => Err(OAuthError::bad("invalid_request", "grant_type is required")),
        }
    }

    /// Token revocation (RFC 7009): either token ends the agent's access.
    pub fn revoke(&self, token: &str) {
        let token = hash(token);
        let state = self.lock_state();
        let agent = match state.access.get(&token) {
            Some(access) => Some(access.agent.clone()),
            None => state.saved.agents.iter().find(|g| g.refresh == token).map(|g| g.id.clone()),
        };
        drop(state);
        if let Some(agent) = agent {
            self.forget(&agent);
        }
    }

    fn issue(&self, state: &mut State, agent: &str, refresh: String) -> Value {
        let access = format!("wca_{}", random_token());
        state.access.insert(hash(&access), Access { agent: agent.to_owned(), expires: Instant::now() + ACCESS_TTL });
        json!({
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": ACCESS_TTL.as_secs(),
            "refresh_token": refresh,
            "scope": SCOPE,
        })
    }

    /// The client of an authorization request, and the redirect URI it
    /// gave, if both can be trusted.
    async fn check_client(&self, params: &AuthorizeParams) -> Result<Approval, AuthorizeError> {
        let page = |why: &str| AuthorizeError::Page(why.to_owned());
        let client_id = params.client_id.as_deref().ok_or_else(|| page("The request names no client."))?;
        let redirect_uri = params.redirect_uri.as_deref().ok_or_else(|| page("The request has no redirect_uri."))?;
        let (name, verified_host, registered) = if client_id.starts_with("https://") {
            let document = self.document(client_id).await.map_err(|error| {
                AuthorizeError::Page(format!("The agent's client metadata can't be used: {error:#}"))
            })?;
            let host = Url::parse(client_id).ok().and_then(|url| url.host_str().map(ToOwned::to_owned));
            (clean_name(&document.client_name), host, document.redirect_uris)
        } else {
            let state = self.lock_state();
            let client = state.saved.clients.iter().find(|client| client.id == client_id);
            let client = client.ok_or_else(|| page("This agent is not registered. Connect it again."))?;
            (client.name.clone(), None, client.redirect_uris.clone())
        };
        let redirect = allowed_redirect(redirect_uri)
            .ok()
            .filter(|_| registered.iter().any(|uri| same_redirect(uri, redirect_uri)))
            .ok_or_else(|| page("The redirect_uri is not one the agent registered."))?;
        Ok(Approval {
            client_id: client_id.to_owned(),
            name,
            verified_host,
            redirect_uri: redirect_uri.to_owned(),
            redirect,
        })
    }

    async fn document(&self, client_id: &str) -> anyhow::Result<cimd::Document> {
        let cached = {
            let state = self.lock_state();
            state.documents.get(client_id).filter(|(_, at)| at.elapsed() < DOCUMENT_TTL).map(|(doc, _)| doc.clone())
        };
        if let Some(document) = cached {
            return Ok(document);
        }
        let document = cimd::fetch(client_id).await?;
        let mut state = self.lock_state();
        state.documents.retain(|_, (_, at)| at.elapsed() < DOCUMENT_TTL);
        if state.documents.len() >= MAX_DOCUMENTS {
            state.documents.clear();
        }
        state.documents.insert(client_id.to_owned(), (document.clone(), Instant::now()));
        Ok(document)
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// The list as it is now: the clients agents were let in by, the
    /// agents, and what they may do. Taken under the state's lock; written
    /// by [`Self::persist`] after it is let go.
    fn snapshot(&self, state: &mut State) -> Snapshot {
        for grant in &mut state.saved.agents {
            grant.saved_used_at = grant.last_used_at;
        }
        let saved = &state.saved;
        let kept = Saved {
            clients: saved
                .clients
                .iter()
                .filter(|client| saved.agents.iter().any(|grant| grant.client_id == client.id))
                .cloned()
                .collect(),
            agents: saved.agents.clone(),
            files: saved.files,
            sending: saved.sending,
            hidden_rooms: saved.hidden_rooms.clone(),
        };
        state.generation += 1;
        Snapshot { generation: state.generation, bytes: serde_json::to_vec(&kept) }
    }

    /// Write the list to the vault, unless a newer one is there already.
    /// Always the newest: if another snapshot was taken after this one,
    /// a fresh one is written instead, so an older list never replaces a
    /// newer one whose write failed. Called without the state's lock held;
    /// takes it only inside the writer's lock, never the other way round.
    fn persist(&self, snapshot: Snapshot) -> Result<(), String> {
        let saved = {
            let mut written = lock(&self.written);
            let snapshot = {
                let mut state = self.lock_state();
                if state.generation > snapshot.generation { self.snapshot(&mut state) } else { snapshot }
            };
            if snapshot.generation <= *written {
                Ok(())
            } else {
                let saved = snapshot
                    .bytes
                    .map_err(anyhow::Error::from)
                    .and_then(|bytes| self.vault.save(&bytes))
                    .map_err(|error| format!("Could not save the AI agents: {error:#}"));
                if saved.is_ok() {
                    *written = snapshot.generation;
                }
                saved
            }
        };
        if let Err(error) = &saved {
            tracing::warn!("{error}");
        }
        self.lock_state().save_error = saved.as_ref().err().cloned();
        self.changed.send_modify(|tick| *tick += 1);
        saved
    }
}

/// Redirect URIs must come back to this computer (`localhost` over HTTP)
/// or go to a website over HTTPS.
fn allowed_redirect(uri: &str) -> Result<Url, &'static str> {
    if uri.len() > MAX_REDIRECT_LENGTH {
        return Err("redirect URI too long");
    }
    let url = Url::parse(uri).map_err(|_| "not a URL")?;
    if url.fragment().is_some() {
        return Err("redirect URIs can't have a fragment");
    }
    match url.scheme() {
        "https" if url.host().is_some() => Ok(url),
        "http" if is_loopback(&url) => Ok(url),
        _ => Err("redirect URIs must be http://localhost or https"),
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(domain)) => domain == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// The registered redirect URI, exactly; for one back to this computer,
/// on any port, as native apps pick a free one each time (RFC 8252 §7.3).
fn same_redirect(registered: &str, asked: &str) -> bool {
    if registered == asked {
        return true;
    }
    match (Url::parse(registered), Url::parse(asked)) {
        (Ok(mut registered), Ok(mut asked)) if registered.scheme() == "http" && is_loopback(&registered) => {
            let (_, _) = (registered.set_port(None), asked.set_port(None));
            registered == asked
        }
        _ => false,
    }
}

/// `redirect` with `params`, the client's `state` and who answered (RFC
/// 9207).
fn redirect_with(redirect: &Url, params: &[(&str, &str)], state: Option<&str>, issuer: &str) -> String {
    let mut url = redirect.clone();
    {
        let mut query = url.query_pairs_mut();
        for (key, value) in params {
            query.append_pair(key, value);
        }
        if let Some(state) = state {
            query.append_pair("state", state);
        }
        query.append_pair("iss", issuer);
    }
    url.to_string()
}

/// A PKCE verifier or challenge: 43 to 128 unreserved characters.
fn is_pkce(text: &str) -> bool {
    (43..=128).contains(&text.len())
        && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

pub(crate) fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A name agents give themselves, made safe to show: one line, not too long.
fn clean_name(name: &str) -> String {
    let name: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    match name.char_indices().nth(MAX_NAME) {
        Some((end, _)) => format!("{}…", &name[..end]),
        None => name,
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Refuses to save while `failing` is set; keeps what it saved last.
    struct FlakyVault {
        failing: Arc<std::sync::atomic::AtomicBool>,
        saved: Arc<Mutex<Option<Vec<u8>>>>,
    }

    impl Vault for FlakyVault {
        fn load(&self) -> anyhow::Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn save(&self, bytes: &[u8]) -> anyhow::Result<()> {
            anyhow::ensure!(!self.failing.load(std::sync::atomic::Ordering::SeqCst), "the keychain is locked");
            *self.saved.lock().unwrap() = Some(bytes.to_vec());
            Ok(())
        }
    }

    /// Two changes saved from two threads, the newer one's write failing:
    /// the older one's write, coming last, saves the newer list, not its
    /// own, and the error clears only because the newest list is saved.
    #[test]
    fn an_older_list_never_replaces_a_newer_one() {
        let failing = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saved = Arc::new(Mutex::new(None));
        let vault = FlakyVault { failing: failing.clone(), saved: saved.clone() };
        let authority = Authority::new(Box::new(vault), tokio::sync::mpsc::unbounded_channel().0);
        let older = {
            let mut state = authority.lock_state();
            state.saved.files = true;
            authority.snapshot(&mut state)
        };
        let newer = {
            let mut state = authority.lock_state();
            state.saved.sending = Sending::DirectChats;
            authority.snapshot(&mut state)
        };
        failing.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(authority.persist(newer).is_err());
        assert!(authority.save_error().is_some());
        failing.store(false, std::sync::atomic::Ordering::SeqCst);
        authority.persist(older).unwrap();
        let bytes = saved.lock().unwrap().clone().unwrap();
        let written: Saved = serde_json::from_slice(&bytes).unwrap();
        assert!(written.files);
        assert_eq!(written.sending, Sending::DirectChats);
        assert_eq!(authority.save_error(), None);
    }

    #[test]
    fn redirect_rules() {
        assert!(allowed_redirect("http://localhost:3000/callback").is_ok());
        assert!(allowed_redirect("http://127.0.0.1:3000/callback").is_ok());
        assert!(allowed_redirect("http://[::1]/cb").is_ok());
        assert!(allowed_redirect("https://app.example.com/cb").is_ok());
        assert!(allowed_redirect("http://evil.example.com/cb").is_err());
        assert!(allowed_redirect("javascript:alert(1)").is_err());
        assert!(allowed_redirect("https://app.example.com/cb#x").is_err());

        assert!(same_redirect("http://localhost:3000/callback", "http://localhost:51234/callback"));
        assert!(!same_redirect("http://localhost:3000/callback", "http://localhost:3000/other"));
        assert!(!same_redirect("https://a.example/cb", "https://a.example:8443/cb"));
    }

    #[test]
    fn pkce_and_names() {
        // RFC 7636, appendix B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(is_pkce("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"));
        assert!(!is_pkce("short"));
        assert_eq!(clean_name("  Claude\nCode \u{7}"), "Claude Code");
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), MAX_NAME + 1);
    }

    #[test]
    fn redirects_carry_state_and_issuer() {
        let url = Url::parse("http://localhost:3000/cb?keep=1").unwrap();
        let back = redirect_with(&url, &[("code", "abc")], Some("s t"), "http://127.0.0.1:9/");
        assert_eq!(back, "http://localhost:3000/cb?keep=1&code=abc&state=s+t&iss=http%3A%2F%2F127.0.0.1%3A9%2F");
    }
}
