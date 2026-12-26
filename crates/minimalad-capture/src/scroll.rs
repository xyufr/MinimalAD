//! Scrolls the program under the selected area with the mouse wheel and joins the pictures.
//!
//! [`run`] blocks until the user is done, so it belongs on a worker thread. The UI shows a bar, a frame and a grip
//! around the area, all excluded from capture (`WDA_EXCLUDEFROMCAPTURE`) and never activated. It passes what the user
//! does to [`ScrollControl`] and shows the events. At the end of the automatic part the area stays open: the user can
//! scroll further or drag its lower edge until everything is included.

use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::bitmap::Bitmap;
use crate::error::Result;
use crate::geometry::{self, PixelRect};
use crate::grab::ScreenGrabber;
use crate::output::is_pdf_only;
use crate::screen::{self, MonitorArea};
use crate::stitcher::{ScrollMismatch, ScrollStep, ScrollStitcher, is_same_picture};

/// Only for the time and memory it takes; an endless page has to stop somewhere.
pub const MAX_PIXELS: usize = 500_000_000;
const WHEEL_NOTCH: i32 = 120;
const MAX_NOTCHES: usize = 10;
const MAX_REACTION_TIME: Duration = Duration::from_millis(1200);
const MIN_AREA_HEIGHT: i32 = 40;
/// How much of the area one step should move; the rest is the overlap for joining.
const STEP_PART: f64 = 0.5;

/// Size of the bar with the progress and the buttons, before scaling.
pub const BAR_SIZE: (f64, f64) = (560.0, 58.0);

/// What the engine needs from the screen. Tests replace it with a simulated program.
pub trait ScrollHost {
    fn capture(&mut self, area: PixelRect, pixels: &mut Vec<u32>) -> Result<()>;
    /// Turns the mouse wheel at the pointer; negative scrolls down.
    fn turn_wheel(&mut self, delta: i32);
    fn cursor(&mut self) -> (i32, i32);
    fn move_cursor(&mut self, x: i32, y: i32);
    fn activate_window_at(&mut self, x: i32, y: i32);
    fn wait(&mut self, time: Duration);
    /// Time since any fixed moment.
    fn now(&mut self) -> Duration;
}

/// The real screen.
pub struct ScreenHost {
    grabber: ScreenGrabber,
    start: Instant,
}

impl Default for ScreenHost {
    fn default() -> Self {
        Self { grabber: ScreenGrabber::default(), start: Instant::now() }
    }
}

impl ScrollHost for ScreenHost {
    fn capture(&mut self, area: PixelRect, pixels: &mut Vec<u32>) -> Result<()> {
        self.grabber.grab_into(area, pixels)
    }

    fn turn_wheel(&mut self, delta: i32) {
        screen::turn_wheel(delta);
    }

    fn cursor(&mut self) -> (i32, i32) {
        screen::cursor()
    }

    fn move_cursor(&mut self, x: i32, y: i32) {
        screen::move_cursor(x, y);
    }

    fn activate_window_at(&mut self, x: i32, y: i32) {
        screen::activate_window_at(x, y);
    }

    fn wait(&mut self, time: Duration) {
        std::thread::sleep(time);
    }

    fn now(&mut self) -> Duration {
        self.start.elapsed()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollEvent {
    /// Text keys for the two lines of the bar. The first line continues with `  ·  width × height`; without a status
    /// it stays as it is.
    Status { status: Option<&'static str>, hint: &'static str, width: usize, height: usize },
    /// False while it scrolls by itself: the button says `ShotScrollStop`, and the grip is hidden. True afterwards:
    /// it says `ShotScrollDone`, and the grip and the button `ShotScrollContinue` are visible.
    Adjusting(bool),
    /// The windows around the area must move.
    AreaChanged(PixelRect),
}

pub struct ScrollResult {
    pub picture: ScrollStitcher,
    /// Key of the text to show when the picture is not the whole content.
    pub note: Option<&'static str>,
}

struct State {
    area: PixelRect,
    adjusting: bool,
    stop: bool,
    finish: bool,
    keep_scrolling: bool,
    over_bar: bool,
    /// While the lower edge is dragged: the distance between the pointer and the edge.
    drag_offset: Option<i32>,
    resized: bool,
}

/// What the user does during a scrolling capture. Shared between the UI and the worker thread.
pub struct ScrollControl {
    monitor: MonitorArea,
    state: Mutex<State>,
}

impl ScrollControl {
    /// `area` and the monitor in physical screen pixels.
    pub fn new(area: PixelRect, monitor: MonitorArea) -> Self {
        let state = State {
            area,
            adjusting: false,
            stop: false,
            finish: false,
            keep_scrolling: false,
            over_bar: false,
            drag_offset: None,
            resized: false,
        };
        Self { monitor, state: Mutex::new(state) }
    }

    /// For the main button and Esc. The first time ends the automatic scrolling, the second time the capture.
    pub fn stop_or_finish(&self) {
        let mut state = self.state.lock();
        state.stop = true;
        state.finish |= state.adjusting;
    }

    /// Ends the capture in any case, for example when the program exits.
    pub fn close(&self) {
        let mut state = self.state.lock();
        (state.stop, state.finish) = (true, true);
    }

    /// Scrolls on by itself after the user adjusted something.
    pub fn keep_scrolling(&self) {
        self.state.lock().keep_scrolling = true;
    }

    /// The wheel must not turn while the pointer is over our own bar.
    pub fn set_pointer_over_bar(&self, over: bool) {
        self.state.lock().over_bar = over;
    }

    /// Starts moving the lower edge. `y` is the pointer position on the screen.
    pub fn begin_drag(&self, y: i32) {
        let mut state = self.state.lock();
        if state.adjusting {
            state.drag_offset = Some(state.area.bottom() - y);
        }
    }

    /// Returns the new area while the edge is dragged.
    pub fn drag_to(&self, y: i32) -> Option<PixelRect> {
        let mut state = self.state.lock();
        let height = y + state.drag_offset? - state.area.y;
        let most = (self.monitor.bounds.bottom() - state.area.y).max(MIN_AREA_HEIGHT);
        state.area.height = height.clamp(MIN_AREA_HEIGHT, most);
        Some(state.area)
    }

    /// Also when Windows takes the mouse capture away.
    pub fn end_drag(&self) {
        let mut state = self.state.lock();
        state.resized |= state.drag_offset.take().is_some();
    }

    pub fn area(&self) -> PixelRect {
        self.state.lock().area
    }

    fn stopped(&self) -> bool {
        self.state.lock().stop
    }

    fn finished(&self) -> bool {
        self.state.lock().finish
    }
}

/// Width of the frame around the area.
pub fn border_width(scale: f64) -> i32 {
    ((2.0 * scale).round_ties_even() as i32).max(2)
}

/// The frame around the area.
pub fn frame_bounds(area: PixelRect, scale: f64) -> PixelRect {
    let border = border_width(scale);
    PixelRect::new(area.x - border, area.y - border, area.width + 2 * border, area.height + 2 * border)
}

pub fn bar_bounds(area: PixelRect, monitor: MonitorArea) -> PixelRect {
    let [width, height] = [BAR_SIZE.0, BAR_SIZE.1].map(|size| (size * monitor.scale).round_ties_even());
    let (x, y) = geometry::place_toolbar(area, width, height, 18.0 * monitor.scale, monitor.bounds);
    PixelRect::new(x as i32, y as i32, width as i32, height as i32)
}

/// Handle for dragging, centered on the lower edge, but always on the monitor.
pub fn grip_bounds(area: PixelRect, monitor: MonitorArea) -> PixelRect {
    let [width, height] = [64.0, 20.0].map(|size: f64| (size * monitor.scale).round_ties_even() as i32);
    let y = (area.bottom() - height / 2).min(monitor.bounds.bottom() - height);
    PixelRect::new(area.x + (area.width - width) / 2, y, width, height)
}

/// Captures until the user is done. The area must be free of our own windows; give a closing overlay about 200 ms to
/// disappear before calling this.
pub fn run(
    control: &ScrollControl,
    host: &mut dyn ScrollHost,
    on_event: &mut dyn FnMut(ScrollEvent),
) -> Result<ScrollResult> {
    let area = control.area();
    let mut engine = Engine {
        control,
        host,
        on_event,
        x: area.x,
        width: area.width,
        notch_height: 0.0,
        pointer: None,
        still_part: 0.0,
    };
    engine.point_at_area();
    engine.show(Some("ShotScrollRunning"), "ShotScrollRunningHint", area.height as usize);
    let first = engine.capture_settled(area)?;
    let mut stitcher = ScrollStitcher::new(first)?;
    let note = loop {
        {
            let mut state = control.state.lock();
            state.keep_scrolling = false;
            state.stop = state.finish;
            state.adjusting = false;
        }
        (engine.on_event)(ScrollEvent::Adjusting(false));
        engine.point_at_area();
        let mut note = engine.scroll_to_end(&mut stitcher)?;
        if control.finished() {
            break note;
        }
        control.state.lock().adjusting = true;
        (engine.on_event)(ScrollEvent::Adjusting(true));
        note = engine.adjust(&mut stitcher, note)?;
        let state = control.state.lock();
        if state.finish || !state.keep_scrolling {
            break note;
        }
    };
    Ok(ScrollResult { picture: stitcher, note })
}

struct Engine<'a> {
    control: &'a ScrollControl,
    host: &'a mut dyn ScrollHost,
    on_event: &'a mut dyn FnMut(ScrollEvent),
    x: i32,
    width: i32,
    notch_height: f64,
    /// Where the wheel scrolls the page, and how much of the area stays still then, for example a sidebar.
    pointer: Option<(i32, i32)>,
    still_part: f64,
}

impl Engine<'_> {
    fn show(&mut self, status: Option<&'static str>, hint: &'static str, height: usize) {
        (self.on_event)(ScrollEvent::Status { status, hint, width: self.width as usize, height });
    }

    fn point_at_area(&mut self) {
        let (x, _) = self.pointer.unwrap_or(self.pointer_positions()[0]);
        let area = self.control.area();
        let y = area.y + area.height / 2;
        self.host.move_cursor(x, y);
        self.host.activate_window_at(x, y);
    }

    /// The wheel scrolls whatever is under the pointer. The left margin comes first, because a code box in the middle
    /// of a page can have its own scroll bar.
    fn pointer_positions(&self) -> [(i32, i32); 3] {
        let area = self.control.area();
        let margin = ((6.0 * self.control.monitor.scale).round_ties_even() as i32).min(self.width / 4);
        let y = area.y + area.height / 2;
        [(self.x + margin, y), (self.x + self.width / 2, y), (self.x + self.width - 4 * margin, y)]
    }

    /// More unmoved content than this means that only something inside the page scrolled.
    fn still_limit(&self) -> f64 {
        if self.pointer.is_none() { 0.5 } else { (self.still_part + 0.1).max(0.2) }
    }

    fn can_scroll(&mut self) -> bool {
        let (x, y) = self.host.cursor();
        let state = self.control.state.lock();
        state.area.contains(x as f64, y as f64) && !state.over_bar
    }

    /// The part of the screen the pictures show: the area, unless the user is changing its height right now.
    fn frame_area(&self, stitcher: &ScrollStitcher) -> PixelRect {
        PixelRect { height: stitcher.frame_height() as i32, ..self.control.area() }
    }

    /// Waits until smooth scrolling has ended. Animations never settle, so the wait is limited.
    fn capture_settled(&mut self, area: PixelRect) -> Result<Bitmap> {
        let (mut previous, mut current) = (Vec::new(), Vec::new());
        self.host.wait(Duration::from_millis(120));
        self.host.capture(area, &mut previous)?;
        let mut same = 0;
        for _ in 0..16 {
            if self.control.stopped() || same == 2 {
                break;
            }
            self.host.wait(Duration::from_millis(50));
            self.host.capture(area, &mut current)?;
            same = if is_same_picture(&current, &previous) { same + 1 } else { 0 };
            std::mem::swap(&mut previous, &mut current);
        }
        Bitmap::new(area.width as usize, area.height as usize, previous)
    }

    fn add_frame(&mut self, stitcher: &mut ScrollStitcher, expected: usize, max_still_part: f64) -> Result<ScrollStep> {
        let frame = self.capture_settled(self.frame_area(stitcher))?;
        let step = stitcher.add(&frame, expected, max_still_part)?;
        // An animation, for example at the end of the page, is not a scroll.
        if step == ScrollStep::NoOverlap && stitcher.explain(&frame, max_still_part)? == ScrollMismatch::ContentChanged
        {
            return Ok(ScrollStep::Unchanged);
        }
        Ok(step)
    }

    fn step(
        &mut self,
        stitcher: &mut ScrollStitcher,
        notches: usize,
        expected: usize,
        max_still_part: f64,
    ) -> Result<ScrollStep> {
        self.host.turn_wheel(-(notches as i32) * WHEEL_NOTCH);
        let mut step = self.add_frame(stitcher, expected, max_still_part)?;
        // A busy page can react late. Turning the wheel again now would move it twice.
        let start = self.host.now();
        while step == ScrollStep::Unchanged && self.host.now() - start < MAX_REACTION_TIME && !self.control.stopped() {
            step = self.add_frame(stitcher, expected, max_still_part)?;
        }
        Ok(step)
    }

    fn undo(&mut self, stitcher: &ScrollStitcher, notches: usize) -> Result<()> {
        self.host.turn_wheel(notches as i32 * WHEEL_NOTCH);
        self.capture_settled(self.frame_area(stitcher)).map(drop)
    }

    /// Finds the position that scrolls the largest part of the area. False if nothing scrolls.
    fn find_pointer(&mut self, stitcher: &mut ScrollStitcher) -> Result<bool> {
        let mut found: Option<(f64, (i32, i32))> = None;
        for position in self.pointer_positions() {
            if self.control.stopped() {
                break;
            }
            self.host.move_cursor(position.0, position.1);
            let still = match self.step(stitcher, 1, 0, 0.1)? {
                ScrollStep::Added => {
                    self.notch_height = stitcher.last_shift() as f64;
                    self.pointer = Some(position);
                    self.still_part = stitcher.last_still_part();
                    return Ok(true);
                }
                ScrollStep::Unchanged => continue,
                ScrollStep::Partial => stitcher.last_still_part(),
                ScrollStep::NoOverlap => 1.0,
            };
            if found.is_none_or(|(least, _)| still < least) {
                found = Some((still, position));
            }
            self.undo(stitcher, 1)?;
        }
        if let Some((least, best)) = found {
            self.pointer = Some(best);
            self.still_part = least;
            self.host.move_cursor(best.0, best.1);
        }
        Ok(found.is_some())
    }

    /// The pointer is over something with its own scroll bar: goes back and tries the other positions.
    fn leave_inner_area(
        &mut self,
        stitcher: &mut ScrollStitcher,
        notches: usize,
        expected: usize,
    ) -> Result<ScrollStep> {
        self.undo(stitcher, notches)?;
        let mut only_partial = true;
        for position in self.pointer_positions() {
            if self.control.stopped() {
                return Ok(ScrollStep::Unchanged);
            }
            self.host.move_cursor(position.0, position.1);
            let step = self.step(stitcher, notches, expected, self.still_limit())?;
            match step {
                ScrollStep::Added | ScrollStep::NoOverlap => {
                    self.pointer = Some(position);
                    return Ok(step);
                }
                ScrollStep::Partial => self.undo(stitcher, notches)?,
                ScrollStep::Unchanged => only_partial = false,
            }
        }
        self.point_at_area();
        // The same everywhere: it is the page after all. Otherwise the page is at its end and only the inner part moves.
        if only_partial { self.step(stitcher, notches, expected, 1.0) } else { Ok(ScrollStep::Unchanged) }
    }

    /// Returns the reason if it ended before the bottom.
    fn scroll_to_end(&mut self, stitcher: &mut ScrollStitcher) -> Result<Option<&'static str>> {
        if self.pointer.is_none() && !self.find_pointer(stitcher)? {
            return Ok((!self.control.stopped()).then_some("ShotScrollNotMoved"));
        }
        let mut unchanged = 0;
        let mut lost = false;
        while !self.control.stopped() {
            if is_full(stitcher) {
                return Ok(Some("ShotScrollLimit"));
            }
            if !self.can_scroll() {
                // The user moved the pointer away, for example to the stop button. The wheel would scroll something
                // else.
                self.show(Some("ShotScrollRunning"), "ShotScrollPaused", stitcher.height());
                self.host.wait(Duration::from_millis(100));
                continue;
            }
            let hint = if is_pdf_only(stitcher) { "ShotScrollPdfHint" } else { "ShotScrollRunningHint" };
            self.show(Some("ShotScrollRunning"), hint, stitcher.height());

            let height = stitcher.frame_height() as f64;
            let notches = if self.notch_height > 0.0 {
                ((height * STEP_PART * (1.0 - self.still_part) / self.notch_height) as usize).clamp(1, MAX_NOTCHES)
            } else {
                1
            };
            let expected = (notches as f64 * self.notch_height) as usize;
            let mut step = self.step(stitcher, notches, expected, self.still_limit())?;
            if step == ScrollStep::Partial {
                step = self.leave_inner_area(stitcher, notches, expected)?;
            }

            let exact = step == ScrollStep::Added;
            lost |= step == ScrollStep::NoOverlap;
            let back = (notches / 2).max(1);
            for i in 1..=3 {
                if step != ScrollStep::NoOverlap || self.control.stopped() || !self.can_scroll() {
                    break;
                }
                // It went too far, or something else moved: go back a little and compare again.
                self.host.turn_wheel(back as i32 * WHEEL_NOTCH);
                let expected = (notches.saturating_sub(i * back) as f64 * self.notch_height) as usize;
                step = self.add_frame(stitcher, expected, self.still_limit())?;
            }
            if lost
                && matches!(step, ScrollStep::NoOverlap | ScrollStep::Unchanged)
                && !self.control.stopped()
                && self.can_scroll()
            {
                // At the end of the page the last step is shorter than expected, and a banner can cover most of it.
                step = self.step(stitcher, notches, 0, 1.0)?;
            }

            match step {
                ScrollStep::Added => {
                    unchanged = 0;
                    lost = false;
                    if exact {
                        // The last step before the bottom is shorter than the others and must not change the measure.
                        self.notch_height = self.notch_height.max(stitcher.last_shift() as f64 / notches as f64);
                    }
                }
                ScrollStep::NoOverlap => return Ok(Some("ShotScrollLost")),
                ScrollStep::Unchanged | ScrollStep::Partial => {
                    unchanged += 1;
                    if unchanged == 2 {
                        // Twice, because reaching the bottom can make a page load more content.
                        // Going back after a failed step can also end where it started; that is not the bottom.
                        return Ok(lost.then_some("ShotScrollLost"));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Adds what the user scrolls to and follows the lower edge, until the user is done or continues.
    fn adjust(&mut self, stitcher: &mut ScrollStitcher, note: Option<&'static str>) -> Result<Option<&'static str>> {
        let mut note = note;
        // The first line says why the scrolling ended.
        let status = match note {
            Some("ShotScrollLimit") => "ShotScrollFull",
            Some("ShotScrollLost") => "ShotScrollBroken",
            Some("ShotScrollNotMoved") => "ShotScrollStill",
            _ if self.control.stopped() => "ShotScrollStopped",
            _ => "ShotScrollAtEnd",
        };
        self.show(Some(status), "ShotScrollAdjustHint", stitcher.height());

        // False while the area shows something that does not continue the picture.
        let mut aligned = note != Some("ShotScrollLost");
        let mut mismatch_hint = "ShotScrollBackHint";
        let mut last: Option<Bitmap> = None;
        let mut buffer = Vec::new();
        loop {
            let (resized, dragging, area) = {
                let state = self.control.state.lock();
                if state.finish || state.keep_scrolling {
                    break;
                }
                (state.resized, state.drag_offset.is_some(), state.area)
            };
            self.host.wait(Duration::from_millis(60));
            if dragging {
                let height = (stitcher.height() as i64 + area.height as i64 - stitcher.frame_height() as i64).max(0);
                self.show(Some("ShotScrollStopped"), "ShotScrollAdjustHint", height as usize);
                continue;
            }
            if resized {
                if self.apply_resize(stitcher, aligned)? {
                    note = None;
                }
                let hint = if aligned { "ShotScrollAdjustHint" } else { mismatch_hint };
                self.show(Some("ShotScrollStopped"), hint, stitcher.height());
                last = None;
                continue;
            }

            // Pictures taken during a smooth scroll are as good as any other.
            let area = self.frame_area(stitcher);
            self.host.capture(area, &mut buffer)?;
            if last.as_ref().is_some_and(|last| is_same_picture(last.pixels(), &buffer)) {
                continue;
            }
            let frame = Bitmap::new(area.width as usize, area.height as usize, std::mem::take(&mut buffer))?;
            last = Some(frame.clone());
            if is_full(stitcher) {
                note = Some("ShotScrollLimit");
                self.show(Some("ShotScrollFull"), "ShotScrollAdjustHint", stitcher.height());
                continue;
            }
            let step = stitcher.add(&frame, 0, self.still_limit())?;
            aligned = true;
            match step {
                ScrollStep::Added => {
                    note = None;
                    self.show(Some("ShotScrollStopped"), "ShotScrollAdjustHint", stitcher.height());
                }
                ScrollStep::NoOverlap => {
                    // The capture continues as soon as the last part is visible again.
                    let mismatch = stitcher.explain(&frame, self.still_limit())?;
                    // Changed content is still at the right position.
                    aligned = mismatch == ScrollMismatch::ContentChanged;
                    mismatch_hint = match mismatch {
                        ScrollMismatch::ScrolledUp => "ShotScrollUpHint",
                        ScrollMismatch::ContentChanged => "ShotScrollChangedHint",
                        ScrollMismatch::Unknown => "ShotScrollBackHint",
                    };
                    self.show(Some("ShotScrollStopped"), mismatch_hint, stitcher.height());
                }
                ScrollStep::Partial => self.show(Some("ShotScrollStopped"), "ShotScrollInnerHint", stitcher.height()),
                ScrollStep::Unchanged => self.show(None, "ShotScrollAdjustHint", stitcher.height()),
            }
        }
        self.control.end_drag();
        if self.control.state.lock().resized && self.apply_resize(stitcher, aligned)? {
            note = None;
        }
        Ok(note)
    }

    fn apply_resize(&mut self, stitcher: &mut ScrollStitcher, aligned: bool) -> Result<bool> {
        let area = {
            let mut state = self.control.state.lock();
            state.resized = false;
            // While the user already drags again, the end of that drag decides.
            if !aligned && state.drag_offset.is_none() {
                state.area.height = stitcher.frame_height() as i32;
            }
            state.area
        };
        if aligned && area.height as usize != stitcher.frame_height() {
            let mut pixels = Vec::new();
            self.host.capture(area, &mut pixels)?;
            stitcher.resize(&Bitmap::new(area.width as usize, area.height as usize, pixels)?)?;
        }
        (self.on_event)(ScrollEvent::AreaChanged(area));
        Ok(aligned)
    }
}

fn is_full(stitcher: &ScrollStitcher) -> bool {
    stitcher.height() * stitcher.width() >= MAX_PIXELS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitmap::PixelRows;
    use crate::test_page::*;
    use std::collections::VecDeque;

    const NOTCH: usize = 50;
    /// The simulated program fills the screen from here on.
    const LEFT: i32 = -300;
    const AREA: PixelRect = PixelRect::new(LEFT, 100, PAGE_WIDTH as i32, 300);

    /// A program that scrolls a page smoothly, and a user who does something at certain times.
    struct Program<'a> {
        page: Vec<u32>,
        control: &'a ScrollControl,
        time: Duration,
        /// Current position and where the wheel wants it to be.
        scroll: usize,
        target: usize,
        cursor: (i32, i32),
        /// A box in the page with its own content takes the wheel from this column on.
        inner_from: Option<i32>,
        inner: usize,
        user: VecDeque<(u64, Box<dyn FnMut(&mut Program) + 'a>)>,
    }

    impl<'a> Program<'a> {
        fn new(control: &'a ScrollControl, height: usize) -> Self {
            Self {
                page: create_page(height),
                control,
                time: Duration::ZERO,
                scroll: 0,
                target: 0,
                cursor: (0, 0),
                inner_from: None,
                inner: 0,
                user: VecDeque::new(),
            }
        }

        fn end(&self) -> usize {
            self.page.len() / PAGE_WIDTH - 600
        }

        fn at(mut self, ms: u64, action: impl FnMut(&mut Program) + 'a) -> Self {
            self.user.push_back((ms, Box::new(action)));
            self
        }
    }

    impl ScrollHost for Program<'_> {
        fn capture(&mut self, area: PixelRect, pixels: &mut Vec<u32>) -> Result<()> {
            assert_eq!((area.x, area.y, area.width), (AREA.x, AREA.y, AREA.width));
            // The frame height must not matter for the scroll bar, so there is none here.
            let start = self.scroll * PAGE_WIDTH;
            *pixels = self.page[start..start + area.height as usize * PAGE_WIDTH].to_vec();
            if self.inner_from.is_some() {
                for y in 100..220.min(area.height as usize) {
                    let source = (self.inner + y) * PAGE_WIDTH;
                    let row = &self.page[source + 40..source + 140];
                    pixels[y * PAGE_WIDTH + 40..][..100].copy_from_slice(row);
                }
            }
            Ok(())
        }

        fn turn_wheel(&mut self, delta: i32) {
            let distance = -delta / WHEEL_NOTCH * NOTCH as i32;
            let end = self.end();
            let inner = self.inner_from.is_some_and(|x| self.cursor.0 >= x);
            let position = if inner { &mut self.inner } else { &mut self.target };
            *position = (*position as i32 + distance).clamp(0, end as i32) as usize;
        }

        fn cursor(&mut self) -> (i32, i32) {
            self.cursor
        }

        fn move_cursor(&mut self, x: i32, y: i32) {
            self.cursor = (x, y);
        }

        fn activate_window_at(&mut self, _: i32, _: i32) {}

        fn wait(&mut self, time: Duration) {
            self.time += time;
            assert!(self.time < Duration::from_secs(600), "it never ends");
            // Smooth scrolling takes 100 ms for any distance.
            self.scroll = if self.scroll < self.target && time < Duration::from_millis(100) {
                (self.scroll + 40).min(self.target)
            } else {
                self.target
            };
            while self.user.front().is_some_and(|(ms, _)| Duration::from_millis(*ms) <= self.time) {
                if let Some((_, mut action)) = self.user.pop_front() {
                    action(self);
                }
            }
        }

        fn now(&mut self) -> Duration {
            self.time
        }
    }

    fn control() -> ScrollControl {
        ScrollControl::new(AREA, MonitorArea { bounds: PixelRect::new(-1000, 0, 1000, 700), scale: 1.0 })
    }

    /// Runs with a user who is done as soon as the automatic part has ended, unless `adjust` does something else.
    fn capture(control: &ScrollControl, program: &mut Program, adjust: bool) -> (ScrollResult, Vec<ScrollEvent>) {
        let mut events = Vec::new();
        let result = run(control, program, &mut |event| {
            events.push(event);
            if event == ScrollEvent::Adjusting(true) && !adjust {
                control.stop_or_finish();
            }
        });
        (result.unwrap(), events)
    }

    fn assert_page(result: &ScrollResult, page: &[u32], height: usize) {
        assert_eq!(result.picture.height(), height);
        let mut rows = vec![0; height * PAGE_WIDTH];
        result.picture.copy_rows(0, height, &mut rows).unwrap();
        assert!(rows == page[..rows.len()]);
    }

    fn statuses(events: &[ScrollEvent]) -> Vec<&'static str> {
        let mut all: Vec<_> = events
            .iter()
            .filter_map(|e| if let ScrollEvent::Status { status, .. } = e { *status } else { None })
            .collect();
        all.dedup();
        all
    }

    #[test]
    fn scrolls_to_the_end_of_the_page() {
        let control = control();
        let mut program = Program::new(&control, 3100);
        let (result, events) = capture(&control, &mut program, false);
        assert_eq!(result.note, None);
        assert_page(&result, &program.page, 2500 + 300);
        assert_eq!(events[1], ScrollEvent::Adjusting(false));
        assert_eq!(program.cursor, (LEFT + 6, 250));
    }

    #[test]
    fn says_when_nothing_scrolls() {
        let control = control();
        let mut program = Program::new(&control, 600);
        let (result, _) = capture(&control, &mut program, false);
        assert_eq!(result.note, Some("ShotScrollNotMoved"));
        assert_eq!(result.picture.height(), 300);
    }

    #[test]
    fn avoids_a_box_with_its_own_scroll_bar() {
        let control = control();
        let mut program = Program::new(&control, 2000);
        // Everything but the left margin scrolls the inner box.
        program.inner_from = Some(LEFT + 20);
        let (result, _) = capture(&control, &mut program, false);
        assert_eq!(program.scroll, program.end());
        assert_eq!(program.inner, 0);
        assert!(result.picture.height() > 1000);
    }

    #[test]
    fn stops_and_continues_with_what_the_user_does() {
        let control = control();
        let mut program = Program::new(&control, 5000)
            .at(3_000, |p| p.control.stop_or_finish())
            // Scrolls by hand, drags the lower edge down by 100, and lets it scroll on.
            .at(5_000, |p| p.target = p.scroll + 120)
            .at(6_000, |p| {
                p.control.begin_drag(405);
                assert_eq!(p.control.drag_to(505).unwrap().height, 400);
            })
            .at(6_300, |p| p.control.end_drag())
            .at(7_000, |p| p.control.keep_scrolling())
            .at(12_000, |p| p.control.stop_or_finish())
            .at(14_000, |p| p.control.stop_or_finish());
        let (result, events) = capture(&control, &mut program, true);
        assert_eq!(result.note, None);
        assert_eq!(result.picture.frame_height(), 400);
        assert_page(&result, &program.page, program.scroll + 400);
        assert!(events.contains(&ScrollEvent::AreaChanged(PixelRect { height: 400, ..AREA })));
        assert_eq!(
            statuses(&events),
            ["ShotScrollRunning", "ShotScrollStopped", "ShotScrollRunning", "ShotScrollStopped"]
        );
    }

    #[test]
    fn explains_what_the_user_scrolled_wrongly_and_keeps_the_picture() {
        let control = control();
        let mut program = Program::new(&control, 5000)
            .at(3_000, |p| p.control.stop_or_finish())
            .at(5_000, |p| p.target = p.scroll - 100)
            .at(6_000, |p| (p.scroll, p.target) = (p.scroll + 2000, p.scroll + 2000))
            // Not aligned, so the edge goes back to where it was.
            .at(7_000, |p| {
                p.control.begin_drag(400);
                p.control.drag_to(300);
                p.control.end_drag();
            })
            .at(9_000, |p| p.control.close());
        let (result, events) = capture(&control, &mut program, true);
        let hints: Vec<_> = events
            .iter()
            .filter_map(|e| if let ScrollEvent::Status { hint, .. } = e { Some(*hint) } else { None })
            .collect();
        assert!(hints.contains(&"ShotScrollUpHint") && hints.contains(&"ShotScrollBackHint"), "{hints:?}");
        assert_eq!(control.area(), AREA);
        let height = result.picture.height();
        assert_page(&result, &program.page, height);
    }

    #[test]
    fn pauses_while_the_pointer_is_elsewhere() {
        let control = control();
        let mut program = Program::new(&control, 3100)
            .at(3_000, |p| p.cursor = (0, 0))
            .at(6_000, |p| p.cursor = (LEFT + 6, 250))
            .at(7_000, |p| p.control.set_pointer_over_bar(true))
            .at(9_000, |p| p.control.set_pointer_over_bar(false));
        let (result, events) = capture(&control, &mut program, false);
        let paused =
            events.iter().filter(|e| matches!(e, ScrollEvent::Status { hint: "ShotScrollPaused", .. })).count();
        assert!((25..=55).contains(&paused), "{paused}");
        assert_page(&result, &program.page, 2800);
    }

    #[test]
    fn places_the_windows_around_the_area() {
        let monitor = MonitorArea { bounds: PixelRect::new(0, 0, 1920, 1080), scale: 1.5 };
        let area = PixelRect::new(100, 100, 1000, 980);
        assert_eq!(frame_bounds(area, 1.5), PixelRect::new(97, 97, 1006, 986));
        assert_eq!(grip_bounds(area, monitor), PixelRect::new(552, 1050, 96, 30));
        // No room below or above, so inside.
        assert_eq!(bar_bounds(area, monitor), PixelRect::new(260, 966, 840, 87));
        let control = control();
        control.begin_drag(400);
        assert_eq!(control.drag_to(300), None, "only while adjusting");
    }
}
