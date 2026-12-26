use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum AppTheme {
    #[default]
    Light,
    Sunny,
    Dark,
}

impl AppTheme {
    pub const ALL: [AppTheme; 3] = [AppTheme::Light, AppTheme::Sunny, AppTheme::Dark];

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "sunny" => Self::Sunny,
            "dark" => Self::Dark,
            _ => Self::Light,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Sunny => "Sunny",
            Self::Dark => "Dark",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Light => Self::Sunny,
            Self::Sunny => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    pub fn palette(self) -> &'static ThemePalette {
        static LIGHT: OnceLock<ThemePalette> = OnceLock::new();
        static SUNNY: OnceLock<ThemePalette> = OnceLock::new();
        static DARK: OnceLock<ThemePalette> = OnceLock::new();
        match self {
            Self::Light => LIGHT.get_or_init(|| {
                let raw: RawThemeJson =
                    serde_json::from_str(include_str!("../../../assets/themes/light.json"))
                        .expect("valid embedded light theme");
                ThemePalette::from_raw(&raw)
            }),
            Self::Sunny => SUNNY.get_or_init(|| {
                let raw: RawThemeJson =
                    serde_json::from_str(include_str!("../../../assets/themes/sunny.json"))
                        .expect("valid embedded sunny theme");
                ThemePalette::from_raw(&raw)
            }),
            Self::Dark => DARK.get_or_init(|| {
                let raw: RawThemeJson =
                    serde_json::from_str(include_str!("../../../assets/themes/dark.json"))
                        .expect("valid embedded dark theme");
                ThemePalette::from_raw(&raw)
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ColorRgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ColorRgba {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub fn parse_hex(s: &str) -> Option<Self> {
        let hex = s.trim().strip_prefix('#')?;
        match hex.len() {
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                // WPF #AARRGGBB convention
                let a = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let r = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let g = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let b = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Self::rgba(r, g, b, a))
            }
            _ => None,
        }
    }

    pub fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub fn to_f32_rgba(self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        ]
    }

    /// Win32 COLORREF (`0x00BBGGRR`).
    pub const fn to_colorref(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }

    /// Premultiplied BGRA u32 for 32bpp DIB sections (`UpdateLayeredWindow`).
    pub const fn to_premultiplied_bgra(self) -> u32 {
        let a = self.a as u32;
        let r = (self.r as u32 * a + 127) / 255;
        let g = (self.g as u32 * a + 127) / 255;
        let b = (self.b as u32 * a + 127) / 255;
        b | (g << 8) | (r << 16) | (a << 24)
    }

    /// Darkens bright metric colors on a light taskbar for legibility (matches C# WCAG tweak).
    pub fn darken_for_light_taskbar(self) -> Self {
        let brightness =
            (0.299 * self.r as f32 + 0.587 * self.g as f32 + 0.114 * self.b as f32) / 255.0;
        if brightness > 0.52 {
            let factor = 0.68;
            Self::rgba(
                (self.r as f32 * factor) as u8,
                (self.g as f32 * factor) as u8,
                (self.b as f32 * factor) as u8,
                self.a,
            )
        } else {
            self
        }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let inv = 1.0 - t;
        Self::rgba(
            (self.r as f32 * inv + other.r as f32 * t).round() as u8,
            (self.g as f32 * inv + other.g as f32 * t).round() as u8,
            (self.b as f32 * inv + other.b as f32 * t).round() as u8,
            (self.a as f32 * inv + other.a as f32 * t).round() as u8,
        )
    }
}

pub fn normalize_hex_color(raw: &str, fallback: &str) -> String {
    if let Some(c) = ColorRgba::parse_hex(raw) {
        format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
    } else {
        fallback.to_string()
    }
}

#[derive(Debug, Deserialize)]
struct RawThemeJson {
    name: String,
    is_dark: bool,
    use_mica: bool,
    #[serde(flatten)]
    colors: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ThemePalette {
    pub name: String,
    pub is_dark: bool,
    pub use_mica: bool,
    pub bg_primary: ColorRgba,
    pub bg_sidebar: ColorRgba,
    pub bg_card: ColorRgba,
    pub border_subtle: ColorRgba,
    pub text_primary: ColorRgba,
    pub text_secondary: ColorRgba,
    pub text_muted: ColorRgba,
    pub accent_primary: ColorRgba,
    pub accent_text: ColorRgba,
    pub accent_teal: ColorRgba,
    pub on_accent: ColorRgba,
    pub button_hover_overlay: ColorRgba,
    pub button_pressed_overlay: ColorRgba,
    pub secondary_button_bg: ColorRgba,
    pub secondary_button_fg: ColorRgba,
    pub tab_hover_bg: ColorRgba,
    pub selected_bg: ColorRgba,
    pub selected_fg: ColorRgba,
    pub selected_focus_bg: ColorRgba,
    pub hover_bg: ColorRgba,
    pub input_bg: ColorRgba,
    pub input_border: ColorRgba,
    pub input_hover_border: ColorRgba,
    pub popup_bg: ColorRgba,
    pub row_alt_bg: ColorRgba,
    pub grid_line: ColorRgba,
    pub grid_header_bg: ColorRgba,
    pub grid_header_fg: ColorRgba,
    pub scroll_thumb: ColorRgba,
    pub badge_warn_bg: ColorRgba,
    pub badge_warn_fg: ColorRgba,
    pub badge_ok_bg: ColorRgba,
    pub badge_ok_fg: ColorRgba,
    pub badge_info_bg: ColorRgba,
    pub badge_info_fg: ColorRgba,
    pub badge_neutral_bg: ColorRgba,
    pub badge_neutral_fg: ColorRgba,
    pub hero_icon: ColorRgba,
    pub hero_title: ColorRgba,
    pub hero_text: ColorRgba,
    pub hero_primary_bg: ColorRgba,
    pub hero_primary_fg: ColorRgba,
    pub hero_secondary_bg: ColorRgba,
    pub hero_secondary_fg: ColorRgba,
    pub hero_tertiary_bg: ColorRgba,
    pub hero_tertiary_fg: ColorRgba,
    pub hero_grad_start: ColorRgba,
    pub hero_grad_mid: ColorRgba,
    pub hero_grad_end: ColorRgba,
    pub fly_bg: ColorRgba,
    pub fly_card: ColorRgba,
    pub fly_border: ColorRgba,
    pub fly_text: ColorRgba,
    pub fly_sub_text: ColorRgba,
    pub fly_pill_bg: ColorRgba,
    pub fly_track: ColorRgba,
}

impl ThemePalette {
    fn from_raw(raw: &RawThemeJson) -> Self {
        let get = |k: &str| -> ColorRgba {
            raw.colors
                .get(k)
                .and_then(|v| ColorRgba::parse_hex(v))
                .unwrap_or_else(|| panic!("missing or invalid theme color key: {k}"))
        };
        Self {
            name: raw.name.clone(),
            is_dark: raw.is_dark,
            use_mica: raw.use_mica,
            bg_primary: get("bg_primary"),
            bg_sidebar: get("bg_sidebar"),
            bg_card: get("bg_card"),
            border_subtle: get("border_subtle"),
            text_primary: get("text_primary"),
            text_secondary: get("text_secondary"),
            text_muted: get("text_muted"),
            accent_primary: get("accent_primary"),
            accent_text: get("accent_text"),
            accent_teal: get("accent_teal"),
            on_accent: get("on_accent"),
            button_hover_overlay: get("button_hover_overlay"),
            button_pressed_overlay: get("button_pressed_overlay"),
            secondary_button_bg: get("secondary_button_bg"),
            secondary_button_fg: get("secondary_button_fg"),
            tab_hover_bg: get("tab_hover_bg"),
            selected_bg: get("selected_bg"),
            selected_fg: get("selected_fg"),
            selected_focus_bg: get("selected_focus_bg"),
            hover_bg: get("hover_bg"),
            input_bg: get("input_bg"),
            input_border: get("input_border"),
            input_hover_border: get("input_hover_border"),
            popup_bg: get("popup_bg"),
            row_alt_bg: get("row_alt_bg"),
            grid_line: get("grid_line"),
            grid_header_bg: get("grid_header_bg"),
            grid_header_fg: get("grid_header_fg"),
            scroll_thumb: get("scroll_thumb"),
            badge_warn_bg: get("badge_warn_bg"),
            badge_warn_fg: get("badge_warn_fg"),
            badge_ok_bg: get("badge_ok_bg"),
            badge_ok_fg: get("badge_ok_fg"),
            badge_info_bg: get("badge_info_bg"),
            badge_info_fg: get("badge_info_fg"),
            badge_neutral_bg: get("badge_neutral_bg"),
            badge_neutral_fg: get("badge_neutral_fg"),
            hero_icon: get("hero_icon"),
            hero_title: get("hero_title"),
            hero_text: get("hero_text"),
            hero_primary_bg: get("hero_primary_bg"),
            hero_primary_fg: get("hero_primary_fg"),
            hero_secondary_bg: get("hero_secondary_bg"),
            hero_secondary_fg: get("hero_secondary_fg"),
            hero_tertiary_bg: get("hero_tertiary_bg"),
            hero_tertiary_fg: get("hero_tertiary_fg"),
            hero_grad_start: get("hero_grad_start"),
            hero_grad_mid: get("hero_grad_mid"),
            hero_grad_end: get("hero_grad_end"),
            fly_bg: get("fly_bg"),
            fly_card: get("fly_card"),
            fly_border: get("fly_border"),
            fly_text: get("fly_text"),
            fly_sub_text: get("fly_sub_text"),
            fly_pill_bg: get("fly_pill_bg"),
            fly_track: get("fly_track"),
        }
    }
}

/// Threshold-based metric colors matching MinimalAD C# `MetricColorRules`.
pub struct MetricColorRules;

impl MetricColorRules {
    pub fn general_color_hex<'a>(
        percent: f64,
        low: &'a str,
        med: &'a str,
        high: &'a str,
        crit: &'a str,
    ) -> &'a str {
        if percent < 50.0 {
            low
        } else if percent < 70.0 {
            med
        } else if percent < 90.0 {
            high
        } else {
            crit
        }
    }

    pub fn defender_color_hex<'a>(
        cpu_percent: f64,
        low: &'a str,
        med: &'a str,
        high: &'a str,
        crit: &'a str,
    ) -> &'a str {
        if cpu_percent < 5.0 {
            low
        } else if cpu_percent < 15.0 {
            med
        } else if cpu_percent < 30.0 {
            high
        } else {
            crit
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_three_themes_load_with_identical_keys() {
        let light: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(include_str!("../../../assets/themes/light.json")).unwrap();
        let sunny: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(include_str!("../../../assets/themes/sunny.json")).unwrap();
        let dark: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(include_str!("../../../assets/themes/dark.json")).unwrap();

        let keys_l: std::collections::BTreeSet<_> = light.keys().collect();
        let keys_s: std::collections::BTreeSet<_> = sunny.keys().collect();
        let keys_d: std::collections::BTreeSet<_> = dark.keys().collect();
        assert_eq!(keys_l, keys_s);
        assert_eq!(keys_l, keys_d);

        for theme in AppTheme::ALL {
            let p = theme.palette();
            assert!(!p.name.is_empty());
        }
    }

    #[test]
    fn metric_color_thresholds_match_csharp() {
        let (l, m, h, c) = ("#10B981", "#EAB308", "#F97316", "#EF4444");
        assert_eq!(MetricColorRules::general_color_hex(0.0, l, m, h, c), l);
        assert_eq!(MetricColorRules::general_color_hex(49.9, l, m, h, c), l);
        assert_eq!(MetricColorRules::general_color_hex(50.0, l, m, h, c), m);
        assert_eq!(MetricColorRules::general_color_hex(69.9, l, m, h, c), m);
        assert_eq!(MetricColorRules::general_color_hex(70.0, l, m, h, c), h);
        assert_eq!(MetricColorRules::general_color_hex(89.9, l, m, h, c), h);
        assert_eq!(MetricColorRules::general_color_hex(90.0, l, m, h, c), c);

        assert_eq!(MetricColorRules::defender_color_hex(4.9, l, m, h, c), l);
        assert_eq!(MetricColorRules::defender_color_hex(5.0, l, m, h, c), m);
        assert_eq!(MetricColorRules::defender_color_hex(14.9, l, m, h, c), m);
        assert_eq!(MetricColorRules::defender_color_hex(15.0, l, m, h, c), h);
        assert_eq!(MetricColorRules::defender_color_hex(29.9, l, m, h, c), h);
        assert_eq!(MetricColorRules::defender_color_hex(30.0, l, m, h, c), c);
    }
}
