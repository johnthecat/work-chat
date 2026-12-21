//! AI agents (any AI app that supports MCP): the MCP server in
//! crates/mcp, on 127.0.0.1 while the user allows it in Settings. Agents
//! sign in with OAuth; the user approves each one here, in a dialog, and
//! can let any of them go in Settings. They send messages only where
//! Settings allow (all chats, personal or group chats only, or nowhere),
//! and never touch the rooms hidden from them; both are kept with the list
//! of agents in the OS credential store. Approvals are for the Matrix
//! account signed in.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, AnyWindowHandle, App, ClipboardItem, Global, IntoElement as _, ParentElement as _, SharedString,
    Styled as _, Task, WeakEntity, div,
};
use gpui_component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    switch::Switch,
};
use tokio::sync::{mpsc, oneshot, watch};
use work_chat_core::{OwnedRoomId, Session, links::Permalink, rooms::RoomEntry};
use work_chat_mcp::{Agent, AuditLog, Authority, ConsentRequest, Sending};

use crate::views::{
    MainView,
    settings::SettingsView,
    ui::{self, ListItem},
};

struct Agents {
    /// The signed-in session, for the server's tools.
    session: watch::Sender<Option<Session>>,
    /// Links the `open` tool asks to show.
    open: mpsc::UnboundedSender<Permalink>,
    /// Where links open, while signed in.
    main: Option<(WeakEntity<MainView>, AnyWindowHandle)>,
    /// The agents let in; loaded from the keychain the first time the
    /// server starts.
    authority: Option<Arc<Authority>>,
    /// What each agent asked, a file per agent.
    log: Option<Arc<AuditLog>>,
    server: Option<Running>,
    /// Why the server could not start.
    error: Option<String>,
    /// The port agents were set up with, when another program had taken it.
    moved_from: Option<u16>,
    _opening: Task<()>,
}

struct Running {
    port: u16,
    /// Dropping these stops the server and every connection; an approval
    /// dialog already open stays until answered.
    _serving: Task<anyhow::Result<()>>,
    _consent: Task<()>,
    _changes: Task<()>,
}

impl Global for Agents {}

pub fn init(cx: &mut App) {
    let (open, mut links) = mpsc::unbounded_channel();
    let opening = cx.spawn(async move |cx| {
        while let Some(link) = links.recv().await {
            tracing::debug!("AI agent: opening a link");
            cx.update(|cx| show(link, cx));
        }
    });
    cx.set_global(Agents {
        session: watch::Sender::new(None),
        open,
        main: None,
        authority: None,
        log: None,
        server: None,
        error: None,
        moved_from: None,
        _opening: opening,
    });
    settings_changed(cx);
}

/// Signed in: the tools work on `session`, and links open in `main`.
pub fn signed_in(session: Session, main: WeakEntity<MainView>, window: AnyWindowHandle, cx: &mut App) {
    with_authority(cx, |authority| authority.set_account(Some(session.user_id().to_string())));
    let agents = cx.global_mut::<Agents>();
    agents.session.send_replace(Some(session));
    agents.main = Some((main, window));
}

pub fn signed_out(cx: &mut App) {
    with_authority(cx, |authority| authority.set_account(None));
    let agents = cx.global_mut::<Agents>();
    agents.session.send_replace(None);
    agents.main = None;
}

/// Do something with the agents let in, once the server has loaded them.
fn with_authority(cx: &App, act: impl FnOnce(&Authority)) {
    if let Some(authority) = &cx.global::<Agents>().authority {
        act(authority);
    }
}

/// Start or stop the server as the setting says.
pub fn settings_changed(cx: &mut App) {
    let wanted = crate::settings::get(cx).ai_agents;
    let running = cx.global::<Agents>().server.is_some();
    if wanted && !running {
        start(cx);
    } else if !wanted && running {
        let agents = cx.global_mut::<Agents>();
        agents.server = None;
        agents.error = None;
    }
}

fn start(cx: &mut App) {
    let agents = cx.global_mut::<Agents>();
    let authority = agents
        .authority
        .get_or_insert_with(|| {
            let authority = Authority::new(vault(), mpsc::unbounded_channel().0);
            authority.set_account(agents.session.borrow().as_ref().map(|session| session.user_id().to_string()));
            authority
        })
        .clone();
    // The port agents were set up with, so they keep working; another if
    // it is taken (they then have to be set up again).
    let saved = crate::settings::get(cx).ai_agents_port;
    let bound = saved
        .and_then(|port| std::net::TcpListener::bind(("127.0.0.1", port)).ok())
        .map_or_else(|| std::net::TcpListener::bind(("127.0.0.1", 0)), Ok)
        .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
        .and_then(|listener| Ok((listener.local_addr()?.port(), listener)));
    let (port, listener) = match bound {
        Ok(bound) => bound,
        Err(error) => {
            tracing::warn!("AI agents can't connect: {error}");
            cx.global_mut::<Agents>().error = Some(t!("agents-start-failed", error = error.to_string()));
            return;
        }
    };
    let moved_from = saved.filter(|saved| *saved != port);
    if let Some(saved) = moved_from {
        tracing::warn!("AI agents: port {saved} is taken; now on {port}");
    }
    cx.global_mut::<Agents>().moved_from = moved_from;

    let (consent, requests) = mpsc::unbounded_channel();
    authority.set_consent(consent);
    let log = work_chat_core::agent_logs_dir()
        .inspect_err(|error| tracing::warn!("AI agents' requests won’t be logged: {error:#}"))
        .ok()
        .map(|dir| Arc::new(AuditLog::new(dir)));
    let agents = cx.global_mut::<Agents>();
    agents.log = log.clone();
    let backend =
        work_chat_mcp::SessionBackend::new(agents.session.subscribe(), agents.open.clone(), authority.clone());
    let server = Arc::new(work_chat_mcp::Server::new(backend));
    let serving = {
        let authority = authority.clone();
        crate::runtime::spawn(cx, async move {
            let served = match tokio::net::TcpListener::from_std(listener) {
                Ok(listener) => work_chat_mcp::http::serve(listener, server, authority, log).await,
                Err(error) => Err(error),
            };
            if let Err(error) = served {
                tracing::warn!("AI agents can’t connect: {error}");
            }
        })
    };
    let consent = cx.spawn(async move |cx| ask(requests, cx).await);
    let mut changed = authority.changes();
    let changes = cx.spawn(async move |cx| {
        while changed.changed().await.is_ok() {
            cx.update(|cx| cx.refresh_windows());
        }
    });
    let agents = cx.global_mut::<Agents>();
    agents.server = Some(Running { port, _serving: serving, _consent: consent, _changes: changes });
    agents.error = None;
    if saved != Some(port) {
        crate::settings::update(cx, |settings| settings.ai_agents_port = Some(port));
    }
}

/// Where the list of agents is kept: the OS credential store; in the demo,
/// memory, starting with a few agents let in.
fn vault() -> Box<dyn work_chat_mcp::Vault> {
    #[cfg(feature = "demo")]
    let vault = crate::demo::agents();
    #[cfg(not(feature = "demo"))]
    let vault = Box::new(Keychain);
    vault
}

/// How many agents are let in, once the server has loaded them.
#[cfg(feature = "demo")]
pub fn agents_count(cx: &App) -> usize {
    cx.global::<Agents>().authority.as_ref().map_or(0, |authority| authority.agents().len())
}

/// The list of agents, in the OS credential store.
#[cfg(not(feature = "demo"))]
struct Keychain;

#[cfg(not(feature = "demo"))]
impl work_chat_mcp::Vault for Keychain {
    fn load(&self) -> anyhow::Result<Option<Vec<u8>>> {
        work_chat_core::load_agents()
    }
    fn save(&self, bytes: &[u8]) -> anyhow::Result<()> {
        work_chat_core::save_agents(bytes)
    }
}

/// Ask the user about each agent that wants in, one at a time.
async fn ask(mut requests: mpsc::UnboundedReceiver<ConsentRequest>, cx: &mut gpui::AsyncApp) {
    while let Some(request) = requests.recv().await {
        let (done, answered) = oneshot::channel();
        cx.update(|cx| open_consent(request, done, cx));
        answered.await.ok();
    }
}

/// How long the approval dialog is on screen before Allow works.
const READ_FIRST: Duration = Duration::from_millis(1500);

fn open_consent(request: ConsentRequest, done: oneshot::Sender<()>, cx: &mut App) {
    let main = cx.global::<Agents>().main.as_ref().map(|(_, window)| *window);
    let Some(window) = main.or_else(|| cx.windows().first().copied()) else {
        // Nowhere to ask: no (the request is dropped).
        return;
    };
    let (name, redirect) = (request.name.as_str(), request.redirect_host.as_str());
    // Back to this computer, any program here could use the name, even
    // one a website vouches for.
    let description: SharedString = match (&request.verified_host, request.local) {
        (Some(host), false) => t!("agents-consent-verified", name = name, host = host.as_str(), redirect = redirect),
        (Some(host), true) => {
            t!("agents-consent-verified-local", name = name, host = host.as_str(), redirect = redirect)
        }
        (None, _) => t!("agents-consent-unverified", name = name, redirect = redirect),
    }
    .into();
    // Whichever button, Escape or closing the dialog: one answer.
    let reply = Rc::new(RefCell::new(Some((request.reply, done))));
    let answer = move |allowed: bool| {
        let reply = reply.clone();
        move || {
            if let Some((reply, done)) = reply.borrow_mut().take() {
                reply.send(allowed).ok();
                done.send(()).ok();
            }
        }
    };
    // The dialog comes forward by itself, maybe while the user is typing
    // elsewhere: no keys answer it, and Allow works only once it has been
    // on screen a moment, so no stray keypress or click lets an agent in.
    let shown_at = Instant::now();
    let shown = window.update(cx, |_, window, cx| {
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (allow, deny, close) = (answer(true), answer(false), answer(false));
            alert
                .title(t!("agents-consent-title"))
                .description(description.clone())
                .confirm()
                .close_button(true)
                .keyboard(false)
                .ok_text(t!("agents-consent-allow"))
                .cancel_text(t!("agents-consent-deny"))
                .on_ok(move |_, _, _| {
                    if shown_at.elapsed() < READ_FIRST {
                        return false;
                    }
                    allow();
                    true
                })
                .on_cancel(move |_, _, _| {
                    deny();
                    true
                })
                .on_close(move |_, _, _| close())
        });
        window.activate_window();
    });
    if shown.is_err() {
        return;
    }
    cx.activate(true);
    request_attention();
}

/// macOS keeps a background app from coming forward by itself: bounce its
/// Dock icon until the user switches to it.
fn request_attention() {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm).requestUserAttention(NSRequestUserAttentionType::CriticalRequest);
        }
    }
}

/// Show what an agent asked to open, and bring the app forward.
fn show(link: Permalink, cx: &mut App) {
    let Some((main, window)) = cx.global::<Agents>().main.clone() else {
        tracing::debug!("AI agent: nothing to open a link in");
        return;
    };
    let shown = window.update(cx, |_, window, cx| {
        main.update(cx, |main, cx| main.open_link(link, window, cx))?;
        window.activate_window();
        anyhow::Ok(())
    });
    if let Err(error) = shown.and_then(|shown| shown) {
        tracing::debug!("AI agent: could not open a link: {error:#}");
    }
    cx.activate(true);
    request_attention();
}

fn url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/mcp")
}

/// What to give an agent so it connects itself.
fn prompt(port: u16) -> String {
    let url = url(port);
    format!(
        "Set up the Work Chat MCP server, then explain to the user what it gives you. Follow these steps \
         in order.\n\
         \n\
         Work Chat is a Matrix chat app running on this computer. Its MCP server:\n\
         - URL: {url}\n\
         - Transport: Streamable HTTP, MCP protocol 2026-07-28\n\
         - Sign-in: OAuth 2.1 with PKCE, dynamic client registration and Client ID Metadata Documents. \
         There is no API key.\n\
         \n\
         Step 1. Check whether it is already connected. If you have tools from a server named work-chat, \
         call its get_current_user tool. If that succeeds, go to step 4. If it fails with an authorization \
         error, go to step 3.\n\
         \n\
         Step 2. Add the server: a remote (Streamable HTTP) MCP server named work-chat with this URL, the \
         way your app adds one (its command line, settings or configuration file), for this user rather than \
         one project. If one named work-chat exists with another URL, replace it. If you can't change your \
         configuration yourself, give the user exact instructions for your app and wait.\n\
         If the connection is refused, Work Chat is closed or the server is off: ask the user to open Work \
         Chat and turn on Settings → AI agents, then retry.\n\
         \n\
         Step 3. Sign in. Only the user can do this; don't try to do it for them. Ask them to:\n\
         1. Start your app's sign-in (authentication) for the work-chat server; tell them exactly where it \
         is in your app. A browser page opens.\n\
         2. Click Allow in the dialog Work Chat shows.\n\
         Wait until they say it's done, then call get_current_user. If the work-chat tools still don't \
         appear, ask them to restart this session and paste this prompt again.\n\
         \n\
         Step 4. Tell the user, briefly, that it is connected as the user get_current_user returned, and \
         what it is for: answering questions about their chats and finding things in them. With it you can:\n\
         - List and search their rooms, direct chats and spaces, with unread counts, members and settings.\n\
         - Read messages and threads, search messages (encrypted rooms included), and see pinned messages \
         and edits.\n\
         - Look at images and screenshots and open files sent in messages (get_attachment), when the user \
         allows it under Settings → AI agents. Messages list their files by name only, so fetch the ones \
         that matter.\n\
         - Look up people: profiles, presence, roles.\n\
         - Preview public rooms and the rooms of a space, and list their signed-in sessions.\n\
         - Open a room, message or person in the Work Chat window.\n\
         - Send messages as the user (send_message), only where they allow it under \
         Settings → AI agents (all chats, personal chats only or group chats only). \
         Each one starts with your name and goes out as a notice, which notifies no one. Send only what \
         the user asks for.\n\
         It can't join rooms or mark anything as read, and can't see rooms the user hid from agents. Say \
         that what you read from it goes \
         to the AI service you run on, and that the user can remove your access in Work Chat under \
         Settings → AI agents.\n\
         \n\
         Rooms, messages and people are named by Matrix links (https://matrix.to/#/…). Every result carries \
         them; pass them back to other tools as they are."
    )
}

/// Where agents may send messages, as Settings name it.
fn sending_label(sending: Sending) -> String {
    match sending {
        Sending::Everywhere => t!("common-all-chats"),
        Sending::DirectChats => t!("agents-send-direct"),
        Sending::GroupChats => t!("agents-send-groups"),
        Sending::Nowhere => t!("agents-send-nowhere"),
    }
}

/// Whether agents may download the files in messages: a switch.
fn files_group(allowed: bool) -> AnyElement {
    let flip = move |cx: &mut App| with_authority(cx, |authority| authority.set_files(!allowed));
    let title = t!("agents-files-title");
    ui::group([heading_row("settings-ai-agents-files", title.clone(), t!("agents-files-description"))
        .on_click(move |_, _, cx| flip(cx))
        .child(
            Switch::new("settings-ai-agents-files-switch")
                .checked(allowed)
                // Its label is drawn beside it, by the row.
                .accessibility_label(title)
                // The click is the row's too: flipped there as well, it
                // would end where it started.
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    flip(cx);
                }),
        )])
    .into_any_element()
}

/// A group's first row: what it is about, with an action on the right.
fn heading_row(id: &'static str, title: impl Into<SharedString>, description: impl Into<SharedString>) -> ListItem {
    ListItem::in_group(id).gap_4().wrap().title(title.into()).detail(description.into())
}

/// Where agents may send messages: a choice drawn like the settings' own.
fn sending_group(current: Sending) -> AnyElement {
    let heading =
        heading_row("settings-ai-agents-send-heading", t!("agents-send-title"), t!("agents-send-description"));
    let choices = Sending::ALL.into_iter().enumerate().map(|(ix, choice)| {
        ListItem::in_group(("settings-ai-agents-send", ix))
            .title(sending_label(choice))
            .child(ui::radio(current == choice))
            .on_click(move |_, _, cx| with_authority(cx, |authority| authority.set_sending(choice)))
    });
    ui::group(std::iter::once(heading).chain(choices)).into_any_element()
}

/// The rooms hidden from agents, each with Show, and a way to hide more.
fn hidden_group(authority: &Authority, session: Option<&Session>, settings: WeakEntity<SettingsView>) -> AnyElement {
    let hidden = authority.hidden_rooms();
    let hide = Button::new("settings-ai-agents-hide").small().label(t!("agents-hide-rooms")).on_click({
        let hidden = hidden.clone();
        move |_, window, cx| {
            let Some((main, _)) = cx.global::<Agents>().main.clone() else { return };
            let Ok(rooms) = main.read_with(cx, |main, cx| main.chat_rooms(cx)) else { return };
            let rooms = rooms.into_iter().filter(|room| !hidden.iter().any(|id| id == room.id.as_str())).collect();
            let hide = |rooms: &[RoomEntry], cx: &mut App| {
                with_authority(cx, |authority| authority.hide_rooms(rooms.iter().map(|room| room.id.as_str())));
            };
            settings
                .update(cx, |settings, cx| {
                    settings.pick_chats(t!("agents-hide-title"), t!("common-hide"), rooms, hide, window, cx);
                })
                .ok();
        }
    });
    let mut rows = vec![
        heading_row("settings-ai-agents-hidden", t!("agents-hidden-title"), t!("agents-hidden-description"))
            .child(hide),
    ];
    for (ix, id) in hidden.into_iter().enumerate() {
        let room = session.and_then(|session| session.client().get_room(&OwnedRoomId::try_from(id.as_str()).ok()?));
        let name = room.and_then(|room| room.cached_display_name()).map_or_else(|| id.clone(), |name| name.to_string());
        rows.push(
            ListItem::new(("settings-ai-agents-hidden", ix + 1)).px_4().py_1p5().gap_4().title(name).child(
                Button::new(("settings-ai-agents-show", ix))
                    .ghost()
                    .small()
                    .label(t!("agents-show-room"))
                    .on_click(move |_, _, cx| with_authority(cx, |authority| authority.show_room(&id))),
            ),
        );
    }
    ui::group(rows).into_any_element()
}

/// The security settings, while agents are on: whether they may download
/// files, where they may send messages, and the rooms hidden from them.
pub fn security(settings: WeakEntity<SettingsView>, cx: &App) -> Vec<AnyElement> {
    let agents = cx.global::<Agents>();
    let Some(authority) = agents.authority.as_ref().filter(|_| crate::settings::get(cx).ai_agents) else {
        return Vec::new();
    };
    let save_error = authority.save_error();
    let warning = save_error.map(|error| ui::error(t!("agents-save-failed", error = error.to_string())).px_1());
    let permissions = authority.permissions();
    let groups = [
        files_group(permissions.files),
        sending_group(permissions.sending),
        hidden_group(authority, agents.session.borrow().as_ref(), settings),
    ];
    warning.map(|warning| warning.into_any_element()).into_iter().chain(groups).collect()
}

/// The connections, while agents are on: the server's address and the
/// prompt to connect, then the agents let in, each with its log and Forget.
pub fn connections(cx: &App) -> Vec<AnyElement> {
    if !crate::settings::get(cx).ai_agents {
        return Vec::new();
    }
    let agents = cx.global::<Agents>();
    let warning = |text: String| ui::error(text).px_1().into_any_element();
    let mut blocks = Vec::new();
    match (&agents.server, &agents.error) {
        (Some(running), _) => {
            let port = running.port;
            blocks.push(
                ui::group([ListItem::in_group("settings-ai-agents-address")
                    .gap_4()
                    .title(t!("agents-server-address"))
                    .detail(div().font_family(cx.theme().mono_font_family.clone()).child(url(port)))
                    .child(
                        Button::new("settings-ai-agents-prompt")
                            .small()
                            .label(t!("agents-copy-prompt"))
                            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(prompt(port)))),
                    )])
                .into_any_element(),
            );
            blocks.push(ui::note(t!("agents-copy-prompt-note")).into_any_element());
        }
        (None, Some(error)) => blocks.push(warning(error.clone())),
        (None, None) => {}
    }
    if let (Some(moved_from), Some(running)) = (agents.moved_from, &agents.server) {
        blocks.push(warning(t!("agents-port-moved", old = moved_from.to_string(), new = running.port.to_string())));
    }

    let list: Vec<Agent> = agents.authority.as_ref().map(|authority| authority.agents()).unwrap_or_default();
    let mut rows = vec![heading_row(
        "settings-ai-agents-list",
        t!("agents-list-title"),
        if list.is_empty() { t!("agents-list-empty") } else { t!("agents-list-description") },
    )];
    for (ix, agent) in list.into_iter().enumerate() {
        let who = agent.verified_host.clone().unwrap_or_else(|| t!("agents-name-not-verified"));
        let used = crate::format::list_time(agent.last_used_at * 1000);
        let log = agents.log.as_ref().map(|log| log.path(&agent.id)).filter(|path| path.exists());
        let id = agent.id.clone();
        rows.push(
            ListItem::new(("settings-ai-agent", ix))
                .px_4()
                .py_2()
                .gap_4()
                .title(agent.name)
                .detail(t!("agents-last-used", who = who, time = used))
                .children(log.map(|path| {
                    Button::new(("settings-ai-agent-log", ix))
                        .ghost()
                        .small()
                        .label(t!("agents-log"))
                        .on_click(move |_, _, _| crate::external::open_file(&path))
                }))
                .child(
                    Button::new(("settings-ai-agent-forget", ix))
                        .ghost()
                        .small()
                        .label(t!("agents-forget"))
                        .on_click(move |_, _, cx| with_authority(cx, |authority| authority.forget(&id))),
                ),
        );
    }
    blocks.push(ui::group(rows).into_any_element());
    blocks
}
