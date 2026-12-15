//! Rendering one timeline row: bubbles, service lines and date pills. A
//! thread's replies render inside its root's bubble.

use std::{rc::Rc, sync::Arc};

use gpui::{
    AnimationExt as _, AnyElement, App, ClickEvent, ClipboardItem, Context, FontWeight, HitboxBehavior, Image,
    ImageSource, InteractiveElement as _, IntoElement, LongPressEvent, MouseButton, MouseUpEvent, ObjectFit,
    ParentElement as _, Pixels, Point, ScrollEvent, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, TouchPhase, WeakEntity, Window, canvas, div, img, prelude::FluentBuilder as _, px, relative,
};
use gpui_component::{
    ActiveTheme as _, Icon, Sizable as _, ThemeStyled as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{PopupMenu, PopupMenuItem},
    text::{TextView, TextViewStyle},
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    OwnedEventId, OwnedUserId, Vector,
    links::Permalink,
    media::{Media, MediaSize},
    timeline::{
        ChangeKind, EventBody, EventEntry, MediaItem, Reaction, ReplyPreview, RoomChange, SendState, Shield, TextKind,
        ThreadSummary, TimelineEntry, Undecryptable,
    },
};

use super::{
    avatar::avatar,
    chat::{ChatEvent, ChatView, MessageAction, RowContext, Target},
    float, name,
    ui::{self, ListItem},
};
use crate::theme::TextScale as _;
use crate::{
    format,
    media::{MediaCache, MediaState},
    motion, theme,
};

const AVATAR: f32 = 34.;
/// Between a sender's avatar and their message.
const AVATAR_GAP: f32 = 8.;
/// On each side of a message's row, within the row's inset.
const MESSAGE_INSET: f32 = 4.;
const MAX_MEDIA: f32 = 380.;
/// A picture at least this wide gives its bubble its width; a narrower one
/// would squeeze its caption.
const MEDIA_SETS_WIDTH: f32 = 200.;
/// Messages closer together than this from one sender form a group.
const GROUP_GAP_MS: u64 = 5 * 60 * 1000;

/// Reactions offered in the message menu.
const QUICK_REACTIONS: [&str; 8] = ["👍", "❤️", "😂", "😮", "😢", "🎉", "🙏", "👀"];

// Rows carry no space of their own: [`gap_above`] puts it between them,
// from what is on either side, so that whatever sits between two rows has
// as much room above as below. A little within one sender's group, more
// between groups, most around dates.
/// Between groups, and around room changes and the unread line.
const GROUP_GAP: f32 = 10.;
/// Between the messages of one group.
const IN_GROUP_GAP: f32 = 2.;
/// Between room changes in a row, so that several sit close.
const NOTICE_GAP: f32 = 4.;
/// Around a date or the start of the conversation.
const DATE_GAP: f32 = 14.;
/// Messages younger than this rise into place when shown.
const JUST_ARRIVED_MS: u64 = 2000;
/// Under the newest row, above the composer.
const BOTTOM_GAP: f32 = 10.;
/// On each side of a row, except the unread line.
const ROW_INSET: f32 = 12.;

pub fn render_row(context: &RowContext, ix: usize, view: WeakEntity<ChatView>, cx: &mut App) -> AnyElement {
    let kind = row_kind(context, ix);
    let gap = kind.map_or(0., |kind| {
        let above = (0..ix).rev().find_map(|i| row_kind(context, i));
        gap_between(above, kind)
    });
    div()
        .pt(px(gap))
        // The list gives rows no side padding, so the unread line can run
        // from edge to edge; every other row keeps its inset.
        .when(kind != Some(RowKind::Unread), |this| this.px(px(ROW_INSET)))
        .when(ix + 1 == context.items.len(), |this| this.pb(px(BOTTOM_GAP)))
        .children(kind.map(|kind| row_content(context, ix, kind, view, cx)))
        .into_any_element()
}

/// What a row is, for the space around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKind {
    /// A message; `first` of its sender's group.
    Message { first: bool },
    /// A room change, or a folded run of them.
    Notice,
    /// A date, or the start of the conversation.
    Date,
    /// The line over the unread messages.
    Unread,
}

/// What row `ix` shows as, or nothing when it takes no space: a row
/// [`hidden_rows`] hides, a room change folded into the run above it, or
/// the unread line with nothing but room changes below it.
fn row_kind(context: &RowContext, ix: usize) -> Option<RowKind> {
    let items = &context.items;
    if is_hidden(context, ix) {
        return None;
    }
    match items.get(ix)? {
        TimelineEntry::DateDivider { .. } | TimelineEntry::TimelineStart => Some(RowKind::Date),
        TimelineEntry::ReadMarker => context.unread_line.then_some(RowKind::Unread),
        TimelineEntry::Event(event) if event.is_service() => match context.notice_runs.get(ix).copied().flatten() {
            Some(run) if run.len > 1 && ix != run.start => {
                let first = items.get(run.start).and_then(TimelineEntry::as_event)?;
                context.expanded_notices.contains(&first.key).then_some(RowKind::Notice)
            }
            _ => Some(RowKind::Notice),
        },
        TimelineEntry::Event(event) => {
            let prev = (0..ix).rev().find(|&i| !is_hidden(context, i)).and_then(|i| shown_event(context, i));
            Some(RowKind::Message { first: !same_group(prev, event) })
        }
    }
}

fn is_hidden(context: &RowContext, ix: usize) -> bool {
    context.hidden.get(ix).copied().unwrap_or(false)
}

/// The event at row `ix`, if that row is one.
fn shown_event(context: &RowContext, ix: usize) -> Option<&EventEntry> {
    context.items.get(ix).and_then(TimelineEntry::as_event)
}

/// Which rows the user hides: room changes of the kinds in `kinds`, and a
/// date with nothing left to show under it.
pub fn hidden_rows(items: &Vector<TimelineEntry>, kinds: &std::collections::BTreeSet<ChangeKind>) -> Vec<bool> {
    let mut hidden: Vec<bool> = items
        .iter()
        .map(|item| {
            item.as_event().is_some_and(
                |event| matches!(&event.body, EventBody::Service(change) if kinds.contains(&change.kind())),
            )
        })
        .collect();
    // From the newest row up, so each date knows what is under it.
    let mut shown_below = false;
    for (ix, item) in items.iter().enumerate().rev() {
        match item {
            TimelineEntry::DateDivider { .. } => {
                hidden[ix] = !shown_below;
                shown_below = false;
            }
            TimelineEntry::Event(_) => shown_below |= !hidden[ix],
            TimelineEntry::ReadMarker | TimelineEntry::TimelineStart => {}
        }
    }
    hidden
}

/// The space above a row of `kind` with `above` the row shown over it. A
/// space depends on both of its sides alike, so anything between two rows
/// has as much room above it as below.
fn gap_between(above: Option<RowKind>, kind: RowKind) -> f32 {
    use RowKind::*;
    match (above, kind) {
        (Some(Date), _) | (_, Date) => DATE_GAP,
        (Some(Unread), _) | (_, Unread) => GROUP_GAP,
        (Some(Notice), Notice) => NOTICE_GAP,
        (_, Message { first: false }) => IN_GROUP_GAP,
        _ => GROUP_GAP,
    }
}

/// Row `ix`, which [`row_kind`] found to show as `kind`.
fn row_content(context: &RowContext, ix: usize, kind: RowKind, view: WeakEntity<ChatView>, cx: &mut App) -> AnyElement {
    let items = &context.items;
    match &items[ix] {
        TimelineEntry::DateDivider { timestamp } => pill(format::day(*timestamp)).into_any_element(),
        TimelineEntry::ReadMarker => h_flex()
            .py_1()
            .justify_center()
            .bg(theme::pill_bg())
            .text_small()
            .text_color(theme::link())
            .child(t!("message-unread"))
            .into_any_element(),
        TimelineEntry::TimelineStart => pill(t!("message-timeline-start")).into_any_element(),
        TimelineEntry::Event(event) if event.is_service() => {
            let EventBody::Service(change) = &event.body else { unreachable!() };
            let text = &crate::summary::room_change(change);
            match context.notice_runs.get(ix).copied().flatten() {
                Some(run) if run.len > 1 && ix == run.start => notice_in_run(context, run, text, view),
                _ => notice(text.clone()).into_any_element(),
            }
        }
        TimelineEntry::Event(event) => {
            let next = (ix + 1..items.len()).find(|&i| !is_hidden(context, i)).and_then(|i| shown_event(context, i));
            let first_in_group = kind == RowKind::Message { first: true };
            let last_in_group = !same_group(next, event);
            let thread = event.event_id.as_ref().and_then(|id| context.threads.get(id));
            let highlighted = event.event_id.is_some() && event.event_id == context.highlight;
            let seen = context.seen_upto.is_some_and(|upto| ix <= upto);
            let swipe = &context.swipe;
            bubble_row(
                event,
                first_in_group,
                last_in_group,
                context.is_direct,
                highlighted,
                seen,
                thread,
                swipe,
                view,
                cx,
            )
        }
    }
}

fn same_group(other: Option<&EventEntry>, event: &EventEntry) -> bool {
    other.is_some_and(|other| {
        !other.is_service() && other.sender == event.sender && other.timestamp.abs_diff(event.timestamp) < GROUP_GAP_MS
    })
}

/// Consecutive room changes of one [`Fold`] that fold into one line.
/// Hidden rows between them don't break a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoticeRun {
    /// The row the run starts at.
    pub start: usize,
    /// Past its last row.
    pub end: usize,
    /// How many room changes it shows.
    pub len: usize,
    pub fold: Fold,
}

/// What a run of room changes holds. Joins and leaves each fold into a
/// count ("5 people joined"); anything else into its first line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fold {
    Joins,
    Leaves,
    Other,
}

/// For each row, the run of room changes it belongs to; none for a row in
/// `hidden`.
pub fn notice_runs(items: &Vector<TimelineEntry>, hidden: &[bool]) -> Vec<Option<NoticeRun>> {
    let folds: Vec<Option<Fold>> = items
        .iter()
        .map(|item| match &item.as_event()?.body {
            EventBody::Service(RoomChange::Joined(_)) => Some(Fold::Joins),
            EventBody::Service(RoomChange::Left(_)) => Some(Fold::Leaves),
            EventBody::Service(_) => Some(Fold::Other),
            _ => None,
        })
        .collect();
    runs_of(&folds, hidden)
}

/// The runs of rows of one fold with nothing but `hidden` rows between them.
fn runs_of(folds: &[Option<Fold>], hidden: &[bool]) -> Vec<Option<NoticeRun>> {
    let mut runs = vec![None; folds.len()];
    let mut members = Vec::new();
    let mut close = |members: &mut Vec<usize>, fold: Option<Fold>| {
        if let (Some(fold), Some(&start), Some(&last)) = (fold, members.first(), members.last()) {
            let run = NoticeRun { start, end: last + 1, len: members.len(), fold };
            for &ix in members.iter() {
                runs[ix] = Some(run);
            }
        }
        members.clear();
    };
    let mut current = None;
    for (ix, &fold) in folds.iter().enumerate() {
        if hidden.get(ix).copied().unwrap_or(false) {
            continue;
        }
        if fold != current {
            close(&mut members, current);
            current = fold;
        }
        if fold.is_some() {
            members.push(ix);
        }
    }
    close(&mut members, current);
    runs
}

/// How many people a run of joins or leaves is about: someone in it twice
/// counts once.
fn people_in(context: &RowContext, run: NoticeRun) -> usize {
    (run.start..run.end)
        .filter(|&ix| !is_hidden(context, ix))
        .filter_map(|ix| shown_event(context, ix))
        .map(|event| &event.sender)
        .collect::<std::collections::HashSet<_>>()
        .len()
}

/// The first row of a run of room changes, `text` being its own: folded,
/// it stands for the whole run (and the rest take no space, see
/// [`row_kind`]).
fn notice_in_run(context: &RowContext, run: NoticeRun, text: &str, view: WeakEntity<ChatView>) -> AnyElement {
    let Some(first) = context.items.get(run.start).and_then(TimelineEntry::as_event) else {
        return div().into_any_element();
    };
    let key = first.key.clone();
    let expanded = context.expanded_notices.contains(&key);
    let rows = run.start..run.end;
    let toggle = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
        let (key, rows) = (key.clone(), rows.clone());
        view.update(cx, |chat, cx| chat.toggle_notices(key, rows, cx)).ok();
    };
    let id = SharedString::from(format!("notices-{}", first.key));
    if expanded {
        return v_flex()
            .child(
                centred(
                    ui::link(t!("message-hide-room-changes", count = run.len))
                        .id(id)
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .rounded_full()
                        .text_caption()
                        .map(theme::selectable(false))
                        .on_click(toggle)
                        .child(Icon::new(Lucide::ChevronUp).size(px(14.))),
                )
                .pb(px(NOTICE_GAP)),
            )
            .child(notice(text.to_owned()))
            .into_any_element();
    }
    let line = notice_line(h_flex().id(id))
        .gap_2()
        .rounded_xl()
        .cursor_pointer()
        .map(theme::selectable(false))
        .on_click(toggle);
    let line = match run.fold {
        Fold::Joins | Fold::Leaves => {
            let count = people_in(context, run);
            let summary = if run.fold == Fold::Joins {
                t!("message-people-joined", count = count)
            } else {
                t!("message-people-left", count = count)
            };
            line.child(div().min_w_0().truncate().child(summary))
        }
        Fold::Other => {
            let others = run.len - 1;
            line.child(div().min_w_0().truncate().child(text.to_owned()))
                .child(ui::link(t!("message-more-count", count = others)).flex_none())
        }
    };
    centred(line.child(Icon::new(Lucide::ChevronDown).size(px(14.)).text_color(theme::link()))).into_any_element()
}

/// A room change, e.g. "Alice changed the topic": a quiet centred line in
/// the secondary colour, without a pill, so it stays out of the way of the
/// conversation.
fn notice(text: String) -> impl IntoElement {
    centred(notice_line(div()).text_center().child(text))
}

/// The look of a room change's line.
fn notice_line<E: gpui::Styled>(element: E) -> E {
    element.max_w(relative(0.8)).px_3().py(px(2.)).text_small().text_color(theme::text_muted())
}

/// A small label on a tinted ground (the caller's): the time over a
/// picture, a video's length, the playback speed, an AI agent's name.
fn chip(content: impl IntoElement) -> gpui::Div {
    div().px_1p5().rounded_md().text_caption().child(content)
}

/// Across the timeline, in its middle.
fn centred(child: impl IntoElement) -> gpui::Div {
    h_flex().w_full().justify_center().child(child)
}

/// A date or the start of the conversation: a pill, which a sticky date
/// also is, so it reads over the messages scrolling under it.
fn pill(text: String) -> impl IntoElement {
    centred(ui::pill(text).max_w(relative(0.8)).text_center())
}

/// "lat, lon · Show on map", opening OpenStreetMap at that spot.
fn map_link(id: SharedString, lat: f64, lon: f64, extra: String) -> gpui::Stateful<gpui::Div> {
    let url = format!("https://www.openstreetmap.org/?mlat={lat}&mlon={lon}#map=16/{lat}/{lon}");
    ui::link(t!("message-show-on-map", place = format!("{lat:.5}, {lon:.5}{extra}")))
        .id(id)
        .text_body()
        .on_click(move |_, _, _| crate::external::open_web(&url))
}

fn bubble_row(
    event: &Arc<EventEntry>,
    first: bool,
    last: bool,
    is_direct: bool,
    highlighted: bool,
    seen: bool,
    thread: Option<&(Vector<TimelineEntry>, bool)>,
    swipe: &SwipeState,
    view: WeakEntity<ChatView>,
    cx: &mut App,
) -> AnyElement {
    let target = Target { thread: None, event: event.clone() };
    let own = event.is_own;
    // Group chats show avatars and names for other people, like Telegram.
    let show_peer = !own && !is_direct;
    let is_sticker = matches!(event.body, EventBody::Sticker(_));
    // A big enough picture sets the bubble's width, like Telegram: its
    // caption wraps under it instead of widening the bubble past it. The
    // picture keeps a 1px rim of the bubble's padding each side (media_box).
    let max_width = match &event.body {
        EventBody::Image(item) | EventBody::Video(item) => Some(fit(item, MAX_MEDIA).0),
        _ => None,
    }
    .filter(|width| *width >= MEDIA_SETS_WIDTH)
    .map_or(560., |width| width + 2.);

    let mut bubble = v_flex()
        .max_w(px(max_width))
        .min_w(px(60.))
        .gap_1()
        .rounded_xl()
        .when(!is_sticker, |this| this.px_3().py_1p5().bg(if own { theme::bubble_out() } else { theme::bubble_in() }))
        .when(last && !is_sticker, |this| if own { this.rounded_br(px(4.)) } else { this.rounded_bl(px(4.)) });

    if show_peer && first {
        bubble = bubble.child(
            div()
                .id(SharedString::from(format!("name-{}", event.key)))
                .text_body()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::peer_color(event.sender.as_str()))
                .cursor_pointer()
                .child(super::name::label(&event.sender_name, theme::text_muted()))
                .on_click(open_user(&view, &event.sender)),
        );
    }
    if let Some(reply) = &event.reply_to {
        let jump_to = reply.event_id.clone();
        bubble = bubble.child(
            div()
                .id(SharedString::from(format!("quote-{}", event.key)))
                .cursor_pointer()
                .child(reply_quote(reply, own))
                .on_click(tap(&view, move |chat, _, cx| chat.reveal(jump_to.clone(), None, cx))),
        );
    }
    let reactions = reactions(&target, &view);
    // Like Telegram, the time sits in the text's last line when it fits
    // there, and on a line of its own when not; below reactions or a
    // thread it keeps its own line.
    let meta_room = (reactions.is_none() && event.thread.is_none()).then(|| meta_width(event, seen, cx));
    // Pictures fill the bubble edge to edge, from its top when nothing is
    // over them. A picture alone, nothing under it, carries the time in a
    // chip.
    let media_only = matches!(&event.body, EventBody::Image(item) | EventBody::Video(item) if item.caption.is_none())
        && meta_room.is_some();
    let flush = Flush { top: !(show_peer && first) && event.reply_to.is_none(), bottom: media_only };
    let (content, room_kept) = body(&target, view.clone(), meta_room, Some(flush), cx);
    bubble = bubble.child(content);
    // Reactions share their line with the time, like Telegram.
    bubble = match reactions {
        Some(reactions) => bubble.child(
            h_flex()
                .items_end()
                .gap_3()
                .child(div().flex_1().min_w_0().child(reactions))
                .child(div().flex_none().child(meta(event, seen, false))),
        ),
        // In the room the text left at its end: the bubble's padding in
        // from its corner.
        None if media_only => bubble.relative().child(
            chip(meta(event, seen, true)).absolute().right(px(8.)).bottom(px(8.)).rounded_full().bg(theme::pill_bg()),
        ),
        None if room_kept => {
            bubble.relative().child(div().absolute().right_3().bottom_1p5().child(meta(event, seen, false)))
        }
        None => bubble.child(meta(event, seen, false)),
    };
    if let Some(summary) = &event.thread {
        bubble = bubble.child(thread_block(event, summary, thread, own, swipe, &view, cx));
    }
    let bubble = bubble.children(failed_actions(&target, &view));
    let bubble = bubble
        .id(SharedString::from(format!("bubble-{}", event.key)))
        .relative()
        .child(long_press_menu(&target, &view))
        .on_mouse_up(MouseButton::Right, open_menu(&target, &view));

    let avatar_slot = show_peer.then(|| {
        let slot = div().w(px(AVATAR)).flex_none();
        if last {
            slot.child(sender_avatar(SharedString::from(format!("avatar-{}", event.key)), event, AVATAR, &view, cx))
        } else {
            slot
        }
    });

    let row = h_flex()
        .w_full()
        .px(px(MESSAGE_INSET))
        .items_end()
        .gap(px(AVATAR_GAP))
        .when(own, |this| this.justify_end())
        // One's own messages keep clear of the others' avatars, so all
        // bubbles start no further left than the others' do.
        .when(own && !is_direct, |this| this.pl(px(MESSAGE_INSET + AVATAR + AVATAR_GAP)))
        .children(avatar_slot)
        .child(bubble);
    let row = if highlighted {
        let id = SharedString::from(format!("highlight-{}", event.key));
        motion::fade_highlight(id, theme::selected().opacity(0.35), row).into_any_element()
    } else if format::now_ms().saturating_sub(event.timestamp) < JUST_ARRIVED_MS {
        // Only messages that just arrived: older ones scrolling into view stay put.
        motion::rise_in(SharedString::from(format!("arrive-{}", event.key)), row).into_any_element()
    } else {
        row.into_any_element()
    };
    swipeable(row, &target, false, swipe, &view)
}

/// The swipe to reply as the rows draw it.
#[derive(Clone, Debug, Default)]
pub struct SwipeState {
    /// The message being pulled: its key, how far it shows moved, and
    /// whether letting go now replies.
    pub dragging: Option<(String, f32, bool)>,
    /// The message last let go of, easing back: key, distance, animation count.
    pub back: Option<(String, f32, usize)>,
}

/// A message that a two-finger swipe to the left pulls aside, showing the
/// reply arrow behind it; let go far enough and it is replied to. The swipe
/// itself lives in [`ChatView::swipe_scroll`].
fn swipeable(
    content: AnyElement,
    target: &Target,
    nested: bool,
    swipe: &SwipeState,
    view: &WeakEntity<ChatView>,
) -> AnyElement {
    let id = super::chat::swipe_id(target);
    let key = &id;
    let listener = {
        let (target, view) = (target.clone(), view.clone());
        move |event: &ScrollEvent, _: &mut Window, cx: &mut App| {
            view.update(cx, |chat, cx| {
                if chat.swipe_scroll(&target, nested, event, cx) {
                    cx.stop_propagation();
                }
            })
            .ok();
        }
    };
    let container = div().relative().w_full().on_scroll(listener);
    match (&swipe.dragging, &swipe.back) {
        (Some((dragged, shown, armed)), _) if dragged == key => {
            let progress = (shown / super::chat::SWIPE_REPLY).min(1.);
            let arrow = div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(if nested { 0. } else { 16. }))
                .flex()
                .items_center()
                .opacity(progress)
                .child(ui::icon_disc(Lucide::Reply, if nested { 26. } else { 32. }).map(|this| {
                    if *armed {
                        this.bg(theme::accent()).text_color(theme::on_accent())
                    } else {
                        this.bg(theme::pill_bg()).text_color(theme::text_muted())
                    }
                }));
            container.child(div().relative().left(px(-shown)).child(content)).child(arrow).into_any_element()
        }
        (_, Some((released, from, count))) if released == key => {
            let from = *from;
            let id = SharedString::from(format!("swipe-back-{key}-{count}"));
            container
                .child(div().child(content).with_animation(id, motion::settle(), move |this, delta| {
                    this.relative().left(px(-from * (1. - delta)))
                }))
                .into_any_element()
        }
        _ => container.child(content).into_any_element(),
    }
}

fn emit(view: &WeakEntity<ChatView>, event: ChatEvent, cx: &mut App) {
    view.update(cx, |_, cx| cx.emit(event)).ok();
}

/// A handler for a plain left click that runs `f` on the chat, if it is
/// still open.
fn tap(
    view: &WeakEntity<ChatView>,
    f: impl Fn(&mut ChatView, &mut Window, &mut Context<ChatView>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let view = view.clone();
    move |click, window, cx| {
        if click.standard_click() {
            view.update(cx, |chat, cx| f(chat, window, cx)).ok();
        }
    }
}

/// The sender's picture, opening their profile.
fn sender_avatar(
    id: SharedString,
    event: &EventEntry,
    size: f32,
    view: &WeakEntity<ChatView>,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .child(avatar(event.sender.as_str(), &event.sender_name, event.sender_avatar.as_ref(), px(size), cx))
        .on_click(open_user(view, &event.sender))
}

/// A click handler that opens someone's profile.
fn open_user(
    view: &WeakEntity<ChatView>,
    user: &work_chat_core::OwnedUserId,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let user = user.clone();
    tap(view, move |_, _, cx| cx.emit(ChatEvent::OpenUser(user.clone())))
}

/// A right click on a message opens its menu there: the quick reactions in a
/// bar above the pointer, the actions under it, like Telegram, in a window
/// of their own that may reach past the app's (`float`).
///
/// On the release, not the press: a right click on a link in the text is
/// only reported then, and opens the menu with the link's own items instead
/// (`text`). The text's handler goes first and stops the event, so one
/// right click opens one menu.
fn open_menu(target: &Target, view: &WeakEntity<ChatView>) -> impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static {
    let (target, view) = (target.clone(), view.clone());
    move |event, window, cx| {
        cx.stop_propagation();
        show_menu(target.clone(), view.clone(), None, event.position, window, cx);
    }
}

/// Opens the message's menu on a long press, filling its parent: a finger
/// has no right button. Selectable text keeps its long press, which selects.
fn long_press_menu(target: &Target, view: &WeakEntity<ChatView>) -> impl IntoElement {
    let (target, view) = (target.clone(), view.clone());
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
                if phase.bubble()
                    && event.phase == TouchPhase::Started
                    && !window.default_prevented()
                    && hitbox.is_hovered(window)
                    && !gpui_base::TextSelection::is_selectable_at(event.start_position, window, cx)
                {
                    window.prevent_default();
                    show_menu(target.clone(), view.clone(), None, event.start_position, window, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// A link a message menu was opened on, with what opening it needs.
#[derive(Clone)]
struct MenuLink {
    url: SharedString,
    /// The message's links that may open without asking (`trusted_links`).
    trusted: Arc<[String]>,
}

fn show_menu(
    target: Target,
    view: WeakEntity<ChatView>,
    link: Option<MenuLink>,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    // Built in the next frame, as the library's context menus are: the
    // click has settled focus by then, and the chat view isn't being updated
    // while the menu reads it.
    window.defer(cx, move |window, cx| {
        let previous_focus = window.focused(cx);
        let menu = PopupMenu::build(window, cx, |menu, _, cx| {
            // Shortcut hints follow where the focus was.
            let menu = match previous_focus {
                Some(focus) => menu.action_context(focus),
                None => menu,
            };
            message_menu(menu, &target, &view, link.as_ref(), cx)
        });
        let reactions = reactable(&target.event);
        if menu.read(cx).is_empty() && !reactions {
            return;
        }
        // The message as it is now: reactions sync in while the menu is open.
        let content: float::Content = Rc::new({
            let (menu, view) = (menu.clone(), view.clone());
            move |_, cx| {
                let target = view.upgrade().map_or_else(|| target.clone(), |chat| chat.read(cx).live_target(&target));
                let bar = reaction_bar(&target, &view, cx);
                v_flex()
                    .items_start()
                    .gap(px(MENU_GAP))
                    .children(bar)
                    .child(float::menu_element(&menu))
                    .into_any_element()
            }
        });
        let watch = view.upgrade().map(|chat| {
            Rc::new(move |_: &mut Window, cx: &mut Context<float::FloatView>| cx.observe(&chat, |_, _, cx| cx.notify()))
                as float::Watch
        });
        let lift = if reactions { px(REACTION_BAR_HEIGHT + MENU_GAP) } else { px(0.) };
        float::open_menu(float::Place::At { point: position, lift }, content, &menu, watch, window, cx);
    });
}

/// Between the reaction bar and the menu under it.
const MENU_GAP: f32 = 6.;

/// Whether reactions can be added to `event`.
fn reactable(event: &EventEntry) -> bool {
    event.event_id.is_some()
        && !matches!(event.body, EventBody::Redacted | EventBody::Undecryptable(_) | EventBody::Service(_))
}

/// The quick reactions over a message's menu, or `None` when the message
/// takes none. Ours are marked; a press adds or removes one.
pub fn reaction_bar(target: &Target, view: &WeakEntity<ChatView>, cx: &App) -> Option<AnyElement> {
    let event = &target.event;
    if !reactable(event) {
        return None;
    }
    Some(
        h_flex()
            .id("reaction-bar")
            .p_1()
            .gap_0p5()
            .popover_style(cx)
            .rounded_full()
            .occlude()
            .children(QUICK_REACTIONS.iter().map(|key| {
                let mine = event.reactions.iter().any(|reaction| reaction.by_me && reaction.key == *key);
                let (target, view) = (target.clone(), view.clone());
                div()
                    .id(SharedString::from(format!("quick-reaction-{key}")))
                    .size(px(REACTION_BUTTON))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .text_size(theme::font::EMOJI)
                    .cursor_pointer()
                    .when(mine, |this| this.bg(theme::accent().opacity(0.35)))
                    .map(theme::selectable(false))
                    .child(*key)
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        float::close_menus(cx);
                        let (view, target) = (view.clone(), target.clone());
                        float::in_parent(window, cx, move |window, cx| {
                            view.update(cx, |chat, cx| chat.toggle_reaction(target, key, window, cx)).ok();
                        });
                    })
            }))
            .into_any_element(),
    )
}

/// The reaction bar's height: its buttons and padding.
pub const REACTION_BAR_HEIGHT: f32 = REACTION_BUTTON + 8.;
const REACTION_BUTTON: f32 = 36.;

fn message_menu(
    menu: PopupMenu,
    target: &Target,
    view: &WeakEntity<ChatView>,
    link: Option<&MenuLink>,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let item = |label: String, icon: Lucide, action: MessageAction| {
        let view = view.clone();
        let target = target.clone();
        PopupMenuItem::new(label).icon(icon).on_click(move |_, window, cx| {
            let (view, target) = (view.clone(), target.clone());
            float::in_parent(window, cx, move |window, cx| {
                view.update(cx, |chat, cx| chat.message_action(action, target, window, cx)).ok();
            });
        })
    };
    let event = &target.event;
    let mut menu = menu;
    if let Some(link) = link {
        let (open, view) = (link.clone(), view.clone());
        let url = link.url.clone();
        menu = menu
            .item(PopupMenuItem::new(t!("message-open-link")).icon(Lucide::ExternalLink).on_click(
                move |_, window, cx| {
                    let (open, view) = (open.clone(), view.clone());
                    float::in_parent(window, cx, move |window, cx| {
                        follow_link(&open.url, &open.trusted, &view, window, cx)
                    });
                },
            ))
            .item(
                PopupMenuItem::new(t!("common-copy-link"))
                    .icon(Lucide::Link)
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()))),
            )
            .separator();
    }
    if event.send_state == SendState::Failed {
        menu = menu
            .item(item(t!("message-send-again"), Lucide::RotateCw, MessageAction::Retry))
            .item(item(t!("common-discard"), Lucide::Trash, MessageAction::Discard).danger())
            .separator();
    }
    if event.can_reply && event.event_id.is_some() {
        menu = menu.item(item(t!("message-reply"), Lucide::Reply, MessageAction::Reply));
        if target.thread.is_none() {
            menu = menu.item(item(t!("message-reply-in-thread"), Lucide::MessagesSquare, MessageAction::ReplyInThread));
        }
    }
    if event.text().is_some() {
        menu = menu.item(item(t!("message-copy-text"), Lucide::Copy, MessageAction::Copy));
    }
    match &event.body {
        EventBody::Image(_) => {
            menu = menu.item(item(t!("message-copy-image"), Lucide::Copy, MessageAction::CopyMedia)).item(item(
                t!("message-save-image"),
                Lucide::Download,
                MessageAction::SaveMedia,
            ));
        }
        EventBody::Video(_) => {
            menu = menu.item(item(t!("message-copy-video"), Lucide::Copy, MessageAction::CopyMedia)).item(item(
                t!("message-save-video"),
                Lucide::Download,
                MessageAction::SaveMedia,
            ));
        }
        _ => {}
    }
    let forwardable = !matches!(
        event.body,
        EventBody::Redacted | EventBody::Undecryptable(_) | EventBody::Unsupported(_) | EventBody::Service(_)
    );
    if event.event_id.is_some() && forwardable {
        menu = menu.item(item(t!("message-forward"), Lucide::Forward, MessageAction::Forward));
    }
    if event.event_id.is_some() {
        menu = menu.item(item(t!("message-copy-message-link"), Lucide::Link, MessageAction::CopyLink));
    }
    if event.can_edit && event.text().is_some() {
        menu = menu.item(item(t!("message-edit"), Lucide::Pencil, MessageAction::Edit));
    }
    if event.edited && event.event_id.is_some() {
        menu = menu.item(item(t!("common-edit-history"), Lucide::Clock, MessageAction::History));
    }
    let pin = event
        .event_id
        .as_ref()
        .filter(|_| forwardable)
        .and_then(|id| view.upgrade().and_then(|chat| chat.read(cx).pin_action(id)));
    match pin {
        Some(MessageAction::Pin) => menu = menu.item(item(t!("message-pin"), Lucide::Pin, MessageAction::Pin)),
        Some(_) => menu = menu.item(item(t!("common-unpin"), Lucide::PinOff, MessageAction::Unpin)),
        None => {}
    }
    let open_poll = matches!(&event.body, EventBody::Poll(poll) if !poll.ended);
    if event.is_own && open_poll && event.event_id.is_some() {
        menu = menu.item(item(t!("common-end-poll"), Lucide::CircleStop, MessageAction::EndPoll));
    }
    let interactions = view.upgrade().map_or_default(|chat| chat.read(cx).interactions(target));
    if !interactions.is_empty() {
        // Their names and faces, for the row and its list.
        view.update(cx, |chat, cx| chat.load_people(interactions.people().cloned(), cx)).ok();
        menu = menu.separator().item(interactions_item(target, view, &interactions));
    }
    let report = !event.is_own && event.event_id.is_some() && !event.is_service();
    if event.can_redact || report {
        menu = menu.separator();
    }
    if report {
        menu = menu.item(item(t!("common-report"), Lucide::ShieldAlert, MessageAction::Report).danger());
    }
    if event.can_redact {
        menu = menu.item(item(t!("common-delete"), Lucide::Trash, MessageAction::Delete).danger());
    }
    menu
}

/// Who reacted to a message, with what, and who else has read it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Interactions {
    /// The latest reaction first, with each person's reactions.
    pub reacted: Vec<(OwnedUserId, Vec<String>)>,
    /// Read it without reacting, the latest reader first.
    pub seen: Vec<OwnedUserId>,
}

impl Interactions {
    pub fn new(reactions: &[Reaction], seen: Vec<OwnedUserId>) -> Self {
        let mut all: Vec<(&OwnedUserId, &str, u64)> = reactions
            .iter()
            .flat_map(|reaction| reaction.senders.iter().map(|(user, at)| (user, reaction.key.as_str(), *at)))
            .collect();
        all.sort_by_key(|&(_, _, at)| std::cmp::Reverse(at));
        let mut reacted: Vec<(OwnedUserId, Vec<String>)> = Vec::new();
        for (user, key, _) in all {
            match reacted.iter_mut().find(|(known, _)| known == user) {
                Some((_, keys)) => keys.push(key.to_owned()),
                None => reacted.push((user.clone(), vec![key.to_owned()])),
            }
        }
        let seen = seen.into_iter().filter(|user| !reacted.iter().any(|(known, _)| known == user)).collect();
        Self { reacted, seen }
    }

    pub fn is_empty(&self) -> bool {
        self.reacted.is_empty() && self.seen.is_empty()
    }

    /// Everyone, those who reacted first.
    pub fn people(&self) -> impl Iterator<Item = &OwnedUserId> {
        self.reacted.iter().map(|(user, _)| user).chain(&self.seen)
    }

    /// "2/6 reacted", "6 reacted" when everyone did, "6 seen" when no one did.
    pub fn label(&self) -> String {
        let (reacted, all) = (self.reacted.len(), self.reacted.len() + self.seen.len());
        match reacted {
            0 => t!("message-seen", all = all),
            _ if reacted == all => t!("message-reacted-all", all = all),
            _ => t!("message-reacted", reacted = reacted, all = all),
        }
    }
}

/// How many people a message's list shows; the rest are counted.
const LISTED_PEOPLE: usize = 20;

/// Someone as the chat knows them: id, full name, picture.
fn known(chat: &ChatView, user: &OwnedUserId) -> (OwnedUserId, String, Option<Media>) {
    let person = chat.person(user);
    let name = person.map_or_else(|| user.localpart().to_owned(), |person| person.display_name().to_owned());
    (user.clone(), name, person.and_then(|person| person.avatar.clone()))
}

/// The row of a message's menu saying how many reacted and read it, with
/// the first faces; it opens the list of them.
fn interactions_item(target: &Target, view: &WeakEntity<ChatView>, interactions: &Interactions) -> PopupMenuItem {
    let icon = if interactions.reacted.is_empty() { Lucide::Eye } else { Lucide::Heart };
    let label = {
        let (target, view) = (target.clone(), view.clone());
        move |_: &mut Window, cx: &mut App| {
            let Some(chat) = view.upgrade() else { return div().into_any_element() };
            let (label, faces) = {
                let chat = chat.read(cx);
                let interactions = chat.interactions(&target);
                let faces: Vec<_> = interactions.people().take(3).map(|user| known(chat, user)).collect();
                (interactions.label(), faces)
            };
            let ring = cx.theme().popover;
            let faces = faces.into_iter().enumerate().map(|(at, (user, name, picture))| {
                div().when(at > 0, |face| face.ml(px(-6.))).rounded_full().border_2().border_color(ring).child(avatar(
                    user.as_str(),
                    &name,
                    picture.as_ref(),
                    px(18.),
                    cx,
                ))
            });
            h_flex()
                .flex_1()
                .gap_3()
                .child(label)
                .child(div().flex_1())
                .child(h_flex().children(faces.collect::<Vec<_>>()))
                .into_any_element()
        }
    };
    let (target, view) = (target.clone(), view.clone());
    float::submenu(label, move |menu, _, cx| people_menu(menu, &target, &view, cx)).icon(icon)
}

/// Who reacted to the message, with their reactions, then who else read it;
/// choosing someone opens their profile.
fn people_menu(
    menu: PopupMenu,
    target: &Target,
    view: &WeakEntity<ChatView>,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(chat) = view.upgrade() else { return menu };
    let (rows, more) = {
        let chat = chat.read(cx);
        let interactions = chat.interactions(target);
        let everyone = interactions
            .reacted
            .iter()
            .map(|(user, keys)| (user, keys.concat()))
            .chain(interactions.seen.iter().map(|user| (user, String::new())));
        let rows: Vec<_> = everyone.take(LISTED_PEOPLE).map(|(user, keys)| (known(chat, user), keys)).collect();
        let more = interactions.reacted.len() + interactions.seen.len() - rows.len();
        (rows, more)
    };
    let mut menu = menu.min_w(px(220.));
    for (ix, ((user, full, picture), keys)) in rows.into_iter().enumerate() {
        let open = {
            let (view, user) = (view.clone(), user.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let (view, user) = (view.clone(), user.clone());
                float::in_parent(window, cx, move |_, cx| {
                    view.update(cx, |_, cx| cx.emit(ChatEvent::OpenUser(user))).ok();
                });
            }
        };
        menu = menu.item(
            PopupMenuItem::element(move |_, cx| {
                ListItem::new(("interaction", ix))
                    .w_full()
                    .gap_2()
                    .leading(avatar(user.as_str(), &full, picture.as_ref(), px(24.), cx))
                    .title(name::label(&full, theme::text_muted()))
                    .child(div().flex_none().child(keys.clone()))
            })
            .on_click(open),
        );
    }
    if more > 0 {
        menu = menu.label(t!("message-and-more", count = more));
    }
    menu
}

/// Reaction pills; clicking one adds or removes our reaction.
/// Under one's own message that couldn't be sent: send it again, or
/// discard it, without having to find these in its menu.
fn failed_actions(target: &Target, view: &WeakEntity<ChatView>) -> Option<AnyElement> {
    let event = &target.event;
    if !(event.is_own && event.send_state == SendState::Failed) {
        return None;
    }
    let action = |id: &str, label: String, icon: Lucide, action: MessageAction| {
        let (target, view) = (target.clone(), view.clone());
        h_flex()
            .id(SharedString::from(format!("{id}-{}", event.key)))
            .gap_1()
            .px_2()
            .py_0p5()
            .rounded_md()
            .cursor_pointer()
            .text_caption()
            .font_weight(FontWeight::SEMIBOLD)
            .hover(|this| this.bg(theme::hover()))
            .child(Icon::new(icon).size(px(13.)))
            .child(label)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                let (target, view) = (target.clone(), view.clone());
                float::in_parent(window, cx, move |window, cx| {
                    view.update(cx, |chat, cx| chat.message_action(action, target, window, cx)).ok();
                });
            })
    };
    Some(
        h_flex()
            .pt_1()
            .gap_1()
            .justify_end()
            .child(
                action("send-again", t!("message-send-again"), Lucide::RotateCw, MessageAction::Retry)
                    .text_color(theme::link()),
            )
            .child(
                action("discard", t!("common-discard"), Lucide::Trash, MessageAction::Discard)
                    .text_color(theme::danger()),
            )
            .into_any_element(),
    )
}

fn reactions(target: &Target, view: &WeakEntity<ChatView>) -> Option<AnyElement> {
    let event = &target.event;
    if event.reactions.is_empty() {
        return None;
    }
    Some(
        h_flex()
            .flex_wrap()
            .gap_1()
            .children(event.reactions.iter().map(|reaction| {
                let target = target.clone();
                let key = reaction.key.clone();
                div()
                    .id(SharedString::from(format!("reaction-{}-{}", event.key, reaction.key)))
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .text_small()
                    .cursor_pointer()
                    .when(reaction.by_me, |this| this.bg(theme::accent()).text_color(theme::on_accent()))
                    .when(!reaction.by_me, |this| this.bg(theme::hover()))
                    .child(format!("{} {}", reaction.key, reaction.count))
                    .on_click(tap(view, move |chat, window, cx| chat.toggle_reaction(target.clone(), &key, window, cx)))
            }))
            .into_any_element(),
    )
}

/// The replies of a thread, at the bottom of its root's bubble: a summary
/// line while collapsed, every reply once expanded.
fn thread_block(
    root: &Arc<EventEntry>,
    summary: &ThreadSummary,
    expanded: Option<&(Vector<TimelineEntry>, bool)>,
    own: bool,
    swipe: &SwipeState,
    view: &WeakEntity<ChatView>,
    cx: &mut App,
) -> AnyElement {
    let Some(root_id) = root.event_id.clone() else {
        return div().into_any_element();
    };
    let link = if own { theme::text() } else { theme::link() };
    // The replies loaded, when expanded.
    let loaded: Option<Vec<&Arc<EventEntry>>> = expanded.map(|(items, _)| {
        items
            .iter()
            .filter_map(|item| match item {
                TimelineEntry::Event(event) if event.event_id.as_ref() != Some(&root_id) && !event.is_service() => {
                    Some(event)
                }
                _ => None,
            })
            .collect()
    });
    // The summary's count can lag behind (or be 0 before the server's
    // aggregation arrives); once expanded, count what is actually there.
    let count = t!("message-thread", count = summary.replies.max(loaded.as_ref().map_or(0, Vec::len) as u32));
    let toggle = {
        let root_id = root_id.clone();
        tap(view, move |chat, _, cx| chat.toggle_thread(root_id.clone(), cx))
    };
    let divider = div().h(px(1.)).w_full().bg(if own { theme::inset_out() } else { theme::hover() });

    let (Some(loaded), Some((_, loading))) = (loaded, expanded) else {
        let latest = summary
            .latest
            .as_ref()
            .map(|latest| super::name::sender_line(&latest.sender_name, &crate::summary::summary(&latest.text)));
        return v_flex()
            .gap_1()
            .child(divider)
            .child(
                h_flex()
                    .id(SharedString::from(format!("thread-{}", root.key)))
                    .gap_2()
                    .cursor_pointer()
                    .text_small()
                    .child(Icon::new(Lucide::MessagesSquare).size(px(16.)).text_color(link))
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(link).child(count))
                    .children(latest.map(|latest| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if own { theme::text_muted_out() } else { theme::text_muted() })
                            .child(latest)
                    }))
                    .child(Icon::new(Lucide::ChevronDown).size(px(16.)).text_color(link))
                    .on_click(toggle),
            )
            .into_any_element();
    };

    let replies: Vec<AnyElement> =
        loaded.into_iter().map(|event| thread_reply(event, &root_id, own, swipe, view, cx)).collect();
    let write = {
        let target = Target { thread: None, event: root.clone() };
        tap(view, move |chat, window, cx| chat.message_action(MessageAction::ReplyInThread, target.clone(), window, cx))
    };
    v_flex()
        .gap_2()
        .child(divider)
        .child(
            h_flex()
                .id(SharedString::from(format!("thread-{}", root.key)))
                .gap_2()
                .cursor_pointer()
                .text_small()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(link)
                .child(Icon::new(Lucide::MessagesSquare).size(px(16.)))
                .child(div().flex_1().child(count))
                .child(Icon::new(Lucide::ChevronUp).size(px(16.)))
                .on_click(toggle),
        )
        .child(v_flex().children(replies))
        .when(*loading, |this| this.child(ui::spinner_row().py_1()))
        .child(
            ui::link(t!("message-write-in-thread"))
                .id(SharedString::from(format!("thread-write-{}", root.key)))
                .text_small()
                .text_color(link)
                .on_click(write),
        )
        .into_any_element()
}

/// One reply inside an expanded thread.
fn thread_reply(
    event: &Arc<EventEntry>,
    root: &OwnedEventId,
    in_own_bubble: bool,
    swipe: &SwipeState,
    view: &WeakEntity<ChatView>,
    cx: &mut App,
) -> AnyElement {
    let target = Target { thread: Some(root.clone()), event: event.clone() };
    let name_color = if in_own_bubble { theme::text() } else { theme::peer_color(event.sender.as_str()) };
    let muted = if in_own_bubble { theme::text_muted_out() } else { theme::text_muted() };
    // A card of the bubble's colour, so it blends in at rest and a swipe
    // slides it out whole. Its padding hangs into the bubble's, keeping the
    // replies in line with the rest of the bubble.
    let row = h_flex()
        .id(SharedString::from(format!("thread-reply-{}", event.key)))
        .items_start()
        .gap_2()
        .mx(px(-8.))
        .px_2()
        .py_1()
        .rounded_lg()
        .bg(if in_own_bubble { theme::bubble_out() } else { theme::bubble_in() })
        .child(sender_avatar(SharedString::from(format!("thread-reply-avatar-{}", event.key)), event, 26., view, cx))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .text_body()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(name_color)
                                .truncate()
                                .child(super::name::label(&event.sender_name, muted)),
                        )
                        .child(ui::caption(format::time(event.timestamp)).text_color(muted))
                        .children(shield_label(event, false).map(|label| div().text_caption().flex().child(label)))
                        .when(event.edited, |this| this.child(ui::caption(t!("message-edited")).text_color(muted)))
                        .when(event.is_own && event.send_state != SendState::Sent, |this| {
                            this.child(
                                ui::caption(match event.send_state {
                                    SendState::Failed => t!("message-not-sent"),
                                    _ => "🕓".to_owned(),
                                })
                                .text_color(muted),
                            )
                        }),
                )
                .child(body(&target, view.clone(), None, None, cx).0)
                .children(reactions(&target, view))
                .children(failed_actions(&target, view)),
        )
        .relative()
        .child(long_press_menu(&target, view))
        .on_mouse_up(MouseButton::Right, open_menu(&target, view));
    swipeable(row.into_any_element(), &target, true, swipe, view)
}

fn reply_quote(reply: &ReplyPreview, own: bool) -> impl IntoElement {
    let name = reply.sender_name.as_deref().map_or_else(|| "…".to_owned(), super::name::short);
    let color = reply.sender_name.as_deref().map(theme::peer_color).unwrap_or_else(theme::text_muted);
    h_flex()
        .rounded_md()
        .overflow_hidden()
        .bg(if own { theme::inset_out() } else { theme::hover() })
        .child(div().w(px(3.)).h_full().min_h(px(36.)).bg(color))
        .child(
            v_flex()
                .px_2()
                .py_1()
                .min_w_0()
                .child(div().text_small().font_weight(FontWeight::SEMIBOLD).text_color(color).child(name))
                .child(div().text_small().truncate().child(match &reply.text {
                    Some(text) => crate::summary::summary(text),
                    None if reply.failed => t!("reply-unavailable"),
                    None => t!("common-loading"),
                })),
        )
}

/// Between the parts of the time line.
const META_GAP: f32 = 4.;
/// The send state's ticks.
const META_ICON: f32 = 14.;
/// Between a message's last word and its time.
const META_SPACE: f32 = 8.;

/// The time line: a trust warning, "edited", the time, and for one's own
/// messages how far they got: a clock while sending, a tick once sent,
/// two once seen, or "not sent". `on_media` for the chip over a picture.
fn meta(event: &EventEntry, seen: bool, on_media: bool) -> impl IntoElement {
    let color = meta_color(event, on_media);
    let failed = event.is_own && event.send_state == SendState::Failed;
    h_flex()
        .justify_end()
        .gap(px(META_GAP))
        .text_caption()
        .text_color(if failed { theme::danger() } else { color })
        .children(shield_label(event, on_media))
        .when(event.edited, |this| this.child(t!("message-edited")))
        .child(format::time(event.timestamp))
        .when(failed, |this| this.child(t!("message-not-sent")))
        .children(send_icon(event, seen).map(|icon| Icon::new(icon).size(px(META_ICON))))
}

fn send_icon(event: &EventEntry, seen: bool) -> Option<Lucide> {
    match (event.is_own, event.send_state) {
        (true, SendState::Sending) => Some(Lucide::Clock),
        (true, SendState::Sent) if seen => Some(Lucide::CheckCheck),
        (true, SendState::Sent) => Some(Lucide::Check),
        _ => None,
    }
}

/// How wide [`meta`] draws, so a message's text can leave that much room
/// at its end.
fn meta_width(event: &EventEntry, seen: bool, cx: &App) -> Pixels {
    let failed = event.is_own && event.send_state == SendState::Failed;
    let texts = [
        event.shield.filter(|shield| shield.red).map(shield_text),
        event.edited.then(|| t!("message-edited")),
        Some(format::time(event.timestamp)),
        failed.then(|| t!("message-not-sent")),
    ];
    let icons =
        usize::from(event.shield.is_some_and(|shield| !shield.red)) + usize::from(send_icon(event, seen).is_some());
    let width = text_width(texts.iter().flatten().flat_map(|text| text.chars()), theme::font::CAPTION, cx);
    let parts = texts.iter().flatten().count() + icons;
    width + px(META_ICON) * icons as f32 + px(META_GAP) * (parts - 1) as f32 + px(META_SPACE)
}

/// How wide `text` is in the interface font at `size`. A glyph the font
/// lacks (the warning sign) counts as a square.
fn text_width(text: impl Iterator<Item = char>, size: Pixels, cx: &App) -> Pixels {
    use gpui_component::ActiveTheme as _;
    let text_system = cx.text_system();
    let font = text_system.resolve_font(&gpui::font(cx.theme().font_family.clone()));
    text.fold(px(0.), |sum, ch| sum + text_system.advance(font, size, ch).map_or(size, |advance| advance.width))
}

/// The words of a red trust warning; a grey one is only an icon.
fn shield_text(shield: Shield) -> String {
    format!("\u{26a0} {}", crate::summary::shield_label(shield.code))
}

/// Why a message can't be fully trusted: a real problem in red words
/// ("⚠ Not encrypted"), a mild one, common and mostly harmless, as a grey
/// shield. Either explains itself on hover.
/// `on_media`: in the chip over a picture, in its text colour.
fn shield_label(event: &EventEntry, on_media: bool) -> Option<impl IntoElement + use<>> {
    let shield = event.shield?;
    let label = div()
        .id(SharedString::from(format!("shield-{}", event.key)))
        .on_hover(float::tip(crate::summary::shield_tip(shield.code)));
    Some(if shield.red {
        label.text_color(theme::danger()).child(shield_text(shield))
    } else {
        label
            .flex()
            .child(Icon::new(Lucide::ShieldQuestionMark).size(px(META_ICON)).text_color(meta_color(event, on_media)))
    })
}

/// The colour of a message's time line: in its bubble's muted colour, or
/// in the text colour on the chip over a picture.
fn meta_color(event: &EventEntry, on_media: bool) -> gpui::Hsla {
    match (on_media, event.is_own) {
        (true, _) => theme::text(),
        (false, true) => theme::text_muted_out(),
        (false, false) => theme::text_muted(),
    }
}

/// Media set into a bubble without its padding.
#[derive(Clone, Copy)]
struct Flush {
    /// Nothing is over it: it takes the bubble's top edge and corners too.
    top: bool,
    /// Nothing is under it either: the bottom edge too.
    bottom: bool,
}

/// What the message holds. Given `meta_room`, text ends with that much
/// room for the time; the flag says whether it did, which only a text
/// alone (with no link preview under it) can.
fn body(
    target: &Target,
    view: WeakEntity<ChatView>,
    meta_room: Option<Pixels>,
    flush: Option<Flush>,
    cx: &mut App,
) -> (AnyElement, bool) {
    let event = &target.event;
    let element = match &event.body {
        EventBody::Text { kind, body, html } => {
            let marks =
                event.event_id.as_ref().and_then(|id| view.upgrade().and_then(|chat| chat.read(cx).find_highlight(id)));
            let revealed = view.upgrade().is_some_and(|chat| chat.read(cx).spoilers_revealed(&event.key));
            // A link inside a spoiler would give it away; notices are bots.
            // The address comes from what is shown: the HTML when there is
            // one, never a plain body the reader doesn't see.
            let shown = html.as_deref().map(visible_text);
            let card = (crate::settings::get(cx).link_previews
                && !matches!(kind, TextKind::Notice)
                && !html.as_deref().is_some_and(|html| html.contains("data-mx-spoiler")))
            .then(|| first_url(shown.as_deref().unwrap_or(body)))
            .flatten()
            .and_then(|url| link_preview_card(&event.key, url, view.clone(), cx));
            let room = meta_room.filter(|_| card.is_none());
            let spaces = room.map(|width| meta_room_spaces(width, cx));
            let text = text(target, kind, body, html.as_deref(), marks.as_deref(), revealed, spaces, view);
            return match card {
                Some(card) => (v_flex().gap_1p5().child(text).child(card).into_any_element(), false),
                None => (text, room.is_some()),
            };
        }
        EventBody::Image(item) => media_box(&event.key, item, false, flush, view, cx),
        EventBody::Video(item) => media_box(&event.key, item, true, flush, view, cx),
        EventBody::Sticker(item) => sticker(item, cx),
        EventBody::Audio(item) | EventBody::File(item) => file(&event.key, item, cx),
        EventBody::Voice { item, waveform } => voice(&event.key, item, waveform, cx),
        EventBody::Redacted => stand_in(crate::summary::summary(&work_chat_core::timeline::Summary::Deleted)),
        EventBody::Undecryptable(reason) => stand_in(undecryptable_text(*reason)),
        EventBody::Unsupported(what) => stand_in(crate::summary::summary(what)),
        EventBody::Service(change) => stand_in(crate::summary::room_change(change)),
        EventBody::Poll(poll) => poll_view(event, poll, view),
        EventBody::Location { description, geo_uri } => location(description, geo_uri),
        EventBody::LiveLocation(live) => live_location(live),
        EventBody::Call(call) => call_card(event, call, view),
    };
    (element, false)
}

/// A poll: pick answers; results show once voted (open polls) or ended.
fn poll_view(event: &EventEntry, poll: &work_chat_core::timeline::Poll, view: WeakEntity<ChatView>) -> AnyElement {
    let voted = poll.answers.iter().any(|a| a.mine);
    let show_results = poll.ended || (poll.disclosed && voted);
    let can_vote = !poll.ended && event.event_id.is_some();
    let multiple = poll.max_selections > 1;
    let footer = match (poll.ended, poll.total_votes) {
        (true, n) => t!("message-poll-ended", count = n),
        (false, _) if !poll.disclosed => t!("message-poll-results-hidden"),
        (false, n) => t!("message-poll-votes", count = n),
    };
    let leading = poll.answers.iter().map(|a| a.votes).max().unwrap_or(0);
    v_flex()
        .min_w(px(260.))
        .gap_2()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(poll.question.clone()))
        .when(multiple, |this| this.child(ui::caption(t!("message-poll-choose-up-to", count = poll.max_selections))))
        .children(poll.answers.iter().enumerate().map(|(ix, answer)| {
            let share = if poll.total_votes > 0 { answer.votes as f32 / poll.total_votes as f32 } else { 0. };
            let icon = match (multiple, answer.mine) {
                (false, true) => Lucide::CircleCheck,
                (false, false) => Lucide::Circle,
                (true, true) => Lucide::SquareCheck,
                (true, false) => Lucide::Square,
            };
            let view = view.clone();
            let poll_id = event.event_id.clone();
            let answer_id = answer.id.clone();
            let mine: Vec<String> = poll.answers.iter().filter(|a| a.mine).map(|a| a.id.clone()).collect();
            let max = poll.max_selections;
            v_flex()
                .id(SharedString::from(format!("poll-{}-{ix}", event.key)))
                .gap_1()
                .px_2()
                .py_1()
                .rounded_md()
                .when(can_vote, |this| this.cursor_pointer().map(theme::selectable(false)))
                .child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(icon).size(px(16.)).text_color(if answer.mine {
                            theme::link()
                        } else {
                            theme::text_muted()
                        }))
                        .child(div().flex_1().min_w_0().child(answer.text.clone()))
                        .when(show_results, |this| this.child(ui::muted(format!("{}%", (share * 100.).round())))),
                )
                .when(show_results, |this| {
                    let fill = if poll.ended && answer.votes == leading && leading > 0 {
                        theme::accent()
                    } else {
                        theme::link()
                    };
                    this.child(ui::progress(share, fill).bg(theme::hover()))
                })
                .when(can_vote, move |this| {
                    this.on_click(move |event: &ClickEvent, _, cx| {
                        if !event.standard_click() {
                            return;
                        }
                        let Some(poll_id) = poll_id.clone() else { return };
                        // One answer: pick it. Several: toggle it, up to the limit.
                        let mut picks = mine.clone();
                        if max == 1 {
                            picks = vec![answer_id.clone()];
                        } else if let Some(at) = picks.iter().position(|a| a == &answer_id) {
                            picks.remove(at);
                        } else if picks.len() < max {
                            picks.push(answer_id.clone());
                        }
                        view.update(cx, |chat, cx| chat.vote(poll_id, picks, cx)).ok();
                    })
                })
        }))
        .child(ui::caption(footer))
        .into_any_element()
}

/// Latitude and longitude from a `geo:` URI (RFC 5870), e.g.
/// `geo:52.52,13.40;u=35`.
pub fn parse_geo(uri: &str) -> Option<(f64, f64)> {
    let rest = uri.strip_prefix("geo:")?;
    let (lat, lon) = rest.split(';').next()?.split_once(',')?;
    // A third number would be the altitude.
    let lon = lon.split(',').next()?;
    let (lat, lon) = (lat.trim().parse::<f64>().ok()?, lon.trim().parse::<f64>().ok()?);
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
}

/// A shared location; the map opens in the browser only when asked.
fn location(description: &str, geo_uri: &str) -> AnyElement {
    let coords = parse_geo(geo_uri);
    let label = if description.trim().is_empty() || description.starts_with("geo:") {
        t!("message-location")
    } else {
        description.to_owned()
    };
    h_flex()
        .gap_2()
        .child(Icon::new(Lucide::MapPin).size(px(20.)).text_color(theme::danger()))
        .child(
            v_flex().child(div().child(label)).children(
                coords.map(|(lat, lon)| map_link(format!("map-{lat}-{lon}").into(), lat, lon, String::new())),
            ),
        )
        .into_any_element()
}

/// A call in the room: going (with Join) or over.
fn call_card(event: &EventEntry, call: &work_chat_core::timeline::Call, view: WeakEntity<ChatView>) -> AnyElement {
    let title = match (call.legacy, call.video, call.active) {
        (true, _, _) => t!("common-call"),
        (false, true, true) => t!("common-video-call"),
        (false, false, true) => t!("common-voice-call"),
        (false, true, false) => t!("message-call-video-ended"),
        (false, false, false) => t!("message-call-ended"),
    };
    let detail = if call.legacy {
        t!("message-call-unsupported")
    } else if call.active {
        match (call.joined, call.members) {
            (true, _) => t!("message-call-joined"),
            (false, n) => t!("message-call-members", count = n),
        }
    } else if call.declined {
        t!("message-call-declined")
    } else if event.is_own {
        t!("message-call-started-by-you")
    } else {
        t!("message-call-started-by", name = super::name::short(&event.sender_name))
    };
    let can_join = call.active && !call.joined && !call.legacy;
    // The bubble's id sets it apart from other calls' cards.
    ListItem::new("call")
        .wrap()
        .py_1()
        .min_w(px(240.))
        .leading(ui::icon_disc(if call.video { Lucide::Video } else { Lucide::Phone }, 40.).map(|this| {
            if call.active {
                this.bg(theme::accent()).text_color(theme::on_accent())
            } else {
                this.bg(theme::divider())
            }
        }))
        .title(div().font_weight(FontWeight::MEDIUM).child(title))
        .detail(detail)
        .when(can_join, |this| {
            this.child(
                Button::new(SharedString::from(format!("join-call-{}", event.key)))
                    .primary()
                    .small()
                    .label(t!("common-join"))
                    .on_click(move |_, _, cx| {
                        emit(&view, ChatEvent::Call(work_chat_core::call::CallIntent::Join), cx);
                    }),
            )
        })
        .into_any_element()
}

/// Someone's live location: where they last were, and until when they share.
fn live_location(live: &work_chat_core::timeline::LiveLocation) -> AnyElement {
    let status =
        if live.live { t!("message-live-until", time = format::time(live.until)) } else { t!("message-live-ended") };
    let coords = live.geo_uri.as_deref().and_then(parse_geo);
    h_flex()
        .gap_2()
        .min_w(px(220.))
        .child(Icon::new(Lucide::MapPin).size(px(20.)).text_color(if live.live {
            theme::link()
        } else {
            theme::text_muted()
        }))
        .child(
            v_flex()
                .child(
                    div().child(
                        live.description
                            .clone()
                            .filter(|d| !d.trim().is_empty())
                            .unwrap_or_else(|| t!("message-live-location")),
                    ),
                )
                .child(ui::caption(status))
                .child(match coords {
                    Some((lat, lon)) => {
                        let updated = live.updated.map_or_default(|ts| format!(" \u{b7} {}", format::time(ts)));
                        map_link(format!("live-map-{lat}-{lon}").into(), lat, lon, updated).into_any_element()
                    }
                    None => ui::muted(if live.live { t!("message-live-waiting") } else { t!("message-live-none") })
                        .into_any_element(),
                }),
        )
        .into_any_element()
}

/// What stands in for a body that can't be shown: deleted, undecryptable,
/// unsupported, or a change to the room.
fn stand_in(text: impl Into<SharedString>) -> AnyElement {
    div().italic().text_color(theme::text_muted()).child(text.into()).into_any_element()
}

fn text(
    target: &Target,
    kind: &TextKind,
    body: &str,
    html: Option<&str>,
    marks: Option<&[String]>,
    revealed: bool,
    meta_room: Option<usize>,
    chat: WeakEntity<ChatView>,
) -> AnyElement {
    let key = target.event.key.as_str();
    let agent = target.event.agent.clone();
    let target = target.clone();
    let id = SharedString::from(format!("text-{key}"));
    let html = match html {
        Some(html) => linkify_html(trim_html_end(html)),
        None => linkify(body.trim_end()),
    };
    // Only links that show their own address open without asking. Read
    // before spoilers and highlights add markup of their own.
    let trusted: Arc<[String]> = trusted_links(&html).into();
    let html = spoilers(&html, key, revealed);
    let html = match marks {
        Some(words) => mark_words(&html, words),
        None => html,
    };
    let html = match meta_room {
        Some(spaces) => with_meta_room(&html, spaces),
        None => html,
    };
    let view = TextView::html(id, html);
    let view = view
        .style(TextViewStyle::default().paragraph_gap(gpui::rems(0.4)))
        .selectable(true)
        // Never fetch images embedded in message HTML: they can be remote
        // URLs used to track who read a message.
        .image_source(|_| ImageSource::Image(Arc::new(Image::empty())))
        .on_link_click(move |url, click, window, cx| {
            // A right click or a long press opens the message's menu, with
            // the link's items; a spoiler's cover is no link to offer.
            let menu_at = match click {
                ClickEvent::Mouse(click) if click.up.button == MouseButton::Right => Some(click.up.position),
                ClickEvent::Touch(touch) if touch.long_press => Some(touch.position),
                // Other buttons, such as back and forward, open nothing.
                ClickEvent::Mouse(click) if !matches!(click.up.button, MouseButton::Left | MouseButton::Middle) => {
                    return;
                }
                _ => None,
            };
            match menu_at {
                Some(position) => {
                    let link = (!url.starts_with(SPOILER_LINK))
                        .then(|| MenuLink { url: url.clone(), trusted: trusted.clone() });
                    show_menu(target.clone(), chat.clone(), link, position, window, cx);
                }
                None => follow_link(url, &trusted, &chat, window, cx),
            }
        });
    let body = match kind {
        TextKind::Normal => view.into_any_element(),
        TextKind::Notice => div().text_color(theme::text_muted()).child(view).into_any_element(),
        TextKind::Emote => div().italic().child(view).into_any_element(),
    };
    // Written by an AI agent for its sender: the agent's name, as a chip
    // (core leaves the label other apps show out of the text).
    match agent {
        Some(agent) => v_flex()
            .gap_1()
            .items_start()
            .child(chip(agent).bg(theme::accent()).text_color(theme::on_accent()))
            .child(body)
            .into_any_element(),
        None => body,
    }
}

/// How many no-break spaces a message's text ends with to leave room for
/// the time, `width` wide: the time fits in the last line when that has
/// room, and the room wraps to a line of its own, under the time, when not.
///
/// Spaces rather than a clear image: gpui-base draws an inline image far
/// larger than it lays it out, smearing whatever its texture sits beside
/// across the bubble.
fn meta_room_spaces(width: Pixels, cx: &App) -> usize {
    let space = text_width(std::iter::once(NO_BREAK_SPACE), theme::font::BODY, cx);
    (width / space.max(px(1.))).ceil() as usize
}

const NO_BREAK_SPACE: char = '\u{a0}';

/// The text with `spaces` no-break spaces at the end of its last line:
/// inside the blocks it closes (the last paragraph or list item), after the
/// inline elements, behind a plain space that lets them wrap as one. After
/// a code block or table they take a line of their own below it.
fn with_meta_room(html: &str, spaces: usize) -> String {
    let spaces = NO_BREAK_SPACE.to_string().repeat(spaces);
    let room = format!(" {spaces}");
    let html = html.trim_end();
    // The closing tags the text ends with, last first.
    let mut closings = Vec::new();
    let mut end = html.len();
    while let Some(start) = html[..end].strip_suffix('>').and_then(|rest| rest.rfind("</")) {
        let name = html[start + 2..end - 1].trim().to_ascii_lowercase();
        if !name.chars().all(|ch| ch.is_ascii_alphanumeric()) || name.is_empty() {
            break;
        }
        closings.push((start, name));
        end = html[..start].trim_end().len();
    }
    const BLOCKS: [&str; 13] = ["p", "li", "ul", "ol", "blockquote", "div", "h1", "h2", "h3", "h4", "h5", "h6", "body"];
    if closings.iter().any(|(_, name)| name == "pre" || name == "table") {
        return format!("{html}<p>{spaces}</p>");
    }
    // Before the first block closing: inside the innermost block, after
    // the inline elements that end there.
    match closings.iter().rev().find(|(_, name)| BLOCKS.contains(&name.as_str())) {
        Some((at, _)) => format!("{}{room}{}", &html[..*at], &html[*at..]),
        None => format!("{html}{room}"),
    }
}

/// Where a hidden spoiler's link points: clicking it shows the message's
/// spoilers.
const SPOILER_LINK: &str = "work-chat-spoiler:";

/// Spoilers (`<span data-mx-spoiler>`) hidden behind a bar of blocks that
/// reveals them when clicked, or, once revealed, shaded.
fn spoilers(html: &str, key: &str, revealed: bool) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut last = 0;
    let mut from = 0;
    while let Some(start) = lower[from..].find("<span").map(|i| from + i) {
        let Some(tag_end) = lower[start..].find('>').map(|i| start + i) else { break };
        if !lower[start..tag_end].contains("data-mx-spoiler") {
            from = tag_end;
            continue;
        }
        // The matching close, counting spans inside.
        let mut depth = 1;
        let mut at = tag_end + 1;
        let close = loop {
            let next_open = lower[at..].find("<span").map(|i| at + i);
            let Some(next_close) = lower[at..].find("</span").map(|i| at + i) else { break None };
            match next_open {
                Some(open) if open < next_close => {
                    depth += 1;
                    at = open + 5;
                }
                _ => {
                    depth -= 1;
                    if depth == 0 {
                        break Some(next_close);
                    }
                    at = next_close + 6;
                }
            }
        };
        let Some(close) = close else { break };
        let close_end = lower[close..].find('>').map_or(lower.len(), |i| close + i + 1);
        let inner = &html[tag_end + 1..close];
        out.push_str(&html[last..start]);
        if revealed {
            out.push_str("<mark color=\"#2f3b47\">");
            out.push_str(inner);
            out.push_str("</mark>");
        } else {
            let visible = strip_tags(inner).chars().count().clamp(3, 24);
            let title = escape_html(&t!("message-spoiler"));
            out.push_str(&format!("<a href=\"{SPOILER_LINK}{key}\" title=\"{title}\">"));
            out.push_str(&"\u{2588}".repeat(visible));
            out.push_str("</a>");
        }
        last = close_end;
        from = close_end;
    }
    out.push_str(&html[last..]);
    out
}

/// `html` without the line breaks and empty paragraphs some clients put
/// at the end, which would leave a blank line in the bubble.
fn trim_html_end(mut html: &str) -> &str {
    const TAILS: [&str; 5] = ["<br>", "<br/>", "<br />", "<p></p>", "&nbsp;"];
    loop {
        let trimmed = html.trim_end();
        // `get`: the end may cut through a character, which then is no tail.
        let ends_with = |tail: &&str| {
            trimmed
                .len()
                .checked_sub(tail.len())
                .and_then(|start| trimmed.get(start..))
                .is_some_and(|end| end.eq_ignore_ascii_case(tail))
        };
        match TAILS.into_iter().find(ends_with) {
            Some(tail) => html = &trimmed[..trimmed.len() - tail.len()],
            None => return trimmed,
        }
    }
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// Opens a link of a message. One that leaves the app and isn't among the
/// message's `trusted` links (those showing their own address) opens only
/// once the reader has seen where it goes.
fn follow_link(url: &str, trusted: &[String], chat: &WeakEntity<ChatView>, window: &mut Window, cx: &mut App) {
    let leaves_app = crate::external::is_web(url) && Permalink::parse(url).is_none();
    if leaves_app && !trusted.iter().any(|href| href == url) {
        let url = url.to_owned();
        let title = t!("message-link-confirm-title");
        let text = t!("message-link-confirm-description", url = url.as_str());
        super::confirm(window, cx, chat.clone(), title, text, t!("common-open"), false, move |_, _, _| {
            crate::external::open_web(&url)
        });
    } else {
        open_link(url, chat, cx);
    }
}

/// Matrix links (people, rooms, messages) open in the app; web and mail
/// links in the browser; anything else (file:, javascript:, …) is ignored.
fn open_link(url: &str, view: &WeakEntity<ChatView>, cx: &mut App) {
    if let Some(key) = url.strip_prefix(SPOILER_LINK) {
        view.update(cx, |chat, cx| chat.reveal_spoilers(key, cx)).ok();
        return;
    }
    if let Some(link) = Permalink::parse(url) {
        emit(view, ChatEvent::OpenLink(link), cx);
        return;
    }
    if crate::external::is_web(url) {
        crate::external::open_web(url);
    }
}

/// The text of HTML as the reader sees it, character references still
/// encoded; each tag becomes a space so words on either side of a line
/// break stay apart.
fn visible_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn unescape_html(text: &str) -> String {
    text.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// The addresses a message's links may open without asking: those whose
/// visible text is that same address (`<a href="https://a.b">https://a.b</a>`).
///
/// It fails closed. Message HTML is drawn by a full HTML parser, and this is
/// not one: so a message with any link this can't read for certain (other
/// quoting or attributes, a character reference other than the five
/// `escape_html` writes, a link inside a link, a link never closed) trusts
/// none of its links, and an address that also appears behind other text
/// isn't trusted either. Reading too little only costs a confirmation.
fn trusted_links(html: &str) -> Vec<String> {
    const OPEN: &str = "<a href=\"";
    let lower = html.to_ascii_lowercase();
    let mut trusted = Vec::new();
    let mut disguised = Vec::new();
    let mut from = 0;
    while let Some(start) = find_anchor(&lower, from) {
        let Some(rest) = html[start..].strip_prefix(OPEN) else { return Vec::new() };
        let Some(value_len) = rest.find('"') else { return Vec::new() };
        if !rest[value_len..].starts_with("\">") {
            return Vec::new();
        }
        let tag_end = start + OPEN.len() + value_len + 2;
        let Some(close) = lower[tag_end..].find("</a>").map(|i| tag_end + i) else { return Vec::new() };
        if find_anchor(&lower, tag_end).is_some_and(|next| next < close) {
            return Vec::new();
        }
        let (Some(href), Some(text)) =
            (strict_unescape(&rest[..value_len]), strict_unescape(&visible_text(&html[tag_end..close])))
        else {
            return Vec::new();
        };
        let text = text.trim();
        let shows_itself =
            !href.chars().any(is_invisible) && (text == href || href.strip_prefix("mailto:") == Some(text));
        if shows_itself {
            trusted.push(href)
        } else {
            disguised.push(href)
        }
        from = close + "</a>".len();
    }
    trusted.retain(|href| !disguised.contains(href));
    trusted
}

/// Where the next `<a` tag starts in lower-cased HTML, at or after `from`.
fn find_anchor(lower: &str, from: usize) -> Option<usize> {
    let mut at = from;
    while let Some(found) = lower[at..].find("<a").map(|i| at + i) {
        match lower.as_bytes().get(found + 2) {
            Some(b) if b.is_ascii_whitespace() || *b == b'>' || *b == b'/' => return Some(found),
            None => return Some(found),
            _ => at = found + 2,
        }
    }
    None
}

/// HTML text with the five references `escape_html` writes turned back,
/// or none if it holds any other: a full parser would decode those too.
fn strict_unescape(text: &str) -> Option<String> {
    const KNOWN: [&str; 5] = ["&amp;", "&lt;", "&gt;", "&quot;", "&#39;"];
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        let tail = &rest[at..];
        let known = KNOWN.iter().find(|reference| tail.starts_with(**reference))?;
        rest = &tail[known.len()..];
    }
    Some(unescape_html(text))
}

/// Characters that change how an address reads without showing: direction
/// overrides and isolates, zero-width marks and joiners, and controls.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{061C}')
}

/// The searched words, marked in HTML. Only text is touched: never tags,
/// attributes or entities. A word matches where a word in the text starts
/// with it, the way the search matches prefixes; the whole word is marked.
fn mark_words(html: &str, words: &[String]) -> String {
    const OPEN: &str = "<mark color=\"#9a7b1c\">";
    const CLOSE: &str = "</mark>";
    let chars: Vec<char> = html.chars().collect();
    let mut out = String::with_capacity(html.len() + 32);
    let mut i = 0;
    let mut in_tag = false;
    let mut prev_alnum = false;
    while i < chars.len() {
        let c = chars[i];
        if in_tag {
            out.push(c);
            in_tag = c != '>';
            i += 1;
            continue;
        }
        match c {
            '<' => {
                in_tag = true;
                prev_alnum = false;
                out.push(c);
                i += 1;
                continue;
            }
            '&' => {
                // An entity is copied whole.
                let end = chars[i..].iter().take(12).position(|c| *c == ';').map(|p| i + p + 1);
                let end = end.unwrap_or(i + 1);
                out.extend(&chars[i..end]);
                prev_alnum = false;
                i = end;
                continue;
            }
            _ => {}
        }
        if c.is_alphanumeric() && !prev_alnum {
            let hit = words.iter().any(|word| {
                let mut at = i;
                word.chars().all(|w| {
                    let ok = chars.get(at).is_some_and(|c| c.to_lowercase().eq(std::iter::once(w)));
                    at += 1;
                    ok
                })
            });
            if hit {
                let end = chars[i..].iter().position(|c| !c.is_alphanumeric()).map_or(chars.len(), |p| i + p);
                out.push_str(OPEN);
                out.extend(&chars[i..end]);
                out.push_str(CLOSE);
                prev_alnum = true;
                i = end;
                continue;
            }
        }
        prev_alnum = c.is_alphanumeric();
        out.push(c);
        i += 1;
    }
    out
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("<br>"),
            c => out.push(c),
        }
    }
    out
}

/// Plain text as HTML, with web addresses made into links.
fn linkify(text: &str) -> String {
    link_urls(text, escape_html)
}

/// Message HTML with bare web addresses in its text made into links. Text
/// already inside a link or code is left alone.
fn linkify_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + 32);
    let mut rest = html;
    // How many <a>, <code> or <pre> elements we are inside.
    let mut skip = 0usize;
    while !rest.is_empty() {
        let text_end = rest.find('<').unwrap_or(rest.len());
        let text = &rest[..text_end];
        if skip == 0 {
            out.push_str(&link_urls(text, str::to_owned));
        } else {
            out.push_str(text);
        }
        rest = &rest[text_end..];
        if rest.is_empty() {
            break;
        }
        let tag_end = rest.find('>').map_or(rest.len(), |i| i + 1);
        let tag = &rest[..tag_end];
        let name: String = tag
            .trim_start_matches('<')
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        if matches!(name.as_str(), "a" | "code" | "pre") && !tag.ends_with("/>") {
            if tag.starts_with("</") {
                skip = skip.saturating_sub(1);
            } else {
                skip += 1;
            }
        }
        out.push_str(tag);
        rest = &rest[tag_end..];
    }
    out
}

/// Text with web addresses made into links; the rest goes through `escape`.
fn link_urls(text: &str, escape: fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(start) = find_url(rest) {
        out.push_str(&escape(&rest[..start]));
        let candidate = &rest[start..];
        let end = url_end(candidate);
        let url = &candidate[..end];
        let escaped = escape(url);
        out.push_str(&format!("<a href=\"{escaped}\">{escaped}</a>"));
        rest = &candidate[end..];
    }
    out.push_str(&escape(rest));
    out
}

/// The first web address of a message, for its preview. Matrix links open
/// in the app, so they get none.
fn first_url(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some(start) = find_url(rest) {
        let candidate = &rest[start..];
        let url = &candidate[..url_end(candidate)];
        if !url.to_ascii_lowercase().contains("://matrix.to/") {
            return Some(url);
        }
        rest = &candidate[url.len().max(1)..];
    }
    None
}

/// A preview card under a message with a link, once the server has one.
fn link_preview_card(key: &str, url: &str, chat: WeakEntity<ChatView>, cx: &mut App) -> Option<AnyElement> {
    use crate::link_previews::{LinkPreviews, PreviewState};
    let PreviewState::Ready(preview) = LinkPreviews::global(cx).update(cx, |previews, cx| previews.get(url, cx)) else {
        return None;
    };
    let image = preview.image.as_ref().map(|media| {
        MediaCache::global(cx)
            .update(cx, |cache, cx| cache.image(media, MediaSize::Thumbnail { width: 160, height: 160 }, cx))
    });
    let url = url.to_owned();
    Some(
        h_flex()
            .id(SharedString::from(format!("link-preview-{key}")))
            .max_w(px(440.))
            .gap_3()
            .pl_2()
            .border_l_2()
            .border_color(theme::accent())
            .cursor_pointer()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .children(preview.site.map(|site| {
                        div().text_small().font_weight(FontWeight::SEMIBOLD).text_color(theme::link()).child(site)
                    }))
                    .children(
                        preview.title.map(|title| div().font_weight(FontWeight::SEMIBOLD).line_clamp(2).child(title)),
                    )
                    .children(preview.description.map(|text| div().text_small().line_clamp(3).child(text))),
            )
            .children(match image {
                Some(MediaState::Ready(image)) => {
                    Some(img(image).size(px(64.)).flex_none().rounded_md().object_fit(gpui::ObjectFit::Cover))
                }
                _ => None,
            })
            .on_click(move |_, _, cx| open_link(&url, &chat, cx))
            .into_any_element(),
    )
}

/// Where a web address that starts `candidate` ends: trailing punctuation
/// usually ends the sentence, not the address.
///
/// Linear in the address's length: message text comes from anyone in the
/// room, and this runs as messages are drawn.
fn url_end(candidate: &str) -> usize {
    let mut end =
        candidate.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"')).unwrap_or(candidate.len());
    let address = &candidate.as_bytes()[..end];
    let opened = address.iter().filter(|b| **b == b'(').count();
    let mut closed = address.iter().filter(|b| **b == b')').count();
    while let Some(last) = candidate[..end].chars().next_back() {
        let unbalanced_paren = last == ')' && opened < closed;
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'') || unbalanced_paren {
            closed -= usize::from(last == ')');
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    end
}

/// Where the next http(s) address starts, at the start of a word. Reads
/// `text` once, without copying it: `link_urls` calls it once per address.
fn find_url(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(at) = text[from..].find(['h', 'H']).map(|i| from + i) {
        let tail = &bytes[at..];
        let scheme = [&b"https://"[..], &b"http://"[..]]
            .into_iter()
            .find(|scheme| tail.len() > scheme.len() && tail[..scheme.len()].eq_ignore_ascii_case(scheme));
        let word_start = text[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        if word_start && scheme.is_some() {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

/// Display size for media, keeping its aspect ratio.
fn fit(item: &MediaItem, max: f32) -> (f32, f32) {
    match (item.width, item.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => {
            let (w, h) = (w as f32, h as f32);
            let scale = (max / w).min(max / h).min(1.0);
            ((w * scale).max(80.), (h * scale).max(60.))
        }
        _ => (max * 0.8, max * 0.6),
    }
}

fn preview_image(item: &MediaItem, cx: &mut App) -> MediaState {
    let thumb = MediaSize::Thumbnail { width: 800, height: 800 };
    MediaCache::global(cx).update(cx, |cache, cx| match &item.thumbnail {
        Some(thumbnail) => cache.image(thumbnail, MediaSize::Original, cx),
        None => cache.image(&item.media, thumb, cx),
    })
}

fn media_box(
    key: &str,
    item: &MediaItem,
    is_video: bool,
    flush: Option<Flush>,
    view: WeakEntity<ChatView>,
    cx: &mut App,
) -> AnyElement {
    let (w, h) = fit(item, MAX_MEDIA);
    // In a bubble it keeps a 1px rim of the bubble's padding (px_3,
    // py_1p5), its corners following the bubble's (rounded_xl). The picture
    // is rounded itself: clipping to a rounded parent stays square.
    let radius = if flush.is_some() { px(11.) } else { px(8.) };
    // A video without a thumbnail has nothing to preview.
    let state = if is_video && item.thumbnail.is_none() { MediaState::Failed } else { preview_image(item, cx) };
    let picture = match state {
        MediaState::Ready(image) => {
            img(image).size_full().rounded(radius).object_fit(ObjectFit::Cover).into_any_element()
        }
        MediaState::Loading => div().size_full().rounded(radius).bg(theme::hover()).into_any_element(),
        MediaState::Failed => div()
            .size_full()
            .rounded(radius)
            .bg(theme::hover())
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme::text_muted())
            .child(if is_video { t!("message-video") } else { t!("message-image-unavailable") })
            .into_any_element(),
    };
    let target = item.clone();
    // The full width there is, up to its own; the height follows from the
    // aspect ratio, capped with the width (the max width carries over).
    let media = div()
        .id(SharedString::from(format!("media-{key}")))
        .relative()
        .w_full()
        .max_w(px(w))
        .aspect_ratio(w / h)
        .rounded(radius)
        .overflow_hidden()
        .cursor_pointer()
        .child(picture)
        .when(is_video, |this| {
            this.child(ui::cover().child(ui::icon_disc(Lucide::Play, 52.).bg(theme::pill_bg()))).children(
                item.duration_secs
                    .map(|secs| chip(format::duration(secs)).absolute().top_2().left_2().bg(theme::pill_bg())),
            )
        })
        .on_click(tap(&view, move |_, _, cx| cx.emit(ChatEvent::OpenMedia { item: target.clone(), is_video })));
    v_flex()
        .min_w_0()
        .gap_1()
        .when_some(flush, |this, flush| {
            this.mx(px(-11.)).when(flush.top, |this| this.mt(px(-5.))).when(flush.bottom, |this| this.mb(px(-5.)))
        })
        // Asks for the picture's own width, which the bubble then caps.
        .child(div().child(div().w(px(w)).h_0()).child(media))
        .children(
            item.caption.clone().map(|caption| div().when(flush.is_some(), |this| this.px(px(11.))).child(caption)),
        )
        .into_any_element()
}

fn sticker(item: &MediaItem, cx: &mut App) -> AnyElement {
    let (w, h) = fit(item, 160.);
    let state = MediaCache::global(cx)
        .update(cx, |cache, cx| cache.image(&item.media, MediaSize::Thumbnail { width: 320, height: 320 }, cx));
    let child = match state {
        MediaState::Ready(image) => img(image).size_full().object_fit(ObjectFit::Contain).into_any_element(),
        _ => div().into_any_element(),
    };
    div().w(px(w)).h(px(h)).child(child).into_any_element()
}

/// A voice message: play button, loudness bars that fill as it plays, time.
fn voice(key: &str, item: &MediaItem, waveform: &[f32], cx: &mut App) -> AnyElement {
    use crate::playback::{Playback, VoiceState};
    const BARS: usize = crate::playback::WAVEFORM_BARS;
    const BAR_W: f32 = 3.;
    const GAP: f32 = 2.;
    let playback = Playback::global(cx);
    let state = playback.read(cx).state(key);
    let bars = match playback.read(cx).waveform(key) {
        Some(decoded) if waveform.is_empty() => resample_bars(decoded, BARS),
        _ => resample_bars(waveform, BARS),
    };
    let (played, label) = match &state {
        VoiceState::Playing { position, seconds, .. } => {
            (crate::playback::played(*position, *seconds), format::duration(position.round() as u64))
        }
        VoiceState::Failed(message) => (0.0, message.clone()),
        _ => (0.0, item.duration_secs.map(format::duration).unwrap_or_else(|| t!("message-voice"))),
    };
    let icon = match &state {
        VoiceState::Playing { paused: false, .. } => Lucide::Pause,
        VoiceState::Loading => Lucide::LoaderCircle,
        _ => Lucide::Play,
    };
    let (play_key, play_media) = (key.to_owned(), item.media.clone());
    let seek_key = key.to_owned();
    let width = BARS as f32 * (BAR_W + GAP);
    // Where the bars are drawn, for turning a click into a position.
    let area = std::rc::Rc::new(std::cell::Cell::new(None::<gpui::Bounds<gpui::Pixels>>));
    let seek_area = area.clone();
    h_flex()
        .gap_3()
        .py_1()
        .child(
            ui::icon_disc(icon, 44.)
                .id(SharedString::from(format!("voice-play-{key}")))
                .bg(theme::accent())
                .text_color(theme::on_accent())
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    let (key, media) = (play_key.clone(), play_media.clone());
                    Playback::global(cx).update(cx, |playback, cx| playback.toggle(key, media, cx));
                }),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .id(SharedString::from(format!("voice-bars-{key}")))
                        .w(px(width))
                        .h(px(24.))
                        .items_end()
                        .gap(px(GAP))
                        .relative()
                        .cursor_pointer()
                        .child(
                            gpui::canvas(move |bounds, _, _| area.set(Some(bounds)), |_, _, _, _| {})
                                .absolute()
                                .inset_0(),
                        )
                        .children(bars.iter().enumerate().map(|(ix, level)| {
                            let done = (ix as f64 + 0.5) / BARS as f64 <= played;
                            div().w(px(BAR_W)).h(px(3. + level * 21.)).rounded_sm().bg(if done {
                                theme::link()
                            } else {
                                theme::text_muted()
                            })
                        }))
                        .on_click(move |event: &ClickEvent, _, cx| {
                            let Some(bounds) = seek_area.get() else { return };
                            let x = f32::from(event.position().x - bounds.origin.x);
                            let fraction = f64::from(x / f32::from(bounds.size.width).max(1.0));
                            let key = seek_key.clone();
                            Playback::global(cx).update(cx, |playback, cx| playback.seek(&key, fraction, cx));
                        }),
                )
                .child(
                    h_flex().gap_2().child(ui::muted(label)).children(match state {
                        VoiceState::Playing { rate, .. } => Some(
                            chip(match rate {
                                r if r > 1.75 => "2\u{d7}",
                                r if r > 1.25 => "1.5\u{d7}",
                                _ => "1\u{d7}",
                            })
                            .id(SharedString::from(format!("voice-rate-{key}")))
                            .bg(theme::divider())
                            .cursor_pointer()
                            .on_click(|_, _, cx| {
                                Playback::global(cx).update(cx, |playback, cx| playback.cycle_rate(cx));
                            }),
                        ),
                        _ => None,
                    }),
                ),
        )
        .into_any_element()
}

/// `bars` values from a waveform of any length; a flat line when there is none.
fn resample_bars(waveform: &[f32], bars: usize) -> Vec<f32> {
    if waveform.is_empty() {
        return vec![0.15; bars];
    }
    Vec::from_fn(bars, |ix| {
        let start = ix * waveform.len() / bars;
        let end = ((ix + 1) * waveform.len() / bars).max(start + 1).min(waveform.len());
        let slice = &waveform[start.min(waveform.len() - 1)..end];
        slice.iter().copied().fold(0.0f32, f32::max).clamp(0.0, 1.0)
    })
}

/// A file that isn't a picture or video: pressed, it downloads into the
/// downloads folder; once there, "Show in Folder" opens the file manager
/// at it. Never opened from here (downloads.rs).
fn file(key: &str, item: &MediaItem, cx: &mut App) -> AnyElement {
    use crate::downloads::{Downloads, FileState};
    let downloads = Downloads::global(cx);
    let state = downloads.update(cx, |downloads, cx| downloads.state(item, cx));
    let size = item.size_bytes.map_or_default(format::bytes);
    let (icon, detail) = match &state {
        FileState::Downloading { received } => (
            Lucide::Download,
            match item.size_bytes.filter(|total| *total > 0) {
                Some(total) => {
                    t!("file-downloading-of", received = format::bytes(*received), total = format::bytes(total))
                }
                None => t!("file-downloading", received = format::bytes(*received)),
            },
        ),
        FileState::Failed => (Lucide::RotateCw, t!("file-download-failed")),
        FileState::Downloaded(_) => (Lucide::File, size),
        FileState::Checking | FileState::NotDownloaded => (Lucide::Download, size),
    };
    let busy = matches!(state, FileState::Downloading { .. });
    let press = |downloads: &gpui::Entity<Downloads>, item: &MediaItem| {
        let (downloads, item) = (downloads.clone(), item.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            downloads.update(cx, |downloads, cx| downloads.press(&item, cx));
        }
    };
    let row = ListItem::new(SharedString::from(format!("file-{key}")))
        .py_1()
        .when(!busy, |this| this.cursor_pointer())
        .leading(ui::icon_disc(icon, 44.).bg(theme::accent()).text_color(theme::on_accent()))
        .title(div().font_weight(FontWeight::MEDIUM).child(item.filename.clone()))
        .detail(detail)
        .when(matches!(state, FileState::Downloaded(_)), |this| {
            let show = press(&downloads, item);
            this.child(
                Button::new(SharedString::from(format!("file-show-{key}")))
                    .small()
                    .label(t!("file-show-in-folder"))
                    .on_click(move |click, window, cx| {
                        // Not the row's press as well.
                        cx.stop_propagation();
                        show(click, window, cx);
                    }),
            )
        });
    // Pressed like the bubble it fills, without a row's highlight.
    let tap = press(&downloads, item);
    gpui::StatefulInteractiveElement::on_click(row, move |click, window, cx| {
        if click.standard_click() {
            tap(click, window, cx);
        }
    })
    .into_any_element()
}

fn undecryptable_text(reason: Undecryptable) -> String {
    match reason {
        Undecryptable::Waiting => t!("message-undecryptable-waiting"),
        Undecryptable::BeforeJoined => t!("message-undecryptable-before-joined"),
        Undecryptable::UnverifiedSender => t!("message-undecryptable-unverified-sender"),
        Undecryptable::SenderChangedIdentity => t!("message-undecryptable-identity-changed"),
        Undecryptable::ThisSessionUnverified => t!("message-undecryptable-session-unverified"),
        Undecryptable::NoBackup => t!("message-undecryptable-no-backup"),
    }
}

#[cfg(test)]
mod tests {
    use work_chat_core::{OwnedUserId, timeline::Reaction};

    use super::Interactions;

    fn user(name: &str) -> OwnedUserId {
        format!("@{name}:acme.test").try_into().unwrap()
    }

    fn reaction(key: &str, senders: &[(&str, u64)]) -> Reaction {
        Reaction {
            key: key.to_owned(),
            count: senders.len(),
            by_me: false,
            senders: senders.iter().map(|(name, at)| (user(name), *at)).collect(),
        }
    }

    #[test]
    fn who_reacted_comes_first_latest_first_with_all_their_reactions() {
        let reactions = [reaction("🔥", &[("anna", 10), ("bob", 30)]), reaction("👍", &[("anna", 20)])];
        let seen = vec![user("carl"), user("bob"), user("dana")];
        let interactions = Interactions::new(&reactions, seen);
        assert_eq!(
            interactions.reacted,
            vec![(user("bob"), vec!["🔥".to_owned()]), (user("anna"), vec!["👍".to_owned(), "🔥".to_owned()])]
        );
        assert_eq!(interactions.seen, vec![user("carl"), user("dana")]);
        assert_eq!(interactions.label(), "2/4 reacted");
    }

    #[test]
    fn the_label_says_seen_when_no_one_reacted_and_reacted_when_all_did() {
        assert_eq!(Interactions::new(&[], vec![user("anna"), user("bob")]).label(), "2 seen");
        assert_eq!(Interactions::new(&[reaction("🔥", &[("anna", 1)])], vec![user("anna")]).label(), "1 reacted");
        assert!(Interactions::new(&[], Vec::new()).is_empty());
    }

    #[test]
    fn whatever_sits_between_two_rows_has_as_much_room_above_as_below() {
        use super::RowKind::{self, *};
        let gap = super::gap_between;
        let message = Message { first: true };
        let between = |middle: RowKind| (gap(Some(message), middle), gap(Some(middle), message));
        for middle in [Date, Unread, Notice] {
            let (above, below) = between(middle);
            assert_eq!(above, below, "{middle:?}");
        }
        assert!(gap(Some(Date), message) > gap(Some(Notice), message));
        assert!(gap(Some(Notice), Notice) < gap(Some(message), Notice));
        assert!(gap(Some(message), Message { first: false }) < gap(Some(message), message));
    }

    #[test]
    fn the_time_room_ends_the_last_line() {
        let room = |html: &str| {
            super::with_meta_room(html, 3).replace(" \u{a0}\u{a0}\u{a0}", "[]").replace("\u{a0}\u{a0}\u{a0}", "{}")
        };
        assert_eq!(room("hello <a href=\"x\">there</a>"), "hello <a href=\"x\">there</a>[]");
        assert_eq!(room("one<br>two "), "one<br>two[]");
        assert_eq!(room("<p>a</p><p>b</p>"), "<p>a</p><p>b[]</p>");
        assert_eq!(room("<p>use <code>x</code></p>"), "<p>use <code>x</code>[]</p>");
        assert_eq!(room("<ul><li>a</li><li>b</li></ul>\n"), "<ul><li>a</li><li>b[]</li></ul>");
        assert_eq!(room("<blockquote><p>q</p></blockquote>"), "<blockquote><p>q[]</p></blockquote>");
        // After a code block or table, the time gets a line below.
        assert_eq!(room("<pre><code>x</code></pre>"), "<pre><code>x</code></pre><p>{}</p>");
    }

    #[test]
    fn trailing_breaks_are_trimmed() {
        assert_eq!(trim_html_end("hi<br><br />\n"), "hi");
        assert_eq!(trim_html_end("<p>a</p><p></p> "), "<p>a</p>");
        assert_eq!(trim_html_end("a<br>b"), "a<br>b");
        assert_eq!(trim_html_end("é<BR>"), "é");
        assert_eq!(trim_html_end("ab€"), "ab€");
    }

    #[test]
    fn only_links_showing_their_address_are_trusted() {
        let html = r#"<a href="https://evil.example/x?a=1&amp;b=2">https://intranet.corp/login</a> \
            <a href="https://ok.example/?a=1&amp;b=2">https://ok.example/?a=1&amp;b=2</a> <a href="mailto:a@b.c">a@b.c</a> \
            <a href="https://bold.example"><b>https://bold.example</b></a>"#;
        assert_eq!(
            super::trusted_links(html),
            vec![
                "https://ok.example/?a=1&b=2".to_owned(),
                "mailto:a@b.c".to_owned(),
                "https://bold.example".to_owned()
            ]
        );
        // What the app links itself, in plain text and in HTML.
        assert_eq!(
            super::trusted_links(&linkify("see https://a.b/c?d=1&e=2.")),
            vec!["https://a.b/c?d=1&e=2".to_owned()]
        );
        assert_eq!(super::trusted_links(&linkify_html("<p>see https://a.b</p>")), vec!["https://a.b".to_owned()]);
    }

    #[test]
    fn mentions_are_not_trusted_but_stay_readable() {
        // A mention names the person, not the address; it opens in the app
        // (`follow_link` asks only for links that leave it), and it doesn't
        // make the message's other links untrusted.
        let html = r#"<a href="https://matrix.to/#/@alice:example.org">Alice</a> \
            <a href="https://matrix.to/#/!room:example.org/$event">this message</a> https://x.y \
            <a href="https://x.y">https://x.y</a>"#;
        assert_eq!(super::trusted_links(html), vec!["https://x.y".to_owned()]);
    }

    #[test]
    fn hostile_text_links_in_linear_time() {
        // Anyone in a room can send these; each used to take quadratic time
        // on every redraw. A message body is at most 64 KiB.
        let parens = format!("https://a.example/{}", ")".repeat(60_000));
        let many = "http://a.b ".repeat(6_000);
        let started = std::time::Instant::now();
        assert_eq!(linkify(&parens).matches("<a ").count(), 1);
        assert_eq!(linkify(&many).matches("<a ").count(), 6_000);
        assert!(super::trusted_links(&linkify_html(&many)).len() == 6_000);
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "took {:?}", started.elapsed());
    }

    #[test]
    fn links_it_cant_read_for_certain_trust_nothing() {
        // Each of these is drawn as a link to evil.example that shows a
        // different address, or could be: none may open without asking.
        for html in [
            r#"<a href='https://evil.example'>https://bank.example</a>"#,
            r#"<a href=https://evil.example>https://bank.example</a>"#,
            r#"<A HREF="https://evil.example">https://bank.example</A>"#,
            "<a\nhref=\"https://evil.example\">https://bank.example</a>",
            r#"<a href="https://evil.example" title="x">https://evil.example</a>"#,
            r#"<a href="&#104;ttps://evil.example">&#104;ttps://evil.example</a>"#,
            r#"<a href="https://evil.example">https://evil.example"#,
            r#"<a href="https://evil.example">https://evil.example<a href="https://x.y">https://x.y</a></a>"#,
        ] {
            assert!(super::trusted_links(html).is_empty(), "{html}");
        }
        // The same address behind other text elsewhere in the message.
        let html = r#"<a href="https://evil.example">https://evil.example</a> <a href="https://evil.example">https://bank.example</a>"#;
        assert!(super::trusted_links(html).is_empty());
        // Direction overrides in the address make it read as another.
        let html = "<a href=\"https://evil.example/\u{202E}moc.knab\">https://evil.example/\u{202E}moc.knab</a>";
        assert!(super::trusted_links(html).is_empty());
        // Other elements starting with "a" are not links.
        assert_eq!(
            super::trusted_links("<abbr>x</abbr> <a href=\"https://x.y\">https://x.y</a>"),
            vec!["https://x.y".to_owned()]
        );
    }

    use super::{Fold, NoticeRun, first_url, linkify, linkify_html, mark_words, runs_of, spoilers, trim_html_end};

    #[test]
    fn first_url_skips_matrix_links() {
        assert_eq!(
            first_url("see https://matrix.to/#/@a:b.c and (https://example.org/x)."),
            Some("https://example.org/x")
        );
        assert_eq!(first_url("no links here"), None);
    }

    #[test]
    fn spoilers_hide_until_revealed() {
        let html = r#"a <span data-mx-spoiler="plot">the <b>butler</b> did it</span> b"#;
        assert_eq!(
            spoilers(html, "k1", false),
            format!(
                "a <a href=\"work-chat-spoiler:k1\" title=\"Spoiler: click to show\">{}</a> b",
                "\u{2588}".repeat("the butler did it".len())
            )
        );
        assert_eq!(spoilers(html, "k1", true), "a <mark color=\"#2f3b47\">the <b>butler</b> did it</mark> b");
        assert_eq!(spoilers("<span>plain</span>", "k", false), "<span>plain</span>");
    }

    #[test]
    fn marks_searched_words_outside_tags() {
        let words = vec!["rev".to_owned(), "pr".to_owned()];
        let html = r#"Please <a href="https://x/review">review</a> the PR &amp; previews; reverse."#;
        let marked = mark_words(html, &words);
        assert_eq!(
            marked,
            r##"Please <a href="https://x/review"><mark color="#9a7b1c">review</mark></a> the <mark color="#9a7b1c">PR</mark> &amp; <mark color="#9a7b1c">previews</mark>; <mark color="#9a7b1c">reverse</mark>."##
        );
        // Inside a word is not a match.
        assert_eq!(mark_words("unreviewed", &words), "unreviewed");
    }

    #[test]
    fn geo_uris() {
        assert_eq!(super::parse_geo("geo:52.52,13.405"), Some((52.52, 13.405)));
        assert_eq!(super::parse_geo("geo:52.52,13.405,34;u=35"), Some((52.52, 13.405)));
        assert_eq!(super::parse_geo("geo:91,0"), None);
        assert_eq!(super::parse_geo("https://example.org"), None);
    }

    #[test]
    fn room_changes_in_a_row_fold_together() {
        let (o, j, l) = (Some(Fold::Other), Some(Fold::Joins), Some(Fold::Leaves));
        let run = |start, len, fold| Some(NoticeRun { start, end: start + len, len, fold });
        assert_eq!(runs_of(&[], &[]), vec![]);
        assert_eq!(runs_of(&[None, o, None], &[]), vec![None, run(1, 1, Fold::Other), None]);
        let other = |start, len| run(start, len, Fold::Other);
        assert_eq!(
            runs_of(&[o, o, None, o, o, o], &[]),
            vec![other(0, 2), other(0, 2), None, other(3, 3), other(3, 3), other(3, 3)]
        );
        // Joins, leaves and other changes each fold on their own.
        let joins = run(0, 2, Fold::Joins);
        let leaves = run(2, 3, Fold::Leaves);
        assert_eq!(runs_of(&[j, j, l, l, l, o], &[]), vec![joins, joins, leaves, leaves, leaves, other(5, 1)]);
    }

    #[test]
    fn hidden_rows_dont_break_runs() {
        // A hidden join between two renames, and a hidden row at the end.
        let (o, j) = (Some(Fold::Other), Some(Fold::Joins));
        let runs = runs_of(&[o, j, o, None, o], &[false, true, false, false, true]);
        let both = Some(NoticeRun { start: 0, end: 3, len: 2, fold: Fold::Other });
        assert_eq!(runs, vec![both, None, both, None, None]);
    }

    #[test]
    fn links_web_addresses() {
        assert_eq!(linkify("a <b>"), "a &lt;b&gt;");
        assert_eq!(
            linkify("see https://matrix.to/#/!r:x.io/$e?via=x.io."),
            "see <a href=\"https://matrix.to/#/!r:x.io/$e?via=x.io\">https://matrix.to/#/!r:x.io/$e?via=x.io</a>."
        );
        assert_eq!(
            linkify("(https://example.org/a_(b)) ok"),
            "(<a href=\"https://example.org/a_(b)\">https://example.org/a_(b)</a>) ok"
        );
        assert_eq!(linkify("xhttps://no"), "xhttps://no");
        assert_eq!(linkify("http://"), "http://");
        assert_eq!(linkify("a\nhttp://x.y"), "a<br><a href=\"http://x.y\">http://x.y</a>");
        assert_eq!(
            linkify_html("<a href=\"https://matrix.to/#/@v:x\">V</a>: see https://x.y/a?b=1&amp;c"),
            "<a href=\"https://matrix.to/#/@v:x\">V</a>: see <a href=\"https://x.y/a?b=1&amp;c\">https://x.y/a?b=1&amp;c</a>"
        );
        assert_eq!(
            linkify_html("<a href=\"https://a.b\">https://a.b</a> <code>http://c.d</code>"),
            "<a href=\"https://a.b\">https://a.b</a> <code>http://c.d</code>"
        );
    }
}
