//! Global shortcuts, and the control in which the user records one.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use minimalad_capture::hotkey::{self, Hotkey};
use minimalad_capture::{HotkeyKind, Settings};
use minimalad_core::i18n::t;
use minimalad_toolkit::ui::NodeInfo;
use minimalad_toolkit::widgets::{BODY, RADIUS};
use minimalad_toolkit::{Event, Id, Rect, Role, Ui, View, Window, WindowOptions, defer, icons, rect};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::WM_HOTKEY;

use crate::timer;

// --- The control -------------------------------------------------------------------------------------------------

type Listener = Rc<dyn Fn(bool)>;

#[derive(Default)]
struct Recording {
    field: Option<Id>,
    seen: Option<Instant>,
    checking: bool,
    listeners: Vec<Listener>,
}

thread_local! {
    static RECORDING: RefCell<Recording> = RefCell::default();
}

/// While a field waits for a shortcut, it is drawn at least this often.
const HEARTBEAT: Duration = Duration::from_millis(400);

/// Calls `listener(true)` when a [`hotkey_field`] starts to wait for a shortcut and `listener(false)` when it stops.
/// Whoever owns global hotkeys gives them back to Windows in between, or the field would never see their keys.
/// [`crate::CaptureUi`] does this for its own two. Runs outside of any view.
pub fn on_hotkey_recording(listener: impl Fn(bool) + 'static) {
    RECORDING.with_borrow_mut(|r| r.listeners.push(Rc::new(listener)));
}

pub fn is_recording_hotkey() -> bool {
    RECORDING.with_borrow(|r| r.field.is_some())
}

fn tell(recording: bool) {
    defer(move || {
        // Fields may have changed their mind since.
        if is_recording_hotkey() == recording {
            for listener in RECORDING.with_borrow(|r| r.listeners.clone()) {
                listener(recording);
            }
        }
    });
}

fn set_recording(field: Id, on: bool) {
    let (changed, check) = RECORDING.with_borrow_mut(|r| {
        let before = r.field.is_some();
        if on {
            r.field = Some(field);
            r.seen = Some(Instant::now());
        } else if r.field == Some(field) {
            r.field = None;
        }
        (before != r.field.is_some(), on && !std::mem::replace(&mut r.checking, true))
    });
    if changed {
        tell(on);
    }
    if check {
        check_later();
    }
}

/// A page can disappear while its field has the focus; then nobody says that the recording is over.
fn check_later() {
    timer::after(HEARTBEAT * 2, || {
        let (gone, again) = RECORDING.with_borrow_mut(|r| {
            let gone = r.field.is_some() && r.seen.is_none_or(|s| s.elapsed() > HEARTBEAT * 3);
            if gone {
                r.field = None;
            }
            r.checking = r.field.is_some();
            (gone, r.checking)
        });
        if gone {
            tell(false);
        }
        if again {
            check_later();
        }
    });
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HotkeyResponse {
    /// The user pressed a new shortcut, or cleared it.
    pub changed: bool,
    /// The user pressed something that cannot be a global shortcut. Show `ShotHotkeyNotAllowed`.
    pub refused: bool,
    /// The field waits for a shortcut right now.
    pub recording: bool,
}

/// A box that shows a shortcut and, while it has the focus, takes the next one the user presses. With `optional`, it
/// can also hold none: a button in it and the Delete key clear it.
pub fn hotkey_field(
    ui: &mut Ui<'_>,
    id: impl Into<Id>,
    area: Rect,
    name: &str,
    value: &mut Option<Hotkey>,
    optional: bool,
) -> HotkeyResponse {
    let id = id.into();
    let area = area.snapped(ui.scale);
    let c = ui.colors;
    let mut out = HotkeyResponse::default();
    let clear = (optional && value.is_some()).then(|| rect(area.right() - 30.0, area.y + 3.0, 26.0, area.h - 6.0));

    let text = value.map_or_else(|| t("CapShortcutNone").to_string(), Hotkey::display_text);
    let mut info = NodeInfo::new(Role::Edit, name).value(text.clone());
    info.keyboard_click = false;
    let response = ui.interact(id, area, info);
    out.recording = response.focused && ui.is_window_active() && !ui.is_disabled();
    if out.recording
        && let Event::Key(key) = *ui.event()
    {
        let code = VIRTUAL_KEY(key.code);
        let modified = key.ctrl || key.alt;
        let leaves = match code {
            // The usual keys of a dialog keep working.
            VK_ESCAPE | VK_RETURN => !modified && !key.shift,
            VK_TAB => !modified,
            _ => false,
        };
        if !leaves {
            ui.take_event();
            let modifier =
                matches!(code, VK_CONTROL | VK_MENU | VK_SHIFT | VK_LWIN | VK_RWIN | VK_LCONTROL | VK_RCONTROL)
                    || matches!(code, VK_LMENU | VK_RMENU | VK_LSHIFT | VK_RSHIFT);
            let flag = |on: bool, flag: u32| if on { flag } else { 0 };
            let modifiers =
                flag(key.alt, hotkey::ALT) | flag(key.ctrl, hotkey::CONTROL) | flag(key.shift, hotkey::SHIFT);
            let pressed = Hotkey { modifiers, key: key.code };
            if modifier {
                // Shown below while it is held.
            } else if optional && !modified && !key.shift && matches!(code, VK_DELETE | VK_BACK) {
                out.changed = value.take().is_some();
            } else if pressed.is_allowed() {
                out.changed = *value != Some(pressed);
                *value = Some(pressed);
            } else {
                out.refused = true;
            }
        }
    }
    if let Some(place) = clear {
        let button = ui.interact(id.with("clear"), place, NodeInfo::new(Role::Button, t("CapShortcutClear")));
        ui.tooltip(id.with("clear"), place, t("CapShortcutClear"));
        if button.clicked {
            *value = None;
            out.changed = true;
            ui.set_focus(id);
        }
    }
    set_recording(id, out.recording);

    let border = match () {
        _ if out.recording => c.accent_text,
        _ if response.hovered => c.text_muted,
        _ => c.input_border,
    };
    // Below the clear button, which is drawn already.
    let held = out.recording.then(held_modifiers).filter(|m| *m != 0);
    let shown = match (held, *value) {
        (Some(modifiers), _) => format!("{}...", hotkey::format_modifiers(modifiers)),
        (None, _) if out.recording => t("CapShortcutPress").to_string(),
        (None, Some(value)) => value.display_text(),
        (None, None) => t("CapShortcutNone").to_string(),
    };
    let fill = if out.recording { c.selected } else { c.input };
    let line = if out.recording { 1.5 } else { 1.0 };
    let fade = if ui.is_disabled() { 0.5 } else { 1.0 };
    ui.scene.rounded(area, RADIUS, fill.fade(fade), Some((line, border.fade(fade))));
    let mut inside = area.inset_xy(10.0, 0.0);
    let color = match () {
        _ if out.recording && held.is_none() => c.selected_text,
        _ if value.is_none() => c.text_muted,
        _ => c.text,
    };
    if let Some(place) = clear {
        inside.w = place.x - inside.x - 4.0;
        ui.icon(place, icons::CLOSE, 10.0, if ui.is_hovered(place) { c.text } else { c.text_muted });
    }
    ui.label(inside, shown, BODY, color);
    if out.recording {
        ui.repaint_after(if held.is_some() { Duration::from_millis(80) } else { HEARTBEAT });
    }
    out
}

fn held_modifiers() -> u32 {
    // SAFETY: reads the keyboard state of this thread.
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0.into()) < 0 };
    [(VK_MENU, hotkey::ALT), (VK_CONTROL, hotkey::CONTROL), (VK_SHIFT, hotkey::SHIFT)]
        .into_iter()
        .filter(|(key, _)| down(*key))
        .fold(0, |all, (_, flag)| all | flag)
}

/// Width that fits the texts of a [`hotkey_field`].
pub fn hotkey_field_width(ui: &Ui<'_>) -> f32 {
    let texts = [t("CapShortcutPress"), t("CapShortcutNone"), "Ctrl+Alt+Shift+F12"];
    texts.iter().map(|text| ui.measure(text, &BODY, 0.0).w).fold(150.0, f32::max) + 24.0
}

// --- The two shortcuts of this crate -----------------------------------------------------------------------------

const KINDS: [HotkeyKind; 2] = [HotkeyKind::Screenshot, HotkeyKind::Recording];
/// The C# version uses other ones, but they only have to be unique within a window.
const FIRST_ID: i32 = 0x4D41;

struct Receiver(Box<dyn Fn(HotkeyKind)>);

impl View for Receiver {
    fn ui(&mut self, _: &mut Ui<'_>) {}

    fn message(&mut self, _: &Window, message: u32, wparam: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if message != WM_HOTKEY {
            return None;
        }
        if let Some(kind) = KINDS.get((wparam.0 as i32 - FIRST_ID) as usize) {
            (self.0)(*kind);
        }
        Some(LRESULT(0))
    }
}

/// Registers the shortcuts with Windows. They belong to a hidden window.
pub struct Hotkeys {
    window: Window,
    settings: Settings,
    /// Off in tests and examples.
    enabled: bool,
    wanted: Cell<[Hotkey; 2]>,
    works: Cell<[bool; 2]>,
    suspended: Cell<bool>,
}

impl Hotkeys {
    pub fn new(
        settings: Settings,
        enabled: bool,
        pressed: impl Fn(HotkeyKind) + 'static,
    ) -> windows::core::Result<Rc<Self>> {
        let options = WindowOptions {
            kind: minimalad_toolkit::window::Kind::Overlay,
            software: true,
            show: false,
            ..WindowOptions::default()
        };
        let window = Window::open(options, Rc::new(RefCell::new(Receiver(Box::new(pressed)))))?;
        let hotkeys = Rc::new(Self {
            window,
            wanted: Cell::new(KINDS.map(|k| settings.hotkey(k))),
            settings,
            enabled,
            works: Cell::default(),
            suspended: Cell::new(false),
        });
        hotkeys.register();
        let this: Weak<Self> = Rc::downgrade(&hotkeys);
        on_hotkey_recording(move |recording| {
            if let Some(this) = this.upgrade() {
                this.suspend(recording);
            }
        });
        Ok(hotkeys)
    }

    fn release(&self) {
        for (i, works) in self.works.take().into_iter().enumerate() {
            if works && self.enabled {
                // SAFETY: registered for this window before.
                let _ = unsafe { UnregisterHotKey(Some(self.window.hwnd()), FIRST_ID + i as i32) };
            }
        }
    }

    fn register(&self) {
        self.release();
        let mut works = [false; 2];
        for (i, hotkey) in self.wanted.get().into_iter().enumerate() {
            let modifiers = HOT_KEY_MODIFIERS(hotkey.modifiers) | MOD_NOREPEAT;
            // SAFETY: the window belongs to this thread.
            works[i] = !self.enabled
                || unsafe {
                    RegisterHotKey(Some(self.window.hwnd()), FIRST_ID + i as i32, modifiers, hotkey.key.into())
                }
                .is_ok();
        }
        self.works.set(works);
    }

    fn suspend(&self, on: bool) {
        if self.suspended.replace(on) != on {
            if on { self.release() } else { self.register() }
        }
    }

    pub fn values(&self) -> [Hotkey; 2] {
        self.wanted.get()
    }

    /// The shortcut while it works, `None` when another program has it.
    pub fn working(&self, kind: HotkeyKind) -> Option<Hotkey> {
        let i = usize::from(kind == HotkeyKind::Recording);
        // While a field records a shortcut, they come back in a moment.
        (self.works.get()[i] || self.suspended.get()).then_some(self.wanted.get()[i])
    }

    /// Takes over new shortcuts and saves them. An error names the one that another program uses. It only stands in
    /// the way when the user just chose it, or changed nothing at all.
    pub fn change(&self, next: [Hotkey; 2]) -> Result<(), HotkeyKind> {
        let before = self.wanted.replace(next);
        self.suspended.set(false);
        self.register();
        let works = self.works.get();
        let blocked = (0..2).find(|i| !works[*i] && (before[*i] != next[*i] || before == next));
        if blocked.is_some() {
            self.wanted.set(before);
            self.register();
        }
        if is_recording_hotkey() {
            self.suspend(true);
        }
        if let Some(i) = blocked {
            return Err(KINDS[i]);
        }
        for (i, kind) in KINDS.into_iter().enumerate() {
            if before[i] != next[i] {
                self.settings.save_hotkey(kind, next[i]);
            }
        }
        Ok(())
    }

    pub fn close(&self) {
        self.release();
        self.window.close();
    }
}
