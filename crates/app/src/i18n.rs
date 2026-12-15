//! The app's text in the user's language: Fluent messages in
//! `i18n/<language>/work-chat.ftl`, embedded in the binary. English is the
//! fallback, for any message a translation lacks, and `t!` checks every
//! message id and its arguments against it when the app is built.

use std::sync::{
    LazyLock,
    atomic::{AtomicUsize, Ordering},
};

use i18n_embed::{
    DesktopLanguageRequester, LanguageLoader as _,
    fluent::{FluentLanguageLoader, fluent_language_loader},
    unic_langid::LanguageIdentifier,
};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "i18n/"]
struct Localizations;

/// A language the app has, by its folder in `i18n/`.
pub struct Language {
    /// Its tag, as kept in the settings.
    pub tag: &'static str,
    /// Its name in itself, the same in every language: someone who can't
    /// read the current one still finds their own.
    pub name: &'static str,
    /// Month and weekday names, for dates.
    dates: chrono::Locale,
}

/// Every language, in the order they are offered: English, then the most
/// spoken ones.
pub const LANGUAGES: [Language; 9] = [
    Language { tag: "en", name: "English", dates: chrono::Locale::en_US },
    Language { tag: "zh-CN", name: "中文（简体）", dates: chrono::Locale::zh_CN },
    Language { tag: "hi", name: "हिन्दी", dates: chrono::Locale::hi_IN },
    Language { tag: "es", name: "Español", dates: chrono::Locale::es_ES },
    Language { tag: "ar", name: "العربية", dates: chrono::Locale::ar_EG },
    Language { tag: "fr", name: "Français", dates: chrono::Locale::fr_FR },
    Language { tag: "bn", name: "বাংলা", dates: chrono::Locale::bn_BD },
    Language { tag: "pt-BR", name: "Português (Brasil)", dates: chrono::Locale::pt_BR },
    Language { tag: "ru", name: "Русский", dates: chrono::Locale::ru_RU },
];

pub static LOADER: LazyLock<FluentLanguageLoader> = LazyLock::new(|| {
    let loader = fluent_language_loader!();
    loader.load_fallback_language(&Localizations).expect("the English text is embedded");
    // Names and other values go in as they are, without the invisible marks
    // that isolate their direction: gpui draws those as missing glyphs.
    loader.set_use_isolating(false);
    loader
});

/// The index in `LANGUAGES` of the language shown, picked at start.
static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// A message in the user's language: `t!("id")`, or `t!("id", name = value)`
/// for one with arguments.
macro_rules! t {
    ($($args:tt)*) => {
        i18n_embed_fl::fl!($crate::i18n::LOADER, $($args)*)
    };
}

/// Show the app in `language`, the setting: a tag from `LANGUAGES`, or
/// `None` for the first of the system's languages the app has. Once, at
/// start: a change shows after a restart, so that no text made earlier (a
/// field's placeholder, a window's title) stays in the old language. The
/// UI library's own text follows.
pub fn init(language: Option<&str>) {
    let index = pick(language);
    CURRENT.store(index, Ordering::Relaxed);
    let tag = LANGUAGES[index].tag;
    if index != 0 {
        let languages: Vec<LanguageIdentifier> = [tag, LANGUAGES[0].tag].map(|t| t.parse().unwrap()).into();
        if let Err(error) = LOADER.load_languages(&Localizations, &languages) {
            tracing::warn!("could not load the language {tag}: {error}");
        }
        // Loading makes new bundles, which isolate values again.
        LOADER.set_use_isolating(false);
    }
    gpui_component::set_locale(tag);
}

/// Whether the app shows the language the setting `language` asks for:
/// not once the setting changed, until a restart.
pub fn shows(language: Option<&str>) -> bool {
    pick(language) == CURRENT.load(Ordering::Relaxed)
}

/// Month and weekday names in the language shown.
pub fn date_locale() -> chrono::Locale {
    LANGUAGES[CURRENT.load(Ordering::Relaxed)].dates
}

/// The index in `LANGUAGES` of the language the setting `language` asks
/// for: the one picked, if the app still has it, else the system's.
fn pick(language: Option<&str>) -> usize {
    if let Some(index) = language.and_then(|tag| LANGUAGES.iter().position(|l| l.tag == tag)) {
        return index;
    }
    negotiate(&DesktopLanguageRequester::requested_languages())
}

/// The first of `requested` the app has: the same language, or the same
/// with another region or script (`pt-PT` finds `pt-BR`); else English.
fn negotiate(requested: &[LanguageIdentifier]) -> usize {
    let available: Vec<LanguageIdentifier> = LANGUAGES.iter().map(|l| l.tag.parse().unwrap()).collect();
    let picked = fluent_langneg::negotiate_languages(
        requested,
        &available,
        Some(&available[0]),
        fluent_langneg::NegotiationStrategy::Filtering,
    );
    picked.first().and_then(|first| available.iter().position(|l| l == *first)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use fluent_syntax::ast::{Entry, Expression, InlineExpression, Pattern, PatternElement};

    use super::*;

    /// Each message's variables, and the messages and terms it uses.
    fn messages(language: &str) -> BTreeMap<String, BTreeSet<String>> {
        fn inline(expression: &InlineExpression<&str>, found: &mut BTreeSet<String>) {
            match expression {
                InlineExpression::VariableReference { id } => {
                    found.insert(format!("${}", id.name));
                }
                InlineExpression::MessageReference { id, .. } => {
                    found.insert(id.name.to_owned());
                }
                InlineExpression::TermReference { id, .. } => {
                    found.insert(format!("-{}", id.name));
                }
                InlineExpression::Placeable { expression } => placeable(expression, found),
                _ => {}
            }
        }
        fn placeable(expression: &Expression<&str>, found: &mut BTreeSet<String>) {
            match expression {
                Expression::Inline(expression) => inline(expression, found),
                Expression::Select { selector, variants } => {
                    inline(selector, found);
                    variants.iter().for_each(|variant| pattern(&variant.value, found));
                }
            }
        }
        fn pattern(value: &Pattern<&str>, found: &mut BTreeSet<String>) {
            for element in &value.elements {
                if let PatternElement::Placeable { expression } = element {
                    placeable(expression, found);
                }
            }
        }
        let file = Localizations::get(&format!("{language}/work-chat.ftl")).expect("the language has a file");
        let text = std::str::from_utf8(&file.data).unwrap();
        let resource =
            fluent_syntax::parser::parse(text).unwrap_or_else(|(_, errors)| panic!("{language}: {errors:?}"));
        let mut messages = BTreeMap::new();
        for entry in resource.body {
            let (id, value) = match entry {
                Entry::Message(message) => (message.id.name.to_owned(), message.value),
                Entry::Term(term) => (format!("-{}", term.id.name), Some(term.value)),
                _ => continue,
            };
            let mut found = BTreeSet::new();
            value.iter().for_each(|value| pattern(value, &mut found));
            assert!(messages.insert(id.clone(), found).is_none(), "{language}: {id} twice");
        }
        messages
    }

    /// Every language parses, has every English message and nothing else,
    /// and uses only the variables, messages and terms English does.
    #[test]
    fn translations_match_english() {
        let english = messages("en");
        for language in &LANGUAGES[1..] {
            let translated = messages(language.tag);
            let ids = |m: &BTreeMap<String, _>| m.keys().cloned().collect::<BTreeSet<_>>();
            assert_eq!(ids(&translated), ids(&english), "{}: messages differ from English", language.tag);
            for (id, used) in &translated {
                let unknown: Vec<_> = used.difference(&english[id]).collect();
                assert!(unknown.is_empty(), "{}: {id} uses {unknown:?}, which English doesn't", language.tag);
            }
        }
    }

    /// Every English message is used: named in the code, or by another
    /// message. A string left behind would still cost every translator.
    #[test]
    fn every_message_is_used() {
        fn sources(dir: &std::path::Path, text: &mut String) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, text);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    text.push_str(&std::fs::read_to_string(&path).unwrap());
                }
            }
        }
        let mut code = String::new();
        sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut code);
        let english = messages("en");
        let referenced: BTreeSet<&String> = english.values().flatten().collect();
        let unused: Vec<_> = english
            .keys()
            .filter(|id| !id.starts_with('-') && !referenced.contains(id) && !code.contains(&format!("\"{id}\"")))
            .collect();
        assert!(unused.is_empty(), "no code uses {unused:?}: remove them from every language");
    }

    /// The list and the folders agree.
    #[test]
    fn every_language_is_listed() {
        let folders: BTreeSet<String> =
            Localizations::iter().filter_map(|path| path.split_once('/').map(|(dir, _)| dir.to_owned())).collect();
        let listed: BTreeSet<String> = LANGUAGES.iter().map(|l| l.tag.to_owned()).collect();
        assert_eq!(folders, listed);
    }

    /// The system's language tags find the language they mean.
    #[test]
    fn system_languages_match() {
        for (system, expected) in [
            ("en-US", "en"),
            ("en-GB", "en"),
            ("zh-Hans-CN", "zh-CN"),
            ("zh-CN", "zh-CN"),
            ("hi-IN", "hi"),
            ("es-ES", "es"),
            ("es-419", "es"),
            ("es-MX", "es"),
            ("ar-SA", "ar"),
            ("ar-EG", "ar"),
            ("fr-FR", "fr"),
            ("fr-CA", "fr"),
            ("bn-BD", "bn"),
            ("bn-IN", "bn"),
            ("pt-BR", "pt-BR"),
            ("pt-PT", "pt-BR"),
            ("ru-RU", "ru"),
            ("de-DE", "en"),
        ] {
            assert_eq!(LANGUAGES[negotiate(&[system.parse().unwrap()])].tag, expected, "{system}");
        }
    }
}
