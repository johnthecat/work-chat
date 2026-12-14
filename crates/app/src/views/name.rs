//! People's names with the status they keep in them (see
//! [`work_chat_core::status`]): the name, then the status in a dimmer
//! colour and normal weight.

use gpui::{FontWeight, HighlightStyle, Hsla, StyledText};
use work_chat_core::status;

/// The name with its status after it; `status_color` for the status. The
/// text takes the rest of its look from where it sits.
pub fn label(full: &str, status_color: Hsla) -> StyledText {
    let parts = status::split(full);
    let mut text = short_of(&parts);
    let Some(state) = parts.status else { return StyledText::new(text) };
    text.push(' ');
    let start = text.len();
    text.push_str(state);
    let style =
        HighlightStyle { color: Some(status_color), font_weight: Some(FontWeight::NORMAL), ..Default::default() };
    let end = text.len();
    StyledText::new(text).with_highlights([(start..end, style)])
}

/// The name without the status, for where a status would be noise: a
/// reply, a line of a list, a notification. Keeps the user ID that tells
/// apart two people of the same name.
pub fn short(full: &str) -> String {
    short_of(&status::split(full))
}

/// A message from someone, in a line: "Anna: see you".
pub fn sender_line(sender: &str, text: &str) -> String {
    t!("sender-line", name = short(sender), text = text)
}

fn short_of(parts: &status::Name<'_>) -> String {
    match parts.user_id {
        Some(user_id) => format!("{} {user_id}", parts.name),
        None => parts.name.to_owned(),
    }
}

/// Just the status, if the name has one.
pub fn status(full: &str) -> Option<&str> {
    status::split(full).status
}

/// A chat's name: in a direct chat, the other person's, with their status.
pub fn room(room: &work_chat_core::rooms::RoomEntry, status_color: Hsla) -> StyledText {
    if room.is_direct { label(&room.name, status_color) } else { StyledText::new(room.name.clone()) }
}
