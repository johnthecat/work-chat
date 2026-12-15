//! Embedded assets: the component library's default icons plus the extra
//! Lucide icons this app uses. Add an icon to the list before using it, or it
//! renders blank.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

gpui_kit_assets::icon_assets!(
    ExtraIcons,
    [
        Bell,
        BellOff,
        CheckCheck,
        Ellipsis,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        ChevronUp,
        Copy,
        ExternalLink,
        Forward,
        Heart,
        RotateCw,
        Link,
        LogOut,
        Mail,
        MessageSquare,
        MessagesSquare,
        Paperclip,
        Pause,
        Pencil,
        Pin,
        PinOff,
        Play,
        Reply,
        CalendarDays,
        Camera,
        ChartBar,
        CircleStop,
        Download,
        Upload,
        Clock,
        Globe,
        Languages,
        Wrench,
        HardDrive,
        KeyRound,
        ListTree,
        ListChecks,
        MessageSquareText,
        Phone,
        QrCode,
        Search,
        Send,
        Tag,
        Video,
        AtSign,
        Ban,
        Eye,
        EyeOff,
        UserMinus,
        Circle,
        CircleAlert,
        CircleCheck,
        Square,
        SquareCheck,
        MapPin,
        FileText,
        LayoutGrid,
        Lock,
        Monitor,
        Users,
        Settings,
        Shield,
        ShieldAlert,
        ShieldCheck,
        ShieldQuestionMark,
        Trash,
        Volume2,
        VolumeX,
        WifiOff,
        X,
        ZoomIn,
        ZoomOut
    ]
);

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// Every Rust file of the app, and its code: for tests that check how the
/// code is written.
#[cfg(test)]
pub fn rust_sources() -> Vec<(std::path::PathBuf, String)> {
    let mut dirs = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()) {
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push((path.clone(), std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every icon the app's code names is embedded: an icon left out of the
    /// list above draws blank, and nothing else would tell.
    #[test]
    fn every_icon_used_is_embedded() {
        let embedded = AppAssets.list("icons/").unwrap();
        let named = regex::Regex::new(r"\b(?:Lucide|IconName)::([A-Z][A-Za-z0-9]*)").unwrap();
        let mut missing = std::collections::BTreeSet::new();
        for (_, code) in rust_sources() {
            for name in named.captures_iter(&code) {
                // ShieldQuestionMark → shield-question-mark, Volume2 → volume-2.
                let mut file = String::new();
                for (ix, c) in name[1].char_indices() {
                    let prev = name[1][..ix].chars().last();
                    let starts_word =
                        c.is_ascii_uppercase() || (c.is_ascii_digit() && prev.is_some_and(|p| !p.is_ascii_digit()));
                    if ix > 0 && starts_word {
                        file.push('-');
                    }
                    file.push(c.to_ascii_lowercase());
                }
                if !embedded.iter().any(|path| path.as_ref() == format!("icons/{file}.svg")) {
                    missing.insert(name[1].to_owned());
                }
            }
        }
        assert!(missing.is_empty(), "add these to ExtraIcons in assets.rs: {missing:?}");
    }
}
