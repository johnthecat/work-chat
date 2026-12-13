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
    AnyElement, AnyWindowHandle, App, ClickEvent, ClipboardItem, Global, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, div,
};
use gpui_component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use tokio::sync::{mpsc, oneshot, watch};
use work_chat_core::{OwnedRoomId, Session, links::Permalink, rooms::RoomEntry};
use work_chat_mcp::{Agent, AuditLog, Authority, ConsentRequest, Sending};

use crate::{
    theme::{self, TextScale as _},
    views::{MainView, settings},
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
    let agents = cx.global_mut::<Agents>();
    if let Some(authority) = &agents.authority {
        authority.set_account(Some(session.user_id().to_string()));
    }
    agents.session.send_replace(Some(session));
    agents.main = Some((main, window));
}

pub fn signed_out(cx: &mut App) {
    let agents = cx.global_mut::<Agents>();
    if let Some(authority) = &agents.authority {
        authority.set_account(None);
    }
    agents.session.send_replace(None);
    agents.main = None;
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
    let authority = match cx.global::<Agents>().authority.clone() {
        Some(authority) => authority,
        None => {
            let (consent, _) = mpsc::unbounded_channel();
            let authority = Authority::new(Box::new(Keychain), consent);
            let agents = cx.global_mut::<Agents>();
            authority.set_account(agents.session.borrow().as_ref().map(|session| session.user_id().to_string()));
            agents.authority = Some(authority.clone());
            authority
        }
    };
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
            cx.global_mut::<Agents>().error = Some(format!("Could not start: {error}"));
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
    let log = match work_chat_core::agent_logs_dir() {
        Ok(dir) => Some(Arc::new(AuditLog::new(dir))),
        Err(error) => {
            tracing::warn!("AI agents' requests won’t be logged: {error:#}");
            None
        }
    };
    cx.global_mut::<Agents>().log = log.clone();
    let agents = cx.global::<Agents>();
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

/// The list of agents, in the OS credential store.
struct Keychain;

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
    let name = request.name.clone();
    let who = match &request.verified_host {
        Some(host) => format!("“{name}”, as {host} names it,"),
        None => format!("An app calling itself “{name}”"),
    };
    // Back to this computer, any program here could use the name, even
    // one a website vouches for.
    let caution = match (&request.verified_host, request.local) {
        (Some(_), false) => "",
        (Some(_), true) => {
            " Any program on this computer can use that name: allow it only if you are connecting it yourself \
             right now."
        }
        (None, _) => " Its name is not verified: allow it only if you are connecting it yourself right now.",
    };
    let description: SharedString = format!(
        "{who} wants to read your chats, messages, files and people, and open them in Work Chat. What it reads \
         may go to the AI service behind it. It can send messages, marked as its own, only where Settings allow, \
         and can't touch the rooms you hide from agents there.{caution}\n\nIts access goes to {}.",
        request.redirect_host
    )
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
                .title("Let an AI agent in?")
                .description(description.clone())
                .confirm()
                .close_button(true)
                .keyboard(false)
                .ok_text("Allow")
                .cancel_text("Deny")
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
         - Open files sent in messages: images, documents, audio.\n\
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
fn sending_label(sending: Sending) -> &'static str {
    match sending {
        Sending::Everywhere => "All chats",
        Sending::DirectChats => "Personal chats only",
        Sending::GroupChats => "Group chats only",
        Sending::Nowhere => "Nowhere",
    }
}

/// A group's first row: what it is about, with an action on the right.
fn heading_row(title: &'static str, description: &'static str) -> gpui::Div {
    h_flex().px_4().py_2p5().gap_4().child(
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(div().child(title))
            .child(div().text_small().text_color(theme::text_muted()).child(description)),
    )
}

/// Where agents may send messages: a choice drawn like the settings' own.
fn sending_group(current: Sending) -> AnyElement {
    let heading = heading_row(
        "Agents may send messages to",
        "As you, marked as written by the agent. They go out as notices, which notify no one. Up to 10 a minute.",
    )
    .into_any_element();
    let choices = Sending::ALL.into_iter().enumerate().map(|(ix, choice)| {
        h_flex()
            .id(("settings-ai-agents-send", ix))
            .gap_3()
            .px_4()
            .py_2p5()
            .cursor_pointer()
            .hover(|this| this.bg(theme::hover()))
            .child(div().flex_1().child(sending_label(choice)))
            .child(settings::radio(current == choice))
            .on_click(move |event: &ClickEvent, _, cx| {
                if event.standard_click()
                    && let Some(authority) = &cx.global::<Agents>().authority
                {
                    authority.set_sending(choice);
                }
            })
            .into_any_element()
    });
    settings::group(std::iter::once(heading).chain(choices)).into_any_element()
}

/// The rooms hidden from agents, each with Show, and a way to hide more.
fn hidden_group(authority: &Authority, session: Option<&Session>) -> AnyElement {
    let hidden = authority.hidden_rooms();
    let hide = Button::new("settings-ai-agents-hide").small().label("Hide Rooms\u{2026}").on_click({
        let hidden = hidden.clone();
        move |_, window, cx| {
            let Some((main, _)) = cx.global::<Agents>().main.clone() else { return };
            let hidden = hidden.clone();
            let keep = move |room: &RoomEntry| !hidden.iter().any(|id| id == room.id.as_str());
            let hide = |rooms: &[RoomEntry], cx: &mut App| {
                if let Some(authority) = &cx.global::<Agents>().authority {
                    authority.hide_rooms(rooms.iter().map(|room| room.id.as_str()));
                }
            };
            main.update(cx, |main, cx| {
                main.pick_chats("Hide from AI agents", "Hide", keep, hide, window, cx);
            })
            .ok();
        }
    });
    let mut rows = vec![
        heading_row("Rooms hidden from agents", "Agents can\u{2019}t see these rooms, read them or send to them.")
            .child(hide)
            .into_any_element(),
    ];
    for (ix, id) in hidden.into_iter().enumerate() {
        let room = session.and_then(|session| session.client().get_room(&OwnedRoomId::try_from(id.as_str()).ok()?));
        let name = room.and_then(|room| room.cached_display_name()).map_or_else(|| id.clone(), |name| name.to_string());
        rows.push(
            h_flex()
                .px_4()
                .py_1p5()
                .gap_4()
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(Button::new(("settings-ai-agents-show", ix)).ghost().small().label("Show to Agents").on_click(
                    move |_, _, cx| {
                        if let Some(authority) = &cx.global::<Agents>().authority {
                            authority.show_room(&id);
                        }
                    },
                ))
                .into_any_element(),
        );
    }
    settings::group(rows).into_any_element()
}

/// The security settings, while agents are on: where they may send
/// messages, and the rooms hidden from them.
pub fn security(cx: &App) -> Vec<AnyElement> {
    let Some(authority) = cx.global::<Agents>().authority.as_ref().filter(|_| crate::settings::get(cx).ai_agents)
    else {
        return Vec::new();
    };
    let agents = cx.global::<Agents>();
    let mut blocks = Vec::new();
    if let Some(error) = authority.save_error() {
        blocks.push(
            settings::note(format!("{error}. Changes here are lost when Work Chat quits."))
                .text_color(theme::danger())
                .into_any_element(),
        );
    }
    blocks.push(sending_group(authority.permissions().sending));
    blocks.push(hidden_group(authority, agents.session.borrow().as_ref()));
    blocks
}

/// The connections, while agents are on: the server's address and the
/// prompt to connect, then the agents let in, each with its log and Forget.
pub fn connections(cx: &App) -> Vec<AnyElement> {
    if !crate::settings::get(cx).ai_agents {
        return Vec::new();
    }
    let agents = cx.global::<Agents>();
    let muted = |text: String| div().text_small().text_color(theme::text_muted()).child(text);
    let warning = |text: String| settings::note(text).text_color(theme::danger()).into_any_element();
    let mut blocks = Vec::new();
    match (&agents.server, &agents.error) {
        (Some(running), _) => {
            let port = running.port;
            blocks.push(
                settings::group([h_flex()
                    .px_4()
                    .py_2p5()
                    .gap_4()
                    .child(
                        v_flex().flex_1().min_w_0().gap_0p5().child(div().child("Server address")).child(
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_small()
                                .text_color(theme::text_muted())
                                .truncate()
                                .child(url(port)),
                        ),
                    )
                    .child(
                        Button::new("settings-ai-agents-prompt")
                            .small()
                            .label("Copy Prompt to Connect")
                            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(prompt(port)))),
                    )
                    .into_any_element()])
                .into_any_element(),
            );
            blocks.push(
                settings::note(
                    "Paste the prompt into any AI app that supports MCP: it sets itself up, then asks you to \
                     allow it here.",
                )
                .into_any_element(),
            );
        }
        (None, Some(error)) => blocks.push(warning(error.clone())),
        (None, None) => {}
    }
    if let (Some(moved_from), Some(running)) = (agents.moved_from, &agents.server) {
        blocks.push(warning(format!(
            "Another program took port {moved_from}, where agents set up before connect: set them up again on {}, \
             and don't connect them to that program.",
            running.port
        )));
    }

    let list: Vec<Agent> = agents.authority.as_ref().map(|authority| authority.agents()).unwrap_or_default();
    let mut rows = vec![
        heading_row(
            "Agents let in",
            if list.is_empty() {
                "None yet. An agent asks here the first time it connects."
            } else {
                "Forget one to end its access: it has to ask again."
            },
        )
        .into_any_element(),
    ];
    for (ix, agent) in list.into_iter().enumerate() {
        let who = agent.verified_host.clone().unwrap_or_else(|| "name not verified".to_owned());
        let used = crate::format::list_time(agent.last_used_at * 1000);
        let log = agents.log.as_ref().map(|log| log.path(&agent.id)).filter(|path| path.exists());
        let id = agent.id.clone();
        rows.push(
            h_flex()
                .px_4()
                .py_2()
                .gap_4()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(agent.name))
                        .child(muted(format!("{who} · last used {used}")).truncate()),
                )
                .children(log.map(|path| {
                    Button::new(("settings-ai-agent-log", ix))
                        .ghost()
                        .small()
                        .label("Log")
                        .on_click(move |_, _, _| crate::external::open_file(&path))
                }))
                .child(Button::new(("settings-ai-agent-forget", ix)).ghost().small().label("Forget").on_click(
                    move |_, _, cx| {
                        if let Some(authority) = &cx.global::<Agents>().authority {
                            authority.forget(&id);
                        }
                    },
                ))
                .into_any_element(),
        );
    }
    blocks.push(settings::group(rows).into_any_element());
    blocks
}
