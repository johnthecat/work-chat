//! Statuses kept in display names. Matrix has no status people can set, so
//! they add one to their name: "Anna | OOO", "Anna - sick", "Anna (on
//! leave)". This splits a name into the name and the status, and writes
//! them back in one form, "Anna | OOO".

/// A display name taken apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name<'a> {
    pub name: &'a str,
    pub status: Option<&'a str>,
    /// The user ID added to a name someone else in the room also uses,
    /// with its parentheses: "(@anna:example.org)".
    pub user_id: Option<&'a str>,
}

/// The separator a status is written with.
const SEPARATOR: &str = " | ";

/// Split a display name into the name and the status, if it has one. The
/// first "|" or spaced dash outside parentheses ends the name; without
/// either, a closing group in parentheses is the status.
pub fn split(full: &str) -> Name<'_> {
    let full = full.trim();
    let (rest, user_id) = match trailing_group(full) {
        Some(open) if is_user_id(&full[open + 1..full.len() - 1]) => (full[..open].trim_end(), Some(&full[open..])),
        _ => (full, None),
    };
    let (name, status) = separated(rest, |at| at.starts_with('|').then_some(1))
        .or_else(|| separated(rest, dash))
        .or_else(|| trailing_group(rest).map(|open| (&rest[..open], &rest[open + 1..rest.len() - 1])))
        .map(|(name, status)| (name.trim(), status.trim()))
        .filter(|(name, _)| !name.is_empty())
        .map_or((rest, None), |(name, status)| (name, (!status.is_empty()).then_some(status)));
    Name { name, status, user_id }
}

/// The display name for `name` with `status`: "Anna | OOO", or just the
/// name when the status is empty.
pub fn join(name: &str, status: &str) -> String {
    let (name, status) = (name.trim(), status.trim());
    if status.is_empty() { name.to_owned() } else { format!("{name}{SEPARATOR}{status}") }
}

/// The text before and after the first separator outside parentheses;
/// `width` gives the separator's length in bytes where one starts.
fn separated(text: &str, width: impl Fn(&str) -> Option<usize>) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    for (at, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => {
                if let Some(width) = width(&text[at..]) {
                    return Some((&text[..at], &text[at + width..]));
                }
            }
            _ => {}
        }
    }
    None
}

/// A dash with a space on each side: " - ", " – " or " — ".
fn dash(at: &str) -> Option<usize> {
    let mut chars = at.chars();
    let space = chars.next().filter(|c| c.is_whitespace())?;
    let dash = chars.next().filter(|c| matches!(c, '-' | '\u{2013}' | '\u{2014}'))?;
    let after = chars.next().filter(|c| c.is_whitespace())?;
    Some(space.len_utf8() + dash.len_utf8() + after.len_utf8())
}

/// Where the group in parentheses that ends `text` opens.
fn trailing_group(text: &str) -> Option<usize> {
    if !text.ends_with(')') {
        return None;
    }
    let mut depth = 0usize;
    for (at, ch) in text.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

fn is_user_id(text: &str) -> bool {
    text.starts_with('@') && text.contains(':') && !text.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(full: &str) -> (&str, Option<&str>) {
        let name = split(full);
        (name.name, name.status)
    }

    #[test]
    fn a_status_follows_a_bar_a_dash_or_sits_in_parentheses() {
        assert_eq!(parts("Anna | OOO"), ("Anna", Some("OOO")));
        assert_eq!(parts("Anna|OOO"), ("Anna", Some("OOO")));
        assert_eq!(parts("Anna - OOO"), ("Anna", Some("OOO")));
        assert_eq!(parts("Anna – OOO"), ("Anna", Some("OOO")), "an en dash");
        assert_eq!(parts("Anna — OOO"), ("Anna", Some("OOO")), "an em dash");
        assert_eq!(parts("Anna (OOO)"), ("Anna", Some("OOO")));
        assert_eq!(parts("  Anna Smith  |  back on Monday "), ("Anna Smith", Some("back on Monday")));
    }

    #[test]
    fn a_name_without_a_status_stays_whole() {
        assert_eq!(parts("Anna"), ("Anna", None));
        assert_eq!(parts("Anne-Marie Dupont"), ("Anne-Marie Dupont", None), "a dash inside a word");
        assert_eq!(parts("Anna (Bob) Smith"), ("Anna (Bob) Smith", None), "parentheses inside the name");
        assert_eq!(parts("| OOO"), ("| OOO", None), "no name before the bar");
        assert_eq!(parts("(OOO)"), ("(OOO)", None), "nothing but parentheses");
        assert_eq!(parts("Anna |"), ("Anna", None), "an empty status");
        assert_eq!(parts("Anna ()"), ("Anna", None));
    }

    #[test]
    fn the_first_separator_ends_the_name() {
        assert_eq!(parts("Anna | OOO | back Monday"), ("Anna", Some("OOO | back Monday")));
        assert_eq!(parts("Anna (Acme) | OOO"), ("Anna (Acme)", Some("OOO")));
        assert_eq!(parts("Anna - OOO (till Monday)"), ("Anna", Some("OOO (till Monday)")));
        assert_eq!(parts("Anna (OOO - sick)"), ("Anna", Some("OOO - sick")), "a dash in parentheses");
        assert_eq!(parts("Anna (OOO | sick)"), ("Anna", Some("OOO | sick")), "a bar in parentheses");
        assert_eq!(parts("Anna (OOO (sick))"), ("Anna", Some("OOO (sick)")));
    }

    #[test]
    fn the_user_id_of_a_shared_name_is_not_a_status() {
        let name = split("Anna | OOO (@anna:example.org)");
        assert_eq!(name, Name { name: "Anna", status: Some("OOO"), user_id: Some("(@anna:example.org)") });
        let name = split("Anna (@anna:example.org)");
        assert_eq!(name, Name { name: "Anna", status: None, user_id: Some("(@anna:example.org)") });
        assert_eq!(parts("Anna (OOO) (@anna:example.org)"), ("Anna", Some("OOO")));
    }

    #[test]
    fn join_writes_one_form_that_splits_back() {
        assert_eq!(join("Anna", "OOO"), "Anna | OOO");
        assert_eq!(join(" Anna ", "  "), "Anna");
        for (name, status) in [("Anna", "OOO"), ("Anna (Acme)", "sick - back Monday"), ("Anne-Marie", "a | b")] {
            assert_eq!(parts(&join(name, status)), (name, Some(status)));
        }
    }
}
