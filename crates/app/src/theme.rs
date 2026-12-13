//! Colours and sizes. Two palettes, Day and Night. Every colour is defined
//! in OkLCH (see [`oklch`]), and every palette passes through APCA floors, so
//! its text stays readable on the backgrounds it is drawn on.

use std::sync::{
    LazyLock,
    atomic::{AtomicUsize, Ordering},
};

use gpui::Hsla;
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
    /// The selected row; text on it is `on_selected`.
    pub selected: C,
    pub on_selected: C,
    pub bubble_in: C,
    pub bubble_out: C,
    /// A quote or reply preview inside an own message.
    pub inset_out: C,
    pub text: C,
    pub text_muted: C,
    pub text_muted_out: C,
    /// Primary buttons, unread counts, own reactions; text on it is `on_accent`.
    pub accent: C,
    pub accent_hover: C,
    pub accent_active: C,
    pub on_accent: C,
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

impl Palette<Color> {
    /// The text roles and the backgrounds each is drawn on, with the Lc
    /// each must reach. Tests check every palette against this.
    #[cfg(test)]
    pub fn text_pairs(&self) -> Vec<(&'static str, Color, Color, f32)> {
        use floor::*;
        let mut pairs = Vec::new();
        for (name, bg) in [
            ("list", self.list_bg),
            ("chat", self.chat_bg),
            ("panel", self.panel_bg),
            ("incoming bubble", self.bubble_in),
            ("own bubble", self.bubble_out),
            ("hover", self.hover),
            ("pill", self.pill_bg),
        ] {
            pairs.push((leak(format!("text on {name}")), self.text, bg, BODY));
        }
        for (name, bg) in [
            ("list", self.list_bg),
            ("chat", self.chat_bg),
            ("panel", self.panel_bg),
            ("incoming bubble", self.bubble_in),
            ("hover", self.hover),
            ("pill", self.pill_bg),
        ] {
            pairs.push((leak(format!("muted text on {name}")), self.text_muted, bg, CONTENT));
        }
        for (name, bg) in [
            ("list", self.list_bg),
            ("panel", self.panel_bg),
            ("incoming bubble", self.bubble_in),
            ("own bubble", self.bubble_out),
            ("selected row", self.selected),
        ] {
            pairs.push((leak(format!("link on {name}")), self.link, bg, CONTENT));
            pairs.push((leak(format!("danger on {name}")), self.danger, bg, CONTENT));
        }
        pairs.push(("muted text on own bubble", self.text_muted_out, self.bubble_out, CONTENT));
        pairs.push(("text on own quote", self.text, self.inset_out, CONTENT));
        pairs.push(("text on selected row", self.on_selected, self.selected, BODY));
        pairs.push(("muted text on selected row", self.text_muted, self.selected, CONTENT));
        pairs.push(("text on accent", self.on_accent, self.accent, CONTENT));
        pairs.push(("text on badge", self.text, self.badge, CONTENT));
        for &peer in &self.peers {
            pairs.push(("sender name on incoming bubble", peer, self.bubble_in, CONTENT));
        }
        for &(bg, fg) in &self.avatars {
            pairs.push(("avatar initials", fg, bg, LARGE));
        }
        pairs
    }

    /// Raise every text colour that falls short of its floor: text gets
    /// lighter or darker in OkLCH, keeping its hue; where text is already white or
    /// black (on accent, on badges) the background moves instead.
    fn readable(mut self) -> Self {
        use floor::*;
        let backgrounds =
            [self.list_bg, self.chat_bg, self.panel_bg, self.bubble_in, self.bubble_out, self.hover, self.pill_bg];
        for bg in backgrounds {
            self.text = apca::ensure(self.text, bg, BODY);
        }
        for bg in [self.list_bg, self.chat_bg, self.panel_bg, self.bubble_in, self.hover, self.pill_bg, self.selected] {
            self.text_muted = apca::ensure(self.text_muted, bg, CONTENT);
        }
        for bg in [self.list_bg, self.panel_bg, self.bubble_in, self.bubble_out, self.selected] {
            self.link = apca::ensure(self.link, bg, CONTENT);
            self.danger = apca::ensure(self.danger, bg, CONTENT);
        }
        self.text_muted_out = apca::ensure(self.text_muted_out, self.bubble_out, CONTENT);
        self.inset_out = apca::ensure_background(self.inset_out, self.text, CONTENT);
        self.on_selected = apca::ensure(self.on_selected, self.selected, BODY);
        self.accent = apca::ensure_background(self.accent, self.on_accent, CONTENT);
        self.badge = apca::ensure_background(self.badge, self.text, CONTENT);
        let bubble = self.bubble_in;
        for peer in &mut self.peers {
            *peer = apca::ensure(*peer, bubble, CONTENT);
        }
        for (bg, fg) in &mut self.avatars {
            *fg = apca::ensure(*fg, *bg, LARGE);
            // White initials cannot get whiter: darken the colour behind.
            *bg = apca::ensure_background(*bg, *fg, LARGE);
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
            on_selected: h(self.on_selected),
            bubble_in: h(self.bubble_in),
            bubble_out: h(self.bubble_out),
            inset_out: h(self.inset_out),
            text: h(self.text),
            text_muted: h(self.text_muted),
            text_muted_out: h(self.text_muted_out),
            accent: h(self.accent),
            accent_hover: h(self.accent_hover),
            accent_active: h(self.accent_active),
            on_accent: h(self.on_accent),
            link: h(self.link),
            badge: h(self.badge),
            danger: h(self.danger),
            pill_bg: h(self.pill_bg),
            peers: self.peers.iter().copied().map(h).collect(),
            avatars: self.avatars.iter().map(|&(bg, fg)| (h(bg), h(fg))).collect(),
        }
    }
}

#[cfg(test)]
fn leak(text: String) -> &'static str {
    text.leak()
}

/// The avatar colours, the same in every theme: ten hues at one
/// lightness, so no avatar sinks into a dark surface or punches a hole in a
/// light one, each with white initials (Lc 70 and more).
const AVATARS: [(Color, Color); 10] = [
    (oklch(0.58, 0.15, 15.), WHITE),  // ruby
    (oklch(0.58, 0.15, 45.), WHITE),  // topaz
    (oklch(0.58, 0.12, 105.), WHITE), // olive: as vivid as sRGB goes there
    (oklch(0.58, 0.15, 145.), WHITE), // jade
    (oklch(0.58, 0.15, 175.), WHITE), // emerald
    (oklch(0.58, 0.15, 215.), WHITE), // turquoise
    (oklch(0.58, 0.15, 255.), WHITE), // sapphire
    (oklch(0.58, 0.15, 285.), WHITE), // indigo
    (oklch(0.58, 0.15, 315.), WHITE), // amethyst
    (oklch(0.58, 0.15, 345.), WHITE), // rose
];

/// The one accent, the same in both themes: primary buttons, unread counts,
/// own reactions, the voted poll answer. White on it reads at Lc 75.
const ACCENT: Color = oklch(0.58, 0.19, 259.);
const ACCENT_HOVER: Color = oklch(0.64, 0.17, 259.);
const ACCENT_ACTIVE: Color = oklch(0.53, 0.19, 259.);

/// The design tokens that the palette takes, resolved and in OkLCH.
struct Tokens {
    main: Color,      // bg/surface/main
    container: Color, // bg/surface/container
    nested: Color,    // bg/surface/nested
    stroke: Color,    // stroke/primary
    stroke_secondary: Color,
    hover: Color,    // bg/selection/container-hover or bg/action/tertiary
    selected: Color, // a step above hover: stroke/primary on light themes
    on_selected: Color,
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
    let avatars = AVATARS.to_vec();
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
        on_selected: t.on_selected,
        bubble_in: t.container,
        bubble_out: t.bubble_out,
        inset_out: t.inset_out,
        text: t.primary,
        text_muted: t.secondary,
        text_muted_out: t.secondary_out,
        accent: ACCENT,
        accent_hover: ACCENT_HOVER,
        accent_active: ACCENT_ACTIVE,
        on_accent: WHITE,
        link: t.link,
        badge: t.badge,
        danger: t.error,
        pill_bg: t.nested,
        // Names take their avatar's hue, at one lightness per theme, so
        // they differ by hue alone and none reads as plain text.
        peers: avatars
            .iter()
            .map(|&(bg, _)| {
                let [_, _, hue] = bg.components;
                let (lightness, vivid) = t.names;
                oklch::with_lightness(oklch(lightness, vivid, hue), lightness)
            })
            .collect(),
        avatars,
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
            on_selected: oklch(0.9674, 0.0013, 286.38),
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
            on_selected: oklch(0.1546, 0.0066, 270.96),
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
pub fn on_selected() -> Hsla {
    palette().on_selected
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
pub fn accent() -> Hsla {
    palette().accent
}
pub fn on_accent() -> Hsla {
    palette().on_accent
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

/// Switch to a theme: the views' palette and gpui-component's widgets
/// (buttons, inputs, menus, switches), then redraw. Called again when the
/// system appearance changes, for the System choice.
pub fn apply(choice: ThemeChoice, cx: &mut gpui::App) {
    use gpui_component::{Theme, ThemeMode};
    ACTIVE.store(Look::of(choice, cx) as usize, Ordering::Relaxed);
    let p = palette();
    // The library's own light or dark defaults for whatever is not set here.
    Theme::change(if p.dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    Theme::update(cx, |theme| {
        theme.primary = p.accent;
        theme.primary_hover = p.accent_hover;
        theme.primary_active = p.accent_active;
        theme.primary_foreground = p.on_accent;
        theme.button_primary = p.accent;
        theme.button_primary_hover = p.accent_hover;
        theme.button_primary_active = p.accent_active;
        theme.button_primary_foreground = p.on_accent;
        theme.ring = p.accent;
        theme.background = p.list_bg;
        theme.foreground = p.text;
        theme.muted = p.hover;
        theme.muted_foreground = p.text_muted;
        theme.border = p.border;
        theme.input = p.border;
        theme.selection = p.accent.opacity(0.4);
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
        theme.list_active_border = p.accent;
        theme.danger = p.danger;
        theme.link = p.link;
        theme.title_bar = p.rail_bg;
        theme.title_bar_border = p.divider;
        theme.switch = p.badge;
        theme.switch_thumb = p.on_accent;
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

    /// The floors adjust only what falls short: the palette's text
    /// colours that already read well stay exactly as designed.
    #[test]
    fn readable_colours_stay_as_designed() {
        let day = defined(Look::Day);
        assert_eq!(day.text, oklch(0.1546, 0.0066, 270.96));
        assert_eq!(day.text_muted, oklch(0.4710, 0.0119, 267.26));
        assert_eq!(day.chat_bg, oklch(0.955, 0.004, 275.));
        let night = defined(Look::Night);
        assert_eq!(night.text_muted, oklch(0.80, 0.012, 271.));
        assert_eq!(night.link, oklch(0.81, 0.11, 255.));
    }

    /// Every sender name has a colour of its own: none so grey it reads as
    /// the message's text, no two of one hue.
    #[test]
    fn sender_names_are_coloured() {
        for look in Look::ALL {
            let peers = &defined(look).peers;
            for peer in peers {
                let [_, chroma, _] = peer.components;
                assert!(chroma > 0.08, "{}: a grey name, chroma {chroma}", look.name());
            }
            for (i, a) in peers.iter().enumerate() {
                for b in &peers[i + 1..] {
                    let gap = (a.components[2] - b.components[2]).rem_euclid(360.);
                    assert!(gap.min(360. - gap) > 20., "{}: two names of one hue", look.name());
                }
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
