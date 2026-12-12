//! Pictures for the demo chats, drawn here so no stock photo or real image
//! ends up in them: a landscape, a chart, a colour palette and a logo.

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};

/// A drawn picture, as PNG.
pub(super) struct Picture {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

pub(super) fn all() -> Vec<Picture> {
    vec![
        picture("offsite", 1200, 800, landscape),
        picture("signups", 1200, 700, chart),
        picture("palette", 1200, 640, palette),
        picture("acme-logo", 256, 256, logo),
    ]
}

fn picture(name: &'static str, width: u32, height: u32, draw: fn(u32, u32) -> RgbImage) -> Picture {
    Picture { name: name.to_owned(), width, height, png: png(&draw(width, height).into()) }
}

fn png(image: &DynamicImage) -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, ImageFormat::Png).expect("encoding a PNG in memory");
    png.into_inner()
}

/// The people's photos: AI-generated faces of no real person, from
/// Personified by All SVG Icons (https://allsvgicons.com/personified-free-avatars/),
/// free for demo data. Their license lets us use them but not hand the files
/// out, so they are not in the repository: each is downloaded once, into the
/// demo's cache folder. Someone whose photo can't be had shows initials.
pub(super) async fn faces() -> Vec<Picture> {
    let Some(cache) = dirs::cache_dir().map(|dir| dir.join(crate::store::APP_DIR).join("faces")) else {
        return Vec::new();
    };
    let mut faces = Vec::new();
    for (local, _, id) in super::chats::PEOPLE {
        match face(&cache, id).await {
            Ok(image) => {
                let (width, height) = (image.width(), image.height());
                faces.push(Picture { name: super::chats::face_of(local), width, height, png: png(&image) });
            }
            Err(error) => tracing::warn!("demo: no photo for {local}: {error:#}"),
        }
    }
    faces
}

async fn face(cache: &std::path::Path, id: &str) -> anyhow::Result<DynamicImage> {
    use anyhow::Context as _;
    let path = cache.join(format!("{id}.webp"));
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(_) => {
            let url = format!("https://assets.allsvgicons.com/avatars/256/{id}.webp");
            let bytes = reqwest::get(&url).await?.error_for_status()?.bytes().await?.to_vec();
            std::fs::create_dir_all(cache)?;
            std::fs::write(&path, &bytes)?;
            bytes
        }
    };
    image::load_from_memory_with_format(&bytes, ImageFormat::WebP).context("reading the photo")
}

type Color = [f32; 3];

fn hex(rgb: u32) -> Color {
    [(rgb >> 16) as f32, ((rgb >> 8) & 0xff) as f32, (rgb & 0xff) as f32]
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0., 1.);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn pixel(color: Color) -> Rgb<u8> {
    Rgb(color.map(|c| c.round().clamp(0., 255.) as u8))
}

/// How much of a pixel lies inside a shape `distance` away (negative:
/// inside), antialiased over one pixel.
fn coverage(distance: f32) -> f32 {
    (0.5 - distance).clamp(0., 1.)
}

/// Distance to a rounded rectangle.
fn rounded_rect(x: f32, y: f32, (left, top, right, bottom): (f32, f32, f32, f32), radius: f32) -> f32 {
    let (cx, cy) = ((left + right) / 2., (top + bottom) / 2.);
    let (hw, hh) = ((right - left) / 2. - radius, (bottom - top) / 2. - radius);
    let (dx, dy) = ((x - cx).abs() - hw, (y - cy).abs() - hh);
    let outside = (dx.max(0.).powi(2) + dy.max(0.).powi(2)).sqrt();
    outside + dx.max(dy).min(0.) - radius
}

/// A lake at sunset, between layers of mountains.
fn landscape(width: u32, height: u32) -> RgbImage {
    let (w, h) = (width as f32, height as f32);
    let horizon = h * 0.62;
    let sun = (w * 0.66, h * 0.5, w * 0.06);
    let ridge = |x: f32, layer: usize| {
        let l = layer as f32;
        let base = h * (0.42 + 0.06 * l);
        let wave = (x / w * (5. + l * 1.7) + l * 1.3).sin() * h * 0.05
            + (x / w * (13. + l * 3.1) + l).sin() * h * 0.018
            + (x / w * 29. + l * 2.).sin() * h * 0.006;
        base + wave
    };
    let layers = [hex(0x8a6fa8), hex(0x5f4b86), hex(0x3c315f), hex(0x221d3a)];
    RgbImage::from_fn(width, height, |px, py| {
        let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
        // The lake mirrors the sky, darker.
        let (sy, water) = if y > horizon { (2. * horizon - y, true) } else { (y, false) };
        let t = sy / horizon;
        let mut color = if t < 0.55 {
            mix(hex(0x1d2550), hex(0x7b4f8e), t / 0.55)
        } else {
            mix(hex(0x7b4f8e), hex(0xf6a26b), (t - 0.55) / 0.45)
        };
        let d = ((x - sun.0).powi(2) + (sy - sun.1).powi(2)).sqrt();
        color = mix(color, hex(0xffd59a), (1. - (d - sun.2) / (sun.2 * 3.)).clamp(0., 1.).powi(2) * 0.5);
        color = mix(color, hex(0xffe7b8), coverage(d - sun.2));
        for (layer, tone) in layers.iter().enumerate() {
            let top = ridge(x, layer);
            if sy > top {
                let haze = ((sy - top) / (h * 0.25)).clamp(0., 1.) * 0.25;
                color = mix(*tone, hex(0x150f26), haze);
            }
        }
        if water {
            let ripple = ((y - horizon) * 0.35 + (x * 0.02).sin() * 3.).sin() * 0.04;
            color = mix(color, hex(0x0e1330), 0.35 + ripple);
        }
        pixel(color)
    })
}

/// A rising bar chart on a light card, without text.
fn chart(width: u32, height: u32) -> RgbImage {
    let (w, h) = (width as f32, height as f32);
    let values = [0.12, 0.16, 0.19, 0.25, 0.3, 0.36, 0.45, 0.52, 0.61, 0.7, 0.82, 0.95];
    let (left, right, top, bottom) = (w * 0.08, w * 0.95, h * 0.1, h * 0.88);
    let slot = (right - left) / values.len() as f32;
    RgbImage::from_fn(width, height, |px, py| {
        let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
        let mut color = hex(0xf7f8fc);
        // Grid lines.
        for line in 0..=4 {
            let gy = bottom - (bottom - top) * line as f32 / 4.;
            if (y - gy).abs() < 1. && x > left && x < right {
                color = hex(if line == 0 { 0xc9cddc } else { 0xe4e7f0 });
            }
        }
        for (i, value) in values.iter().enumerate() {
            let bar_left = left + slot * i as f32 + slot * 0.18;
            let bar_right = bar_left + slot * 0.64;
            let bar_top = bottom - (bottom - top) * value;
            let d = rounded_rect(x, y, (bar_left, bar_top, bar_right, bottom + 10.), 10.).max(y - bottom);
            let tone = mix(hex(0x6c8cff), hex(0xa46cff), (bottom - y) / (bottom - top));
            color = mix(color, tone, coverage(d));
        }
        pixel(color)
    })
}

/// Five colour swatches on a light card.
fn palette(width: u32, height: u32) -> RgbImage {
    let (w, h) = (width as f32, height as f32);
    let colors = [0xff6b6b, 0xffb84d, 0x3ecf8e, 0x4dabf7, 0x5c5fe0].map(hex);
    let (margin, gap) = (w * 0.05, w * 0.025);
    let swatch = (w - 2. * margin - gap * (colors.len() - 1) as f32) / colors.len() as f32;
    RgbImage::from_fn(width, height, |px, py| {
        let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
        let mut color = hex(0xfbfbfd);
        for (i, tone) in colors.iter().enumerate() {
            let left = margin + (swatch + gap) * i as f32;
            let d = rounded_rect(x, y, (left, h * 0.12, left + swatch, h * 0.88), 22.);
            // A lighter band at the top of each swatch, like a paint chip.
            let shade = if y < h * 0.3 { mix(*tone, hex(0xffffff), 0.35) } else { *tone };
            color = mix(color, shade, coverage(d));
        }
        pixel(color)
    })
}

/// The Acme space's logo: a white peak on a gradient.
fn logo(width: u32, height: u32) -> RgbImage {
    let (w, h) = (width as f32, height as f32);
    RgbImage::from_fn(width, height, |px, py| {
        let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
        let mut color = mix(hex(0x5c5fe0), hex(0xff6b6b), (x + y) / (w + h));
        // Two peaks: distance to each triangle's sloped sides and base.
        for (cx, top, half, base) in [(0.42, 0.24, 0.26, 0.74), (0.64, 0.42, 0.2, 0.74)] {
            let (cx, top, half, base) = (cx * w, top * h, half * w, base * h);
            let slope = half / (base - top);
            let inside_x = (x - cx).abs() - (y - top) * slope;
            let d = (inside_x / (1. + slope * slope).sqrt()).max(y - base).max(top - y);
            color = mix(color, hex(0xffffff), coverage(d) * 0.95);
        }
        pixel(color)
    })
}
