//! Left side: the folder rail (all chats, people, spaces) and the chat list.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui::{
    AppContext as _, ClickEvent, ClipboardItem, Context, ElementId, Entity, EventEmitter, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
};
use gpui_component::{
    Icon, IconName, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::PopupMenuItem,
    notification::Notification,
    spinner::Spinner,
    v_flex,
};
use gpui_kit_assets::IconName as Lucide;
use work_chat_core::{
    OwnedRoomId, OwnedUserId, Session, Vector,
    people::Person,
    rooms::{Delivery, LastMessage, RoomEntry, Sender, SpaceEntry},
    search::MessageHit,
    spaces::{SpaceChild, SpaceDirectory},
};

use super::layout::ListMode;
use super::resizable::ResizablePanel;
use super::{
    avatar::avatar,
    float::{self, ContextMenuExt as _},
    rail,
    room_menu::{self, RoomAction},
};
use crate::theme::TextScale as _;
use crate::{format, runtime, theme};

/// What the chat list asks the main view to do.
pub enum ChatListEvent {
    /// A chat was picked.
    OpenRoom(RoomEntry),
    /// A person was picked in search.
    OpenPerson(OwnedUserId),
    /// "New message" or "New group" was chosen.
    StartChat(super::people_picker::PickerMode),
    /// A message was picked in search.
    OpenMessage(MessageHit),
    /// A public room the user is not in was picked in search.
    OpenPublicRoom(SpaceChild),
    /// Show a room's info panel without opening the chat.
    ShowRoomInfo(OwnedRoomId),
    /// The user left the room (or declined the invitation); close it if open.
    LeftRoom(OwnedRoomId),
    /// Rooms changed: their names, photos, members or latest messages.
    RoomsChanged,
    /// Show a space's home page, with `focus` (a room not joined yet) on top.
    OpenSpaceHome { space: OwnedRoomId, focus: Option<OwnedRoomId> },
    /// "Leave space…" was picked in a space's menu.
    LeaveSpace(OwnedRoomId),
    /// A folder was picked in the rail: the list must show, whatever
    /// covers it.
    ShowList,
    /// "New space" was chosen.
    NewSpace,
    /// The user's own name or photo loaded, after a start or a change.
    MeChanged,
    /// Picked in the rail: the settings window, or one of its actions.
    Settings(super::settings::SettingsAction),
}

/// Search results beyond chat names, fetched as the query settles.
#[derive(Default)]
struct SearchResults {
    query: String,
    people: Vec<Person>,
    messages: Vec<MessageHit>,
    /// Public rooms on the server the user is not in.
    public_rooms: Vec<SpaceChild>,
    loading: bool,
    task: Option<Task<()>>,
}

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
const SEARCH_LIMIT: usize = 50;
const SEARCH_CHATS_SHOWN: usize = 20;
const PUBLIC_ROOMS_SHOWN: u32 = 10;

/// A space's rooms as the server lists them, joined or not.
#[derive(Default)]
pub struct Directory {
    pub data: Option<Rc<SpaceDirectory>>,
    ids: HashSet<OwnedRoomId>,
    pub loading: bool,
    pub error: Option<String>,
}

/// One row of the list.
enum Row {
    /// Heads the rooms of the space the user is not in; folds them away.
    Others {
        count: usize,
        collapsed: bool,
    },
    Chat(Arc<RoomEntry>),
    /// A room of the current space the user is not in.
    Unjoined(SpaceChild),
    Status(String),
}

#[derive(Clone, PartialEq, Eq)]
pub enum Folder {
    All,
    People,
    Space(OwnedRoomId),
}

pub struct ChatList {
    session: Session,
    /// Shared with the rows drawn, so a redraw copies no room.
    rooms: Vector<Arc<RoomEntry>>,
    spaces: Vec<SpaceEntry>,
    folder: Folder,
    selected: Option<OwnedRoomId>,
    search: Entity<InputState>,
    scroll: UniformListScrollHandle,
    loaded: bool,
    /// Rooms whose missing preview we already tried to load.
    preview_requested: HashSet<OwnedRoomId>,
    /// A room to open as soon as it appears in the list (just created or
    /// joined), and since when. After a while the user has moved on, and it
    /// no longer opens by itself.
    pending_open: Option<(OwnedRoomId, std::time::Instant)>,
    /// Unsent text of chats that are not open. Kept in memory only: message
    /// text never goes to disk unencrypted.
    drafts: HashMap<OwnedRoomId, String>,
    /// Space directories, by top-level space. In memory only.
    directories: HashMap<OwnedRoomId, Directory>,
    /// Spaces whose "other rooms" section is folded.
    others_collapsed: HashSet<OwnedRoomId>,
    results: SearchResults,
    /// The user's own name and photo, for the rail.
    me: Option<Person>,
    /// The list's width, as dragged; saved once the drag pauses, or when
    /// the app quits or the list goes before then.
    list_width: Pixels,
    /// How it shows beside the chat, as the main view lays it out.
    mode: ListMode,
    /// Filling the window, the header shows the search box only once asked
    /// to; until then, a title and a search button.
    search_open: bool,
    width_saved: bool,
    _save_width: Option<Task<()>>,
    _save_width_on_exit: [gpui::Subscription; 2],
    _me_task: Option<Task<()>>,
    _feeds: Vec<Task<()>>,
}

impl EventEmitter<ChatListEvent> for ChatList {}

/// Where the user stands with a room.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Outside,
    Invited,
    /// Asked to join, waiting to be let in.
    Knocked,
    Joined,
}

impl Standing {
    fn of(room: Option<&RoomEntry>) -> Self {
        match room {
            Some(room) if room.is_invite => Self::Invited,
            Some(room) if room.is_knocked => Self::Knocked,
            Some(_) => Self::Joined,
            None => Self::Outside,
        }
    }
}

/// A row as in Telegram: a name line and two lines of preview, tight.
const ROW_HEIGHT: f32 = 68.;
const ROW_AVATAR: f32 = 48.;
/// Between the list's edge and the avatar, and the avatar and the text.
const ROW_INSET: f32 = 10.;
/// The name's line and the preview's lines: a little tighter than text
/// elsewhere, so three fit in a row.
const NAME_LINE: f32 = 18.;
const PREVIEW_LINE: f32 = 17.;
/// The list's width (the rail aside) unless the user drags it, and how far
/// they may: at most half the window, so the chat keeps the rest.
const LIST_WIDTH: Pixels = px(340.);
const LIST_MIN: Pixels = px(260.);
const LIST_MAX: Pixels = px(560.);

/// The widest the list may be dragged in a window `viewport` wide: half of
/// it, within the bounds.
fn list_max(viewport: Pixels) -> Pixels {
    LIST_MAX.min(viewport / 2.).max(LIST_MIN)
}

impl ChatList {
    pub fn new(session: &Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rooms_task = runtime::follow(
            cx,
            || session.room_list(),
            |this, diffs, cx| {
                for diff in diffs {
                    diff.map(Arc::new).apply(&mut this.rooms);
                }
                this.loaded = true;
                cx.emit(ChatListEvent::RoomsChanged);
                crate::notify::set_badge(this.unread_in(&Folder::All) as u64);
                match this.pending_open.clone() {
                    Some((id, since)) if since.elapsed() < Duration::from_secs(30) => this.open_room(&id, cx),
                    Some(_) => this.pending_open = None,
                    None => {}
                }
                cx.notify();
            },
        );
        let spaces_task = runtime::follow(
            cx,
            || session.spaces(),
            |this, spaces, cx| {
                this.spaces = spaces;
                cx.notify();
            },
        );

        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("list-search-placeholder")).clean_on_escape());
        cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                this.search_changed(cx);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.open_first_result(window, cx),
            // Left empty, the search box gives way to the title again.
            InputEvent::Blur if this.search.read(cx).value().is_empty() => {
                this.search_open = false;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        // Drawn as a cached view (see `layout`), it redraws only when told
        // to: when a photo it shows arrives, or the update banner changes.
        cx.observe(&crate::media::MediaCache::global(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&crate::update::updater(cx), |_, _, cx| cx.notify()).detach();

        let mut this = Self {
            session: session.clone(),
            rooms: Vector::new(),
            spaces: Vec::new(),
            folder: Folder::All,
            selected: None,
            search,
            scroll: UniformListScrollHandle::new(),
            loaded: false,
            preview_requested: HashSet::new(),
            pending_open: None,
            drafts: HashMap::new(),
            directories: HashMap::new(),
            others_collapsed: HashSet::new(),
            results: SearchResults::default(),
            me: None,
            list_width: crate::settings::get(cx).chat_list_width.map_or(LIST_WIDTH, |width| px(width as f32)),
            mode: ListMode::Column,
            search_open: false,
            width_saved: true,
            _save_width: None,
            _save_width_on_exit: [
                cx.on_app_quit(|this, cx| {
                    this.save_width(cx);
                    async {}
                }),
                cx.on_release(|this, cx| this.save_width(cx)),
            ],
            _me_task: None,
            _feeds: vec![rooms_task, spaces_task],
        };
        this.reload_me(cx);
        this
    }

    /// Load the user's own name and photo again, after either changed.
    pub fn reload_me(&mut self, cx: &mut Context<Self>) {
        let session = self.session.clone();
        self._me_task = Some(runtime::run(cx, async move { session.own_profile().await }, |this, result, cx| {
            match result {
                Ok(me) => {
                    this.me = Some(me);
                    cx.emit(ChatListEvent::MeChanged);
                }
                Err(error) => tracing::warn!("loading own profile failed: {error:#}"),
            }
            cx.notify();
        }));
    }

    pub fn me(&self) -> Option<&Person> {
        self.me.as_ref()
    }

    pub fn session_user_id(&self) -> work_chat_core::OwnedUserId {
        self.session.user_id()
    }

    pub fn set_folder(&mut self, folder: Folder, cx: &mut Context<Self>) {
        if let Folder::Space(id) = &folder {
            self.load_directory(id.clone(), cx);
        }
        self.folder = folder;
        self.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    /// Picking a space in the rail shows its folder and its home page.
    pub fn open_space(&mut self, space: OwnedRoomId, cx: &mut Context<Self>) {
        self.set_folder(Folder::Space(space.clone()), cx);
        self.show_space_home(space, None, cx);
    }

    fn show_space_home(&mut self, space: OwnedRoomId, focus: Option<OwnedRoomId>, cx: &mut Context<Self>) {
        self.selected = Some(focus.clone().unwrap_or_else(|| space.clone()));
        cx.emit(ChatListEvent::OpenSpaceHome { space, focus });
        cx.notify();
    }

    /// (Re)loads a space's rooms from the server; what was loaded before
    /// stays on screen meanwhile.
    pub fn load_directory(&mut self, space: OwnedRoomId, cx: &mut Context<Self>) {
        let directory = self.directories.entry(space.clone()).or_default();
        if directory.loading {
            return;
        }
        directory.loading = true;
        directory.error = None;
        let session = self.session.clone();
        let id = space.clone();
        runtime::run(cx, async move { session.space_directory(&id).await }, move |this, result, cx| {
            let directory = this.directories.entry(space).or_default();
            directory.loading = false;
            match result {
                Ok(data) => {
                    directory.ids = data.children.iter().map(|c| c.id.clone()).collect();
                    directory.data = Some(Rc::new(data));
                }
                Err(error) => {
                    tracing::warn!("could not load the space's rooms: {error:#}");
                    directory.error = Some(format!("{error:#}"));
                }
            }
            cx.notify();
        })
        .detach();
    }

    fn toggle_others(&mut self, cx: &mut Context<Self>) {
        if let Folder::Space(space) = &self.folder
            && !self.others_collapsed.remove(space)
        {
            self.others_collapsed.insert(space.clone());
        }
        cx.notify();
    }

    pub fn directory(&self, space: &OwnedRoomId) -> Option<&Directory> {
        self.directories.get(space)
    }

    /// The room, when the user is in it or invited to it.
    pub fn known_room(&self, id: &OwnedRoomId) -> Option<&RoomEntry> {
        self.rooms.iter().find(|room| &room.id == id).map(|room| &**room)
    }

    /// Where the user stands with a room.
    pub fn standing(&self, id: &OwnedRoomId) -> Standing {
        Standing::of(self.known_room(id))
    }

    /// Where the user stands with each of their rooms, for checking many.
    pub fn standings(&self) -> HashMap<&OwnedRoomId, Standing> {
        self.rooms.iter().map(|room| (&room.id, Standing::of(Some(room)))).collect()
    }

    pub fn folder(&self) -> &Folder {
        &self.folder
    }

    #[cfg(feature = "demo")]
    pub fn room_count(&self) -> usize {
        self.rooms.len()
    }

    pub fn spaces(&self) -> &[SpaceEntry] {
        &self.spaces
    }

    /// Unread, unmuted chats per folder, for the rail badges.
    pub fn unread_in(&self, folder: &Folder) -> usize {
        let in_folder = self.folder_filter(folder);
        self.rooms
            .iter()
            .filter(|room| {
                has_unread(room) && !room.is_muted && (!room.is_mentions_only || room.mentions > 0) && in_folder(room)
            })
            .count()
    }

    /// Whether a room shows in `folder`; the folder's space is looked up
    /// once, for all the rooms asked about.
    fn folder_filter<'a>(&'a self, folder: &'a Folder) -> impl Fn(&RoomEntry) -> bool + 'a {
        let space = match folder {
            Folder::Space(id) => self.spaces.iter().find(|space| &space.id == id),
            _ => None,
        };
        let directory = space.and_then(|space| self.directories.get(&space.id));
        move |room| {
            if room.is_space {
                return false;
            }
            match folder {
                Folder::All => true,
                Folder::People => room.is_direct,
                Folder::Space(_) => space.is_some_and(|space| {
                    space.rooms.contains(&room.id)
                        || directory.is_some_and(|directory| directory.ids.contains(&room.id))
                        || room.parent_spaces.iter().any(|parent| parent == &space.id || space.rooms.contains(parent))
                }),
            }
        }
    }

    fn in_folder(&self, room: &RoomEntry, folder: &Folder) -> bool {
        self.folder_filter(folder)(room)
    }

    /// Search people and messages once the query settles; chats filter by
    /// name as you type.
    fn search_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_owned();
        if query == self.results.query {
            return;
        }
        if query.chars().count() < 2 {
            self.results = SearchResults { query, ..Default::default() };
            return;
        }
        // The old results stay until the new ones arrive.
        self.results.query = query.clone();
        self.results.loading = true;
        let session = self.session.clone();
        self.results.task =
            Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SEARCH_DEBOUNCE).await;
                let Ok((people, messages, public_rooms)) = this.update(cx, |_, cx| {
                    let rooms_session = session.clone();
                    let rooms_query = query.clone();
                    let public_rooms = runtime::spawn(cx, async move {
                        rooms_session.public_rooms(&rooms_query, PUBLIC_ROOMS_SHOWN).await
                    });
                    let people_session = session.clone();
                    let people_query = query.clone();
                    let people =
                        runtime::spawn(cx, async move { people_session.search_people(&people_query, 12).await });
                    let messages_query = query.clone();
                    let messages = runtime::spawn(cx, async move {
                        session.search_messages(&messages_query, None, SEARCH_LIMIT).await
                    });
                    (people, messages, public_rooms)
                }) else {
                    return;
                };
                let people = people.await.flatten().unwrap_or_else(|error| {
                    tracing::debug!("people search failed: {error:#}");
                    Vec::new()
                });
                if this
                    .update(cx, |this, cx| {
                        this.results.people = people;
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
                let public_rooms = public_rooms.await.flatten().unwrap_or_else(|error| {
                    tracing::debug!("public room search failed: {error:#}");
                    Vec::new()
                });
                if this
                    .update(cx, |this, cx| {
                        this.results.public_rooms = public_rooms;
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
                let messages = messages.await.flatten().unwrap_or_else(|error| {
                    tracing::warn!("message search failed: {error:#}");
                    Vec::new()
                });
                this.update(cx, |this, cx| {
                    this.results.messages = messages;
                    this.results.loading = false;
                    cx.notify();
                })
                .ok();
            }));
    }

    fn search_view(&self, rooms: &[Arc<RoomEntry>], cx: &mut Context<Self>) -> impl IntoElement {
        let results = &self.results;
        let section = |title: String| {
            div()
                .px_3()
                .pt_3()
                .pb_1()
                .text_caption()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_muted())
                .child(title)
        };
        // Public rooms the user is already in show up under Chats.
        let public_rooms: Vec<SpaceChild> =
            results.public_rooms.iter().filter(|room| self.known_room(&room.id).is_none()).cloned().collect();
        let nothing = rooms.is_empty()
            && public_rooms.is_empty()
            && results.people.is_empty()
            && results.messages.is_empty()
            && !results.loading;
        v_flex()
            .id("search-results")
            .flex_1()
            .overflow_y_scroll()
            .pb_2()
            .when(!rooms.is_empty(), |this| {
                this.child(section(t!("common-chats"))).children(rooms.iter().take(SEARCH_CHATS_SHOWN).enumerate().map(
                    |(ix, room)| {
                        let room = room.clone();
                        let selected = self.selected.as_ref() == Some(&room.id);
                        let draft = self.drafts.get(&room.id).map(String::as_str);
                        chat_row(&room, selected, draft, cx).id(("search-room", ix)).on_click(cx.listener(
                            move |this, event: &ClickEvent, _, cx| {
                                if event.standard_click() {
                                    this.select(&room, cx);
                                }
                            },
                        ))
                    },
                ))
            })
            .when(!results.people.is_empty(), |this| {
                this.child(section(t!("common-people"))).children(results.people.iter().enumerate().map(
                    |(ix, person)| {
                        let user_id = person.user_id.clone();
                        h_flex()
                            .id(("search-person", ix))
                            .gap_3()
                            .px_2()
                            .py_1p5()
                            .rounded_lg()
                            .cursor_pointer()
                            .hover(|this| this.bg(theme::hover()))
                            .child(avatar(
                                person.user_id.as_str(),
                                person.display_name(),
                                person.avatar.as_ref(),
                                px(40.),
                                cx,
                            ))
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .child(super::name::label(person.display_name(), theme::text_muted())),
                                    )
                                    .child(
                                        div()
                                            .text_small()
                                            .truncate()
                                            .text_color(theme::text_muted())
                                            .child(person.user_id.to_string()),
                                    ),
                            )
                            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                                if event.standard_click() {
                                    cx.emit(ChatListEvent::OpenPerson(user_id.clone()));
                                }
                            }))
                    },
                ))
            })
            .when(!public_rooms.is_empty(), |this| {
                this.child(section(t!("list-search-public-rooms"))).children(public_rooms.into_iter().enumerate().map(
                    |(ix, room)| {
                        let row = unjoined_row(&room, false, cx);
                        row.id(("search-public", ix)).on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                            if event.standard_click() {
                                cx.emit(ChatListEvent::OpenPublicRoom(room.clone()));
                            }
                        }))
                    },
                ))
            })
            .when(!results.messages.is_empty(), |this| {
                this.child(section(t!("list-search-messages"))).children(results.messages.iter().enumerate().map(
                    |(ix, hit)| {
                        let room = self.known_room(&hit.room_id);
                        let open = hit.clone();
                        h_flex()
                            .id(("search-message", ix))
                            .gap_3()
                            .px_2()
                            .py_1p5()
                            .rounded_lg()
                            .cursor_pointer()
                            .hover(|this| this.bg(theme::hover()))
                            .child(avatar(
                                hit.room_id.as_str(),
                                &hit.room_name,
                                room.and_then(|room| room.avatar.as_ref()),
                                px(40.),
                                cx,
                            ))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(hit.room_name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .text_caption()
                                                    .text_color(theme::text_muted())
                                                    .child(format::list_time(hit.timestamp)),
                                            ),
                                    )
                                    .child(div().text_small().truncate().text_color(theme::text_muted()).child(
                                        super::name::sender_line(&hit.sender_name, &snippet(&hit.text, &results.query)),
                                    )),
                            )
                            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                                if event.standard_click() {
                                    cx.emit(ChatListEvent::OpenMessage(open.clone()));
                                }
                            }))
                    },
                ))
            })
            .when(results.loading, |this| this.child(h_flex().justify_center().py_3().child(Spinner::new())))
            .when(nothing, |this| {
                this.child(div().p_6().text_small().text_color(theme::text_muted()).child(t!("list-nothing-found")))
            })
    }

    /// The rooms of the current folder that match the search: pinned first,
    /// low priority last, most recent first within each group. A search
    /// looks through every folder.
    fn visible(&self, cx: &Context<Self>) -> Vec<Arc<RoomEntry>> {
        let query = self.search.read(cx).value().to_lowercase();
        let in_folder = self.folder_filter(&self.folder);
        let mut rooms: Vec<Arc<RoomEntry>> = self
            .rooms
            .iter()
            .filter(|room| !query.trim().is_empty() || in_folder(room))
            .filter(|room| !room.is_space)
            .filter(|room| query.is_empty() || room.name.to_lowercase().contains(query.trim()))
            .cloned()
            .collect();
        rooms.sort_by_key(|room| match (room.is_pinned, room.is_low_priority) {
            (true, _) => 0,
            (false, false) => 1,
            (false, true) => 2,
        });
        rooms
    }

    /// The list's rows: in a space, the chats, then a foldable section
    /// with the space's rooms the user is not in.
    fn rows(&self, rooms: Vec<Arc<RoomEntry>>) -> Vec<Row> {
        let mut rows: Vec<Row> = rooms.into_iter().map(Row::Chat).collect();
        let Folder::Space(space_id) = &self.folder else {
            return rows;
        };
        let directory = self.directories.get(space_id);
        match directory.and_then(|d| d.data.as_ref()) {
            Some(data) => {
                let known: HashSet<&OwnedRoomId> = self.rooms.iter().map(|room| &room.id).collect();
                let others: Vec<&SpaceChild> =
                    data.children.iter().filter(|child| !child.is_space && !known.contains(&child.id)).collect();
                if !others.is_empty() {
                    let collapsed = self.others_collapsed.contains(space_id);
                    rows.push(Row::Others { count: others.len(), collapsed });
                    if !collapsed {
                        rows.extend(others.into_iter().cloned().map(Row::Unjoined));
                    }
                }
            }
            None if directory.is_some_and(|d| d.loading) => rows.push(Row::Status(t!("list-space-loading"))),
            None if directory.is_some_and(|d| d.error.is_some()) => rows.push(Row::Status(t!("list-space-failed"))),
            None => {}
        }
        rows
    }

    /// Runs a menu action, asking first when it can't be undone.
    pub fn run(&mut self, action: RoomAction, room: RoomEntry, window: &mut Window, cx: &mut Context<Self>) {
        tracing::debug!(?action, room = %room.id, "room menu action");
        match action {
            RoomAction::Info => cx.emit(ChatListEvent::ShowRoomInfo(room.id)),
            RoomAction::Leave => self.confirm_leave(room, window, cx),
            _ => self.perform(action, room, window, cx),
        }
    }

    fn confirm_leave(&mut self, room: RoomEntry, window: &mut Window, cx: &mut Context<Self>) {
        let list = cx.entity().downgrade();
        let title: SharedString = t!("common-leave-title", name = room.name.as_str()).into();
        let description: SharedString = if room.is_invite {
            t!("list-leave-invite").into()
        } else if room.is_knocked {
            t!("list-leave-knock").into()
        } else if room.is_direct {
            t!("list-leave-direct").into()
        } else {
            t!("list-leave-room").into()
        };
        super::confirm(window, cx, list, title, description, t!("list-leave"), true, move |list, window, cx| {
            list.perform(RoomAction::Leave, room.clone(), window, cx)
        });
    }

    fn perform(&mut self, action: RoomAction, room: RoomEntry, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.apply_locally(action, &room.id, cx);
        let session = self.session.clone();
        let id = room.id.clone();
        let act = async move {
            let id = &id;
            match action {
                RoomAction::MarkRead => session.mark_room_read(id).await.map(|()| None),
                RoomAction::MarkUnread => session.mark_room_unread(id).await.map(|()| None),
                RoomAction::Pin => session.set_room_pinned(id, true).await.map(|()| None),
                RoomAction::Unpin => session.set_room_pinned(id, false).await.map(|()| None),
                RoomAction::Mute => session.set_room_muted(id, true).await.map(|()| None),
                RoomAction::Unmute => session.set_room_muted(id, false).await.map(|()| None),
                RoomAction::MentionsOnly => session.set_room_mentions_only(id, true).await.map(|()| None),
                RoomAction::AllMessages => session.set_room_mentions_only(id, false).await.map(|()| None),
                RoomAction::LowPriority => session.set_room_low_priority(id, true).await.map(|()| None),
                RoomAction::NormalPriority => session.set_room_low_priority(id, false).await.map(|()| None),
                RoomAction::Accept => session.join_room(id).await.map(|()| None),
                RoomAction::Decline | RoomAction::Leave => session.leave_room(id).await.map(|()| None),
                RoomAction::CopyLink => session.room_link(id).await.map(Some),
                RoomAction::Info => Ok(None),
            }
        };
        runtime::run_in(window, cx, act, move |this, result, window, cx| match result {
            Ok(Some(link)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(link));
                window.push_notification(Notification::success(t!("list-link-copied")), cx);
            }
            Ok(None) => {
                if matches!(action, RoomAction::Leave | RoomAction::Decline) {
                    this.drafts.remove(&room.id);
                    // Gone from the list, so not picked in it either: a
                    // rejoined room comes back unselected.
                    if this.selected.as_ref() == Some(&room.id) {
                        this.selected = None;
                        cx.notify();
                    }
                    cx.emit(ChatListEvent::LeftRoom(room.id));
                }
            }
            Err(error) => {
                tracing::warn!(?action, "room action failed: {error:#}");
                // Undo the optimistic change on the row as it is now
                // (messages may have come in meanwhile); the next sync
                // has the truth.
                if let Some(before) = before
                    && let Some(ix) = this.rooms.iter().position(|r| r.id == room.id)
                {
                    let mut current = RoomEntry::clone(&this.rooms[ix]);
                    current.unread = before.unread;
                    current.mentions = before.mentions;
                    current.is_marked_unread = before.is_marked_unread;
                    current.is_pinned = before.is_pinned;
                    current.is_low_priority = before.is_low_priority;
                    current.is_muted = before.is_muted;
                    current.is_mentions_only = before.is_mentions_only;
                    this.rooms.set(ix, Arc::new(current));
                    cx.notify();
                }
                window.push_notification(Notification::error(action.failed(format!("{error:#}"))), cx);
            }
        })
        .detach();
    }

    /// Show an action's effect at once. Returns the row as it was, when
    /// something changed.
    fn apply_locally(&mut self, action: RoomAction, id: &OwnedRoomId, cx: &mut Context<Self>) -> Option<RoomEntry> {
        let ix = self.rooms.iter().position(|room| &room.id == id)?;
        let before = RoomEntry::clone(&self.rooms[ix]);
        let mut room = before.clone();
        match action {
            RoomAction::MarkRead => {
                room.unread = 0;
                room.mentions = 0;
                room.is_marked_unread = false;
            }
            RoomAction::MarkUnread => room.is_marked_unread = true,
            RoomAction::Pin => {
                room.is_pinned = true;
                room.is_low_priority = false;
            }
            RoomAction::Unpin => room.is_pinned = false,
            RoomAction::Mute => {
                room.is_muted = true;
                room.is_mentions_only = false;
            }
            RoomAction::Unmute => room.is_muted = false,
            RoomAction::MentionsOnly => {
                room.is_mentions_only = true;
                room.is_muted = false;
            }
            RoomAction::AllMessages => room.is_mentions_only = false,
            RoomAction::LowPriority => {
                room.is_low_priority = true;
                room.is_pinned = false;
            }
            RoomAction::NormalPriority => room.is_low_priority = false,
            _ => return None,
        }
        self.rooms.set(ix, Arc::new(room));
        cx.notify();
        Some(before)
    }

    /// Rooms on screen without a preview: their newest synced events are all
    /// hidden ones. Load a little history so a message shows up.
    fn request_previews(&mut self, rooms: &[Arc<RoomEntry>], cx: &mut Context<Self>) {
        const ON_SCREEN: usize = 30;
        for room in rooms.iter().take(ON_SCREEN) {
            if room.last_message.is_some() || room.is_invite || !self.preview_requested.insert(room.id.clone()) {
                continue;
            }
            let session = self.session.clone();
            let id = room.id.clone();
            runtime::spawn(cx, async move {
                if let Err(error) = session.load_room_preview(&id).await {
                    tracing::debug!(room = %id, "could not load a preview: {error:#}");
                }
            })
            .detach();
        }
    }

    pub fn mark_folder_read(&mut self, folder: &Folder, window: &mut Window, cx: &mut Context<Self>) {
        let rooms: Vec<RoomEntry> = {
            let in_folder = self.folder_filter(folder);
            self.rooms
                .iter()
                .filter(|room| has_unread(room) && in_folder(room))
                .map(|room| RoomEntry::clone(room))
                .collect()
        };
        for room in rooms {
            self.perform(RoomAction::MarkRead, room, window, cx);
        }
    }

    /// Open a room by id (a notification was clicked). Switches to the
    /// folder showing all chats if the current one hides it.
    pub fn open_room(&mut self, room_id: &OwnedRoomId, cx: &mut Context<Self>) {
        let Some(room) = self.rooms.iter().find(|room| &room.id == room_id).cloned() else {
            if self.pending_open.as_ref().is_none_or(|(pending, _)| pending != room_id) {
                self.pending_open = Some((room_id.clone(), std::time::Instant::now()));
            }
            return;
        };
        self.pending_open = None;
        if !self.in_folder(&room, &self.folder) {
            self.set_folder(Folder::All, cx);
        }
        self.select(&room, cx);
    }

    fn new_chat_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use super::people_picker::PickerMode;
        let list = cx.entity().downgrade();
        let button =
            Button::new("new-chat").ghost().icon(Icon::new(Lucide::Pencil)).on_hover(float::tip(t!("list-new-chat")));
        float::dropdown("new-chat-menu", button, false, move |menu, _, _| {
            let start = |label: String, icon: Lucide, mode: PickerMode| {
                let list = list.clone();
                PopupMenuItem::new(label).icon(Icon::new(icon)).on_click(move |_, _, cx| {
                    list.update(cx, |_, cx| cx.emit(ChatListEvent::StartChat(mode.clone()))).ok();
                })
            };
            let space_list = list.clone();
            menu.item(start(t!("common-new-message"), Lucide::MessageSquare, PickerMode::Message))
                .item(start(t!("common-new-group"), Lucide::MessagesSquare, PickerMode::Group))
                .item(PopupMenuItem::new(t!("common-new-space")).icon(Icon::new(Lucide::LayoutGrid)).on_click(
                    move |_, _, cx| {
                        space_list.update(cx, |_, cx| cx.emit(ChatListEvent::NewSpace)).ok();
                    },
                ))
        })
    }

    /// The people of the direct chats, the latest conversation first: the
    /// suggestions before a search for someone to message.
    pub fn recent_people(&self, limit: usize) -> Vec<Person> {
        let mut chats: Vec<&RoomEntry> = self
            .rooms
            .iter()
            .filter(|room| room.is_direct && !room.is_invite && !room.is_knocked && room.direct_target.is_some())
            .map(Arc::as_ref)
            .collect();
        chats.sort_by_key(|room| std::cmp::Reverse(room.last_message.as_ref().map_or(0, |m| m.timestamp)));
        let mut seen = std::collections::HashSet::new();
        chats
            .into_iter()
            .filter_map(|room| {
                let user_id = room.direct_target.clone()?;
                seen.insert(user_id.clone()).then(|| Person {
                    user_id,
                    name: Some(room.name.clone()),
                    avatar: room.avatar.clone(),
                    power_level: None,
                })
            })
            .take(limit)
            .collect()
    }

    /// Chats a message can be forwarded to, most recent first.
    pub fn forward_targets(&self, encrypted_only: bool) -> Vec<RoomEntry> {
        self.rooms
            .iter()
            .filter(|room| !room.is_space && !room.is_invite)
            .filter(|room| !encrypted_only || room.is_encrypted)
            .map(|room| RoomEntry::clone(room))
            .collect()
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        cx.notify();
        self.search.update(cx, |search, cx| {
            search.focus(window, cx);
            search.select_all(window, cx);
        });
    }

    /// Open the chat `delta` rows away from the open one.
    pub fn select_relative(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rooms = self.visible(cx);
        if rooms.is_empty() {
            return;
        }
        let current = self.selected.as_ref().and_then(|id| rooms.iter().position(|room| &room.id == id));
        let next = match current {
            Some(ix) => (ix as isize + delta).clamp(0, rooms.len() as isize - 1) as usize,
            None => 0,
        };
        if Some(next) != current {
            self.select(&rooms[next], cx);
            self.scroll.scroll_to_item(next, gpui::ScrollStrategy::Nearest);
        }
    }

    /// Enter in the search box opens the best match.
    fn open_first_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.visible(cx).into_iter().next();
        if let Some(room) = first {
            self.search.update(cx, |search, cx| search.clean(window, cx));
            self.results = SearchResults::default();
            self.select(&room, cx);
        } else if let Some(person) = self.results.people.first() {
            cx.emit(ChatListEvent::OpenPerson(person.user_id.clone()));
        }
    }

    /// Keeps the unsent text of a chat being closed; blank text drops it.
    pub fn set_draft(&mut self, room_id: OwnedRoomId, text: String, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            self.drafts.remove(&room_id);
        } else {
            self.drafts.insert(room_id, text);
        }
        cx.notify();
    }

    /// Hands the unsent text of a chat being opened back to its composer.
    pub fn take_draft(&mut self, room_id: &OwnedRoomId, cx: &mut Context<Self>) -> Option<String> {
        let draft = self.drafts.remove(room_id);
        if draft.is_some() {
            cx.notify();
        }
        draft
    }

    fn select(&mut self, room: &RoomEntry, cx: &mut Context<Self>) {
        tracing::debug!(room = %room.id, "open room");
        self.pending_open = None;
        crate::notify::clear_room(&room.id);
        self.selected = Some(room.id.clone());
        cx.emit(ChatListEvent::OpenRoom(room.clone()));
        cx.notify();
    }
}

impl Render for ChatList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mode == ListMode::Hidden {
            return self.frame(div().into_any_element(), window, cx);
        }
        let rooms = self.visible(cx);
        if !self.search.read(cx).value().trim().is_empty() {
            let search = self.search_view(&rooms, cx).into_any_element();
            return self.frame(search, window, cx);
        }
        self.request_previews(&rooms, cx);
        let selected = self.selected.clone();
        let view = cx.entity().downgrade();
        let rows = Rc::new(self.rows(rooms));
        let count = rows.len();
        let drafts = Rc::new(self.drafts.clone());

        let list = uniform_list("chat-list", count, move |range, _, cx| {
            range
                .map(|ix| {
                    let view = view.clone();
                    let room = match &rows[ix] {
                        Row::Chat(room) => room.clone(),
                        Row::Others { count, collapsed } => {
                            return others_row(*count, *collapsed)
                                .id("other-rooms")
                                .on_click(move |event: &ClickEvent, _, cx| {
                                    if event.standard_click() {
                                        view.update(cx, |this, cx| this.toggle_others(cx)).ok();
                                    }
                                })
                                .into_any_element();
                        }
                        Row::Unjoined(child) => {
                            let is_selected = selected.as_ref() == Some(&child.id);
                            let child = child.clone();
                            return unjoined_row(&child, is_selected, cx)
                                .id(ElementId::Name(format!("join-{}", child.id).into()))
                                .on_click(move |event: &ClickEvent, _, cx| {
                                    if !event.standard_click() {
                                        return;
                                    }
                                    view.update(cx, |this, cx| {
                                        if let Folder::Space(space) = this.folder.clone() {
                                            this.show_space_home(space, Some(child.id.clone()), cx);
                                        }
                                    })
                                    .ok();
                                })
                                .into_any_element();
                        }
                        Row::Status(text) => {
                            return h_flex()
                                .id(("list-status", ix))
                                .h(px(ROW_HEIGHT))
                                .px_4()
                                .gap_2()
                                .text_small()
                                .text_color(theme::text_muted())
                                .child(text.clone())
                                .into_any_element();
                        }
                    };
                    let is_selected = selected.as_ref() == Some(&room.id);
                    let id = ElementId::Name(room.id.as_str().to_owned().into());
                    let menu_room = room.clone();
                    let menu_view = view.clone();
                    chat_row(&room, is_selected, drafts.get(&room.id).map(String::as_str), cx)
                        .id(id)
                        .on_click(move |event: &ClickEvent, _, cx| {
                            if event.standard_click() {
                                view.update(cx, |this, cx| this.select(&room, cx)).ok();
                            }
                        })
                        .float_context_menu(move |menu, _, _| room_menu::room_menu(menu, &menu_room, &menu_view))
                        .into_any_element()
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .w_full()
        .flex_1();

        let empty = if !self.loaded {
            Some(t!("list-loading"))
        } else if count == 0 {
            Some(t!("list-empty"))
        } else {
            None
        };
        let content = v_flex()
            .flex_1()
            .min_h_0()
            .when_some(empty, |this, text| {
                this.child(div().p_6().text_small().text_color(theme::text_muted()).child(text))
            })
            .child(list)
            .into_any_element();
        self.frame(content, window, cx)
    }
}

impl ChatList {
    /// The list's width as a column in a window `viewport` wide.
    pub fn column_width(&self, viewport: Pixels) -> Pixels {
        self.list_width.clamp(LIST_MIN, list_max(viewport))
    }

    pub fn set_mode(&mut self, mode: ListMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            cx.notify();
        }
    }

    /// No chat is picked any more: the user went back from it.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if self.selected.take().is_some() {
            cx.notify();
        }
    }

    fn set_list_width(&mut self, width: Pixels, cx: &mut Context<Self>) {
        self.list_width = width;
        self.width_saved = false;
        cx.notify();
        // Saved when the drag rests, not on every move.
        self._save_width = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            this.update(cx, |this, cx| this.save_width(cx)).ok();
        }));
    }

    fn save_width(&mut self, cx: &mut gpui::App) {
        if std::mem::replace(&mut self.width_saved, true) {
            return;
        }
        let width = self.list_width;
        crate::settings::update(cx, |settings| {
            settings.chat_list_width = (width != LIST_WIDTH).then_some(f32::from(width) as u32)
        });
    }

    /// The rail, the search box, and the list (or search results) below.
    /// In a narrow window, the rail alone, or the list filling the window.
    /// The space the rail and the list take beside the chat. The list is
    /// drawn as a cached view, redrawn only when it changes rather than with
    /// everything else in the window, and such a view must be given its size.
    pub fn layout(&self, viewport: Pixels) -> gpui::StyleRefinement {
        let style = gpui::StyleRefinement::default().h_full();
        match self.mode {
            ListMode::Hidden => style.flex_none().w(px(rail::WIDTH)),
            ListMode::Fill => style.flex_1().min_w_0(),
            ListMode::Column => style.flex_none().w(px(rail::WIDTH) + self.column_width(viewport)),
        }
    }

    /// Fills the space `layout` gives.
    fn frame(&mut self, content: gpui::AnyElement, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let rail = rail::render(self, window, cx);
        let frame = h_flex().size_full().child(rail);
        let panel = match self.mode {
            ListMode::Hidden => return frame,
            ListMode::Fill => {
                return frame.child(self.panel(content, div().flex_1().min_w_0().h_full(), cx));
            }
            ListMode::Column => {
                let list = cx.entity().downgrade();
                let max = list_max(window.viewport_size().width);
                ResizablePanel::new("chat-list-edge", self.list_width, LIST_MIN, max, LIST_WIDTH).on_resize(
                    move |width, _, cx| {
                        list.update(cx, |list, cx| list.set_list_width(width, cx)).ok();
                    },
                )
            }
        };
        frame.child(self.panel(content, panel, cx))
    }

    /// The search box and the new chat button, as tall as the chat's header
    /// beside it. Filling the window, as on a phone: the title in the middle,
    /// and a button that opens the search box.
    fn header(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let header = h_flex()
            .relative()
            .child(super::window::drag::area())
            .h(px(super::layout::HEADER_HEIGHT))
            .flex_none()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(theme::divider());
        let searching = self.search_open || !self.search.read(cx).value().is_empty();
        if self.mode != ListMode::Fill || searching {
            return header
                // Filling the window, Escape also puts the title back.
                .when(self.mode == ListMode::Fill, |this| {
                    this.capture_action(cx.listener(|this, _: &gpui_component::input::Escape, window, cx| {
                        cx.stop_propagation();
                        this.search_open = false;
                        this.search.update(cx, |search, cx| search.clean(window, cx));
                        window.blur(cx);
                        cx.notify();
                    }))
                })
                .child(div().flex_1().min_w_0().child(theme::search_field(Input::new(&self.search))))
                .child(self.new_chat_button(cx));
        }
        header
            .relative()
            .justify_end()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_title()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("common-chats")),
            )
            .child(
                Button::new("open-search")
                    .ghost()
                    .icon(Icon::new(IconName::Search))
                    .on_hover(super::float::tip(t!("list-search")))
                    .on_click(cx.listener(|this, _, window, cx| this.focus_search(window, cx))),
            )
            .child(self.new_chat_button(cx))
    }

    /// The header, `content` (the list or search results) and the update
    /// banner, in `panel`.
    fn panel<P: gpui::ParentElement + gpui::Styled>(
        &mut self,
        content: gpui::AnyElement,
        panel: P,
        cx: &mut Context<Self>,
    ) -> P {
        panel
            .flex()
            .flex_col()
            .bg(theme::list_bg())
            .child(self.header(cx))
            .child(content)
            .children(super::update::banner(cx))
    }
}

fn chat_row(room: &RoomEntry, selected: bool, draft: Option<&str>, cx: &mut gpui::App) -> gpui::Div {
    // A selected row is a shade of grey: every colour reads on it as on the list.
    let muted = theme::text_muted();
    // In a group the sender has a line of their own over one line of the
    // message; elsewhere the message gets both lines.
    let (sender, text): (Option<SharedString>, SharedString) = match &room.last_message {
        Some(last) => {
            let text = crate::format::one_line(&crate::summary::summary(&last.text));
            match (&last.from, room.is_direct) {
                (Sender::Other(name), false) => (Some(super::name::short(name).into()), text.into()),
                (Sender::Own(_), false) => (Some(t!("list-you").into()), text.into()),
                (Sender::Own(_), true) => (None, t!("list-you-wrote", text = text).into()),
                // A room event names whoever did it.
                (Sender::Event, _) | (Sender::Other(_), true) => (None, text.into()),
            }
        }
        None if room.is_invite => {
            (None, crate::summary::summary(&work_chat_core::timeline::Summary::Invitation).into())
        }
        _ if room.is_knocked => (None, t!("list-request-sent").into()),
        None => (None, "".into()),
    };
    let time = room.last_message.as_ref().map(|last| format::list_time(last.timestamp));
    // How far the user's own latest message got, before its time.
    let delivery = match &room.last_message {
        Some(LastMessage { from: Sender::Own(delivery), .. }) => Some(*delivery),
        _ => None,
    }
    .map(|delivery| {
        let (icon, color) = match delivery {
            Delivery::Sending => (Lucide::Clock, muted),
            Delivery::Failed => (Lucide::CircleAlert, theme::danger()),
            Delivery::Sent => (Lucide::Check, muted),
            Delivery::Seen => (Lucide::CheckCheck, theme::link()),
        };
        Icon::new(icon).flex_none().size(px(14.)).text_color(color)
    });
    let badge = has_unread(room).then(|| {
        let (bg, fg) = if (room.is_muted || room.is_mentions_only) && room.mentions == 0 {
            (theme::badge(), theme::text())
        } else {
            (theme::accent(), theme::on_accent())
        };
        div()
            .flex_none()
            .min_w(px(22.))
            .h(px(22.))
            .px_1p5()
            .rounded_full()
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .text_caption()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(fg)
            .child(if room.mentions > 0 {
                "@".to_owned()
            } else if room.unread > 0 {
                room.unread.to_string()
            } else {
                // Marked unread by hand: a badge without a count.
                String::new()
            })
    });
    let pin =
        (room.is_pinned && badge.is_none()).then(|| Icon::new(Lucide::Pin).flex_none().size(px(16.)).text_color(muted));
    let mute = room.is_muted.then(|| Icon::new(Lucide::BellOff).flex_none().size(px(14.)).text_color(muted));

    let preview = v_flex().flex_1().min_w_0().self_start().text_small().line_height(px(PREVIEW_LINE));
    let preview =
        match (draft, sender) {
            (Some(draft), _) => {
                let (line, labels) = draft_line(&crate::format::one_line(draft));
                preview.child(div().line_clamp(2).text_ellipsis().text_color(muted).child(
                    gpui::StyledText::new(line).with_highlights(labels.into_iter().map(|label| {
                        (label, gpui::HighlightStyle { color: Some(theme::danger()), ..Default::default() })
                    })),
                ))
            }
            (None, Some(sender)) => preview
                .child(div().truncate().text_color(theme::text()).child(sender))
                .child(div().truncate().text_color(muted).child(text)),
            (None, None) => preview.child(div().line_clamp(2).text_ellipsis().text_color(muted).child(text)),
        };

    list_row(
        selected,
        avatar(room.id.as_str(), &room.name, room.avatar.as_ref(), px(ROW_AVATAR), cx),
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .gap_1p5()
                    .line_height(px(NAME_LINE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(super::name::room(room, muted)),
                    )
                    .children(mute)
                    .children(delivery)
                    .children(time.map(|t| div().flex_none().text_caption().text_color(muted).child(t))),
            )
            // The badge, or the pin, sits at the bottom right.
            .child(h_flex().flex_1().min_h_0().items_end().gap_2().child(preview).children(badge).children(pin)),
    )
}

/// Heads the space's rooms the user is not in, like an archive row.
fn others_row(count: usize, collapsed: bool) -> gpui::Div {
    list_row(
        false,
        div()
            .size(px(ROW_AVATAR))
            .rounded_full()
            .bg(theme::pill_bg())
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme::text_muted())
            .child(Icon::new(Lucide::LayoutGrid).size(px(22.))),
        h_flex()
            .gap_2()
            .child(
                title_lines(t!("list-other-rooms"), t!("list-other-rooms-count", count = count), theme::text_muted())
                    .flex_1()
                    .min_w_0(),
            )
            .child(
                Icon::new(if collapsed { Lucide::ChevronDown } else { Lucide::ChevronUp })
                    .size(px(18.))
                    .text_color(theme::text_muted()),
            ),
    )
}

/// A room of the space the user is not in yet.
fn unjoined_row(child: &SpaceChild, selected: bool, cx: &mut gpui::App) -> gpui::Div {
    let muted = theme::text_muted();
    let about = match &child.topic {
        Some(topic) => crate::format::one_line(topic),
        None => crate::format::members(child.members),
    };
    list_row(
        selected,
        avatar(
            child.id.as_str(),
            &crate::format::room_name(child.name.as_deref()),
            child.avatar.as_ref(),
            px(ROW_AVATAR),
            cx,
        ),
        title_lines(format::room_name(child.name.as_deref()), about, muted),
    )
}

/// Stands for the draft in its preview's message, to find where it goes.
const DRAFT_MARK: char = '\u{e000}';

/// A draft's preview line, and where its label ("Draft:") is in it.
fn draft_line(draft: &str) -> (String, Vec<std::ops::Range<usize>>) {
    draft_in(&t!("list-draft", draft = "\u{e000}"), draft)
}

/// `draft` put into `message` at [`DRAFT_MARK`], and the words around it
/// (the label), whichever side the language puts them on.
fn draft_in(message: &str, draft: &str) -> (String, Vec<std::ops::Range<usize>>) {
    let (before, after) = message.split_once(DRAFT_MARK).unwrap_or((message, ""));
    let line = format!("{before}{draft}{after}");
    let after_start = line.len() - after.trim_start().len();
    let labels = [0..before.trim_end().len(), after_start..line.len()];
    (line, labels.into_iter().filter(|label| !label.is_empty()).collect())
}

/// A row's name over one line about it, in `muted`.
fn title_lines(title: String, about: String, muted: gpui::Hsla) -> gpui::Div {
    v_flex()
        .child(div().truncate().line_height(px(NAME_LINE)).font_weight(FontWeight::SEMIBOLD).child(title))
        .child(div().truncate().text_small().line_height(px(PREVIEW_LINE)).text_color(muted).child(about))
}

/// A row of the list: the avatar, then `text`, with a hairline under the
/// text (not the avatar) parting it from the next row, as in Telegram.
fn list_row(selected: bool, avatar: impl IntoElement, text: impl IntoElement) -> gpui::Div {
    h_flex()
        .w_full()
        .h(px(ROW_HEIGHT))
        .overflow_hidden()
        .pl(px(ROW_INSET))
        .gap(px(ROW_INSET))
        .cursor_pointer()
        .map(theme::selectable(selected))
        .child(div().flex_none().child(avatar))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .justify_center()
                .py_2()
                .pr(px(ROW_INSET))
                .border_b_1()
                .border_color(if selected { gpui::transparent_black() } else { theme::divider() })
                .child(text),
        )
}

/// Whether the row shows an unread badge.
fn has_unread(room: &RoomEntry) -> bool {
    room.unread > 0 || room.mentions > 0 || room.is_marked_unread
}

/// The part of a message around the first searched word, on one line.
fn snippet(text: &str, query: &str) -> String {
    /// Characters kept before the match.
    const LEAD: usize = 12;
    let flat = crate::format::one_line(text);
    let Some(word) = query.split_whitespace().next() else { return flat };
    // Lowercasing can change a character's length, so remember which
    // character of the text each byte of the lowercase copy came from.
    let mut lower = String::with_capacity(flat.len());
    let mut char_at = Vec::with_capacity(flat.len());
    for (ix, c) in flat.chars().enumerate() {
        let start = lower.len();
        lower.extend(c.to_lowercase());
        char_at.resize(char_at.len() + lower.len() - start, ix);
    }
    let Some(&before) = lower.find(&word.to_lowercase()).and_then(|at| char_at.get(at)) else {
        return flat;
    };
    if before <= LEAD {
        return flat;
    }
    let skip = before - LEAD;
    let tail: String = flat.chars().skip(skip).collect();
    // Start at a word.
    let tail = tail.split_once(' ').map_or(tail.as_str(), |(_, rest)| rest);
    format!("…{tail}")
}

#[cfg(test)]
mod tests {
    use super::{draft_in, draft_line, snippet};

    #[test]
    fn a_draft_highlights_its_label_on_either_side() {
        // The line, and its labels as (start, end).
        let parts = |(line, labels): (String, Vec<std::ops::Range<usize>>)| {
            (line, labels.into_iter().map(|label| (label.start, label.end)).collect::<Vec<_>>())
        };
        assert_eq!(parts(draft_in("Draft: \u{e000}", "hello")), ("Draft: hello".to_owned(), vec![(0, 6)]));
        assert_eq!(parts(draft_in("\u{e000} (draft)", "hello")), ("hello (draft)".to_owned(), vec![(6, 13)]));
        assert_eq!(parts(draft_in("«\u{e000}» draft", "hi")), ("«hi» draft".to_owned(), vec![(0, 2), (4, 12)]));
        assert_eq!(parts(draft_in("\u{e000}", "hello")), ("hello".to_owned(), vec![]));
        assert_eq!(parts(draft_line("hi")), ("Draft: hi".to_owned(), vec![(0, 6)]));
    }

    #[test]
    fn snippet_survives_case_changes_that_resize_characters() {
        // 'Ⱥ' grows when lowercased and 'ẞ' shrinks, so byte offsets differ.
        assert_eq!(snippet("Ⱥéa ẞ éa", "éa"), "Ⱥéa ẞ éa");
        let long = "ẞẞẞẞẞẞẞẞ ẞẞẞẞẞẞẞẞ ẞẞẞẞ and then the needle";
        assert!(snippet(long, "NEEDLE").ends_with("needle"));
    }

    #[test]
    fn snippet_shows_the_match() {
        assert_eq!(snippet("short integrity note", "integrity"), "short integrity note");
        let long = "Hey Mike can you please check with the PCF why their backend\nrejects integrity checks";
        let shown = snippet(long, "Integrity");
        assert!(shown.starts_with('…'), "{shown}");
        assert!(shown.contains("rejects integrity checks"), "{shown}");
    }
}
