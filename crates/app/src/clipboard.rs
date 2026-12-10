//! Images on the clipboard, for pasting as attachments.
//!
//! gpui's macOS clipboard reader returns the text form whenever the
//! clipboard has one, and an image only when there is no text at all. An
//! image copied together with its address (Safari's Copy Image) or a path
//! would paste as that text, so on macOS the paste handler asks here first.

#[cfg(any(target_os = "macos", test))]
use gpui::{Image, ImageFormat};

/// The image on the clipboard, unless it holds text to paste instead. Text
/// that is only a link or a file path is taken to name the image.
#[cfg(target_os = "macos")]
pub fn image() -> Option<Image> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

    let pasteboard = NSPasteboard::generalPasteboard();
    let text = pasteboard.stringForType(&NSString::from_str("public.utf8-plain-text"));
    if text.is_some_and(|text| !names_an_image(&text.to_string())) {
        return None;
    }
    for (kind, format) in [
        ("public.png", ImageFormat::Png),
        ("public.jpeg", ImageFormat::Jpeg),
        ("com.compuserve.gif", ImageFormat::Gif),
        ("org.webmproject.webp", ImageFormat::Webp),
        ("public.tiff", ImageFormat::Tiff),
    ] {
        let Some(data) = pasteboard.dataForType(&NSString::from_str(kind)) else { continue };
        return as_sendable(format, data.to_vec());
    }
    None
}

/// Whether text copied along with an image only names it: one line that is
/// a web or file address, or a path.
#[cfg(any(target_os = "macos", test))]
fn names_an_image(text: &str) -> bool {
    let text = text.trim();
    text.is_empty()
        || (!text.contains('\n')
            && (["https://", "http://", "file://", "data:image/"].iter().any(|prefix| text.starts_with(prefix))
                || text.starts_with('/')))
}

/// The image in a format other clients show: TIFF (what Preview and many
/// Mac apps copy) becomes PNG.
#[cfg(any(target_os = "macos", test))]
fn as_sendable(format: ImageFormat, bytes: Vec<u8>) -> Option<Image> {
    if format != ImageFormat::Tiff {
        return Some(Image::from_bytes(format, bytes));
    }
    let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tiff).ok()?;
    let mut png = Vec::new();
    decoded.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
    Some(Image::from_bytes(ImageFormat::Png, png))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_links_and_paths_name_an_image() {
        for text in ["", "  ", "https://example.org/cat.png", "file:///Users/me/cat.png", "/tmp/cat.png"] {
            assert!(names_an_image(text), "{text:?}");
        }
        for text in ["look at this", "https://a.org\nhttps://b.org", "cat.png", "Q3\t1200\t1300"] {
            assert!(!names_an_image(text), "{text:?}");
        }
    }

    #[test]
    fn tiff_becomes_png() {
        let pixels = image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]));
        let mut tiff = Vec::new();
        pixels.write_to(&mut std::io::Cursor::new(&mut tiff), image::ImageFormat::Tiff).unwrap();
        let image = as_sendable(ImageFormat::Tiff, tiff).unwrap();
        assert_eq!(image.format, ImageFormat::Png);
        let back = image::load_from_memory(&image.bytes).unwrap();
        assert_eq!((back.width(), back.height()), (3, 2));
        assert_eq!(as_sendable(ImageFormat::Png, vec![1, 2]).unwrap().bytes, vec![1, 2]);
    }
}
