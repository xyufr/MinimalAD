//! The small bar next to the recorded area: options and start, then the clock, statistics, pause, cancel and stop.

use std::rc::Weak;
use std::time::Duration;

use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_recording::{FrameRate, MouseEffect, PixelRect};
use minimalad_toolkit::ui::NodeInfo;
use minimalad_toolkit::widgets::{BODY, CONTROL_HEIGHT, RADIUS, SMALL};
use minimalad_toolkit::window::{View, monitor_at};
use minimalad_toolkit::{
    ButtonKind, Color, Rect, Response, Role, Size, TextStyle, Ui, Window, defer, icons, window::text_engine,
};
use windows::Win32::Foundation::{LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{ESCAPE_HOTKEY, Phase, RecordingUi, area, texts};

const HEIGHT: f32 = 80.0;
const GAP: f32 = 6.0;
const FPS_WIDTH: f32 = 112.0;
const CLOCK: TextStyle = TextStyle::size(15.0).weight(600);

// In a box of 16 units: a pointer with rays, a magnifying glass, and a crossed out pointer.
const MOUSE_COLORS: &str = "M6,6 L14.5,9.5 L10.8,10.8 L9.5,14.5 Z M5.5,0.8 V3 M0.8,5.5 H3 M2.2,2.2 L3.7,3.7 \
                            M8.8,2.2 L7.3,3.7 M2.2,8.8 L3.7,7.3";
const MOUSE_LENS: &str = "M6.5,1 A5.5,5.5 0 1 1 6.49,1 Z M10.6,10.6 L15,15 M4,6.5 H9 M6.5,4 V9";
const MOUSE_OFF: &str = "M6,6 L14.5,9.5 L10.8,10.8 L9.5,14.5 Z M1.5,14.5 L14.5,1.5";

pub fn effect_name(effect: MouseEffect) -> &'static str {
    t(match effect {
        MouseEffect::Colors => "RecUiMouseColors",
        MouseEffect::Lens => "RecUiMouseLens",
        MouseEffect::None => "RecUiMouseOff",
    })
}

pub struct Bar {
    pub owner: Weak<RecordingUi>,
}

fn width_of(text: &str) -> f32 {
    text_engine().measure(text, &BODY.weight(600), 0.0).w
}

/// Like [`Ui::button_width`], but before there is a window.
fn button_width(text: &str) -> f32 {
    width_of(text) + 28.0
}

fn pause_width() -> f32 {
    button_width(t("RecordPause")).max(button_width(t("RecordResume")))
}

/// The same before and during the recording, so that nothing jumps when it starts.
pub fn size() -> Size {
    let icons = 2.0 * (CONTROL_HEIGHT + GAP);
    let cancel = button_width(t("RecordCancel")) + GAP;
    let ready = FPS_WIDTH + GAP + icons + cancel + button_width(t("RecordStart")) + width_of(t("RecordReady"));
    let status = [t("RecUiStarting"), "0:00:00"].map(width_of).into_iter().fold(0.0, f32::max) * 1.2;
    let running = icons + cancel + pause_width() + GAP + button_width(t("RecordStop")) + status;
    let row = ready.max(running) + 14.0 + 11.0 + 9.0 + 16.0 + 10.0;
    let hints =
        ["RecUiKeys", "RecUiFrameRateHint", "RecordCancelHint", "RecordNoSound", "RecordSoundOn", "RecordSoundOff"];
    let line = |key: &&str| text_engine().measure(t(key), &SMALL, 0.0).w + 14.0 + 10.0 + 4.0;
    let widest = hints.iter().map(line).fold(0.0, f32::max);
    Size { w: row.max(widest).ceil().max(480.0), h: HEIGHT }
}

/// A button with a symbol. Its explanation appears in the second line, because the bar has no room for a tooltip.
fn tool(
    ui: &mut Ui<'_>,
    id: &'static str,
    area: Rect,
    name: &str,
    draw: impl FnOnce(&mut Ui<'_>, Rect, Color),
) -> Response {
    let area = area.snapped(ui.scale);
    let response = ui.interact(id.into(), area, NodeInfo::new(Role::Button, name));
    let c = ui.colors;
    let fade = if ui.is_disabled() { 0.45 } else { 1.0 };
    let border = if response.hovered { c.accent_text } else { c.button_border };
    let fill = if response.held { c.pressed } else { c.button };
    ui.scene.rounded(area, RADIUS, fill.fade(fade), Some((1.0, border.fade(fade))));
    draw(ui, area, c.button_text.fade(fade));
    ui.focus_ring(&response, RADIUS);
    response
}

impl View for Bar {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let Some(owner) = self.owner.upgrade() else { return };
        let phase = owner.phase.get();
        let c = ui.colors;
        let all = ui.bounds();
        ui.scene.rounded(all.inset(0.5), 10.0, c.popup, Some((1.0, c.popup_border)));
        ui.drag_area(all);
        let mut inside = all.inset_xy(14.0, 0.0);
        inside.w += 4.0;
        inside.cut_top(8.0);
        let mut row = inside.cut_top(CONTROL_HEIGHT);
        inside.cut_top(5.0);
        let line = inside.cut_top(26.0);
        let mut hint: Option<String> = None;

        let recorder = owner.recorder.borrow();
        let paused = recorder.as_ref().is_some_and(|r| r.is_paused());
        let elapsed = recorder.as_ref().map(|r| r.elapsed()).unwrap_or_default();
        let is_running = phase == Phase::Recording && !elapsed.is_zero();
        // An action changes what is borrowed here, or closes this window, so it runs after this event.
        let act = |action: fn(&RecordingUi)| {
            let owner = owner.clone();
            defer(move || action(&owner));
        };
        let mut explain = |response: Response, text: &str| {
            if response.hovered || (response.focused && hint.is_none()) {
                hint = Some(text.to_owned());
            }
            response.clicked
        };

        if matches!(phase, Phase::Ready | Phase::Recording) {
            let is_ready = phase == Phase::Ready;
            // From right to left on the screen, but the keyboard follows the reading order.
            let end = t(if is_ready { "RecordStart" } else { "RecordStop" });
            let end_place = row.cut_right(ui.button_width(end, None));
            row.cut_right(GAP);
            let cancel_place = row.cut_right(ui.button_width(t("RecordCancel"), None));
            row.cut_right(GAP);
            let pause_place = (!is_ready).then(|| {
                let place = row.cut_right(pause_width());
                row.cut_right(GAP);
                place
            });
            let mouse_place = row.cut_right(CONTROL_HEIGHT);
            row.cut_right(GAP);
            let sound_place = row.cut_right(CONTROL_HEIGHT);
            row.cut_right(GAP);

            if is_ready {
                let place = row.cut_right(FPS_WIDTH);
                row.cut_right(GAP);
                let names = [t("RecUiFps30"), t("RecUiFps60")];
                let selected = usize::from(owner.frame_rate() == FrameRate::Fps60);
                if let Some(i) = ui.segmented("fps", place, t("RecUiFrameRate"), &names, selected) {
                    owner.set_frame_rate(if i == 1 { FrameRate::Fps60 } else { FrameRate::Fps30 });
                }
                if ui.is_hovered(place) {
                    hint_text(&mut explain, place, t("RecUiFrameRateHint"));
                }
            }
            let available = recorder.as_ref().is_none_or(|r| r.is_sound_available());
            let on = available && owner.sound();
            let text = t(match (available, on) {
                (false, _) => "RecordNoSound",
                (true, true) => "RecordSoundOn",
                (true, false) => "RecordSoundOff",
            });
            let response = ui.enabled(available, |ui| {
                tool(ui, "sound", sound_place, text, |ui, area, color| {
                    ui.icon(area, if on { icons::SOUND } else { icons::MUTE }, 15.0, color);
                })
            });
            let response = Response { hovered: ui.is_hovered(sound_place), ..response };
            if explain(response, text) {
                owner.set_sound(!owner.sound());
            }
            let effect = owner.mouse_effect();
            let text = tf!("RecUiMouseNowFmt", effect_name(effect));
            let response = tool(ui, "mouse", mouse_place, &text, |ui, area, color| {
                let icon = match effect {
                    MouseEffect::Colors => MOUSE_COLORS,
                    MouseEffect::Lens => MOUSE_LENS,
                    MouseEffect::None => MOUSE_OFF,
                };
                ui.scene.path(area.centered(16.0, 16.0), 16.0, icon, None, Some((1.4, color)));
            });
            if explain(response, &text) {
                owner.set_mouse_effect(effect.next());
            }
            if let Some(place) = pause_place {
                let text = t(if paused { "RecordResume" } else { "RecordPause" });
                let response =
                    ui.enabled(is_running, |ui| ui.button("pause", place, None, text, ButtonKind::Secondary));
                if response.clicked {
                    act(RecordingUi::toggle_pause);
                }
            }
            let response = ui.button("cancel", cancel_place, None, t("RecordCancel"), ButtonKind::Secondary);
            if explain(response, t(if is_ready { "RecordCancelReadyHint" } else { "RecordCancelHint" })) {
                act(RecordingUi::cancel);
            }
            if ui.button("end", end_place, None, end, ButtonKind::Primary).clicked {
                act(if is_ready { RecordingUi::start } else { RecordingUi::stop });
            }
        }

        let light = row.cut_left(11.0).centered(11.0, 11.0);
        ui.scene.ellipse(light, if is_running && !paused { c.danger } else { c.text_muted }, None);
        row.cut_left(9.0);
        let clock = is_running.then(|| texts::clock(elapsed));
        let status = match phase {
            Phase::Ready => t("RecordReady"),
            Phase::Saving => t("RecordSaving"),
            Phase::Canceling => t("RecordCanceling"),
            _ => clock.as_deref().unwrap_or(t("RecUiStarting")),
        };
        ui.label(row, status, if clock.is_some() { CLOCK } else { BODY.weight(600) }, c.text);
        let below = hint.unwrap_or_else(|| match (&*recorder, phase) {
            (Some(recorder), Phase::Recording) => {
                let line = texts::statistics(&owner.statistics(recorder));
                if paused { format!("{} · {line}", t("RecordPause")) } else { line }
            }
            (None, Phase::Ready) => t("RecUiKeys").into(),
            _ => String::new(),
        });
        ui.label(line, &below, SMALL, c.text_secondary);
        drop(recorder);

        owner.update_escape(ui.hwnd());
        ui.repaint_after(Duration::from_millis(250));
    }

    /// The recorder has finished.
    fn wake(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            defer(move || owner.collect_result());
        }
    }

    fn close(&mut self, _window: &Window) -> bool {
        if let Some(owner) = self.owner.upgrade() {
            defer(move || owner.cancel());
        }
        false
    }

    fn message(&mut self, window: &Window, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match message {
            WM_HOTKEY if wparam.0 == ESCAPE_HOTKEY as usize => {
                if let Some(owner) = self.owner.upgrade() {
                    defer(move || owner.cancel());
                }
                Some(LRESULT(0))
            }
            WM_MOVING => {
                // SAFETY: lparam points to the new place of the window, which may be changed.
                let r = unsafe { &mut *(lparam.0 as *mut RECT) };
                let now = window.bounds();
                let (w, h) = (now.right - now.left, now.bottom - now.top);
                let (monitor, _, _) = monitor_at(minimalad_toolkit::tray::cursor_position());
                let bounds = PixelRect::new(
                    monitor.left,
                    monitor.top,
                    monitor.right - monitor.left,
                    monitor.bottom - monitor.top,
                );
                let place = area::keep_inside(PixelRect::new(r.left, r.top, w, h), &bounds);
                *r = RECT { left: place.x, top: place.y, right: place.right(), bottom: place.bottom() };
                Some(LRESULT(1))
            }
            WM_NCLBUTTONDBLCLK => Some(LRESULT(0)),
            _ => None,
        }
    }
}

fn hint_text(explain: &mut impl FnMut(Response, &str) -> bool, place: Rect, text: &str) {
    explain(Response { hovered: true, rect: place, ..Default::default() }, text);
}

/// Where the bar goes, in device pixels.
pub fn place(around: &PixelRect, monitor: &minimalad_recording::Monitor) -> (i32, i32) {
    let size = size();
    let pixels = (area::scaled(size.w.into(), monitor.scale), area::scaled(size.h.into(), monitor.scale));
    area::place_bar(around, pixels, area::scaled(12.0, monitor.scale), &monitor.bounds)
}
