//! The app's building blocks: the pieces every screen is put together
//! from, so that a list row, a section's title or a dialog's buttons look
//! and behave the same wherever they are.
//!
//! - [`text`]: muted lines, captions, errors, section titles, key/value
//!   fields.
//! - [`list`]: [`ListItem`] (leading, title, detail, trailing), rounded
//!   [`group`]s of rows, a radio's circle, a row's chevron.
//! - [`button`]: icon buttons with their tooltip, close and cancel, a
//!   dialog's row of buttons.
//! - [`state`]: loading, waiting, empty and centred placeholders.
//! - [`decor`]: discs, badges, pills, quotes, progress bars, dividers.
//! - [`bar`]: a column's header.
//!
//! Each returns an element the caller can style further (a later style
//! wins), so a view only states what is its own.

pub mod bar;
pub mod button;
pub mod decor;
pub mod list;
pub mod state;
pub mod text;

pub use bar::{banner, header_bar};
pub use button::{buttons, cancel_button, close_button, icon_button};
pub use decor::{badge, divider, icon_disc, pill, progress, quote};
pub use list::{GroupRow, ListItem, chevron, group, radio, value_row};
pub use state::{centered, cover, empty, spinner_row, waiting};
pub use text::{caption, error, field, hero, icon_line, link, muted, note, section_title, titled};
