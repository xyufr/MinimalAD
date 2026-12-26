use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
    UnregisterHotKey, VK_F1, VK_F24, VK_INSERT, VK_PAUSE, VK_SCROLL, VK_SNAPSHOT,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HotkeySpec {
    pub modifiers: u32,
    pub vk: u32,
}

impl HotkeySpec {
    pub const DEFAULT_SCREENSHOT: Self = Self {
        modifiers: 0,
        vk: VK_F1.0 as u32,
    };

    pub const DEFAULT_RECORDING: Self = Self {
        modifiers: MOD_CONTROL.0,
        vk: VK_F1.0 as u32,
    };

    pub const DEFAULT_DEV_OVERLAY: Self = Self {
        modifiers: MOD_CONTROL.0 | MOD_SHIFT.0,
        vk: 0x7B, // VK_F12
    };

    pub fn parse(text: &str) -> Option<Self> {
        let mut mods = 0u32;
        let mut vk = None;
        for part in text.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods |= MOD_CONTROL.0,
                "alt" => mods |= MOD_ALT.0,
                "shift" => mods |= MOD_SHIFT.0,
                "prtsc" | "printscreen" | "snapshot" => vk = Some(VK_SNAPSHOT.0 as u32),
                "pause" => vk = Some(VK_PAUSE.0 as u32),
                "scroll" | "scrolllock" => vk = Some(VK_SCROLL.0 as u32),
                "ins" | "insert" => vk = Some(VK_INSERT.0 as u32),
                other => {
                    if let Some(num) = other.strip_prefix('f')
                        && let Ok(n) = num.parse::<u32>()
                        && (1..=24).contains(&n)
                    {
                        vk = Some(VK_F1.0 as u32 + (n - 1));
                    } else if other.len() == 1 {
                        let b = other.as_bytes()[0].to_ascii_uppercase();
                        if b.is_ascii_alphanumeric() {
                            vk = Some(b as u32);
                        }
                    }
                }
            }
        }
        vk.map(|v| Self {
            modifiers: mods,
            vk: v,
        })
    }

    pub fn is_allowed(self) -> bool {
        let f1 = VK_F1.0 as u32;
        let f24 = VK_F24.0 as u32;
        if (f1..=f24).contains(&self.vk)
            || self.vk == VK_SNAPSHOT.0 as u32
            || self.vk == VK_PAUSE.0 as u32
            || self.vk == VK_SCROLL.0 as u32
        {
            return true;
        }
        let has_ctrl_or_alt = (self.modifiers & (MOD_CONTROL.0 | MOD_ALT.0)) != 0;
        let is_alnum = (b'A' as u32..=b'Z' as u32).contains(&self.vk)
            || (b'0' as u32..=b'9' as u32).contains(&self.vk)
            || (0x60..=0x69).contains(&self.vk)
            || self.vk == VK_INSERT.0 as u32;
        has_ctrl_or_alt && is_alnum
    }

    pub fn format_display(self) -> String {
        let mut parts = Vec::new();
        if (self.modifiers & MOD_CONTROL.0) != 0 {
            parts.push("Ctrl".to_string());
        }
        if (self.modifiers & MOD_ALT.0) != 0 {
            parts.push("Alt".to_string());
        }
        if (self.modifiers & MOD_SHIFT.0) != 0 {
            parts.push("Shift".to_string());
        }
        let f1 = VK_F1.0 as u32;
        let f24 = VK_F24.0 as u32;
        let key_name = if (f1..=f24).contains(&self.vk) {
            format!("F{}", self.vk - f1 + 1)
        } else if self.vk == VK_SNAPSHOT.0 as u32 {
            "PrtSc".to_string()
        } else if self.vk == VK_PAUSE.0 as u32 {
            "Pause".to_string()
        } else if self.vk == VK_SCROLL.0 as u32 {
            "Scroll".to_string()
        } else if self.vk == VK_INSERT.0 as u32 {
            "Insert".to_string()
        } else if let Some(ch) = char::from_u32(self.vk) {
            ch.to_string()
        } else {
            format!("0x{:02X}", self.vk)
        };
        parts.push(key_name);
        parts.join("+")
    }
}

pub fn register_global_hotkey(hwnd: HWND, id: i32, spec: HotkeySpec) -> bool {
    let mods = HOT_KEY_MODIFIERS(spec.modifiers | MOD_NOREPEAT.0);
    // SAFETY: Standard Win32 RegisterHotKey call.
    unsafe { RegisterHotKey(Some(hwnd), id, mods, spec.vk).is_ok() }
}

pub fn unregister_global_hotkey(hwnd: HWND, id: i32) {
    // SAFETY: Standard Win32 UnregisterHotKey call.
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), id);
    }
}
