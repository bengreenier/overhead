//! A text input with IME support, selection, clipboard and (optionally)
//! multiple soft-wrapped lines.
//!
//! Derived from gpui's `examples/input.rs`, extended to multi-line: text is
//! wrapped with gpui's `LineWrapper` (the same wrapper canvas layout uses), each
//! visual line is shaped separately, and the element grows up to `max_lines`
//! before scrolling.
//!
//! The input knows nothing about what it is for. It emits [`InputEvent`]s and
//! owners decide what Enter, Escape, etc. mean.

use std::ops::Range;

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, Hsla, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PaintQuad, Pixels, Point, ShapedLine, SharedString, Style, TextRun, UTF16Selection,
    UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

actions!(
    input,
    [
        Backspace,
        /// Delete from the caret to the start of the visual line.
        DeleteToLineStart,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        Home,
        End,
        Newline,
        Submit,
        /// ⌘↩: the owner's other way to send (the composer steers a running
        /// turn with it).
        SubmitAlt,
        Cancel,
        Paste,
        Copy,
        Cut,
        ShowCharacterPalette,
        /// Tab: accept the owner's suggestion (while completing).
        Complete,
    ]
);

/// Key context for input bindings (see `main.rs`).
pub const KEY_CONTEXT: &str = "TextInput";

pub enum InputEvent {
    Changed,
    Submit,
    SubmitAlt,
    Cancel,
    /// Backspace pressed with nothing to delete (e.g. palette "go back").
    BackspaceAtStart,
    /// ⌘V with an image on the clipboard (no text to insert).
    PastedImage(gpui::Image),
    /// Up (-1) / down (+1) while the owner shows suggestions.
    Navigate(i32),
    /// Tab while the owner shows suggestions.
    Complete,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    multiline: bool,
    max_lines: usize,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    /// Remembered x for vertical movement.
    preferred_x: Option<Pixels>,
    is_selecting: bool,
    /// First visible visual line.
    scroll_row: usize,
    layout: Option<InputLayout>,
    placeholder_color: Hsla,
    selection_color: Hsla,
    cursor_color: Hsla,
    completing: bool,
}

/// Geometry from the last paint, used for hit testing and IME.
struct InputLayout {
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    lines: Vec<VisualLine>,
    scroll_row: usize,
}

struct VisualLine {
    /// Byte range of `content` shown on this line (newline excluded).
    range: Range<usize>,
    shaped: ShapedLine,
}

impl EventEmitter<InputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            placeholder: SharedString::default(),
            multiline: false,
            max_lines: 1,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            preferred_x: None,
            is_selecting: false,
            scroll_row: 0,
            layout: None,
            placeholder_color: gpui::opaque_grey(0.5, 1.0),
            selection_color: gpui::hsla(0.62, 0.8, 0.6, 0.35),
            cursor_color: gpui::hsla(0.62, 0.8, 0.7, 1.0),
            completing: false,
        }
    }

    /// While on, up/down and tab go to the owner's suggestion list
    /// (`Navigate`, `Complete`) instead of moving the caret.
    pub fn set_completing(&mut self, on: bool) {
        self.completing = on;
    }

    pub fn multiline(mut self, max_lines: usize) -> Self {
        self.multiline = true;
        self.max_lines = max_lines.max(1);
        self
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn colors(mut self, placeholder: Hsla, selection: Hsla, cursor: Hsla) -> Self {
        self.placeholder_color = placeholder;
        self.selection_color = selection;
        self.cursor_color = cursor;
        self
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        if placeholder != self.placeholder {
            self.placeholder = placeholder;
            cx.notify();
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.content = text.into();
        if !self.multiline {
            self.content = self.content.replace('\n', " ");
        }
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_row = 0;
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_text("", cx);
    }

    // --- actions -----------------------------------------------------------

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if self.completing {
            cx.emit(InputEvent::Navigate(-1));
            return;
        }
        if let Some(offset) = self.vertical_target(-1) {
            self.move_to_keeping_x(offset, cx);
        }
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if self.completing {
            cx.emit(InputEvent::Navigate(1));
            return;
        }
        if let Some(offset) = self.vertical_target(1) {
            self.move_to_keeping_x(offset, cx);
        }
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(offset) = self.vertical_target(-1) {
            let x = self.preferred_x;
            self.select_to(offset, cx);
            self.preferred_x = x;
        }
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(offset) = self.vertical_target(1) {
            let x = self.preferred_x;
            self.select_to(offset, cx);
            self.preferred_x = x;
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let offset = self.line_of(self.cursor_offset()).map_or(0, |row| {
            self.layout.as_ref().unwrap().lines[row].range.start
        });
        self.move_to(offset, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let offset = self
            .line_of(self.cursor_offset())
            .map_or(self.content.len(), |row| {
                self.layout.as_ref().unwrap().lines[row].range.end
            });
        self.move_to(offset, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            if self.cursor_offset() == 0 {
                cx.emit(InputEvent::BackspaceAtStart);
                return;
            }
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            let start = self.line_of(self.cursor_offset()).map_or(0, |row| {
                self.layout.as_ref().unwrap().lines[row].range.start
            });
            if start == self.cursor_offset() {
                return self.backspace(&Backspace, window, cx);
            }
            self.select_to(start, cx);
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.emit(InputEvent::Submit);
        }
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Submit);
    }

    fn submit_alt(&mut self, _: &SubmitAlt, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::SubmitAlt);
    }

    fn complete(&mut self, _: &Complete, _: &mut Window, cx: &mut Context<Self>) {
        if self.completing {
            cx.emit(InputEvent::Complete);
        } else {
            cx.propagate();
        }
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Cancel);
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        // A screenshot or copied image: hand it to the owner (the composer
        // attaches it). Text still wins when there's both.
        if item.text().is_none() {
            for entry in item.entries() {
                if let gpui::ClipboardEntry::Image(image) = entry {
                    cx.emit(InputEvent::PastedImage(image.clone()));
                }
            }
            return;
        }
        if let Some(text) = item.text() {
            let text = if self.multiline {
                text
            } else {
                text.replace('\n', " ")
            };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            self.copy(&Copy, window, cx);
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        window.focus(&self.focus_handle);
        let offset = self.index_for_position(event.position);
        if event.modifiers.shift {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx)
        }
        // Don't let the click fall through to e.g. the canvas.
        cx.stop_propagation();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_position(event.position), cx);
        }
    }

    // --- cursor helpers ----------------------------------------------------

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.preferred_x = None;
        cx.notify()
    }

    fn move_to_keeping_x(&mut self, offset: usize, cx: &mut Context<Self>) {
        let x = self.preferred_x;
        self.move_to(offset, cx);
        self.preferred_x = x;
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.preferred_x = None;
        cx.notify()
    }

    /// Visual line containing `offset` in the last layout.
    fn line_of(&self, offset: usize) -> Option<usize> {
        line_index(&self.layout.as_ref()?.lines, offset)
    }

    /// Offset one visual line up (`-1`) or down (`1`) at the preferred x.
    fn vertical_target(&mut self, delta: isize) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        let offset = self.cursor_offset();
        let row = line_index(&layout.lines, offset)?;
        let line = &layout.lines[row];
        let x = *self
            .preferred_x
            .get_or_insert_with(|| line.shaped.x_for_index(offset - line.range.start));
        let target = row as isize + delta;
        if target < 0 {
            return Some(0);
        }
        let Some(next) = layout.lines.get(target as usize) else {
            return Some(self.content.len());
        };
        Some(next.range.start + next.shaped.closest_index_for_x(x).min(next.range.len()))
    }

    fn index_for_position(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = self.layout.as_ref() else {
            return 0;
        };
        if self.content.is_empty() || layout.lines.is_empty() {
            return 0;
        }
        let local = position - layout.bounds.origin;
        let row = ((local.y / layout.line_height).floor().max(0.0) as usize + layout.scroll_row)
            .min(layout.lines.len() - 1);
        let line = &layout.lines[row];
        line.range.start
            + line
                .shaped
                .closest_index_for_x(local.x)
                .min(line.range.len())
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }
}

/// The visual line an offset belongs to. At a soft wrap the offset belongs to
/// the *next* line (that's where the caret is drawn).
fn line_index(lines: &[VisualLine], offset: usize) -> Option<usize> {
    row_for_offset(lines.iter().map(|l| &l.range), offset)
}

fn row_for_offset<'a>(
    mut ranges: impl DoubleEndedIterator<Item = &'a Range<usize>> + ExactSizeIterator,
    offset: usize,
) -> Option<usize> {
    ranges.rposition(|r| r.start <= offset)
}

/// Break `text` into visual line ranges no wider than `width`.
fn wrap_ranges(
    text: &str,
    font: gpui::Font,
    font_size: Pixels,
    width: Pixels,
    cx: &App,
) -> Vec<Range<usize>> {
    let mut wrapper = cx.text_system().line_wrapper(font, font_size);
    let mut ranges = Vec::new();
    let mut paragraph_start = 0;
    for paragraph in text.split('\n') {
        let fragments = [gpui::LineFragment::text(paragraph)];
        let mut start = 0;
        for boundary in wrapper.wrap_line(&fragments, width) {
            ranges.push(paragraph_start + start..paragraph_start + boundary.ix);
            start = boundary.ix;
        }
        ranges.push(paragraph_start + start..paragraph_start + paragraph.len());
        paragraph_start += paragraph.len() + 1;
    }
    ranges
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let new_text = if self.multiline {
            new_text.to_string()
        } else {
            new_text.replace('\n', " ")
        };
        self.content.replace_range(range.clone(), &new_text);
        let end = range.start + new_text.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.preferred_x = None;
        self.marked_range.take();
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content.replace_range(range.clone(), new_text);
        self.marked_range =
            (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .map(|new_range| new_range.start + range.start..new_range.end + range.start)
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let row = line_index(&layout.lines, range.start)?;
        let line = &layout.lines[row];
        let top =
            layout.bounds.top() + layout.line_height * (row as f32 - layout.scroll_row as f32);
        let x0 = line.shaped.x_for_index(range.start - line.range.start);
        let x1 = line
            .shaped
            .x_for_index(range.end.min(line.range.end) - line.range.start);
        Some(Bounds::from_corners(
            point(layout.bounds.left() + x0, top),
            point(layout.bounds.left() + x1, top + layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let index = self.index_for_position(point);
        Some(self.offset_to_utf16(index))
    }
}

/// Paints a [`TextInput`]'s content.
struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    lines: Vec<VisualLine>,
    scroll_row: usize,
    quads: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
    line_height: Pixels,
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let text = if input.content.is_empty() {
            input.placeholder.to_string()
        } else {
            input.content.clone()
        };
        let max_lines = input.max_lines;
        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();

        let mut layout_style = Style::default();
        layout_style.size.width = relative(1.).into();
        // Height depends on how many lines the text wraps to at the width
        // we're given.
        let layout_id =
            window.request_measured_layout(layout_style, move |known, available, _, cx| {
                let width = known.width.unwrap_or(match available.width {
                    AvailableSpace::Definite(w) => w,
                    _ => px(10_000.),
                });
                let lines = wrap_ranges(&text, font.clone(), font_size, width, cx).len();
                size(width, line_height * lines.clamp(1, max_lines) as f32)
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let is_placeholder = input.content.is_empty();
        let text: String = if is_placeholder {
            input.placeholder.to_string()
        } else {
            input.content.clone()
        };
        let color = if is_placeholder {
            input.placeholder_color
        } else {
            style.color
        };

        let ranges = wrap_ranges(&text, style.font(), font_size, bounds.size.width, cx);
        let lines: Vec<VisualLine> = ranges
            .into_iter()
            .map(|range| {
                let run = TextRun {
                    len: range.len(),
                    font: style.font(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                // Underline the IME composition (marked) text on this line.
                let runs = match (&input.marked_range, is_placeholder) {
                    (Some(marked), false)
                        if marked.start < range.end && marked.end > range.start =>
                    {
                        let a = marked.start.max(range.start) - range.start;
                        let b = marked.end.min(range.end) - range.start;
                        [
                            TextRun {
                                len: a,
                                ..run.clone()
                            },
                            TextRun {
                                len: b - a,
                                underline: Some(UnderlineStyle {
                                    color: Some(color),
                                    thickness: px(1.),
                                    wavy: false,
                                }),
                                ..run.clone()
                            },
                            TextRun {
                                len: range.len() - b,
                                ..run
                            },
                        ]
                        .into_iter()
                        .filter(|r| r.len > 0)
                        .collect()
                    }
                    _ => vec![run],
                };
                let shaped = window.text_system().shape_line(
                    SharedString::from(text[range.clone()].to_string()),
                    font_size,
                    &runs,
                    None,
                );
                VisualLine { range, shaped }
            })
            .collect();

        // Keep the caret's line visible.
        let visible = ((bounds.size.height / line_height).round() as usize).max(1);
        let cursor_offset = if is_placeholder {
            0
        } else {
            input.cursor_offset()
        };
        let cursor_row = line_index(&lines, cursor_offset).unwrap_or(0);
        let mut scroll_row = input.scroll_row.min(lines.len().saturating_sub(visible));
        if cursor_row < scroll_row {
            scroll_row = cursor_row;
        } else if cursor_row >= scroll_row + visible {
            scroll_row = cursor_row + 1 - visible;
        }
        let row_top = |row: usize| bounds.top() + line_height * (row as f32 - scroll_row as f32);

        let mut quads = Vec::new();
        let selection = &input.selected_range;
        if !is_placeholder && !selection.is_empty() {
            for (row, line) in lines.iter().enumerate() {
                let start = selection.start.max(line.range.start);
                let end = selection.end.min(line.range.end);
                let continues = selection.end > line.range.end;
                if start > end || (start == end && !continues) {
                    continue;
                }
                let x0 = line.shaped.x_for_index(start - line.range.start);
                let mut x1 = line.shaped.x_for_index(end - line.range.start);
                if continues {
                    x1 += px(4.);
                }
                quads.push(fill(
                    Bounds::from_corners(
                        point(bounds.left() + x0, row_top(row)),
                        point(bounds.left() + x1, row_top(row) + line_height),
                    ),
                    input.selection_color,
                ));
            }
        }

        let cursor = (selection.is_empty()).then(|| {
            let line = &lines[cursor_row];
            let x = if is_placeholder {
                px(0.)
            } else {
                line.shaped.x_for_index(cursor_offset - line.range.start)
            };
            fill(
                Bounds::new(
                    point(bounds.left() + x, row_top(cursor_row)),
                    size(px(1.5), line_height),
                ),
                input.cursor_color,
            )
        });

        PrepaintState {
            lines,
            scroll_row,
            quads,
            cursor,
            line_height,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );

        let line_height = prepaint.line_height;
        let scroll_row = prepaint.scroll_row;
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for quad in prepaint.quads.drain(..) {
                window.paint_quad(quad);
            }
            for (row, line) in prepaint.lines.iter().enumerate().skip(scroll_row) {
                let top = bounds.top() + line_height * (row - scroll_row) as f32;
                if top > bounds.bottom() {
                    break;
                }
                let _ = line
                    .shaped
                    .paint(point(bounds.left(), top), line_height, window, cx);
            }
            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });

        let lines = std::mem::take(&mut prepaint.lines);
        let is_placeholder = self.input.read(cx).content.is_empty();
        self.input.update(cx, |input, _| {
            input.scroll_row = scroll_row;
            input.layout = Some(InputLayout {
                bounds,
                line_height,
                // Placeholder lines don't map to content offsets.
                lines: if is_placeholder { vec![] } else { lines },
                scroll_row,
            });
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .w_full()
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::submit_alt))
            .on_action(cx.listener(Self::complete))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            // Single-line inputs let up/down bubble to their owner (e.g. the
            // palette list).
            .when(self.multiline, |d| {
                d.on_action(cx.listener(Self::up))
                    .on_action(cx.listener(Self::down))
                    .on_action(cx.listener(Self::select_up))
                    .on_action(cx.listener(Self::select_down))
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextElement { input: cx.entity() })
    }
}

/// Key bindings for every [`TextInput`]. Text keys are ⌘ on macOS and Ctrl
/// elsewhere (`keymap::text_key`).
pub fn bindings() -> Vec<gpui::KeyBinding> {
    use crate::keymap::{platform_key, text_key};
    use gpui::KeyBinding;
    let c = Some(KEY_CONTEXT);
    let mut out = vec![
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new(&text_key("cmd-backspace"), DeleteToLineStart, c),
        // Also shadow the app's delete-session keys while typing.
        KeyBinding::new(
            &platform_key("cmd-backspace", !cfg!(target_os = "macos")),
            DeleteToLineStart,
            c,
        ),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new(&text_key("cmd-a"), SelectAll, c),
        KeyBinding::new(&text_key("cmd-v"), Paste, c),
        KeyBinding::new(&text_key("cmd-c"), Copy, c),
        KeyBinding::new(&text_key("cmd-x"), Cut, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("enter", Submit, c),
        KeyBinding::new(&text_key("cmd-enter"), SubmitAlt, c),
        KeyBinding::new("tab", Complete, c),
        KeyBinding::new("shift-enter", Newline, c),
        KeyBinding::new("escape", Cancel, c),
    ];
    // macOS only: ⌘←/⌘→ are line start/end there (Ctrl+← is a word
    // elsewhere), and the emoji & symbols palette.
    if cfg!(target_os = "macos") {
        out.extend([
            KeyBinding::new("cmd-left", Home, c),
            KeyBinding::new("cmd-right", End, c),
            KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, c),
        ]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_wrap_offset_belongs_to_next_line() {
        // "hello world" soft-wrapped as "hello " | "world", then a hard
        // newline and an empty paragraph.
        let ranges = [0..6, 6..11, 12..12];
        let pick = |offset| row_for_offset(ranges.iter(), offset);
        assert_eq!(pick(5), Some(0));
        assert_eq!(pick(6), Some(1));
        assert_eq!(pick(11), Some(1));
        assert_eq!(pick(12), Some(2));
    }
}
