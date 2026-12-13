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
