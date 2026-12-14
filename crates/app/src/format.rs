//! Human-readable times, sizes and durations.

use chrono::{DateTime, Datelike as _, Local, TimeZone as _};

fn local(timestamp_ms: u64) -> DateTime<Local> {
    Local.timestamp_millis_opt(timestamp_ms as i64).single().unwrap_or_else(Local::now)
}

/// "14:05"
pub fn time(timestamp_ms: u64) -> String {
    local(timestamp_ms).format("%H:%M").to_string()
}

/// `then` by a pattern from the translation, with month and weekday names
/// in its language; the ISO date if the pattern is broken.
fn date(then: DateTime<Local>, pattern: &str) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    match write!(text, "{}", then.format_localized(pattern, crate::i18n::date_locale())) {
        Ok(()) => text,
        Err(_) => then.format("%Y-%m-%d").to_string(),
    }
}

/// Chat list: time today, weekday this week, else date.
pub fn list_time(timestamp_ms: u64) -> String {
    let then = local(timestamp_ms);
    let now = Local::now();
    let days = (now.date_naive() - then.date_naive()).num_days();
    if days == 0 {
        then.format("%H:%M").to_string()
    } else if days < 7 {
        date(then, &t!("format-weekday"))
    } else {
        date(then, &t!("format-date-short"))
    }
}

/// Date divider: "Today", "Yesterday", "March 3", "March 3, 2024".
pub fn day(timestamp_ms: u64) -> String {
    let then = local(timestamp_ms);
    let now = Local::now();
    match (now.date_naive() - then.date_naive()).num_days() {
        0 => t!("format-today"),
        1 => t!("format-yesterday"),
        _ if then.year() == now.year() => date(then, &t!("format-date")),
        _ => date(then, &t!("format-date-year")),
    }
}

pub fn bytes(size: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{size} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

pub fn duration(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// "Today at 14:05", "March 3 at 9:30".
pub fn day_time(timestamp_ms: u64) -> String {
    t!("format-day-time", day = day(timestamp_ms), time = time(timestamp_ms))
}

/// "1 member", "12 members".
pub fn members(count: u64) -> String {
    t!("format-members", count = count)
}

/// A room's name from a space or room directory, which has none for a
/// room with no name or address.
pub fn room_name(name: Option<&str>) -> String {
    name.map_or_else(|| t!("format-unnamed-room"), ToOwned::to_owned)
}

/// Text on one line: line breaks and runs of spaces become single spaces.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Now, in milliseconds since the Unix epoch (Matrix's timestamps).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// One emoji at the start of a text: a flag, or a pictograph with its
/// variation selector or skin tone, joined (ZWJ) into one when it is a
/// sequence such as a family.
static LEADING_EMOJI: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    let one = r"\p{Extended_Pictographic}[\x{FE0F}\p{Emoji_Modifier}]*";
    regex::Regex::new(&format!(r"^(?:\p{{Regional_Indicator}}{{2}}|{one}(?:\x{{200D}}{one})*)")).unwrap()
});

/// The avatar placeholder: the emoji a name starts with, or else up to
/// two initials.
pub fn initials(name: &str) -> String {
    // A status kept in the name is not part of it.
    let name = work_chat_core::status::split(name).name;
    let name = name.trim_start_matches(['@', '#', '!']).trim_start();
    if let Some(emoji) = LEADING_EMOJI.find(name) {
        return emoji.as_str().to_owned();
    }
    let words = name.split_whitespace();
    let mut out: String = words.take(2).filter_map(|w| w.chars().next()).collect();
    if out.is_empty() {
        out.push('?');
    }
    out.to_uppercase()
}

#[cfg(test)]
mod initials_tests {
    use super::initials;

    #[test]
    fn a_name_starting_with_an_emoji_shows_the_emoji() {
        assert_eq!(initials("👋 Public"), "👋");
        assert_eq!(initials("🙌Design Guild"), "🙌");
        assert_eq!(initials("❤️ Team"), "❤️", "with its variation selector");
        assert_eq!(initials("👍🏽 Ops"), "👍🏽", "with its skin tone");
        assert_eq!(initials("👨‍👩‍👧 Family"), "👨‍👩‍👧", "a joined sequence stays whole");
        assert_eq!(initials("🇩🇪 Berlin"), "🇩🇪", "a flag");
        assert_eq!(initials("#🚀-launch"), "🚀");
    }

    #[test]
    fn other_names_show_initials() {
        assert_eq!(initials("Victor"), "V");
        assert_eq!(initials("sdk team"), "ST");
        assert_eq!(initials("Ops 🚀"), "O🚀", "only a leading emoji stands alone");
        assert_eq!(initials("1 on 1"), "1O", "a digit is not an emoji");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("Anna Smith | OOO"), "AS", "a status is not part of the name");
    }
}
