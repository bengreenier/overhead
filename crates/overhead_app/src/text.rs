//! Exact text wrapping for layout.
//!
//! Layout needs to know how tall every block of text is *before* anything is
//! drawn, and it lays out in world units that must not change with zoom. So
//! instead of letting each element wrap itself (which would wrap differently
//! at different zoom-scaled font sizes), layout breaks text into lines with
//! gpui's own [`LineWrapper`] at world size, and the renderer draws exactly
//! those lines with wrapping disabled. Line count — and therefore height — is
//! exact by construction.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{Font, FontStyle, FontWeight, SharedString, TextSystem, font, px};

/// UI font family for wrapped canvas text.
///
/// Must be a font *without* optical sizing: canvas text is measured at world
/// size (12pt) but drawn at `12 * zoom`, so glyph advances have to scale
/// linearly. The macOS system font (SF Pro) swaps to wider optical variants
/// at small sizes, which made zoomed-out text overflow its measured lines.
pub const UI_FONT: &str = "Helvetica Neue";
pub const MONO_FONT: &str = "Menlo";

/// The text styles layout knows how to measure. Every style used for wrapped
/// text on the canvas must be listed here so measure and render agree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextStyle {
    Body,
    Italic,
    Mono,
}

impl TextStyle {
    /// Font size in world units.
    pub fn size(self) -> f32 {
        match self {
            TextStyle::Body | TextStyle::Italic => 12.0,
            TextStyle::Mono => 11.0,
        }
    }

    pub fn family(self) -> &'static str {
        match self {
            TextStyle::Body | TextStyle::Italic => UI_FONT,
            TextStyle::Mono => MONO_FONT,
        }
    }

    pub fn font(self) -> Font {
        Font {
            weight: FontWeight::NORMAL,
            style: match self {
                TextStyle::Italic => FontStyle::Italic,
                _ => FontStyle::Normal,
            },
            ..font(self.family())
        }
    }
}

/// Breaks text into lines that fit a width.
pub trait TextMeasure {
    fn wrap(&mut self, text: &str, style: TextStyle, width: f32) -> Arc<[SharedString]>;
    /// Width of one terminal cell: the monospace advance at `font_size`.
    fn cell_width(&mut self, font_size: f32) -> f32;
}

/// [`TextMeasure`] backed by gpui's text system, with a cache so unchanged
/// text isn't re-wrapped every layout.
///
/// Lookups hash the text instead of copying it (a layout looks up every
/// entry), and the cache keeps two generations: entries used since the last
/// turnover are promoted into the current one, so a board with more text
/// than one generation holds keeps its working set instead of starting over.
pub struct GpuiTextMeasure {
    text_system: Arc<TextSystem>,
    current: HashMap<WrapKey, (Box<str>, Arc<[SharedString]>)>,
    previous: HashMap<WrapKey, (Box<str>, Arc<[SharedString]>)>,
}

/// Style, width and a hash of the text; the text itself is kept in the
/// value and compared on a hit, so a hash collision only costs a re-wrap.
type WrapKey = (TextStyle, u32, u64);

fn text_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

impl GpuiTextMeasure {
    /// Entries per generation (two are kept).
    const GENERATION: usize = 16_384;

    pub fn new(text_system: Arc<TextSystem>) -> Self {
        Self {
            text_system,
            current: HashMap::new(),
            previous: HashMap::new(),
        }
    }

    fn insert(&mut self, key: WrapKey, text: &str, lines: Arc<[SharedString]>) {
        if self.current.len() >= Self::GENERATION {
            // Turn over: what wasn't used since the last turnover goes.
            self.previous = std::mem::take(&mut self.current);
        }
        self.current.insert(key, (text.into(), lines));
    }
}

impl TextMeasure for GpuiTextMeasure {
    fn cell_width(&mut self, font_size: f32) -> f32 {
        let font_id = self.text_system.resolve_font(&gpui::font(MONO_FONT));
        self.text_system
            .em_advance(font_id, px(font_size))
            .map_or(font_size * 0.6, f32::from)
    }

    fn wrap(&mut self, text: &str, style: TextStyle, width: f32) -> Arc<[SharedString]> {
        let key = (style, width.to_bits(), text_hash(text));
        if let Some((stored, lines)) = self.current.get(&key)
            && &**stored == text
        {
            return lines.clone();
        }
        if let Some((stored, lines)) = self.previous.remove(&key)
            && &*stored == text
        {
            self.insert(key, text, lines.clone());
            return lines;
        }

        let mut wrapper = self
            .text_system
            .line_wrapper(style.font(), px(style.size()));
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            let fragments = [gpui::LineFragment::text(paragraph)];
            let mut start = 0;
            for boundary in wrapper.wrap_line(&fragments, px(width)) {
                lines.push(SharedString::from(
                    paragraph[start..boundary.ix].trim_end().to_owned(),
                ));
                start = boundary.ix;
            }
            lines.push(SharedString::from(paragraph[start..].to_owned()));
        }

        let lines: Arc<[SharedString]> = lines.into();
        self.insert(key, text, lines.clone());
        lines
    }
}

/// Fixed-advance measurer for tests: every char is `advance` wide and lines
/// break at spaces.
#[cfg(test)]
pub struct FixedTextMeasure {
    pub advance: f32,
}

#[cfg(test)]
impl TextMeasure for FixedTextMeasure {
    fn cell_width(&mut self, font_size: f32) -> f32 {
        self.advance * font_size / crate::terminal::FONT_SIZE
    }

    fn wrap(&mut self, text: &str, _style: TextStyle, width: f32) -> Arc<[SharedString]> {
        let per_line = ((width / self.advance).floor() as usize).max(1);
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            let mut line = String::new();
            for word in paragraph.split(' ') {
                let candidate = if line.is_empty() {
                    word.to_owned()
                } else {
                    format!("{line} {word}")
                };
                if candidate.chars().count() > per_line && !line.is_empty() {
                    lines.push(SharedString::from(std::mem::take(&mut line)));
                    line = word.to_owned();
                } else {
                    line = candidate;
                }
            }
            lines.push(SharedString::from(line));
        }
        lines.into()
    }
}
