//! The tools over the signed-in account: what the app has synced, and what
//! the homeserver tells. Only `send_message` posts to a room, where the
//! user allows it, and only it creates one, a direct chat with a person
//! who has none; `start_call` has the app ask the user. Nothing marks anything read. Rooms the user hid from
//! agents are left out of everything, as if the user weren't in them.
//!
//! Agents' lookups go to the user's homeserver and no further: about rooms
//! the app knows, people the user shares a room with, or rooms and people
//! on the user's own server. Otherwise the homeserver would ask any server
//! an agent names, and the room address or user ID it asks about could
//! carry whatever the agent read there, even with sending off.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
    ops::Deref,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use futures_util::{StreamExt as _, future::OptionFuture, stream};
use matrix_sdk::{
    RoomState,
    ruma::{
        EventId, OwnedEventId, OwnedRoomAliasId, OwnedRoomId, OwnedServerName, RoomId, UserId, api::error::ErrorKind,
    },
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use work_chat_core::{
    OwnedRoomOrAliasId, OwnedUserId, Session,
    agent_messages::{self, Placement},
    call::CallIntent,
    links::{Permalink, RoomTarget},
    media::MediaSize,
    room_settings, rooms, spaces, status,
    timeline::{
        EventBody, EventEntry, MediaItem, RoomTimeline, ShieldCode, Summary, TextKind, TimelineEntry, Undecryptable,
    },
};

use crate::{
    oauth::{Agent, Authority},
    permissions::{HIDDEN, Permissions},
    tools::{Backend, MAX_ATTACHMENT, limit},
    types::*,
};

/// Longest topic returned in a room's summary; the rest is cut.
const MAX_TOPIC: usize = 500;
/// Most pages of history loaded for one call.
const MAX_PAGES: usize = 10;
/// Events asked of the server per page.
const PAGE: u16 = 50;
/// How long to wait for a live list (spaces, pins) to give its first value.
const FIRST_VALUE: Duration = Duration::from_secs(10);
/// The size thumbnails are asked for in.
const THUMBNAIL: MediaSize = MediaSize::Thumbnail { width: 800, height: 800 };

/// Most messages agents send and calls they ask for in a minute, together.
const MAX_SENT_A_MINUTE: usize = 10;
/// How long `start_call` waits for the user's answer, within the time a
/// tool has.
const CALL_ANSWER: Duration = Duration::from_secs(20);

/// An agent wants a call: for the app to ask the user, who is the one to
/// start it.
pub struct CallRequest {
    /// The agent's name, as the user let it in.
    pub agent: String,
    pub place: CallPlace,
    /// The room's name, or the person's.
    pub name: String,
    /// Whom the call is with, in a direct chat.
    pub person: Option<OwnedUserId>,
    /// To start a call, or join the one going.
    pub intent: CallIntent,
    /// The room whose call opens, `None` when the user refused, or why it
    /// failed. Dropped, they couldn't be asked.
    pub reply: oneshot::Sender<Result<Option<OwnedRoomId>>>,
    /// Agents ask about one call at a time: until this is dropped.
    _turn: OwnedSemaphorePermit,
}

/// Where a call is to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallPlace {
    Room(OwnedRoomId),
    /// The direct chat with someone the user has none with: to be created
    /// once the user agrees to the call.
    NewChat(OwnedUserId),
}

/// The tools over whichever session is signed in (none while signed out).
/// `open` hands the link to the app, which shows it, and `calls` the
/// calls it is to ask the user about; `authority` keeps what the user lets
/// agents do.
pub struct SessionBackend {
    session: watch::Receiver<Option<Session>>,
    open: mpsc::UnboundedSender<Permalink>,
    calls: mpsc::UnboundedSender<CallRequest>,
    authority: Arc<Authority>,
    /// When the messages of the last minute were sent, and the calls asked
    /// for.
    sent: Mutex<VecDeque<Instant>>,
    /// Held while the user is asked about a call.
    asking: Arc<Semaphore>,
}

/// The signed-in session as agents may see it: without the rooms the user
/// hid from them.
struct View {
    session: Session,
    permissions: Permissions,
}

impl Deref for View {
    type Target = Session;

    fn deref(&self) -> &Session {
        &self.session
    }
}

impl View {
    /// Whether agents may see the room: not one the user hid, nor any room
    /// of the same conversation, before or after an upgrade.
    fn shows(&self, room_id: &RoomId) -> bool {
        !self.permissions.hides(room_id.as_str())
            && !self.session.upgrade_chain(room_id).iter().any(|other| self.permissions.hides(other.as_str()))
    }

    fn check(&self, room_id: &RoomId) -> Result<()> {
        ensure!(self.shows(room_id), HIDDEN);
        Ok(())
    }

    /// The rooms the user is in or invited to, but for those hidden.
    fn rooms(&self) -> impl Iterator<Item = matrix_sdk::Room> + '_ {
        let member = |room: &matrix_sdk::Room| matches!(room.state(), RoomState::Joined | RoomState::Invited);
        self.client().rooms().into_iter().filter(move |room| member(room) && self.shows(room.room_id()))
    }
}

impl SessionBackend {
    pub fn new(
        session: watch::Receiver<Option<Session>>,
        open: mpsc::UnboundedSender<Permalink>,
        calls: mpsc::UnboundedSender<CallRequest>,
        authority: Arc<Authority>,
    ) -> Self {
        let asking = Arc::new(Semaphore::new(1));
        Self { session, open, calls, authority, sent: Mutex::new(VecDeque::new()), asking }
    }

    fn session(&self) -> Result<View> {
        let session = self.session.borrow().clone().ok_or_else(|| anyhow!("Work Chat is not signed in"))?;
        Ok(View { session, permissions: self.authority.permissions() })
    }

    /// Count one more message sent or call asked for, unless that makes too many this minute.
    fn take_turn(&self) -> Result<()> {
        let now = Instant::now();
        let mut sent = self.sent.lock().unwrap();
        while sent.front().is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(60)) {
            sent.pop_front();
        }
        if sent.len() >= MAX_SENT_A_MINUTE {
            let wait = 60 - sent.front().map_or(0, |at| now.duration_since(*at).as_secs());
            bail!(
                "too many messages and calls: agents may make {MAX_SENT_A_MINUTE} a minute; try again in {wait} seconds"
            );
        }
        sent.push_back(now);
        Ok(())
    }
}

impl Backend for SessionBackend {
    async fn get_current_user(&self, _: &Agent, _: NoInput) -> Result<CurrentUserResult> {
        let session = self.session()?;
        let user_id = session.user_id();
        let full_name = session.own_display_name().await?;
        let (display_name, status) = split_name(full_name.as_deref());
        let user = CurrentUser {
            link: user_id.matrix_to_uri().to_string(),
            user_id: user_id.to_string(),
            display_name,
            status,
            homeserver: session.client().homeserver().to_string(),
            device_id: session.client().device_id().map(ToString::to_string),
        };
        Ok(CurrentUserResult { user })
    }

    async fn list_rooms(&self, _: &Agent, input: ListRoomsInput) -> Result<RoomList> {
        let session = self.session()?;
        let in_space = OptionFuture::from(input.space.as_ref().map(|space| space_rooms(&session, space))).await;
        let in_space = in_space.transpose()?;
        let filter = input.filter.unwrap_or(RoomFilter::All);
        let mut found = Vec::new();
        for room in session.rooms() {
            if in_space.as_ref().is_some_and(|rooms| !rooms.contains(room.room_id())) {
                continue;
            }
            let direct = room.is_direct().await.unwrap_or(false);
            let keep = match filter {
                RoomFilter::All => true,
                RoomFilter::Unread => room.num_unread_messages() > 0 || room.is_marked_unread(),
                RoomFilter::Mentions => room.num_unread_mentions() > 0,
                RoomFilter::Invites => room.state() == RoomState::Invited,
                RoomFilter::Direct => direct && !room.is_space(),
                RoomFilter::Groups => !direct && !room.is_space(),
                RoomFilter::Spaces => room.is_space(),
                RoomFilter::Favourites => room.is_favourite(),
                RoomFilter::LowPriority => room.is_low_priority(),
            };
            if keep {
                found.push(room);
            }
        }
        found.sort_by_key(|room| Reverse(room.recency_stamp().map(u64::from).unwrap_or(0)));
        let total = found.len() as u32;
        let offset = input.offset.unwrap_or(0) as usize;
        let rooms: Vec<_> =
            stream::iter(found.iter().skip(offset).take(limit(input.limit, 50))).then(summary).collect().await;
        let next = offset + rooms.len();
        Ok(RoomList { rooms, total, next_offset: (next < total as usize).then_some(next as u32) })
    }

    async fn search_rooms(&self, _: &Agent, input: SearchInput) -> Result<RoomsResult> {
        let session = self.session()?;
        let needle = input.query.trim().to_lowercase();
        // Best match first, then the most recently active.
        let mut found = Vec::new();
        for room in session.rooms() {
            let room_id = room.room_id().to_string();
            let name = room.cached_display_name().map(|name| name.to_string());
            let alias = room.canonical_alias().map(|alias| alias.to_string());
            let direct_user = room.is_direct().await.unwrap_or(false).then(|| direct_user(&room)).flatten();
            let fields = [name.as_deref(), alias.as_deref(), Some(room_id.as_str()), direct_user.as_deref()];
            let Some(rank) = rank(&needle, fields.into_iter().flatten()) else { continue };
            let recency = room.recency_stamp().map(u64::from).unwrap_or(0);
            found.push(((rank, Reverse(recency)), room));
        }
        found.sort_by_key(|(order, _)| *order);
        let found = found.iter().take(limit(input.limit, 10)).map(|(_, room)| room);
        Ok(RoomsResult { rooms: stream::iter(found).then(summary).collect().await })
    }

    async fn get_room(&self, _: &Agent, input: RoomInput) -> Result<RoomDetails> {
        let session = self.session()?;
        let room = member_room(&session, &room_of(&input.room)?.0, true).await?;
        let room_id = room.room_id();
        let (settings, power_level, invited_by) = if room.state() == RoomState::Invited {
            let inviter = session.invitation(room_id).await.ok().and_then(|invite| invite.inviter_id);
            (None, None, inviter.map(|id| id.to_string()))
        } else {
            let settings = session.room_settings(room_id).await.ok();
            let me = session.user_details(&session.user_id(), Some(room_id)).await.ok();
            (settings, me.and_then(|me| me.power_level), None)
        };
        let (access, mut access_spaces) = match settings.as_ref().map(|settings| access_of(&settings.access)) {
            Some((access, spaces)) => (Some(access), spaces),
            None => (None, Vec::new()),
        };
        access_spaces.retain(|space| !session.permissions.hides(space));
        let mut spaces = Vec::new();
        let in_spaces = settings.as_ref().map(|settings| settings.spaces.clone()).unwrap_or_default();
        for (space_id, name) in in_spaces.into_iter().filter(|(space_id, _)| session.shows(space_id)) {
            let link = match session.client().get_room(&space_id) {
                Some(space) => room_link(&space).await,
                None => space_id.matrix_to_uri().to_string(),
            };
            spaces.push(SpaceRef { room_id: space_id.to_string(), name, link });
        }
        Ok(RoomDetails {
            room: summary(&room).await,
            access,
            access_spaces,
            history_visibility: settings.as_ref().map(|settings| history_of(&settings.history)),
            spaces,
            power_level,
            pinned_messages: room.pinned_event_ids().map_or(0, |ids| ids.len() as u32),
            invited_by,
            avatar: room.avatar_url().map(|url| url.to_string()),
        })
    }

    async fn get_room_members(&self, _: &Agent, input: MembersInput) -> Result<MembersResult> {
        let session = self.session()?;
        let room = joined(&session, &input.room).await?;
        let needle = input.query.as_deref().map(str::trim).filter(|q| !q.is_empty()).map(str::to_lowercase);
        let people = session.room_members(room.room_id()).await?;
        let matching: Vec<_> = people
            .into_iter()
            .filter(|person| {
                needle.as_ref().is_none_or(|needle| {
                    person.user_id.as_str().to_lowercase().contains(needle)
                        || person.name.as_deref().is_some_and(|name| name.to_lowercase().contains(needle))
                })
            })
            .collect();
        let total = matching.len() as u32;
        let members = matching
            .into_iter()
            .take(limit(input.limit, 200))
            .map(|person| {
                let (display_name, status) = split_name(person.name.as_deref());
                let power_level = person.power_level.unwrap_or(0);
                Member {
                    link: person.user_id.matrix_to_uri().to_string(),
                    user_id: person.user_id.to_string(),
                    display_name,
                    status,
                    power_level,
                    role: role(power_level),
                }
            })
            .collect();
        Ok(MembersResult { room_id: room.room_id().to_string(), total, members })
    }

    async fn search_users(&self, _: &Agent, input: SearchInput) -> Result<UsersResult> {
        let session = self.session()?;
        let people = session.search_people(input.query.trim(), limit(input.limit, 10)).await?;
        let users = people
            .into_iter()
            .map(|person| {
                let (display_name, status) = split_name(person.name.as_deref());
                User {
                    direct_room_id: direct_chat(&session, &person.user_id),
                    link: person.user_id.matrix_to_uri().to_string(),
                    user_id: person.user_id.to_string(),
                    display_name,
                    status,
                }
            })
            .collect();
        Ok(UsersResult { users })
    }

    async fn get_user(&self, _: &Agent, input: UserInput) -> Result<UserDetails> {
        use work_chat_core::people::Seen;
        let session = self.session()?;
        let user_id = match parse_link(&input.user)? {
            Permalink::User(user_id) => user_id,
            Permalink::Room { .. } => bail!("this is a room's link, not a person's"),
        };
        ask_about_user(&session, &user_id).await?;
        let room = OptionFuture::from(input.room.as_ref().map(|link| joined(&session, link))).await.transpose()?;
        let details = session.user_details(&user_id, room.as_ref().map(|room| room.room_id())).await?;
        let (display_name, status) = split_name(details.name.as_deref());
        let shared = session.presence(&user_id).await;
        let status = status.or(shared.message);
        let presence = shared.seen.map(|seen| match seen {
            Seen::Online => Presence { state: PresenceState::Online, last_active_seconds_ago: None },
            Seen::Away => Presence { state: PresenceState::Away, last_active_seconds_ago: None },
            Seen::LastSeen(seconds) => {
                Presence { state: PresenceState::Offline, last_active_seconds_ago: Some(seconds) }
            }
        });
        Ok(UserDetails {
            link: user_id.matrix_to_uri().to_string(),
            user_id: user_id.to_string(),
            display_name,
            status,
            avatar: details.avatar.as_ref().map(|avatar| avatar.uri().to_owned()),
            presence,
            verified: details.is_verified,
            ignored: details.is_ignored,
            direct_room_id: direct_chat(&session, &user_id),
            power_level: room.and(details.power_level),
        })
    }

    async fn read_messages(&self, _: &Agent, input: ReadMessagesInput) -> Result<MessagePage> {
        let session = self.session()?;
        let (room, event, _) = room_of(&input.room)?;
        let room = member_room(&session, &room, false).await?;
        let room_id = room.room_id().to_owned();
        let limit = limit(input.limit, 30);
        let with_events = input.include_events == Some(true);
        let keep = move |entry: &EventEntry| with_events || !entry.is_service();
        let (timeline, span, anchor) = if let Some(from) = input.before.as_ref().or(input.after.as_ref()) {
            let from = event_in(&session, &room_id, from).await?;
            let timeline = session.open_timeline_at(&room_id, from.clone(), PAGE).await?;
            let span = match input.before {
                Some(_) => older(&timeline, Some(&from), limit, &keep).await?,
                None => newer(&timeline, &from, limit, &keep).await?,
            };
            (timeline, span, Some(from))
        } else if let Some(event) = event {
            // Around the message: half before it, then it and what follows.
            let timeline = session.open_timeline_at(&room_id, event.clone(), limit as u16).await?;
            let before = older(&timeline, Some(&event), limit / 2, &keep).await?;
            let target = find(&timeline.entries().await, &event).context("the message was not found in this room")?;
            let after = newer(&timeline, &event, limit - before.entries.len() - 1, &keep).await?;
            let span = Span {
                older: before.older,
                newer: after.newer,
                hidden: before.hidden + after.hidden,
                entries: before.entries.into_iter().chain([target]).chain(after.entries).collect(),
            };
            (timeline, span, Some(event))
        } else {
            let timeline = session.open_timeline(&room_id).await?;
            let span = older(&timeline, None, limit, &keep).await?;
            (timeline, span, None)
        };
        // Around a reply in a thread, the timeline is the thread's.
        let thread_root = OptionFuture::from(anchor.as_ref().map(|anchor| session.thread_root(&room_id, anchor))).await;
        Ok(page(&room, &timeline, span, thread_root.and_then(Result::ok).flatten()).await)
    }

    async fn read_thread(&self, _: &Agent, input: ReadThreadInput) -> Result<MessagePage> {
        let session = self.session()?;
        let (room, event) = message(&session, &input.message).await?;
        let room_id = room.room_id().to_owned();
        let root = session.thread_root(&room_id, &event).await?.unwrap_or(event);
        let before = OptionFuture::from(input.before.as_ref().map(|before| event_in(&session, &room_id, before))).await;
        let before = before.transpose()?;
        let timeline = match &before {
            // Opened at a reply, the timeline is the reply's thread, however
            // long it is.
            Some(before) if *before != root => {
                let thread = session.thread_root(&room_id, before).await?;
                ensure!(thread.as_ref() == Some(&root), "`before` is not a reply in this thread");
                session.open_timeline_at(&room_id, before.clone(), PAGE).await?
            }
            _ => session.open_timeline(&room_id).await?.open_thread(root.clone()).await?,
        };
        let mut span = older(&timeline, before.as_ref(), limit(input.limit, 30), &|_| true).await?;
        // Threads are read back from their newest reply only.
        span.newer = None;
        Ok(page(&room, &timeline, span, Some(root)).await)
    }

    async fn list_threads(&self, _: &Agent, input: ListThreadsInput) -> Result<ThreadList> {
        let session = self.session()?;
        let room = joined(&session, &input.room).await?;
        let room_id = room.room_id();
        let via = room.route().await.unwrap_or_default();
        let page = session.threads(room_id, input.cursor.clone()).await?;
        Ok(ThreadList {
            room_id: room_id.to_string(),
            threads: page
                .threads
                .into_iter()
                .map(|thread| Thread {
                    link: event_link(room_id, &thread.root, &via),
                    event_id: thread.root.to_string(),
                    sender: thread.sender_id.to_string(),
                    sender_name: thread.sender_name,
                    text: crate::wording::summary(&thread.text),
                    replies: thread.replies,
                    last_activity: time(thread.last_activity),
                })
                .collect(),
            cursor: page.next,
        })
    }

    async fn get_message(&self, _: &Agent, input: MessageInput) -> Result<MessageDetails> {
        let session = self.session()?;
        let (room, event) = message(&session, &input.message).await?;
        let room_id = room.room_id().to_owned();
        let via = room.route().await.unwrap_or_default();
        let (timeline, mut entry) = load_message(&session, &room_id, &event).await?;
        resolve_replies(&timeline, std::slice::from_mut(&mut entry), &room_id, &via).await;
        let message = message_of(&entry, &room_id, &via).context("the message has no ID yet")?;
        let versions =
            if entry.edited { session.edit_history(&room_id, &event).await.unwrap_or_default() } else { Vec::new() };
        Ok(MessageDetails {
            room_id: room_id.to_string(),
            message,
            thread_root: session.thread_root(&room_id, &event).await.ok().flatten().map(|root| root.to_string()),
            versions: versions
                .into_iter()
                .map(|version| MessageVersion { text: version.text, time: time(version.timestamp) })
                .collect(),
        })
    }

    async fn search_messages(&self, _: &Agent, input: SearchMessagesInput) -> Result<MessageHits> {
        let session = self.session()?;
        let room = OptionFuture::from(input.room.as_ref().map(|link| joined(&session, link))).await.transpose()?;
        let limit = limit(input.limit, 20);
        let hits = session.search_messages(input.query.trim(), room.as_ref().map(|room| room.room_id()), limit).await?;
        let mut routes: HashMap<OwnedRoomId, Vec<OwnedServerName>> = HashMap::new();
        let mut found = Vec::with_capacity(hits.len());
        for hit in hits.into_iter().filter(|hit| session.shows(&hit.room_id)) {
            if !routes.contains_key(&hit.room_id) {
                let via = match session.client().get_room(&hit.room_id) {
                    Some(room) => room.route().await.unwrap_or_default(),
                    None => Vec::new(),
                };
                routes.insert(hit.room_id.clone(), via);
            }
            found.push(MessageHit {
                link: event_link(&hit.room_id, &hit.event_id, &routes[&hit.room_id]),
                room_id: hit.room_id.to_string(),
                room_name: hit.room_name,
                event_id: hit.event_id.to_string(),
                thread_root: hit.thread_root.map(|root| root.to_string()),
                sender: hit.sender.to_string(),
                sender_name: hit.sender_name,
                text: hit.text,
                time: time(hit.timestamp),
            });
        }
        Ok(MessageHits { messages: found })
    }

    async fn get_pinned_messages(&self, _: &Agent, input: RoomInput) -> Result<PinnedMessages> {
        let session = self.session()?;
        let room = joined(&session, &input.room).await?;
        let room_id = room.room_id();
        let via = room.route().await.unwrap_or_default();
        let mut pins = session.pinned_messages(room_id);
        let pinned = first_value(pins.next(), "the pinned messages").await?;
        Ok(PinnedMessages {
            room_id: room_id.to_string(),
            messages: pinned
                .into_iter()
                .map(|pin| PinnedMessage {
                    link: event_link(room_id, &pin.event_id, &via),
                    event_id: pin.event_id.to_string(),
                    sender_name: pin.sender_name,
                    text: crate::wording::summary(&pin.text),
                })
                .collect(),
        })
    }

    async fn list_spaces(&self, _: &Agent, _: NoInput) -> Result<SpacesResult> {
        let session = self.session()?;
        let mut feed = session.spaces();
        let entries = first_value(feed.next(), "the spaces").await?;
        let mut spaces = Vec::with_capacity(entries.len());
        for entry in entries.into_iter().filter(|entry| session.shows(&entry.id)) {
            let link = match session.client().get_room(&entry.id) {
                Some(room) => room_link(&room).await,
                None => entry.id.matrix_to_uri().to_string(),
            };
            spaces.push(Space {
                room_id: entry.id.to_string(),
                name: entry.name,
                rooms: entry.rooms.iter().filter(|room| session.shows(room)).count() as u32,
                link,
            });
        }
        Ok(SpacesResult { spaces })
    }

    async fn get_space(&self, _: &Agent, input: RoomInput) -> Result<SpaceDetails> {
        let session = self.session()?;
        let space_id = room_id_of(&session, &input.room).await?;
        let directory = session.space_directory(&space_id).await?;
        Ok(SpaceDetails {
            space: card(&session, &directory.space),
            children: directory
                .children
                .iter()
                .filter(|child| session.shows(&child.id))
                .map(|child| card(&session, child))
                .collect(),
        })
    }

    async fn preview_room(&self, _: &Agent, input: RoomInput) -> Result<RoomPreview> {
        let session = self.session()?;
        let room_id = room_id_of(&session, &input.room).await?;
        let room = session.room_card(&room_id.into(), own_server(&session)).await?;
        Ok(RoomPreview { room: card(&session, &room) })
    }

    async fn search_public_rooms(&self, _: &Agent, input: PublicRoomsInput) -> Result<PublicRooms> {
        let session = self.session()?;
        let query = input.query.as_deref().unwrap_or_default().trim();
        let rooms = session.public_rooms(query, limit(input.limit, 20) as u32).await?;
        let rooms = rooms.iter().filter(|room| session.shows(&room.id)).map(|room| card(&session, room)).collect();
        Ok(PublicRooms { rooms })
    }

    async fn list_devices(&self, _: &Agent, _: NoInput) -> Result<DevicesResult> {
        let session = self.session()?;
        let devices = session
            .devices()
            .await?
            .into_iter()
            .map(|device| Device {
                device_id: device.id.to_string(),
                name: device.name,
                last_seen: device.last_seen.map(time),
                last_seen_ip: device.last_seen_ip,
                current: device.is_current,
                verified: device.is_verified,
            })
            .collect();
        Ok(DevicesResult { devices })
    }

    async fn get_attachment(&self, _: &Agent, input: AttachmentInput) -> Result<Attachment> {
        // As the user has it now.
        self.authority.permissions().may_download().map_err(anyhow::Error::msg)?;
        let session = self.session()?;
        let (room, event) = message(&session, &input.message).await?;
        let room_id = room.room_id().to_owned();
        let (_, entry) = load_message(&session, &room_id, &event).await?;
        let (kind, item) = file_of(&entry.body).context("this message has no file")?;
        let thumbnail = input.thumbnail == Some(true);
        // Encrypted files have no thumbnails made by their server: without
        // one of its own, the file is its thumbnail.
        let whole = !thumbnail || (item.thumbnail.is_none() && item.media.is_encrypted());
        if whole && let Some(size) = item.size_bytes {
            ensure!(
                size as usize <= MAX_ATTACHMENT,
                "the file is {size} bytes, over the {MAX_ATTACHMENT} this returns{}",
                if thumbnail { ", and has no thumbnail" } else { "; ask for the thumbnail" }
            );
        }
        // The size above is the sender's word: the download stops at the
        // limit whatever it said.
        let (media, size) = match (thumbnail, &item.thumbnail) {
            (true, Some(thumb)) => (thumb, MediaSize::Original),
            (true, None) => {
                ensure!(matches!(kind, MessageKind::Image | MessageKind::Sticker), "this file has no thumbnail");
                (&item.media, THUMBNAIL)
            }
            (false, _) => (&item.media, MediaSize::Original),
        };
        let bytes = session.fetch_media_at_most(media, size, MAX_ATTACHMENT).await?;
        let mimetype = match thumbnail {
            true => sniff(&bytes).unwrap_or("image/jpeg").to_owned(),
            false => item
                .mimetype
                .clone()
                .or_else(|| sniff(&bytes).map(ToOwned::to_owned))
                .unwrap_or_else(|| "application/octet-stream".to_owned()),
        };
        let returned_as = returned_as(&mimetype, &bytes);
        Ok(Attachment {
            uri: media.uri().to_owned(),
            info: AttachmentInfo {
                room_id: room_id.to_string(),
                event_id: event.to_string(),
                kind,
                filename: item.filename.clone(),
                mimetype,
                size_bytes: bytes.len() as u64,
                thumbnail,
                returned_as,
            },
            bytes,
        })
    }

    async fn open(&self, _: &Agent, input: OpenInput) -> Result<Opened> {
        let session = self.session()?;
        let permalink = match parse_link(&input.link)? {
            Permalink::User(user_id) => {
                ask_about_user(&session, &user_id).await?;
                Permalink::User(user_id)
            }
            // The app is to ask about the room only as an agent may.
            Permalink::Room { room, event, .. } => {
                Permalink::Room { room: askable(&session, &room).await?.into(), event, via: own_server(&session) }
            }
        };
        let (opened, room_id, event_id, user_id) = match &permalink {
            Permalink::User(user_id) => (OpenedKind::Profile, None, None, Some(user_id.to_string())),
            Permalink::Room { room, event, via } => match session.resolve_room(room, via.clone()).await? {
                RoomTarget::Joined(room_id) => {
                    let opened = if event.is_some() { OpenedKind::Message } else { OpenedKind::Room };
                    (opened, Some(room_id.to_string()), event.as_ref().map(ToString::to_string), None)
                }
                RoomTarget::Other { room_id, .. } => (OpenedKind::RoomPreview, Some(room_id.to_string()), None, None),
            },
        };
        self.open.send(permalink).map_err(|_| anyhow!("Work Chat has no window to show it in"))?;
        Ok(Opened { opened, room_id, event_id, user_id })
    }

    async fn send_message(&self, agent: &Agent, input: SendMessageInput) -> Result<SentMessage> {
        let session = self.session()?;
        let (room, direct) = match place_of(&session, &input.room).await? {
            Place::Room(room, person) => {
                let direct = person.is_some() || session.is_direct_chat(&room).await;
                (room, direct)
            }
            Place::NoChat(user_id) => {
                ensure!(input.reply_to.is_none(), "there is no chat with {user_id} yet, so nothing to reply to");
                return self.start_chat(&session, agent, &user_id, input.text.trim()).await;
            }
        };
        let reply_to =
            OptionFuture::from(input.reply_to.as_ref().map(|message| event_in(&session, room.room_id(), message)));
        let reply_to = reply_to.await.transpose()?;
        let placement = match (reply_to, input.in_thread == Some(true)) {
            (None, _) => Placement::Room,
            (Some(message), false) => Placement::ReplyTo(message),
            (Some(message), true) => Placement::Thread(message),
        };
        // As the user has it now.
        self.authority.permissions().may_send(room.room_id().as_str(), direct).map_err(anyhow::Error::msg)?;
        self.take_turn()?;
        let event_id = agent_messages::send(&room, &agent.name, input.text.trim(), placement).await?;
        Ok(sent(&room, &event_id, false).await)
    }

    async fn start_call(&self, agent: &Agent, input: StartCallInput) -> Result<StartedCall> {
        let session = self.session()?;
        // As the user has it now.
        self.authority.permissions().may_call().map_err(anyhow::Error::msg)?;
        let place = place_of(&session, &input.room).await?;
        ensure!(session.calls_available().await != Some(false), "the user's homeserver has no server for calls");
        let (place, name, person, already_going) = match place {
            Place::Room(room, person) => {
                ensure!(!room.is_space(), "this is a space: calls are in rooms");
                let name =
                    room.display_name().await.map_or_else(|_| room.room_id().to_string(), |name| name.to_string());
                let person = person.or_else(|| direct_user(&room).and_then(|id| OwnedUserId::try_from(id).ok()));
                (CallPlace::Room(room.room_id().to_owned()), name, person, room.has_active_room_call())
            }
            Place::NoChat(user_id) => {
                may_invite(&session, &user_id).await?;
                let name = session.user_details(&user_id, None).await?.name;
                let name = name.unwrap_or_else(|| user_id.to_string());
                (CallPlace::NewChat(user_id.clone()), name, Some(user_id), false)
            }
        };
        let turn = self.asking.clone().try_acquire_owned();
        let turn =
            turn.map_err(|_| anyhow!("the user is still being asked about another call; wait for their answer"))?;
        self.take_turn()?;
        let mut room_id = match &place {
            CallPlace::Room(room_id) => Some(room_id.clone()),
            CallPlace::NewChat(_) => None,
        };
        let intent = if already_going { CallIntent::Join } else { CallIntent::Start };
        let (reply, answer) = oneshot::channel();
        let request = CallRequest { agent: agent.name.clone(), place, name, person, intent, reply, _turn: turn };
        let nowhere = || anyhow!("Work Chat has no window to ask the user in");
        self.calls.send(request).map_err(|_| nowhere())?;
        let answer = match tokio::time::timeout(CALL_ANSWER, answer).await {
            Ok(Ok(answer)) => match answer? {
                Some(opened) => {
                    room_id = Some(opened);
                    CallAnswer::Started
                }
                None => CallAnswer::Declined,
            },
            Ok(Err(_)) => return Err(nowhere()),
            Err(_) => CallAnswer::Waiting,
        };
        Ok(StartedCall { room_id: room_id.map(|id| id.to_string()), answer, already_going })
    }
}

impl SessionBackend {
    /// Create the direct chat with someone the user has none with, and send
    /// its first message. Everything that can refuse does so before the
    /// chat exists.
    async fn start_chat(&self, session: &View, agent: &Agent, user_id: &UserId, text: &str) -> Result<SentMessage> {
        self.authority.permissions().may_send_to(true).map_err(anyhow::Error::msg)?;
        may_invite(session, user_id).await?;
        self.take_turn()?;
        let room_id = session.direct_chat_with(user_id).await?;
        let sent_first = async {
            let room = session.joined_room(&room_id)?;
            let event_id = agent_messages::send(&room, &agent.name, text, Placement::Room).await?;
            anyhow::Ok(sent(&room, &event_id, true).await)
        };
        sent_first.await.with_context(|| format!("the chat {room_id} was created, but the message was not sent"))
    }
}

/// Where a message or a call goes.
enum Place {
    /// A room the user is in; given as a person, the direct chat with them.
    Room(matrix_sdk::Room, Option<OwnedUserId>),
    /// A person the user has no chat with.
    NoChat(OwnedUserId),
}

/// The place a room's or a person's link names.
async fn place_of(session: &View, link: &str) -> Result<Place> {
    match parse_link(link)? {
        Permalink::Room { room, event, .. } => {
            ensure!(event.is_none(), "`room` is a message's link: give the room's");
            Ok(Place::Room(member_room(session, &room, false).await?, None))
        }
        Permalink::User(user_id) => {
            ensure!(user_id != session.user_id(), "this is the user's own link: give someone else's, or a room's");
            Ok(match session.find_direct_chat(&user_id).await {
                Some(room_id) => Place::Room(member_room(session, &room_id.into(), false).await?, Some(user_id)),
                None => Place::NoChat(user_id),
            })
        }
    }
}

/// A message sent to `room`, as agents get it.
async fn sent(room: &matrix_sdk::Room, event_id: &EventId, chat_created: bool) -> SentMessage {
    let via = room.route().await.unwrap_or_default();
    SentMessage {
        room_id: room.room_id().to_string(),
        link: event_link(room.room_id(), event_id, &via),
        event_id: event_id.to_string(),
        chat_created,
    }
}

/// Whether an agent may have a chat created with `user_id`. The invitation
/// reaches their server, so only for those it may be asked about. And not
/// for someone the homeserver knows nothing of: a mistaken ID would leave
/// the user with an empty chat.
async fn may_invite(session: &Session, user_id: &UserId) -> Result<()> {
    ask_about_user(session, user_id).await?;
    let profile = session.client().account().fetch_user_profile_of(user_id).await;
    let unknown = profile.is_err_and(|error| error.client_api_error_kind() == Some(&ErrorKind::NotFound));
    ensure!(!unknown, "there is no {user_id}: find the person with search_users");
    Ok(())
}

/// What a room link names: the room, the message if it names one, and
/// servers to reach the room through.
fn room_of(link: &str) -> Result<(OwnedRoomOrAliasId, Option<OwnedEventId>, Vec<OwnedServerName>)> {
    match parse_link(link)? {
        Permalink::Room { room, event, via } => Ok((room, event, via)),
        Permalink::User(_) => {
            bail!("this is a person's link, not a room's: search_users gives the direct chat with them")
        }
    }
}

/// The room ID a room link names, resolving an address, for a room the
/// homeserver may be asked about (see [`ask_about`]).
async fn room_id_of(session: &View, link: &str) -> Result<OwnedRoomId> {
    askable(session, &room_of(link)?.0).await
}

/// The room's ID, resolving an address, if the homeserver may be asked
/// about it for an agent.
async fn askable(session: &View, room: &OwnedRoomOrAliasId) -> Result<OwnedRoomId> {
    let room_id = resolve(session, room).await?;
    session.check(&room_id)?;
    ask_about(session, &room_id)?;
    Ok(room_id)
}

/// The room an ID or address names. An address is looked up among the
/// rooms the app knows, else asked of the homeserver if it is one of its
/// own: an address elsewhere would have it ask the server the address
/// names.
async fn resolve(session: &Session, room: &OwnedRoomOrAliasId) -> Result<OwnedRoomId> {
    let alias: OwnedRoomAliasId = match OwnedRoomId::try_from(room.clone()) {
        Ok(id) => return Ok(id),
        Err(alias) => alias,
    };
    let known = session
        .client()
        .rooms()
        .into_iter()
        .find(|room| room.canonical_alias().as_ref() == Some(&alias) || room.alt_aliases().contains(&alias));
    if let Some(room) = known {
        return Ok(room.room_id().to_owned());
    }
    ensure!(
        alias.server_name() == session.user_id().server_name(),
        "{alias} is an address on another server, and no room the user is in has it; for agents, Work Chat asks only \
         the user's own server. Give the user the link to open themselves"
    );
    Ok(session.client().resolve_room_alias(&alias).await.context("this room address does not exist")?.room_id)
}

/// Whether the homeserver may be asked about room `room_id` for an agent:
/// one the app knows, or one it can only answer about itself.
fn ask_about(session: &Session, room_id: &RoomId) -> Result<()> {
    let known = session.client().get_room(room_id).is_some();
    let ours = room_id.server_name().is_none_or(|server| server == session.user_id().server_name());
    ensure!(
        known || ours,
        "this room is on another server, and the user is not in it; for agents, Work Chat asks only the user's own \
         server. Give the user the link to open themselves"
    );
    Ok(())
}

/// Whether the homeserver may be asked about person `user_id` for an
/// agent: someone on its own server, or someone the user shares a room
/// with (their server is in it already, and only real members pass).
async fn ask_about_user(session: &Session, user_id: &UserId) -> Result<()> {
    if user_id.server_name() == session.user_id().server_name() || session.existing_direct_chat(user_id).is_some() {
        return Ok(());
    }
    for room in session.client().rooms() {
        if matches!(room.state(), RoomState::Joined | RoomState::Invited)
            && room.get_member_no_sync(user_id).await.ok().flatten().is_some()
        {
            return Ok(());
        }
    }
    bail!(
        "{user_id} is on another server and in no room with the user; for agents, Work Chat asks only the user's own \
         server"
    )
}

/// Servers to reach a room through, for an agent: the homeserver alone.
fn own_server(session: &Session) -> Vec<OwnedServerName> {
    vec![session.user_id().server_name().to_owned()]
}

/// A room the user is in, or, with `invited`, also one they're invited to.
async fn member_room(session: &View, room: &OwnedRoomOrAliasId, invited: bool) -> Result<matrix_sdk::Room> {
    let room_id = resolve(session, room).await?;
    session.check(&room_id)?;
    match session.client().get_room(&room_id) {
        Some(room) if room.state() == RoomState::Joined || (invited && room.state() == RoomState::Invited) => Ok(room),
        Some(room) if room.state() == RoomState::Invited => {
            bail!("the user is only invited to this room; get_room tells about it")
        }
        _ => bail!("the user is not in this room; preview_room tells what its server shares about it"),
    }
}

/// A room the user is in, from a link.
async fn joined(session: &View, link: &str) -> Result<matrix_sdk::Room> {
    member_room(session, &room_of(link)?.0, false).await
}

/// The room and ID of the message a link points at.
async fn message(session: &View, link: &str) -> Result<(matrix_sdk::Room, OwnedEventId)> {
    match room_of(link)? {
        (room, Some(event), _) => Ok((member_room(session, &room, false).await?, event)),
        _ => bail!("not a message link: expected https://matrix.to/#/!room:server/$event"),
    }
}

/// An event in `room`, given as `$id` or as the message's link.
async fn event_in(session: &Session, room: &RoomId, text: &str) -> Result<OwnedEventId> {
    let text = text.trim();
    if let Ok(id) = OwnedEventId::try_from(text) {
        return Ok(id);
    }
    match Permalink::parse(text) {
        Some(Permalink::Room { room: linked, event: Some(event), .. }) => {
            ensure!(resolve(session, &linked).await? == room, "{event} is a message in another room");
            Ok(event)
        }
        _ => bail!("not an event ID: expected $id (or a message link)"),
    }
}

/// One message, as the timeline shows it, and the timeline around it.
async fn load_message(session: &Session, room_id: &RoomId, event: &EventId) -> Result<(RoomTimeline, EventEntry)> {
    let timeline = session.open_timeline_at(room_id, event.to_owned(), 0).await?;
    let entry = find(&timeline.entries().await, event).context("the message was not found in this room")?;
    Ok((timeline, entry))
}

fn find(entries: &[TimelineEntry], event: &EventId) -> Option<EventEntry> {
    entries.iter().filter_map(TimelineEntry::as_event).find(|entry| entry.event_id.as_deref() == Some(event)).cloned()
}

/// The events the timeline holds that have IDs, oldest first.
fn with_ids(entries: &[TimelineEntry]) -> Vec<&EventEntry> {
    entries.iter().filter_map(TimelineEntry::as_event).filter(|entry| entry.event_id.is_some()).collect()
}

/// Messages found in a stretch of a timeline.
struct Span {
    entries: Vec<EventEntry>,
    /// Where the page before the stretch ends (`before`); none at the start.
    older: Option<OwnedEventId>,
    /// Where the page after the stretch starts (`after`); none at the end.
    newer: Option<OwnedEventId>,
    /// Events `keep` left out of the stretch.
    hidden: u32,
}

/// A page of messages from a stretch of `timeline`.
async fn page(
    room: &matrix_sdk::Room,
    timeline: &RoomTimeline,
    mut span: Span,
    thread_root: Option<OwnedEventId>,
) -> MessagePage {
    let room_id = room.room_id();
    let via = room.route().await.unwrap_or_default();
    resolve_replies(timeline, &mut span.entries, room_id, &via).await;
    MessagePage {
        room_id: room_id.to_string(),
        thread_root: thread_root.map(|root| root.to_string()),
        messages: span.entries.iter().filter_map(|entry| message_of(entry, room_id, &via)).collect(),
        older: span.older.map(|id| id.to_string()),
        newer: span.newer.map(|id| id.to_string()),
        hidden_events: span.hidden,
    }
}

/// Up to `limit` messages before `anchor` (the newest, without one),
/// loading older ones as needed.
async fn older(
    timeline: &RoomTimeline,
    anchor: Option<&OwnedEventId>,
    limit: usize,
    keep: &(dyn Fn(&EventEntry) -> bool + Sync),
) -> Result<Span> {
    let mut at_start = false;
    for round in 0..=MAX_PAGES {
        let entries = timeline.entries().await;
        at_start |= entries.iter().any(|entry| matches!(entry, TimelineEntry::TimelineStart));
        let ordered = with_ids(&entries);
        let end = match anchor {
            Some(anchor) => ordered.iter().position(|entry| entry.event_id.as_ref() == Some(anchor)),
            None => Some(ordered.len()),
        };
        if let Some(end) = end {
            let kept: Vec<usize> = (0..end).filter(|&at| keep(ordered[at])).collect();
            if kept.len() > limit || at_start || round == MAX_PAGES {
                let start = kept.len().saturating_sub(limit);
                // The stretch starts at the first message returned, or at
                // the oldest loaded when all of them are.
                let from = if start > 0 { kept[start] } else { 0 };
                let id = |at: usize| ordered.get(at).and_then(|entry| entry.event_id.clone());
                return Ok(Span {
                    entries: kept[start..].iter().map(|&at| ordered[at].clone()).collect(),
                    older: (start > 0 || !at_start).then(|| id(from)).flatten(),
                    // The page after starts with the anchor.
                    newer: anchor.and(end.checked_sub(1)).and_then(id),
                    hidden: (from..end).filter(|&at| !keep(ordered[at])).count() as u32,
                });
            }
        }
        if at_start || round == MAX_PAGES {
            bail!("the message was not found here");
        }
        at_start = timeline.paginate_backwards(PAGE).await?;
    }
    unreachable!("the last round returns")
}

/// Up to `limit` messages after `anchor`, loading newer ones as needed.
async fn newer(
    timeline: &RoomTimeline,
    anchor: &OwnedEventId,
    limit: usize,
    keep: &(dyn Fn(&EventEntry) -> bool + Sync),
) -> Result<Span> {
    let mut at_end = false;
    for round in 0..=MAX_PAGES {
        let entries = timeline.entries().await;
        let ordered = with_ids(&entries);
        let Some(at) = ordered.iter().position(|entry| entry.event_id.as_ref() == Some(anchor)) else {
            bail!("the message was not found here");
        };
        let kept: Vec<usize> = (at + 1..ordered.len()).filter(|&at| keep(ordered[at])).collect();
        if kept.len() > limit || at_end || round == MAX_PAGES {
            // The stretch ends before the first message not returned.
            let to = kept.get(limit).copied().unwrap_or(ordered.len());
            let id = |at: usize| ordered.get(at).and_then(|entry| entry.event_id.clone());
            return Ok(Span {
                entries: kept.iter().take(limit).map(|&at| ordered[at].clone()).collect(),
                // The page before ends with the anchor.
                older: id(at + 1).or_else(|| Some(anchor.clone())),
                newer: (kept.len() > limit || !at_end).then(|| id(to - 1)).flatten(),
                hidden: (at + 1..to).filter(|&at| !keep(ordered[at])).count() as u32,
            });
        }
        at_end = timeline.paginate_forwards(PAGE).await?;
    }
    unreachable!("the last round returns")
}

/// Most replies loaded for one page, for messages the timeline doesn't hold.
const MAX_REPLY_LOADS: usize = 20;

/// Fills in what each message replies to: from the timeline when it holds
/// that message, else by loading it. What stays empty is unavailable.
async fn resolve_replies(
    timeline: &RoomTimeline,
    entries: &mut [EventEntry],
    room_id: &RoomId,
    via: &[OwnedServerName],
) {
    let missing = |entry: &EventEntry| entry.reply_to.as_ref().is_some_and(|reply| reply.sender_name.is_none());
    let fill = |entries: &mut [EventEntry], loaded: &[TimelineEntry]| {
        for entry in entries.iter_mut().filter(|entry| missing(entry)) {
            let Some(reply) = entry.reply_to.as_mut() else { continue };
            if let Some(target) = find(loaded, &reply.event_id) {
                reply.sender_name = Some(target.sender_name.clone());
                reply.text = Some(Summary::Text(one_line(&target, room_id, via)));
            } else if let Some(updated) = entry
                .event_id
                .as_deref()
                .and_then(|id| find(loaded, id))
                .and_then(|updated| updated.reply_to)
                .filter(|updated| updated.sender_name.is_some())
            {
                *reply = updated;
            }
        }
    };
    if !entries.iter().any(missing) {
        return;
    }
    fill(entries, &timeline.entries().await);
    let ids: Vec<OwnedEventId> = entries
        .iter()
        .filter(|entry| missing(entry))
        .filter_map(|entry| entry.event_id.clone())
        .take(MAX_REPLY_LOADS)
        .collect();
    if ids.is_empty() {
        return;
    }
    futures_util::future::join_all(ids.iter().map(|id| timeline.load_reply(id))).await;
    fill(entries, &timeline.entries().await);
}

/// A message in one line, as a reply quotes it.
fn one_line(entry: &EventEntry, room_id: &RoomId, via: &[OwnedServerName]) -> String {
    let message = message_of(entry, room_id, via);
    let text = message.as_ref().and_then(|message| {
        message.text.clone().or_else(|| message.attachment.as_ref().map(|file| file.filename.clone()))
    });
    let text = text.unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    cut(&text, 200)
}

/// The file a message carries, and the kind of message that makes it.
fn file_of(body: &EventBody) -> Option<(MessageKind, &MediaItem)> {
    Some(match body {
        EventBody::Image(item) => (MessageKind::Image, item),
        EventBody::Video(item) => (MessageKind::Video, item),
        EventBody::Sticker(item) => (MessageKind::Sticker, item),
        EventBody::Audio(item) => (MessageKind::Audio, item),
        EventBody::Voice { item, .. } => (MessageKind::Voice, item),
        EventBody::File(item) => (MessageKind::File, item),
        _ => return None,
    })
}

fn message_of(entry: &EventEntry, room_id: &RoomId, via: &[OwnedServerName]) -> Option<Message> {
    let event_id = entry.event_id.as_ref()?;
    let file = file_of(&entry.body);
    let attachment = file.map(|(_, item)| AttachmentMeta {
        filename: item.filename.clone(),
        mimetype: item.mimetype.clone(),
        size_bytes: item.size_bytes,
        width: item.width,
        height: item.height,
        duration_seconds: item.duration_secs,
        has_thumbnail: item.thumbnail.is_some(),
    });
    let mut poll = None;
    let mut location = None;
    let (kind, text) = match &entry.body {
        EventBody::Text { kind, body, .. } => (
            match kind {
                TextKind::Normal => MessageKind::Text,
                TextKind::Notice => MessageKind::Notice,
                TextKind::Emote => MessageKind::Emote,
            },
            Some(body.clone()),
        ),
        EventBody::Image(_)
        | EventBody::Video(_)
        | EventBody::Sticker(_)
        | EventBody::Audio(_)
        | EventBody::Voice { .. }
        | EventBody::File(_) => {
            let (kind, item) = file?;
            (kind, item.caption.clone())
        }
        EventBody::Redacted => (MessageKind::Redacted, None),
        EventBody::Undecryptable(reason) => (MessageKind::Undecryptable, Some(undecryptable(*reason).to_owned())),
        EventBody::Service(change) => (MessageKind::Event, Some(crate::wording::room_change(change))),
        EventBody::Poll(state) => {
            poll = Some(Poll {
                question: state.question.clone(),
                answers: state
                    .answers
                    .iter()
                    .map(|answer| PollAnswer {
                        id: answer.id.clone(),
                        text: answer.text.clone(),
                        votes: answer.votes as u32,
                        mine: answer.mine,
                    })
                    .collect(),
                total_votes: state.total_votes as u32,
                max_selections: state.max_selections as u32,
                ended: state.ended,
                disclosed: state.disclosed,
            });
            (MessageKind::Poll, Some(state.question.clone()))
        }
        EventBody::Location { description, geo_uri } => {
            location = Some(Location { geo_uri: Some(geo_uri.clone()), live: false, until: None });
            (MessageKind::Location, Some(description.clone()))
        }
        EventBody::LiveLocation(live) => {
            location = Some(Location { geo_uri: live.geo_uri.clone(), live: live.live, until: Some(time(live.until)) });
            (MessageKind::LiveLocation, live.description.clone())
        }
        EventBody::Call(call) => {
            let what = if call.video { "Video call" } else { "Voice call" };
            let state = if call.active { format!(", going on with {} people", call.members) } else { String::new() };
            (MessageKind::Call, Some(format!("{what}{state}")))
        }
        EventBody::Unsupported(what) => (MessageKind::Unsupported, Some(crate::wording::summary(what))),
    };
    Some(Message {
        link: event_link(room_id, event_id, via),
        event_id: event_id.to_string(),
        sender: entry.sender.to_string(),
        sender_name: entry.sender_name.clone(),
        own: entry.is_own,
        time: time(entry.timestamp),
        text,
        attachment,
        poll,
        location,
        reply_to: entry.reply_to.as_ref().map(|reply| ReplyTo {
            event_id: reply.event_id.to_string(),
            sender_name: reply.sender_name.clone(),
            text: reply.text.as_ref().map(crate::wording::summary),
            unavailable: reply.sender_name.is_none(),
        }),
        thread_replies: entry.thread.as_ref().map(|thread| thread.replies),
        reactions: entry
            .reactions
            .iter()
            .map(|reaction| Reaction {
                key: reaction.key.clone(),
                count: reaction.count as u32,
                senders: reaction.senders.iter().map(|(sender, _)| sender.to_string()).collect(),
            })
            .collect(),
        edited: entry.edited,
        seen_by: entry.seen_by.iter().map(ToString::to_string).collect(),
        agent: entry.agent.clone(),
        warning: entry.shield.filter(|_| !matches!(kind, MessageKind::Redacted | MessageKind::Event)).map(|shield| {
            match shield.code {
                ShieldCode::SentInClear => Warning::NotEncrypted,
                ShieldCode::MismatchedSender => Warning::SenderMismatch,
                ShieldCode::VerificationViolation => Warning::IdentityChanged,
                ShieldCode::UnverifiedIdentity => Warning::SenderUnverified,
                ShieldCode::UnsignedDevice => Warning::SessionUnverified,
                ShieldCode::UnknownDevice => Warning::UnknownSession,
                ShieldCode::AuthenticityNotGuaranteed => Warning::FromKeyBackup,
            }
        }),
        kind,
    })
}

fn undecryptable(reason: Undecryptable) -> &'static str {
    match reason {
        Undecryptable::Waiting => "Waiting for the key to decrypt this message",
        Undecryptable::BeforeJoined => "Sent before the user joined",
        Undecryptable::UnverifiedSender => "Hidden: sent from a session its owner did not verify",
        Undecryptable::SenderChangedIdentity => "Hidden: the sender's identity changed",
        Undecryptable::ThisSessionUnverified => "This session must be verified to read it",
        Undecryptable::NoBackup => "Sent before this session, and there is no key backup to restore it from",
    }
}

/// A room's summary.
async fn summary(room: &matrix_sdk::Room) -> Room {
    let room_id = room.room_id().to_string();
    let direct = room.is_direct().await.unwrap_or(false);
    Room {
        name: room.cached_display_name().map(|name| name.to_string()).unwrap_or_else(|| room_id.clone()),
        kind: match (room.is_space(), direct) {
            (true, _) => RoomKind::Space,
            (false, true) => RoomKind::Direct,
            (false, false) => RoomKind::Group,
        },
        membership: if room.state() == RoomState::Invited { Membership::Invited } else { Membership::Joined },
        direct_user: direct.then(|| direct_user(room)).flatten(),
        alias: room.canonical_alias().map(|alias| alias.to_string()),
        topic: room.topic().filter(|topic| !topic.trim().is_empty()).map(|topic| cut(&topic, MAX_TOPIC)),
        members: room.joined_members_count(),
        encrypted: room.encryption_state().is_encrypted(),
        unread: room.num_unread_messages(),
        mentions: room.num_unread_mentions(),
        marked_unread: room.is_marked_unread(),
        favourite: room.is_favourite(),
        low_priority: room.is_low_priority(),
        last_activity: rooms::last_activity(room).await.map(time),
        link: room_link(room).await,
        room_id,
    }
}

/// The direct chat with `user_id`, unless it is hidden from agents.
fn direct_chat(session: &View, user_id: &UserId) -> Option<String> {
    session.existing_direct_chat(user_id).filter(|room| session.shows(room)).map(|room| room.to_string())
}

/// Whom a direct chat is with.
fn direct_user(room: &matrix_sdk::Room) -> Option<String> {
    room.direct_targets().iter().find_map(|target| target.as_user_id().map(ToString::to_string))
}

/// The first value of a live list, such as the spaces, waiting a while.
async fn first_value<T: Default>(next: impl Future<Output = Option<T>>, what: &str) -> Result<T> {
    let value = tokio::time::timeout(FIRST_VALUE, next).await.with_context(|| format!("timed out loading {what}"))?;
    Ok(value.unwrap_or_default())
}

/// By its address when it has one, else by ID with servers to reach it
/// through.
async fn room_link(room: &matrix_sdk::Room) -> String {
    match room.matrix_to_permalink().await {
        Ok(link) => link.to_string(),
        Err(_) => room.room_id().matrix_to_uri().to_string(),
    }
}

fn event_link(room_id: &RoomId, event_id: &EventId, via: &[OwnedServerName]) -> String {
    room_id.matrix_to_event_uri_via(event_id.to_owned(), via.to_vec()).to_string()
}

/// The rooms of a space and its sub-spaces.
async fn space_rooms(session: &View, link: &str) -> Result<HashSet<OwnedRoomId>> {
    let space_id = room_id_of(session, link).await?;
    let mut feed = session.spaces();
    let spaces = first_value(feed.next(), "the spaces").await?;
    if let Some(space) = spaces.into_iter().find(|space| space.id == space_id) {
        return Ok(space.rooms);
    }
    // A sub-space, or one the user isn't in: ask its server.
    let directory = session.space_directory(&space_id).await?;
    Ok(directory.children.into_iter().map(|child| child.id).collect())
}

fn card(session: &Session, room: &spaces::SpaceChild) -> RoomCard {
    let access = match room.access {
        spaces::Access::Open => JoinAccess::Open,
        spaces::Access::Knock => JoinAccess::Knock,
        spaces::Access::InviteOnly => JoinAccess::InviteOnly,
    };
    let link = match room.alias.as_deref().and_then(|alias| OwnedRoomAliasId::try_from(alias).ok()) {
        Some(alias) => alias.matrix_to_uri().to_string(),
        None => room.id.matrix_to_uri_via(room.via.clone()).to_string(),
    };
    RoomCard {
        room_id: room.id.to_string(),
        name: room.name.clone().unwrap_or_else(|| "Unnamed room".to_owned()),
        topic: room.topic.clone(),
        alias: room.alias.clone(),
        members: room.members,
        is_space: room.is_space,
        access,
        joined: session.client().get_room(&room.id).is_some_and(|joined| joined.state() == RoomState::Joined),
        parent: room.parent.as_ref().map(ToString::to_string),
        depth: room.depth as u32,
        suggested: room.suggested,
        link,
    }
}

fn access_of(access: &room_settings::Access) -> (Access, Vec<String>) {
    match access {
        room_settings::Access::Invite => (Access::Invite, Vec::new()),
        room_settings::Access::Knock => (Access::Knock, Vec::new()),
        room_settings::Access::SpaceMembers(spaces) => {
            (Access::SpaceMembers, spaces.iter().map(ToString::to_string).collect())
        }
        room_settings::Access::Public => (Access::Public, Vec::new()),
        room_settings::Access::Other(_) => (Access::Other, Vec::new()),
    }
}

fn history_of(history: &room_settings::History) -> HistoryVisibility {
    match history {
        room_settings::History::SinceInvited => HistoryVisibility::SinceInvited,
        room_settings::History::SinceJoined => HistoryVisibility::SinceJoined,
        room_settings::History::AllForMembers => HistoryVisibility::Members,
        room_settings::History::Anyone => HistoryVisibility::Anyone,
    }
}

fn role(power_level: i64) -> Role {
    match power_level {
        100.. => Role::Admin,
        50..=99 => Role::Moderator,
        _ => Role::Member,
    }
}

/// A file's type from its first bytes, for the common ones.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [b'%', b'P', b'D', b'F', ..] => Some("application/pdf"),
        _ => None,
    }
}

/// How to hand a file of this type to an agent.
fn returned_as(mimetype: &str, bytes: &[u8]) -> ReturnedAs {
    let essence = mimetype.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let textual = essence.starts_with("text/")
        || ["application/json", "application/xml", "application/x-yaml", "application/yaml", "application/csv"]
            .contains(&essence.as_str())
        || essence.ends_with("+json")
        || essence.ends_with("+xml");
    if essence.starts_with("image/") {
        ReturnedAs::Image
    } else if essence.starts_with("audio/") {
        ReturnedAs::Audio
    } else if textual && std::str::from_utf8(bytes).is_ok() {
        ReturnedAs::Text
    } else {
        ReturnedAs::Resource
    }
}

/// Milliseconds since the Unix epoch, as RFC 3339 in local time.
fn time(timestamp_ms: u64) -> String {
    use chrono::TimeZone as _;
    match chrono::Local.timestamp_millis_opt(timestamp_ms as i64).single() {
        Some(time) => time.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        None => timestamp_ms.to_string(),
    }
}

/// A Matrix link or `matrix:` URI; a bare user, room or alias ID is taken
/// as the link to it.
fn parse_link(link: &str) -> Result<Permalink> {
    let link = link.trim();
    if let Some(permalink) = Permalink::parse(link) {
        return Ok(permalink);
    }
    if link.starts_with('@') {
        let user_id = OwnedUserId::try_from(link).context("not a valid Matrix user ID")?;
        return Ok(Permalink::User(user_id));
    }
    if link.starts_with('!') || link.starts_with('#') {
        let room = OwnedRoomOrAliasId::try_from(link).context("not a valid Matrix room ID or address")?;
        return Ok(Permalink::Room { room, event: None, via: Vec::new() });
    }
    bail!("not a Matrix link: expected https://matrix.to/#/… or a matrix: URI")
}

/// A display name and the status kept in it.
fn split_name(full: Option<&str>) -> (Option<String>, Option<String>) {
    full.map(status::split)
        .map_or((None, None), |name| (Some(name.name.to_owned()), name.status.map(ToOwned::to_owned)))
}

/// How well `needle` (lowercase) matches the best of `fields`: 0 for the
/// whole of one, 1 for the start of one or of a word in it, 2 for anywhere
/// in one; `None` for no match.
fn rank<'a>(needle: &str, fields: impl IntoIterator<Item = &'a str>) -> Option<u8> {
    fields
        .into_iter()
        .filter_map(|field| {
            let field = field.to_lowercase();
            let at = field.find(needle)?;
            Some(if field == needle {
                0
            } else if at == 0 || field.match_indices(needle).any(|(at, _)| starts_word(&field, at)) {
                1
            } else {
                2
            })
        })
        .min()
}

fn starts_word(text: &str, at: usize) -> bool {
    text[..at].chars().next_back().is_none_or(|before| !before.is_alphanumeric())
}

fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_whole_then_word_start_then_anywhere() {
        assert_eq!(rank("design", ["Design"]), Some(0));
        assert_eq!(rank("design", ["Design team"]), Some(1));
        assert_eq!(rank("team", ["Design team"]), Some(1));
        assert_eq!(rank("team", ["#design-team:example.org"]), Some(1));
        assert_eq!(rank("sign", ["Design team"]), Some(2));
        assert_eq!(rank("ops", ["Design team"]), None);
        // The best of several fields counts.
        assert_eq!(rank("anna", ["Anna Smith", "@anna:example.org"]), Some(1));
        assert_eq!(rank("@anna:example.org", ["Anna Smith", "@anna:example.org"]), Some(0));
    }

    #[test]
    fn links_and_bare_ids() {
        assert!(matches!(parse_link("https://matrix.to/#/@a:example.org"), Ok(Permalink::User(_))));
        assert!(matches!(parse_link("matrix:r/general:example.org"), Ok(Permalink::Room { .. })));
        assert!(matches!(parse_link("@a:example.org"), Ok(Permalink::User(_))));
        assert!(matches!(parse_link("!abc:example.org"), Ok(Permalink::Room { event: None, .. })));
        assert!(matches!(parse_link("#general:example.org"), Ok(Permalink::Room { .. })));
        assert!(parse_link("https://example.org").is_err());
        assert!(parse_link("@no-server").is_err());
        assert!(matches!(parse_link(" @a:example.org\n"), Ok(Permalink::User(_))));
        assert!(matches!(room_of("https://matrix.to/#/!r:example.org/$abc"), Ok((_, Some(_), _))));
        assert!(room_of("@a:example.org").is_err());
    }

    #[test]
    fn names_and_statuses() {
        assert_eq!(split_name(Some("Anna | OOO")), (Some("Anna".into()), Some("OOO".into())));
        assert_eq!(split_name(Some("Anna")), (Some("Anna".into()), None));
        assert_eq!(split_name(None), (None, None));
        assert_eq!(cut("abcdef", 3), "abc…");
        assert_eq!(cut("abc", 3), "abc");
    }

    #[test]
    fn files_are_handed_over_by_type() {
        assert_eq!(returned_as("image/png", b""), ReturnedAs::Image);
        assert_eq!(returned_as("audio/ogg", b""), ReturnedAs::Audio);
        assert_eq!(returned_as("text/plain; charset=utf-8", b"hi"), ReturnedAs::Text);
        assert_eq!(returned_as("application/json", b"{}"), ReturnedAs::Text);
        assert_eq!(returned_as("text/plain", &[0xff, 0xfe]), ReturnedAs::Resource);
        assert_eq!(returned_as("application/pdf", b"%PDF"), ReturnedAs::Resource);
        assert_eq!(sniff(&[0x89, b'P', b'N', b'G', 0]), Some("image/png"));
        assert_eq!(role(100), Role::Admin);
        assert_eq!(role(50), Role::Moderator);
        assert_eq!(role(0), Role::Member);
    }
}
