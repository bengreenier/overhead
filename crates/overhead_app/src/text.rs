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

/// Monospace families in order of preference. Menlo first, so macOS is
/// unchanged; then what Linux desktops ship. gpui on Linux matches family
/// names exactly (no fontconfig aliases like `monospace`), so a missing Menlo
/// fell back to a proportional sans and terminal text spread out across its
/// cells. Windows names are listed for when that build exists.
const MONO_FAMILIES: [&str; 8] = [
    "Menlo",
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Liberation Mono",
    "Ubuntu Mono",
    "Adwaita Mono",
    "Cascadia Mono",
    "Consolas",
];

static MONO_FONT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// The first of [`MONO_FAMILIES`] that's installed (Menlo if none are, which
/// at worst falls back as before).
pub fn pick_mono_font(installed: &[String]) -> &'static str {
    MONO_FAMILIES
        .into_iter()
        .find(|family| installed.iter().any(|name| name == family))
        .unwrap_or(MONO_FAMILIES[0])
}

/// Choose the monospace family once, at launch, before anything measures.
pub fn init_fonts(text_system: &TextSystem) {
    let _ = MONO_FONT.set(pick_mono_font(&text_system.all_font_names()));
}

/// The monospace family for code, terminals and numbers.
pub fn mono_font() -> &'static str {
    MONO_FONT.get().copied().unwrap_or(MONO_FAMILIES[0])
}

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
            TextStyle::Mono => mono_font(),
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
        let font_id = self.text_system.resolve_font(&gpui::font(mono_font()));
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

        if style == TextStyle::Mono {
            let advance = self.cell_width(style.size()).max(1.0);
            let per_line = ((width / advance).floor() as usize).max(8);
            let lines: Arc<[SharedString]> = text
                .split('\n')
                .flat_map(|paragraph| wrap_code(paragraph, per_line))
                .map(SharedString::from)
                .collect();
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

/// Wraps one line of code to `per_line` monospace columns the way a person
/// would: at a space, else before a `.` or after a `,` or `(`, and only as
/// a last resort mid-token, so `self.refresh.shared().await?;` never ends
/// up as a lone `).await?;`. Continuation lines get a hanging indent (the
/// line's own indent, past any diff marker, plus two) so they read as one
/// statement.
pub fn wrap_code(line: &str, per_line: usize) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= per_line {
        return vec![line.to_owned()];
    }
    let marker = usize::from(matches!(chars.first(), Some('+' | '-' | '>')));
    let indent = marker
        + chars[marker..]
            .iter()
            .take_while(|c| c.is_whitespace())
            .count();
    // A hanging indent that leaves at least half the width for code.
    let hang = (indent + 2).min(per_line / 2);
    let mut out = Vec::new();
    let mut start = 0;
    let mut first = true;
    while start < chars.len() {
        let room = if first { per_line } else { per_line - hang };
        let rest = &chars[start..];
        if rest.len() <= room {
            out.push(cont(first, hang, rest));
            break;
        }
        // Don't leave a scrap: break no earlier than a third of the way.
        let min = room / 3;
        let window = &rest[..=room];
        let at_space = (min..=room).rev().find(|&i| window[i] == ' ');
        let at_punct = || {
            (min.max(1)..=room)
                .rev()
                .find(|&i| window[i] == '.' || matches!(window[i - 1], ',' | '(' | '[' | '{'))
        };
        let (cut, skip) = match at_space {
            Some(i) => (i, 1),
            None => (at_punct().unwrap_or(room), 0),
        };
        let piece: String = cont(first, hang, &rest[..cut]);
        out.push(piece.trim_end().to_owned());
        start += cut + skip;
        first = false;
    }
    out
}

fn cont(first: bool, hang: usize, chars: &[char]) -> String {
    let pad = if first { 0 } else { hang };
    std::iter::repeat_n(' ', pad)
        .chain(chars.iter().copied())
        .collect()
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

#[cfg(test)]
mod code_wrap_tests {
    use super::wrap_code;

    #[test]
    fn code_breaks_between_tokens_with_a_hanging_indent() {
        let lines = wrap_code("+ let token = self.refresh.shared().await?;", 40);
        assert_eq!(
            lines,
            ["+ let token =", "    self.refresh.shared().await?;"]
        );
    }

    #[test]
    fn code_without_spaces_breaks_before_a_dot() {
        let lines = wrap_code("self.refresh.shared().await?.into_inner();", 30);
        assert_eq!(lines[0], "self.refresh.shared().await?");
        assert_eq!(lines[1], "  .into_inner();");
        assert!(lines.iter().all(|l| l.chars().count() <= 30), "{lines:?}");
    }

    #[test]
    fn short_lines_and_endless_tokens_still_fit() {
        assert_eq!(wrap_code("ok", 10), ["ok"]);
        let long = "x".repeat(25);
        let lines = wrap_code(&long, 10);
        assert!(lines.iter().all(|l| l.chars().count() <= 10), "{lines:?}");
        assert_eq!(lines.concat().replace(' ', ""), long);
    }
}

#[cfg(test)]
mod font_tests {
    use super::pick_mono_font;

    #[test]
    fn the_mono_font_is_one_that_is_installed() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // macOS: Menlo, even when others are installed too.
        assert_eq!(
            pick_mono_font(&names(&["Courier", "DejaVu Sans Mono", "Menlo"])),
            "Menlo"
        );
        // A Linux desktop without Menlo gets a real monospace family.
        assert_eq!(
            pick_mono_font(&names(&["DejaVu Sans", "Liberation Mono"])),
            "Liberation Mono"
        );
        assert_eq!(
            pick_mono_font(&names(&["Noto Sans Mono", "DejaVu Sans Mono"])),
            "DejaVu Sans Mono"
        );
        // Nothing known: Menlo, which falls back as before.
        assert_eq!(pick_mono_font(&names(&["Comic Neue"])), "Menlo");
    }
}
