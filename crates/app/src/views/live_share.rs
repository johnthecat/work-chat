//! This user's live location shares, across chats: keeps sending the
//! position while any share runs, and ends shares when their time is up.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use gpui::{Context, EventEmitter, Task};
use work_chat_core::{OwnedRoomId, Session};

use crate::{
    location::{Access, Fix, Locator},
    runtime,
};

/// How often to look at the position and the clock.
const TICK: Duration = Duration::from_secs(5);
/// Send the position at least this often, even when it hasn't changed, so
/// others can tell the share is alive.
const RESEND: Duration = Duration::from_secs(60);
/// How long macOS may take to answer the permission question.
const ACCESS_WAIT: Duration = Duration::from_secs(120);

/// A share ended without the user stopping it.
pub struct LiveShareFailed(pub String);

struct Share {
    /// When the share ends (ms since the epoch).
    until: u64,
    /// What was last sent, and when.
    sent: Option<(Fix, std::time::Instant)>,
}

pub struct LiveShares {
    session: Session,
    shares: HashMap<OwnedRoomId, Share>,
    /// Shares the server hasn't confirmed yet. One stopped meanwhile is
    /// taken out here and ended as soon as it starts.
    starting: HashSet<OwnedRoomId>,
    locator: Option<Locator>,
    /// While waiting for macOS's permission answer.
    asking_since: Option<std::time::Instant>,
    _ticker: Option<Task<()>>,
}

impl EventEmitter<LiveShareFailed> for LiveShares {}

impl LiveShares {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            shares: HashMap::new(),
            starting: HashSet::new(),
            locator: None,
            asking_since: None,
            _ticker: None,
        }
    }

    /// When this user's share in the room ends, if one runs.
    pub fn sharing_until(&self, room_id: &OwnedRoomId) -> Option<u64> {
        self.shares.get(room_id).map(|share| share.until)
    }

    /// Start sharing in a room for `duration`.
    pub fn start(&mut self, room_id: OwnedRoomId, duration: Duration, cx: &mut Context<Self>) {
        if self.shares.contains_key(&room_id) || self.starting.contains(&room_id) {
            return;
        }
        self.ensure_locator();
        if self.locator.as_ref().is_some_and(|l| l.access() == Access::Denied) {
            self.end_all_if_idle();
            cx.emit(LiveShareFailed(format!("Location access is off for this app. {}", crate::location::TURN_ON)));
            return;
        }
        self.starting.insert(room_id.clone());
        let session = self.session.clone();
        let id = room_id.clone();
        runtime::run(cx, async move { session.start_live_location(&id, duration).await }, move |this, result, cx| {
            let wanted = this.starting.remove(&room_id);
            match result {
                Ok(()) if wanted => {
                    let until = crate::format::now_ms().saturating_add(duration.as_millis() as u64);
                    this.shares.insert(room_id, Share { until, sent: None });
                    this.ensure_ticker(cx);
                }
                // Stopped while starting: end it right away.
                Ok(()) => this.end_on_server(room_id, cx),
                Err(error) => {
                    if wanted {
                        cx.emit(LiveShareFailed(format!("{error:#}")));
                    }
                }
            }
            this.end_all_if_idle();
            cx.notify();
        })
        .detach();
    }

    /// Stop sharing in a room now.
    pub fn stop(&mut self, room_id: &OwnedRoomId, cx: &mut Context<Self>) {
        // Still starting: it ends once the server confirms it.
        let starting = self.starting.remove(room_id);
        if self.shares.remove(room_id).is_some() {
            self.end_on_server(room_id.clone(), cx);
        } else if !starting {
            return;
        }
        self.end_all_if_idle();
        cx.notify();
    }

    fn end_on_server(&mut self, room_id: OwnedRoomId, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let task = runtime::spawn(cx, async move { session.stop_live_location(&room_id).await });
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await.and_then(|r| r) {
                this.update(cx, |_, cx| cx.emit(LiveShareFailed(format!("{error:#}")))).ok();
            }
        })
        .detach();
    }

    fn ensure_locator(&mut self) {
        if self.locator.is_none() {
            self.locator = Some(Locator::start());
            self.asking_since = Some(std::time::Instant::now());
        }
    }

    /// No share left or starting: stop reading the location.
    fn end_all_if_idle(&mut self) {
        if self.shares.is_empty() && self.starting.is_empty() {
            self.locator = None;
            self.asking_since = None;
            self._ticker = None;
        }
    }

    fn ensure_ticker(&mut self, cx: &mut Context<Self>) {
        self.ensure_locator();
        if self._ticker.is_some() {
            return;
        }
        self._ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let now = crate::format::now_ms();
        let expired: Vec<OwnedRoomId> =
            self.shares.iter().filter(|(_, share)| share.until <= now).map(|(id, _)| id.clone()).collect();
        for room_id in expired {
            // The share ends by itself at its time; saying so is tidier.
            self.stop(&room_id, cx);
        }
        let Some(locator) = &self.locator else { return };
        match locator.access() {
            Access::Denied => {
                let rooms: Vec<OwnedRoomId> = self.shares.keys().cloned().collect();
                for room_id in &rooms {
                    self.stop(room_id, cx);
                }
                cx.emit(LiveShareFailed(format!(
                    "Location isn\u{2019}t available, so live location sharing stopped. {}",
                    crate::location::TURN_ON
                )));
                return;
            }
            Access::Asking => {
                if self.asking_since.is_some_and(|since| since.elapsed() > ACCESS_WAIT) {
                    let rooms: Vec<OwnedRoomId> = self.shares.keys().cloned().collect();
                    for room_id in &rooms {
                        self.stop(room_id, cx);
                    }
                    cx.emit(LiveShareFailed(
                        "No answer to the location permission question, so sharing stopped.".to_owned(),
                    ));
                }
                return;
            }
            Access::Allowed => self.asking_since = None,
        }
        let Some(fix) = locator.latest() else { return };
        for (room_id, share) in &mut self.shares {
            let due = match share.sent {
                None => true,
                Some((last, at)) => last != fix || at.elapsed() >= RESEND,
            };
            if !due {
                continue;
            }
            share.sent = Some((fix, std::time::Instant::now()));
            let session = self.session.clone();
            let id = room_id.clone();
            let geo_uri = fix.geo_uri();
            runtime::spawn(cx, async move {
                if let Err(error) = session.send_live_location(&id, geo_uri).await {
                    tracing::warn!("could not send the live location: {error:#}");
                }
            })
            .detach();
        }
    }
}
