//! Link previews, fetched by the homeserver. The app never contacts the
//! linked site itself, and a preview's picture is only ever the server's
//! own copy (an mxc:// address), never the site's.

use anyhow::{Context as _, Result};
use matrix_sdk::ruma::OwnedMxcUri;
use serde_json::Value;

use crate::{Session, media::Media};

#[derive(Clone, Debug)]
pub struct LinkPreview {
    pub site: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image: Option<Media>,
}

impl Session {
    /// The server's preview of a web address; `None` when it has nothing to
    /// show.
    pub async fn link_preview(&self, url: &str) -> Result<Option<LinkPreview>> {
        let data = self.client().media().get_media_preview(url, None).await.context("fetching a link preview")?;
        let Some(data) = data else { return Ok(None) };
        let value: Value = serde_json::from_str(data.get()).context("reading a link preview")?;
        Ok(parse(&value))
    }
}

fn parse(value: &Value) -> Option<LinkPreview> {
    let text = |key: &str, max: usize| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
            .map(|s| {
                if s.chars().count() > max { format!("{}\u{2026}", s.chars().take(max).collect::<String>()) } else { s }
            })
    };
    let image = value
        .get("og:image")
        .and_then(Value::as_str)
        .filter(|uri| uri.starts_with("mxc://"))
        .map(OwnedMxcUri::from)
        .filter(|uri| uri.is_valid())
        .map(Media::from_mxc);
    let preview = LinkPreview {
        site: text("og:site_name", 80),
        title: text("og:title", 200),
        description: text("og:description", 400),
        image,
    };
    (preview.title.is_some() || preview.description.is_some()).then_some(preview)
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn keeps_only_server_images() {
        let preview = parse(&serde_json::json!({
            "og:title": "  A   page ",
            "og:image": "https://tracker.example/pixel.png",
        }))
        .unwrap();
        assert_eq!(preview.title.as_deref(), Some("A page"));
        assert!(preview.image.is_none());
        let preview = parse(&serde_json::json!({
            "og:description": "d",
            "og:image": "mxc://example.org/abc",
        }))
        .unwrap();
        assert!(preview.image.is_some());
        assert!(parse(&serde_json::json!({ "og:image": "mxc://example.org/abc" })).is_none());
    }
}
