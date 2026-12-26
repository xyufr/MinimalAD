use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Language {
    #[default]
    EnUs,
    FrFr,
    ZhCn,
}

impl Language {
    pub const ALL: [Language; 3] = [Language::EnUs, Language::FrFr, Language::ZhCn];

    pub fn from_code(code: &str) -> Self {
        let lower = code.trim().to_ascii_lowercase();
        if lower.starts_with("zh") {
            Self::ZhCn
        } else if lower.starts_with("fr") {
            Self::FrFr
        } else {
            Self::EnUs
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::EnUs => "en-US",
            Self::FrFr => "fr-FR",
            Self::ZhCn => "zh-CN",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::EnUs => "English",
            Self::FrFr => "Français",
            Self::ZhCn => "简体中文",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::EnUs => Self::FrFr,
            Self::FrFr => Self::ZhCn,
            Self::ZhCn => Self::EnUs,
        }
    }

    fn table(self) -> &'static HashMap<String, String> {
        static EN: OnceLock<HashMap<String, String>> = OnceLock::new();
        static FR: OnceLock<HashMap<String, String>> = OnceLock::new();
        static ZH: OnceLock<HashMap<String, String>> = OnceLock::new();
        match self {
            Self::EnUs => EN.get_or_init(|| {
                serde_json::from_str(include_str!("../../../assets/localization/en.json"))
                    .expect("valid en.json")
            }),
            Self::FrFr => FR.get_or_init(|| {
                serde_json::from_str(include_str!("../../../assets/localization/fr.json"))
                    .expect("valid fr.json")
            }),
            Self::ZhCn => ZH.get_or_init(|| {
                serde_json::from_str(include_str!("../../../assets/localization/zh-CN.json"))
                    .expect("valid zh-CN.json")
            }),
        }
    }

    pub fn get<'a>(self, key: &'a str) -> &'a str
    where
        'static: 'a,
    {
        self.table()
            .get(key)
            .map(String::as_str)
            .or_else(|| Self::EnUs.table().get(key).map(String::as_str))
            .unwrap_or(key)
    }

    /// Formats a .NET-style `{0}`, `{1:0.0}`, `{0:N0}` template with positional string arguments.
    pub fn format(self, key: &str, args: &[&str]) -> String {
        format_dotnet_template(self.get(key), args)
    }
}

/// Replaces `{idx}` and `{idx:spec}` placeholders with the corresponding arg.
pub fn format_dotnet_template(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                out.push('{');
                i += 2;
                continue;
            }
            if let Some(rel_end) = template[i + 1..].find('}') {
                let inner = &template[i + 1..i + 1 + rel_end];
                let idx_str = inner.split(':').next().unwrap_or("");
                if let Ok(idx) = idx_str.parse::<usize>()
                    && let Some(val) = args.get(idx)
                {
                    out.push_str(val);
                    i += rel_end + 2;
                    continue;
                }
            }
        } else if bytes[i] == b'}' && i + 1 < bytes.len() && bytes[i + 1] == b'}' {
            out.push('}');
            i += 2;
            continue;
        }
        let ch = template[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn extract_placeholders(s: &str) -> BTreeSet<usize> {
        let mut set = BTreeSet::new();
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'{'
                && let Some(end) = s[i + 1..].find('}')
            {
                let inner = &s[i + 1..i + 1 + end];
                if let Ok(idx) = inner.split(':').next().unwrap_or("").parse::<usize>() {
                    set.insert(idx);
                }
                i += end + 2;
                continue;
            }
            i += 1;
        }
        set
    }

    #[test]
    fn all_languages_have_identical_keys_and_placeholders() {
        assert_eq!(Language::default(), Language::EnUs);
        let en = Language::EnUs.table();
        assert!(en.len() >= 540);
        let en_keys: BTreeSet<_> = en.keys().collect();

        for lang in [Language::FrFr, Language::ZhCn] {
            let tbl = lang.table();
            let keys: BTreeSet<_> = tbl.keys().collect();
            assert_eq!(en_keys, keys, "key mismatch for {:?}", lang);
            for (k, en_val) in en {
                let other_val = tbl.get(k).unwrap();
                assert!(!other_val.is_empty(), "empty value for {k} in {:?}", lang);
                assert_eq!(
                    extract_placeholders(en_val),
                    extract_placeholders(other_val),
                    "placeholder mismatch for {k} in {:?}",
                    lang
                );
            }
        }
    }

    #[test]
    fn dotnet_template_formatting_works() {
        assert_eq!(
            format_dotnet_template(
                "Scanned {0:N0} files, {1} in {2:0.0} s.",
                &["1,200", "4.5 GB", "1.8"]
            ),
            "Scanned 1,200 files, 4.5 GB in 1.8 s."
        );
    }
}
