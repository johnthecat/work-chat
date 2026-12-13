//! One open room: header, timeline (with threads expanded inline under their
//! root message) and composer.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, ClickEvent, ClipboardEntry, ClipboardItem, Context,
    DispatchPhase, ElementId, Entity, EventEmitter, ExternalPaths, FontWeight, Image, ImageSource,
    InteractiveElement as _, IntoElement, ListOffset, MouseButton, ObjectFit, ParentElement as _, PathPromptOptions,
    Pixels, Point, Render, ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement as _, StyleRefinement,
    Styled as _, StyledImage as _, Task, TouchPhase, Window, canvas, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{
        Enter as InputEnter, Escape as InputEscape, IndentInline, InlineToken, InlineTokenContext, Input, InputEvent,
        InputState, MoveDown, MoveUp, Paste, Textarea, TextareaState,
    },
    menu::PopupMenuItem,
    message_scroller::{MessageScroller, MessageScrollerState},
    notification::Notification,
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    OwnedEventId, OwnedRoomId, OwnedUserId, Session, Vector, VectorDiff,
    links::Permalink,
    people::Person,
    pins::PinnedMessage,
    rooms::RoomEntry,
    search::MessageHit,
    timeline::{EventBody, EventEntry, ItemId, MediaItem, Mention, RoomTimeline, TimelineEntry, Upload},
};

use super::swipe::{Moved, Swipe, Toward};
use super::{
    avatar::avatar,
    message,
    modal::{self, Modal},
    viewer::GalleryItem,
};
use crate::theme::TextScale as _;
use crate::{format, motion, runtime, theme};

/// A file waiting in the composer until the message is sent.
struct Attachment {
    upload: Upload,
    name: SharedString,
    size: u64,
    preview: Option<ImageSource>,
}

const IMAGE_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "heic"];

/// What the chat asks the main view to show.
pub enum ChatEvent {
    OpenUser(OwnedUserId),
    OpenRoomInfo,
    OpenMedia {
        item: MediaItem,
        is_video: bool,
    },
    OpenFile(MediaItem),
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
}

/// The versions of an edited message, shown over the chat.
struct EditHistory {
    versions: Vec<work_chat_core::threads::MessageVersion>,
    loading: bool,
    error: Option<SharedString>,
    _task: Task<()>,
}

/// What the composer's text will become.
enum Compose {
    Message,
    Reply {
        event_id: OwnedEventId,
        name: String,
        text: String,
    },
    /// `draft`: what was typed before the edit began, put back after it.
    Edit {
        thread: Option<OwnedEventId>,
        item: ItemId,
        text: String,
        draft: String,
    },
    /// `reply_to`: the message in the thread being answered, quoted; none
    /// for a reply to the thread as a whole.
    ThreadReply {
        root: OwnedEventId,
        reply_to: Option<OwnedEventId>,
        name: String,
        text: String,
    },
}

/// An expanded thread: its replies, shown under the root message.
struct ThreadState {
    timeline: Option<Arc<RoomTimeline>>,
    items: Vector<TimelineEntry>,
    loading: bool,
    _task: Task<()>,
}

/// A thin bar filled to `fraction` (0 to 1), taking the width left.
fn progress_bar(fraction: f32) -> gpui::Div {
    div()
        .flex_1()
        .h(px(4.))
        .rounded_full()
        .bg(theme::divider())
        .child(div().h_full().rounded_full().bg(theme::link()).w(gpui::relative(fraction)))
}

/// Where a message being sent goes, and its place in the chat's send order.
struct SendRoute {
    /// The send before this one, which goes first.
    previous: Option<tokio::sync::oneshot::Receiver<()>>,
    /// Lets the next send go once this one is dropped.
    _done: tokio::sync::oneshot::Sender<()>,
    main: Option<Arc<RoomTimeline>>,
    thread_root: Option<OwnedEventId>,
    /// The thread's timeline, when it is open.
    thread: Option<Arc<RoomTimeline>>,
    reply_to: Option<OwnedEventId>,
}

impl SendRoute {
    /// Wait for the earlier sends, then the timeline to send to. Keep the
    /// route until the message is sent: the next one waits for that.
    async fn timeline(&mut self) -> anyhow::Result<Arc<RoomTimeline>> {
        if let Some(previous) = self.previous.take() {
            previous.await.ok();
        }
        let main = self.main.take().ok_or_else(|| anyhow::anyhow!("the room is not open"))?;
        Ok(match (self.thread_root.take(), self.thread.take()) {
            (None, _) => main,
            (Some(_), Some(thread)) => thread,
            (Some(root), None) => Arc::new(main.open_thread(root).await?),
        })
    }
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

/// A two-finger swipe to the left on a message, to reply to it, as in
/// Telegram.
struct ReplySwipe {
    target: Target,
    gesture: Swipe,
}

/// How far a message must be pulled for letting go to reply.
pub const SWIPE_REPLY: f32 = 64.;
/// How far the message shows moved for `travel` pixels of pull: with the
/// fingers up to the reply distance, and no further.
fn swipe_shown(travel: f32) -> f32 {
    travel.clamp(0., SWIPE_REPLY)
}

/// What a swiped message is known by. A thread's replies come from the
/// thread's own timeline, whose keys repeat the main timeline's, so they
/// carry their root in front.
pub fn swipe_id(target: &Target) -> String {
    match &target.thread {
        Some(root) => format!("{root}/{}", target.event.key),
        None => target.event.key.clone(),
    }
}

/// What rendering the rows needs that depends on all of them.
#[derive(Default)]
struct RowFacts {
    seen_upto: Option<usize>,
    notice_runs: Rc<Vec<Option<message::NoticeRun>>>,
    unread_line: bool,
}

/// What rendering a row needs besides the row itself.
pub struct RowContext {
    pub items: Vector<TimelineEntry>,
    pub threads: HashMap<OwnedEventId, (Vector<TimelineEntry>, bool)>,
    pub is_direct: bool,
    /// A message just jumped to.
    pub highlight: Option<OwnedEventId>,
    /// The row of the latest message someone else has read; our messages
    /// up to it show as read.
    pub seen_upto: Option<usize>,
    /// Per row, the run of room changes it folds into.
    pub notice_runs: Rc<Vec<Option<message::NoticeRun>>>,
    /// The unread line shows: a message (not just room changes) is under it.
    pub unread_line: bool,
    /// Runs of room changes opened up, by the key of their first event.
    pub expanded_notices: HashSet<String>,
    pub swipe: message::SwipeState,
}

/// How many pages back to look for a message being jumped to.
const REVEAL_PAGES: usize = 50;
/// How many people the mention list offers at once.
const MENTION_CHOICES: usize = 6;

/// An `@name` being typed: where the `@` is (a byte offset) and what
/// follows it.
#[derive(Clone, PartialEq)]
struct MentionQuery {
    start: usize,
    query: String,
}

pub struct ChatView {
    pub room: RoomEntry,
    session: Session,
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
    /// A voice message being recorded.
    recording: Option<Recording>,
    /// The latest send's place in line: the next send waits for it, so
    /// messages go out in the order they were sent even when one needs a
    /// slow step (reading a file, encoding a voice message) first.
    send_turn: Option<tokio::sync::oneshot::Receiver<()>>,
    /// Messages (by key) whose spoilers the user clicked open.
    revealed_spoilers: HashSet<String>,
    /// In a direct chat, whether the other person is around.
    presence: Option<work_chat_core::people::Presence>,
    _presence_task: Option<Task<()>>,
    /// The date picker for jumping back in time, while open.
    calendar: Option<Entity<gpui_component::calendar::CalendarState>>,
    /// A date being jumped to (ms since the epoch), and pages loaded so far.
    pending_date: Option<(u64, usize)>,
    /// Requests being answered.
    answering: HashSet<OwnedUserId>,
    /// When we last told the room we are typing.
    typing_sent: Option<Instant>,
    /// A draft put back into the composer: seeing it is not typing.
    restored_draft: Option<String>,
    /// Where to scroll back to once that part is loaded, and how many
    /// pages were loaded looking for it. Only a chat being opened has one,
    /// and its timeline stays hidden meanwhile, so it never flashes its end.
    pending_restore: Option<(ScrollSpot, usize)>,
    /// The chat was opened to show a message: the timeline stays hidden
    /// until it is shown there (or can't be), so it never flashes its end.
    opening_at_message: bool,
    /// A message to scroll to once it is loaded: (event, thread root).
    pending_reveal: Option<(OwnedEventId, Option<OwnedEventId>, usize)>,
    /// Finding out which thread a message to jump to is in; replaced (and
    /// so cancelled) by the next jump.
    reveal_lookup: Option<Task<()>>,
    highlight: Option<OwnedEventId>,
    /// The room's members, loaded the first time someone types `@`.
    members: Option<Rc<Vec<Person>>>,
    /// People shown by id (who read or reacted to a message), as the room
    /// knows them; loaded as needed.
    people: HashMap<OwnedUserId, Person>,
    people_loading: HashSet<OwnedUserId>,
    members_loading: bool,
    mention_query: Option<MentionQuery>,
    /// The people matching `mention_query`, found when it or the members
    /// change rather than on every redraw: a big room has thousands.
    mention_matches: Vec<Person>,
    /// The highlighted choice in the mention list.
    mention_ix: usize,
    /// People picked from the mention list for the message being typed.
    mentions: Vec<Mention>,
    timeline: Option<Arc<RoomTimeline>>,
    items: Vector<TimelineEntry>,
    threads: HashMap<OwnedEventId, ThreadState>,
    /// Reply counts from the server, by thread root; `None` while asking.
    thread_counts: HashMap<OwnedEventId, Option<u32>>,
    scroller: Entity<MessageScrollerState>,
    /// The date floating over the messages while they scroll.
    sticky_date: StickyDate,
    /// Where the window was when the header was pressed: on macOS the
    /// header doubles as the title bar, and a press that dragged the window
    /// is no click.
    header_press: Option<Point<Pixels>>,
    /// A swipe to reply in progress.
    swipe: Option<ReplySwipe>,
    /// Set when a message in a thread took a gesture's start, so that the
    /// root's row around it, which sees the same event next, leaves it.
    swipe_nested: bool,
    /// The last message let go of, easing back: its key, how far it was
    /// out, and a count that names the animation.
    swipe_back: Option<(String, f32, usize)>,
    swipe_count: usize,
    /// Runs of room changes opened up, by the key of their first event.
    expanded_notices: HashSet<String>,
    /// Facts about the rows for rendering them, worked out once each time
    /// the rows change rather than on every frame.
    rows: RowFacts,
    /// The header has a back button: the chat list doesn't fit beside it.
    back: bool,
    composer: Entity<TextareaState>,
    /// Whether the composer was empty when last seen, to re-render when that flips.
    composer_empty: bool,
    compose: Compose,
    attachments: Vec<Attachment>,
    paginating: bool,
    at_start: bool,
    /// After a failed page of history, scrolling up retries from then on.
    paginate_retry_at: Option<std::time::Instant>,
    error: Option<SharedString>,
    last_read_receipt: Option<Instant>,
    /// A receipt held back by the throttle, sent when it allows.
    read_later: Option<Task<()>>,
    /// Messages count as read only while the window is in front.
    window_active: bool,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<ChatEvent> for ChatView {}

/// The date of the top messages, shown while scrolling, like Telegram.
#[derive(Default)]
struct StickyDate {
    /// Where the list was scrolled to, and how many rows it had, when last
    /// seen: a change of position with no change of rows is a scroll.
    seen: Option<(usize, Pixels, usize)>,
    label: Option<SharedString>,
    /// Counts the fades, so each fade is a new animation.
    fade: Option<usize>,
    fades: usize,
    /// Fades the date out once scrolling stops; replaced on every scroll.
    timer: Option<Task<()>>,
}

/// How long the date stays after scrolling stops, and then fades.
const STICKY_DATE_HOLD: Duration = Duration::from_millis(1000);
const STICKY_DATE_FADE: Duration = Duration::from_millis(300);

/// Messages requested per back-pagination.
const PAGE: u16 = 40;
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
/// How many pages back a jump to a date may load.
const DATE_PAGES: usize = 50;
/// Start loading older messages when the top row is within this many rows.
const PAGINATE_THRESHOLD: usize = 8;
/// At most this many pages of a thread are loaded when it is expanded.
const THREAD_PAGES: usize = 10;

/// Where a chat was scrolled to when it was left.
#[derive(Clone, Debug)]
pub struct ScrollSpot {
    /// The message at the top of the view, or the first one under it.
    anchor: OwnedEventId,
    /// Rows over the anchor in the top of the view (a date, the unread line).
    rows_above: usize,
    /// How far the top row is scrolled out of view.
    offset: Pixels,
    /// The newest message then: a newer one means the chat opens at its end.
    newest: Option<OwnedEventId>,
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
        cx.observe(&crate::playback::Playback::global(cx), |_, _, cx| cx.notify()).detach();
        cx.observe_global::<CallsAvailable>(|_, cx| cx.notify()).detach();
        cx.observe(&crate::link_previews::LinkPreviews::global(cx), |_, _, cx| cx.notify()).detach();
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        // Re-render on scroll, to notice when the top is reached.
        cx.observe(&scroller, |this, _, cx| {
            this.scrolled(cx);
            cx.notify();
        })
        .detach();
        // Re-render when images arrive.
        cx.observe(&crate::media::MediaCache::global(cx), |_, _, cx| cx.notify()).detach();

        let composer = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(1, 10).placeholder("Write a message…").submit_on_enter(true)
        });
        cx.subscribe_in(&composer, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
            InputEvent::Change => {
                this.composer_changed(cx);
                // The send button replaces the microphone once there is text.
                let empty = this.composer.read(cx).value().trim().is_empty();
                if empty != this.composer_empty {
                    this.composer_empty = empty;
                    cx.notify();
                }
            }
            _ => {}
        })
        .detach();
        composer.update(cx, |state, cx| state.focus(window, cx));

        cx.observe_window_activation(window, |this, window, cx| {
            this.window_active = window.is_window_active();
            if this.window_active {
                // Catch up on what arrived while away.
                this.last_read_receipt = None;
                this.mark_read(cx);
            }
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
                cx.notify();
            },
        );
        let (pins_session, pins_room) = (session.clone(), room.id.clone());
        let can_pin_task =
            runtime::run(cx, async move { anyhow::Ok(pins_session.can_pin(&pins_room).await) }, |this, can_pin, cx| {
                if let Ok(can_pin) = can_pin {
                    this.can_pin = can_pin;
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

        let room_id = room.id.clone();
        let open_session = session.clone();
        let open = runtime::spawn(cx, async move {
            let session = open_session;
            let timeline = session.open_timeline(&room_id).await?;
            let (items, feed) = timeline.subscribe().await;
            anyhow::Ok((Arc::new(timeline), items, feed))
        });
        let task = cx.spawn(async move |this, cx| {
            let (timeline, items, mut feed) = match open.await.flatten() {
                Ok(opened) => opened,
                Err(error) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(format!("{error:#}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let ok = this.update(cx, |this, cx| {
                this.scroller.update(cx, |s, cx| s.reset(items.len(), cx));
                this.items = items;
                this.timeline = Some(timeline);
                this.items_changed(cx);
                this.mark_read(cx);
                this.try_reveal(cx);
                cx.notify();
            });
            if ok.is_err() {
                return;
            }
            while let Some(diffs) = feed.next().await {
                let ok = this.update(cx, |this, cx| {
                    for diff in diffs {
                        this.apply(diff, cx);
                    }
                    this.items_changed(cx);
                    this.mark_read(cx);
                    this.try_reveal(cx);
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        });

        Self {
            room,
            session,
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
            recording: None,
            presence: None,
            revealed_spoilers: HashSet::new(),
            send_turn: None,
            _presence_task: presence_task,
            calendar: None,
            pending_date: None,
            answering: HashSet::new(),
            typing_sent: None,
            restored_draft: None,
            pending_restore: None,
            opening_at_message: false,
            pending_reveal: None,
            reveal_lookup: None,
            highlight: None,
            members: None,
            people: HashMap::new(),
            people_loading: HashSet::new(),
            members_loading: false,
            mention_query: None,
            mention_matches: Vec::new(),
            mention_ix: 0,
            mentions: Vec::new(),
            timeline: None,
            items: Vector::new(),
            threads: HashMap::new(),
            thread_counts: HashMap::new(),
            scroller,
            sticky_date: StickyDate::default(),
            header_press: None,
            swipe: None,
            swipe_nested: false,
            swipe_back: None,
            swipe_count: 0,
            expanded_notices: HashSet::new(),
            rows: RowFacts::default(),
            back: false,
            composer,
            composer_empty: true,
            attachments: Vec::new(),
            compose: Compose::Message,
            paginating: false,
            paginate_retry_at: None,
            at_start: false,
            error: None,
            last_read_receipt: None,
            read_later: None,
            window_active: window.is_window_active(),
            _tasks: vec![task, typing_task, identity_task, pins_task, can_pin_task, requests_task],
        }
    }

    /// Apply one change to the items and tell the virtual list which rows moved.
    fn apply(&mut self, diff: VectorDiff<TimelineEntry>, cx: &mut Context<Self>) {
        let len = self.items.len();
        let scroller = self.scroller.clone();
        let splice = |range: std::ops::Range<usize>, count: usize, cx: &mut Context<Self>| {
            scroller.update(cx, |s, cx| {
                s.splice(range, count, cx);
            });
        };
        match &diff {
            VectorDiff::Append { values } => splice(len..len, values.len(), cx),
            VectorDiff::Clear => self.scroller.update(cx, |s, cx| s.reset(0, cx)),
            VectorDiff::PushFront { .. } => splice(0..0, 1, cx),
            VectorDiff::PushBack { .. } => splice(len..len, 1, cx),
            VectorDiff::PopFront => splice(0..1.min(len), 0, cx),
            VectorDiff::PopBack => splice(len.saturating_sub(1)..len, 0, cx),
            VectorDiff::Insert { index, .. } => splice(*index..*index, 1, cx),
            VectorDiff::Set { index, .. } => splice(*index..*index + 1, 1, cx),
            VectorDiff::Remove { index } => splice(*index..*index + 1, 0, cx),
            VectorDiff::Truncate { length } => splice(*length..len, 0, cx),
            VectorDiff::Reset { values } => {
                let n = values.len();
                self.scroller.update(cx, |s, cx| s.reset(n, cx));
            }
        }
        let diff = diff.map(|entry| self.with_known_count(entry));
        diff.apply(&mut self.items);
    }

    /// The rows changed: work out what rendering them needs, and ask for
    /// the reply counts of threads new among them.
    fn items_changed(&mut self, cx: &mut Context<Self>) {
        let items = &self.items;
        self.rows = RowFacts {
            seen_upto: items.iter().rposition(|item| item.as_event().is_some_and(|event| !event.seen_by.is_empty())),
            notice_runs: Rc::new(message::notice_runs(items)),
            unread_line: items
                .iter()
                .skip_while(|item| !matches!(item, TimelineEntry::ReadMarker))
                .any(|item| item.as_event().is_some_and(|event| !event.is_service())),
        };
        if items.iter().any(|item| matches!(item, TimelineEntry::TimelineStart)) {
            self.at_start = true;
        }
        self.request_thread_counts(cx);
    }

    /// The row with the server's reply count when it beats the SDK's.
    fn with_known_count(&self, entry: TimelineEntry) -> TimelineEntry {
        let TimelineEntry::Event(event) = &entry else {
            return entry;
        };
        let known = event.event_id.as_ref().and_then(|id| self.thread_counts.get(id).copied().flatten());
        match (&event.thread, known) {
            (Some(thread), Some(count)) if count > thread.replies => {
                let mut event = EventEntry::clone(event);
                if let Some(thread) = &mut event.thread {
                    thread.replies = count;
                }
                TimelineEntry::Event(Arc::new(event))
            }
            _ => entry,
        }
    }

    /// Ask the server how many replies the loaded threads have, once each.
    fn request_thread_counts(&mut self, cx: &mut Context<Self>) {
        let Some(timeline) = self.timeline.clone() else {
            return;
        };
        let roots: Vec<OwnedEventId> = self
            .items
            .iter()
            .filter_map(TimelineEntry::as_event)
            .filter(|event| event.thread.is_some())
            .filter_map(|event| event.event_id.clone())
            .filter(|id| !self.thread_counts.contains_key(id))
            .collect();
        for root in roots {
            self.thread_counts.insert(root.clone(), None);
            let timeline = timeline.clone();
            let id = root.clone();
            runtime::run(cx, async move { timeline.fetch_thread_count(&id).await }, move |this, result, cx| {
                let count = result.unwrap_or_else(|error| {
                    tracing::debug!("could not fetch a thread's reply count: {error:#}");
                    None
                });
                this.thread_counts.insert(root.clone(), count);
                let Some(ix) = this.row_of(&root) else { return };
                let patched = this.with_known_count(this.items[ix].clone());
                this.items.set(ix, patched);
                this.remeasure_row(ix, cx);
            })
            .detach();
        }
    }

    /// The list moved: show the date of its top row, and fade it out once
    /// scrolling stops. New rows shifting the list don't count.
    fn scrolled(&mut self, cx: &mut Context<Self>) {
        let top = self.scroller.read(cx).logical_scroll_top();
        let now = (top.item_ix, top.offset_in_item, self.items.len());
        let before = self.sticky_date.seen.replace(now);
        if before.is_none_or(|(ix, offset, len)| len != now.2 || (ix, offset) == (now.0, now.1)) {
            return;
        }
        let day = self.items.iter().skip(top.item_ix).find_map(|item| match item {
            TimelineEntry::DateDivider { timestamp } => Some(*timestamp),
            TimelineEntry::Event(event) => Some(event.timestamp),
            _ => None,
        });
        let Some(day) = day else { return };
        self.sticky_date.label = Some(format::day(day).into());
        self.sticky_date.fade = None;
        self.sticky_date.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STICKY_DATE_HOLD).await;
            this.update(cx, |this, cx| {
                this.sticky_date.fades += 1;
                this.sticky_date.fade = Some(this.sticky_date.fades);
                cx.notify();
            })
            .ok();
            cx.background_executor().timer(STICKY_DATE_FADE).await;
            this.update(cx, |this, cx| {
                this.sticky_date.label = None;
                this.sticky_date.fade = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Back to the newest message, once scrolled up. It takes the whole click,
    /// so a link under it never opens.
    fn jump_to_latest(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.timeline.is_none() || !self.scroller.read(cx).is_scrolled_up() {
            return None;
        }
        let button = div()
            .id("jump-to-latest")
            .absolute()
            .right_4()
            .bottom_4()
            .size(px(42.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::panel_bg())
            .border_1()
            .border_color(theme::divider())
            .shadow_md()
            .text_color(theme::text_muted())
            .hover(|this| this.text_color(theme::text()).bg(theme::hover()))
            .cursor_pointer()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(Icon::new(Lucide::ArrowDown))
            .on_hover(super::float::tip("Latest messages"))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
            }));
        Some(motion::fade_in("jump-to-latest-in", motion::QUICK, button).into_any_element())
    }

    fn sticky_date(&self) -> Option<AnyElement> {
        let label = self.sticky_date.label.clone()?;
        let pill = div().absolute().top_2().left_0().right_0().flex().justify_center().child(
            div()
                .id("sticky-date-pill")
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .px_3()
                .py(px(4.))
                .rounded_xl()
                .bg(theme::pill_bg())
                .shadow_md()
                .text_small()
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        );
        Some(match self.sticky_date.fade {
            Some(fade) => pill
                .with_animation(
                    ElementId::NamedInteger("sticky-date-fade".into(), fade as u64),
                    Animation::new(STICKY_DATE_FADE),
                    |pill, delta| pill.opacity(1. - delta),
                )
                .into_any_element(),
            None => motion::fade_in("sticky-date-in", motion::QUICK, pill).into_any_element(),
        })
    }

    fn maybe_paginate(&mut self, cx: &mut Context<Self>) {
        if self.paginating || self.at_start {
            return;
        }
        if self.paginate_retry_at.is_some_and(|at| std::time::Instant::now() < at) {
            return;
        }
        let top = self.scroller.read(cx).logical_scroll_top().item_ix;
        if top > PAGINATE_THRESHOLD && self.items.len() > PAGINATE_THRESHOLD {
            return;
        }
        self.paginate(cx);
    }

    /// Load one page of older messages; a jump waiting for older messages
    /// then goes on, whoever asked for the page. A failure (often just the
    /// network) doesn't count as reaching the start: scrolling up tries
    /// again a little later.
    fn paginate(&mut self, cx: &mut Context<Self>) {
        let Some(timeline) = self.timeline.clone() else { return };
        self.paginating = true;
        let task = runtime::spawn(cx, async move { timeline.paginate_backwards(PAGE).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.flatten();
            // Give the list a frame to lay out the new rows before checking again.
            cx.background_executor().timer(Duration::from_millis(100)).await;
            this.update(cx, |this, cx| {
                this.paginating = false;
                let ok = match result {
                    Ok(reached_start) => {
                        this.at_start = reached_start;
                        this.paginate_retry_at = None;
                        true
                    }
                    Err(error) => {
                        tracing::warn!("pagination failed: {error:#}");
                        this.paginate_retry_at = Some(std::time::Instant::now() + Duration::from_secs(5));
                        false
                    }
                };
                if this.pending_reveal.is_some() || this.pending_date.is_some() || this.pending_restore.is_some() {
                    this.continue_reveal(ok, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// After a page loaded for a jump (to a message, a date, or where the
    /// chat was left): keep going, or give up on the jump if loading failed.
    fn continue_reveal(&mut self, loaded: bool, cx: &mut Context<Self>) {
        if loaded {
            self.try_reveal(cx);
        } else {
            self.pending_date = None;
            self.pending_reveal = None;
            self.pending_restore = None;
            self.opening_at_message = false;
            self.flash_error("Couldn\u{2019}t load older messages. Check the connection and try again.", cx);
        }
    }

    /// Send a read receipt, at most every few seconds, while the user can
    /// see the chat. It covers thread replies too.
    fn mark_read(&mut self, cx: &mut Context<Self>) {
        if !self.window_active {
            return;
        }
        const EVERY: Duration = Duration::from_secs(3);
        if let Some(at) = self.last_read_receipt.filter(|at| at.elapsed() < EVERY) {
            // Too soon; send once the pause is over, so the newest message
            // still gets marked read.
            if self.read_later.is_none() {
                let wait = EVERY.saturating_sub(at.elapsed());
                self.read_later = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    this.update(cx, |this, cx| {
                        this.read_later = None;
                        this.mark_read(cx);
                    })
                    .ok();
                }));
            }
            return;
        }
        let Some(timeline) = self.timeline.clone() else {
            return;
        };
        self.last_read_receipt = Some(Instant::now());
        runtime::spawn(cx, async move { timeline.mark_as_read().await }).detach();
    }

    // Coming back to where the chat was left -------------------------------

    /// Where the chat is scrolled to, or nothing when it shows its end.
    pub fn scroll_spot(&self, cx: &App) -> Option<ScrollSpot> {
        self.timeline.as_ref()?;
        let scroller = self.scroller.read(cx);
        if !scroller.is_scrolled_up() {
            return None;
        }
        let top = scroller.logical_scroll_top();
        let (rows_above, anchor) = self
            .items
            .iter()
            .skip(top.item_ix)
            .enumerate()
            .find_map(|(rows, item)| Some((rows, item.as_event()?.event_id.clone()?)))?;
        Some(ScrollSpot { anchor, rows_above, offset: top.offset_in_item, newest: self.newest_message() })
    }

    /// Scroll back to `spot` once its part is loaded, unless a message came
    /// in since: then the chat stays at its end.
    pub fn restore(&mut self, spot: ScrollSpot, cx: &mut Context<Self>) {
        self.pending_restore = Some((spot, 0));
        self.try_restore(cx);
    }

    /// The newest message, leaving out room changes.
    fn newest_message(&self) -> Option<OwnedEventId> {
        self.items.iter().rev().find_map(|item| item.as_event().filter(|event| !event.is_service())?.event_id.clone())
    }

    fn try_restore(&mut self, cx: &mut Context<Self>) {
        let Some((spot, pages)) = self.pending_restore.clone() else { return };
        if self.timeline.is_none() {
            return;
        }
        if self.newest_message() != spot.newest {
            self.pending_restore = None;
            return;
        }
        if let Some(ix) = self.row_of(&spot.anchor) {
            self.pending_restore = None;
            // The rows over the anchor (a date, the unread line) may have
            // changed since; then the anchor goes to the top.
            let top = ix.saturating_sub(spot.rows_above);
            let same_rows = self.items.iter().skip(top).take(ix - top).all(|item| item.as_event().is_none());
            let offset = if same_rows {
                ListOffset { item_ix: top, offset_in_item: spot.offset }
            } else {
                ListOffset { item_ix: ix, offset_in_item: px(0.) }
            };
            self.scroller.update(cx, |s, cx| s.scroll_to_offset(offset, cx));
            return;
        }
        if self.paginating {
            return;
        }
        if self.at_start || pages >= REVEAL_PAGES {
            self.pending_restore = None;
            return;
        }
        self.pending_restore = Some((spot, pages + 1));
        self.paginate(cx);
    }

    // Jumping to a message -------------------------------------------------

    /// Scroll to a message (expanding its thread), loading older history
    /// until it shows up.
    pub fn reveal(&mut self, event_id: OwnedEventId, thread_root: Option<OwnedEventId>, cx: &mut Context<Self>) {
        self.pending_reveal = None;
        self.pending_restore = None;
        // Before its first rows arrive, a chat is opening at this message.
        self.opening_at_message = self.timeline.is_none();
        if thread_root.is_some() {
            self.reveal_lookup = None;
            self.start_reveal(event_id, thread_root, cx);
            return;
        }
        // Links and pins don't say whether the message is in a thread.
        let (session, room_id, id) = (self.session.clone(), self.room.id.clone(), event_id.clone());
        let lookup = async move { session.thread_root(&room_id, &id).await };
        self.reveal_lookup = Some(runtime::run(cx, lookup, move |this, result, cx| {
            this.start_reveal(event_id, result.ok().flatten(), cx)
        }));
    }

    fn start_reveal(&mut self, event_id: OwnedEventId, thread_root: Option<OwnedEventId>, cx: &mut Context<Self>) {
        self.pending_reveal = Some((event_id, thread_root, 0));
        self.try_reveal(cx);
    }

    /// Scroll to the first message on or after the date being jumped to,
    /// loading history until it reaches that far.
    fn try_reveal_date(&mut self, cx: &mut Context<Self>) {
        let Some((timestamp, pages)) = self.pending_date else { return };
        let oldest = self.items.iter().find_map(|item| item.as_event().map(|event| event.timestamp));
        let reached = oldest.is_some_and(|oldest| oldest <= timestamp);
        if reached || self.at_start || pages >= DATE_PAGES {
            self.pending_date = None;
            fn after(item: &TimelineEntry, timestamp: u64) -> Option<&EventEntry> {
                item.as_event().filter(|event| event.timestamp >= timestamp)
            }
            let row = self
                .items
                .iter()
                .position(|item| after(item, timestamp).is_some_and(|event| !event.is_service()))
                .or_else(|| self.items.iter().position(|item| after(item, timestamp).is_some()));
            let Some(ix) = row else {
                self.flash_error("No messages since that date.", cx);
                return;
            };
            if !reached && !self.at_start {
                self.flash_error("History doesn\u{2019}t go back that far here; showing the oldest loaded.", cx);
            }
            let shown = self.items[ix].as_event().and_then(|event| event.event_id.clone());
            self.show_row(ix, shown, cx);
            return;
        }
        if self.paginating {
            return;
        }
        self.pending_date = Some((timestamp, pages + 1));
        self.paginate(cx);
    }

    /// Scroll to a row and light up its message for a moment.
    fn show_row(&mut self, ix: usize, event_id: Option<OwnedEventId>, cx: &mut Context<Self>) {
        self.scroller.update(cx, |s, cx| s.scroll_to_item(ix, cx));
        self.highlight = event_id.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::motion::HIGHLIGHT).await;
            this.update(cx, |this, cx| {
                if this.highlight == event_id {
                    this.highlight = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn try_reveal(&mut self, cx: &mut Context<Self>) {
        self.try_restore(cx);
        self.try_reveal_date(cx);
        let Some((event_id, thread_root, pages)) = self.pending_reveal.clone() else {
            return;
        };
        // A thread reply shows under its root.
        let row_event = thread_root.clone().unwrap_or_else(|| event_id.clone());
        if let Some(ix) = self.row_of(&row_event) {
            self.pending_reveal = None;
            self.opening_at_message = false;
            if let Some(root) = thread_root {
                self.expand_thread(root, cx);
            }
            self.show_row(ix, Some(row_event), cx);
            return;
        }
        if self.at_start || pages >= REVEAL_PAGES {
            self.pending_reveal = None;
            self.opening_at_message = false;
            self.flash_error("That message is too far back to show here.", cx);
            return;
        }
        if self.paginating {
            return;
        }
        self.pending_reveal = Some((event_id, thread_root, pages + 1));
        self.paginate(cx);
    }

    /// Show a problem under the timeline for a few seconds.
    fn flash_error(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        let message = message.into();
        self.error = Some(message.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                if this.error.as_ref() == Some(&message) {
                    this.error = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    // Threads -------------------------------------------------------------

    fn toggle_thread_list(&mut self, cx: &mut Context<Self>) {
        if self.thread_list.take().is_none() {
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
        self.expand_thread(root.clone(), cx);
        self.reveal(root, None, cx);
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
                let replies = match thread.replies {
                    1 => "1 reply".to_owned(),
                    n => format!("{n} replies"),
                };
                h_flex()
                    .id(("thread-row", ix))
                    .items_start()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .cursor_pointer()
                    .hover(|this| this.bg(theme::hover()))
                    .child(avatar(
                        thread.sender_id.as_str(),
                        &thread.sender_name,
                        thread.sender_avatar.as_ref(),
                        px(32.),
                        cx,
                    ))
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
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_caption()
                                            .text_color(theme::text_muted())
                                            .child(format::list_time(thread.last_activity)),
                                    ),
                            )
                            .child(div().text_body().line_clamp(2).child(thread.text.clone()))
                            .child(div().text_caption().text_color(theme::link()).child(replies)),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        if event.standard_click() {
                            this.open_listed_thread(root.clone(), cx);
                        }
                    }))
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
                    h_flex()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(theme::divider())
                        .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Threads"))
                        .child(
                            Button::new("thread-list-close")
                                .ghost()
                                .small()
                                .icon(Icon::new(Lucide::X))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_thread_list(cx))),
                        ),
                )
                .child(
                    v_flex()
                        .id("thread-list-rows")
                        .flex_auto()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_1()
                        .children(rows)
                        .when(empty, |this| {
                            this.child(
                                div()
                                    .p_4()
                                    .text_small()
                                    .text_color(theme::text_muted())
                                    .child("No threads in this chat yet."),
                            )
                        })
                        .when_some(list.error.clone(), |this, error| {
                            this.child(div().p_4().text_small().text_color(theme::danger()).child(error))
                        })
                        .when(list.loading, |this| this.child(h_flex().justify_center().py_3().child(Spinner::new())))
                        .when(more, |this| {
                            this.child(
                                h_flex().justify_center().py_2().child(
                                    Button::new("thread-list-more")
                                        .ghost()
                                        .small()
                                        .label("Show older threads")
                                        .on_click(cx.listener(|this, _, _, cx| this.load_threads(cx))),
                                ),
                            )
                        }),
                ),
        )
    }

    pub fn toggle_thread(&mut self, root: OwnedEventId, cx: &mut Context<Self>) {
        if self.threads.remove(&root).is_some() {
            self.thread_changed(&root, cx);
        } else {
            self.expand_thread(root, cx);
        }
    }

    fn expand_thread(&mut self, root: OwnedEventId, cx: &mut Context<Self>) {
        if self.threads.contains_key(&root) {
            return;
        }
        let Some(main) = self.timeline.clone() else {
            return;
        };
        let thread_root = root.clone();
        let open = runtime::spawn(cx, async move {
            let thread = main.open_thread(thread_root).await?;
            let (items, feed) = thread.subscribe().await;
            // Load the whole thread; changes queue up in the feed meanwhile.
            for _ in 0..THREAD_PAGES {
                if thread.paginate_backwards(50).await? {
                    break;
                }
            }
            anyhow::Ok((Arc::new(thread), items, feed))
        });
        let key = root.clone();
        let task = cx.spawn(async move |this, cx| {
            let (thread, items, mut feed) = match open.await.flatten() {
                Ok(opened) => opened,
                Err(error) => {
                    this.update(cx, |this, cx| {
                        tracing::warn!("could not open a thread: {error:#}");
                        if let Some(state) = this.threads.get_mut(&key) {
                            state.loading = false;
                        }
                        this.thread_changed(&key, cx);
                    })
                    .ok();
                    return;
                }
            };
            let ok = this.update(cx, |this, cx| {
                if let Some(state) = this.threads.get_mut(&key) {
                    state.timeline = Some(thread);
                    state.items = items;
                }
                this.thread_changed(&key, cx);
            });
            if ok.is_err() {
                return;
            }
            let mut first = true;
            while let Some(diffs) = feed.next().await {
                let ok = this.update(cx, |this, cx| {
                    if let Some(state) = this.threads.get_mut(&key) {
                        for diff in diffs {
                            diff.apply(&mut state.items);
                        }
                        if first {
                            state.loading = false;
                        }
                    }
                    this.thread_changed(&key, cx);
                });
                first = false;
                if ok.is_err() {
                    break;
                }
            }
        });
        self.threads
            .insert(root.clone(), ThreadState { timeline: None, items: Vector::new(), loading: true, _task: task });
        // The pagination diffs arrive in one batch; stop showing the spinner
        // even if the thread was already complete and none arrive.
        let key = root.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            this.update(cx, |this, cx| {
                if let Some(state) = this.threads.get_mut(&key)
                    && state.timeline.is_some()
                {
                    state.loading = false;
                    this.thread_changed(&key, cx);
                }
            })
            .ok();
        })
        .detach();
        self.thread_changed(&root, cx);
    }

    /// Opens or folds a run of room changes.
    pub fn toggle_notices(&mut self, first_key: String, rows: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if !self.expanded_notices.remove(&first_key) {
            self.expanded_notices.insert(first_key);
        }
        let rows = rows.start.min(self.items.len())..rows.end.min(self.items.len());
        self.scroller.update(cx, |s, cx| s.remeasure_items(rows, cx));
        cx.notify();
    }

    /// A thread's content changed height: re-measure its root's row.
    fn thread_changed(&mut self, root: &OwnedEventId, cx: &mut Context<Self>) {
        match self.row_of(root) {
            Some(ix) => self.remeasure_row(ix, cx),
            None => cx.notify(),
        }
    }

    /// The row of a message in the main timeline.
    fn row_of(&self, event_id: &OwnedEventId) -> Option<usize> {
        self.items
            .iter()
            .position(|item| item.as_event().is_some_and(|event| event.event_id.as_ref() == Some(event_id)))
    }

    /// A row changed height.
    fn remeasure_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.scroller.update(cx, |s, cx| {
            s.remeasure_items(ix..ix + 1, cx);
        });
        cx.notify();
    }

    /// Send a copy of a message to another chat.
    pub fn forward(
        &self,
        event_id: OwnedEventId,
        thread: Option<OwnedEventId>,
        to: OwnedRoomId,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<anyhow::Result<()>>> {
        let timeline = self.timeline_for(thread.as_ref());
        let session = self.session.clone();
        runtime::spawn(cx, async move {
            let timeline = timeline.ok_or_else(|| anyhow::anyhow!("the chat is not open"))?;
            let to = session.joined_room(&to)?;
            timeline.forward(&event_id, &to).await
        })
    }

    fn timeline_for(&self, thread: Option<&OwnedEventId>) -> Option<Arc<RoomTimeline>> {
        match thread {
            Some(root) => self.threads.get(root)?.timeline.clone(),
            None => self.timeline.clone(),
        }
    }

    /// Vote in a poll; `answers` replaces the earlier vote.
    pub fn vote(&mut self, poll: OwnedEventId, answers: Vec<String>, cx: &mut Context<Self>) {
        let Some(timeline) = self.timeline_for(None) else { return };
        let task = runtime::spawn(cx, async move { timeline.vote(&poll, answers).await });
        cx.spawn(async move |_, _| {
            if let Ok(Err(error)) = task.await {
                tracing::warn!("could not vote: {error:#}");
            }
        })
        .detach();
    }

    /// Whether the menu offers Pin or Unpin for this message, if either.
    pub fn pin_action(&self, event_id: &OwnedEventId) -> Option<MessageAction> {
        if !self.can_pin {
            return None;
        }
        Some(if self.pinned.iter().any(|p| &p.event_id == event_id) {
            MessageAction::Unpin
        } else {
            MessageAction::Pin
        })
    }

    /// The pinned message on top of the chat; clicking it jumps there and
    /// brings up the one pinned before, like Telegram.
    fn pinned_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let count = self.pinned.len();
        let shown = self.pinned_shown.min(count.checked_sub(1)?);
        let message = self.pinned[count - 1 - shown].clone();
        let title = if count > 1 {
            format!("Pinned message {} of {count}", count - shown)
        } else {
            "Pinned message".to_owned()
        };
        let text = if message.sender_name.is_empty() {
            message.text.clone()
        } else {
            format!("{}: {}", super::name::short(&message.sender_name), message.text)
        };
        Some(
            h_flex()
                .id("pinned-bar")
                .flex_none()
                .px_4()
                .py_1p5()
                .gap_3()
                .bg(theme::panel_bg())
                .border_b_1()
                .border_color(theme::divider())
                .cursor_pointer()
                .child(div().w(px(2.)).h(px(32.)).rounded_full().bg(theme::link()))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_caption().text_color(theme::link()).child(title))
                        .child(div().truncate().text_small().child(text)),
                )
                .child(Icon::new(Lucide::Pin).size(px(16.)).text_color(theme::text_muted()))
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    if !event.standard_click() {
                        return;
                    }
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
        self.report_failure(async move { session.answer_join_request(&room_id, &user_id, admit).await }, window, cx);
        cx.notify();
    }

    fn open_poll_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use super::edit_dialog::{EditDialog, EditEvent, Field};
        let dialog = cx.new(|cx| {
            EditDialog::with_fields(
                "New poll",
                vec![
                    Field::text("Question", ""),
                    Field::text("Option 1", ""),
                    Field::text("Option 2", ""),
                    Field::text("Option 3", "").placeholder("Optional"),
                    Field::text("Option 4", "").placeholder("Optional"),
                    Field::text("Option 5", "").placeholder("Optional"),
                ],
                window,
                cx,
            )
            .check("Allow several answers", false)
            .check("Hide results until I end the poll", false)
            .save_label("Create poll")
        });
        cx.subscribe(&dialog, |this, dialog, event: &EditEvent, cx| match event {
            EditEvent::Close => {
                this.poll_dialog = None;
                cx.notify();
            }
            EditEvent::Save(values) => {
                let Some(timeline) = this.timeline.clone() else {
                    dialog.update(cx, |dialog, cx| {
                        dialog.busy = false;
                        dialog.error = Some("The chat hasn\u{2019}t loaded yet. Try again in a moment.".into());
                        cx.notify();
                    });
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
                        Err(error) => dialog.update(cx, |dialog, cx| {
                            dialog.busy = false;
                            dialog.error = Some(format!("{error:#}").into());
                            cx.notify();
                        }),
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
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search in this chat"));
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

    /// Whether typing goes to the search field (the chat's key handlers are
    /// for the composer).
    fn find_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        use gpui::Focusable as _;
        self.find.as_ref().is_some_and(|find| find.input.read(cx).focus_handle(cx).is_focused(window))
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.focus_composer(window, cx);
            cx.notify();
        }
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
        let Some(hit) = self.find.as_ref().and_then(|find| find.hits.get(find.current?)).cloned() else {
            return;
        };
        self.reveal(hit.event_id, hit.thread_root, cx);
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let find = self.find.as_ref()?;
        let status: SharedString = match (find.loading, find.current) {
            (true, _) => "Searching\u{2026}".into(),
            (false, Some(ix)) if find.hits.len() >= FIND_LIMIT => format!("{} of {}+", ix + 1, find.hits.len()).into(),
            (false, Some(ix)) => format!("{} of {}", ix + 1, find.hits.len()).into(),
            (false, None) if find.query.is_empty() => "".into(),
            (false, None) => "No results".into(),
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
                .bg(theme::panel_bg())
                .border_b_1()
                .border_color(theme::divider())
                .child(Icon::new(Lucide::Search).text_color(theme::text_muted()))
                .child(div().flex_1().child(Input::new(&find.input).appearance(false).cleanable(true)))
                .child(div().text_small().text_color(theme::text_muted()).child(status))
                .child(
                    Button::new("find-older")
                        .ghost()
                        .small()
                        .icon(Icon::new(Lucide::ChevronUp))
                        .on_hover(super::float::tip("Older match (Enter)"))
                        .disabled(!can_older)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
                )
                .child(
                    Button::new("find-newer")
                        .ghost()
                        .small()
                        .icon(Icon::new(Lucide::ChevronDown))
                        .on_hover(super::float::tip("Newer match (Shift+Enter)"))
                        .disabled(!can_newer)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
                )
                .child(
                    Button::new("find-close")
                        .ghost()
                        .small()
                        .icon(Icon::new(Lucide::X))
                        .on_hover(super::float::tip("Close (Esc)"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                ),
        )
    }

    fn toggle_calendar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::calendar::{CalendarEvent, CalendarState, Date};
        if self.calendar.take().is_some() {
            cx.notify();
            return;
        }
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
            this.pending_date = Some((timestamp, 0));
            this.pending_restore = None;
            this.try_reveal(cx);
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
                .child(h_flex().child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Jump to date")).child(
                    Button::new("jump-close").ghost().small().icon(Icon::new(Lucide::X)).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.calendar = None;
                            cx.notify();
                        },
                    )),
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
                    0 => "Original".to_owned(),
                    ix if ix == last => "Current".to_owned(),
                    ix => format!("Edit {ix}"),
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
                            .text_caption()
                            .text_color(theme::text_muted())
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                            .child(format!("{}, {}", format::day(version.timestamp), format::time(version.timestamp))),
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
            .title("Edit history")
            .width(px(460.))
            .max_height(px(560.))
            .list(
                v_flex()
                    .border_t_1()
                    .border_color(theme::divider())
                    .children(rows)
                    .when(history.loading, |this| this.child(h_flex().justify_center().py_4().child(Spinner::new())))
                    .when_some(history.error.clone(), |this, error| {
                        this.child(div().p_4().text_small().text_color(theme::danger()).child(error))
                    }),
            ),
        )
    }

    pub fn spoilers_revealed(&self, key: &str) -> bool {
        self.revealed_spoilers.contains(key)
    }

    pub fn reveal_spoilers(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.revealed_spoilers.insert(key.to_owned()) {
            cx.notify();
        }
    }

    /// The searched words to mark in a message, when it is a match of the
    /// open search.
    pub fn find_highlight(&self, event_id: &work_chat_core::OwnedEventId) -> Option<Vec<String>> {
        let find = self.find.as_ref()?;
        if !find.hits.iter().any(|hit| &hit.event_id == event_id) {
            return None;
        }
        let words = work_chat_core::search::query_words(&find.query);
        (!words.is_empty()).then_some(words)
    }

    /// Ask before ringing: starting a call notifies everyone in the chat.
    fn confirm_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let (title, description) = if self.room.is_direct {
            (format!("Call {}?", self.room.name), "They\u{2019}ll be notified and can join.".to_owned())
        } else {
            (
                format!("Start a call in {}?", self.room.name),
                "Everyone in this chat will be notified and can join. If a call is already going, you\u{2019}ll join it.".to_owned(),
            )
        };
        super::confirm(window, cx, view, title, description, "Call", false, |_, _, cx| {
            cx.emit(ChatEvent::Call(work_chat_core::call::CallIntent::Start))
        });
    }

    /// Ask before telling the chat where the user is.
    fn confirm_live_share(
        &mut self,
        duration: Duration,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let room_id = self.room.id.clone();
        super::confirm(
            window,
            cx,
            self.live_shares.downgrade(),
            format!("Share your live location for {label}?"),
            "Everyone in this chat will see where you are until you stop or the time runs out. \
             macOS may ask whether this app can use your location.",
            "Share",
            false,
            move |shares, _, cx| shares.start(room_id.clone(), duration, cx),
        );
    }

    fn live_share_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let until = self.live_shares.read(cx).sharing_until(&self.room.id)?;
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .px_4()
                .py_2()
                .bg(theme::panel_bg())
                .border_b_1()
                .border_color(theme::divider())
                .child(Icon::new(Lucide::MapPin).text_color(theme::link()))
                .child(
                    div()
                        .flex_1()
                        .text_small()
                        .child(format!("You\u{2019}re sharing your live location until {}", format::time(until))),
                )
                .child(Button::new("stop-live-share").small().danger().label("Stop").on_click(cx.listener(
                    |this, _, _, cx| {
                        let room_id = this.room.id.clone();
                        this.live_shares.update(cx, |shares, cx| shares.stop(&room_id, cx));
                    },
                ))),
        )
    }

    /// Someone asks to join: let them in or turn them away, one at a time.
    fn join_request_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let request = self.join_requests.iter().find(|r| !self.answering.contains(&r.user_id))?.clone();
        let others = self.join_requests.len().saturating_sub(1 + self.answering.len());
        // (`answering` only holds people still in the list.)
        let title = match others {
            0 => format!("{} asks to join", request.name),
            1 => format!("{} and 1 other ask to join", request.name),
            n => format!("{} and {n} others ask to join", request.name),
        };
        let detail = request.reason.clone().unwrap_or_else(|| request.user_id.to_string());
        let (decline_id, admit_id) = (request.user_id.clone(), request.user_id.clone());
        let decline = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.answer_request(decline_id.clone(), false, window, cx)
        });
        let admit = cx
            .listener(move |this, _: &ClickEvent, window, cx| this.answer_request(admit_id.clone(), true, window, cx));
        Some(
            h_flex()
                .flex_none()
                .px_4()
                .py_1p5()
                .gap_3()
                .bg(theme::panel_bg())
                .border_b_1()
                .border_color(theme::divider())
                .child(avatar(request.user_id.as_str(), &request.name, request.avatar.as_ref(), px(32.), cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().text_small().font_weight(FontWeight::MEDIUM).child(title))
                        .child(div().truncate().text_caption().text_color(theme::text_muted()).child(detail)),
                )
                .child(Button::new("request-decline").ghost().small().label("Decline").on_click(decline))
                .child(Button::new("request-admit").primary().small().label("Let in").on_click(admit)),
        )
    }

    /// Warns that someone's identity changed: their messages may come from
    /// another person. Verifying is offered first; accepting trusts the new
    /// identity without checking.
    fn identity_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let warning = self.identity_warnings.first()?.clone();
        let more = self.identity_warnings.len() - 1;
        let text = if warning.was_verified {
            format!(
                "{}\u{2019}s verified identity has changed. Verify them again before sharing anything sensitive.",
                warning.name
            )
        } else {
            format!(
                "{}\u{2019}s identity has changed. Make sure it is really them before sharing anything sensitive.",
                warning.name
            )
        };
        let text = if more > 0 { format!("{text} ({more} more people too)") } else { text };
        let verify_id = warning.user_id.clone();
        let accept_id = warning.user_id.clone();
        Some(
            h_flex()
                .px_4()
                .py_2()
                .gap_3()
                .border_b_1()
                .border_color(theme::divider())
                .child(Icon::new(Lucide::ShieldAlert).size(px(20.)).text_color(theme::danger()))
                .child(div().flex_1().min_w_0().text_small().child(text))
                .child(
                    Button::new("identity-verify")
                        .primary()
                        .small()
                        .label("Verify")
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::VerifyUser(verify_id.clone())))),
                )
                .child(
                    Button::new("identity-accept")
                        .ghost()
                        .small()
                        .label(if warning.was_verified { "Withdraw verification" } else { "Accept" })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let session = this.session.clone();
                            let user_id = accept_id.clone();
                            this.report_failure(async move { session.accept_identity(&user_id).await }, window, cx);
                        })),
                ),
        )
    }

    // Swipe to reply --------------------------------------------------------

    /// A trackpad scroll over a message (`nested`: one inside a thread).
    /// Returns whether the swipe took it, so the timeline must not scroll.
    pub fn swipe_scroll(&mut self, target: &Target, nested: bool, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        let ScrollDelta::Pixels(delta) = event.delta else {
            return false;
        };
        let id = swipe_id(target);
        match event.touch_phase {
            TouchPhase::Started => {
                if !nested && std::mem::take(&mut self.swipe_nested) {
                    return false;
                }
                self.swipe_nested = nested;
                let event = &target.event;
                self.swipe = (event.can_reply && event.event_id.is_some())
                    .then(|| ReplySwipe { target: target.clone(), gesture: Swipe::new(Toward::Left, SWIPE_REPLY) });
                false
            }
            TouchPhase::Moved => {
                self.swipe_nested = false;
                // After the fingers lift, momentum keeps sending moves: no
                // gesture is open for them, and the timeline ignores
                // sideways ones.
                let Some(swipe) = self.swipe.as_mut().filter(|swipe| swipe_id(&swipe.target) == id) else {
                    return false;
                };
                let moved = swipe.gesture.moved(delta);
                if moved == Moved::Pulled {
                    cx.notify();
                }
                moved.taken()
            }
            // The end arrives through [`Self::swipe_end_listener`]: the
            // timeline's overscroll handling stops it before the rows.
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.swipe_nested = false;
                false
            }
        }
    }

    /// The fingers lifted (or the system took the gesture): the swiped
    /// message eases back, and replies if it was pulled far enough.
    fn swipe_release(&mut self, phase: TouchPhase, window: &mut Window, cx: &mut Context<Self>) {
        self.swipe_nested = false;
        let Some(mut swipe) = self.swipe.take() else {
            return;
        };
        let Some((pull, reply)) = swipe.gesture.release(phase) else {
            return;
        };
        self.swipe_count += 1;
        self.swipe_back = Some((swipe_id(&swipe.target), swipe_shown(pull), self.swipe_count));
        if reply {
            self.message_action(MessageAction::Reply, swipe.target, window, cx);
        }
        cx.notify();
    }

    /// Hears every gesture end before the timeline does, which keeps it
    /// from the rows. Painted ahead of the timeline, so its capture-phase
    /// listener runs first.
    fn swipe_end_listener(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let view = view.clone();
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    let ended = matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled);
                    if phase == DispatchPhase::Capture && ended {
                        view.update(cx, |chat, cx| chat.swipe_release(event.touch_phase, window, cx)).ok();
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    // Message actions -----------------------------------------------------

    pub fn message_action(
        &mut self,
        action: MessageAction,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let event = &target.event;
        match action {
            MessageAction::Reply | MessageAction::ReplyInThread => {
                let Some(event_id) = event.event_id.clone() else {
                    return;
                };
                let text = preview_text(event);
                let name = super::name::short(&event.sender_name);
                self.leave_edit(window, cx);
                self.compose = match (action, target.thread.clone()) {
                    // Inside a thread every reply stays in it, answering
                    // the message it was started from.
                    (_, Some(root)) => Compose::ThreadReply { root, reply_to: Some(event_id), name, text },
                    (MessageAction::ReplyInThread, None) => {
                        self.expand_thread(event_id.clone(), cx);
                        Compose::ThreadReply { root: event_id, reply_to: None, name, text }
                    }
                    _ => Compose::Reply { event_id, name, text },
                };
                self.focus_composer(window, cx);
            }
            MessageAction::Edit => {
                let text = event.text().unwrap_or_default().to_owned();
                let draft = self.draft(cx);
                self.compose = Compose::Edit {
                    thread: target.thread.clone(),
                    item: event.item_id.clone(),
                    text: text.clone(),
                    draft,
                };
                self.composer.update(cx, |state, cx| state.set_value(text, window, cx));
                self.focus_composer(window, cx);
            }
            MessageAction::Copy => {
                if let Some(text) = event.text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                }
            }
            MessageAction::Forward => {
                if let Some(event_id) = event.event_id.clone() {
                    cx.emit(ChatEvent::Forward { event_id, thread: target.thread.clone() });
                }
            }
            MessageAction::CopyLink => {
                if let Some(event_id) = &event.event_id {
                    let link = format!("https://matrix.to/#/{}/{event_id}", self.room.id);
                    cx.write_to_clipboard(ClipboardItem::new_string(link));
                }
            }
            MessageAction::Delete => self.confirm_delete(target, window, cx),
            MessageAction::EndPoll => self.confirm_end_poll(target, window, cx),
            MessageAction::Report => {
                if let Some(event_id) = target.event.event_id.clone() {
                    cx.emit(ChatEvent::Report(event_id));
                }
            }
            MessageAction::Pin | MessageAction::Unpin => {
                let Some(event_id) = event.event_id.clone() else { return };
                let session = self.session.clone();
                let room_id = self.room.id.clone();
                let pin = matches!(action, MessageAction::Pin);
                self.report_failure(
                    async move { session.set_message_pinned(&room_id, &event_id, pin).await },
                    window,
                    cx,
                );
            }
            MessageAction::History => {
                let Some(event_id) = event.event_id.clone() else { return };
                self.show_edit_history(event_id, cx);
            }
            MessageAction::Retry | MessageAction::Discard => {
                let Some(timeline) = self.timeline_for(target.thread.as_ref()) else {
                    return;
                };
                let item = target.event.item_id.clone();
                self.report_failure(
                    async move {
                        match action {
                            MessageAction::Retry => timeline.retry_send(&item).await,
                            _ => timeline.discard_unsent(&item).await,
                        }
                    },
                    window,
                    cx,
                );
            }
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
        self.room = room;
        cx.notify();
    }

    pub fn set_back(&mut self, back: bool, cx: &mut Context<Self>) {
        if self.back != back {
            self.back = back;
            cx.notify();
        }
    }

    /// `target` as the timeline has it now, with reactions that came in
    /// since; as it was when it's no longer there.
    pub fn live_target(&self, target: &Target) -> Target {
        match self.find_live(target) {
            Some((_, _, event)) => Target { thread: target.thread.clone(), event: event.clone() },
            None => target.clone(),
        }
    }

    /// Where `target` is in its timeline now: the rows, its row, and the
    /// message as it is there.
    fn find_live(&self, target: &Target) -> Option<(&Vector<TimelineEntry>, usize, &Arc<EventEntry>)> {
        let items = match &target.thread {
            Some(root) => &self.threads.get(root)?.items,
            None => &self.items,
        };
        items.iter().enumerate().find_map(|(at, entry)| match entry {
            TimelineEntry::Event(event) if event.key == target.event.key => Some((items, at, event)),
            _ => None,
        })
    }

    pub fn toggle_reaction(&mut self, target: Target, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(timeline) = self.timeline_for(target.thread.as_ref()) else {
            return;
        };
        let item = target.event.item_id.clone();
        let key = key.to_owned();
        self.report_failure(async move { timeline.toggle_reaction(&item, &key).await }, window, cx);
    }

    fn confirm_delete(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let text = "It will be removed for everyone in the chat.";
        super::confirm(window, cx, view, "Delete message?", text, "Delete", true, move |this, window, cx| {
            this.delete(target.clone(), window, cx)
        });
    }

    fn confirm_end_poll(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let text = "Nobody can vote after this, and everyone sees the results.";
        super::confirm(window, cx, view, "End poll?", text, "End poll", false, move |this, window, cx| {
            let Some(timeline) = this.timeline_for(target.thread.as_ref()) else { return };
            let Some(poll) = target.event.event_id.clone() else { return };
            this.report_failure(async move { timeline.end_poll(&poll).await }, window, cx);
        });
    }

    fn delete(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Some(timeline) = self.timeline_for(target.thread.as_ref()) else {
            return;
        };
        let item = target.event.item_id.clone();
        self.report_failure(async move { timeline.redact(&item).await }, window, cx);
    }

    /// Start recording a voice message, asking for the microphone first if
    /// macOS hasn't been asked yet.
    fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::audio::{MicAccess, microphone_access, request_microphone};
        match microphone_access() {
            MicAccess::Allowed => self.begin_recording(window, cx),
            MicAccess::Denied => window.push_notification(
                Notification::error(format!("Microphone access is off for this app. {}", crate::audio::TURN_ON)),
                cx,
            ),
            MicAccess::NotAsked => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                let tx = std::sync::Mutex::new(Some(tx));
                request_microphone(move |granted| {
                    if let Some(tx) = tx.lock().ok().and_then(|mut tx| tx.take()) {
                        let _ = tx.send(granted);
                    }
                });
                cx.spawn_in(window, async move |this, cx| {
                    if rx.await.unwrap_or(false) {
                        this.update_in(cx, |this, window, cx| this.begin_recording(window, cx)).ok();
                    }
                })
                .detach();
            }
        }
    }

    fn begin_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match crate::audio::Recorder::start() {
            Ok(recorder) => {
                let ticker = Self::recording_ticker(cx);
                self.recording =
                    Some(Recording { recorder: Some(recorder), taken: None, preview: None, _ticker: ticker });
            }
            Err(error) => window.push_notification(Notification::error(format!("{error:#}")), cx),
        }
        cx.notify();
    }

    /// Redraws the timer and level while recording, or the position while
    /// the preview plays; it ends when neither moves.
    fn recording_ticker(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let moving = this.update(cx, |this, cx| {
                    cx.notify();
                    let Some(recording) = &this.recording else { return false };
                    let previewing = recording.preview.as_ref().filter(|p| p.is_playing());
                    if recording.recorder.is_none() && previewing.is_none() {
                        // Played to the end: let the speakers go.
                        recording.preview.as_ref().inspect(|p| p.pause());
                        return false;
                    }
                    true
                });
                if !moving.unwrap_or(false) {
                    break;
                }
            }
        })
    }

    /// Stop recording, to listen before sending.
    fn review_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(recording) = self.recording.as_mut() else { return };
        let Some(recorder) = recording.recorder.take() else { return };
        let (samples, rate) = recorder.finish();
        match crate::audio::Player::new(&crate::audio::wav(&samples, rate as u32)) {
            Ok(player) => recording.preview = Some(player),
            Err(error) => window.push_notification(Notification::error(format!("{error:#}")), cx),
        }
        recording.taken = Some((samples, rate));
        cx.notify();
    }

    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        let Some(recording) = self.recording.as_mut() else { return };
        if let Some(player) = &recording.preview {
            if player.is_playing() {
                player.pause();
            } else {
                player.play();
                recording._ticker = Self::recording_ticker(cx);
            }
        }
        cx.notify();
    }

    /// Stop recording and send what was recorded.
    fn send_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut recording) = self.recording.take() else { return };
        cx.notify();
        let (samples, rate) = match (recording.recorder.take(), recording.taken.take()) {
            (Some(recorder), _) => recorder.finish(),
            (None, Some(taken)) => taken,
            (None, None) => return,
        };
        if (samples.len() as f64) < rate * 0.5 {
            window.push_notification(Notification::info("Too short to send"), cx);
            return;
        }
        let mut route = self.send_route(cx);
        let send = async move {
            let voice = tokio::task::spawn_blocking(move || crate::audio::encode(&samples, rate)).await;
            // Wait for the earlier send even if encoding failed: giving up
            // the turn early would let the next message overtake it.
            let timeline = route.timeline().await;
            let voice = voice??;
            timeline?.send_voice(voice, route.reply_to.take()).await
        };
        self.report_failure(send, window, cx);
    }

    fn recording_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let recording = self.recording.as_ref()?;
        let discard = Button::new("cancel-recording")
            .ghost()
            .icon(Icon::new(Lucide::Trash).size(px(20.)))
            .on_hover(super::float::tip("Discard"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.recording = None;
                cx.notify();
            }));
        let send = Button::new("send-recording")
            .primary()
            .icon(Icon::new(Lucide::Send).size(px(18.)))
            .label("Send")
            .on_click(cx.listener(|this, _, window, cx| this.send_recording(window, cx)));
        let Some(recorder) = &recording.recorder else {
            // Recorded: listen before sending.
            let seconds = recording.taken.as_ref().map_or(0.0, |(s, rate)| s.len() as f64 / rate);
            let (playing, position) =
                recording.preview.as_ref().map_or((false, 0.0), |p| (p.is_playing(), p.position()));
            let played = crate::playback::played(position, seconds);
            return Some(
                h_flex()
                    .min_h(px(super::layout::HEADER_HEIGHT))
                    .px_4()
                    .gap_3()
                    .child(discard)
                    .child(
                        Button::new("preview-recording")
                            .ghost()
                            .icon(Icon::new(if playing { Lucide::Pause } else { Lucide::Play }).size(px(20.)))
                            .on_hover(super::float::tip(if playing { "Pause" } else { "Listen" }))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_preview(cx))),
                    )
                    .child(progress_bar(played as f32))
                    .child(
                        div()
                            .w(px(48.))
                            .text_body()
                            .child(format::duration(if playing { position } else { seconds }.round() as u64)),
                    )
                    .child(send)
                    .into_any_element(),
            );
        };
        let seconds = recorder.seconds();
        let level = (recorder.level() * 4.0).clamp(0.0, 1.0);
        let at_limit = seconds >= crate::audio::MAX_SECONDS as f64 - 0.5;
        Some(
            h_flex()
                .min_h(px(super::layout::HEADER_HEIGHT))
                .px_4()
                .gap_3()
                .child(discard)
                .child(motion::pulse("recording-dot", div().size(px(10.)).rounded_full().bg(theme::danger())))
                .child(div().w(px(48.)).text_body().child(format::duration(seconds as u64)))
                .child(progress_bar(level))
                .when(at_limit, |this| {
                    this.child(div().text_small().text_color(theme::text_muted()).child("Limit reached"))
                })
                .child(
                    Button::new("stop-recording")
                        .ghost()
                        .icon(Icon::new(Lucide::Square).size(px(18.)))
                        .on_hover(super::float::tip("Stop and listen"))
                        .on_click(cx.listener(|this, _, window, cx| this.review_recording(window, cx))),
                )
                .child(send)
                .into_any_element(),
        )
    }

    /// Run `future` and show a notification if it fails.
    fn report_failure(
        &mut self,
        future: impl Future<Output = anyhow::Result<()>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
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

    // Composer ------------------------------------------------------------

    pub(super) fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |state, cx| state.focus(window, cx));
    }

    /// The chat is being closed: what was read stays read next time (the
    /// "unread messages" line moves), and we stop typing.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if self.typing_sent.take().is_some() {
            self.send_typing(false, cx);
        }
        if self.last_read_receipt.is_some()
            && let Some(timeline) = self.timeline.clone()
        {
            runtime::spawn(cx, async move { timeline.mark_fully_read().await }).detach();
        }
    }

    /// What is typed but not sent, kept when switching chats.
    pub fn draft(&self, cx: &gpui::App) -> String {
        match &self.compose {
            Compose::Edit { draft, .. } => draft.clone(),
            _ => self.composer.read(cx).value().to_string(),
        }
    }

    pub fn set_draft(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.restored_draft = Some(text.clone());
        self.composer.update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// Tell the room we are typing, or stopped; offer people for `@`.
    fn composer_changed(&mut self, cx: &mut Context<Self>) {
        self.update_mention_query(cx);
        if matches!(self.compose, Compose::Edit { .. }) {
            return;
        }
        let value = self.composer.read(cx).value().to_string();
        if let Some(draft) = self.restored_draft.take()
            && draft == value
        {
            return;
        }
        let typing = !value.trim().is_empty();
        let due = match (typing, self.typing_sent) {
            (true, Some(at)) => at.elapsed() > Duration::from_secs(3),
            (true, None) => true,
            (false, Some(_)) => true,
            (false, None) => false,
        };
        if !due {
            return;
        }
        self.typing_sent = typing.then(Instant::now);
        self.send_typing(typing, cx);
    }

    fn send_typing(&self, typing: bool, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let room_id = self.room.id.clone();
        runtime::spawn(cx, async move { session.set_typing(&room_id, typing).await }).detach();
    }

    // Composer keys. These run before the text box handles the key; not
    // stopping propagation lets it handle the key as usual.

    /// Escape closes the mention list, or drops a reply, edit or attachments.
    fn composer_escape(&mut self, _: &InputEscape, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.find_focused(window, cx) {
            self.close_find(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.mention_query.take().is_some() {
            cx.notify();
        } else if !matches!(self.compose, Compose::Message) || !self.attachments.is_empty() {
            self.attachments.clear();
            self.cancel_compose(window, cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    /// ↑ moves in the mention list; in an empty composer it edits the last
    /// message we sent.
    fn composer_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_focused(window, cx) {
            self.step_find(true, cx);
            cx.stop_propagation();
            return;
        }
        let choices = self.mention_choices().len();
        if choices > 0 {
            self.mention_ix = (self.mention_ix + choices - 1) % choices;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if !matches!(self.compose, Compose::Message) || !self.composer.read(cx).value().is_empty() {
            return;
        }
        let last_own = self
            .items
            .iter()
            .rev()
            .filter_map(|item| match item {
                TimelineEntry::Event(event) => Some(event),
                _ => None,
            })
            .find(|event| event.is_own && event.can_edit && event.text().is_some())
            .cloned();
        if let Some(event) = last_own {
            self.message_action(MessageAction::Edit, Target { thread: None, event }, window, cx);
            cx.stop_propagation();
        }
    }

    fn composer_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_focused(window, cx) {
            self.step_find(false, cx);
            cx.stop_propagation();
            return;
        }
        let choices = self.mention_choices().len();
        if choices > 0 {
            self.mention_ix = (self.mention_ix + 1) % choices;
            cx.notify();
            cx.stop_propagation();
        }
    }

    /// Enter or Tab picks the highlighted person while the list is open.
    fn composer_enter(&mut self, action: &InputEnter, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_focused(window, cx) {
            return;
        }
        if !action.shift && !action.secondary && self.pick_mention(None, window, cx) {
            cx.stop_propagation();
        }
    }

    fn composer_tab(&mut self, _: &IndentInline, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_focused(window, cx) {
            return;
        }
        if self.pick_mention(None, window, cx) {
            cx.stop_propagation();
        }
    }

    // Mentions --------------------------------------------------------------

    /// Find an `@name` right before the cursor.
    fn update_mention_query(&mut self, cx: &mut Context<Self>) {
        let query = if self.room.is_direct {
            None
        } else {
            let state = self.composer.read(cx);
            let text = state.value();
            let cursor = state.cursor().min(text.len());
            // An `@` inside a chip already named someone.
            let after_chips =
                state.tokens().iter().map(|chip| chip.range().end).filter(|&end| end <= cursor).max().unwrap_or(0);
            mention_at(&text[..cursor]).filter(|query| query.start >= after_chips)
        };
        if query != self.mention_query {
            self.mention_ix = 0;
            self.mention_query = query;
            self.mention_matches = self.find_mention_matches();
            cx.notify();
        }
        if self.mention_query.is_some() && self.members.is_none() && !self.members_loading {
            self.load_members(cx);
        }
    }

    fn load_members(&mut self, cx: &mut Context<Self>) {
        self.members_loading = true;
        let session = self.session.clone();
        let room_id = self.room.id.clone();
        runtime::run(cx, async move { session.room_members(&room_id).await }, move |this, members, cx| {
            this.members_loading = false;
            match members {
                Ok(members) => {
                    this.members = Some(Rc::new(members));
                    this.mention_matches = this.find_mention_matches();
                }
                Err(error) => tracing::warn!("could not load members: {error:#}"),
            }
            cx.notify();
        })
        .detach();
    }

    /// Looks up the people of `user_ids` the view doesn't know yet.
    pub fn load_people(&mut self, user_ids: impl IntoIterator<Item = OwnedUserId>, cx: &mut Context<Self>) {
        let missing: Vec<OwnedUserId> = user_ids
            .into_iter()
            .filter(|user| !self.people.contains_key(user) && !self.people_loading.contains(user))
            .collect();
        if missing.is_empty() {
            return;
        }
        self.people_loading.extend(missing.iter().cloned());
        let (session, room_id) = (self.session.clone(), self.room.id.clone());
        runtime::run(cx, async move { session.room_people(&room_id, &missing).await }, move |this, people, cx| {
            match people {
                Ok(people) => {
                    for person in people {
                        this.people_loading.remove(&person.user_id);
                        this.people.insert(person.user_id.clone(), person);
                    }
                }
                Err(error) => {
                    this.people_loading.clear();
                    tracing::warn!("could not look up people: {error:#}");
                }
            }
            cx.notify();
        })
        .detach();
    }

    /// Someone loaded by `load_people`.
    pub fn person(&self, user_id: &OwnedUserId) -> Option<&Person> {
        self.people.get(user_id)
    }

    /// Who reacted to `target` and who else has read it: everyone whose read
    /// receipt is on it or on a later message.
    /// Reactions are taken as they are now.
    pub fn interactions(&self, target: &Target) -> message::Interactions {
        let live = self.find_live(target);
        let event = live.map_or(&target.event, |(_, _, event)| event);
        let mut seen: Vec<OwnedUserId> = Vec::new();
        if let Some((items, at, _)) = live {
            // The latest reader first.
            for later in items.iter().rev().take(items.len() - at).filter_map(TimelineEntry::as_event) {
                for user in &later.seen_by {
                    if *user != event.sender && !seen.contains(user) {
                        seen.push(user.clone());
                    }
                }
            }
        }
        message::Interactions::new(&event.reactions, seen)
    }

    /// The people matching the `@name` being typed, best first.
    fn mention_choices(&self) -> &[Person] {
        if self.mention_query.is_some() { &self.mention_matches } else { &[] }
    }

    fn find_mention_matches(&self) -> Vec<Person> {
        let (Some(query), Some(members)) = (&self.mention_query, &self.members) else {
            return Vec::new();
        };
        let needle = query.query.to_lowercase();
        let own = self.session.user_id();
        let mut matches: Vec<(u8, &Person)> = members
            .iter()
            .filter(|person| person.user_id != own)
            .filter_map(|person| {
                let name = person.display_name().to_lowercase();
                let id = person.user_id.localpart().to_lowercase();
                let rank = if needle.is_empty() || name.starts_with(&needle) || id.starts_with(&needle) {
                    0
                } else if name.split_whitespace().any(|word| word.starts_with(&needle)) {
                    1
                } else if name.contains(&needle) || id.contains(&needle) {
                    2
                } else {
                    return None;
                };
                Some((rank, person))
            })
            .collect();
        matches.sort_by_key(|(rank, _)| *rank);
        matches.into_iter().take(MENTION_CHOICES).map(|(_, person)| person.clone()).collect()
    }

    /// Replace the `@name` being typed with the chosen person. Returns
    /// whether there was a list to pick from.
    fn pick_mention(&mut self, ix: Option<usize>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(query) = self.mention_query.clone() else { return false };
        let Some(person) = self.mention_choices().get(ix.unwrap_or(self.mention_ix)).cloned() else {
            return false;
        };
        let name = super::name::short(person.display_name());
        let (text, cursor) = {
            let state = self.composer.read(cx);
            (state.value().to_string(), state.cursor())
        };
        let end = cursor.min(text.len()).max(query.start);
        let label = format!("@{name}");
        self.mention_query = None;
        self.mentions.retain(|m| m.user_id != person.user_id);
        // As a chip, the same text in one block: it goes whole or not at all.
        let chip =
            crate::settings::get(cx).mention_chips.then(|| InlineToken::new(person.user_id.to_string(), label.clone()));
        self.mentions.push(Mention { name, user_id: person.user_id.clone() });
        self.composer.update(cx, |state, cx| {
            if let Some(chip) = chip
                && state.replace_range_with_token(query.start..end, chip, window, cx).is_ok()
            {
                state.insert(" ", window, cx);
                return;
            }
            let new_text = format!("{}{label} {}", &text[..query.start], &text[end..]);
            let new_cursor = query.start + label.len() + 1;
            state.set_value(new_text.clone(), window, cx);
            let line = new_text[..new_cursor].matches('\n').count();
            let column = new_text[..new_cursor].rsplit('\n').next().map(|line| line.chars().count()).unwrap_or(0);
            state.set_cursor_position(gpui_component::input::Position::new(line as u32, column as u32), window, cx);
        });
        cx.notify();
        true
    }

    fn mention_list(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        let choices = self.mention_choices();
        if choices.is_empty() {
            return None;
        }
        // A card over the timeline's bottom; it takes the pointer, so nothing
        // under it reacts.
        Some(v_flex().id("mention-list").p_1().map(theme::card).occlude().children(choices.iter().enumerate().map(
            |(ix, person)| {
                h_flex()
                    .id(("mention", ix))
                    .gap_2()
                    .px_3()
                    .py_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .when(ix == self.mention_ix, |this| this.bg(theme::selected()).text_color(theme::on_selected()))
                    .when(ix != self.mention_ix, |this| this.hover(|this| this.bg(theme::hover())))
                    .child(avatar(person.user_id.as_str(), person.display_name(), person.avatar.as_ref(), px(28.), cx))
                    .child(div().truncate().child(super::name::label(
                        person.display_name(),
                        if ix == self.mention_ix { theme::on_selected() } else { theme::text_muted() },
                    )))
                    .child(
                        div()
                            .text_small()
                            .truncate()
                            .text_color(if ix == self.mention_ix { theme::on_selected() } else { theme::text_muted() })
                            .child(person.user_id.to_string()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.pick_mention(Some(ix), window, cx);
                    }))
            },
        )))
    }

    fn cancel_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_edit(window, cx);
        self.compose = Compose::Message;
        cx.notify();
    }

    /// End an edit, if one is going: the composer gets back what was typed
    /// before it.
    fn leave_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Compose::Edit { draft, .. } = &self.compose {
            let draft = draft.clone();
            self.compose = Compose::Message;
            // Restored, not typed: no typing notice.
            self.set_draft(draft, window, cx);
        }
    }

    /// Where the message being composed goes, taking the next place in
    /// this chat's send order; shows that place (the thread, or the end).
    fn send_route(&mut self, cx: &mut Context<Self>) -> SendRoute {
        let (thread_root, reply_to) = match std::mem::replace(&mut self.compose, Compose::Message) {
            Compose::Reply { event_id, .. } => (None, Some(event_id)),
            Compose::ThreadReply { root, reply_to, .. } => (Some(root), reply_to),
            // An edit stays open beside a voice message.
            other => {
                self.compose = other;
                (None, None)
            }
        };
        let thread = thread_root.as_ref().and_then(|root| self.timeline_for(Some(root)));
        match &thread_root {
            Some(root) => self.expand_thread(root.clone(), cx),
            None => self.scroller.update(cx, |s, cx| s.scroll_to_end(cx)),
        }
        let (done, turn) = tokio::sync::oneshot::channel();
        SendRoute {
            previous: self.send_turn.replace(turn),
            _done: done,
            main: self.timeline.clone(),
            thread_root,
            thread,
            reply_to,
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_owned();
        if let Compose::Edit { thread, item, .. } = &self.compose {
            if text.is_empty() {
                return;
            }
            let Some(timeline) = self.timeline_for(thread.as_ref()) else {
                return;
            };
            let item = item.clone();
            self.leave_edit(window, cx);
            self.report_failure(async move { timeline.edit(&item, &text).await }, window, cx);
            cx.notify();
            return;
        }
        if text.is_empty() && self.attachments.is_empty() {
            return;
        }
        let uploads: Vec<Upload> = self.attachments.drain(..).map(|a| a.upload).collect();
        let mentions = std::mem::take(&mut self.mentions);
        self.mention_query = None;
        if self.typing_sent.take().is_some() {
            self.send_typing(false, cx);
        }
        let mut route = self.send_route(cx);
        self.composer.update(cx, |state, cx| state.clean(window, cx));
        self.report_failure(
            async move {
                let timeline = route.timeline().await?;
                let mut reply_to = route.reply_to.take();
                if uploads.is_empty() {
                    return timeline.send_text(&text, reply_to, &mentions).await;
                }
                // One file carries the text as its caption; with several, the
                // text goes first as its own message.
                let caption = (uploads.len() == 1 && !text.is_empty()).then(|| text.clone());
                if uploads.len() > 1 && !text.is_empty() {
                    timeline.send_text(&text, reply_to.take(), &mentions).await?;
                }
                for (ix, upload) in uploads.into_iter().enumerate() {
                    let caption = if ix == 0 { caption.clone() } else { None };
                    timeline.send_attachment(upload, caption, reply_to.take()).await?;
                }
                Ok(())
            },
            window,
            cx,
        );
        cx.notify();
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update(cx, |this, cx| this.attach_paths(paths, cx)).ok();
            }
        })
        .detach();
    }

    fn attach_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if !meta.is_file() {
                continue;
            }
            let name =
                path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "file".to_owned());
            let is_image = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()));
            self.attachments.push(Attachment {
                preview: is_image.then(|| ImageSource::from(path.clone())),
                upload: Upload::File(path),
                name: name.into(),
                size: meta.len(),
            });
        }
        cx.notify();
    }

    fn attach_image(&mut self, image: Image, cx: &mut Context<Self>) {
        let filename = format!("Pasted image.{}", image.format.extension());
        self.attachments.push(Attachment {
            name: filename.clone().into(),
            size: image.bytes.len() as u64,
            upload: Upload::Data { bytes: image.bytes.clone(), filename },
            preview: Some(ImageSource::Image(Arc::new(image))),
        });
        cx.notify();
    }

    /// Images and files on the clipboard become attachments; text pastes
    /// into the composer as usual.
    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_focused(window, cx) {
            return;
        }
        if matches!(self.compose, Compose::Edit { .. }) {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else { return };
        let mut attached = false;
        // Copied files first; then an image, which on macOS may come with a
        // link or path as text that gpui would paste instead.
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(paths) = entry {
                self.attach_paths(paths.paths().to_vec(), cx);
                attached = true;
            }
        }
        #[cfg(target_os = "macos")]
        if !attached && let Some(image) = crate::clipboard::image() {
            self.attach_image(image, cx);
            attached = true;
        }
        if !attached {
            for entry in item.entries() {
                if let ClipboardEntry::Image(image) = entry {
                    self.attach_image(image.clone(), cx);
                    attached = true;
                }
            }
        }
        if attached {
            cx.stop_propagation();
            self.focus_composer(window, cx);
        }
    }

    /// The files waiting to be sent, above the composer.
    fn attachment_strip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.attachments.is_empty() {
            return None;
        }
        Some(h_flex().px_4().pt_3().gap_2().flex_wrap().children(self.attachments.iter().enumerate().map(
            |(ix, attachment)| {
                let thumb = match &attachment.preview {
                    Some(source) => {
                        img(source.clone()).size(px(40.)).rounded_md().object_fit(ObjectFit::Cover).into_any_element()
                    }
                    None => div()
                        .size(px(40.))
                        .rounded_md()
                        .bg(theme::accent())
                        .text_color(theme::on_accent())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(Lucide::FileText).size(px(20.)))
                        .into_any_element(),
                };
                h_flex()
                    .id(("attachment", ix))
                    .gap_2()
                    .p_1()
                    .pr_2()
                    .max_w(px(260.))
                    .rounded_lg()
                    .bg(theme::hover())
                    .child(thumb)
                    .child(
                        v_flex().min_w_0().child(div().text_small().truncate().child(attachment.name.clone())).child(
                            div().text_caption().text_color(theme::text_muted()).child(format::bytes(attachment.size)),
                        ),
                    )
                    .child(
                        div()
                            .id(("remove-attachment", ix))
                            .flex_none()
                            .cursor_pointer()
                            .text_color(theme::text_muted())
                            .hover(|this| this.text_color(theme::text()))
                            .child(Icon::new(Lucide::X).size(px(16.)))
                            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                                if event.standard_click() && ix < this.attachments.len() {
                                    this.attachments.remove(ix);
                                    cx.notify();
                                }
                            })),
                    )
            },
        )))
    }

    fn compose_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (icon, title, text) = match &self.compose {
            Compose::Message => return None,
            Compose::Reply { name, text, .. } => (Lucide::Reply, format!("Reply to {name}"), text.clone()),
            Compose::Edit { text, .. } => (Lucide::Pencil, "Edit message".to_owned(), text.clone()),
            Compose::ThreadReply { reply_to: Some(_), name, text, .. } => {
                (Lucide::Reply, format!("Reply to {name} in thread"), text.clone())
            }
            Compose::ThreadReply { reply_to: None, name, text, .. } => {
                (Lucide::MessagesSquare, format!("Reply in {name}'s thread"), text.clone())
            }
        };
        Some(
            h_flex()
                .px_4()
                .pt_2()
                .gap_3()
                .child(Icon::new(icon).size(px(20.)).text_color(theme::accent()))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .border_l_2()
                        .border_color(theme::accent())
                        .pl_2()
                        .child(
                            div().text_small().font_weight(FontWeight::SEMIBOLD).text_color(theme::link()).child(title),
                        )
                        .child(div().text_small().truncate().child(text)),
                )
                .child(
                    div()
                        .id("cancel-compose")
                        .cursor_pointer()
                        .text_color(theme::text_muted())
                        .hover(|this| this.text_color(theme::text()))
                        .child(Icon::new(Lucide::X).size(px(18.)))
                        .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                            if event.standard_click() {
                                this.cancel_compose(window, cx);
                            }
                        })),
                ),
        )
    }

    /// The header's menu in a narrow window: jump to a date, the threads.
    fn more_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let button = Button::new("chat-more")
            .ghost()
            .icon(Icon::new(Lucide::Ellipsis))
            .selected(self.calendar.is_some() || self.thread_list.is_some())
            .on_hover(super::float::tip("More"));
        super::float::dropdown("chat-more-menu", button, false, move |menu, _, _| {
            let (calendar, threads) = (view.clone(), view.clone());
            menu.item(PopupMenuItem::new("Jump to Date…").icon(Lucide::CalendarDays).on_click(move |_, window, cx| {
                calendar
                    .update(cx, |this, cx| {
                        this.thread_list = None;
                        this.toggle_calendar(window, cx);
                    })
                    .ok();
            }))
            .item(PopupMenuItem::new("Threads").icon(Lucide::MessagesSquare).on_click(
                move |_, _, cx| {
                    threads
                        .update(cx, |this, cx| {
                            this.calendar = None;
                            this.toggle_thread_list(cx);
                        })
                        .ok();
                },
            ))
        })
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let typing = match self.typing.as_slice() {
            [] => None,
            [_] if self.room.is_direct => Some("typing…".to_owned()),
            [one] => Some(format!("{one} is typing…")),
            [one, two] => Some(format!("{one} and {two} are typing…")),
            [one, rest @ ..] => Some(format!("{one} and {} others are typing…", rest.len())),
        };
        let subtitle: SharedString = match typing.clone() {
            Some(text) => text.into(),
            None if self.room.is_direct => match self.presence {
                Some(work_chat_core::people::Presence::Online) => "online".into(),
                Some(work_chat_core::people::Presence::Away) => "away".into(),
                Some(work_chat_core::people::Presence::LastSeen(secs)) => last_seen(secs).into(),
                None => "direct chat".into(),
            },
            None => {
                let members = match self.room.members {
                    0 => "group".to_owned(),
                    n => format::members(n),
                };
                if self.room.is_encrypted { members.into() } else { format!("{members} \u{b7} not encrypted").into() }
            }
        };
        h_flex()
            .id("chat-header")
            .relative()
            .child(super::window::drag::area())
            .h(px(super::layout::HEADER_HEIGHT))
            .flex_none()
            .px_4()
            .gap_3()
            .bg(theme::panel_bg())
            .border_b_1()
            .border_color(theme::divider())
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
                                        .on_hover(super::float::tip("End-to-end encrypted")),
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
                this.child(
                    Button::new("start-call")
                        .ghost()
                        .icon(Icon::new(Lucide::Phone))
                        .on_hover(super::float::tip("Call"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.confirm_call(window, cx);
                        })),
                )
            })
            .child(
                Button::new("open-find")
                    .ghost()
                    .icon(Icon::new(Lucide::Search))
                    .on_hover(super::float::tip("Search in this chat"))
                    .selected(self.find.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.toggle_find(window, cx);
                    })),
            )
            // Alone in a narrow window, the rarer two wait in a menu, so the
            // chat's name has room.
            .when(self.back, |this| this.child(self.more_menu(cx)))
            .when(!self.back, |this| {
                this.child(
                    Button::new("open-calendar")
                        .ghost()
                        .icon(Icon::new(Lucide::CalendarDays))
                        .on_hover(super::float::tip("Jump to date"))
                        .selected(self.calendar.is_some())
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.thread_list = None;
                            this.toggle_calendar(window, cx);
                        })),
                )
                .child(
                    Button::new("open-thread-list")
                        .ghost()
                        .icon(Icon::new(Lucide::MessagesSquare))
                        .on_hover(super::float::tip("Threads"))
                        .selected(self.thread_list.is_some())
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.calendar = None;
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

/// A voice message being recorded; dropping it throws the audio away.
struct Recording {
    /// While still recording.
    recorder: Option<crate::audio::Recorder>,
    /// Once stopped: the audio and its sample rate.
    taken: Option<(Vec<f32>, f64)>,
    preview: Option<crate::audio::Player>,
    /// See `ChatView::recording_ticker`.
    _ticker: Task<()>,
}

impl Drop for Recording {
    fn drop(&mut self) {
        if let Some((samples, _)) = &mut self.taken {
            samples.iter_mut().for_each(|s| *s = 0.0);
        }
    }
}

/// "last seen 5 minutes ago", roughly.
fn last_seen(secs: u64) -> String {
    match secs {
        0..60 => "last seen just now".to_owned(),
        60..3600 => format!("last seen {} min ago", secs / 60),
        3600..86_400 => format!("last seen {} h ago", secs / 3600),
        _ => match secs / 86_400 {
            1 => "last seen yesterday".to_owned(),
            days if days < 7 => format!("last seen {days} days ago"),
            _ => "last seen a long time ago".to_owned(),
        },
    }
}

/// A one-line quote of a message for the composer banner.
fn preview_text(event: &EventEntry) -> String {
    event.text().map(|text| text.lines().next().unwrap_or_default().to_owned()).unwrap_or_else(|| match &event.body {
        work_chat_core::timeline::EventBody::Image(_) => "🖼 Photo".to_owned(),
        work_chat_core::timeline::EventBody::Video(_) => "🎬 Video".to_owned(),
        work_chat_core::timeline::EventBody::File(item) | work_chat_core::timeline::EventBody::Audio(item) => {
            format!("📎 {}", item.filename)
        }
        _ => "Message".to_owned(),
    })
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.maybe_paginate(cx);

        let context = Rc::new(RowContext {
            items: self.items.clone(),
            threads: self
                .threads
                .iter()
                .map(|(root, state)| (root.clone(), (state.items.clone(), state.loading)))
                .collect(),
            is_direct: self.room.is_direct,
            highlight: self.highlight.clone(),
            seen_upto: self.rows.seen_upto,
            notice_runs: self.rows.notice_runs.clone(),
            unread_line: self.rows.unread_line,
            expanded_notices: self.expanded_notices.clone(),
            swipe: message::SwipeState {
                dragging: self.swipe.as_ref().and_then(|swipe| {
                    let pull = swipe.gesture.pull()?;
                    Some((swipe_id(&swipe.target), swipe_shown(pull), swipe.gesture.armed()))
                }),
                back: self.swipe_back.clone(),
            },
        });
        let view = cx.entity().downgrade();
        let timeline = MessageScroller::new("timeline", self.scroller.clone(), move |ix, _, cx| {
            message::render_row(&context, ix, view.clone(), cx)
        })
        // Our own button: the library's lets a click through to a link under it.
        .jump_button(false)
        // Rows space and inset themselves: room changes in a row sit
        // closer, and the unread line runs from edge to edge.
        .with_row_style(StyleRefinement::default().pb(px(0.)).px(px(0.)))
        .size_full();

        let body = if let Some(error) = &self.error.clone().filter(|_| self.timeline.is_none()) {
            div().p_6().text_color(theme::danger()).child(error.clone()).into_any_element()
        } else if self.timeline.is_none() || self.opening_at_message || self.pending_restore.is_some() {
            div().size_full().flex().items_center().justify_center().child(Spinner::new()).into_any_element()
        } else {
            timeline.into_any_element()
        };

        let banner = self.compose_banner(cx);
        let successor = self.session.successor(&self.room.id);
        let replaced = successor.is_some();
        let strip = self.attachment_strip(cx);
        let editing = matches!(self.compose, Compose::Edit { .. });
        let has_content = !self.attachments.is_empty() || !self.composer.read(cx).value().trim().is_empty();
        let history = self.edit_history_dialog(cx);
        // The dialogs sit outside the part with the composer's key handlers,
        // so Escape, arrows or paste in a dialog never act on the composer.
        let chat = v_flex()
            .size_full()
            .relative()
            .bg(theme::chat_bg())
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.attach_paths(paths.paths().to_vec(), cx);
                this.focus_composer(window, cx);
            }))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(theme::hover()))
            .capture_action(cx.listener(Self::paste))
            .capture_action(cx.listener(Self::composer_escape))
            .capture_action(cx.listener(Self::composer_up))
            .capture_action(cx.listener(Self::composer_down))
            .capture_action(cx.listener(Self::composer_enter))
            .capture_action(cx.listener(Self::composer_tab))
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
                    .child(self.swipe_end_listener(cx))
                    .child(body)
                    // Over the timeline's top right corner.
                    .children(self.thread_list_panel(cx).map(|panel| {
                        motion::fade_in("thread-list", motion::QUICK, div().absolute().top_2().right_2().child(panel))
                    }))
                    .children(self.calendar_panel(cx).map(|panel| {
                        motion::fade_in("calendar", motion::QUICK, div().absolute().top_2().right_2().child(panel))
                    }))
                    .children(self.sticky_date())
                    .children(self.jump_to_latest(cx))
                    // Below the date, when both show.
                    .when(self.paginating, |this| {
                        this.child(div().absolute().top(px(44.)).w_full().flex().justify_center().child(Spinner::new()))
                    }),
            )
            .when_some(self.error.clone().filter(|_| self.timeline.is_some()), |this, error| {
                this.child(div().px_4().py_1().text_small().text_color(theme::danger()).child(error))
            })
            // A panel as the header is, set off from the timeline.
            .child(
                v_flex()
                    .flex_none()
                    .relative()
                    .bg(theme::panel_bg())
                    .border_t_1()
                    .border_color(theme::divider())
                    .children(self.identity_banner(cx))
                    .children(banner.map(|banner| motion::rise_in("compose-banner", div().child(banner))))
                    .children(strip.map(|strip| motion::rise_in("attachment-strip", div().child(strip))))
                    .when_some(successor, |this, (link, reason)| {
                        this.child(
                            h_flex()
                                .px_4()
                                .py_3()
                                .gap_3()
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(div().child("This room has been replaced and is no longer active."))
                                        .children(reason.map(|reason| {
                                            div().text_small().text_color(theme::text_muted()).child(reason)
                                        })),
                                )
                                .child(Button::new("open-successor").primary().label("Go to the new room").on_click(
                                    cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenLink(link.clone()))),
                                )),
                        )
                    })
                    .children(self.recording_bar(cx))
                    .when(!replaced && self.recording.is_none(), |this| {
                        this.child(
                            h_flex()
                                .min_h(px(super::layout::HEADER_HEIGHT))
                                .pl_2()
                                // The 32 px button at the end sits as far from
                                // the right edge as from the top and bottom.
                                .pr_3()
                                .py_2()
                                .gap_1()
                                .when(!editing, |this| {
                                    let view = cx.entity().downgrade();
                                    let button =
                                        Button::new("attach").ghost().icon(Icon::new(Lucide::Paperclip).size(px(22.)));
                                    this.child(super::float::dropdown(
                                        "attach-menu",
                                        button,
                                        true,
                                        move |menu, _, _| {
                                            let (files, poll) = (view.clone(), view.clone());
                                            let live = |label: &'static str, minutes: u64| {
                                                let view = view.clone();
                                                PopupMenuItem::new(format!("Live location for {label}"))
                                                    .icon(Icon::new(Lucide::MapPin))
                                                    .on_click(move |_, window, cx| {
                                                        let view = view.clone();
                                                        super::float::in_parent(window, cx, move |window, cx| {
                                                            view.update(cx, |this, cx| {
                                                                this.confirm_live_share(
                                                                    Duration::from_secs(minutes * 60),
                                                                    label,
                                                                    window,
                                                                    cx,
                                                                )
                                                            })
                                                            .ok();
                                                        });
                                                    })
                                            };
                                            menu.item(
                                                PopupMenuItem::new("Photo or file\u{2026}")
                                                    .icon(Icon::new(Lucide::Paperclip))
                                                    .on_click(move |_, _, cx| {
                                                        files.update(cx, |this, cx| this.pick_files(cx)).ok();
                                                    }),
                                            )
                                            .item(
                                                PopupMenuItem::new("Poll\u{2026}")
                                                    .icon(Icon::new(Lucide::ChartBar))
                                                    .on_click(move |_, window, cx| {
                                                        let poll = poll.clone();
                                                        super::float::in_parent(window, cx, move |window, cx| {
                                                            poll.update(cx, |this, cx| {
                                                                this.open_poll_dialog(window, cx)
                                                            })
                                                            .ok();
                                                        });
                                                    }),
                                            )
                                            .separator()
                                            .item(live("15 minutes", 15))
                                            .item(live("1 hour", 60))
                                            .item(live("8 hours", 8 * 60))
                                        },
                                    ))
                                })
                                // Plain text on the panel, no field frame.
                                .child(
                                    div()
                                        .flex_1()
                                        .key_context("Composer")
                                        .child(Textarea::new(&self.composer).appearance(false).token(mention_chip)),
                                )
                                .when(editing || has_content, |this| {
                                    this.child(
                                        Button::new("send")
                                            .ghost()
                                            .flex_none()
                                            .icon(
                                                Icon::new(if editing { Lucide::Check } else { Lucide::Send })
                                                    .size(px(22.))
                                                    .text_color(theme::link()),
                                            )
                                            .on_hover(super::float::tip(if editing { "Save" } else { "Send" }))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.send(window, cx);
                                                this.focus_composer(window, cx);
                                            })),
                                    )
                                })
                                .when(!editing && !has_content, |this| {
                                    this.child(
                                        Button::new("record-voice")
                                            .ghost()
                                            .flex_none()
                                            .icon(Icon::new(Lucide::Mic).size(px(22.)))
                                            .on_hover(super::float::tip("Record a voice message"))
                                            .on_click(
                                                cx.listener(|this, _, window, cx| this.start_recording(window, cx)),
                                            ),
                                    )
                                }),
                        )
                    })
                    // Over the timeline, just above the composer; last, so
                    // it paints over the composer's parts too.
                    .children(self.mention_list(cx).map(|list| {
                        div()
                            .absolute()
                            .left_2()
                            .right_2()
                            .bottom_full()
                            .mb_1()
                            .child(motion::rise_in("mention-list", list))
                    })),
            );
        div().size_full().relative().child(chat).children(history).children(self.poll_dialog.clone())
    }
}

impl ChatView {
    /// Every loaded photo and video, oldest first; replies of expanded
    /// threads follow their root.
    pub fn media_gallery(&self) -> Vec<GalleryItem> {
        fn media(event: &EventEntry) -> Option<GalleryItem> {
            let (item, is_video) = match &event.body {
                EventBody::Image(item) => (item, false),
                EventBody::Video(item) => (item, true),
                _ => return None,
            };
            Some(GalleryItem {
                item: item.clone(),
                is_video,
                sender_name: event.sender_name.clone(),
                timestamp: event.timestamp,
            })
        }
        let mut gallery = Vec::new();
        for event in self.items.iter().filter_map(TimelineEntry::as_event) {
            gallery.extend(media(event));
            let Some(root) = &event.event_id else { continue };
            if let Some(thread) = self.threads.get(root) {
                gallery.extend(
                    thread
                        .items
                        .iter()
                        .filter_map(TimelineEntry::as_event)
                        .filter(|reply| reply.event_id.as_ref() != Some(root))
                        .filter_map(media),
                );
            }
        }
        gallery
    }
}

/// A mention in the composer as a chip (Settings → Appearance): a pill in
/// the text's colours swapped, accent-coloured while selected. A little
/// shorter than the line, so chips on lines next to each other don't
/// touch; the label's line is the pill's height, which centres it.
fn mention_chip(chip: &InlineTokenContext, _: &mut Window, _: &mut gpui::App) -> gpui::Div {
    let selected = chip.is_selected();
    let height = (chip.line_height() - px(2.)).max(px(1.));
    div().flex().items_center().h(chip.line_height()).max_w(chip.available_width()).child(
        div()
            .h(height)
            .line_height(height)
            .min_w_0()
            .px_1()
            .rounded_full()
            .bg(if selected { theme::accent() } else { theme::text() })
            .text_color(if selected { theme::on_accent() } else { theme::chat_bg() })
            .font_weight(gpui::FontWeight::MEDIUM)
            .truncate()
            .child(chip.token().label().clone()),
    )
}

/// The `@name` the text ends with, if any: an `@` at the start or after a
/// space, followed by at most a few words.
fn mention_at(before_cursor: &str) -> Option<MentionQuery> {
    let start = before_cursor.rfind('@')?;
    let preceded_ok = before_cursor[..start].chars().next_back().is_none_or(char::is_whitespace);
    let query = &before_cursor[start + 1..];
    let words = query.split(' ').count();
    if !preceded_ok || query.contains('\n') || query.starts_with(' ') || words > 3 || query.len() > 40 {
        return None;
    }
    Some(MentionQuery { start, query: query.to_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A swiped message follows the fingers up to the reply distance and
    /// stops there; a pull to the right does not move it.
    #[test]
    fn a_swipe_stops_at_the_reply_distance() {
        assert_eq!(swipe_shown(-20.), 0.);
        assert_eq!(swipe_shown(30.), 30.);
        assert_eq!(swipe_shown(SWIPE_REPLY), SWIPE_REPLY);
        assert_eq!(swipe_shown(400.), SWIPE_REPLY);
    }

    #[test]
    fn finds_the_name_being_typed() {
        assert!(mention_at("hello").is_none());
        let query = mention_at("hi @an").unwrap();
        assert_eq!((query.start, query.query.as_str()), (3, "an"));
        assert_eq!(mention_at("@").unwrap().query, "");
        assert_eq!(mention_at("cc @Ann Le").unwrap().query, "Ann Le");
        // An e-mail address is not a mention.
        assert!(mention_at("mail me@exa").is_none());
        assert!(mention_at("@ x").is_none());
        assert!(mention_at("@a\nb").is_none());
    }
}
