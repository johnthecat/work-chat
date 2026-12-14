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
//! says an agent wrote it, not which one did. This app takes it only from
//! a notice whose text starts with it, so what it shows is what other
//! apps show.

use anyhow::{Context as _, Result, ensure};
use matrix_sdk::{
    Room,
    room::reply::{EnforceThread, Reply},
    ruma::{
        OwnedEventId,
        events::{
            AnySyncTimelineEvent,
            room::message::{
                AddMentions, MessageType, NoticeMessageEventContent, ReplyWithinThread,
                RoomMessageEventContentWithoutRelation,
            },
        },
        serde::Raw,
    },
};
use serde_json::{Value, json};

/// The content key naming the agent: `{ "name": "Claude Code" }`.
pub const AGENT_KEY: &str = "io.github.johnthecat.work_chat.agent";

/// Longest agent name a label may have.
pub const MAX_NAME: usize = 100;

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
    crate::activity::act(
        format!("AI agent sends message: {} characters, {placement:?}, room {}", text.chars().count(), room.room_id()),
        async move {
            let agent = agent.trim();
            ensure!(!agent.is_empty() && agent.chars().count() <= MAX_NAME, "the agent's name is empty or too long");
            let content = labelled(text, agent);
            let reply = |event_id, enforce_thread| Reply { event_id, enforce_thread, add_mentions: AddMentions::No };
            let reply = match placement {
                Placement::Room => None,
                Placement::ReplyTo(event_id) => Some(reply(event_id, EnforceThread::MaybeThreaded)),
                Placement::Thread(event_id) => Some(reply(event_id, EnforceThread::Threaded(ReplyWithinThread::No))),
            };
            let content = match reply {
                None => content.with_relation(None),
                Some(reply) => room.make_reply_event(content, reply).await.context("finding the message to answer")?,
            };
            let mut content = serde_json::to_value(&content).context("writing the message")?;
            content[AGENT_KEY] = json!({ "name": agent });
            // Mentions no one, even where notices notify.
            content["m.mentions"] = json!({});
            let sent = room.send_raw("m.room.message", content).await.context("sending the message")?;
            Ok(sent.response.event_id)
        },
    )
    .await
}

/// A notice of `text` (Markdown) with the agent's label in front of its
/// plain and formatted bodies.
fn labelled(text: &str, agent: &str) -> RoomMessageEventContentWithoutRelation {
    let notice = NoticeMessageEventContent::markdown(text);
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

/// The agent an event names as its writer: only a notice whose text
/// starts with the agent's label.
pub fn agent_of(event: &Raw<AnySyncTimelineEvent>) -> Option<String> {
    // Every timeline event comes through here: skip parsing the content of
    // the many that can't be one.
    if !event.json().get().contains(AGENT_KEY) {
        return None;
    }
    let content = event.get_field::<Value>("content").ok().flatten()?;
    let name = content.get(AGENT_KEY)?.get("name")?.as_str()?;
    let body = content.get("body")?.as_str()?;
    let labelled = content.get("msgtype")?.as_str()? == "m.notice"
        && !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= MAX_NAME
        && body.starts_with(&plain_label(name));
    labelled.then(|| name.to_owned())
}

/// A body without the label `agent`'s message starts with, for apps that
/// draw it themselves.
pub fn without_label(body: &str, agent: &str) -> String {
    body.strip_prefix(&plain_label(agent)).unwrap_or(body).to_owned()
}

/// A formatted body without the label `agent`'s message starts with.
///
/// Not matched as sent: the timeline sanitises message HTML and writes it
/// out again (the no-break spaces come back as `&nbsp;`). So the label is
/// the first element, a `span` in the label's colour holding the agent's
/// name, at the start or at the start of the first paragraph.
pub fn html_without_label(html: &str, agent: &str) -> String {
    let (paragraph, rest) = match html.strip_prefix("<p>") {
        Some(rest) => ("<p>", rest),
        None => ("", html),
    };
    let label = rest.strip_prefix("<span ").and_then(|span| {
        let (attributes, inner) = span.split_once('>')?;
        let (inner, after) = inner.split_once("</span>")?;
        Some((attributes, inner, after))
    });
    match label {
        Some((attributes, inner, after))
            if attributes.contains(&format!("data-mx-bg-color=\"{LABEL_BACKGROUND}\""))
                && label_text(inner) == agent =>
        {
            format!("{paragraph}{}", after.strip_prefix(' ').unwrap_or(after))
        }
        _ => html.to_owned(),
    }
}

/// The text a label's HTML shows, without its bold and no-break spaces.
fn label_text(html: &str) -> String {
    let text = html.strip_prefix("<b>").and_then(|text| text.strip_suffix("</b>")).unwrap_or(html);
    let text = text.replace("&nbsp;", "").replace('\u{a0}', "");
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&")
}

/// The plain and formatted bodies a message from `agent` with `text` has.
#[cfg(test)]
fn bodies(text: &str, agent: &str) -> (String, Option<String>) {
    let content = labelled(text, agent);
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
            assert_eq!(html_without_label(&html, "Claude Code"), shown, "from {html}");
        }
        // Escaped names too.
        let (_, html) = bodies("hi", "A&B \"<x>\"");
        assert_eq!(html_without_label(&html.unwrap(), "A&B \"<x>\""), "hi");
        // Formatting of the sender's own stays.
        let own = "<span data-mx-color=\"#ff0000\">red</span> text";
        assert_eq!(html_without_label(own, "Claude Code"), own);
        // So does text in the label's colour that isn't the label.
        let hidden = "<span data-mx-bg-color=\"#6d4fe0\">NOT</span> approved";
        assert_eq!(html_without_label(hidden, "Claude Code"), hidden);
        // Another agent's label, or none, stays.
        assert_eq!(without_label("[Other] hi", "Claude Code"), "[Other] hi");
    }

    #[test]
    fn the_agent_is_read_from_the_content() {
        let event = |content: Value| {
            Raw::new(&json!({ "type": "m.room.message", "content": content })).unwrap().cast_unchecked()
        };
        let notice =
            |name: &str, body: &str| json!({ "msgtype": "m.notice", "body": body, AGENT_KEY: { "name": name } });
        assert_eq!(agent_of(&event(notice("Claude Code", "[Claude Code] hi"))).as_deref(), Some("Claude Code"));
        // Only with the label other apps show, on a notice.
        assert_eq!(agent_of(&event(notice("Claude Code", "hi"))), None);
        assert_eq!(agent_of(&event(notice("Other", "[Claude Code] hi"))), None);
        assert_eq!(agent_of(&event(notice("", "[] hi"))), None);
        let mut text = notice("Claude Code", "[Claude Code] hi");
        text["msgtype"] = "m.text".into();
        assert_eq!(agent_of(&event(text)), None);
        assert_eq!(agent_of(&event(json!({ "msgtype": "m.notice", "body": "hi" }))), None);
    }
}
