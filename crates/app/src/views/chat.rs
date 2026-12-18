//! One open room: header, timeline (with threads expanded inline under their
//! root message) and composer.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, ClickEvent, ClipboardEntry, ClipboardItem, Context,
    DispatchPhase, ElementId, Entity, EventEmitter, ExternalPaths, FontWeight, Image, ImageSource,
    InteractiveElement as _, IntoElement, ListOffset, MouseButton, ObjectFit, ParentElement as _, PathPromptOptions,
    Pixels, Point, Render, ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Task, TouchPhase, Window, canvas, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{
        Enter as InputEnter, Escape as InputEscape, IndentInline, InlineToken, InlineTokenContext, Input, InputEvent,
        InputState, MoveDown, MoveUp, Paste, Textarea, TextareaState,
    },
    menu::PopupMenuItem,
    notification::Notification,
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    Feed, OwnedEventId, OwnedRoomId, OwnedUserId, Session, Vector, VectorDiff,
    links::Permalink,
    people::Person,
    pins::PinnedMessage,
    rooms::RoomEntry,
    search::MessageHit,
    timeline::{ChangeKind, EventBody, EventEntry, ItemId, MediaItem, Mention, RoomTimeline, TimelineEntry, Upload},
};

use super::scroller::{Scrolled, Scroller, ScrollerState};
use super::swipe::{Moved, Swipe, Toward};
use super::{
    avatar::avatar,
    message,
    modal::{self, Modal},
    ui::{self, ListItem},
    viewer::GalleryItem,
};
use crate::theme::TextScale as _;
use crate::{format, motion, runtime, theme};

/// A batch of changes to a timeline's rows.
type Diffs = Vec<VectorDiff<TimelineEntry>>;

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

/// Keeps presses on something floating over the timeline from reaching
/// the messages under it, where they would open a link or start a
/// selection.
fn swallow_pointer<E: gpui::InteractiveElement>(element: E) -> E {
    element
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// An icon button with a larger icon than [`ui::icon_button`]'s: the main
/// controls of the bar under the chat (the composer, a recording).
fn bar_button(id: impl Into<ElementId>, icon: Lucide, size: f32, tip: impl Into<SharedString>) -> Button {
    ui::icon_button(id, icon, tip).icon(Icon::new(icon).size(px(size)))
}

/// A panel's heading over the timeline (the threads, the calendar): its
/// title, then the button that closes it.
fn panel_header(title: impl IntoElement, close: Button) -> gpui::Div {
    h_flex().child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(title)).child(close)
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
        let main = self.main.take().ok_or_else(|| anyhow::anyhow!(t!("chat-room-not-open")))?;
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

/// What rendering the rows needs that depends on all of them, worked out
/// once each time the rows change rather than on every frame.
#[derive(Default)]
pub struct RowFacts {
    /// The kinds of room change hidden when these were worked out.
    hidden_changes: BTreeSet<ChangeKind>,
    /// Per row, whether the user hides it (Settings → Appearance).
    pub hidden: Vec<bool>,
    /// The row of the latest message someone else has read; our messages
    /// up to it show as read.
    pub seen_upto: Option<usize>,
    /// Per row, the run of room changes it folds into.
    pub notice_runs: Vec<Option<message::NoticeRun>>,
    /// The unread line shows: a message (not just room changes) is under it.
    pub unread_line: bool,
}

/// What rendering a row needs besides the row itself.
pub struct RowContext {
    pub items: Vector<TimelineEntry>,
    pub threads: HashMap<OwnedEventId, (Vector<TimelineEntry>, bool)>,
    pub is_direct: bool,
    /// A message just jumped to.
    pub highlight: Option<OwnedEventId>,
    pub rows: Rc<RowFacts>,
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
    /// Opened with unread messages: scroll to the oldest of them once the
    /// unread line is loaded. Holds how many were unread at opening (read
    /// receipts sent meanwhile change the room's count) and the pages loaded
    /// looking for the line.
    pending_unread: Option<(u64, usize)>,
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
    scroller: Entity<ScrollerState>,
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
    rows: Rc<RowFacts>,
    /// The header has a back button: the chat list doesn't fit beside it.
    back: bool,
    composer: Entity<TextareaState>,
    /// Whether the composer was empty when last seen, to re-render when that flips.
    composer_empty: bool,
    compose: Compose,
    attachments: Vec<Attachment>,
    /// A page of older messages on its way.
    paging: Option<Paging>,
    /// Waits for the rows of a page the server answered without them yet.
    landing: Option<Task<()>>,
    at_start: bool,
    /// After a failed page of history, scrolling up retries from then on.
    paginate_retry_at: Option<std::time::Instant>,
    error: Option<SharedString>,
    last_read_receipt: Option<Instant>,
    /// A receipt held back by the throttle, sent when it allows.
    read_later: Option<Task<()>>,
    /// Messages count as read only while the window is in front.
    window_active: bool,
    /// Opens the timeline, then follows it.
    _timeline: Option<Task<()>>,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<ChatEvent> for ChatView {}

/// The date of the top messages, shown while scrolling, like Telegram. It
/// is the date of whatever row is on top when drawn, so it keeps up with
/// the list however it moved.
#[derive(Default)]
struct StickyDate {
    shown: bool,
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
const PAGE: u16 = 100;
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
/// How long a page the server answered may take to bring its rows, before
/// it is taken as one that added none (only reactions and edits).
const PAGE_LANDING: Duration = Duration::from_millis(100);

/// A page of older messages on its way: its rows are in once the oldest
/// message then has rows over it.
#[derive(Clone, Debug)]
struct Paging {
    oldest: Option<OwnedEventId>,
    /// That message's row then, or the row count when there was none.
    row: usize,
    answered: bool,
}

/// How many pages back a jump to a date may load.
const DATE_PAGES: usize = 50;
/// At most this many pages of a thread are loaded when it is expanded.
const THREAD_PAGES: usize = 10;

/// Where a chat was scrolled to when it was left.
#[derive(Clone, Debug)]
pub struct ScrollSpot {
    place: Place,
    /// The newest message then: a newer one means the chat opens at its end.
    newest: Option<OwnedEventId>,
}

/// Where the reader is in the chat, held by a message rather than a row
/// number, so it survives rows coming and going.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    /// The message at the top of the view, or the first one under it.
    anchor: OwnedEventId,
    /// Rows over the anchor in the top of the view (a date, the unread line).
    rows_above: usize,
    /// How far the top row is scrolled out of view.
    offset: Pixels,
}

/// A timeline row, as far as keeping the reader's place goes.
#[derive(Clone, Copy, PartialEq)]
enum Row<'a> {
    /// A message, with its ID once the server has it.
    Message(Option<&'a OwnedEventId>),
    /// A date, the unread line or the start of the chat.
    Other,
}

impl<'a> Row<'a> {
    fn of(item: &'a TimelineEntry) -> Self {
        match item.as_event() {
            Some(event) => Self::Message(event.event_id.as_ref()),
            None => Self::Other,
        }
    }
}

impl Place {
    /// The place with `top` at the top of the view.
    fn at<'a>(rows: impl Iterator<Item = Row<'a>>, top: ListOffset) -> Option<Self> {
        let (rows_above, anchor) = rows.skip(top.item_ix).enumerate().find_map(|(above, row)| match row {
            Row::Message(Some(id)) => Some((above, id.clone())),
            _ => None,
        })?;
        Some(Self { anchor, rows_above, offset: top.offset_in_item })
    }

    /// Where the list shows this place again, once its message is among
    /// `rows`. When the rows over the message changed (a date went), the
    /// message goes to the top.
    fn offset_in<'a>(&self, rows: impl Iterator<Item = Row<'a>> + Clone) -> Option<ListOffset> {
        let ix = rows.clone().position(|row| row == Row::Message(Some(&self.anchor)))?;
        let same_rows = ix
            .checked_sub(self.rows_above)
            .filter(|&top| rows.skip(top).take(self.rows_above).all(|row| row == Row::Other));
        Some(match same_rows {
            Some(top) => ListOffset { item_ix: top, offset_in_item: self.offset },
            None => ListOffset { item_ix: ix, offset_in_item: px(0.) },
        })
    }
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
        cx.observe_global::<crate::settings::AppSettings>(|this, cx| {
            if crate::settings::get(cx).hidden_changes != this.rows.hidden_changes {
                this.items_changed(cx);
                let rows = this.items.len();
                this.scroller.update(cx, |s, cx| s.remeasure_items(0..rows, cx));
                cx.notify();
            }
        })
        .detach();
        let scroller = cx.new(|cx| ScrollerState::new(0, cx));
        // Re-render on scroll, to notice when the top is reached.
        cx.observe(&scroller, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&scroller, |this, _, Scrolled, cx| this.scrolled(cx)).detach();
        // Re-render when images arrive.
        cx.observe(&crate::media::MediaCache::global(cx), |_, _, cx| cx.notify()).detach();

        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .placeholder(t!("chat-composer-placeholder"))
                .submit_on_enter(true)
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

        let pending_unread = (room.unread > 0).then_some((room.unread, 0));
        let mut this = Self {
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
            pending_unread,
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
            rows: Rc::default(),
            back: false,
            composer,
            composer_empty: true,
            attachments: Vec::new(),
            compose: Compose::Message,
            paging: None,
            landing: None,
            paginate_retry_at: None,
            at_start: false,
            error: None,
            last_read_receipt: None,
            read_later: None,
            window_active: window.is_window_active(),
            _timeline: None,
            _tasks: vec![typing_task, identity_task, pins_task, can_pin_task, requests_task],
        };
        this.open_timeline(cx);
        this
    }

    /// Open the room's timeline and follow it; again after it failed to.
    fn open_timeline(&mut self, cx: &mut Context<Self>) {
        let (session, room_id) = (self.session.clone(), self.room.id.clone());
        let open = async move {
            let timeline = session.open_timeline(&room_id).await?;
            let (items, feed) = timeline.subscribe().await;
            anyhow::Ok((Arc::new(timeline), items, feed))
        };
        let opened = |this: &mut Self, opened: anyhow::Result<_>, cx: &mut Context<Self>| match opened {
            Ok((timeline, items)) => {
                this.scroller.update(cx, |s, cx| s.reset(Vector::len(&items), cx));
                this.items = items;
                this.timeline = Some(timeline);
                this.rows_moved(cx);
            }
            Err(error) => {
                // The reader sees a plain message and a retry; the log
                // keeps the details.
                tracing::warn!("could not open a chat: {error:#}");
                this.error = Some(t!("chat-open-failed").into());
                cx.notify();
            }
        };
        self.error = None;
        self._timeline = Some(Self::follow_timeline(cx, open, opened, |this, diffs, cx| {
            // The list keeps the row at the top of the view in place, but
            // older messages go in after the first row (the SDK keeps its
            // first date there): scrolled to the very top, they would push
            // the message being read down out of view. Keep the message.
            let place = this.place(cx);
            for diff in diffs {
                this.apply(diff, cx);
            }
            if let Some(place) = place {
                this.go_to(&place, cx);
            }
            if this.paging.as_ref().is_some_and(|paging| paging.answered && this.page_in(paging)) {
                this.page_done(true, cx);
            }
            this.rows_moved(cx);
        }));
        cx.notify();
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

    /// Open a timeline on tokio, then hand it and its rows (or the error)
    /// to `opened`, and each batch of changes to `changed`, while the chat
    /// is open.
    fn follow_timeline(
        cx: &mut Context<Self>,
        open: impl Future<Output = anyhow::Result<(Arc<RoomTimeline>, Vector<TimelineEntry>, Feed<Diffs>)>> + Send + 'static,
        opened: impl FnOnce(&mut Self, anyhow::Result<(Arc<RoomTimeline>, Vector<TimelineEntry>)>, &mut Context<Self>)
        + 'static,
        mut changed: impl FnMut(&mut Self, Diffs, &mut Context<Self>) + 'static,
    ) -> Task<()> {
        let open = runtime::spawn(cx, open);
        cx.spawn(async move |this, cx| {
            let (result, feed) = match open.await.flatten() {
                Ok((timeline, items, feed)) => (Ok((timeline, items)), Some(feed)),
                Err(error) => (Err(error), None),
            };
            let opened = this.update(cx, |this, cx| opened(this, result, cx));
            let Some(mut feed) = feed.filter(|_| opened.is_ok()) else { return };
            while let Some(diffs) = feed.next().await {
                if this.update(cx, |this, cx| changed(this, diffs, cx)).is_err() {
                    break;
                }
            }
        })
    }

    /// The main timeline's rows came or changed.
    fn rows_moved(&mut self, cx: &mut Context<Self>) {
        self.items_changed(cx);
        self.mark_read(cx);
        self.try_reveal(cx);
        cx.notify();
    }

    /// The rows changed: work out what rendering them needs, and ask for
    /// the reply counts of threads new among them.
    fn items_changed(&mut self, cx: &mut Context<Self>) {
        let items = &self.items;
        let hidden_changes = crate::settings::get(cx).hidden_changes.clone();
        let hidden = message::hidden_rows(items, &hidden_changes);
        self.rows = Rc::new(RowFacts {
            seen_upto: items.iter().rposition(|item| item.as_event().is_some_and(|event| !event.seen_by.is_empty())),
            notice_runs: message::notice_runs(items, &hidden),
            hidden,
            hidden_changes,
            unread_line: items
                .iter()
                .skip_while(|item| !matches!(item, TimelineEntry::ReadMarker))
                .any(|item| item.as_event().is_some_and(|event| !event.is_service())),
        });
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
        let Some(timeline) = self.timeline.clone() else { return };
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
            let (timeline, id) = (timeline.clone(), root.clone());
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

    /// The reader scrolled: show the date of the top row, and fade it out
    /// once scrolling stops.
    fn scrolled(&mut self, cx: &mut Context<Self>) {
        self.sticky_date.shown = true;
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
                this.sticky_date.shown = false;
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
            .flex()
            .items_center()
            .justify_center()
            .map(theme::card)
            .rounded_full()
            .shadow_md()
            .text_color(theme::text_muted())
            .hover(|this| this.text_color(theme::text()).bg(theme::hover()))
            .cursor_pointer()
            .map(swallow_pointer)
            .child(Icon::new(Lucide::ArrowDown))
            .on_hover(super::float::tip(t!("chat-latest-messages")))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
            }));
        Some(motion::fade_in("jump-to-latest-in", motion::QUICK, button).into_any_element())
    }

    /// The day of the row on top: its message's, or the date line's it is.
    /// Past the last row (the list is about to snap to its end), the newest.
    fn top_day(&self, cx: &App) -> Option<u64> {
        let top = self.scroller.read(cx).logical_scroll_top().item_ix;
        let day = |item: &TimelineEntry| match item {
            TimelineEntry::DateDivider { timestamp } => Some(*timestamp),
            TimelineEntry::Event(event) => Some(event.timestamp),
            _ => None,
        };
        self.items.iter().skip(top).find_map(day).or_else(|| self.items.iter().rev().find_map(day))
    }

    fn sticky_date(&self, cx: &App) -> Option<AnyElement> {
        if !self.sticky_date.shown {
            return None;
        }
        let label: SharedString = format::day(self.top_day(cx)?).into();
        let pill = div()
            .absolute()
            .top_2()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(ui::pill(label).id("sticky-date-pill").map(swallow_pointer).shadow_md());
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
        let waiting = self.paginate_retry_at.is_some_and(|at| Instant::now() < at);
        // Less than a screen above: by the heights the page just loaded
        // took once laid out, so a page of short messages or hidden room
        // changes is followed by another.
        let near_top = self.scroller.read(cx).needs_more_above();
        if self.paging.is_none() && !self.at_start && !waiting && near_top {
            self.paginate(cx);
        }
    }

    /// Load one page of older messages; a jump waiting for older messages
    /// then goes on, whoever asked for the page. A failure (often just the
    /// network) doesn't count as reaching the start: scrolling up tries
    /// again a little later.
    ///
    /// The page is done once the server answered and its rows are in, in
    /// either order: the SDK hands them to the timeline on its own, so they
    /// may come after the answer. Only then is the next page considered,
    /// once they're laid out ([`ScrollerState::needs_more_above`]).
    fn paginate(&mut self, cx: &mut Context<Self>) {
        let Some(timeline) = self.timeline.clone() else { return };
        let oldest = self.items.iter().find_map(|item| item.as_event()?.event_id.clone());
        let row = oldest.as_ref().and_then(|id| self.row_of(id)).unwrap_or(self.items.len());
        self.paging = Some(Paging { oldest, row, answered: false });
        let task = runtime::spawn(cx, async move { timeline.paginate_backwards(PAGE).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.flatten();
            this.update(cx, |this, cx| this.page_answered(result, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    fn page_answered(&mut self, result: anyhow::Result<bool>, cx: &mut Context<Self>) {
        let Some(paging) = self.paging.as_mut() else { return };
        paging.answered = true;
        match result {
            Err(error) => {
                tracing::warn!("pagination failed: {error:#}");
                self.paginate_retry_at = Some(Instant::now() + Duration::from_secs(5));
                self.page_done(false, cx);
            }
            Ok(reached_start) => {
                self.paginate_retry_at = None;
                self.at_start = reached_start;
                let paging = self.paging.clone();
                if paging.is_some_and(|paging| self.page_in(&paging)) {
                    self.page_done(true, cx);
                } else {
                    // A page of reactions and edits adds no rows; wait a
                    // little for rows, then take it as such.
                    self.landing = Some(Self::after(cx, PAGE_LANDING, |this, cx| this.page_done(true, cx)));
                }
            }
        }
    }

    /// Whether the rows of `paging` are in: the oldest message then has
    /// rows over it now.
    fn page_in(&self, paging: &Paging) -> bool {
        match &paging.oldest {
            Some(id) => self.row_of(id).is_some_and(|row| row > paging.row),
            None => self.items.len() > paging.row,
        }
    }

    fn page_done(&mut self, loaded: bool, cx: &mut Context<Self>) {
        self.paging = None;
        self.landing = None;
        if self.pending_reveal.is_some()
            || self.pending_date.is_some()
            || self.pending_restore.is_some()
            || self.pending_unread.is_some()
        {
            self.continue_reveal(loaded, cx);
        }
        cx.notify();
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
            self.pending_unread = None;
            self.opening_at_message = false;
            self.flash_error(t!("chat-load-older-failed"), cx);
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
                self.read_later = Some(Self::after(cx, wait, |this, cx| {
                    this.read_later = None;
                    this.mark_read(cx);
                }));
            }
            return;
        }
        let Some(timeline) = self.timeline.clone() else { return };
        self.last_read_receipt = Some(Instant::now());
        runtime::spawn(cx, async move { timeline.mark_as_read().await }).detach();
    }

    // Coming back to where the chat was left -------------------------------

    /// Where the chat is scrolled to, or nothing when it shows its end.
    pub fn scroll_spot(&self, cx: &App) -> Option<ScrollSpot> {
        self.timeline.as_ref()?;
        Some(ScrollSpot { place: self.place(cx)?, newest: self.newest_message() })
    }

    /// Where the reader is, or nothing when the chat shows its end.
    fn place(&self, cx: &App) -> Option<Place> {
        let scroller = self.scroller.read(cx);
        if !scroller.is_scrolled_up() {
            return None;
        }
        Place::at(self.items.iter().map(Row::of), scroller.logical_scroll_top())
    }

    /// Show `place` again, if its message is loaded; returns whether it is.
    fn go_to(&mut self, place: &Place, cx: &mut Context<Self>) -> bool {
        let Some(offset) = place.offset_in(self.items.iter().map(Row::of)) else { return false };
        self.scroller.update(cx, |s, cx| s.scroll_to_offset(offset, cx));
        true
    }

    /// Scroll back to `spot` once its part is loaded, unless a message came
    /// in since: then the chat stays at its end.
    pub fn restore(&mut self, spot: ScrollSpot, cx: &mut Context<Self>) {
        self.pending_unread = None;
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
        if self.go_to(&spot.place, cx) {
            self.pending_restore = None;
            return;
        }
        if self.paging.is_some() {
            return;
        }
        if self.at_start || pages >= REVEAL_PAGES {
            self.pending_restore = None;
            return;
        }
        self.pending_restore = Some((spot, pages + 1));
        self.paginate(cx);
    }

    /// Opened with unread messages: put the unread line, and the oldest
    /// unread message under it, at the top of the view, loading older
    /// history until the line shows up.
    fn try_unread(&mut self, cx: &mut Context<Self>) {
        let Some((unread, pages)) = self.pending_unread else { return };
        if self.timeline.is_none() {
            return;
        }
        if let Some(ix) = self.items.iter().position(|item| matches!(item, TimelineEntry::ReadMarker)) {
            self.pending_unread = None;
            if self.rows.unread_line {
                self.scroller.update(cx, |s, cx| s.scroll_to_item(ix, cx));
            }
            return;
        }
        if self.paging.is_some() {
            return;
        }
        // With more messages loaded than were unread, the line would be among
        // them. It isn't when they were read elsewhere, which moves the count
        // but not the line: the chat stays at its end.
        let messages =
            self.items.iter().filter(|item| item.as_event().is_some_and(|event| !event.is_service())).count();
        if self.at_start || pages >= REVEAL_PAGES || messages as u64 > unread {
            self.pending_unread = None;
            return;
        }
        self.pending_unread = Some((unread, pages + 1));
        self.paginate(cx);
    }

    // Jumping to a message -------------------------------------------------

    /// Scroll to a message (expanding its thread), loading older history
    /// until it shows up.
    pub fn reveal(&mut self, event_id: OwnedEventId, thread_root: Option<OwnedEventId>, cx: &mut Context<Self>) {
        self.pending_reveal = None;
        self.pending_restore = None;
        self.pending_unread = None;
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
                self.flash_error(t!("chat-no-messages-since"), cx);
                return;
            };
            if !reached && !self.at_start {
                self.flash_error(t!("chat-history-too-short"), cx);
            }
            let shown = self.items[ix].as_event().and_then(|event| event.event_id.clone());
            self.show_row(ix, shown, cx);
            return;
        }
        if self.paging.is_some() {
            return;
        }
        self.pending_date = Some((timestamp, pages + 1));
        self.paginate(cx);
    }

    /// Scroll to a row and light up its message for a moment.
    fn show_row(&mut self, ix: usize, event_id: Option<OwnedEventId>, cx: &mut Context<Self>) {
        self.scroller.update(cx, |s, cx| s.scroll_to_item(ix, cx));
        self.highlight = event_id.clone();
        Self::after(cx, motion::HIGHLIGHT, move |this, cx| {
            if this.highlight == event_id {
                this.highlight = None;
                cx.notify();
            }
        })
        .detach();
        cx.notify();
    }

    fn try_reveal(&mut self, cx: &mut Context<Self>) {
        self.try_unread(cx);
        self.try_restore(cx);
        self.try_reveal_date(cx);
        let Some((event_id, thread_root, pages)) = self.pending_reveal.clone() else { return };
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
            self.flash_error(t!("chat-message-too-far"), cx);
            return;
        }
        if self.paging.is_some() {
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
        Self::after(cx, Duration::from_secs(5), move |this, cx| {
            if this.error.as_ref() == Some(&message) {
                this.error = None;
                cx.notify();
            }
        })
        .detach();
    }

    /// Run `f` on the chat after `delay`, if it is still open; dropping
    /// the task cancels it.
    fn after(
        cx: &mut Context<Self>,
        delay: Duration,
        f: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, f).ok();
        })
    }

    // Threads -------------------------------------------------------------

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
        let Some(main) = self.timeline.clone() else { return };
        let thread_root = root.clone();
        let open = async move {
            let thread = main.open_thread(thread_root).await?;
            let (items, feed) = thread.subscribe().await;
            // Load the whole thread; changes queue up in the feed meanwhile.
            for _ in 0..THREAD_PAGES {
                if thread.paginate_backwards(50).await? {
                    break;
                }
            }
            anyhow::Ok((Arc::new(thread), items, feed))
        };
        let (key, changed) = (root.clone(), root.clone());
        let opened = move |this: &mut Self, opened: anyhow::Result<_>, cx: &mut Context<Self>| {
            if let Err(error) = &opened {
                tracing::warn!("could not open a thread: {error:#}");
            }
            if let Some(state) = this.threads.get_mut(&key) {
                match opened {
                    Ok((thread, items)) => (state.timeline, state.items) = (Some(thread), items),
                    Err(_) => state.loading = false,
                }
            }
            this.thread_changed(&key, cx);
        };
        let mut first = true;
        let task = Self::follow_timeline(cx, open, opened, move |this, diffs, cx| {
            let first = std::mem::take(&mut first);
            if let Some(state) = this.threads.get_mut(&changed) {
                for diff in diffs {
                    diff.apply(&mut state.items);
                }
                if first {
                    state.loading = false;
                }
            }
            this.thread_changed(&changed, cx);
        });
        self.threads
            .insert(root.clone(), ThreadState { timeline: None, items: Vector::new(), loading: true, _task: task });
        // The pagination diffs arrive in one batch; stop showing the spinner
        // even if the thread was already complete and none arrive.
        let key = root.clone();
        Self::after(cx, Duration::from_secs(3), move |this, cx| {
            if let Some(state) = this.threads.get_mut(&key)
                && state.timeline.is_some()
            {
                state.loading = false;
                this.thread_changed(&key, cx);
            }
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
            let timeline = timeline.ok_or_else(|| anyhow::anyhow!(t!("chat-not-open")))?;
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
        let pinned = self.pinned.iter().any(|p| &p.event_id == event_id);
        self.can_pin.then_some(if pinned { MessageAction::Unpin } else { MessageAction::Pin })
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
        self.report_failure(async move { session.answer_join_request(&room_id, &user_id, admit).await }, window, cx);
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
                let Some(timeline) = this.timeline.clone() else {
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
                            this.report_failure(async move { session.accept_identity(&user_id).await }, window, cx);
                        })),
                ),
        )
    }

    // Swipe to reply --------------------------------------------------------

    /// A trackpad scroll over a message (`nested`: one inside a thread).
    /// Returns whether the swipe took it, so the timeline must not scroll.
    pub fn swipe_scroll(&mut self, target: &Target, nested: bool, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        let ScrollDelta::Pixels(delta) = event.delta else { return false };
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
        let Some(mut swipe) = self.swipe.take() else { return };
        let Some((pull, reply)) = swipe.gesture.release(phase) else { return };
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
        match (action, event.event_id.clone()) {
            (MessageAction::Reply | MessageAction::ReplyInThread, Some(event_id)) => {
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
            (MessageAction::Edit, _) => {
                let text = event.text().unwrap_or_default().to_owned();
                let (thread, item, draft) = (target.thread.clone(), event.item_id.clone(), self.draft(cx));
                self.compose = Compose::Edit { thread, item, text: text.clone(), draft };
                self.composer.update(cx, |state, cx| state.set_value(text, window, cx));
                self.focus_composer(window, cx);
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
                self.report_failure(set, window, cx);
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
                let Some(timeline) = self.timeline_for(target.thread.as_ref()) else { return };
                let item = target.event.item_id.clone();
                let send = async move {
                    match action {
                        MessageAction::Retry => timeline.retry_send(&item).await,
                        _ => timeline.discard_unsent(&item).await,
                    }
                };
                self.report_failure(send, window, cx);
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
        let Some(timeline) = self.timeline_for(target.thread.as_ref()) else { return };
        let item = target.event.item_id.clone();
        let key = key.to_owned();
        self.report_failure(async move { timeline.toggle_reaction(&item, &key).await }, window, cx);
    }

    fn confirm_delete(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let (title, text) = (t!("chat-delete-confirm-title"), t!("chat-delete-confirm-description"));
        super::confirm(window, cx, view, title, text, t!("common-delete"), true, move |this, window, cx| {
            let Some(timeline) = this.timeline_for(target.thread.as_ref()) else { return };
            let item = target.event.item_id.clone();
            this.report_failure(async move { timeline.redact(&item).await }, window, cx);
        });
    }

    fn confirm_end_poll(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let (title, text) = (t!("chat-end-poll-confirm-title"), t!("chat-end-poll-confirm-description"));
        super::confirm(window, cx, view, title, text, t!("common-end-poll"), false, move |this, window, cx| {
            let Some(timeline) = this.timeline_for(target.thread.as_ref()) else { return };
            let Some(poll) = target.event.event_id.clone() else { return };
            this.report_failure(async move { timeline.end_poll(&poll).await }, window, cx);
        });
    }

    /// Start recording a voice message, asking for the microphone first if
    /// macOS hasn't been asked yet.
    fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::audio::{MicAccess, microphone_access, request_microphone};
        match microphone_access() {
            MicAccess::Allowed => self.begin_recording(window, cx),
            MicAccess::Denied => window.push_notification(
                Notification::error(t!("chat-microphone-off", turn_on = crate::audio::turn_on())),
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
            window.push_notification(Notification::info(t!("chat-voice-too-short")), cx);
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
        let discard = bar_button("cancel-recording", Lucide::Trash, 20., t!("common-discard")).on_click(cx.listener(
            |this, _, _, cx| {
                this.recording = None;
                cx.notify();
            },
        ));
        let send = Button::new("send-recording")
            .primary()
            .icon(Icon::new(Lucide::Send).size(px(18.)))
            .label(t!("common-send"))
            .on_click(cx.listener(|this, _, window, cx| this.send_recording(window, cx)));
        let bar = h_flex().min_h(px(super::layout::HEADER_HEIGHT)).px_4().gap_3().child(discard);
        let Some(recorder) = &recording.recorder else {
            // Recorded: listen before sending.
            let seconds = recording.taken.as_ref().map_or(0.0, |(s, rate)| s.len() as f64 / rate);
            let (playing, position) =
                recording.preview.as_ref().map_or((false, 0.0), |p| (p.is_playing(), p.position()));
            let played = crate::playback::played(position, seconds);
            let (icon, tip) =
                if playing { (Lucide::Pause, t!("chat-voice-pause")) } else { (Lucide::Play, t!("chat-voice-listen")) };
            return Some(
                bar.child(
                    bar_button("preview-recording", icon, 20., tip)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_preview(cx))),
                )
                .child(ui::progress(played as f32, theme::link()).flex_1())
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
            bar.child(motion::pulse("recording-dot", div().size(px(10.)).rounded_full().bg(theme::danger())))
                .child(div().w(px(48.)).text_body().child(format::duration(seconds as u64)))
                .child(ui::progress(level, theme::link()).flex_1())
                .when(at_limit, |this| this.child(ui::muted(t!("chat-voice-limit"))))
                .child(
                    bar_button("stop-recording", Lucide::Square, 18., t!("chat-voice-stop"))
                        .on_click(cx.listener(|this, _, window, cx| this.review_recording(window, cx))),
                )
                .child(send)
                .into_any_element(),
        )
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
        let due = match self.typing_sent {
            Some(at) => !typing || at.elapsed() > Duration::from_secs(3),
            None => typing,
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
            let later = items.iter().rev().take(items.len() - at).filter_map(TimelineEntry::as_event);
            for user in later.flat_map(|later| &later.seen_by) {
                if *user != event.sender && !seen.contains(user) {
                    seen.push(user.clone());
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
        let Some(person) = self.mention_choices().get(ix.unwrap_or(self.mention_ix)).cloned() else { return false };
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
                let face = avatar(person.user_id.as_str(), person.display_name(), person.avatar.as_ref(), px(28.), cx);
                // The name and the address on one line, as a compact pick.
                ListItem::new(("mention", ix))
                    .gap_2()
                    .px_3()
                    .py_1()
                    .rounded_lg()
                    .selected(ix == self.mention_ix)
                    .leading(face)
                    .child(div().truncate().child(super::name::label(person.display_name(), theme::text_muted())))
                    .child(ui::muted(person.user_id.to_string()).truncate())
                    .on_click(cx.listener(move |this, _, window, cx| {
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
            let Some(timeline) = self.timeline_for(thread.as_ref()) else { return };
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
            prompt: Some(t!("chat-attach-prompt").into()),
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
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| t!("chat-attach-fallback-name"));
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
        let filename = t!("chat-pasted-image", extension = image.format.extension());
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
        if self.find_focused(window, cx) || matches!(self.compose, Compose::Edit { .. }) {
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
                        v_flex()
                            .min_w_0()
                            .child(div().text_small().truncate().child(attachment.name.clone()))
                            .child(ui::caption(format::bytes(attachment.size))),
                    )
                    .child(ui::close_button(("remove-attachment", ix)).flex_none().on_click(cx.listener(
                        move |this, event: &ClickEvent, _, cx| {
                            if event.standard_click() && ix < this.attachments.len() {
                                this.attachments.remove(ix);
                                cx.notify();
                            }
                        },
                    )))
            },
        )))
    }

    fn compose_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (icon, title, text) = match &self.compose {
            Compose::Message => return None,
            Compose::Reply { name, text, .. } => {
                (Lucide::Reply, t!("chat-reply-to", name = name.as_str()), text.clone())
            }
            Compose::Edit { text, .. } => (Lucide::Pencil, t!("chat-edit-message"), text.clone()),
            Compose::ThreadReply { reply_to: Some(_), name, text, .. } => {
                (Lucide::Reply, t!("chat-reply-to-in-thread", name = name.as_str()), text.clone())
            }
            Compose::ThreadReply { reply_to: None, name, text, .. } => {
                (Lucide::MessagesSquare, t!("chat-reply-in-thread-of", name = name.as_str()), text.clone())
            }
        };
        Some(
            ListItem::new("compose-banner")
                .px_4()
                .pt_2()
                .leading(Icon::new(icon).size(px(20.)).text_color(theme::accent()))
                .child(ui::quote(title, text).flex_1())
                .child(ui::close_button("cancel-compose").on_click(cx.listener(
                    |this, event: &ClickEvent, window, cx| {
                        if event.standard_click() {
                            this.cancel_compose(window, cx);
                        }
                    },
                ))),
        )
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

    /// The row to write in: the attach menu, the text, then the button
    /// that sends (or saves an edit), or records a voice message.
    fn composer_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let editing = matches!(self.compose, Compose::Edit { .. });
        let sends = editing || !self.attachments.is_empty() || !self.composer.read(cx).value().trim().is_empty();
        let (id, icon, tip) = match (editing, sends) {
            (true, _) => ("send", Lucide::Check, t!("common-save")),
            (false, true) => ("send", Lucide::Send, t!("common-send")),
            (false, false) => ("record-voice", Lucide::Mic, t!("chat-record-voice-tip")),
        };
        h_flex()
            .min_h(px(super::layout::HEADER_HEIGHT))
            .pl_2()
            // The 32 px button at the end sits as far from the right edge as
            // from the top and bottom.
            .pr_3()
            .py_2()
            .gap_1()
            .when(!editing, |this| this.child(self.attach_menu(cx)))
            // Plain text on the panel, no field frame.
            .child(
                div()
                    .flex_1()
                    .key_context("Composer")
                    .child(Textarea::new(&self.composer).appearance(false).token(mention_chip)),
            )
            .child(
                ui::icon_button(id, icon, tip)
                    .flex_none()
                    .icon(Icon::new(icon).size(px(22.)).when(sends, |icon| icon.text_color(theme::link())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if sends {
                            this.send(window, cx);
                            this.focus_composer(window, cx);
                        } else {
                            this.start_recording(window, cx);
                        }
                    })),
            )
    }

    /// What can go with a message: files, a poll, where the user is for a
    /// while.
    fn attach_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        let button = bar_button("attach", Lucide::Paperclip, 22., t!("chat-attach-prompt"));
        super::float::dropdown("attach-menu", button, true, move |menu, _, _| {
            let files = view.clone();
            let live = |label: String, minutes: u64| {
                let duration = Duration::from_secs(minutes * 60);
                PopupMenuItem::new(t!("chat-live-menu", duration = label.as_str()))
                    .icon(Icon::new(Lucide::MapPin))
                    .on_click(message::in_chat(&view, move |this, window, cx| {
                        this.confirm_live_share(duration, &label, window, cx)
                    }))
            };
            menu.item(PopupMenuItem::new(t!("chat-attach-file")).icon(Icon::new(Lucide::Paperclip)).on_click(
                move |_, _, cx| {
                    files.update(cx, |this, cx| this.pick_files(cx)).ok();
                },
            ))
            .item(
                PopupMenuItem::new(t!("chat-attach-poll"))
                    .icon(Icon::new(Lucide::ChartBar))
                    .on_click(message::in_chat(&view, Self::open_poll_dialog)),
            )
            .separator()
            .item(live(t!("chat-live-15m"), 15))
            .item(live(t!("chat-live-1h"), 60))
            .item(live(t!("chat-live-8h"), 8 * 60))
        })
    }

    /// In place of the composer once the room was replaced: the way to the
    /// new one.
    fn successor_bar(&self, cx: &mut Context<Self>) -> Option<ListItem> {
        let (link, reason) = self.session.successor(&self.room.id)?;
        Some(
            ListItem::new("room-replaced")
                .wrap()
                .px_4()
                .py_3()
                .title(t!("chat-replaced"))
                .when_some(reason, |row, reason| row.detail(reason))
                .child(
                    Button::new("open-successor")
                        .primary()
                        .label(t!("chat-open-successor"))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenLink(link.clone())))),
                ),
        )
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

/// A one-line quote of a message for the composer banner.
fn preview_text(event: &EventEntry) -> String {
    use work_chat_core::timeline::{EventBody, Summary};
    let summary = match (event.text(), &event.body) {
        (Some(text), _) => Summary::Text(text.to_owned()).first_line(),
        (None, EventBody::Image(_)) => Summary::Photo,
        (None, EventBody::Video(_)) => Summary::Video,
        (None, EventBody::File(item) | EventBody::Audio(item)) => Summary::File(item.filename.clone()),
        _ => Summary::Message,
    };
    crate::summary::summary(&summary)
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
            rows: self.rows.clone(),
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
        // Rows space and inset themselves: room changes in a row sit closer,
        // and the unread line runs from edge to edge.
        let timeline = Scroller::new("timeline", self.scroller.clone(), move |ix, _, cx| {
            message::render_row(&context, ix, view.clone(), cx)
        })
        .size_full();

        let body = if let Some(error) = &self.error.clone().filter(|_| self.timeline.is_none()) {
            ui::centered(
                v_flex().items_center().gap_3().p_6().child(ui::muted(error.clone())).child(
                    gpui_component::button::Button::new("open-chat-again")
                        .outline()
                        .label(t!("common-try-again"))
                        .on_click(cx.listener(|this, _, _, cx| this.open_timeline(cx))),
                ),
            )
            .into_any_element()
        } else if self.timeline.is_none() || self.opening_at_message || self.pending_restore.is_some() {
            ui::centered(Spinner::new()).into_any_element()
        } else {
            timeline.into_any_element()
        };

        let banner = self.compose_banner(cx);
        let successor = self.successor_bar(cx);
        let replaced = successor.is_some();
        let strip = self.attachment_strip(cx);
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
                    .children(self.sticky_date(cx))
                    .children(self.jump_to_latest(cx))
                    // Below the date, when both show.
                    .when(self.paging.is_some(), |this| {
                        this.child(div().absolute().top(px(44.)).w_full().flex().justify_center().child(Spinner::new()))
                    }),
            )
            .when_some(self.error.clone().filter(|_| self.timeline.is_some()), |this, error| {
                this.child(ui::error(error).px_4().py_1())
            })
            // A panel as the header is, set off from the timeline.
            .child(
                v_flex()
                    .flex_none()
                    .relative()
                    .map(theme::bottom_bar)
                    .children(self.identity_banner(cx))
                    .children(banner.map(|banner| motion::rise_in("compose-banner", div().child(banner))))
                    .children(strip.map(|strip| motion::rise_in("attachment-strip", div().child(strip))))
                    .children(successor)
                    .children(self.recording_bar(cx))
                    .when(!replaced && self.recording.is_none(), |this| this.child(self.composer_bar(cx)))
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

    /// Older messages go in after the first date; the message read at the
    /// very top stays where it was.
    #[test]
    fn the_message_read_keeps_its_place_as_older_ones_load() {
        let ids: Vec<OwnedEventId> = (0..6).map(|n| format!("$e{n}:x").try_into().unwrap()).collect();
        let message = |n: usize| Row::Message(Some(&ids[n]));
        let top = ListOffset { item_ix: 0, offset_in_item: px(5.) };
        // A date, then e3, e4: the date is at the top, 5px of it out of view.
        let before = [Row::Other, message(3), message(4)];
        let place = Place::at(before.into_iter(), top).unwrap();
        assert_eq!(place, Place { anchor: ids[3].clone(), rows_above: 1, offset: px(5.) });

        // Older messages from another day: a date over e3 again, so e3 stays to the pixel.
        let other_day = [Row::Other, message(0), message(1), Row::Other, message(3), message(4)];
        let at = place.offset_in(other_day.into_iter()).unwrap();
        assert_eq!((at.item_ix, at.offset_in_item), (3, px(5.)));

        // From the same day: the date over e3 moved up to e0, so e3 goes to the top.
        let same_day = [Row::Other, message(0), message(1), message(2), message(3), message(4)];
        let at = place.offset_in(same_day.into_iter()).unwrap();
        assert_eq!((at.item_ix, at.offset_in_item), (4, px(0.)));

        // Not loaded: nothing to go to.
        assert!(place.offset_in([Row::Other, message(4)].into_iter()).is_none());
        // A local echo (no ID yet) is no anchor.
        let echo = Place::at([Row::Message(None), message(5)].into_iter(), ListOffset::default()).unwrap();
        assert_eq!((echo.anchor, echo.rows_above), (ids[5].clone(), 1));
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
