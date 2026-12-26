//! DirectWrite: fonts, measuring and a cache of laid-out text.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use minimalad_win32::wide;
use windows::Win32::Graphics::DirectWrite::*;
use windows::core::{BOOL, Interface, PCWSTR, Result, w};

use crate::geometry::Size;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontFace {
    /// Segoe UI Variable Text.
    #[default]
    Ui,
    /// Segoe UI Variable Display, for titles and big numbers.
    Display,
    Mono,
    /// Segoe Fluent Icons.
    Icon,
    /// A family registered with [`TextEngine::custom_face`].
    Custom(u16),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub size: f32,
    pub weight: u16,
    pub face: FontFace,
    pub align: Align,
    /// Centered vertically in its rectangle; otherwise at the top.
    pub middle: bool,
    pub wrap: bool,
    pub underline: bool,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            size: 13.0,
            weight: 400,
            face: FontFace::Ui,
            align: Align::Start,
            middle: true,
            wrap: false,
            underline: false,
        }
    }
}

impl TextStyle {
    pub const fn size(size: f32) -> Self {
        Self { size, weight: 400, face: FontFace::Ui, align: Align::Start, middle: true, wrap: false, underline: false }
    }
    pub const fn icon(size: f32) -> Self {
        let mut style = Self::size(size);
        style.face = FontFace::Icon;
        style.align = Align::Center;
        style
    }
    pub const fn weight(mut self, weight: u16) -> Self {
        self.weight = weight;
        self
    }
    pub const fn semibold(self) -> Self {
        self.weight(600)
    }
    pub const fn face(mut self, face: FontFace) -> Self {
        self.face = face;
        self
    }
    pub const fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }
    pub const fn center(self) -> Self {
        self.align(Align::Center)
    }
    pub const fn end(self) -> Self {
        self.align(Align::End)
    }
    pub const fn wrapped(mut self) -> Self {
        self.wrap = true;
        self.middle = false;
        self
    }
    pub const fn top(mut self) -> Self {
        self.middle = false;
        self
    }
}

type FormatKey = (u32, u16, FontFace, Align, bool, bool);

struct Layout {
    layout: IDWriteTextLayout,
    used: u32,
}

/// Fonts and text layouts for all windows of the UI thread.
pub struct TextEngine {
    factory: IDWriteFactory,
    collection: IDWriteFontCollection,
    formats: RefCell<HashMap<FormatKey, IDWriteTextFormat>>,
    layouts: RefCell<HashMap<u64, Layout>>,
    clock: Cell<u32>,
    custom: RefCell<Vec<Rc<str>>>,
    families: [&'static str; 4],
}

/// Above this many layouts, the ones that were not used lately are dropped.
const CACHE_LIMIT: usize = 700;
/// "As wide as it gets" for a single line.
const UNLIMITED: f32 = 100_000.0;

impl TextEngine {
    pub fn new() -> Result<Rc<Self>> {
        // SAFETY: plain COM calls with valid out pointers.
        unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut collection = None;
            factory.GetSystemFontCollection(&mut collection, false)?;
            let collection = collection.ok_or_else(windows::core::Error::from_thread)?;
            let pick = |names: &[&'static str]| {
                names.iter().copied().find(|n| has_family(&collection, n)).unwrap_or("Segoe UI")
            };
            let families = [
                pick(&["Segoe UI Variable Text", "Segoe UI"]),
                pick(&["Segoe UI Variable Display", "Segoe UI"]),
                pick(&["Cascadia Mono", "Consolas"]),
                pick(&["Segoe Fluent Icons", "Segoe MDL2 Assets"]),
            ];
            Ok(Rc::new(Self {
                factory,
                collection,
                formats: RefCell::default(),
                layouts: RefCell::default(),
                clock: Cell::new(0),
                custom: RefCell::default(),
                families,
            }))
        }
    }

    /// Registers a font family by name. Unknown families fall back to Segoe UI.
    pub fn custom_face(&self, family: &str) -> FontFace {
        let mut custom = self.custom.borrow_mut();
        let index = custom.iter().position(|f| &**f == family).unwrap_or_else(|| {
            custom.push(family.into());
            custom.len() - 1
        });
        FontFace::Custom(index as u16)
    }

    fn family(&self, face: FontFace) -> Rc<str> {
        match face {
            FontFace::Ui => self.families[0].into(),
            FontFace::Display => self.families[1].into(),
            FontFace::Mono => self.families[2].into(),
            FontFace::Icon => self.families[3].into(),
            FontFace::Custom(index) => self
                .custom
                .borrow()
                .get(usize::from(index))
                .filter(|f| has_family(&self.collection, f))
                .cloned()
                .unwrap_or_else(|| "Segoe UI".into()),
        }
    }

    fn format(&self, style: &TextStyle) -> Result<IDWriteTextFormat> {
        let key = (style.size.to_bits(), style.weight, style.face, style.align, style.middle, style.wrap);
        if let Some(format) = self.formats.borrow().get(&key) {
            return Ok(format.clone());
        }
        let family = wide(&*self.family(style.face));
        // SAFETY: the strings are null-terminated and live during the call.
        let format = unsafe {
            let format = self.factory.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None::<&IDWriteFontCollection>,
                DWRITE_FONT_WEIGHT(i32::from(style.weight)),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                style.size,
                w!(""),
            )?;
            format.SetTextAlignment(match style.align {
                Align::Start => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::End => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            format.SetParagraphAlignment(if style.middle {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            })?;
            if !style.wrap {
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            }
            if style.face != FontFace::Icon {
                let sign = self.factory.CreateEllipsisTrimmingSign(&format)?;
                let trimming =
                    DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                format.SetTrimming(&trimming, &sign)?;
            }
            format
        };
        self.formats.borrow_mut().insert(key, format.clone());
        Ok(format)
    }

    pub(crate) fn layout(&self, text: &str, style: &TextStyle, w: f32, h: f32) -> Result<IDWriteTextLayout> {
        let mut hasher = std::hash::DefaultHasher::new();
        text.hash(&mut hasher);
        (style.size.to_bits(), style.weight, style.face, style.align, style.middle, style.wrap, style.underline)
            .hash(&mut hasher);
        (w.to_bits(), h.to_bits()).hash(&mut hasher);
        let key = hasher.finish();

        let now = self.clock.get().wrapping_add(1);
        self.clock.set(now);
        let mut layouts = self.layouts.borrow_mut();
        if let Some(found) = layouts.get_mut(&key) {
            found.used = now;
            return Ok(found.layout.clone());
        }
        let format = self.format(style)?;
        let units: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: the slice carries its length; the sizes are finite and not negative.
        let layout = unsafe { self.factory.CreateTextLayout(&units, &format, w.max(0.0), h.max(0.0)) }?;
        if style.underline {
            let all = DWRITE_TEXT_RANGE { startPosition: 0, length: units.len() as u32 };
            // SAFETY: the range covers the text of this layout.
            unsafe { layout.SetUnderline(true, all) }?;
        }
        if layouts.len() >= CACHE_LIMIT {
            layouts.retain(|_, l| now.wrapping_sub(l.used) < CACHE_LIMIT as u32 / 2);
        }
        layouts.insert(key, Layout { layout: layout.clone(), used: now });
        Ok(layout)
    }

    /// Size of the text. Wrapping styles break at `max_width`.
    pub fn measure(&self, text: &str, style: &TextStyle, max_width: f32) -> Size {
        let mut style = TextStyle { align: Align::Start, middle: false, ..*style };
        style.underline = false;
        let width = if style.wrap { max_width } else { UNLIMITED };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        match self.layout(text, &style, width, UNLIMITED) {
            // SAFETY: `metrics` is a valid out pointer.
            Ok(layout) if unsafe { layout.GetMetrics(&mut metrics) }.is_ok() => {
                Size { w: metrics.widthIncludingTrailingWhitespace.ceil(), h: metrics.height.ceil() }
            }
            _ => Size { w: 0.0, h: style.size * 1.33 },
        }
    }

    /// Whether the text needs more room than `width` on one line.
    pub fn is_cut_off(&self, text: &str, style: &TextStyle, width: f32) -> bool {
        self.measure(text, &TextStyle { wrap: false, ..*style }, UNLIMITED).w > width + 0.5
    }

    /// Horizontal position of the caret before the byte `index` in a single line.
    pub fn caret_x(&self, text: &str, style: &TextStyle, index: usize) -> f32 {
        let units = text.get(..index).map_or(0, |t| t.encode_utf16().count()) as u32;
        let style = TextStyle { align: Align::Start, middle: false, wrap: false, underline: false, ..*style };
        let Ok(layout) = self.layout(text, &style, UNLIMITED, UNLIMITED) else {
            return 0.0;
        };
        let (mut x, mut y, mut metrics) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
        // SAFETY: all out pointers are valid.
        match unsafe { layout.HitTestTextPosition(units, false, &mut x, &mut y, &mut metrics) } {
            Ok(()) => x,
            Err(_) => 0.0,
        }
    }

    /// Byte index of the caret position nearest to `x` in a single line.
    pub fn index_at(&self, text: &str, style: &TextStyle, x: f32) -> usize {
        let style = TextStyle { align: Align::Start, middle: false, wrap: false, underline: false, ..*style };
        let Ok(layout) = self.layout(text, &style, UNLIMITED, UNLIMITED) else {
            return 0;
        };
        let (mut trailing, mut inside) = (BOOL(0), BOOL(0));
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        // SAFETY: all out pointers are valid.
        if unsafe { layout.HitTestPoint(x, 1.0, &mut trailing, &mut inside, &mut metrics) }.is_err() {
            return 0;
        }
        let units = metrics.textPosition + if trailing.as_bool() { metrics.length } else { 0 };
        let mut seen = 0;
        for (index, c) in text.char_indices() {
            if seen >= units {
                return index;
            }
            seen += c.len_utf16() as u32;
        }
        text.len()
    }

    /// Installed font families, sorted, in the user's language.
    pub fn families(&self) -> Vec<String> {
        let mut names = Vec::new();
        // SAFETY: indices stay below the counts the collection reports, and buffers include the terminator.
        unsafe {
            for index in 0..self.collection.GetFontFamilyCount() {
                let Ok(family) = self.collection.GetFontFamily(index) else {
                    continue;
                };
                let Ok(strings) = family.GetFamilyNames() else {
                    continue;
                };
                let Ok(length) = strings.GetStringLength(0) else {
                    continue;
                };
                let mut buffer = vec![0u16; length as usize + 1];
                if strings.GetString(0, &mut buffer).is_ok() {
                    names.push(minimalad_win32::from_wide(&buffer));
                }
            }
        }
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        names
    }

    /// Drops every cached layout. Called when the last window closes.
    pub fn trim(&self) {
        self.layouts.borrow_mut().clear();
        self.layouts.borrow_mut().shrink_to_fit();
    }

    pub fn cached_layouts(&self) -> usize {
        self.layouts.borrow().len()
    }
}

fn has_family(collection: &IDWriteFontCollection, name: &str) -> bool {
    let name = wide(name);
    let (mut index, mut exists) = (0, BOOL(0));
    // SAFETY: the name is null-terminated and both out pointers are valid.
    unsafe { collection.FindFamilyName(PCWSTR(name.as_ptr()), &mut index, &mut exists) }.is_ok() && exists.as_bool()
}

/// Lets callers check for optional interfaces without importing the trait.
#[allow(dead_code)]
fn is<T: Interface>(object: &impl Interface) -> bool {
    object.cast::<T>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_wraps_and_finds_the_caret() {
        let engine = TextEngine::new().unwrap();
        let style = TextStyle::default();
        let one = engine.measure("Hello world", &style, 0.0);
        assert!(one.w > 40.0 && one.w < 120.0 && one.h > 12.0, "{one:?}");
        let wrapped = engine.measure("Hello world Hello world", &style.wrapped(), one.w + 2.0);
        assert!(wrapped.h > one.h * 1.8, "{wrapped:?}");
        assert!(engine.is_cut_off("Hello world", &style, 30.0));

        let text = "aé漢😀b";
        for (index, _) in text.char_indices().chain([(text.len(), ' ')]) {
            let x = engine.caret_x(text, &style, index);
            assert_eq!(engine.index_at(text, &style, x + 0.1), index);
        }
    }

    #[test]
    fn keeps_the_cache_bounded() {
        let engine = TextEngine::new().unwrap();
        for i in 0..2000 {
            engine.measure(&i.to_string(), &TextStyle::default(), 0.0);
        }
        assert!(engine.cached_layouts() <= CACHE_LIMIT);
        assert_eq!(engine.custom_face("Consolas"), engine.custom_face("Consolas"));
    }
}
