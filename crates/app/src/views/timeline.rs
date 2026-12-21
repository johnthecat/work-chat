//! A room's messages: the scrolling list, with threads expanded inline under
//! their root message, and what floats over it (the date, the way back to
//! the newest message).
//!
//! A view of its own, drawn cached by the chat ([`super::chat::ChatView`]):
//! the composer's cursor blinking, or the header changing, redraws neither
//! the list nor its rows.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, Context, DispatchPhase, ElementId, Entity,
    EventEmitter, InteractiveElement as _, IntoElement, ListOffset, MouseButton, ParentElement as _, Pixels, Render,
    ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement as _, Styled as _, Task, TouchPhase, Window,
    canvas, div, prelude::FluentBuilder as _, px,
};
use gpui_component::{Icon, spinner::Spinner, v_flex};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    Feed, OwnedEventId, OwnedRoomId, OwnedUserId, Session, Vector, VectorDiff,
    people::Person,
    rooms::RoomEntry,
    timeline::{ChangeKind, EventBody, EventEntry, RoomTimeline, TimelineEntry},
};

use super::chat::{ChatEvent, MessageAction, Target, report_failure};
use super::scroller::{Scrolled, Scroller, ScrollerState};
use super::swipe::{Moved, Swipe, Toward};
use super::{message, ui, viewer::GalleryItem};
use crate::{format, motion, runtime, theme};

/// A message's menu item was chosen, or a message swiped to reply: what to
/// do is up to the chat, as it involves the composer or a dialog.
pub struct MessageRequest {
    pub action: MessageAction,
    pub target: Target,
}

/// The open search's matches, marked in the messages.
struct Found {
    hits: HashSet<OwnedEventId>,
    words: Vec<String>,
}

/// A batch of changes to a timeline's rows.
type Diffs = Vec<VectorDiff<TimelineEntry>>;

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

pub struct TimelineView {
    session: Session,
    room_id: OwnedRoomId,
    is_direct: bool,
    /// A date being jumped to (ms since the epoch), and pages loaded so far.
    pending_date: Option<(u64, usize)>,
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
    /// People shown by id (who read or reacted to a message), as the room
    /// knows them; loaded as needed.
    people: HashMap<OwnedUserId, Person>,
    people_loading: HashSet<OwnedUserId>,
    timeline: Option<Arc<RoomTimeline>>,
    items: Vector<TimelineEntry>,
    threads: HashMap<OwnedEventId, ThreadState>,
    /// Reply counts from the server, by thread root; `None` while asking.
    thread_counts: HashMap<OwnedEventId, Option<u32>>,
    scroller: Entity<ScrollerState>,
    /// The date floating over the messages while they scroll.
    sticky_date: StickyDate,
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
    /// Messages (by key) whose spoilers the user clicked open.
    revealed_spoilers: HashSet<String>,
    /// The chat's search, while it has matches.
    found: Option<Found>,
    /// Pinned messages, for their menus to offer Unpin.
    pinned: HashSet<OwnedEventId>,
    /// The user may pin and unpin messages.
    can_pin: bool,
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
}

impl EventEmitter<ChatEvent> for TimelineView {}
impl EventEmitter<MessageRequest> for TimelineView {}

impl TimelineView {
    pub fn new(session: Session, room: &RoomEntry, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&crate::playback::Playback::global(cx), |_, _, cx| cx.notify()).detach();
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
        cx.observe_window_activation(window, |this, window, cx| {
            this.window_active = window.is_window_active();
            if this.window_active {
                // Catch up on what arrived while away.
                this.last_read_receipt = None;
                this.mark_read(cx);
            }
        })
        .detach();

        let mut this = Self {
            session,
            room_id: room.id.clone(),
            is_direct: room.is_direct,
            pending_date: None,
            pending_restore: None,
            pending_unread: (room.unread > 0).then_some((room.unread, 0)),
            opening_at_message: false,
            pending_reveal: None,
            reveal_lookup: None,
            highlight: None,
            people: HashMap::new(),
            people_loading: HashSet::new(),
            timeline: None,
            items: Vector::new(),
            threads: HashMap::new(),
            thread_counts: HashMap::new(),
            scroller,
            sticky_date: StickyDate::default(),
            swipe: None,
            swipe_nested: false,
            swipe_back: None,
            swipe_count: 0,
            expanded_notices: HashSet::new(),
            rows: Rc::default(),
            revealed_spoilers: HashSet::new(),
            found: None,
            pinned: HashSet::new(),
            can_pin: false,
            paging: None,
            landing: None,
            paginate_retry_at: None,
            at_start: false,
            error: None,
            last_read_receipt: None,
            read_later: None,
            window_active: window.is_window_active(),
            _timeline: None,
        };
        this.open_timeline(cx);
        this
    }

    /// A direct chat may be marked as one only once the server told about
    /// the people in it.
    pub fn set_direct(&mut self, is_direct: bool, cx: &mut Context<Self>) {
        if self.is_direct != is_direct {
            self.is_direct = is_direct;
            cx.notify();
        }
    }

    /// The chat is being closed: what was read stays read next time (the
    /// "unread messages" line moves).
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if self.last_read_receipt.is_some()
            && let Some(timeline) = self.timeline.clone()
        {
            runtime::spawn(cx, async move { timeline.mark_fully_read().await }).detach();
        }
    }

    /// A message's action, for the chat to carry out.
    pub fn message_action(&mut self, action: MessageAction, target: Target, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(MessageRequest { action, target });
    }

    /// Jump to the first message on or after `timestamp` (ms since the
    /// epoch), loading history until it reaches that far.
    pub fn jump_to_date(&mut self, timestamp: u64, cx: &mut Context<Self>) {
        self.pending_date = Some((timestamp, 0));
        self.pending_restore = None;
        self.try_reveal(cx);
        cx.notify();
    }

    /// Jump to a thread's first message and open the thread under it.
    pub fn open_thread(&mut self, root: OwnedEventId, cx: &mut Context<Self>) {
        self.expand_thread(root.clone(), cx);
        self.reveal(root, None, cx);
        cx.notify();
    }

    /// Show the room's end, as a message is sent.
    pub fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
    }

    /// The newest message of ours that can still be edited, for ↑ in an
    /// empty composer.
    pub fn last_own_editable(&self) -> Option<Arc<EventEntry>> {
        self.items
            .iter()
            .rev()
            .filter_map(|item| match item {
                TimelineEntry::Event(event) => Some(event),
                _ => None,
            })
            .find(|event| event.is_own && event.can_edit && event.text().is_some())
            .cloned()
    }

    /// Mark the open search's matches in the messages (`words` are what was
    /// searched for), or nothing once it closes.
    pub fn set_found(&mut self, found: Option<(HashSet<OwnedEventId>, Vec<String>)>, cx: &mut Context<Self>) {
        self.found = found.map(|(hits, words)| Found { hits, words });
        cx.notify();
    }

    /// The searched words to mark in a message, when it is a match of the
    /// open search.
    pub fn find_highlight(&self, event_id: &OwnedEventId) -> Option<Vec<String>> {
        let found = self.found.as_ref().filter(|found| found.hits.contains(event_id))?;
        (!found.words.is_empty()).then(|| found.words.clone())
    }

    /// The room's pinned messages, and whether the user may pin; only
    /// menus read them, so nothing is redrawn.
    pub fn set_pins(&mut self, pinned: HashSet<OwnedEventId>, can_pin: bool) {
        self.pinned = pinned;
        self.can_pin = can_pin;
    }

    /// Whether the menu offers Pin or Unpin for this message, if either.
    pub fn pin_action(&self, event_id: &OwnedEventId) -> Option<MessageAction> {
        let pinned = self.pinned.contains(event_id);
        self.can_pin.then_some(if pinned { MessageAction::Unpin } else { MessageAction::Pin })
    }

    /// Run `f` on the view after `delay`, if it is still open; dropping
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

    /// Open the room's timeline and follow it; again after it failed to.
    fn open_timeline(&mut self, cx: &mut Context<Self>) {
        let (session, room_id) = (self.session.clone(), self.room_id.clone());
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
        let (session, room_id, id) = (self.session.clone(), self.room_id.clone(), event_id.clone());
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

    pub fn toggle_thread(&mut self, root: OwnedEventId, cx: &mut Context<Self>) {
        if self.threads.remove(&root).is_some() {
            self.thread_changed(&root, cx);
        } else {
            self.expand_thread(root, cx);
        }
    }

    pub fn expand_thread(&mut self, root: OwnedEventId, cx: &mut Context<Self>) {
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

    pub fn timeline_for(&self, thread: Option<&OwnedEventId>) -> Option<Arc<RoomTimeline>> {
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

    pub fn spoilers_revealed(&self, key: &str) -> bool {
        self.revealed_spoilers.contains(key)
    }

    pub fn reveal_spoilers(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.revealed_spoilers.insert(key.to_owned()) {
            cx.notify();
        }
    }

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
        report_failure(async move { timeline.toggle_reaction(&item, &key).await }, window, cx);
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
        let (session, room_id) = (self.session.clone(), self.room_id.clone());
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

impl Render for TimelineView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.maybe_paginate(cx);

        let context = Rc::new(RowContext {
            items: self.items.clone(),
            threads: self
                .threads
                .iter()
                .map(|(root, state)| (root.clone(), (state.items.clone(), state.loading)))
                .collect(),
            is_direct: self.is_direct,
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
        let list = Scroller::new("timeline", self.scroller.clone(), move |ix, _, cx| {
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
            list.into_any_element()
        };

        v_flex()
            .size_full()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(self.swipe_end_listener(cx))
                    .child(body)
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
    }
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
}
