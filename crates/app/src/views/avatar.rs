use gpui::{
    App, FontWeight, IntoElement, ObjectFit, ParentElement as _, Pixels, Styled as _, StyledImage as _, div, img,
};
use work_chat_core::media::{Media, MediaSize};

use crate::{
    format,
    media::{MediaCache, MediaState},
    theme,
};

/// A round avatar: the image when available, else coloured initials.
pub fn avatar(id: &str, name: &str, media: Option<&Media>, size: Pixels, cx: &mut App) -> impl IntoElement {
    let image = media.and_then(|media| {
        // At least twice the display size, for high-DPI screens, from two
        // sizes servers commonly keep ready: one download, cache entry and
        // decoded picture per person, whatever size it shows at.
        let px = if f32::from(size) * 2.0 <= 96.0 { 96 } else { 320 };
        let state = MediaCache::global(cx).update(cx, |cache, cx| cache.image(media, MediaSize::Square(px), cx));
        match state {
            MediaState::Ready(image) => Some(image),
            _ => None,
        }
    });
    let base = div().size(size).flex_none().rounded_full().overflow_hidden();
    match image {
        Some(image) => base.child(img(image).size_full().rounded_full().object_fit(ObjectFit::Cover)),
        None => base
            .bg(theme::avatar_colors(id).0)
            .flex()
            .items_center()
            .justify_center()
            .text_size(size * 0.4)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::avatar_colors(id).1)
            .child(format::initials(name)),
    }
}
