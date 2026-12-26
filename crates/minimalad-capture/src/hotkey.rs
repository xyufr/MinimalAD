//! Global key combination that starts a screenshot or a recording.

/// Same values as the Win32 `MOD_` flags and the .NET `ModifierKeys`.
pub const ALT: u32 = 1;
pub const CONTROL: u32 = 2;
pub const SHIFT: u32 = 4;
pub const WINDOWS: u32 = 8;

const VK_PAUSE: u16 = 0x13;
const VK_SNAPSHOT: u16 = 0x2C;
const VK_INSERT: u16 = 0x2D;
const VK_SCROLL: u16 = 0x91;
const VK_F1: u16 = 0x70;
const VK_NUMPAD0: u16 = 0x60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    /// Windows virtual key code.
    pub key: u16,
}

impl Hotkey {
    pub const SCREENSHOT_DEFAULT: Hotkey = Hotkey { modifiers: 0, key: VK_F1 };
    pub const RECORDING_DEFAULT: Hotkey = Hotkey { modifiers: CONTROL, key: VK_F1 };

    /// A global hotkey is taken away from every other program, so keys used for typing need Ctrl or Alt.
    pub fn is_allowed(self) -> bool {
        match self.key {
            0x70..=0x87 | VK_SNAPSHOT | VK_PAUSE | VK_SCROLL => true,
            0x30..=0x39 | 0x41..=0x5A | 0x60..=0x69 | VK_INSERT => self.modifiers & (CONTROL | ALT) != 0,
            _ => false,
        }
    }

    pub fn display_text(self) -> String {
        let key = match self.key {
            VK_SNAPSHOT => "PrtSc".into(),
            VK_SCROLL => "Scroll Lock".into(),
            0x30..=0x39 => char::from(self.key as u8).to_string(),
            key => key_name(key).unwrap_or_default(),
        };
        format_modifiers(self.modifiers) + &key
    }

    /// Reads the saved form, for example `Alt, Control|F1`. `None` when it is damaged or not allowed.
    pub fn parse(text: &str) -> Option<Self> {
        let (modifiers, key) = text.split_once('|')?;
        let hotkey = Self { modifiers: parse_modifiers(modifiers)?, key: parse_key(key.trim())? };
        hotkey.is_allowed().then_some(hotkey)
    }

    pub fn to_text(self) -> String {
        let names: Vec<_> = MODIFIERS.iter().filter(|(flag, _)| self.modifiers & flag != 0).map(|(_, n)| *n).collect();
        let modifiers = if names.is_empty() { "None".into() } else { names.join(", ") };
        format!("{modifiers}|{}", key_name(self.key).unwrap_or_default())
    }
}

const MODIFIERS: [(u32, &str); 4] = [(ALT, "Alt"), (CONTROL, "Control"), (SHIFT, "Shift"), (WINDOWS, "Windows")];

pub fn format_modifiers(modifiers: u32) -> String {
    [(CONTROL, "Ctrl+"), (ALT, "Alt+"), (SHIFT, "Shift+")]
        .iter()
        .filter(|(flag, _)| modifiers & flag != 0)
        .map(|(_, name)| *name)
        .collect()
}

fn parse_modifiers(text: &str) -> Option<u32> {
    if let Ok(value) = text.trim().parse::<u32>() {
        return (value < 16).then_some(value);
    }
    text.split(',').try_fold(0, |all, name| match name.trim() {
        "None" => Some(all),
        name => MODIFIERS.iter().find(|(_, n)| *n == name).map(|(flag, _)| all | flag),
    })
}

/// Names of the .NET `Key` enumeration, for the keys that can be allowed.
fn key_name(key: u16) -> Option<String> {
    Some(match key {
        0x70..=0x87 => format!("F{}", key - VK_F1 + 1),
        0x41..=0x5A => char::from(key as u8).to_string(),
        0x30..=0x39 => format!("D{}", key - 0x30),
        0x60..=0x69 => format!("NumPad{}", key - VK_NUMPAD0),
        VK_SNAPSHOT => "Snapshot".into(),
        VK_PAUSE => "Pause".into(),
        VK_SCROLL => "Scroll".into(),
        VK_INSERT => "Insert".into(),
        _ => return None,
    })
}

fn parse_key(name: &str) -> Option<u16> {
    if name == "PrintScreen" {
        return Some(VK_SNAPSHOT);
    }
    (0x01..=0x91).find(|key| key_name(*key).as_deref() == Some(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_the_dotnet_form() {
        for (text, modifiers, key, shown) in [
            ("None|F1", 0, 0x70, "F1"),
            ("Control|F1", CONTROL, 0x70, "Ctrl+F1"),
            ("Alt, Control, Shift|D7", 7, 0x37, "Ctrl+Alt+Shift+7"),
            ("None|Snapshot", 0, VK_SNAPSHOT, "PrtSc"),
            ("Shift|Scroll", SHIFT, VK_SCROLL, "Shift+Scroll Lock"),
            ("Alt|NumPad3", ALT, 0x63, "Alt+NumPad3"),
            ("Control|S", CONTROL, 0x53, "Ctrl+S"),
            ("None|F24", 0, 0x87, "F24"),
        ] {
            let hotkey = Hotkey::parse(text).unwrap();
            assert_eq!(hotkey, Hotkey { modifiers, key });
            assert_eq!(hotkey.to_text(), text);
            assert_eq!(hotkey.display_text(), shown);
        }
        assert_eq!(Hotkey::parse("2|PrintScreen"), Some(Hotkey { modifiers: CONTROL, key: VK_SNAPSHOT }));
    }

    #[test]
    fn refuses_typing_keys_and_damaged_text() {
        for text in
            ["None|A", "Shift|D1", "None|Insert", "F1", "", "None|", "Ctrl|F1", "None|Escape", "None|F25", "a|b|c"]
        {
            assert_eq!(Hotkey::parse(text), None, "{text}");
        }
        assert_eq!(Hotkey { modifiers: CONTROL, key: 0x1B }.to_text(), "Control|");
    }
}
