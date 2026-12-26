//! Colors of the three themes, plus the Windows settings that change how things look and move.

use std::cell::Cell;

use minimalad_renderer::Color;
use minimalad_win32::registry::{Hive, Key};
use windows::Win32::Graphics::Gdi::{
    COLOR_BTNFACE, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor,
    SYS_COLOR_INDEX,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::BOOL;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Light,
    Sunny,
    Dark,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::Light, Theme::Sunny, Theme::Dark];

    /// The name stored in the registry, shared with the C# version. Also the end of the translation key.
    pub fn name(self) -> &'static str {
        match self {
            Theme::Light => "Light",
            Theme::Sunny => "Sunny",
            Theme::Dark => "Dark",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(name.trim()))
    }
}

/// Every color a page may use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub background: Color,
    pub sidebar: Color,
    pub card: Color,
    pub card_border: Color,
    pub shadow: Color,
    pub text: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub accent: Color,
    /// Accent for text and thin lines, readable on a card.
    pub accent_text: Color,
    pub on_accent: Color,
    pub hover: Color,
    pub pressed: Color,
    pub button: Color,
    pub button_text: Color,
    pub button_border: Color,
    pub selected: Color,
    pub selected_text: Color,
    pub input: Color,
    pub input_border: Color,
    pub popup: Color,
    pub popup_border: Color,
    pub row_alternate: Color,
    pub grid_line: Color,
    pub header: Color,
    pub header_text: Color,
    pub scroll_thumb: Color,
    pub track: Color,
    pub warn: Color,
    pub warn_text: Color,
    pub ok: Color,
    pub ok_text: Color,
    pub info: Color,
    pub info_text: Color,
    pub danger: Color,
    pub danger_text: Color,
    pub neutral: Color,
    pub neutral_text: Color,
    pub hero: [Color; 3],
    pub hero_icon: Color,
    pub hero_title: Color,
    pub hero_text: Color,
    pub hero_button: Color,
    pub hero_button_text: Color,
    pub hero_button2: Color,
    pub hero_button2_text: Color,
    /// Data series, distinguishable from each other and on a card.
    pub series: [Color; 6],
}

const fn c(rgb: u32) -> Color {
    Color::rgb(rgb)
}

const LIGHT: Palette = Palette {
    dark: false,
    background: c(0xF3F6FA),
    sidebar: c(0xEBF0F7),
    card: c(0xFFFFFF),
    card_border: c(0xE2E8F0),
    shadow: Color(0x140F2A4A),
    text: c(0x0F172A),
    text_secondary: c(0x475569),
    text_muted: c(0x64748B),
    accent: c(0x255ADA),
    accent_text: c(0x1F50C8),
    on_accent: c(0xFFFFFF),
    hover: Color(0x120B2557),
    pressed: Color(0x240B2557),
    button: c(0xF4F7FC),
    button_text: c(0x1E3A66),
    button_border: c(0xD3DDEB),
    selected: c(0xDCE8FF),
    selected_text: c(0x174FC3),
    input: c(0xFFFFFF),
    input_border: c(0xC6D3E5),
    popup: c(0xFFFFFF),
    popup_border: c(0xD3DDEB),
    row_alternate: c(0xF8FAFE),
    grid_line: c(0xEDF1F7),
    header: c(0xF1F5FB),
    header_text: c(0x405576),
    scroll_thumb: c(0xA9B7CB),
    track: c(0xE2E8F0),
    warn: c(0xFEF3C7),
    warn_text: c(0x92400E),
    ok: c(0xD1FAE5),
    ok_text: c(0x065F46),
    info: c(0xE0F2FE),
    info_text: c(0x075985),
    danger: c(0xC42B1C),
    danger_text: c(0xB42318),
    neutral: c(0xE8EDF4),
    neutral_text: c(0x475569),
    hero: [c(0x112750), c(0x1C4484), c(0x145970)],
    hero_icon: c(0x75E6D1),
    hero_title: c(0xFFFFFF),
    hero_text: c(0xDDEBFF),
    hero_button: c(0x74E5D2),
    hero_button_text: c(0x083A42),
    hero_button2: Color(0x2EFFFFFF),
    hero_button2_text: c(0xFFFFFF),
    series: [c(0x2563EB), c(0xD9620C), c(0x0E9F6E), c(0x9333EA), c(0xDB2777), c(0x0891B2)],
};

const SUNNY: Palette = Palette {
    dark: false,
    background: c(0xFBF4E3),
    sidebar: c(0xF6EBCF),
    card: c(0xFFFCF4),
    card_border: c(0xEEDFBB),
    shadow: Color(0x14704A08),
    text: c(0x2B2109),
    text_secondary: c(0x66542B),
    text_muted: c(0x7D6A3E),
    accent: c(0xB4540A),
    accent_text: c(0xA34A07),
    on_accent: c(0xFFFDF6),
    hover: Color(0x14704A08),
    pressed: Color(0x28704A08),
    button: c(0xFDF6E3),
    button_text: c(0x5A3F0C),
    button_border: c(0xE6D3A2),
    selected: c(0xFBE2B0),
    selected_text: c(0x7F3A05),
    input: c(0xFFFEFA),
    input_border: c(0xDFC88F),
    popup: c(0xFFFDF7),
    popup_border: c(0xE6D3A2),
    row_alternate: c(0xFDF8EA),
    grid_line: c(0xF3E8CB),
    header: c(0xFAF0D8),
    header_text: c(0x66542B),
    scroll_thumb: c(0xCDB676),
    track: c(0xF0E2BD),
    warn: c(0xFCE1A4),
    warn_text: c(0x823708),
    ok: c(0xE0EBBF),
    ok_text: c(0x3A5110),
    info: c(0xDDEBE4),
    info_text: c(0x1D555E),
    danger: c(0xB3261E),
    danger_text: c(0xA32218),
    neutral: c(0xF1E5C6),
    neutral_text: c(0x66542B),
    hero: [c(0xF6D48A), c(0xF9DFA6), c(0xFBE9C4)],
    hero_icon: c(0xB4540A),
    hero_title: c(0x2B2109),
    hero_text: c(0x54421A),
    hero_button: c(0xB4540A),
    hero_button_text: c(0xFFFDF6),
    hero_button2: Color(0xB3FFFDF6),
    hero_button2_text: c(0x5A3F0C),
    series: [c(0xC2570C), c(0x1D7A8C), c(0x5B7A12), c(0x9B4DCA), c(0xB3261E), c(0x8B6719)],
};

const DARK: Palette = Palette {
    dark: true,
    background: c(0x16191F),
    sidebar: c(0x111419),
    card: c(0x1F242D),
    card_border: c(0x2D3440),
    shadow: Color(0x38000000),
    text: c(0xE8EDF5),
    text_secondary: c(0xA9B5C7),
    text_muted: c(0x8793A6),
    accent: c(0x3568D8),
    accent_text: c(0x8AB0FF),
    on_accent: c(0xFFFFFF),
    hover: Color(0x14FFFFFF),
    pressed: Color(0x0AFFFFFF),
    button: c(0x2A313D),
    button_text: c(0xDCE6F5),
    button_border: c(0x394253),
    selected: c(0x263A63),
    selected_text: c(0xB3CCFF),
    input: c(0x181C23),
    input_border: c(0x3B4556),
    popup: c(0x262C37),
    popup_border: c(0x3B4556),
    row_alternate: c(0x222831),
    grid_line: c(0x2A313C),
    header: c(0x252B35),
    header_text: c(0xB4C2D6),
    scroll_thumb: c(0x566175),
    track: c(0x343C4A),
    warn: c(0x45330F),
    warn_text: c(0xFCD97A),
    ok: c(0x10392E),
    ok_text: c(0x7FE3BF),
    info: c(0x12344A),
    info_text: c(0x8BD0F7),
    danger: c(0xC42B1C),
    danger_text: c(0xFF9C8F),
    neutral: c(0x303846),
    neutral_text: c(0xB4C2D6),
    hero: [c(0x14233F), c(0x1B3560), c(0x124352)],
    hero_icon: c(0x75E6D1),
    hero_title: c(0xFFFFFF),
    hero_text: c(0xDDEBFF),
    hero_button: c(0x74E5D2),
    hero_button_text: c(0x083A42),
    hero_button2: Color(0x26FFFFFF),
    hero_button2_text: c(0xFFFFFF),
    series: [c(0x6BA1FF), c(0xFFA657), c(0x4AD6A7), c(0xC792FF), c(0xFF85B3), c(0x5CD3E8)],
};

thread_local! {
    static THEME: Cell<Theme> = const { Cell::new(Theme::Light) };
    static SYSTEM: Cell<System> = const { Cell::new(System { high_contrast: None, animations: true, transparency: true }) };
}

#[derive(Clone, Copy)]
struct System {
    high_contrast: Option<Palette>,
    animations: bool,
    transparency: bool,
}

/// Colors to draw with right now.
pub fn palette() -> Palette {
    SYSTEM.get().high_contrast.unwrap_or_else(|| palette_of(THEME.get()))
}

pub fn palette_of(theme: Theme) -> Palette {
    match theme {
        Theme::Light => LIGHT,
        Theme::Sunny => SUNNY,
        Theme::Dark => DARK,
    }
}

pub fn current() -> Theme {
    THEME.get()
}

pub fn set_theme(theme: Theme) {
    THEME.set(theme);
}

/// False when animations are turned off in Windows, or in battery saver.
pub fn animations_enabled() -> bool {
    SYSTEM.get().animations
}

/// False with transparency effects turned off, in battery saver and in high contrast.
pub fn transparency_enabled() -> bool {
    SYSTEM.get().transparency
}

pub fn is_high_contrast() -> bool {
    SYSTEM.get().high_contrast.is_some()
}

/// Reads the Windows settings again. Called at startup and on `WM_SETTINGCHANGE` and power changes.
pub fn refresh_system_settings() {
    let mut animations = BOOL(1);
    let mut contrast = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    let mut power = SYSTEM_POWER_STATUS::default();
    const NO_UPDATE: SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    // SAFETY: each buffer is the structure its query fills in.
    let high_contrast = unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut animations).cast()), NO_UPDATE);
        let _ = GetSystemPowerStatus(&mut power);
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, contrast.cbSize, Some((&raw mut contrast).cast()), NO_UPDATE).is_ok()
            && contrast.dwFlags.contains(HCF_HIGHCONTRASTON)
    };
    let saver = power.SystemStatusFlag == 1;
    let transparency = Key::open(Hive::CurrentUser, r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.dword("EnableTransparency"))
        != Some(0);
    SYSTEM.set(System {
        high_contrast: high_contrast.then(high_contrast_palette),
        animations: animations.as_bool() && !saver,
        transparency: transparency && !saver && !high_contrast,
    });
}

fn system_color(index: SYS_COLOR_INDEX) -> Color {
    // SAFETY: reads a system value; unknown indices return 0.
    let [r, g, b, _] = unsafe { GetSysColor(index) }.to_le_bytes();
    Color(u32::from_be_bytes([255, r, g, b]))
}

fn high_contrast_palette() -> Palette {
    let (window, text) = (system_color(COLOR_WINDOW), system_color(COLOR_WINDOWTEXT));
    let (accent, on_accent) = (system_color(COLOR_HIGHLIGHT), system_color(COLOR_HIGHLIGHTTEXT));
    let (face, gray) = (system_color(COLOR_BTNFACE), system_color(COLOR_GRAYTEXT));
    Palette {
        dark: window.luminance() < 0.5,
        background: window,
        sidebar: window,
        card: window,
        card_border: text,
        shadow: Color::TRANSPARENT,
        text,
        text_secondary: text,
        text_muted: gray,
        accent,
        accent_text: accent,
        on_accent,
        hover: accent.fade(0.35),
        pressed: accent.fade(0.55),
        button: face,
        button_text: text,
        button_border: text,
        selected: accent,
        selected_text: on_accent,
        input: window,
        input_border: text,
        popup: window,
        popup_border: text,
        row_alternate: window,
        grid_line: gray,
        header: window,
        header_text: text,
        scroll_thumb: text,
        track: gray,
        warn: window,
        warn_text: text,
        ok: window,
        ok_text: text,
        info: window,
        info_text: text,
        danger: accent,
        danger_text: text,
        neutral: window,
        neutral_text: text,
        hero: [window; 3],
        hero_icon: accent,
        hero_title: text,
        hero_text: text,
        hero_button: accent,
        hero_button_text: on_accent,
        hero_button2: face,
        hero_button2_text: text,
        series: [accent, text, gray, accent, text, gray],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG AA asks for 4.5 for normal text.
    #[test]
    fn text_is_readable_in_every_theme() {
        for theme in Theme::ALL {
            let p = palette_of(theme);
            let pairs = [
                ("text/card", p.text, p.card),
                ("text/background", p.text, p.background),
                ("secondary/card", p.text_secondary, p.card),
                ("secondary/background", p.text_secondary, p.background),
                ("secondary/sidebar", p.text_secondary, p.sidebar),
                ("muted/card", p.text_muted, p.card),
                ("accent/card", p.accent_text, p.card),
                ("on accent", p.on_accent, p.accent),
                ("button", p.button_text, p.button),
                ("selected", p.selected_text, p.selected),
                ("header", p.header_text, p.header),
                ("warn", p.warn_text, p.warn),
                ("ok", p.ok_text, p.ok),
                ("info", p.info_text, p.info),
                ("neutral", p.neutral_text, p.neutral),
                ("danger/card", p.danger_text, p.card),
                ("hero title", p.hero_title, p.hero[1]),
                ("hero text", p.hero_text, p.hero[2]),
                ("hero button", p.hero_button_text, p.hero_button),
            ];
            for (name, text, background) in pairs {
                let ratio = text.contrast(background);
                assert!(ratio >= 4.5, "{name} in {theme:?}: {ratio:.2}");
            }
            for color in p.series {
                assert!(color.contrast(p.card) >= 3.0, "series {color:?} in {theme:?}");
            }
        }
    }

    #[test]
    fn reads_theme_names_of_the_csharp_version() {
        assert_eq!(Theme::from_name("sunny"), Some(Theme::Sunny));
        assert_eq!(Theme::from_name("Neon"), None);
    }
}
