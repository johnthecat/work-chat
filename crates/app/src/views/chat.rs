//! One open room: the header, the bars and panels around the messages, and
//! the dialogs over them. The messages ([`TimelineView`]) and the bar to
//! write in ([`ComposerView`]) are views of their own. The messages are
//! drawn cached: the composer's cursor blinking, or anything here changing,
//! never redraws them.

use std::{collections::HashSet, sync::Arc, time::Duration};

use gpui::{
    App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, ExternalPaths, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Point, Render, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, Task, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Escape as InputEscape, Input, InputEvent, InputState, MoveDown, MoveUp},
    menu::PopupMenuItem,
    notification::Notification,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    OwnedEventId, OwnedRoomId, OwnedUserId, Session,
    links::Permalink,
    pins::PinnedMessage,
    rooms::RoomEntry,
    search::MessageHit,
    timeline::{EventBody, EventEntry, MediaItem},
};

use super::composer::{ComposerEvent, ComposerView};
use super::timeline::{MessageRequest, ScrollSpot, TimelineView};
use super::{
    avatar::avatar,
    modal::{self, Modal},
    ui::{self, ListItem},
    viewer::GalleryItem,
};
use crate::theme::TextScale as _;
use crate::{format, motion, runtime, theme};

/// What the chat asks the main view to show.
#[derive(Clone)]
pub enum ChatEvent {
    OpenUser(OwnedUserId),
    OpenRoomInfo,
    OpenMedia {
        item: MediaItem,
        is_video: bool,
    },
    /// A Matrix link (person, room, message) was clicked.
    OpenLink(Permalink),
    /// Pick a chat to forward a message to.
    Forward {
        event_id: OwnedEventId,
        thread: Option<OwnedEventId>,
    },
    /// Verify this person (QR code or emoji).
    VerifyUser(OwnedUserId),
    /// Start or join the room's call.
    Call(work_chat_core::call::CallIntent),
    /// Report this message to the server's admins.
    Report(OwnedEventId),
    /// Back to the chat list, which the window has no room for beside the chat.
    Back,
}

/// A message an action applies to, and which timeline it lives in.
#[derive(Clone)]
pub struct Target {
    /// The thread's root when the message is a reply in a thread.
    pub thread: Option<OwnedEventId>,
    pub event: Arc<EventEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageAction {
    Reply,
    /// Reply in the message's thread (starting one if needed).
    ReplyInThread,
    Copy,
    /// Copy a matrix.to link to the message.
    CopyLink,
    /// Send a copy to another chat.
    Forward,
    Edit,
    Delete,
    /// Send a failed message again.
    Retry,
    /// Drop a message that never went out.
    Discard,
    Pin,
    Unpin,
    /// Show every version of an edited message.
    History,
    /// Tell the server's admins about it.
    Report,
    /// Close the user's own poll and show its results.
    EndPoll,
    /// Put a picture or video on the clipboard.
    CopyMedia,
    /// Save a picture or video where the user picks, in the system's
    /// save dialog.
    SaveMedia,
}

/// The versions of an edited message, shown over the chat.
struct EditHistory {
    versions: Vec<work_chat_core::threads::MessageVersion>,
    loading: bool,
    error: Option<SharedString>,
    _task: Task<()>,
}

/// A panel's heading over the timeline (the threads, the calendar): its
/// title, then the button that closes it.
fn panel_header(title: impl IntoElement, close: Button) -> gpui::Div {
    h_flex().child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(title)).child(close)
}

/// The list of the room's threads, opened from the header.
#[derive(Default)]
struct ThreadList {
    threads: Vec<work_chat_core::threads::ThreadInfo>,
    next: Option<String>,
    loading: bool,
    error: Option<SharedString>,
    /// The page being loaded; closing the list cancels it, so a reopened
    /// list never gets the old list's pages.
    _task: Option<Task<()>>,
}

/// Whether the homeserver offers a call server (see
/// [`Session::calls_available`]); without one the call button would only
/// lead to a call that can't connect. Unknown, and so no, until it answers.
pub struct CallsAvailable(pub bool);

impl gpui::Global for CallsAvailable {}

impl CallsAvailable {
    fn now(cx: &gpui::App) -> bool {
        cx.try_global::<Self>().is_some_and(|calls| calls.0)
    }
}

pub struct ChatView {
    pub room: RoomEntry,
    session: Session,
    /// The messages, cached: the shell and the composer redraw without them.
    timeline: Entity<TimelineView>,
    /// The bar to write in. Not cached: its height follows its content, and
    /// a cached view must be given its size.
    composer: Entity<ComposerView>,
    /// Names of the people typing right now.
    typing: Vec<String>,
    /// People whose identity changed and wasn't accepted yet.
    identity_warnings: Vec<work_chat_core::verification::IdentityWarning>,
    /// Pinned messages, oldest pin first.
    pinned: Vec<PinnedMessage>,
    /// The one in the bar, counted from the newest; a click moves back.
    pinned_shown: usize,
    /// The user may pin and unpin messages.
    can_pin: bool,
    /// People asking to be let in (only for members who may let them in).
    join_requests: Vec<work_chat_core::preview::JoinRequest>,
    thread_list: Option<ThreadList>,
    edit_history: Option<EditHistory>,
    poll_dialog: Option<Entity<super::edit_dialog::EditDialog>>,
    /// Search in this chat, while open.
    find: Option<FindBar>,
    live_shares: Entity<super::live_share::LiveShares>,
    /// In a direct chat, whether the other person is around.
    presence: Option<work_chat_core::people::Presence>,
    _presence_task: Option<Task<()>>,
    /// The date picker for jumping back in time, while open.
    calendar: Option<Entity<gpui_component::calendar::CalendarState>>,
    /// Requests being answered.
    answering: HashSet<OwnedUserId>,
    /// Where the window was when the header was pressed: on macOS the
    /// header doubles as the title bar, and a press that dragged the window
    /// is no click.
    header_press: Option<Point<Pixels>>,
    /// The header has a back button: the chat list doesn't fit beside it.
    back: bool,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<ChatEvent> for ChatView {}

/// Most matches listed when searching in a chat.
const FIND_LIMIT: usize = 200;
const FIND_DEBOUNCE: Duration = Duration::from_millis(300);

/// Search in one chat: matches newest first, stepped through one at a time.
struct FindBar {
    input: Entity<InputState>,
    query: String,
    hits: Vec<MessageHit>,
    /// The match shown, as an index into `hits` (0 is the newest).
    current: Option<usize>,
    loading: bool,
    _task: Option<Task<()>>,
}

impl ChatView {
    pub fn new(
        session: Session,
        room: RoomEntry,
        live_shares: Entity<super::live_share::LiveShares>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&live_shares, |_, _, cx| cx.notify()).detach();
        let presence_task =
            room.direct_target.clone().map(|partner| Self::watch_presence(session.clone(), partner, cx));
        cx.observe_global::<CallsAvailable>(|_, cx| cx.notify()).detach();
        // The header's and the join requests' faces.
        cx.observe(&crate::media::MediaCache::global(cx), |_, _, cx| cx.notify()).detach();

        let timeline = cx.new(|cx| TimelineView::new(session.clone(), &room, window, cx));
        cx.subscribe(&timeline, |_, _, event: &ChatEvent, cx| cx.emit(event.clone())).detach();
        cx.subscribe_in(&timeline, window, |this, _, request: &MessageRequest, window, cx| {
            this.message_action(request.action, request.target.clone(), window, cx)
        })
        .detach();
        let composer = cx.new(|cx| ComposerView::new(session.clone(), room.clone(), timeline.clone(), window, cx));
        cx.subscribe(&composer, |_, _, event: &ChatEvent, cx| cx.emit(event.clone())).detach();
        cx.subscribe_in(&composer, window, |this, _, event: &ComposerEvent, window, cx| match event {
            ComposerEvent::NewPoll => this.open_poll_dialog(window, cx),
            ComposerEvent::ShareLocation { duration, label } => this.confirm_live_share(*duration, label, window, cx),
        })
        .detach();

        let typing_task = runtime::follow(
            cx,
            || session.typing(&room.id),
            move |this, names, cx| {
                this.typing = names.iter().map(|name| super::name::short(name)).collect();
                cx.notify();
            },
        );

        let identity_task = runtime::follow(
            cx,
            || session.identity_warnings(&room.id),
            move |this, warnings, cx| {
                this.identity_warnings = warnings;
                cx.notify();
            },
        );

        let pins_task = runtime::follow(
            cx,
            || session.pinned_messages(&room.id),
            |this, pinned, cx| {
                this.pinned = pinned;
                this.pinned_shown = 0;
                this.sync_pins(cx);
                cx.notify();
            },
        );
        let (pins_session, pins_room) = (session.clone(), room.id.clone());
        let can_pin_task =
            runtime::run(cx, async move { anyhow::Ok(pins_session.can_pin(&pins_room).await) }, |this, can_pin, cx| {
                if let Ok(can_pin) = can_pin {
                    this.can_pin = can_pin;
                    this.sync_pins(cx);
                    cx.notify();
                }
            });

        let requests_task = runtime::follow(
            cx,
            || session.join_requests(&room.id),
            move |this, requests, cx| {
                // Answered requests leave the list; stop tracking them.
                this.answering.retain(|id| requests.iter().any(|r| &r.user_id == id));
                this.join_requests = requests;
                cx.notify();
            },
        );

        Self {
            room,
            session,
            timeline,
            composer,
            typing: Vec::new(),
            identity_warnings: Vec::new(),
            pinned: Vec::new(),
            pinned_shown: 0,
            can_pin: false,
            join_requests: Vec::new(),
            thread_list: None,
            edit_history: None,
            poll_dialog: None,
            find: None,
            live_shares,
            presence: None,
            _presence_task: presence_task,
            calendar: None,
            answering: HashSet::new(),
            header_press: None,
            back: false,
            _tasks: vec![typing_task, identity_task, pins_task, can_pin_task, requests_task],
        }
    }

    /// Opens the thread list, in place of the calendar, or closes it.
    fn toggle_thread_list(&mut self, cx: &mut Context<Self>) {
        if self.thread_list.take().is_none() {
            self.calendar = None;
            self.thread_list = Some(ThreadList::default());
            self.load_threads(cx);
        }
        cx.notify();
    }

    /// The next page of the thread list.
    fn load_threads(&mut self, cx: &mut Context<Self>) {
        let Some(list) = &mut self.thread_list else { return };
        if list.loading {
            return;
        }
        list.loading = true;
        list.error = None;
        let from = list.next.clone();
        let session = self.session.clone();
        let room_id = self.room.id.clone();
        list._task =
            Some(runtime::run(cx, async move { session.threads(&room_id, from).await }, move |this, result, cx| {
                let Some(list) = &mut this.thread_list else { return };
                list.loading = false;
                match result {
                    Ok(page) => {
                        list.threads.extend(page.threads);
                        list.next = page.next;
                    }
                    Err(error) => list.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            }));
    }

    /// Jump to a thread's first message and open the thread under it.
    fn open_listed_thread(&mut self, root: OwnedEventId, cx: &mut Context<Self>) {
        self.thread_list = None;
        self.timeline.update(cx, |timeline, cx| timeline.open_thread(root, cx));
        cx.notify();
    }

    fn thread_list_panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let list = self.thread_list.as_ref()?;
        let rows: Vec<gpui::AnyElement> = list
            .threads
            .iter()
            .enumerate()
            .map(|(ix, thread)| {
                let root = thread.root.clone();
                let replies = t!("chat-thread-replies", count = thread.replies);
                let face =
                    avatar(thread.sender_id.as_str(), &thread.sender_name, thread.sender_avatar.as_ref(), px(32.), cx);
                ListItem::new(("thread-row", ix))
                    .items_start()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .leading(face)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_body()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(super::name::label(&thread.sender_name, theme::text_muted())),
                                    )
                                    .child(ui::caption(format::list_time(thread.last_activity)).flex_none()),
                            )
                            .child(div().text_body().line_clamp(2).child(crate::summary::summary(&thread.text)))
                            .child(div().text_caption().text_color(theme::link()).child(replies)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.open_listed_thread(root.clone(), cx)))
                    .into_any_element()
            })
            .collect();
        let empty = list.threads.is_empty() && !list.loading && list.error.is_none();
        let more = list.next.is_some() && !list.loading;
        Some(
            v_flex()
                .id("thread-list")
                .w(px(380.))
                .max_h(px(520.))
                .map(theme::card)
                .occlude()
                .child(
                    panel_header(
                        t!("common-threads"),
                        ui::close_button("thread-list-close")
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_thread_list(cx))),
                    )
                    .flex_none()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme::divider()),
                )
                .child(
                    v_flex()
                        .flex_auto()
                        .min_h_0()
                        .p_1()
                        .children(rows)
                        .when(empty, |this| this.child(ui::empty(t!("chat-no-threads"))))
                        .when_some(list.error.clone(), |this, error| this.child(ui::error(error).p_4()))
                        .when(list.loading, |this| this.child(ui::spinner_row()))
                        .when(more, |this| {
                            this.child(
                                h_flex().justify_center().py_2().child(
                                    Button::new("thread-list-more")
                                        .ghost()
                                        .small()
                                        .label(t!("chat-older-threads"))
                                        .on_click(cx.listener(|this, _, _, cx| this.load_threads(cx))),
                                ),
                            )
                        })
                        .overflow_y_scrollbar()
                        .id("thread-list-rows"),
                ),
        )
    }

    /// Tell the messages' menus what is pinned, and whether the user may pin.
    fn sync_pins(&self, cx: &mut Context<Self>) {
        let pinned = self.pinned.iter().map(|pin| pin.event_id.clone()).collect();
        let can_pin = self.can_pin;
        self.timeline.update(cx, |timeline, _| timeline.set_pins(pinned, can_pin));
    }

    /// The pinned message on top of the chat; clicking it jumps there and
    /// brings up the one pinned before, like Telegram.
    fn pinned_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let count = self.pinned.len();
        let shown = self.pinned_shown.min(count.checked_sub(1)?);
        let message = self.pinned[count - 1 - shown].clone();
        let index = count - shown;
        let title = if count > 1 { t!("chat-pinned-of", index = index, count = count) } else { t!("chat-pinned") };
        let text = crate::summary::summary(&message.text);
        let text =
            if message.sender_name.is_empty() { text } else { super::name::sender_line(&message.sender_name, &text) };
        Some(
            ui::banner("pinned-bar")
                .py_1p5()
                .child(ui::quote(title, text).flex_1())
                .child(Icon::new(Lucide::Pin).size(px(16.)).text_color(theme::text_muted()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.reveal(message.event_id.clone(), None, cx);
                    this.pinned_shown = (this.pinned_shown + 1) % this.pinned.len().max(1);
                    cx.notify();
                })),
        )
    }

    fn answer_request(&mut self, user_id: OwnedUserId, admit: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.answering.insert(user_id.clone());
        let session = self.session.clone();
        let room_id = self.room.id.clone();
        report_failure(async move { session.answer_join_request(&room_id, &user_id, admit).await }, window, cx);
        cx.notify();
    }

    fn open_poll_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use super::edit_dialog::{EditDialog, EditEvent, Field};
        let dialog = cx.new(|cx| {
            EditDialog::with_fields(
                t!("chat-poll-title"),
                vec![
                    Field::text(t!("chat-poll-question"), ""),
                    Field::text(t!("chat-poll-option", number = 1), ""),
                    Field::text(t!("chat-poll-option", number = 2), ""),
                    Field::text(t!("chat-poll-option", number = 3), "").placeholder(t!("common-optional")),
                    Field::text(t!("chat-poll-option", number = 4), "").placeholder(t!("common-optional")),
                    Field::text(t!("chat-poll-option", number = 5), "").placeholder(t!("common-optional")),
                ],
                window,
                cx,
            )
            .check(t!("chat-poll-multiple"), false)
            .check(t!("chat-poll-hidden"), false)
            .save_label(t!("chat-poll-create"))
        });
        cx.subscribe(&dialog, |this, dialog, event: &EditEvent, cx| match event {
            EditEvent::Close => {
                this.poll_dialog = None;
                cx.notify();
            }
            EditEvent::Save(values) => {
                let Some(timeline) = this.timeline.read(cx).timeline_for(None) else {
                    dialog.update(cx, |dialog, cx| dialog.fail(t!("chat-poll-not-loaded"), cx));
                    return;
                };
                let (question, answers) = (values[0].clone(), values[1..].to_vec());
                let (multiple, hidden) = (dialog.read(cx).checked(0), dialog.read(cx).checked(1));
                let create = async move { timeline.create_poll(&question, &answers, multiple, hidden).await };
                runtime::run(cx, create, move |this, result, cx| {
                    match result {
                        Ok(()) => {
                            if this.poll_dialog.as_ref() == Some(&dialog) {
                                this.poll_dialog = None;
                            }
                        }
                        Err(error) => dialog.update(cx, |dialog, cx| dialog.fail(format!("{error:#}"), cx)),
                    }
                    cx.notify();
                })
                .detach();
            }
        })
        .detach();
        self.poll_dialog = Some(dialog);
        cx.notify();
    }

    // Searching in this chat ------------------------------------------------

    /// Open the search bar (focused), or close it.
    pub fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_some() {
            self.close_find(window, cx);
        } else {
            self.open_find(window, cx);
        }
    }

    /// Open the search bar, or focus it if it is open.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("common-search-chat")));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.find_changed(cx),
            // Enter goes back in time, like the up arrow; Shift+Enter forward.
            InputEvent::PressEnter { .. } => {
                let older = !window.modifiers().shift;
                this.step_find(older, cx);
            }
            _ => {}
        })
        .detach();
        input.update(cx, |input, cx| input.focus(window, cx));
        self.calendar = None;
        self.thread_list = None;
        self.find =
            Some(FindBar { input, query: String::new(), hits: Vec::new(), current: None, loading: false, _task: None });
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.sync_found(cx);
            self.focus_composer(window, cx);
            cx.notify();
        }
    }

    /// Mark the search's matches in the messages, or no longer.
    fn sync_found(&self, cx: &mut Context<Self>) {
        let found = self.find.as_ref().filter(|find| !find.hits.is_empty()).map(|find| {
            let hits = find.hits.iter().map(|hit| hit.event_id.clone()).collect();
            (hits, work_chat_core::search::query_words(&find.query))
        });
        self.timeline.update(cx, |timeline, cx| timeline.set_found(found, cx));
    }

    fn find_changed(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value().trim().to_owned();
        if query == find.query {
            return;
        }
        find.query = query.clone();
        if query.is_empty() {
            find.hits.clear();
            find.current = None;
            find.loading = false;
            find._task = None;
            self.sync_found(cx);
            cx.notify();
            return;
        }
        find.loading = true;
        let session = self.session.clone();
        let room_id = self.room.id.clone();
        find._task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIND_DEBOUNCE).await;
            let Ok(task) = this.update(cx, |_, cx| {
                let query = query.clone();
                runtime::spawn(cx, async move { session.search_messages(&query, Some(&room_id), FIND_LIMIT).await })
            }) else {
                return;
            };
            let hits = task.await.flatten().unwrap_or_else(|error| {
                tracing::warn!("search in chat failed: {error:#}");
                Vec::new()
            });
            this.update(cx, |this, cx| {
                let Some(find) = &mut this.find else { return };
                if find.query != query {
                    return;
                }
                find.loading = false;
                find.hits = hits;
                find.current = (!find.hits.is_empty()).then_some(0);
                this.sync_found(cx);
                this.show_find_match(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Move to the next older (or newer) match.
    fn step_find(&mut self, older: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let Some(current) = find.current else { return };
        let next = if older { (current + 1 < find.hits.len()).then_some(current + 1) } else { current.checked_sub(1) };
        if let Some(next) = next {
            find.current = Some(next);
            self.show_find_match(cx);
            cx.notify();
        }
    }

    fn show_find_match(&mut self, cx: &mut Context<Self>) {
        let Some(hit) = self.find.as_ref().and_then(|find| find.hits.get(find.current?)).cloned() else { return };
        self.reveal(hit.event_id, hit.thread_root, cx);
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let find = self.find.as_ref()?;
        let (position, count) = (find.current.map_or(0, |ix| ix + 1), find.hits.len());
        let status: SharedString = match (find.loading, find.current) {
            (true, _) => t!("chat-find-searching").into(),
            (false, Some(_)) if count >= FIND_LIMIT => {
                t!("chat-find-position-more", index = position, count = count).into()
            }
            (false, Some(_)) => t!("chat-find-position", index = position, count = count).into(),
            (false, None) if find.query.is_empty() => "".into(),
            (false, None) => t!("chat-find-none").into(),
        };
        let can_older = find.current.is_some_and(|ix| ix + 1 < find.hits.len());
        let can_newer = find.current.is_some_and(|ix| ix > 0);
        Some(
            h_flex()
                .id("find-in-chat")
                .h(px(44.))
                .flex_none()
                .px_3()
                .gap_2()
                .map(theme::top_bar)
                // Before the field handles them: Escape closes the search,
                // the arrows step through the matches.
                .capture_action(cx.listener(|this, _: &InputEscape, window, cx| {
                    this.close_find(window, cx);
                    cx.stop_propagation();
                }))
                .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                    this.step_find(true, cx);
                    cx.stop_propagation();
                }))
                .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                    this.step_find(false, cx);
                    cx.stop_propagation();
                }))
                .child(Icon::new(Lucide::Search).text_color(theme::text_muted()))
                .child(div().flex_1().child(Input::new(&find.input).appearance(false).cleanable(true)))
                .child(ui::muted(status))
                .child(
                    ui::icon_button("find-older", Lucide::ChevronUp, t!("chat-find-older"))
                        .small()
                        .disabled(!can_older)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
                )
                .child(
                    ui::icon_button("find-newer", Lucide::ChevronDown, t!("chat-find-newer"))
                        .small()
                        .disabled(!can_newer)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
                )
                .child(
                    ui::icon_button("find-close", Lucide::X, t!("chat-find-close"))
                        .small()
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                ),
        )
    }

    /// Opens the calendar, in place of the thread list, or closes it.
    fn toggle_calendar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::calendar::{CalendarEvent, CalendarState, Date};
        if self.calendar.take().is_some() {
            cx.notify();
            return;
        }
        self.thread_list = None;
        let calendar = cx.new(|cx| CalendarState::new(window, cx));
        cx.subscribe(&calendar, |this, _, CalendarEvent::Selected(date), cx| {
            let Date::Single(Some(date)) = date else { return };
            this.calendar = None;
            let Some(midnight) =
                chrono::NaiveDate::from_ymd_opt(i32::from(date.year()), date.month() as u32, date.day() as u32)
                    .and_then(|day| day.and_hms_opt(0, 0, 0))
                    .and_then(|start| start.and_local_timezone(chrono::Local).earliest())
            else {
                return;
            };
            let timestamp = u64::try_from(midnight.timestamp_millis()).unwrap_or_default();
            this.timeline.update(cx, |timeline, cx| timeline.jump_to_date(timestamp, cx));
            cx.notify();
        })
        .detach();
        self.calendar = Some(calendar);
        cx.notify();
    }

    fn calendar_panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let calendar = self.calendar.clone()?;
        Some(
            v_flex()
                .id("jump-to-date")
                .p_3()
                .gap_2()
                .map(theme::card)
                .occlude()
                .child(panel_header(
                    t!("common-jump-to-date"),
                    ui::close_button("jump-close").on_click(cx.listener(|this, _, _, cx| {
                        this.calendar = None;
                        cx.notify();
                    })),
                ))
                .child(gpui_component::calendar::Calendar::new(&calendar)),
        )
    }

    fn show_edit_history(&mut self, event_id: OwnedEventId, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let room_id = self.room.id.clone();
        // Owned by the dialog: closing it (or opening another message's
        // history) cancels this load.
        let load =
            runtime::run(cx, async move { session.edit_history(&room_id, &event_id).await }, |this, result, cx| {
                let Some(history) = &mut this.edit_history else { return };
                history.loading = false;
                match result {
                    Ok(versions) => history.versions = versions,
                    Err(error) => history.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            });
        self.edit_history = Some(EditHistory { versions: Vec::new(), loading: true, error: None, _task: load });
        cx.notify();
    }

    fn edit_history_dialog(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let history = self.edit_history.as_ref()?;
        let last = history.versions.len().saturating_sub(1);
        let rows: Vec<gpui::AnyElement> = history
            .versions
            .iter()
            .enumerate()
            .rev()
            .map(|(ix, version)| {
                let label = match ix {
                    0 => t!("chat-edit-original"),
                    ix if ix == last => t!("chat-edit-current"),
                    ix => t!("chat-edit-number", number = ix),
                };
                v_flex()
                    .gap_1()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme::divider())
                    .child(
                        h_flex()
                            .gap_2()
                            .child(ui::caption(label).font_weight(FontWeight::SEMIBOLD))
                            .child(ui::caption(format::day_time(version.timestamp))),
                    )
                    .child(div().text_body().child(version.text.clone()))
                    .into_any_element()
            })
            .collect();
        Some(
            Modal::new(
                "edit-history",
                modal::call(cx, |this, _, cx| {
                    this.edit_history = None;
                    cx.notify();
                }),
            )
            .title(t!("common-edit-history"))
            .width(px(460.))
            .max_height(px(560.))
            .list(
                v_flex()
                    .border_t_1()
                    .border_color(theme::divider())
                    .children(rows)
                    .when(history.loading, |this| this.child(ui::spinner_row()))
                    .when_some(history.error.clone(), |this, error| this.child(ui::error(error).p_4())),
            ),
        )
    }

    /// Ask before ringing: starting a call notifies everyone in the chat.
    fn confirm_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let (title, description) = if self.room.is_direct {
            (t!("chat-call-direct-title", name = self.room.name.as_str()), t!("chat-call-direct-description"))
        } else {
            (t!("chat-call-group-title", name = self.room.name.as_str()), t!("chat-call-group-description"))
        };
        super::confirm(window, cx, view, title, description, t!("common-call"), false, |_, _, cx| {
            cx.emit(ChatEvent::Call(work_chat_core::call::CallIntent::Start))
        });
    }

    /// Ask before telling the chat where the user is.
    fn confirm_live_share(&mut self, duration: Duration, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let room_id = self.room.id.clone();
        super::confirm(
            window,
            cx,
            self.live_shares.downgrade(),
            t!("chat-live-share-title", duration = label),
            t!("chat-live-share-description"),
            t!("chat-live-share"),
            false,
            move |shares, _, cx| shares.start(room_id.clone(), duration, cx),
        );
    }

    fn live_share_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let until = self.live_shares.read(cx).sharing_until(&self.room.id)?;
        Some(
            ui::banner("live-share-bar")
                .leading(Icon::new(Lucide::MapPin).text_color(theme::link()))
                .title(div().text_small().child(t!("chat-live-sharing-until", time = format::time(until))))
                .child(Button::new("stop-live-share").small().danger().label(t!("chat-live-stop")).on_click(
                    cx.listener(|this, _, _, cx| {
                        let room_id = this.room.id.clone();
                        this.live_shares.update(cx, |shares, cx| shares.stop(&room_id, cx));
                    }),
                )),
        )
    }

    /// Someone asks to join: let them in or turn them away, one at a time.
    fn join_request_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let request = self.join_requests.iter().find(|r| !self.answering.contains(&r.user_id))?.clone();
        let others = self.join_requests.len().saturating_sub(1 + self.answering.len());
        // (`answering` only holds people still in the list.)
        let title = t!("chat-join-request", name = request.name.as_str(), others = others);
        let detail = request.reason.clone().unwrap_or_else(|| request.user_id.to_string());
        let (decline_id, admit_id) = (request.user_id.clone(), request.user_id.clone());
        let decline = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.answer_request(decline_id.clone(), false, window, cx)
        });
        let admit = cx
            .listener(move |this, _: &ClickEvent, window, cx| this.answer_request(admit_id.clone(), true, window, cx));
        Some(
            ui::banner("join-request-bar")
                .py_1p5()
                .leading(avatar(request.user_id.as_str(), &request.name, request.avatar.as_ref(), px(32.), cx))
                .title(div().text_small().font_weight(FontWeight::MEDIUM).child(title))
                .detail(div().text_caption().child(detail))
                .child(Button::new("request-decline").ghost().small().label(t!("common-decline")).on_click(decline))
                .child(Button::new("request-admit").primary().small().label(t!("chat-join-admit")).on_click(admit)),
        )
    }

    /// Warns that someone's identity changed: their messages may come from
    /// another person. Verifying is offered first; accepting trusts the new
    /// identity without checking.
    fn identity_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let warning = self.identity_warnings.first()?.clone();
        let more = self.identity_warnings.len() - 1;
        let text = if warning.was_verified {
            t!("chat-identity-changed-verified", name = warning.name.as_str(), more = more)
        } else {
            t!("chat-identity-changed", name = warning.name.as_str(), more = more)
        };
        let verify_id = warning.user_id.clone();
        let accept_id = warning.user_id.clone();
        Some(
            // In the bar under the chat, on its colour: only its edge is set.
            ListItem::new("identity-warning")
                .wrap()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(theme::divider())
                .leading(Icon::new(Lucide::ShieldAlert).size(px(20.)).text_color(theme::danger()))
                .title(div().text_small().child(text))
                .child(
                    Button::new("identity-verify")
                        .primary()
                        .small()
                        .label(t!("common-verify"))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::VerifyUser(verify_id.clone())))),
                )
                .child(
                    Button::new("identity-accept")
                        .ghost()
                        .small()
                        .label(if warning.was_verified { t!("chat-identity-withdraw") } else { t!("common-accept") })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let session = this.session.clone();
                            let user_id = accept_id.clone();
                            report_failure(async move { session.accept_identity(&user_id).await }, window, cx);
                        })),
                ),
        )
    }

    /// Carry out a message's action, chosen in its menu or by a gesture.
    fn message_action(&mut self, action: MessageAction, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let event = &target.event;
        match (action, event.event_id.clone()) {
            (MessageAction::Reply | MessageAction::ReplyInThread, Some(_)) => {
                self.composer.update(cx, |composer, cx| composer.reply(action, target.clone(), window, cx));
            }
            (MessageAction::Edit, _) => {
                self.composer.update(cx, |composer, cx| composer.edit(target.clone(), window, cx));
            }
            (MessageAction::Copy, _) => {
                if let Some(text) = event.text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                }
            }
            (MessageAction::Forward, Some(event_id)) => {
                cx.emit(ChatEvent::Forward { event_id, thread: target.thread.clone() })
            }
            (MessageAction::CopyLink, Some(event_id)) => {
                let link = format!("https://matrix.to/#/{}/{event_id}", self.room.id);
                cx.write_to_clipboard(ClipboardItem::new_string(link));
            }
            (MessageAction::Delete, _) => self.confirm_delete(target, window, cx),
            (MessageAction::EndPoll, _) => self.confirm_end_poll(target, window, cx),
            (MessageAction::Report, Some(event_id)) => cx.emit(ChatEvent::Report(event_id)),
            (MessageAction::Pin | MessageAction::Unpin, Some(event_id)) => {
                let (session, room_id) = (self.session.clone(), self.room.id.clone());
                let pin = action == MessageAction::Pin;
                let set = async move { session.set_message_pinned(&room_id, &event_id, pin).await };
                report_failure(set, window, cx);
            }
            (MessageAction::History, Some(event_id)) => self.show_edit_history(event_id, cx),
            (MessageAction::CopyMedia | MessageAction::SaveMedia, _) => {
                let (EventBody::Image(item) | EventBody::Video(item)) = &event.body else { return };
                match action {
                    MessageAction::CopyMedia => {
                        self.copy_media(item.clone(), matches!(event.body, EventBody::Video(_)), window, cx)
                    }
                    _ => self.save_media(item.clone(), window, cx),
                }
            }
            (MessageAction::Retry | MessageAction::Discard, _) => {
                let Some(timeline) = self.timeline.read(cx).timeline_for(target.thread.as_ref()) else { return };
                let item = target.event.item_id.clone();
                let send = async move {
                    match action {
                        MessageAction::Retry => timeline.retry_send(&item).await,
                        _ => timeline.discard_unsent(&item).await,
                    }
                };
                report_failure(send, window, cx);
            }
            // The rest act on a message the server has.
            _ => return,
        }
        cx.notify();
    }

    /// Whether the other person of a direct chat is around, asked now and
    /// then while the chat is open; stops with it.
    fn watch_presence(session: Session, partner: OwnedUserId, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let (session, partner) = (session.clone(), partner.clone());
                let lookup = cx.update(|cx| runtime::spawn(cx, async move { session.presence(&partner).await }));
                let Ok(presence) = lookup.await else { break };
                if this
                    .update(cx, |this, cx| {
                        if this.presence != presence {
                            this.presence = presence;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(Duration::from_mins(1)).await;
            }
        })
    }

    /// The chat's latest details from the chat list. A chat just created
    /// gets its name and photo only once the server has told about the
    /// people in it, and a direct chat may be marked as one only then.
    pub fn set_room(&mut self, room: RoomEntry, cx: &mut Context<Self>) {
        if room == self.room {
            return;
        }
        if let Some(partner) = room.direct_target.clone().filter(|_| self._presence_task.is_none()) {
            self._presence_task = Some(Self::watch_presence(self.session.clone(), partner, cx));
        }
        let is_direct = room.is_direct;
        self.timeline.update(cx, |timeline, cx| timeline.set_direct(is_direct, cx));
        self.composer.update(cx, |composer, cx| composer.set_room(room.clone(), cx));
        self.room = room;
        cx.notify();
    }

    pub fn set_back(&mut self, back: bool, cx: &mut Context<Self>) {
        if self.back != back {
            self.back = back;
            cx.notify();
        }
    }

    fn confirm_delete(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let (title, text) = (t!("chat-delete-confirm-title"), t!("chat-delete-confirm-description"));
        super::confirm(window, cx, view, title, text, t!("common-delete"), true, move |this, window, cx| {
            let Some(timeline) = this.timeline.read(cx).timeline_for(target.thread.as_ref()) else { return };
            let item = target.event.item_id.clone();
            report_failure(async move { timeline.redact(&item).await }, window, cx);
        });
    }

    fn confirm_end_poll(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let (title, text) = (t!("chat-end-poll-confirm-title"), t!("chat-end-poll-confirm-description"));
        super::confirm(window, cx, view, title, text, t!("common-end-poll"), false, move |this, window, cx| {
            let Some(timeline) = this.timeline.read(cx).timeline_for(target.thread.as_ref()) else { return };
            let Some(poll) = target.event.event_id.clone() else { return };
            report_failure(async move { timeline.end_poll(&poll).await }, window, cx);
        });
    }

    /// Copy a picture or video, decrypted into the private folder first.
    fn copy_media(&mut self, item: MediaItem, video: bool, window: &mut Window, cx: &mut Context<Self>) {
        tracing::info!(target: work_chat_core::activity::TARGET, "copy a {}", if video { "video" } else { "picture" });
        let session = self.session.clone();
        let decrypted = runtime::spawn(cx, async move { session.decrypt_media_to_private_file(&item.media).await });
        cx.spawn_in(window, async move |_, cx| {
            let path = decrypted.await.flatten();
            cx.update(|window, cx| {
                let copied = path.and_then(|path| crate::clipboard::copy_media_file(&path, video, cx));
                window.push_notification(outcome(copied, t!("message-media-copied"), "copy a picture or video"), cx);
            })
            .ok();
        })
        .detach();
    }

    /// Save a picture or video where the user picks in the system's save
    /// dialog, which opens in the downloads folder.
    fn save_media(&mut self, item: MediaItem, window: &mut Window, cx: &mut Context<Self>) {
        let folder = crate::settings::get(cx).downloads_folder();
        let picked = cx.prompt_for_new_path(&folder, Some(&work_chat_core::media::download_name(&item.filename)));
        let session = self.session.clone();
        cx.spawn_in(window, async move |_, cx| {
            let Some(path) = picked.await.ok().and_then(Result::ok).flatten() else { return };
            tracing::info!(target: work_chat_core::activity::TARGET, "save a picture or video");
            let save = async move { session.save_media(&item.media, &path).await };
            let Ok(saved) = cx.update(|_, cx| runtime::spawn(cx, save)) else { return };
            let notification = outcome(saved.await.flatten(), t!("message-media-saved"), "save a picture or video");
            cx.update(|window, cx| window.push_notification(notification, cx)).ok();
        })
        .detach();
    }

    /// The chat is being closed: what was read stays read next time (the
    /// "unread messages" line moves), and we stop typing.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.leave(cx));
        self.timeline.update(cx, |timeline, cx| timeline.leave(cx));
    }

    pub(super) fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.focus(window, cx));
    }

    /// What is typed but not sent, kept when switching chats.
    pub fn draft(&self, cx: &App) -> String {
        self.composer.read(cx).draft(cx)
    }

    pub fn set_draft(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| composer.set_draft(text, window, cx));
    }

    /// Where the chat is scrolled to, or nothing when it shows its end.
    pub fn scroll_spot(&self, cx: &App) -> Option<ScrollSpot> {
        self.timeline.read(cx).scroll_spot(cx)
    }

    /// Scroll back to `spot` once its part is loaded, unless a message came
    /// in since: then the chat stays at its end.
    pub fn restore(&mut self, spot: ScrollSpot, cx: &mut Context<Self>) {
        self.timeline.update(cx, |timeline, cx| timeline.restore(spot, cx));
    }

    /// Scroll to a message (expanding its thread), loading older history
    /// until it shows up.
    pub fn reveal(&mut self, event_id: OwnedEventId, thread_root: Option<OwnedEventId>, cx: &mut Context<Self>) {
        self.timeline.update(cx, |timeline, cx| timeline.reveal(event_id, thread_root, cx));
    }

    /// Send a copy of a message to another chat.
    pub fn forward(
        &self,
        event_id: OwnedEventId,
        thread: Option<OwnedEventId>,
        to: OwnedRoomId,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<anyhow::Result<()>>> {
        self.timeline.update(cx, |timeline, cx| timeline.forward(event_id, thread, to, cx))
    }

    /// Every loaded photo and video, oldest first; replies of expanded
    /// threads follow their root.
    pub fn media_gallery(&self, cx: &App) -> Vec<GalleryItem> {
        self.timeline.read(cx).media_gallery()
    }

    /// The header's menu in a narrow window: jump to a date, the threads.
    fn more_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let button = ui::icon_button("chat-more", Lucide::Ellipsis, t!("chat-more"))
            .selected(self.calendar.is_some() || self.thread_list.is_some());
        super::float::dropdown("chat-more-menu", button, false, move |menu, _, _| {
            let (calendar, threads) = (view.clone(), view.clone());
            menu.item(PopupMenuItem::new(t!("chat-menu-jump-to-date")).icon(Lucide::CalendarDays).on_click(
                move |_, window, cx| {
                    calendar.update(cx, |this, cx| this.toggle_calendar(window, cx)).ok();
                },
            ))
            .item(PopupMenuItem::new(t!("common-threads")).icon(Lucide::MessagesSquare).on_click(
                move |_, _, cx| {
                    threads.update(cx, |this, cx| this.toggle_thread_list(cx)).ok();
                },
            ))
        })
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let typing = match self.typing.as_slice() {
            [] => None,
            [_] if self.room.is_direct => Some(t!("chat-typing-direct")),
            [one] => Some(t!("chat-typing-one", name = one.as_str())),
            [one, two] => Some(t!("chat-typing-two", first = one.as_str(), second = two.as_str())),
            [one, rest @ ..] => Some(t!("chat-typing-many", name = one.as_str(), others = rest.len())),
        };
        let subtitle: SharedString = match typing.clone() {
            Some(text) => text.into(),
            None if self.room.is_direct => match self.presence {
                Some(work_chat_core::people::Presence::Online) => t!("chat-online").into(),
                Some(work_chat_core::people::Presence::Away) => t!("chat-away").into(),
                Some(work_chat_core::people::Presence::LastSeen(secs)) => last_seen(secs).into(),
                None => t!("chat-direct").into(),
            },
            None => {
                let members = match self.room.members {
                    0 => t!("chat-group"),
                    n => format::members(n),
                };
                if self.room.is_encrypted {
                    members.into()
                } else {
                    t!("chat-members-not-encrypted", members = members).into()
                }
            }
        };
        ui::header_bar()
            .id("chat-header")
            .px_4()
            .gap_3()
            .bg(theme::panel_bg())
            .cursor_pointer()
            .when(self.back, |this| {
                this.pl_2().child(super::layout::back_button("chat-back").on_click(cx.listener(|_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(ChatEvent::Back);
                })))
            })
            .child(avatar(self.room.id.as_str(), &self.room.name, self.room.avatar.as_ref(), px(40.), cx))
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(super::name::room(&self.room, theme::text_muted())),
                            )
                            .when(self.room.is_encrypted, |this| {
                                this.child(
                                    div()
                                        .id("e2e-lock")
                                        .flex_none()
                                        .text_color(theme::text_muted())
                                        .child(Icon::new(Lucide::Lock).size(px(13.)))
                                        .on_hover(super::float::tip(t!("common-encrypted"))),
                                )
                            }),
                    )
                    .child({
                        let line = div()
                            .text_small()
                            .truncate()
                            .text_color(if typing.is_some() { theme::link() } else { theme::text_muted() })
                            .child(subtitle);
                        // Someone typing breathes, so it reads as live.
                        if typing.is_some() {
                            motion::pulse("typing", line).into_any_element()
                        } else {
                            line.into_any_element()
                        }
                    }),
            )
            .child(div().flex_1())
            .when(CallsAvailable::now(cx) && !self.room.is_space, |this| {
                this.child(ui::icon_button("start-call", Lucide::Phone, t!("common-call")).on_click(cx.listener(
                    |this, _, window, cx| {
                        cx.stop_propagation();
                        this.confirm_call(window, cx);
                    },
                )))
            })
            .child(
                ui::icon_button("open-find", Lucide::Search, t!("common-search-chat"))
                    .selected(self.find.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.toggle_find(window, cx);
                    })),
            )
            // Alone in a narrow window, the rarer two wait in a menu, so the
            // chat's name has room.
            .map(|this| {
                if self.back {
                    return this.child(self.more_menu(cx));
                }
                this.child(
                    ui::icon_button("open-calendar", Lucide::CalendarDays, t!("common-jump-to-date"))
                        .selected(self.calendar.is_some())
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.toggle_calendar(window, cx);
                        })),
                )
                .child(
                    ui::icon_button("open-thread-list", Lucide::MessagesSquare, t!("common-threads"))
                        .selected(self.thread_list.is_some())
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_thread_list(cx);
                        })),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| this.header_press = Some(window.bounds().origin)),
            )
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                let pressed_at = this.header_press.take();
                let window_moved = pressed_at.is_some_and(|origin| origin != window.bounds().origin);
                if event.standard_click() && !window_moved {
                    cx.emit(ChatEvent::OpenRoomInfo);
                }
            }))
    }
}

/// Run `future` and show a notification if it fails.
pub(super) fn report_failure<T: 'static>(
    future: impl Future<Output = anyhow::Result<()>> + Send + 'static,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    let task = runtime::spawn(cx, future);
    cx.spawn_in(window, async move |_, cx| {
        if let Err(error) = task.await.flatten() {
            cx.update(|window, cx| {
                window.push_notification(Notification::error(format!("{error:#}")), cx);
            })
            .ok();
        }
    })
    .detach();
}

/// `done` as news, or the error, which is logged as failing to do `what`.
fn outcome(result: anyhow::Result<()>, done: String, what: &str) -> Notification {
    match result {
        Ok(()) => Notification::info(done),
        Err(error) => {
            tracing::warn!("could not {what}: {error:#}");
            Notification::error(format!("{error:#}"))
        }
    }
}

/// "last seen 5 minutes ago", roughly.
fn last_seen(secs: u64) -> String {
    match secs {
        0..60 => t!("chat-last-seen-now"),
        60..3600 => t!("chat-last-seen-minutes", minutes = { secs / 60 }),
        3600..86_400 => t!("chat-last-seen-hours", hours = { secs / 3600 }),
        _ => match secs / 86_400 {
            1 => t!("chat-last-seen-yesterday"),
            days if days < 7 => t!("chat-last-seen-days", days = days),
            _ => t!("chat-last-seen-long-ago"),
        },
    }
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let history = self.edit_history_dialog(cx);
        let full = || StyleRefinement::default().size_full();
        // The dialogs sit outside the chat, so Escape, arrows or paste in a
        // dialog never reach the composer or the search.
        let chat = v_flex()
            .size_full()
            .relative()
            .bg(theme::chat_bg())
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let paths = paths.paths().to_vec();
                this.composer.update(cx, |composer, cx| composer.drop_paths(paths, window, cx));
            }))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(theme::hover()))
            .child(self.header(cx))
            .children(self.find_bar(cx).map(|bar| motion::rise_in("find-bar", div().child(bar))))
            .children(self.live_share_bar(cx))
            .children(self.pinned_bar(cx))
            .children(self.join_request_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(self.timeline.clone().cached(full()))
                    // Over the timeline's top right corner.
                    .children(self.thread_list_panel(cx).map(|panel| {
                        motion::fade_in("thread-list", motion::QUICK, div().absolute().top_2().right_2().child(panel))
                    }))
                    .children(self.calendar_panel(cx).map(|panel| {
                        motion::fade_in("calendar", motion::QUICK, div().absolute().top_2().right_2().child(panel))
                    })),
            )
            // A panel as the header is, set off from the timeline.
            .child(
                v_flex()
                    .flex_none()
                    .map(theme::bottom_bar)
                    .children(self.identity_banner(cx))
                    .child(self.composer.clone()),
            );
        div().size_full().relative().child(chat).children(history).children(self.poll_dialog.clone())
    }
}
