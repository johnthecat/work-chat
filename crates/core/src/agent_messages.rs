//! Messages AI agents write for the user (through the MCP server).
//!
//! They go out as `m.notice`, the message type for automated senders:
//! clients show notices apart, bots don't answer them, and by default
//! they notify no one. Each one names its agent where every client shows
//! it, at the start of the text: `[Claude Code] …` in the plain body
//! and a coloured label in the formatted one. A content key names the
//! agent too, so apps that know it (this one) draw the label themselves
//! and hide those fallbacks.
//!
//! The label is the sender's own claim, like anything in a message: it
//! says an agent wrote it, not which one did.

use anyhow::{Context as _, Result};
use matrix_sdk::{
    Room,
    room::reply::{EnforceThread, Reply},
    ruma::{
        OwnedEventId,
        events::{
            AnySyncTimelineEvent,
            room::message::{AddMentions, MessageType, ReplyWithinThread, RoomMessageEventContentWithoutRelation},
        },
        serde::Raw,
    },
};
use serde_json::{Value, json};

/// The content key naming the agent: `{ "name": "Claude Code" }`.
pub const AGENT_KEY: &str = "io.github.johnthecat.work_chat.agent";

/// The label's colours, in the formatted body.
const LABEL_BACKGROUND: &str = "#6d4fe0";
const LABEL_TEXT: &str = "#ffffff";

/// Where in the room the message goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    /// In the room, as a new message.
    Room,
    /// A reply to this message; in its thread when it is in one.
    ReplyTo(OwnedEventId),
    /// In the thread of this message (its root, or any reply in it),
    /// starting one if it has none.
    Thread(OwnedEventId),
}

/// Send `text` (Markdown) to `room` as written by `agent`.
pub async fn send(room: &Room, agent: &str, text: &str, placement: Placement) -> Result<OwnedEventId> {
    let content = labelled(RoomMessageEventContentWithoutRelation::notice_markdown(text), agent);
    let (event_id, enforce_thread) = match placement {
        Placement::Room => (None, EnforceThread::MaybeThreaded),
        Placement::ReplyTo(event_id) => (Some(event_id), EnforceThread::MaybeThreaded),
        Placement::Thread(event_id) => (Some(event_id), EnforceThread::Threaded(ReplyWithinThread::No)),
    };
    let content = match event_id {
        None => content.with_relation(None),
        Some(event_id) => room
            .make_reply_event(content, Reply { event_id, enforce_thread, add_mentions: AddMentions::No })
            .await
            .context("finding the message to answer")?,
    };
    let mut content = serde_json::to_value(&content).context("writing the message")?;
    content[AGENT_KEY] = json!({ "name": agent });
    let sent = room.send_raw("m.room.message", content).await.context("sending the message")?;
    Ok(sent.response.event_id)
}

/// `content` with the agent's label in front of its plain and formatted
/// bodies.
fn labelled(content: RoomMessageEventContentWithoutRelation, agent: &str) -> RoomMessageEventContentWithoutRelation {
    let MessageType::Notice(notice) = &content.msgtype else {
        return content;
    };
    let body = format!("{}{}", plain_label(agent), notice.body);
    let html = match &notice.formatted {
        Some(formatted) => match formatted.body.strip_prefix("<p>") {
            // Inside the first paragraph, so the label starts its line.
            Some(rest) => format!("<p>{}{rest}", html_label(agent)),
            None => format!("{}{}", html_label(agent), formatted.body),
        },
        None => format!("{}{}", html_label(agent), escape(&notice.body).replace('\n', "<br>")),
    };
    RoomMessageEventContentWithoutRelation::new(MessageType::notice_html(body, html))
}

fn plain_label(agent: &str) -> String {
    format!("[{agent}] ")
}

fn html_label(agent: &str) -> String {
    format!(
        "<span data-mx-bg-color=\"{LABEL_BACKGROUND}\" data-mx-color=\"{LABEL_TEXT}\"><b>\u{a0}{}\u{a0}</b></span> ",
        escape(agent)
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The agent an event names as its writer, if any.
pub fn agent_of(event: &Raw<AnySyncTimelineEvent>) -> Option<String> {
    let content = event.get_field::<Value>("content").ok().flatten()?;
    let name = content.get(AGENT_KEY)?.get("name")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.chars().take(64).collect())
}

/// A body without the label `agent`'s message starts with, for apps that
/// draw it themselves.
pub fn without_label(body: &str, agent: &str) -> String {
    body.strip_prefix(&plain_label(agent)).unwrap_or(body).to_owned()
}

/// A formatted body without the label an agent's message starts with.
///
/// Not matched as sent: the timeline sanitises message HTML and writes it
/// out again (the no-break spaces come back as `&nbsp;`). So the label is
/// the first element, a `span` in the label's colour, at the start
/// or at the start of the first paragraph.
pub fn html_without_label(html: &str) -> String {
    let (paragraph, rest) = match html.strip_prefix("<p>") {
        Some(rest) => ("<p>", rest),
        None => ("", html),
    };
    let label = rest
        .strip_prefix("<span ")
        .and_then(|span| span.find("</span>").map(|end| (&span[..end], &span[end + "</span>".len()..])));
    match label {
        Some((label, after)) if label.contains(&format!("data-mx-bg-color=\"{LABEL_BACKGROUND}\"")) => {
            format!("{paragraph}{}", after.strip_prefix(' ').unwrap_or(after))
        }
        _ => html.to_owned(),
    }
}

/// The plain and formatted bodies a message from `agent` with `text` has.
#[cfg(test)]
fn bodies(text: &str, agent: &str) -> (String, Option<String>) {
    let content = labelled(RoomMessageEventContentWithoutRelation::notice_markdown(text), agent);
    match content.msgtype {
        MessageType::Notice(notice) => (notice.body, notice.formatted.map(|formatted| formatted.body)),
        _ => unreachable!("a notice"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_client_sees_who_wrote_it() {
        let (body, html) = bodies("Done: **3** tests fixed", "Claude Code");
        assert_eq!(body, "[Claude Code] Done: **3** tests fixed");
        let html = html.unwrap();
        assert!(html.starts_with("<span data-mx-bg-color=\"#6d4fe0\" data-mx-color=\"#ffffff\"><b>\u{a0}Claude Code"));
        assert!(html.ends_with("Done: <strong>3</strong> tests fixed"), "{html}");

        // Plain text gets a formatted body too, for the label.
        let (_, html) = bodies("just words", "A&B <x>");
        let html = html.unwrap();
        assert!(html.contains("A&amp;B &lt;x&gt;") && html.ends_with("</span> just words"), "{html}");

        // Paragraphs: the label starts the first one.
        let (_, html) = bodies("First\n\nSecond", "Claude Code");
        assert!(html.unwrap().starts_with("<p><span data-mx-bg-color"));
    }

    #[test]
    fn this_app_draws_the_label_itself() {
        use matrix_sdk::ruma::html::{HtmlSanitizerMode, RemoveReplyFallback};
        for (text, shown) in [
            ("Done: **3** tests fixed", "Done: <strong>3</strong> tests fixed"),
            ("А это я тестирую отправку", "А это я тестирую отправку"),
            ("First\n\nSecond", "<p>First</p>\n<p>Second</p>\n"),
        ] {
            let (body, html) = bodies(text, "Claude Code");
            assert_eq!(without_label(&body, "Claude Code"), text);
            // As the timeline gives it: sanitised and written out again.
            let mut content =
                RoomMessageEventContentWithoutRelation::new(MessageType::notice_html(body, html.unwrap()));
            content.msgtype.sanitize(HtmlSanitizerMode::Compat, RemoveReplyFallback::Yes);
            let MessageType::Notice(notice) = content.msgtype else { unreachable!("a notice") };
            let html = notice.formatted.unwrap().body;
            assert_eq!(html_without_label(&html), shown, "from {html}");
        }
        // Formatting of the sender's own stays.
        let own = "<span data-mx-color=\"#ff0000\">red</span> text";
        assert_eq!(html_without_label(own), own);
        // Another agent's label, or none, stays.
        assert_eq!(without_label("[Other] hi", "Claude Code"), "[Other] hi");
    }

    #[test]
    fn the_agent_is_read_from_the_content() {
        let event = |content: Value| {
            Raw::new(&json!({ "type": "m.room.message", "content": content })).unwrap().cast_unchecked()
        };
        assert_eq!(agent_of(&event(json!({ AGENT_KEY: { "name": " Claude Code " } }))).as_deref(), Some("Claude Code"));
        assert_eq!(agent_of(&event(json!({ AGENT_KEY: { "name": "" } }))), None);
        assert_eq!(agent_of(&event(json!({ "body": "hi" }))), None);
    }
}
