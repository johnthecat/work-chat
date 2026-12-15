//! Colours and sizes. Two palettes, Day and Night. Every colour is defined
//! in OkLCH (see [`oklch`]), and every palette passes through APCA floors, so
//! its text stays readable on the backgrounds it is drawn on.

use std::sync::{
    LazyLock,
    atomic::{AtomicUsize, Ordering},
};

use gpui::{Hsla, Styled as _};
use work_chat_core::settings::ThemeChoice;

use crate::{
    apca,
    oklch::{self, Color, WHITE, oklch},
};

/// One theme's colour for every role the views draw with: defined as
/// OkLCH [`Color`]s, drawn as gpui's `Hsla`.
#[derive(Clone, Debug)]
pub struct Palette<C = Hsla> {
    pub dark: bool,
    pub rail_bg: C,
    pub list_bg: C,
    pub chat_bg: C,
    pub panel_bg: C,
    pub divider: C,
    /// Input and widget borders.
    pub border: C,
    pub hover: C,
    /// The selected row: a shade the list's text colours all read on.
    pub selected: C,
    pub bubble_in: C,
    pub bubble_out: C,
    /// A quote or reply preview inside an own message.
    pub inset_out: C,
    pub text: C,
    pub text_muted: C,
    pub text_muted_out: C,
    pub link: C,
    /// A muted chat's unread count.
    pub badge: C,
    pub danger: C,
    pub pill_bg: C,
    /// Sender names, picked by user ID.
    pub peers: Vec<C>,
    /// Avatar backgrounds and their initials, picked by ID.
    pub avatars: Vec<(C, C)>,
}

/// Minimum Lc (see [`apca`]) for each kind of text.
pub mod floor {
    /// Message and other body text.
    pub const BODY: f32 = 75.;
    /// Secondary text: previews, times, descriptions, links, names.
    pub const CONTENT: f32 = 60.;
    /// Large initials in avatars.
    pub const LARGE: f32 = 45.;
}

/// A colour of the palette, by role.
#[derive(Clone, Copy, Debug)]
enum Role {
    ListBg,
    ChatBg,
    PanelBg,
    BubbleIn,
    BubbleOut,
    InsetOut,
    Hover,
    Selected,
    PillBg,
    Badge,
    Text,
    TextMuted,
    TextMutedOut,
    Link,
    Danger,
    Peer(usize),
    Avatar(usize),
    Initials(usize),
}

impl Role {
    /// What the contrast tests call it.
    #[cfg(test)]
    fn name(self) -> &'static str {
        match self {
            Self::ListBg => "list",
            Self::ChatBg => "chat",
            Self::PanelBg => "panel",
            Self::BubbleIn => "incoming bubble",
            Self::BubbleOut => "own bubble",
            Self::InsetOut => "own quote",
            Self::Hover => "hover",
            Self::Selected => "selected row",
            Self::PillBg => "pill",
            Self::Badge => "badge",
            Self::Text => "text",
            Self::TextMuted | Self::TextMutedOut => "muted text",
            Self::Link => "link",
            Self::Danger => "danger",
            Self::Peer(_) => "sender name",
            Self::Avatar(_) => "avatar",
            Self::Initials(_) => "initials",
        }
    }
}

/// Which colour of a pair moves when the pair falls short of its floor.
#[derive(Clone, Copy, Debug)]
enum Moves {
    /// The text, lighter or darker, keeping its hue.
    Text,
    /// The background: for text that is already white or black.
    Background,
}

/// Text and a background it is drawn on, with the Lc it must reach.
#[derive(Clone, Copy, Debug)]
struct Pair {
    text: Role,
    background: Role,
    floor: f32,
    moves: Moves,
}

impl Palette<Color> {
    /// Every text role and the backgrounds it is drawn on: the one table
    /// `readable` raises colours by and the tests check palettes against.
    fn pairs(&self) -> Vec<Pair> {
        use {Role::*, floor::*};
        let mut pairs = Vec::new();
        let mut add = |text: Role, backgrounds: &[Role], floor: f32, moves: Moves| {
            pairs.extend(backgrounds.iter().map(|&background| Pair { text, background, floor, moves }));
        };
        add(Text, &[ListBg, ChatBg, PanelBg, BubbleIn, BubbleOut, Hover, PillBg, Selected], BODY, Moves::Text);
        add(TextMuted, &[ListBg, ChatBg, PanelBg, BubbleIn, Hover, PillBg, Selected], CONTENT, Moves::Text);
        add(Link, &[ListBg, PanelBg, BubbleIn, BubbleOut, Selected], CONTENT, Moves::Text);
        add(Danger, &[ListBg, PanelBg, BubbleIn, BubbleOut, Selected], CONTENT, Moves::Text);
        add(TextMutedOut, &[BubbleOut], CONTENT, Moves::Text);
        for i in 0..self.peers.len() {
            add(Peer(i), &[BubbleIn], CONTENT, Moves::Text);
        }
        // Text already at white or black: the colour behind moves.
        add(Text, &[InsetOut, Badge], CONTENT, Moves::Background);
        for i in 0..self.avatars.len() {
            add(Initials(i), &[Avatar(i)], LARGE, Moves::Background);
        }
        pairs
    }

    fn color(&mut self, role: Role) -> &mut Color {
        match role {
            Role::ListBg => &mut self.list_bg,
            Role::ChatBg => &mut self.chat_bg,
            Role::PanelBg => &mut self.panel_bg,
            Role::BubbleIn => &mut self.bubble_in,
            Role::BubbleOut => &mut self.bubble_out,
            Role::InsetOut => &mut self.inset_out,
            Role::Hover => &mut self.hover,
            Role::Selected => &mut self.selected,
            Role::PillBg => &mut self.pill_bg,
            Role::Badge => &mut self.badge,
            Role::Text => &mut self.text,
            Role::TextMuted => &mut self.text_muted,
            Role::TextMutedOut => &mut self.text_muted_out,
            Role::Link => &mut self.link,
            Role::Danger => &mut self.danger,
            Role::Peer(i) => &mut self.peers[i],
            Role::Avatar(i) => &mut self.avatars[i].0,
            Role::Initials(i) => &mut self.avatars[i].1,
        }
    }

    /// Each pair's name, text, background and floor, for the tests.
    #[cfg(test)]
    pub fn text_pairs(&self) -> Vec<(String, Color, Color, f32)> {
        let mut palette = self.clone();
        self.pairs()
            .into_iter()
            .map(|pair| {
                let name = format!("{} on {}", pair.text.name(), pair.background.name());
                (name, *palette.color(pair.text), *palette.color(pair.background), pair.floor)
            })
            .collect()
    }

    /// Raise every pair that falls short of its floor, moving the colour
    /// the pair says. Text pairs come first, so a background that moves
    /// does so against the text's final colour.
    fn readable(mut self) -> Self {
        for pair in self.pairs() {
            let (text, background) = (*self.color(pair.text), *self.color(pair.background));
            match pair.moves {
                Moves::Text => *self.color(pair.text) = apca::ensure(text, background, pair.floor),
                Moves::Background => {
                    *self.color(pair.background) = apca::ensure_background(background, text, pair.floor);
                }
            }
        }
        self
    }

    /// The palette as gpui draws it.
    fn to_hsla(&self) -> Palette {
        let h = oklch::hsla;
        Palette {
            dark: self.dark,
            rail_bg: h(self.rail_bg),
            list_bg: h(self.list_bg),
            chat_bg: h(self.chat_bg),
            panel_bg: h(self.panel_bg),
            divider: h(self.divider),
            border: h(self.border),
            hover: h(self.hover),
            selected: h(self.selected),
            bubble_in: h(self.bubble_in),
            bubble_out: h(self.bubble_out),
            inset_out: h(self.inset_out),
            text: h(self.text),
            text_muted: h(self.text_muted),
            text_muted_out: h(self.text_muted_out),
            link: h(self.link),
            badge: h(self.badge),
            danger: h(self.danger),
            pill_bg: h(self.pill_bg),
            peers: self.peers.iter().copied().map(h).collect(),
            avatars: self.avatars.iter().map(|&(bg, fg)| (h(bg), h(fg))).collect(),
        }
    }
}

/// The avatar colours, the same in every theme: ten hues at one
/// lightness, so no avatar sinks into a dark surface or punches a hole in a
/// light one, each with white initials (Lc 70 and more). The hues, from
/// ruby round to rose; olive holds less chroma than sRGB has there, and
/// gets what there is.
const AVATAR_HUES: [f32; 10] = [15., 45., 105., 145., 175., 215., 255., 285., 315., 345.];

/// The one accent, the same in both themes: primary buttons, unread counts,
/// own reactions, the voted poll answer. White on it passes WCAG AA for
/// small text in every state (4.8:1 at rest, 5.7:1 hovered, 6.7:1 pressed),
/// so hover and press darken it rather than lighten it.
const ACCENT: Color = oklch(0.56, 0.19, 259.);
const ACCENT_HOVER: Color = oklch(0.52, 0.19, 259.);
const ACCENT_ACTIVE: Color = oklch(0.48, 0.18, 259.);
const ON_ACCENT: Color = WHITE;

/// The design tokens that the palette takes, resolved and in OkLCH.
struct Tokens {
    main: Color,      // bg/surface/main
    container: Color, // bg/surface/container
    nested: Color,    // bg/surface/nested
    stroke: Color,    // stroke/primary
    stroke_secondary: Color,
    hover: Color,    // bg/selection/container-hover or bg/action/tertiary
    selected: Color, // a step above hover: stroke/primary on light themes
    /// Own messages: a tint of the accent.
    bubble_out: Color,
    inset_out: Color,
    primary: Color,   // fg/primary
    secondary: Color, // fg/secondary
    /// Times and ticks on own messages.
    secondary_out: Color,
    link: Color,  // fg/link
    badge: Color, // bg/action/secondary
    error: Color, // fg/error
    /// Sender names' lightness and chroma; the hue is their avatar's.
    names: (f32, f32),
}

fn design_system(dark: bool, t: Tokens) -> Palette<Color> {
    Palette {
        dark,
        rail_bg: t.main,
        list_bg: t.container,
        chat_bg: t.main,
        panel_bg: t.container,
        divider: t.stroke,
        border: t.stroke_secondary,
        hover: t.hover,
        selected: t.selected,
        bubble_in: t.container,
        bubble_out: t.bubble_out,
        inset_out: t.inset_out,
        text: t.primary,
        text_muted: t.secondary,
        text_muted_out: t.secondary_out,
        link: t.link,
        badge: t.badge,
        danger: t.error,
        pill_bg: t.nested,
        // Names take their avatar's hue, at one lightness per theme, so
        // they differ by hue alone and none reads as plain text.
        peers: AVATAR_HUES.iter().map(|&hue| oklch::fit(oklch(t.names.0, t.names.1, hue))).collect(),
        avatars: AVATAR_HUES.iter().map(|&hue| (oklch::fit(oklch(0.58, 0.15, hue)), WHITE)).collect(),
    }
}

/// The dark palette. Secondary text, links and warnings are designed above
/// their floors (Lc 60) rather than raised to them.
fn night() -> Palette<Color> {
    design_system(
        true,
        Tokens {
            main: oklch(0.16, 0.007, 271.),
            container: oklch(0.2232, 0.0098, 276.61),
            nested: oklch(0.2645, 0.0098, 268.31),
            stroke: oklch(0.2645, 0.0098, 268.31),
            stroke_secondary: oklch(0.3798, 0.0122, 273.09),
            hover: oklch(0.2645, 0.0098, 268.31),
            selected: oklch(0.33, 0.012, 273.),
            bubble_out: oklch(0.31, 0.055, 262.),
            inset_out: oklch(0.39, 0.07, 262.),
            primary: oklch(0.9674, 0.0013, 286.38),
            secondary: oklch(0.80, 0.012, 271.),
            secondary_out: oklch(0.85, 0.035, 262.),
            link: oklch(0.81, 0.11, 255.),
            badge: oklch(0.3798, 0.0122, 273.09),
            error: oklch(0.82, 0.12, 22.),
            names: (0.82, 0.11),
        },
    )
}

/// The light palette. The chat is a step darker than its bubbles, so they
/// have an edge.
fn day() -> Palette<Color> {
    design_system(
        false,
        Tokens {
            main: oklch(0.955, 0.004, 275.),
            container: WHITE,
            nested: WHITE,
            stroke: oklch(0.915, 0.007, 277.),
            stroke_secondary: oklch(0.86, 0.008, 278.),
            hover: oklch(0.965, 0.002, 286.),
            selected: oklch(0.915, 0.007, 277.),
            bubble_out: oklch(0.925, 0.04, 258.),
            inset_out: oklch(0.875, 0.055, 258.),
            primary: oklch(0.1546, 0.0066, 270.96),
            secondary: oklch(0.4710, 0.0119, 267.26),
            secondary_out: oklch(0.44, 0.05, 258.),
            link: oklch(0.49, 0.19, 260.),
            badge: oklch(0.86, 0.008, 278.),
            error: oklch(0.51, 0.19, 25.),
            names: (0.53, 0.15),
        },
    )
}

/// The two palettes. The theme choice picks one, or follows the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Day = 0,
    Night = 1,
}

impl Look {
    pub const ALL: [Self; 2] = [Self::Day, Self::Night];

    /// The look a choice means now: System follows the OS appearance.
    pub fn of(choice: ThemeChoice, cx: &gpui::App) -> Self {
        use gpui::WindowAppearance::{Dark, VibrantDark};
        match choice {
            ThemeChoice::Day => Self::Day,
            ThemeChoice::Night => Self::Night,
            ThemeChoice::System => match cx.window_appearance() {
                Dark | VibrantDark => Self::Night,
                _ => Self::Day,
            },
        }
    }

    #[cfg(test)]
    fn name(self) -> &'static str {
        match self {
            Self::Day => "Day",
            Self::Night => "Night",
        }
    }
}

/// A palette before the APCA floors.
fn raw(look: Look) -> Palette<Color> {
    match look {
        Look::Day => day(),
        Look::Night => night(),
    }
}

/// Both palettes, readable, as defined (OkLCH) and as drawn.
static PALETTES: LazyLock<[(Palette<Color>, Palette); 2]> = LazyLock::new(|| {
    Look::ALL.map(|look| {
        let palette = raw(look).readable();
        let drawn = palette.to_hsla();
        (palette, drawn)
    })
});

static ACTIVE: AtomicUsize = AtomicUsize::new(Look::Night as usize);

/// A palette, readable.
pub fn palette_of(look: Look) -> &'static Palette {
    &PALETTES[look as usize].1
}

/// A palette as defined, in OkLCH.
#[cfg(test)]
fn defined(look: Look) -> &'static Palette<Color> {
    &PALETTES[look as usize].0
}

/// The palette in use.
pub fn palette() -> &'static Palette {
    &PALETTES[ACTIVE.load(Ordering::Relaxed)].1
}

pub fn rail_bg() -> Hsla {
    palette().rail_bg
}
pub fn list_bg() -> Hsla {
    palette().list_bg
}
pub fn chat_bg() -> Hsla {
    palette().chat_bg
}
pub fn panel_bg() -> Hsla {
    palette().panel_bg
}
pub fn divider() -> Hsla {
    palette().divider
}
pub fn hover() -> Hsla {
    palette().hover
}
pub fn selected() -> Hsla {
    palette().selected
}
pub fn bubble_in() -> Hsla {
    palette().bubble_in
}
pub fn bubble_out() -> Hsla {
    palette().bubble_out
}
pub fn inset_out() -> Hsla {
    palette().inset_out
}
pub fn text() -> Hsla {
    palette().text
}
pub fn text_muted() -> Hsla {
    palette().text_muted
}
pub fn text_muted_out() -> Hsla {
    palette().text_muted_out
}
/// Primary buttons, unread counts, own reactions: the same in both themes.
pub fn accent() -> Hsla {
    oklch::hsla(ACCENT)
}
pub fn on_accent() -> Hsla {
    oklch::hsla(ON_ACCENT)
}
pub fn link() -> Hsla {
    palette().link
}
pub fn badge() -> Hsla {
    palette().badge
}
pub fn danger() -> Hsla {
    palette().danger
}
pub fn pill_bg() -> Hsla {
    palette().pill_bg
}

fn pick(id: &str, count: usize) -> usize {
    let hash = id.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    hash as usize % count
}

/// A sender's name colour, picked by user ID.
pub fn peer_color(id: &str) -> Hsla {
    let peers = &palette().peers;
    peers[pick(id, peers.len())]
}

/// An avatar's background and initials colour, picked by ID.
pub fn avatar_colors(id: &str) -> (Hsla, Hsla) {
    let avatars = &palette().avatars;
    avatars[pick(id, avatars.len())]
}

/// Colours that stay the same in every theme.
pub fn white() -> Hsla {
    oklch::hsla(WHITE)
}
pub fn black() -> Hsla {
    oklch::hsla(oklch::BLACK)
}
/// Success marks (fg/success), readable on either polarity.
pub fn success() -> Hsla {
    oklch::hsla(if palette().dark { oklch(0.7227, 0.1920, 149.58) } else { oklch(0.6271, 0.1699, 149.21) })
}
/// The dimming behind dialogs.
pub fn scrim() -> Hsla {
    black().opacity(0.6)
}

/// The type scale: every text in the app is drawn in one of these sizes.
/// Text that sets none is [`font::BODY`], the window's default (see
/// [`TextScale`] for the roles).
pub mod font {
    use gpui::{Pixels, px};

    pub const CAPTION: Pixels = px(12.);
    pub const SMALL: Pixels = px(13.);
    pub const BODY: Pixels = px(14.);
    pub const TITLE: Pixels = px(16.);
    pub const HEADING: Pixels = px(20.);
    pub const DISPLAY: Pixels = px(24.);
    /// An emoji standing for itself: a reaction to pick.
    pub const EMOJI: Pixels = px(22.);
    /// An emoji to compare by eye: the verification emoji.
    pub const EMOJI_LARGE: Pixels = px(34.);
}

/// The type scale's sizes by role. gpui's own `text_xs`, `text_sm`… are
/// not used: they follow the rem size, which also sizes the spacing.
pub trait TextScale: gpui::Styled + Sized {
    /// Timestamps, counters, badges, the rail's labels.
    fn text_caption(self) -> Self {
        self.text_size(font::CAPTION)
    }
    /// What explains or qualifies the main text: previews, details, hints,
    /// field labels, errors under a field.
    fn text_small(self) -> Self {
        self.text_size(font::SMALL)
    }
    /// Names, messages, values: the default, set on the window.
    fn text_body(self) -> Self {
        self.text_size(font::BODY)
    }
    /// A dialog's or card's title.
    fn text_title(self) -> Self {
        self.text_size(font::TITLE)
    }
    /// A person's or room's name over their info.
    fn text_heading(self) -> Self {
        self.text_size(font::HEADING)
    }
    /// A whole screen's title: sign-in, a space's or room preview's name.
    fn text_display(self) -> Self {
        self.text_size(font::DISPLAY)
    }
}

impl<T: gpui::Styled> TextScale for T {}

/// A dialog's or floating panel's card: rounded, raised, on the panel colour.
pub fn card<E: gpui::Styled>(element: E) -> E {
    element.rounded_xl().bg(panel_bg()).border_1().border_color(divider()).shadow_lg()
}

/// A bar across the top of a pane (a header, a banner): on the panel
/// colour, with a divider below.
pub fn top_bar<E: gpui::Styled>(element: E) -> E {
    element.bg(panel_bg()).border_b_1().border_color(divider())
}

/// A bar across the foot of a pane (the composer): on the panel colour,
/// with a divider above.
pub fn bottom_bar<E: gpui::Styled>(element: E) -> E {
    element.bg(panel_bg()).border_t_1().border_color(divider())
}

/// A field that searches or filters a list: filled rather than framed,
/// so it reads apart from the form fields around it, with the search icon
/// and a button that clears it.
pub fn search_field(input: gpui_component::input::Input) -> gpui_component::input::Input {
    input.prefix(gpui_component::IconName::Search).cleanable(true).bordered(false).bg(hover())
}

/// A row of a list one row of which is chosen: the selected shade on that
/// row, the hover shade under the pointer on the others. The selected row
/// takes no accent, which is for actions.
pub fn selectable<E: gpui::Styled + gpui::InteractiveElement>(selected: bool) -> impl FnOnce(E) -> E {
    move |row| if selected { row.bg(palette().selected) } else { row.hover(|style| style.bg(hover())) }
}

/// Switch to a theme: the views' palette and gpui-component's widgets
/// (buttons, inputs, menus, switches), then redraw. Called again when the
/// system appearance changes, for the System choice.
pub fn apply(choice: ThemeChoice, cx: &mut gpui::App) {
    use gpui_component::{Theme, ThemeMode};
    ACTIVE.store(Look::of(choice, cx) as usize, Ordering::Relaxed);
    let (p, accent, on_accent) = (palette(), accent(), on_accent());
    let (accent_hover, accent_active) = (oklch::hsla(ACCENT_HOVER), oklch::hsla(ACCENT_ACTIVE));
    // The library's own light or dark defaults for whatever is not set here.
    Theme::change(if p.dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    Theme::update(cx, |theme| {
        // A menu rounds its box by this and its rows by at most 8px, 4px in:
        // 12px keeps the two corners concentric. Buttons and inputs round
        // by it too.
        theme.radius = gpui::px(12.);
        theme.primary = accent;
        theme.primary_hover = accent_hover;
        theme.primary_active = accent_active;
        theme.primary_foreground = on_accent;
        theme.button_primary = accent;
        theme.button_primary_hover = accent_hover;
        theme.button_primary_active = accent_active;
        theme.button_primary_foreground = on_accent;
        theme.ring = accent;
        theme.background = p.list_bg;
        theme.foreground = p.text;
        theme.muted = p.hover;
        theme.muted_foreground = p.text_muted;
        theme.border = p.border;
        theme.input = p.border;
        theme.selection = accent.opacity(0.4);
        theme.caret = p.text;
        theme.popover = p.panel_bg;
        theme.popover_foreground = p.text;
        theme.accent = p.hover;
        theme.accent_foreground = p.text;
        theme.secondary = p.hover;
        theme.secondary_hover = p.badge;
        theme.secondary_foreground = p.text;
        theme.colors.list = p.panel_bg;
        theme.list_hover = p.hover;
        theme.list_active = p.hover;
        theme.list_active_border = accent;
        theme.danger = p.danger;
        theme.link = p.link;
        theme.title_bar = p.rail_bg;
        theme.title_bar_border = p.divider;
        theme.switch = p.badge;
        theme.switch_thumb = on_accent;
    });
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every text colour in every theme reaches its APCA floor on every
    /// background it is drawn on.
    #[test]
    fn every_theme_is_readable() {
        let mut failures = Vec::new();
        for look in Look::ALL {
            for (what, fg, bg, min) in defined(look).text_pairs() {
                let lc = apca::contrast(fg, bg);
                if lc.abs() + 0.01 < min {
                    failures.push(format!("{}: {what}: Lc {lc:.1} < {min}", look.name()));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// Text takes its size from the type scale: no view uses gpui's sizes,
    /// which follow the rem size, or a size of its own.
    #[test]
    fn text_sizes_come_from_the_scale() {
        fn sources(dir: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, files);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    files.push(path);
                }
            }
        }
        let mut files = Vec::new();
        sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        assert!(files.len() > 10);
        let banned =
            ["xs", "sm", "base", "lg", "xl", "2xl", "3xl", "4xl", "5xl", "6xl"].map(|size| format!(".text_{size}()"));
        let mut found = Vec::new();
        for file in files.iter().filter(|file| !file.ends_with("theme.rs")) {
            let source = std::fs::read_to_string(file).unwrap();
            for (ix, line) in source.lines().enumerate() {
                if banned.iter().any(|size| line.contains(size.as_str())) || line.contains(".text_size(px(") {
                    found.push(format!("{}:{}: {}", file.display(), ix + 1, line.trim()));
                }
            }
        }
        assert!(found.is_empty(), "use theme::TextScale:\n{}", found.join("\n"));
    }

    /// Both palettes are designed to their floors: the safety net in
    /// `readable` moves no colour of theirs.
    #[test]
    fn colours_stay_as_designed() {
        for look in Look::ALL {
            for ((what, fg0, bg0, _), (_, fg, bg, _)) in
                raw(look).text_pairs().into_iter().zip(defined(look).text_pairs())
            {
                assert_eq!((fg, bg), (fg0, bg0), "{}: {what} was raised to its floor", look.name());
            }
        }
    }

    /// Text on the accent reads in each of its states.
    #[test]
    fn text_reads_on_the_accent() {
        for (state, accent) in [("rest", ACCENT), ("hover", ACCENT_HOVER), ("pressed", ACCENT_ACTIVE)] {
            let lc = apca::contrast(ON_ACCENT, accent).abs();
            assert!(lc >= floor::CONTENT, "{state}: Lc {lc:.1} < {}", floor::CONTENT);
        }
    }

    /// WCAG 2's contrast ratio of two colours (1 to 21).
    fn wcag_ratio(a: Color, b: Color) -> f32 {
        let luminance = |color: Color| {
            let linear = |c: f32| if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
            let [r, g, b] = oklch::srgb(color);
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        };
        let (light, dark) = (luminance(a).max(luminance(b)), luminance(a).min(luminance(b)));
        (light + 0.05) / (dark + 0.05)
    }

    /// The same, by WCAG 2.x's measure: small white text on the accent
    /// (unread counts, primary buttons) passes AA, 4.5:1, in every state.
    #[test]
    fn text_on_the_accent_passes_wcag_aa() {
        for (state, accent) in [("rest", ACCENT), ("hover", ACCENT_HOVER), ("pressed", ACCENT_ACTIVE)] {
            let ratio = wcag_ratio(ON_ACCENT, accent);
            assert!(ratio >= 4.5, "{state}: {ratio:.2}:1");
        }
    }

    /// No sender name is so grey it reads as the message's text.
    #[test]
    fn sender_names_are_coloured() {
        for look in Look::ALL {
            for peer in &defined(look).peers {
                let [_, chroma, _] = peer.components;
                assert!(chroma > 0.08, "{}: a grey name, chroma {chroma}", look.name());
            }
        }
    }

    /// The table behind the floors, for tuning: `cargo test -p work-chat
    /// contrast_table -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn contrast_table() {
        for look in Look::ALL {
            println!("{}", look.name());
            let (raw, readable) = (raw(look), defined(look));
            for ((what, fg0, bg0, min), (_, fg, bg, _)) in raw.text_pairs().into_iter().zip(readable.text_pairs()) {
                let (before, after) = (apca::contrast(fg0, bg0), apca::contrast(fg, bg));
                let mark = if (before - after).abs() > 0.05 { "  adjusted" } else { "" };
                println!("  {what:<34} floor {min:>3}  Lc {before:>6.1} -> {after:>6.1}{mark}");
            }
        }
    }
}
