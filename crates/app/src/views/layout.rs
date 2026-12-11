//! Which of the main view's columns fit the window, as in Telegram: the
//! chat list, the chat, and the info panel stand side by side while they
//! fit. The deepest one open always shows, and those left of it as long as
//! there is room; one pushed out is reached with a back button.

/// The height of each column's header (the list's search, the chat's
/// title, the info's), so their bottom edges line up across the window.
pub const HEADER_HEIGHT: f32 = 56.;
/// The narrowest a chat is shown at beside other columns.
pub const PANE_MIN: f32 = 420.;
/// The info panel's width beside the chat.
pub const PROFILE_WIDTH: f32 = 340.;

/// How the chat list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListMode {
    /// A column of its own width, with an edge to drag.
    Column,
    /// All the room there is: nothing beside it but the info panel.
    Fill,
    /// Only the rail: the chat or the info panel takes the window.
    Hidden,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Columns {
    pub list: ListMode,
    /// The chat shows (or, with none open, its placeholder).
    pub pane: bool,
    /// The info panel takes all the room, in place of the chat.
    pub profile_fills: bool,
}

/// The columns for `width` (right of the rail) and a list `list` wide.
/// `chat` is whether a chat (or a room's preview) is open, `profile`
/// whether the info panel is.
pub fn columns(width: f32, list: f32, chat: bool, profile: bool) -> Columns {
    let beside_list = |rest: f32| rest - list >= PANE_MIN;
    match (chat, profile) {
        (true, true) => {
            let rest = width - PROFILE_WIDTH;
            if rest < PANE_MIN {
                Columns { list: ListMode::Hidden, pane: false, profile_fills: true }
            } else {
                let list = if beside_list(rest) { ListMode::Column } else { ListMode::Hidden };
                Columns { list, pane: true, profile_fills: false }
            }
        }
        // A room's info opened from the list, with no chat open.
        (false, true) => {
            let rest = width - PROFILE_WIDTH;
            if rest < list {
                Columns { list: ListMode::Hidden, pane: false, profile_fills: true }
            } else if beside_list(rest) {
                Columns { list: ListMode::Column, pane: true, profile_fills: false }
            } else {
                Columns { list: ListMode::Fill, pane: false, profile_fills: false }
            }
        }
        (true, false) => {
            let list = if beside_list(width) { ListMode::Column } else { ListMode::Hidden };
            Columns { list, pane: true, profile_fills: false }
        }
        (false, false) => {
            if beside_list(width) {
                Columns { list: ListMode::Column, pane: true, profile_fills: false }
            } else {
                Columns { list: ListMode::Fill, pane: false, profile_fills: false }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Columns, ListMode, columns};

    const LIST: f32 = 340.;

    fn shown(list: ListMode, pane: bool, profile_fills: bool) -> Columns {
        Columns { list, pane, profile_fills }
    }

    #[test]
    fn a_wide_window_shows_every_column() {
        assert_eq!(columns(1400., LIST, true, true), shown(ListMode::Column, true, false));
        assert_eq!(columns(1400., LIST, true, false), shown(ListMode::Column, true, false));
        assert_eq!(columns(1400., LIST, false, false), shown(ListMode::Column, true, false));
    }

    #[test]
    fn a_narrow_window_shows_the_deepest_column() {
        // No chat: the list takes the window.
        assert_eq!(columns(600., LIST, false, false), shown(ListMode::Fill, false, false));
        // A chat: the chat does, the list behind a back button.
        assert_eq!(columns(600., LIST, true, false), shown(ListMode::Hidden, true, false));
        // Its info: the info, the chat behind a back button.
        assert_eq!(columns(600., LIST, true, true), shown(ListMode::Hidden, false, true));
    }

    #[test]
    fn the_list_goes_first_then_the_chat() {
        // Room for the chat and its info, not the list too.
        assert_eq!(columns(900., LIST, true, true), shown(ListMode::Hidden, true, false));
        // Room for the list and the info, not a placeholder between them.
        assert_eq!(columns(900., LIST, false, true), shown(ListMode::Fill, false, false));
    }
}
