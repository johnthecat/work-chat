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

/// The button that takes a column off a narrow window, back to the one
/// under it.
pub fn back_button(id: &'static str) -> gpui_component::button::Button {
    use gpui_component::button::{Button, ButtonVariants as _};
    Button::new(id)
        .ghost()
        .icon(gpui_component::Icon::new(gpui_kit_assets::IconName::ChevronLeft))
        .on_hover(super::float::tip(t!("main-back")))
}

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

/// What the main view shows, besides the info panel when it is open and
/// doesn't fill the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Columns {
    /// The list as a column, the chat (or its placeholder) beside it.
    Split,
    /// The chat alone, the list behind a back button.
    Chat,
    /// The list, filling the window.
    List,
    /// The info panel, filling the window.
    Info,
}

impl Columns {
    pub fn list_mode(self) -> ListMode {
        match self {
            Self::Split => ListMode::Column,
            Self::List => ListMode::Fill,
            Self::Chat | Self::Info => ListMode::Hidden,
        }
    }

    /// The chat shows (or, with none open, its placeholder).
    pub fn pane(self) -> bool {
        matches!(self, Self::Split | Self::Chat)
    }
}

/// The columns for `width` (right of the rail) and a list `list` wide.
/// `chat` is whether a chat (or a room's preview) is open, `profile`
/// whether the info panel is.
pub fn columns(width: f32, list: f32, chat: bool, profile: bool) -> Columns {
    if profile {
        // Beside the info, the chat; or, with no chat open, the list.
        let rest = width - PROFILE_WIDTH;
        return if rest < if chat { PANE_MIN } else { list } {
            Columns::Info
        } else {
            columns(rest, list, chat, false)
        };
    }
    if width - list >= PANE_MIN {
        Columns::Split
    } else if chat {
        Columns::Chat
    } else {
        Columns::List
    }
}

#[cfg(test)]
mod tests {
    use super::{Columns, columns};

    const LIST: f32 = 340.;

    #[test]
    fn a_wide_window_shows_every_column() {
        assert_eq!(columns(1400., LIST, true, true), Columns::Split);
        assert_eq!(columns(1400., LIST, true, false), Columns::Split);
        assert_eq!(columns(1400., LIST, false, false), Columns::Split);
    }

    #[test]
    fn a_narrow_window_shows_the_deepest_column() {
        // No chat: the list takes the window.
        assert_eq!(columns(600., LIST, false, false), Columns::List);
        // A chat: the chat does, the list behind a back button.
        assert_eq!(columns(600., LIST, true, false), Columns::Chat);
        // Its info: the info, the chat behind a back button.
        assert_eq!(columns(600., LIST, true, true), Columns::Info);
    }

    #[test]
    fn the_list_goes_first_then_the_chat() {
        // Room for the chat and its info, not the list too.
        assert_eq!(columns(900., LIST, true, true), Columns::Chat);
        // Room for the list and the info, not a placeholder between them.
        assert_eq!(columns(900., LIST, false, true), Columns::List);
        // Room for the list, not the info beside it.
        assert_eq!(columns(560., LIST, false, true), Columns::Info);
    }
}
