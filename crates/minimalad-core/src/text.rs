//! Case-insensitive helpers for Windows paths and names.

pub fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || (!(a.is_ascii() && b.is_ascii()) && a.to_lowercase() == b.to_lowercase())
}

pub fn contains_ignore_case(list: &[String], value: &str) -> bool {
    list.iter().any(|item| eq_ignore_case(item, value))
}

/// Adds `value` unless it is blank or already present. Returns true when the list changed.
pub fn add_unique(list: &mut Vec<String>, value: &str) -> bool {
    if value.trim().is_empty() || contains_ignore_case(list, value) {
        return false;
    }
    list.push(value.to_owned());
    true
}

/// Byte offset of `needle` in `text`, ignoring ASCII case.
pub fn find_ignore_case(text: &str, needle: &str) -> Option<usize> {
    let (text, needle) = (text.as_bytes(), needle.as_bytes());
    if needle.is_empty() {
        return Some(0);
    }
    text.windows(needle.len()).position(|w| w.eq_ignore_ascii_case(needle))
}
