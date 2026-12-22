//! What the user lets agents do, beyond reading messages: whether they may
//! download files, ask to start calls, where they may send messages, and
//! which rooms they may not touch at all. Kept with the list
//! of agents in the OS credential store ([`crate::oauth`]), not in the
//! settings file, which an agent with a shell could change.

use std::collections::HashSet;

use serde::{Deserialize, Deserializer, Serialize};

/// Where agents may send messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sending {
    /// Any room the user is in.
    Everywhere,
    /// Direct chats only.
    DirectChats,
    /// Group chats only (and not direct ones).
    GroupChats,
    #[default]
    Nowhere,
}

impl Sending {
    /// In the order Settings show them.
    pub const ALL: [Sending; 4] = [Sending::Everywhere, Sending::DirectChats, Sending::GroupChats, Sending::Nowhere];
}

/// Also takes the switch it replaced: `true` was "anywhere".
impl<'de> Deserialize<'de> for Sending {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Saved {
            Switch(bool),
            Choice(Choice),
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Choice {
            Everywhere,
            DirectChats,
            GroupChats,
            Nowhere,
        }
        Ok(match Saved::deserialize(deserializer)? {
            Saved::Switch(true) | Saved::Choice(Choice::Everywhere) => Sending::Everywhere,
            Saved::Switch(false) | Saved::Choice(Choice::Nowhere) => Sending::Nowhere,
            Saved::Choice(Choice::DirectChats) => Sending::DirectChats,
            Saved::Choice(Choice::GroupChats) => Sending::GroupChats,
        })
    }
}

/// What agents may do, as one call sees it.
#[derive(Clone, Debug, Default)]
pub struct Permissions {
    /// Agents may download the files in messages (`get_attachment`).
    pub files: bool,
    /// Agents may ask the user to start or join a call (`start_call`).
    pub calls: bool,
    pub sending: Sending,
    /// Rooms (IDs) agents may not see, read or send to.
    pub hidden: HashSet<String>,
}

/// What the tools say about a hidden room.
pub const HIDDEN: &str = "the user has hidden this room from AI agents";

impl Permissions {
    pub fn hides(&self, room_id: &str) -> bool {
        self.hidden.contains(room_id)
    }

    /// Whether agents may download the files in messages; `Err` says why
    /// not, for the agent.
    pub fn may_download(&self) -> Result<(), &'static str> {
        match self.files {
            true => Ok(()),
            false => Err("the user hasn't let agents download files, images or other media; they can in Work \
                          Chat: Settings > AI agents"),
        }
    }

    /// Whether agents may ask the user to start a call; `Err` says why not,
    /// for the agent.
    pub fn may_call(&self) -> Result<(), &'static str> {
        match self.calls {
            true => Ok(()),
            false => Err("the user hasn't let agents start calls; they can in Work Chat: Settings > AI agents"),
        }
    }

    /// Whether agents may send to room `room_id`, a direct chat or not;
    /// `Err` says why not, for the agent.
    pub fn may_send(&self, room_id: &str, direct: bool) -> Result<(), &'static str> {
        if self.hides(room_id) {
            return Err(HIDDEN);
        }
        self.may_send_to(direct)
    }

    /// Whether agents may send to direct chats or to group ones, whichever
    /// the room; also asked before a direct chat is created.
    pub fn may_send_to(&self, direct: bool) -> Result<(), &'static str> {
        match (self.sending, direct) {
            (Sending::Everywhere, _) | (Sending::DirectChats, true) | (Sending::GroupChats, false) => Ok(()),
            (Sending::DirectChats, false) => Err("the user lets agents send to direct chats only; they can change \
                                                  it in Work Chat: Settings > AI agents"),
            (Sending::GroupChats, true) => Err("the user lets agents send to group chats only; they can change it \
                                                in Work Chat: Settings > AI agents"),
            (Sending::Nowhere, _) => Err("the user hasn't let agents send messages; they can in Work Chat: \
                                          Settings > AI agents"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sending_goes_where_the_user_chose() {
        let access = |sending| Permissions {
            sending,
            hidden: HashSet::from(["!secret:example.org".to_owned()]),
            ..Default::default()
        };
        for (sending, direct, group) in [
            (Sending::Everywhere, true, true),
            (Sending::DirectChats, true, false),
            (Sending::GroupChats, false, true),
            (Sending::Nowhere, false, false),
        ] {
            let access = access(sending);
            assert_eq!(access.may_send("!dm:example.org", true).is_ok(), direct, "{sending:?}");
            assert_eq!(access.may_send("!team:example.org", false).is_ok(), group, "{sending:?}");
            assert_eq!(access.may_send_to(true).is_ok(), direct, "{sending:?}");
            // A hidden room, never.
            assert_eq!(access.may_send("!secret:example.org", false), Err(HIDDEN));
        }
    }

    #[test]
    fn the_old_switch_still_reads() {
        let read = |json: &str| serde_json::from_str::<Sending>(json).unwrap();
        assert_eq!(read("true"), Sending::Everywhere);
        assert_eq!(read("false"), Sending::Nowhere);
        assert_eq!(read("\"direct_chats\""), Sending::DirectChats);
        assert_eq!(serde_json::to_string(&Sending::GroupChats).unwrap(), "\"group_chats\"");
    }
}
