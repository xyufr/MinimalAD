//! Language choice and text clean-up.

use minimalad_core::text::eq_ignore_case;

/// The remembered language, otherwise a Chinese or Japanese one: those recognizers also read Latin letters, while the
/// Latin ones turn Chinese text into garbage. `None` when nothing is installed.
pub fn choose_language<'a>(installed: &[&'a str], saved: Option<&str>) -> Option<&'a str> {
    let starts = |prefix: &str| {
        installed.iter().find(|tag| tag.get(..2).is_some_and(|start| start.eq_ignore_ascii_case(prefix)))
    };
    let saved = saved.and_then(|saved| installed.iter().find(|tag| eq_ignore_case(tag, saved)));
    saved.or_else(|| starts("zh")).or_else(|| starts("ja")).or(installed.first()).copied()
}

/// Windows separates every Chinese or Japanese character and full-width punctuation mark with a space; removes only
/// those spaces.
pub fn clean_line(line: &str) -> String {
    let mut result = String::with_capacity(line.len());
    let mut before = None;
    let mut rest = line.chars().peekable();
    while let Some(c) = rest.next() {
        let extra = c == ' '
            && before.zip(rest.peek().copied()).is_some_and(|(before, after)| {
                is_wide_punctuation(before) || is_wide_punctuation(after) || (is_cjk(before) && is_cjk(after))
            });
        if !extra {
            result.push(c);
        }
        before = Some(c);
    }
    result
}

fn is_wide_punctuation(c: char) -> bool {
    matches!(c, '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{3011}' | '\u{FF01}'..='\u{FF0F}' | '\u{FF1A}'..='\u{FF20}')
}

fn is_cjk(c: char) -> bool {
    // The first range includes kana.
    matches!(c, '\u{3005}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_spaces_between_cjk_characters() {
        for (line, expected) in [
            ("使 用 C# 开 发 ， 共 3 项", "使用 C# 开发，共 3 项"),
            ("错 误 代 码 ： 0x80 （ 拒 绝 ）", "错误代码：0x80（拒绝）"),
            ("ひ ら が な", "ひらがな"),
            ("Hello big world", "Hello big world"),
            ("안녕 하세요", "안녕 하세요"),
            ("", ""),
        ] {
            assert_eq!(clean_line(line), expected);
        }
    }

    #[test]
    fn prefers_saved_then_chinese() {
        let installed = ["en-US", "fr-FR", "zh-Hans-CN"];
        assert_eq!(choose_language(&installed, Some("fr-fr")), Some("fr-FR"));
        assert_eq!(choose_language(&installed, None), Some("zh-Hans-CN"));
        assert_eq!(choose_language(&installed, Some("de-DE")), Some("zh-Hans-CN"));
        assert_eq!(choose_language(&["en-US", "JA"], None), Some("JA"));
        assert_eq!(choose_language(&["en-US"], None), Some("en-US"));
        assert_eq!(choose_language(&[], Some("en-US")), None);
    }
}
