//! Which of the main view's columns fit the window, as in Telegram: the
//! chat list, the chat, and the info panel stand side by side while they
//! fit. Those that don't are stacked in the last column, as pages of a
//! [`Navigation`](super::navigation::Navigation): the deepest one open
//! shows, and the one under it is a back button away.

/// The height of each column's header (the list's search, the chat's
/// title, the info's), so their bottom edges line up across the window.
pub const HEADER_HEIGHT: f32 = 56.;
/// The narrowest a chat is shown at beside other columns.
pub const PANE_MIN: f32 = 420.;
/// The info panel's width beside the chat.
pub const PROFILE_WIDTH: f32 = 340.;

/// The button that takes a page off a stack, back to the one under it.
pub fn back_button(id: &'static str) -> gpui_component::button::Button {
    super::ui::icon_button(id, gpui_kit_assets::IconName::ChevronLeft, t!("main-back"))
}

/// How the chat list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListMode {
    /// A column of its own width, with an edge to drag.
    Column,
    /// All the room it is given: a page of the stack, or nothing beside it
    /// but the info panel.
    Fill,
}

/// One of the main view's columns, in their order from the left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Column {
    List,
    /// The chat, a room's preview, a space's home, or the placeholder.
    Pane,
    Info,
}

impl Column {
    /// The least room it needs, given the list's width.
    fn width(self, list: f32) -> f32 {
        match self {
            Self::List => list,
            Self::Pane => PANE_MIN,
            Self::Info => PROFILE_WIDTH,
        }
    }
}

/// The columns side by side, the last of them a stack of pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrangement {
    /// Left of the stack, each in a column of its own.
    pub beside: Vec<Column>,
    /// The pages of the last column, the one showing last. Never empty.
    pub stack: Vec<Column>,
}

impl Arrangement {
    pub fn shows(&self, column: Column) -> bool {
        self.beside.contains(&column) || self.stack.last() == Some(&column)
    }

    /// Whether `column` is a page of the stack with another under it, to
    /// go back to.
    pub fn stacked_over(&self, column: Column) -> bool {
        self.stack.iter().position(|shown| *shown == column).is_some_and(|ix| ix > 0)
    }

    pub fn list_mode(&self) -> ListMode {
        let pane_beside = self.beside.first() == Some(&Column::List) && self.has(Column::Pane);
        if pane_beside { ListMode::Column } else { ListMode::Fill }
    }

    fn has(&self, column: Column) -> bool {
        self.beside.contains(&column) || self.stack.contains(&column)
    }
}

/// The columns for `width` (right of the rail) and a list `list` wide.
/// `chat` is whether a chat (or a room's preview) is open, `profile`
/// whether the info panel is.
///
/// The columns that fit stand side by side, from the left; those that
/// don't go into the stack, which needs the room of the widest of them.
/// With no chat open, a placeholder stands in for it only where every
/// column fits.
pub fn arrange(width: f32, list: f32, chat: bool, profile: bool) -> Arrangement {
    let with_placeholder = [Some(Column::List), Some(Column::Pane), profile.then_some(Column::Info)];
    let open = [Some(Column::List), chat.then_some(Column::Pane), profile.then_some(Column::Info)];
    let flat = |columns: [Option<Column>; 3]| columns.into_iter().flatten().collect::<Vec<_>>();
    let need = |columns: &[Column]| columns.iter().map(|column| column.width(list)).sum::<f32>();
    if !chat {
        let all = flat(with_placeholder);
        if need(&all) <= width {
            return split(all, 1);
        }
    }
    let open = flat(open);
    let fits = |stacked: usize| {
        let (beside, stack) = open.split_at(open.len() - stacked);
        need(beside) + stack.iter().map(|column| column.width(list)).fold(0., f32::max) <= width
    };
    let stacked = (1..open.len()).find(|stacked| fits(*stacked)).unwrap_or(open.len());
    split(open, stacked)
}

fn split(mut columns: Vec<Column>, stacked: usize) -> Arrangement {
    let stack = columns.split_off(columns.len() - stacked);
    Arrangement { beside: columns, stack }
}

#[cfg(test)]
mod tests {
    use super::{Arrangement, Column::*, ListMode, arrange};

    const LIST: f32 = 340.;

    #[test]
    fn the_columns_that_fit_stand_side_by_side_and_the_rest_are_stacked() {
        // (width, chat open, info open, beside, stacked, why)
        let cases = [
            (1400., true, true, vec![List, Pane], vec![Info], "a wide window shows every column"),
            (1400., true, false, vec![List], vec![Pane], "a wide window shows the list and the chat"),
            (1400., false, false, vec![List], vec![Pane], "a wide window shows the list and a placeholder"),
            (1400., false, true, vec![List, Pane], vec![Info], "and the placeholder between the list and the info"),
            (600., false, false, vec![], vec![List], "no chat: the list takes the window"),
            (600., true, false, vec![], vec![List, Pane], "a chat goes over the list"),
            (600., true, true, vec![], vec![List, Pane, Info], "and its info over the chat"),
            (900., true, true, vec![List], vec![Pane, Info], "the list stays, the info goes over the chat"),
            (900., false, true, vec![List], vec![Info], "room for the list and the info, no placeholder between"),
            (560., false, true, vec![], vec![List, Info], "no room for the info beside the list: over it"),
        ];
        for (width, chat, profile, beside, stack, why) in cases {
            assert_eq!(arrange(width, LIST, chat, profile), Arrangement { beside, stack }, "{why}");
        }
    }

    #[test]
    fn the_list_is_a_column_only_with_the_chat_beside_it() {
        assert_eq!(arrange(1400., LIST, true, true).list_mode(), ListMode::Column);
        assert_eq!(arrange(900., LIST, true, true).list_mode(), ListMode::Column);
        assert_eq!(arrange(900., LIST, false, true).list_mode(), ListMode::Fill);
        assert_eq!(arrange(600., LIST, true, false).list_mode(), ListMode::Fill);
    }

    #[test]
    fn a_page_with_another_under_it_has_somewhere_to_go_back_to() {
        let narrow = arrange(600., LIST, true, true);
        assert!(narrow.stacked_over(Pane) && narrow.stacked_over(Info) && !narrow.stacked_over(List));
        assert!(narrow.shows(Info) && !narrow.shows(Pane));
        let medium = arrange(900., LIST, true, true);
        assert!(!medium.stacked_over(Pane) && medium.stacked_over(Info));
        assert!(medium.shows(List) && medium.shows(Info) && !medium.shows(Pane));
    }
}
