//! APCA (the Accessible Perceptual Contrast Algorithm, version 0.0.98G-4g,
//! the one proposed for WCAG 3): how readable text of one colour is on a
//! background of another. The result, Lc, runs from about -108 to 106;
//! its sign says the polarity (positive: dark text on a light background)
//! and its size the contrast. Rough floors for text: 90 for long reading,
//! 75 for body text, 60 for other content text, 45 for large or bold
//! text, 30 for text nobody has to read.

use crate::oklch::{self, Color};

const MAIN_TRC: f32 = 2.4;
const NORM_BG: f32 = 0.56;
const NORM_TEXT: f32 = 0.57;
const REV_TEXT: f32 = 0.62;
const REV_BG: f32 = 0.65;
const BLACK_THRESHOLD: f32 = 0.022;
const BLACK_CLAMP: f32 = 1.414;
const SCALE: f32 = 1.14;
const LOW_OFFSET: f32 = 0.027;
const LOW_CLIP: f32 = 0.1;
const DELTA_Y_MIN: f32 = 0.0005;

/// Screen luminance, with the soft clamp APCA puts near black.
fn luminance(color: Color) -> f32 {
    let [r, g, b] = oklch::srgb(color).map(|channel| channel.powf(MAIN_TRC));
    let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175 * b;
    if y > BLACK_THRESHOLD { y } else { y + (BLACK_THRESHOLD - y).powf(BLACK_CLAMP) }
}

/// Lc of `text` on `background`.
pub fn contrast(text: Color, background: Color) -> f32 {
    let (y_text, y_bg) = (luminance(text), luminance(background));
    if (y_bg - y_text).abs() < DELTA_Y_MIN {
        return 0.;
    }
    let lc = if y_bg > y_text {
        let sapc = (y_bg.powf(NORM_BG) - y_text.powf(NORM_TEXT)) * SCALE;
        if sapc < LOW_CLIP { 0. } else { sapc - LOW_OFFSET }
    } else {
        let sapc = (y_bg.powf(REV_BG) - y_text.powf(REV_TEXT)) * SCALE;
        if sapc > -LOW_CLIP { 0. } else { sapc + LOW_OFFSET }
    };
    lc * 100.
}

/// `text`, made lighter or darker (in OkLCH, keeping its hue) just enough
/// to reach `min` Lc on `background`; as far as it goes if it cannot.
pub fn ensure(text: Color, background: Color, min: f32) -> Color {
    adjust(text, background, min, contrast)
}

/// `background`, made lighter or darker just enough for `text` on it to
/// reach `min` Lc: for text that is already white or black.
pub fn ensure_background(background: Color, text: Color, min: f32) -> Color {
    adjust(background, text, min, |background, text| contrast(text, background))
}

/// Move `color`'s lightness away from `other` until `lc(color, other)`
/// reaches `min`, by as little as it takes.
fn adjust(color: Color, other: Color, min: f32, lc: impl Fn(Color, Color) -> f32) -> Color {
    if lc(color, other).abs() >= min {
        return color;
    }
    let lighter = oklch::lightness(color) >= oklch::lightness(other);
    let with = |lightness: f32| oklch::with_lightness(color, lightness);
    let (mut near, mut far) = (oklch::lightness(color), if lighter { 1. } else { 0. });
    if lc(with(far), other).abs() < min {
        return with(far);
    }
    for _ in 0..24 {
        let mid = (near + far) / 2.;
        if lc(with(mid), other).abs() >= min { far = mid } else { near = mid }
    }
    with(far)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oklch::{from_hex, oklch};

    fn lc(text: u32, background: u32) -> f32 {
        contrast(from_hex(text), from_hex(background))
    }

    /// The reference values published with APCA 0.0.98G-4g.
    #[test]
    fn matches_the_reference() {
        for (text, background, expected) in [
            (0x888888, 0xffffff, 63.056),
            (0xffffff, 0x888888, -68.541),
            (0x000000, 0xaaaaaa, 58.146),
            (0xaaaaaa, 0x000000, -56.241),
            (0x112233, 0xddeeff, 91.668),
            (0xddeeff, 0x112233, -93.068),
        ] {
            let got = lc(text, background);
            assert!((got - expected).abs() < 0.05, "{text:06x} on {background:06x}: {got}, expected {expected}");
        }
        assert_eq!(lc(0x777777, 0x777777), 0.);
    }

    #[test]
    fn ensure_moves_away_from_the_background() {
        let grey = oklch(0.6049, 0.0396, 249.75);
        let dark = oklch(0.2430, 0.0240, 248.84);
        let fixed = ensure(grey, dark, 60.);
        assert!(contrast(fixed, dark).abs() >= 60.);
        assert!(oklch::lightness(fixed) > oklch::lightness(grey), "light text on a dark background gets lighter");
        assert_eq!(fixed.components[2], grey.components[2], "the hue stays");
        // Already readable: unchanged.
        assert_eq!(ensure(oklch::WHITE, dark, 60.), oklch::WHITE);
    }
}
