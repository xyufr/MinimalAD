//! Shows the joined picture of a scrolling capture and saves it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use minimalad_capture::{Bitmap, CaptureError, ScrollStitcher, output};
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_toolkit::renderer::Picture;
use minimalad_toolkit::widgets::{BODY, CARD_RADIUS, CONTROL_HEIGHT, RowButton, SMALL};
use minimalad_toolkit::{Rect, Size, Task, Ui, View, Window, WindowOptions, defer, icons, rect};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

use crate::annotations::picture;
use crate::frame::title_bar;
use crate::saving;
use crate::services::Services;

pub struct ScrollWindow {
    this: std::rc::Weak<RefCell<ScrollWindow>>,
    services: Services,
    window: Option<Window>,
    stitched: Arc<ScrollStitcher>,
    note: Option<&'static str>,
    pdf_only: bool,
    preview: Preview,
    saving: Task<Result<(), String>>,
    /// Closes when the work succeeds.
    closes: bool,
    /// The picture is in the clipboard.
    copied: bool,
    error: Option<String>,
}

/// The visible parts of the picture, shrunk to the width of the window.
#[derive(Default)]
struct Preview {
    /// Width in device pixels the parts were made for.
    width: usize,
    parts: BTreeMap<usize, Rc<Picture>>,
    loading: Option<usize>,
    task: Task<Option<(usize, usize, Bitmap)>>,
}

/// Averages all pixels that fall into one, for a preview that is readable although it is small.
fn shrink(image: &Bitmap, width: usize, height: usize) -> Option<Bitmap> {
    let (w, h) = (image.width(), image.height());
    if width >= w && height >= h {
        return Some(image.clone());
    }
    let (width, height) = (width.clamp(1, w), height.clamp(1, h));
    let mut out = Vec::with_capacity(width * height);
    let mut sums = vec![[0u32; 3]; width];
    for y in 0..height {
        let rows = y * h / height..((y + 1) * h / height).max(y * h / height + 1);
        sums.fill([0; 3]);
        for row in rows.clone().map(|r| image.row(r)) {
            for (x, sum) in sums.iter_mut().enumerate() {
                for p in &row[x * w / width..((x + 1) * w / width)] {
                    sum[0] += p >> 16 & 0xFF;
                    sum[1] += p >> 8 & 0xFF;
                    sum[2] += p & 0xFF;
                }
            }
        }
        out.extend(sums.iter().enumerate().map(|(x, sum)| {
            let n = ((((x + 1) * w / width) - x * w / width) * rows.len()) as u32;
            0xFF00_0000 | (sum[0] / n) << 16 | (sum[1] / n) << 8 | (sum[2] / n)
        }));
    }
    Bitmap::new(width, height, out).ok()
}

impl ScrollWindow {
    pub fn open(
        services: Services,
        stitched: ScrollStitcher,
        note: Option<&'static str>,
    ) -> windows::core::Result<Window> {
        stitched.release_cache();
        let pdf_only = output::is_pdf_only(&stitched);
        let view = Rc::new_cyclic(|this: &std::rc::Weak<RefCell<Self>>| {
            RefCell::new(Self {
                this: this.clone(),
                services,
                window: None,
                stitched: Arc::new(stitched),
                note: note.or(pdf_only.then_some("ShotScrollPdfOnly")),
                pdf_only,
                preview: Preview::default(),
                saving: Task::default(),
                closes: false,
                copied: false,
                error: None,
            })
        });
        let options = WindowOptions {
            title: t("ShotScroll").to_string(),
            size: Size { w: 740.0, h: 700.0 },
            min_size: Size { w: 600.0, h: 380.0 },
            topmost: true,
            show: false,
            ..WindowOptions::default()
        };
        let window = Window::open(view.borrow().services.window(options), view.clone())?;
        view.borrow_mut().window = Some(window.clone());
        window.show();
        Ok(window)
    }

    fn close_soon(&self) {
        if let Some(window) = self.window.clone().filter(|_| !self.saving.is_running()) {
            defer(move || window.close());
        }
    }

    fn save(&mut self, pdf: bool) {
        let (this, filters): (_, &'static [(&str, &str)]) =
            (self.this.clone(), if pdf { &output::PDF_FILTERS } else { &output::IMAGE_FILTERS });
        defer(move || {
            let Some(this) = this.upgrade() else { return };
            let (window, services) = {
                let me = this.borrow();
                (me.window.clone(), me.services.clone())
            };
            let Some(window) = window else { return };
            let extension = if pdf { "pdf" } else { "png" };
            if let Some(path) = saving::ask(window.hwnd(), &services.settings, filters, extension) {
                let picture = this.borrow().stitched.clone();
                this.borrow_mut().work("ShotSaveFailedFmt", move || output::write(&path, &*picture));
            }
        });
    }

    fn copy(&mut self, hwnd: isize) {
        let (picture, copy) = (self.stitched.clone(), self.services.copy_image.clone());
        self.work("ShotCopyFailedFmt", move || copy(hwnd, &*picture));
        // The picture can still be saved.
        self.closes = false;
    }

    fn work(&mut self, failed: &'static str, work: impl FnOnce() -> Result<(), CaptureError> + Send + 'static) {
        let Some(window) = &self.window else { return };
        (self.error, self.closes, self.copied) = (None, true, false);
        self.saving.start(&window.waker(), move || work().map_err(|e| tf!(failed, e.to_string())));
        window.refresh();
    }

    fn show_preview(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        ui.scene.rounded(area, CARD_RADIUS, c.card, Some((1.0, c.card_border)));
        let view = area.inset(8.0);
        let (w, h) = (self.stitched.width(), self.stitched.height());
        // Room for the scroll bar is always kept, so that the width does not depend on the height.
        let pixels = ((view.w - 12.0) * ui.scale).max(16.0) as usize;
        let width = pixels.min(w);
        if self.preview.width != width {
            self.preview.width = width;
            self.preview.parts.clear();
        }
        let shrunk = move |rows: usize| (rows as f64 * width as f64 / w as f64).round() as usize;
        let scale = ui.scale;
        let mut wanted: Vec<(usize, Range<usize>)> = Vec::new();
        let parts = &self.preview.parts;
        let stitched = &*self.stitched;
        ui.scroll("preview", view, |ui, place| {
            let x = place.x + ((view.w - 12.0 - width as f32 / scale) / 2.0).max(0.0);
            for (index, rows) in output::preview_parts(stitched).enumerate() {
                let (top, bottom) = (shrunk(rows.start) as f32 / scale, shrunk(rows.end) as f32 / scale);
                let part = rect(x, place.y + top, width as f32 / scale, bottom - top).snapped(scale);
                if !part.intersects(&view.outset(view.h * 0.5)) {
                    continue;
                }
                match parts.get(&index) {
                    Some(picture) => {
                        let source = rect(0.0, 0.0, picture.width as f32, picture.height as f32);
                        ui.scene.picture(part, picture, source, false, 1.0);
                    }
                    None => {
                        ui.scene.fill(part, c.track.fade(0.5));
                    }
                }
                wanted.push((index, rows));
            }
            shrunk(h) as f32 / scale
        });
        self.preview.parts.retain(|index, _| wanted.iter().any(|(i, _)| i == index));
        let next = wanted.into_iter().find(|(i, _)| !self.preview.parts.contains_key(i));
        if let (Some((index, rows)), None) = (next, self.preview.loading) {
            self.preview.loading = Some(index);
            let stitched = self.stitched.clone();
            let height = (shrunk(rows.end) - shrunk(rows.start)).max(1);
            self.preview.task.start(ui.waker(), move || {
                let part = output::preview(&*stitched, rows).ok()?;
                Some((index, width, shrink(&part, width, height)?))
            });
        }
    }
}

impl View for ScrollWindow {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let c = ui.colors;
        let mut area = title_bar(ui, t("ShotScroll"), true);
        area = rect(area.x + 16.0, area.y, area.w - 32.0, area.h - 16.0);
        if let Some(note) = self.note {
            let used = ui.notice(area, icons::INFO, t(note), c.info, c.info_text);
            area.cut_top(used + 12.0);
        }
        if let Some(error) = &self.error {
            let used = ui.notice(area, icons::ERROR, error, c.danger.fade(0.14), c.danger_text);
            area.cut_top(used + 12.0);
        }

        let busy = self.saving.is_running();
        let foot = area.cut_bottom(CONTROL_HEIGHT);
        area.cut_bottom(12.0);
        let mut buttons = vec![RowButton::new("close", t("ShotClose"))];
        if !self.pdf_only {
            buttons.push(RowButton::new("copy", t("ShotCopy")).icon(icons::COPY));
            buttons.push(RowButton::new("image", t("ShotSaveImage")).icon(icons::SAVE));
        }
        buttons.push(RowButton::new("pdf", t("ShotSavePdf")).icon(icons::FILE).primary());
        let used: f32 = buttons.iter().map(|b| ui.button_width(b.text, b.icon).max(88.0) + 8.0).sum();
        let clicked = ui.enabled(!busy, |ui| ui.dialog_buttons(foot, &buttons));
        let clicked = clicked.map(|i| buttons[i].id);
        let hwnd = ui.hwnd().0 as isize;
        let mut status = rect(foot.x, foot.y, foot.w - used, foot.h);
        if busy {
            ui.spinner(status.cut_left(18.0).centered(16.0, 16.0));
            status.cut_left(8.0);
            ui.label(status, t("ShotSaving"), BODY, c.text_secondary);
        } else if self.copied {
            ui.icon(status.cut_left(18.0), icons::CHECK, 14.0, c.ok_text);
            status.cut_left(6.0);
            ui.label(status, t("ShotColorCopied"), BODY, c.ok_text);
        } else {
            let size = format!("{} × {}", self.stitched.width(), self.stitched.height());
            ui.label(status, size, SMALL, c.text_muted);
        }
        self.show_preview(ui, area);

        if !busy {
            if clicked == Some("pdf") || (self.pdf_only && ui.take_key(|k| k.ctrl('S'))) {
                self.save(true);
            } else if clicked == Some("image") || ui.take_key(|k| k.ctrl('S')) {
                self.save(false);
            } else if clicked == Some("copy") || (!self.pdf_only && ui.take_key(|k| k.ctrl('C'))) {
                self.copy(hwnd);
            } else if clicked == Some("close") || ui.take_key(|k| k.plain(VK_ESCAPE)) {
                self.close_soon();
            }
        }
    }

    fn wake(&mut self) {
        if let Some(part) = self.preview.task.poll() {
            self.preview.loading = None;
            // The window may have another width by now.
            if let Some((index, width, part)) = part
                && width == self.preview.width
                && let Some(picture) = picture(&part)
            {
                self.preview.parts.insert(index, picture);
            }
        }
        match self.saving.poll() {
            Some(Ok(())) if self.closes => self.close_soon(),
            Some(Ok(())) => self.copied = true,
            Some(Err(message)) => self.error = Some(message),
            _ => {}
        }
    }

    fn visible(&mut self, visible: bool) {
        if !visible {
            self.preview.parts.clear();
            self.stitched.release_cache();
        }
    }

    fn close(&mut self, _: &Window) -> bool {
        // Half of a file would be left behind.
        !self.saving.is_running()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinking_averages() {
        let pixels = (0..64).map(|i| if i % 2 == 0 { 0xFFFF_FFFF } else { 0xFF00_0000 }).collect();
        let image = Bitmap::new(8, 8, pixels).unwrap();
        let small = shrink(&image, 4, 4).unwrap();
        assert_eq!((small.width(), small.height()), (4, 4));
        assert!(small.pixels().iter().all(|p| *p == 0xFF7F_7F7F), "{:x?}", small.pixels());
        assert_eq!(shrink(&image, 5, 3).unwrap().pixels().len(), 15);
        assert_eq!(shrink(&image, 20, 20).unwrap().width(), 8);
    }
}
