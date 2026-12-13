//! Colours as OkLCH: lightness (0 to 1), chroma (0 to about 0.37) and hue
//! (degrees). Unlike HSL, equal steps of lightness look equal and changing
//! it keeps the hue and colourfulness, so palettes are defined, and
//! adjusted for contrast, here; gpui gets sRGB at the end.

use color::{OpaqueColor, Srgb};
use gpui::{Hsla, Rgba};

pub type Color = OpaqueColor<color::Oklch>;

pub const fn oklch(lightness: f32, chroma: f32, hue: f32) -> Color {
    Color::new([lightness, chroma, hue])
}

pub const WHITE: Color = oklch(1., 0., 0.);
pub const BLACK: Color = oklch(0., 0., 0.);

pub fn lightness(color: Color) -> f32 {
    color.components[0]
}

/// The same colour at another lightness, with as much of its chroma as
/// sRGB can show there: very light or very dark colours hold less.
pub fn with_lightness(color: Color, lightness: f32) -> Color {
    let [_, chroma, hue] = color.components;
    let lightness = lightness.clamp(0., 1.);
    let at = |chroma: f32| oklch(lightness, chroma, hue);
    if in_srgb(at(chroma)) {
        return at(chroma);
    }
    let (mut inside, mut outside) = (0., chroma);
    for _ in 0..20 {
        let mid = (inside + outside) / 2.;
        if in_srgb(at(mid)) { inside = mid } else { outside = mid }
    }
    at(inside)
}

/// The colour itself, with its chroma cut to what sRGB can show.
pub fn fit(color: Color) -> Color {
    with_lightness(color, lightness(color))
}

fn in_srgb(color: Color) -> bool {
    const EPSILON: f32 = 1e-4;
    color.convert::<Srgb>().components.iter().all(|c| (-EPSILON..=1. + EPSILON).contains(c))
}

/// sRGB components, clipped to the displayable range.
pub fn srgb(color: Color) -> [f32; 3] {
    color.convert::<Srgb>().components.map(|c| c.clamp(0., 1.))
}

pub fn hsla(color: Color) -> Hsla {
    let [r, g, b] = srgb(color);
    Rgba { r, g, b, a: 1. }.into()
}

#[cfg(test)]
pub fn from_hex(hex: u32) -> Color {
    let channel = |shift: u32| ((hex >> shift) & 0xff) as f32 / 255.;
    OpaqueColor::<Srgb>::new([channel(16), channel(8), channel(0)]).convert()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(color: Color) -> u32 {
        let [r, g, b] = srgb(color).map(|c| (c * 255.).round() as u32);
        r << 16 | g << 8 | b
    }

    #[test]
    fn round_trips_through_srgb() {
        assert_eq!(hex(oklch(0.4546, 0.1713, 13.70)), 0x9f1239);
        assert_eq!(hex(from_hex(0x4d8dff)), 0x4d8dff);
        assert_eq!(hex(WHITE), 0xffffff);
        assert_eq!(hex(BLACK), 0x000000);
    }

    #[test]
    fn lightening_keeps_the_hue_and_fits_srgb() {
        let rose = oklch(0.4546, 0.1713, 13.70);
        let light = with_lightness(rose, 0.95);
        assert!(in_srgb(light));
        assert_eq!(light.components[2], rose.components[2]);
        assert!(light.components[1] < rose.components[1], "chroma gives way near white");
        assert_eq!(with_lightness(rose, 0.5).components[1], rose.components[1]);
    }
}
