//! Pictures and files on the clipboard: reading an image to paste as an
//! attachment, and putting pictures and files there to paste elsewhere.
//!
//! gpui's macOS clipboard reader returns the text form whenever the
//! clipboard has one, and an image only when there is no text at all. An
//! image copied together with its address (Safari's Copy Image) or a path
//! would paste as that text, so on macOS the paste handler asks here first.
//!
//! gpui writes pictures on macOS and Windows but only text on Linux, and
//! files nowhere; the writing side fills those gaps each system's way.

use std::path::Path;

use anyhow::{Context as _, Result};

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

/// Put a picture on the clipboard, as pasted into a document or another
/// chat. `false` when its format can't go there as a picture (HEIC, say):
/// copy it as a file instead.
pub fn copy_image(bytes: Vec<u8>, mimetype: &str, cx: &mut gpui::App) -> Result<bool> {
    let Some(format) = gpui::ImageFormat::from_mime_type(mimetype) else { return Ok(false) };
    #[cfg(target_os = "linux")]
    {
        let _ = (cx, format);
        linux::copy(mimetype, bytes)?;
    }
    #[cfg(not(target_os = "linux"))]
    cx.write_to_clipboard(gpui::ClipboardItem::new_image(&gpui::Image::from_bytes(format, bytes)));
    Ok(true)
}

/// Put a file on the clipboard, as the file manager copies one: pasted into
/// a folder it is copied there, and apps that take files attach it.
pub fn copy_file(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    return mac::copy_file(path);
    #[cfg(windows)]
    return win::copy_file(path);
    #[cfg(target_os = "linux")]
    {
        let url = url::Url::from_file_path(path).map_err(|()| anyhow::anyhow!("not a full path"))?;
        // Files as GNOME's and KDE's file managers copy them.
        linux::copy("text/uri-list", format!("{url}\r\n").into_bytes())
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::Path;

    use anyhow::{Result, ensure};

    pub fn copy_file(path: &Path) -> Result<()> {
        use objc2::runtime::ProtocolObject;
        use objc2_app_kit::{NSPasteboard, NSPasteboardWriting};
        use objc2_foundation::{NSArray, NSString, NSURL};

        let path = path.to_str().ok_or_else(|| anyhow::anyhow!("the file's path isn't text"))?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let objects: objc2::rc::Retained<NSArray<ProtocolObject<dyn NSPasteboardWriting>>> =
            NSArray::from_retained_slice(&[ProtocolObject::from_retained(url)]);
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        ensure!(pasteboard.writeObjects(&objects), "the clipboard refused the file");
        Ok(())
    }
}

#[cfg(windows)]
mod win {
    use std::{os::windows::ffi::OsStrExt as _, path::Path};

    use anyhow::{Context as _, Result};
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::CF_HDROP,
        },
        UI::Shell::DROPFILES,
    };

    /// As Explorer copies a file: a `CF_HDROP` list of one path.
    pub fn copy_file(path: &Path) -> Result<()> {
        // The path in UTF-16, ended by a NUL, and the list by another.
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
        let header = size_of::<DROPFILES>();
        let size = header + wide.len() * size_of::<u16>();
        // SAFETY: the memory is `size` bytes, written within those bounds
        // while locked; once the clipboard takes it, the system owns it.
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, size).context("allocating for the clipboard")?;
            let start = GlobalLock(memory).cast::<u8>();
            if start.is_null() {
                GlobalFree(Some(memory)).ok();
                anyhow::bail!("could not lock the clipboard's memory");
            }
            let files = DROPFILES { pFiles: header as u32, fWide: true.into(), ..Default::default() };
            start.cast::<DROPFILES>().write_unaligned(files);
            std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), start.add(header), wide.len() * 2);
            // Fails "with no error" once unlocked, which is the success.
            GlobalUnlock(memory).ok();
            if let Err(error) = OpenClipboard(None) {
                GlobalFree(Some(memory)).ok();
                return Err(error).context("opening the clipboard");
            }
            let set = EmptyClipboard().and_then(|()| SetClipboardData(u32::from(CF_HDROP.0), Some(HANDLE(memory.0))));
            CloseClipboard().ok();
            if let Err(error) = set {
                GlobalFree(Some(memory)).ok();
                return Err(error).context("writing to the clipboard");
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::Write as _;

    use anyhow::{Context as _, Result};

    /// Hand `bytes` of type `mime` to the desktop's clipboard tool:
    /// `wl-copy` on Wayland, `xclip` on X11. Both stay running, serving the
    /// clipboard, until something else is copied.
    pub fn copy(mime: &str, bytes: Vec<u8>) -> Result<()> {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let mut command = if wayland {
            let mut command = std::process::Command::new("wl-copy");
            command.args(["--type", mime]);
            command
        } else {
            let mut command = std::process::Command::new("xclip");
            command.args(["-selection", "clipboard", "-target", mime, "-in"]);
            command
        };
        let tool = if wayland { "wl-copy (wl-clipboard)" } else { "xclip" };
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .with_context(|| format!("copying needs {tool}, which isn't installed"))?;
        child.stdin.take().context("no pipe to the clipboard tool")?.write_all(&bytes)?;
        // Both fork to keep serving the clipboard; the first process ends.
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

/// Copy a picture or video already on disk (decrypted into the private
/// folder): a picture as itself, when its format can go on the clipboard,
/// anything else as a file. The format is read from the picture's bytes,
/// not taken from what its sender called it.
pub fn copy_media_file(path: &Path, video: bool, cx: &mut gpui::App) -> Result<()> {
    if !video {
        let bytes = std::fs::read(path).context("reading the picture")?;
        if let Ok(format) = image::guess_format(&bytes)
            && copy_image(bytes, format.to_mime_type(), cx)?
        {
            return Ok(());
        }
    }
    copy_file(path)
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
