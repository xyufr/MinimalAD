//! The annotation options the user chose, kept for the next screenshot.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Anything not chosen is `None` or absent, and keeps its default. The text format is that of the C# version.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ToolChoices {
    /// 0 to 2 (small, medium, large), by tool name.
    pub sizes: BTreeMap<String, i32>,
    /// `#RRGGBB`, by tool name.
    pub colors: BTreeMap<String, String>,
    pub shape_kind: Option<i32>,
    pub line_kind: Option<i32>,
    pub mosaic_kind: Option<i32>,
    pub mosaic_strength: Option<i32>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Saved {
    sizes: Option<BTreeMap<String, i32>>,
    colors: Option<BTreeMap<String, Option<String>>>,
    shape_kind: Option<i32>,
    line_kind: Option<i32>,
    mosaic_kind: Option<i32>,
    mosaic_strength: Option<i32>,
}

impl ToolChoices {
    pub fn to_text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Reads saved text. What is damaged or out of range is left out.
    pub fn parse(text: &str) -> Self {
        let Ok(Some(saved)) = serde_json::from_str::<Option<Saved>>(text) else { return Self::default() };
        let in_range = |index: Option<i32>, count| index.filter(|i| (0..count).contains(i));
        Self {
            sizes: saved.sizes.unwrap_or_default().into_iter().filter(|(_, v)| (0..=2).contains(v)).collect(),
            colors: saved
                .colors
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(tool, color)| Some((tool, color.filter(|c| parse_color(c).is_some())?)))
                .collect(),
            shape_kind: in_range(saved.shape_kind, 2),
            line_kind: in_range(saved.line_kind, 3),
            mosaic_kind: in_range(saved.mosaic_kind, 7),
            mosaic_strength: in_range(saved.mosaic_strength, 3),
        }
    }
}

/// Red, green and blue of `#RRGGBB`.
pub fn parse_color(text: &str) -> Option<(u8, u8, u8)> {
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    Some(((value >> 16) as u8, (value >> 8) as u8, value as u8))
}

pub fn format_color((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survive_saving_and_keep_only_what_was_chosen() {
        let mut choices = ToolChoices { line_kind: Some(1), mosaic_kind: Some(6), ..Default::default() };
        choices.sizes.insert("Pencil".into(), 0);
        choices.colors.insert("Text".into(), "#1A82FF".into());
        assert_eq!(
            choices.to_text(),
            r##"{"Sizes":{"Pencil":0},"Colors":{"Text":"#1A82FF"},"ShapeKind":null,"LineKind":1,"MosaicKind":6,"MosaicStrength":null}"##
        );
        assert_eq!(ToolChoices::parse(&choices.to_text()), choices);
    }

    #[test]
    fn ignore_damaged_values() {
        for text in [
            "",
            "null",
            "{ not json",
            r#"{"Sizes":{"Pencil":"big"}}"#,
            r#"{"Sizes":null,"Colors":null}"#,
            r##"{"Sizes":{"Pencil":3,"Line":-1},"Colors":{"Text":"red","Line":null,"Shape":"#12345G"},"ShapeKind":2,"LineKind":3,"MosaicKind":7,"MosaicStrength":-1}"##,
        ] {
            assert_eq!(ToolChoices::parse(text), ToolChoices::default(), "{text}");
        }
    }

    #[test]
    fn colors_round_trip() {
        assert_eq!(parse_color("#1a82FF"), Some((0x1A, 0x82, 0xFF)));
        assert_eq!(format_color((0x1A, 0x82, 0xFF)), "#1A82FF");
        assert_eq!(parse_color("#é1234"), None);
    }
}
