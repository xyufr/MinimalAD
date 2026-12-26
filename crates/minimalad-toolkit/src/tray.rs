//! The icon in the notification area, native menus and global hotkeys.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use minimalad_renderer::layered::Layered;
use minimalad_renderer::{Color, Point, Scene, rect};
use minimalad_win32::wide;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::icons;
use crate::window::text_engine;

const WM_TRAY: u32 = WM_APP + 10;
const ICON_ID: u32 = 1;
/// `NIN_SELECT | NINF_KEY`; the bindings leave it out.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

/// Draws a square icon with `draw`, whose scene is 24 units wide.
pub fn draw_icon(size: i32, draw: impl FnOnce(&mut Scene)) -> Result<HICON> {
    let mut scene = Scene::new();
    draw(&mut scene);
    let mut picture = Layered::new((size, size), text_engine())?;
    picture.draw(&scene, 96.0 * size as f32 / 24.0, Color::TRANSPARENT)?;
    // Icons want straight alpha.
    let mut pixels = picture.pixels().to_vec();
    for p in pixels.as_chunks_mut::<4>().0 {
        let alpha = u32::from(p[3]).max(1);
        for channel in &mut p[..3] {
            *channel = (u32::from(*channel) * 255 / alpha).min(255) as u8;
        }
    }
    let mask = vec![0u8; (size as usize).div_ceil(16) * 2 * size as usize];
    // SAFETY: both buffers hold the sizes given; the bitmaps are copied by CreateIconIndirect and deleted here.
    unsafe {
        let color = CreateBitmap(size, size, 1, 32, Some(pixels.as_ptr().cast()));
        let mask = CreateBitmap(size, size, 1, 1, Some(mask.as_ptr().cast()));
        let info = ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: color, ..Default::default() };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

/// The shield in one color.
pub fn shield_icon(size: i32, fill: Color) -> Result<HICON> {
    draw_icon(size, |s| {
        let all = rect(0.0, 0.0, 24.0, 24.0);
        s.path(all, 24.0, icons::LOGO_SHIELD, Some(fill), None);
        s.path(all, 24.0, icons::LOGO_CHECK, None, Some((2.4, Color::WHITE)));
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    /// Left click or Enter.
    Activate,
    DoubleClick,
    /// The menu is wanted at this place on the screen.
    Menu(i32, i32),
    /// Explorer started again, or the taskbar appeared.
    TaskbarCreated,
}

struct TrayState {
    handler: RefCell<Box<dyn FnMut(TrayEvent)>>,
    icon: Cell<HICON>,
    tip: RefCell<String>,
    taskbar_created: u32,
}

/// Removed from the notification area on drop.
pub struct Tray {
    hwnd: HWND,
    state: Rc<TrayState>,
}

impl Tray {
    pub fn new(icon: HICON, tip: &str, handler: impl FnMut(TrayEvent) + 'static) -> Result<Self> {
        // SAFETY: registers a class with a static name; the state outlives the window, see Drop.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                lpszClassName: w!("MinimalAD.Tray"),
                ..Default::default()
            };
            RegisterClassW(&class);
            // A hidden top-level window: message-only windows do not hear TaskbarCreated.
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("MinimalAD.Tray"),
                w!("MinimalAD"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
            // An elevated window would not get the message from Explorer otherwise.
            let _ = ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, None);
            let state = Rc::new(TrayState {
                handler: RefCell::new(Box::new(handler)),
                icon: Cell::new(icon),
                tip: RefCell::new(tip.into()),
                taskbar_created,
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::as_ptr(&state) as isize);
            let tray = Self { hwnd, state };
            tray.add();
            Ok(tray)
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        data(self.hwnd, &self.state)
    }

    fn add(&self) {
        // SAFETY: the structure lives during the calls.
        unsafe {
            let data = self.data();
            let _ = Shell_NotifyIconW(NIM_ADD, &data);
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
    }

    pub fn set_icon(&self, icon: HICON) {
        let old = self.state.icon.replace(icon);
        self.modify();
        // SAFETY: the shell has its own copy, and nobody else uses the old icon.
        let _ = unsafe { DestroyIcon(old) };
    }

    pub fn set_tip(&self, tip: &str) {
        if *self.state.tip.borrow() != tip {
            *self.state.tip.borrow_mut() = tip.into();
            self.modify();
        }
    }

    fn modify(&self) {
        // SAFETY: the structure lives during the call.
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.data()) };
    }

    /// A notification from Windows, for things the user should see while no window is open.
    pub fn notify(&self, title: &str, text: &str, warning: bool) {
        let mut data = self.data();
        data.uFlags |= NIF_INFO;
        copy(&mut data.szInfoTitle, title);
        copy(&mut data.szInfo, text);
        data.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
        // SAFETY: the structure lives during the call.
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    /// Where the icon is on the screen.
    pub fn bounds(&self) -> Option<RECT> {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            ..Default::default()
        };
        // SAFETY: the structure lives during the call.
        unsafe { Shell_NotifyIconGetRect(&id) }.ok()
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: the window and the icon belong to this object.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            let _ = DestroyIcon(self.state.icon.get());
        }
    }
}

fn data(hwnd: HWND, state: &TrayState) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: WM_TRAY,
        hIcon: state.icon.get(),
        ..Default::default()
    };
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    copy(&mut data.szTip, &state.tip.borrow());
    data
}

/// Cuts at the size of the field, keeps the terminator and never splits a surrogate pair.
fn copy<const N: usize>(to: &mut [u16; N], text: &str) {
    let mut at = 0;
    for c in text.chars() {
        let mut units = [0; 2];
        let units = c.encode_utf16(&mut units);
        if at + units.len() >= N {
            break;
        }
        to[at..at + units.len()].copy_from_slice(units);
        at += units.len();
    }
    to[at..].fill(0);
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the pointer is set after creation and cleared before the state is dropped; an extra count keeps it
    // alive while the handler runs, even when that drops the tray.
    let state = unsafe {
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState;
        if pointer.is_null() {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        Rc::increment_strong_count(pointer);
        Rc::from_raw(pointer)
    };
    let event = match message {
        WM_TRAY => match (lparam.0 as u32) & 0xFFFF {
            NIN_SELECT | NIN_KEYSELECT => Some(TrayEvent::Activate),
            WM_LBUTTONDBLCLK => Some(TrayEvent::DoubleClick),
            WM_CONTEXTMENU => {
                let at = wparam.0 as u32;
                Some(TrayEvent::Menu((at & 0xFFFF) as i16 as i32, (at >> 16) as i16 as i32))
            }
            _ => None,
        },
        _ if message == state.taskbar_created => {
            // SAFETY: the structure lives during the calls.
            unsafe {
                let data = data(hwnd, &state);
                let _ = Shell_NotifyIconW(NIM_ADD, &data);
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
            }
            Some(TrayEvent::TaskbarCreated)
        }
        // SAFETY: forwards the arguments of this call.
        _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    };
    if let Some(event) = event
        && let Ok(mut handler) = state.handler.try_borrow_mut()
    {
        handler(event);
    }
    LRESULT(0)
}

/// An entry of a native menu.
#[derive(Clone, Debug)]
pub enum NativeItem {
    Item { id: u32, text: String, checked: bool, enabled: bool, default: bool },
    Separator,
    Submenu { text: String, items: Vec<NativeItem> },
}

impl NativeItem {
    /// `id` must not be zero.
    pub fn new(id: u32, text: impl Into<String>) -> Self {
        Self::Item { id, text: text.into(), checked: false, enabled: true, default: false }
    }
    pub fn checked(self, on: bool) -> Self {
        match self {
            Self::Item { id, text, enabled, default, .. } => Self::Item { id, text, checked: on, enabled, default },
            other => other,
        }
    }
    pub fn enabled(self, on: bool) -> Self {
        match self {
            Self::Item { id, text, checked, default, .. } => Self::Item { id, text, checked, enabled: on, default },
            other => other,
        }
    }
    /// Bold: what a double click does.
    pub fn default_item(self) -> Self {
        match self {
            Self::Item { id, text, checked, enabled, .. } => Self::Item { id, text, checked, enabled, default: true },
            other => other,
        }
    }
}

fn build(items: &[NativeItem]) -> Result<HMENU> {
    // SAFETY: strings outlive the calls; submenus are owned by their parent.
    unsafe {
        let menu = CreatePopupMenu()?;
        for item in items {
            match item {
                NativeItem::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?,
                NativeItem::Submenu { text, items } => {
                    let text = wide(text.replace('&', "&&"));
                    AppendMenuW(menu, MF_POPUP, build(items)?.0 as usize, PCWSTR(text.as_ptr()))?;
                }
                NativeItem::Item { id, text, checked, enabled, default } => {
                    let text = wide(text.replace('&', "&&"));
                    let mut flags = MF_STRING;
                    if *checked {
                        flags |= MF_CHECKED;
                    }
                    if !*enabled {
                        flags |= MF_GRAYED;
                    }
                    AppendMenuW(menu, flags, *id as usize, PCWSTR(text.as_ptr()))?;
                    if *default {
                        SetMenuDefaultItem(menu, *id, 0)?;
                    }
                }
            }
        }
        Ok(menu)
    }
}

/// Shows a menu at a place on the screen and waits for the choice. Call it through [`crate::defer`].
pub fn native_menu(owner: HWND, at: (i32, i32), items: &[NativeItem]) -> Option<u32> {
    let menu = build(items).ok()?;
    // SAFETY: the menu is destroyed after use. The foreground window makes it close on a click elsewhere.
    unsafe {
        let _ = SetForegroundWindow(owner);
        let chosen = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, at.0, at.1, owner, None);
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        (chosen.0 != 0).then_some(chosen.0 as u32)
    }
}

/// Position of the mouse on the screen.
pub fn cursor_position() -> (i32, i32) {
    let mut at = POINT::default();
    // SAFETY: `at` is a valid out pointer.
    let _ = unsafe { GetCursorPos(&mut at) };
    (at.x, at.y)
}

/// The same as a [`Point`] in device pixels.
pub fn cursor_point() -> Point {
    let (x, y) = cursor_position();
    Point { x: x as f32, y: y as f32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_tips_are_cut_between_characters() {
        let mut field = [1u16; 6];
        copy(&mut field, "abcd😀");
        assert_eq!(field, [97, 98, 99, 100, 0, 0]);
    }

    #[test]
    fn draws_an_icon() {
        let icon = shield_icon(32, Color::rgb(0x16A34A)).unwrap();
        // SAFETY: created above and not used again.
        unsafe { DestroyIcon(icon) }.unwrap();
    }
}
