//! The bar under a room's messages, to write in: the text, what it replies
//! to or edits, files to send with it, a voice message being recorded, and
//! people to mention.
//!
//! A view of its own beside the messages in the chat
//! ([`super::chat::ChatView`]): its cursor blinks twice a second, and that
//! draws this bar and the chat around it again, never the messages.

use std::{
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    AppContext as _, ClickEvent, ClipboardEntry, Context, ElementId, Entity, EventEmitter, Image, ImageSource,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, PathPromptOptions, Render, SharedString,
    Styled as _, StyledImage as _, Task, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::{
    Icon, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{
        Enter as InputEnter, Escape as InputEscape, IndentInline, InlineToken, InlineTokenContext, InputEvent,
        MoveDown, MoveUp, Paste, Textarea, TextareaState,
    },
    menu::PopupMenuItem,
    notification::Notification,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    OwnedEventId, Session,
    people::Person,
    rooms::RoomEntry,
    timeline::{EventEntry, ItemId, Mention, RoomTimeline, Upload},
};

use super::chat::{ChatEvent, MessageAction, Target, report_failure};
use super::timeline::TimelineView;
use super::{
    avatar::avatar,
    message,
    ui::{self, ListItem},
};
use crate::theme::TextScale as _;
use crate::{format, motion, runtime, theme};

/// What the composer asks of the chat around it.
pub enum ComposerEvent {
    /// Ask for a poll's question and answers.
    NewPoll,
    /// Ask before telling the chat where the user is, for `duration`
    /// (`label` says how long).
    ShareLocation { duration: Duration, label: String },
}

/// A file waiting in the composer until the message is sent.
struct Attachment {
    upload: Upload,
    name: SharedString,
    size: u64,
    preview: Option<ImageSource>,
}

const IMAGE_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "heic"];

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

/// An icon button with a larger icon than [`ui::icon_button`]'s: the main
/// controls of the bar under the chat (the composer, a recording).
fn bar_button(id: impl Into<ElementId>, icon: Lucide, size: f32, tip: impl Into<SharedString>) -> Button {
    ui::icon_button(id, icon, tip).icon(Icon::new(icon).size(px(size)))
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

/// How many people the mention list offers at once.
const MENTION_CHOICES: usize = 6;

/// An `@name` being typed: where the `@` is (a byte offset) and what
/// follows it.
#[derive(Clone, PartialEq)]
struct MentionQuery {
    start: usize,
    query: String,
}

/// A voice message being recorded; dropping it throws the audio away.
struct Recording {
    /// While still recording.
    recorder: Option<crate::audio::Recorder>,
    /// Once stopped: the audio and its sample rate.
    taken: Option<(Vec<f32>, f64)>,
    preview: Option<crate::audio::Player>,
    /// See `ComposerView::recording_ticker`.
    _ticker: Task<()>,
}

impl Drop for Recording {
    fn drop(&mut self) {
        if let Some((samples, _)) = &mut self.taken {
            samples.iter_mut().for_each(|s| *s = 0.0);
        }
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

pub struct ComposerView {
    session: Session,
    room: RoomEntry,
    /// The messages, for where a sent message shows and what ↑ edits.
    timeline: Entity<TimelineView>,
    text: Entity<TextareaState>,
    /// Whether the text was empty when last seen, to re-render when that flips.
    empty: bool,
    compose: Compose,
    attachments: Vec<Attachment>,
    /// A voice message being recorded.
    recording: Option<Recording>,
    /// The latest send's place in line: the next send waits for it, so
    /// messages go out in the order they were sent even when one needs a
    /// slow step (reading a file, encoding a voice message) first.
    send_turn: Option<tokio::sync::oneshot::Receiver<()>>,
    /// When we last told the room we are typing.
    typing_sent: Option<Instant>,
    /// A draft put back into the composer: seeing it is not typing.
    restored_draft: Option<String>,
    /// The room's members, loaded the first time someone types `@` and
    /// kept up to date from then on.
    members: Option<Rc<Vec<Person>>>,
    _members_task: Option<Task<()>>,
    mention_query: Option<MentionQuery>,
    /// The people matching `mention_query`, found when it or the members
    /// change rather than on every redraw: a big room has thousands.
    mention_matches: Vec<Person>,
    /// The highlighted choice in the mention list.
    mention_ix: usize,
    /// People picked from the mention list for the message being typed.
    mentions: Vec<Mention>,
}

impl EventEmitter<ChatEvent> for ComposerView {}
impl EventEmitter<ComposerEvent> for ComposerView {}

impl ComposerView {
    pub fn new(
        session: Session,
        room: RoomEntry,
        timeline: Entity<TimelineView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The mention list's faces.
        cx.observe(&crate::media::MediaCache::global(cx), |_, _, cx| cx.notify()).detach();
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .placeholder(t!("chat-composer-placeholder"))
                .submit_on_enter(true)
        });
        cx.subscribe_in(&text, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
            InputEvent::Change => {
                this.changed(cx);
                // The send button replaces the microphone once there is text.
                let empty = this.text.read(cx).value().trim().is_empty();
                if empty != this.empty {
                    this.empty = empty;
                    cx.notify();
                }
            }
            _ => {}
        })
        .detach();
        text.update(cx, |state, cx| state.focus(window, cx));
        Self {
            session,
            room,
            timeline,
            text,
            empty: true,
            compose: Compose::Message,
            attachments: Vec::new(),
            recording: None,
            send_turn: None,
            typing_sent: None,
            restored_draft: None,
            members: None,
            _members_task: None,
            mention_query: None,
            mention_matches: Vec::new(),
            mention_ix: 0,
            mentions: Vec::new(),
        }
    }

    /// The chat's latest details: whether it is direct (no mentions then),
    /// whether it was replaced.
    pub fn set_room(&mut self, room: RoomEntry, cx: &mut Context<Self>) {
        if room != self.room {
            self.room = room;
            cx.notify();
        }
    }

    /// The chat is being closed: we stop typing.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if self.typing_sent.take().is_some() {
            self.send_typing(false, cx);
        }
    }

    /// Reply to `target`, in its thread when it is in one or `action` asks
    /// for that.
    pub fn reply(&mut self, action: MessageAction, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let event = &target.event;
        let Some(event_id) = event.event_id.clone() else { return };
        let text = preview_text(event);
        let name = super::name::short(&event.sender_name);
        self.leave_edit(window, cx);
        self.compose = match (action, target.thread.clone()) {
            // Inside a thread every reply stays in it, answering the
            // message it was started from.
            (_, Some(root)) => Compose::ThreadReply { root, reply_to: Some(event_id), name, text },
            (MessageAction::ReplyInThread, None) => {
                self.timeline.update(cx, |timeline, cx| timeline.expand_thread(event_id.clone(), cx));
                Compose::ThreadReply { root: event_id, reply_to: None, name, text }
            }
            _ => Compose::Reply { event_id, name, text },
        };
        self.focus(window, cx);
        cx.notify();
    }

    /// Edit one of our messages in place of the text, which comes back
    /// once the edit is done.
    pub fn edit(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let event = &target.event;
        let text = event.text().unwrap_or_default().to_owned();
        let (thread, item, draft) = (target.thread.clone(), event.item_id.clone(), self.draft(cx));
        self.compose = Compose::Edit { thread, item, text: text.clone(), draft };
        self.text.update(cx, |state, cx| state.set_value(text, window, cx));
        self.focus(window, cx);
        cx.notify();
    }

    /// Files dropped on the chat.
    pub fn drop_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.attach_paths(paths, cx);
        self.focus(window, cx);
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |state, cx| state.focus(window, cx));
    }

    /// What is typed but not sent, kept when switching chats.
    pub fn draft(&self, cx: &gpui::App) -> String {
        match &self.compose {
            Compose::Edit { draft, .. } => draft.clone(),
            _ => self.text.read(cx).value().to_string(),
        }
    }

    pub fn set_draft(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.restored_draft = Some(text.clone());
        self.text.update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// Tell the room we are typing, or stopped; offer people for `@`.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.update_mention_query(cx);
        if matches!(self.compose, Compose::Edit { .. }) {
            return;
        }
        let value = self.text.read(cx).value().to_string();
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

    /// Escape closes the mention list, or drops a reply, edit or attachments.
    fn escape(&mut self, _: &InputEscape, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            cx.notify();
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
    fn up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        let choices = self.mention_choices().len();
        if choices > 0 {
            self.mention_ix = (self.mention_ix + choices - 1) % choices;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if !matches!(self.compose, Compose::Message) || !self.text.read(cx).value().is_empty() {
            return;
        }
        if let Some(event) = self.timeline.read(cx).last_own_editable() {
            self.edit(Target { thread: None, event }, window, cx);
            cx.stop_propagation();
        }
    }

    fn down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        let choices = self.mention_choices().len();
        if choices > 0 {
            self.mention_ix = (self.mention_ix + 1) % choices;
            cx.notify();
            cx.stop_propagation();
        }
    }

    /// Enter or Tab picks the highlighted person while the list is open.
    fn enter(&mut self, action: &InputEnter, window: &mut Window, cx: &mut Context<Self>) {
        if !action.shift && !action.secondary && self.pick_mention(None, window, cx) {
            cx.stop_propagation();
        }
    }

    fn tab(&mut self, _: &IndentInline, window: &mut Window, cx: &mut Context<Self>) {
        if self.pick_mention(None, window, cx) {
            cx.stop_propagation();
        }
    }

    /// Find an `@name` right before the cursor.
    fn update_mention_query(&mut self, cx: &mut Context<Self>) {
        let query = if self.room.is_direct {
            None
        } else {
            let state = self.text.read(cx);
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
        if self.mention_query.is_some() && self._members_task.is_none() {
            self.load_members(cx);
        }
    }

    fn load_members(&mut self, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let room_id = self.room.id.clone();
        let members = move || session.watch_members(&room_id);
        self._members_task = Some(runtime::follow(cx, members, |this, members, cx| match members {
            Ok(members) => {
                let first = this.members.replace(Rc::new(members)).is_none();
                // Not under someone choosing from the list: the next key
                // they press finds the new people.
                if first {
                    this.mention_matches = this.find_mention_matches();
                    cx.notify();
                }
            }
            Err(error) => {
                tracing::warn!("could not load members: {error:#}");
                // The next `@` tries again.
                if this.members.is_none() {
                    this._members_task = None;
                }
            }
        }));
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
            let state = self.text.read(cx);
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
        self.text.update(cx, |state, cx| {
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
        let (main, thread) = self.timeline.update(cx, |timeline, cx| {
            match &thread_root {
                Some(root) => timeline.expand_thread(root.clone(), cx),
                None => timeline.scroll_to_end(cx),
            }
            (timeline.timeline_for(None), thread_root.as_ref().and_then(|root| timeline.timeline_for(Some(root))))
        });
        let (done, turn) = tokio::sync::oneshot::channel();
        SendRoute { previous: self.send_turn.replace(turn), _done: done, main, thread_root, thread, reply_to }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text.read(cx).value().trim().to_owned();
        if let Compose::Edit { thread, item, .. } = &self.compose {
            if text.is_empty() {
                return;
            }
            let Some(timeline) = self.timeline.read(cx).timeline_for(thread.as_ref()) else { return };
            let item = item.clone();
            self.leave_edit(window, cx);
            report_failure(async move { timeline.edit(&item, &text).await }, window, cx);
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
        self.text.update(cx, |state, cx| state.clean(window, cx));
        report_failure(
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
            self.focus(window, cx);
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

    /// The row to write in: the attach menu, the text, then the button
    /// that sends (or saves an edit), or records a voice message.
    fn composer_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let editing = matches!(self.compose, Compose::Edit { .. });
        let sends = editing || !self.attachments.is_empty() || !self.text.read(cx).value().trim().is_empty();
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
                    .child(Textarea::new(&self.text).appearance(false).token(mention_chip)),
            )
            .child(
                ui::icon_button(id, icon, tip)
                    .flex_none()
                    .icon(Icon::new(icon).size(px(22.)).when(sends, |icon| icon.text_color(theme::link())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if sends {
                            this.send(window, cx);
                            this.focus(window, cx);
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
                    .on_click(message::in_chat(&view, move |_, _, cx| {
                        cx.emit(ComposerEvent::ShareLocation { duration, label: label.clone() })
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
                    .on_click(message::in_chat(&view, |_, _, cx| cx.emit(ComposerEvent::NewPoll))),
            )
            .separator()
            .item(live(t!("chat-live-15m"), 15))
            .item(live(t!("chat-live-1h"), 60))
            .item(live(t!("chat-live-8h"), 8 * 60))
        })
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
        report_failure(send, window, cx);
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
}

impl Render for ComposerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let banner = self.compose_banner(cx);
        let successor = self.successor_bar(cx);
        let replaced = successor.is_some();
        let strip = self.attachment_strip(cx);
        // The keys run before the text box handles them; not stopping
        // propagation lets it handle the key as usual.
        v_flex()
            .relative()
            .capture_action(cx.listener(Self::paste))
            .capture_action(cx.listener(Self::escape))
            .capture_action(cx.listener(Self::up))
            .capture_action(cx.listener(Self::down))
            .capture_action(cx.listener(Self::enter))
            .capture_action(cx.listener(Self::tab))
            .children(banner.map(|banner| motion::rise_in("compose-banner", div().child(banner))))
            .children(strip.map(|strip| motion::rise_in("attachment-strip", div().child(strip))))
            .children(successor)
            .children(self.recording_bar(cx))
            .when(!replaced && self.recording.is_none(), |this| this.child(self.composer_bar(cx)))
            // Over the timeline, just above the composer; last, so it
            // paints over the composer's parts too.
            .children(self.mention_list(cx).map(|list| {
                div().absolute().left_2().right_2().bottom_full().mb_1().child(motion::rise_in("mention-list", list))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
