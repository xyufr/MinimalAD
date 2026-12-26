//! The three UI languages. The texts are embedded and only the active language is kept in memory.

use std::sync::RwLock;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::format::{Arg, NumberStyle, fill};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Language {
    English = 0,
    French = 1,
    Chinese = 2,
}

impl Language {
    pub const ALL: [Language; 3] = [Language::English, Language::French, Language::Chinese];

    /// The code the C# version stores in `config.json`.
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en-US",
            Language::French => "fr-FR",
            Language::Chinese => "zh-CN",
        }
    }

    pub fn native_name(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::French => "Français",
            Language::Chinese => "简体中文",
        }
    }

    /// Any `fr*` or `zh*` code is accepted; everything else is English.
    pub fn from_code(code: &str) -> Self {
        match code.get(..2).map(str::to_ascii_lowercase).as_deref() {
            Some("zh") => Language::Chinese,
            Some("fr") => Language::French,
            _ => Language::English,
        }
    }

    pub fn number_style(self) -> NumberStyle {
        match self {
            Language::French => NumberStyle { group: "\u{202f}", decimal: "," },
            _ => crate::format::INVARIANT,
        }
    }

    /// The translations of the C# version, then the texts that each part of the native version added.
    fn sources(self) -> [&'static str; 8] {
        match self {
            Language::English => sources!("en"),
            Language::French => sources!("fr"),
            Language::Chinese => sources!("zh-CN"),
        }
    }
}

macro_rules! sources {
    ($language:literal) => {
        [
            include_str!(concat!("../../../assets/localization/", $language, ".json")),
            sources!("shell", $language),
            sources!("monitor", $language),
            sources!("tools", $language),
            sources!("security", $language),
            sources!("capture", $language),
            sources!("recording", $language),
            sources!("setup", $language),
        ]
    };
    ($area:literal, $language:literal) => {
        include_str!(concat!("../../../assets/localization/", $area, "/", $language, ".json"))
    };
}
use sources;

/// Sorted by key. Leaked on purpose: a language is loaded at most once, so `t` can hand out `&'static str`.
type Table = &'static [(&'static str, &'static str)];

static TABLES: RwLock<[Option<Table>; 3]> = RwLock::new([None; 3]);
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn current() -> Language {
    Language::ALL[usize::from(CURRENT.load(Ordering::Relaxed)).min(2)]
}

pub fn set_language(language: Language) {
    CURRENT.store(language as u8, Ordering::Relaxed);
}

/// Between the parts of a list that is one sentence.
pub fn list_separator() -> &'static str {
    match current() {
        Language::English => "; ",
        Language::French => "\u{202F}; ",
        Language::Chinese => "；",
    }
}

fn table(language: Language) -> Table {
    let index = language as usize;
    if let Some(table) = TABLES.read().unwrap_or_else(|e| e.into_inner())[index] {
        return table;
    }
    let mut tables = TABLES.write().unwrap_or_else(|e| e.into_inner());
    if let Some(table) = tables[index] {
        return table;
    }
    let mut parsed = std::collections::BTreeMap::<String, String>::new();
    for source in language.sources() {
        let part: std::collections::BTreeMap<String, String> =
            serde_json::from_str(source).expect("embedded translations are checked by a test");
        parsed.extend(part);
    }
    let entries: Vec<(&'static str, &'static str)> =
        parsed.into_iter().map(|(k, v)| (&*k.leak(), &*v.leak())).collect();
    let table: Table = entries.leak();
    tables[index] = Some(table);
    table
}

/// The text for `key` in the current language, or the key itself when it is unknown.
pub fn t(key: &str) -> &'static str {
    lookup(current(), key).or_else(|| lookup(Language::English, key)).unwrap_or_else(|| {
        debug_assert!(false, "missing translation: {key}");
        "?"
    })
}

fn lookup(language: Language, key: &str) -> Option<&'static str> {
    let table = table(language);
    table.binary_search_by(|(k, _)| (*k).cmp(key)).ok().map(|i| table[i].1)
}

/// The text for `key` with its `{0}` placeholders filled.
pub fn tf(key: &str, args: &[Arg<'_>]) -> String {
    fill(t(key), args, current().number_style())
}

/// `tf!("Key", a, b)` with any mix of texts and numbers.
#[macro_export]
macro_rules! tf {
    ($key:expr $(, $arg:expr)* $(,)?) => {
        $crate::i18n::tf($key, &[$($crate::format::Arg::from($arg)),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(text: &str) -> Vec<String> {
        let mut found: Vec<String> = text
            .split('{')
            .skip(1)
            .filter_map(|p| p.split(['}', ':']).next())
            .filter(|p| p.parse::<u32>().is_ok())
            .map(str::to_owned)
            .collect();
        found.sort();
        found.dedup();
        found
    }

    #[test]
    fn every_language_has_the_same_keys_and_placeholders() {
        let english = table(Language::English);
        for language in [Language::French, Language::Chinese] {
            let other = table(language);
            let keys = |t: Table| t.iter().map(|(k, _)| *k).collect::<Vec<_>>();
            assert_eq!(keys(english), keys(other));
            for ((key, a), (_, b)) in english.iter().zip(other) {
                assert_eq!(placeholders(a), placeholders(b), "{key} in {language:?}");
                assert!(!b.trim().is_empty(), "{key} is empty in {language:?}");
            }
        }
    }

    #[test]
    fn no_text_is_defined_twice() {
        for language in Language::ALL {
            let count = |s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).unwrap().len();
            assert_eq!(language.sources().map(count).iter().sum::<usize>(), table(language).len(), "{language:?}");
        }
    }

    #[test]
    fn reads_language_codes() {
        assert_eq!(Language::from_code("fr-CA"), Language::French);
        assert_eq!(Language::from_code("ZH-hans"), Language::Chinese);
        assert_eq!(Language::from_code(""), Language::English);
        assert_eq!(Language::from_code("é"), Language::English);
    }
}
