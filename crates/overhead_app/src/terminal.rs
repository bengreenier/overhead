//! Real terminal sessions: a shell on a PTY, parsed by `alacritty_terminal`.
//!
//! Layers, so most of it is testable without a PTY or a window:
//! - [`screen`]: a terminal grid -> rows of styled runs ([`Screen`]), pure.
//! - [`key_bytes`]: a keystroke -> the bytes a terminal sends, pure.
//! - [`Terminal`]: one live shell (PTY + parser thread).
//! - [`Terminals`]: the gpui entity holding every live shell by session,
//!   turning PTY events into notifications and [`TerminalEvent`]s.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{self, Config, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui::{ClipboardItem, Context, EventEmitter, Keystroke};

use crate::model::SessionId;

/// Terminal text metrics in canvas units (scaled by zoom when drawn): the
/// default size (Settings → Terminals → Font size), and the line height
/// that goes with a size.
pub const FONT_SIZE: f32 = 12.0;
pub const LINE_HEIGHT: f32 = 16.0;

pub fn line_height(font_size: f32) -> f32 {
    (font_size * LINE_HEIGHT / FONT_SIZE).round()
}
/// The terminal font: the mono family (Menlo on macOS) sets the cell metrics; Nerd Font families (when
/// installed) supply the icon glyphs prompt themes use.
pub fn font() -> gpui::Font {
    let mut font = gpui::font(crate::text::mono_font());
    font.fallbacks = Some(gpui::FontFallbacks::from_fonts(
        [
            "Symbols Nerd Font Mono",
            "FiraCode Nerd Font Mono",
            "JetBrainsMono Nerd Font Mono",
            "MesloLGS NF",
            "MesloLGS Nerd Font Mono",
            "Hack Nerd Font Mono",
            "Apple Color Emoji",
        ]
        .map(String::from)
        .to_vec(),
    ));
    font
}

/// Lines of scrollback kept per terminal.
const SCROLLBACK: usize = 10_000;

/// Columns × rows of a terminal grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
}

impl GridSize {
    pub const DEFAULT: GridSize = GridSize {
        cols: 100,
        rows: 28,
    };
    /// Sizes offered by "Resize terminal…".
    pub const PRESETS: [GridSize; 4] = [
        GridSize { cols: 80, rows: 24 },
        GridSize {
            cols: 100,
            rows: 28,
        },
        GridSize {
            cols: 120,
            rows: 36,
        },
        GridSize {
            cols: 160,
            rows: 48,
        },
    ];

    fn window_size(self) -> WindowSize {
        WindowSize {
            num_lines: self.rows,
            num_cols: self.cols,
            cell_width: 7,
            cell_height: LINE_HEIGHT as u16,
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

// ---------------------------------------------------------------------------
// Screen snapshot (pure)

/// 0xRRGGBB colors for the 16 ANSI colors plus defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub ansi: [u32; 16],
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    /// Behind selected text.
    pub selection: u32,
}

impl Palette {
    pub fn dark() -> Self {
        Palette {
            ansi: [
                0x1d2128, 0xe06c75, 0xa3be8c, 0xebcb8b, 0x7aa2ff, 0xb48ead, 0x88c0d0, 0xd8dee9,
                0x5f6878, 0xf08a8a, 0xb8d4a0, 0xf2d8a0, 0x9bb8ff, 0xc9a5c4, 0x9fd3e0, 0xeceff4,
            ],
            foreground: 0xc8d3c5,
            background: 0x0a0c0f,
            cursor: 0x7aa2ff,
            selection: 0x2c4a7a,
        }
    }
}

impl Palette {
    /// For the light appearance: dark text on a near-white ground, ANSI
    /// hues deep enough to read on it.
    pub fn light() -> Self {
        Palette {
            ansi: [
                0x24292f, 0xcf222e, 0x116329, 0x7d4e00, 0x0969da, 0x8250df, 0x1b7c83, 0x6e7781,
                0x57606a, 0xa40e26, 0x1a7f37, 0x633c01, 0x218bff, 0xa475f9, 0x3192aa, 0x8c959f,
            ],
            foreground: 0x24292f,
            background: 0xfbfbfc,
            cursor: 0x0969da,
            selection: 0xc8dcf5,
        }
    }
}

/// What's visible in a terminal right now, ready to draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Screen {
    pub rows: Vec<ScreenRow>,
    pub cursor: Option<ScreenCursor>,
    /// Lines scrolled back from the bottom (0 = following output).
    pub scrolled: usize,
}

/// One row: its text (one char per cell; a wide char's second cell is a
/// space, so drawing one glyph per cell keeps every column in place) and
/// runs of identically styled cells covering it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScreenRow {
    pub text: String,
    pub runs: Vec<CellRun>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellRun {
    /// Length in bytes of `text`.
    pub len: usize,
    pub style: CellStyle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellStyle {
    pub fg: u32,
    /// `None` = the terminal's background.
    pub bg: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenCursor {
    pub row: usize,
    pub col: usize,
    pub shape: CursorKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CursorKind {
    Block,
    Beam,
    Underline,
}

fn rgb(c: Rgb) -> u32 {
    (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)
}

fn dim(c: u32) -> u32 {
    let ch = |shift: u32| (((c >> shift) & 0xff) * 2 / 3) << shift;
    ch(16) | ch(8) | ch(0)
}

/// The xterm 256-color palette beyond the 16 ANSI colors.
fn indexed(i: u8, palette: &Palette) -> u32 {
    match i {
        0..=15 => palette.ansi[i as usize],
        16..=231 => {
            let i = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * u32::from(v) };
            (level(i / 36) << 16) | (level((i / 6) % 6) << 8) | level(i % 6)
        }
        _ => {
            let v = 8 + 10 * u32::from(i - 232);
            (v << 16) | (v << 8) | v
        }
    }
}

fn resolve(color: Color, colors: &Colors, palette: &Palette) -> u32 {
    match color {
        Color::Spec(c) => rgb(c),
        Color::Indexed(i) => colors[i as usize].map_or_else(|| indexed(i, palette), rgb),
        Color::Named(n) => {
            if let Some(c) = colors[n as usize] {
                return rgb(c);
            }
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => palette.foreground,
                NamedColor::Background => palette.background,
                NamedColor::Cursor => palette.cursor,
                NamedColor::DimForeground => dim(palette.foreground),
                NamedColor::DimBlack
                | NamedColor::DimRed
                | NamedColor::DimGreen
                | NamedColor::DimYellow
                | NamedColor::DimBlue
                | NamedColor::DimMagenta
                | NamedColor::DimCyan
                | NamedColor::DimWhite => {
                    dim(palette.ansi[n as usize - NamedColor::DimBlack as usize])
                }
                other => palette.ansi[(other as usize) & 0xf],
            }
        }
    }
}

/// Snapshot the visible part of `term` (honoring scrollback position).
pub fn screen<T: EventListener>(term: &Term<T>, palette: &Palette) -> Screen {
    let content = term.renderable_content();
    let offset = content.display_offset;
    let lines = term.screen_lines();
    let colors = content.colors;
    let selection = content.selection;
    let mut rows = vec![ScreenRow::default(); lines];
    for cell in content.display_iter {
        let Some(point) = term::point_to_viewport(offset, cell.point) else {
            continue;
        };
        if point.line >= lines {
            continue;
        }
        let mut fg = resolve(cell.fg, colors, palette);
        let mut bg = resolve(cell.bg, colors, palette);
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if cell.flags.contains(Flags::DIM) {
            fg = dim(fg);
        }
        if cell.flags.contains(Flags::HIDDEN) {
            fg = bg;
        }
        if selection.is_some_and(|s| s.contains(cell.point)) {
            bg = palette.selection;
        }
        let style = CellStyle {
            fg,
            bg: (bg != palette.background).then_some(bg),
            bold: cell.flags.contains(Flags::BOLD),
            italic: cell.flags.contains(Flags::ITALIC),
            underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
            strike: cell.flags.contains(Flags::STRIKEOUT),
        };
        let row = &mut rows[point.line];
        let before = row.text.len();
        // A wide char's spacer cell becomes a space: the renderer forces one
        // glyph per cell, so without it the next char lands on the wide
        // char's second half (CJK text overlapped itself).
        let spacer = cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
        row.text.push(if spacer { ' ' } else { cell.c });
        if !spacer && let Some(extra) = cell.zerowidth() {
            row.text.extend(extra);
        }
        let len = row.text.len() - before;
        match row.runs.last_mut() {
            Some(run) if run.style == style => run.len += len,
            _ => row.runs.push(CellRun { len, style }),
        }
    }
    let cursor = (content.cursor.shape != CursorShape::Hidden)
        .then(|| term::point_to_viewport(offset, content.cursor.point))
        .flatten()
        .filter(|p| p.line < lines)
        .map(|p| ScreenCursor {
            row: p.line,
            col: p.column.0,
            shape: match content.cursor.shape {
                CursorShape::Beam => CursorKind::Beam,
                CursorShape::Underline => CursorKind::Underline,
                _ => CursorKind::Block,
            },
        });
    Screen {
        rows,
        cursor,
        scrolled: offset,
    }
}

// ---------------------------------------------------------------------------
// Keys (pure)

/// Terminal modes that change what keys send.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KeyMode {
    /// DECCKM: arrows send `ESC O x` instead of `ESC [ x`.
    pub app_cursor: bool,
}

/// The bytes a terminal sends for `keystroke`, or `None` to let the app
/// handle it (anything with ⌘, which stays app shortcuts).
pub fn key_bytes(keystroke: &Keystroke, mode: KeyMode) -> Option<Vec<u8>> {
    let m = &keystroke.modifiers;
    if m.platform || m.function && keystroke.key.len() == 1 {
        return None;
    }
    // xterm modifier parameter: 1 + shift + 2·alt + 4·ctrl.
    let param = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
    let csi = |final_byte: char| -> Vec<u8> {
        if param > 1 {
            format!("\x1b[1;{param}{final_byte}").into_bytes()
        } else if mode.app_cursor {
            format!("\x1bO{final_byte}").into_bytes()
        } else {
            format!("\x1b[{final_byte}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if param > 1 {
            format!("\x1b[{n};{param}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let alt_prefixed = |bytes: &[u8]| -> Vec<u8> {
        if m.alt {
            [b"\x1b".as_slice(), bytes].concat()
        } else {
            bytes.to_vec()
        }
    };
    let bytes = match keystroke.key.as_str() {
        "up" => csi('A'),
        "down" => csi('B'),
        "right" => csi('C'),
        "left" => csi('D'),
        "home" => csi('H'),
        "end" => csi('F'),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "delete" => tilde(3),
        "insert" => tilde(2),
        "f1" => csi('P'),
        "f2" => csi('Q'),
        "f3" => csi('R'),
        "f4" => csi('S'),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        "enter" => alt_prefixed(b"\r"),
        "tab" if m.shift => b"\x1b[Z".to_vec(),
        "tab" => b"\t".to_vec(),
        "escape" => b"\x1b".to_vec(),
        "backspace" if m.control => b"\x08".to_vec(),
        "backspace" => alt_prefixed(b"\x7f"),
        "space" if m.control => vec![0],
        key if m.control => {
            let c = key.chars().next().filter(|_| key.chars().count() == 1)?;
            let byte = match c.to_ascii_lowercase() {
                c @ 'a'..='z' => c as u8 & 0x1f,
                '@' | '2' => 0,
                '[' | '3' => 0x1b,
                '\\' | '4' => 0x1c,
                ']' | '5' => 0x1d,
                '^' | '6' => 0x1e,
                '_' | '-' | '7' => 0x1f,
                '/' => 0x1f,
                '8' | '?' => 0x7f,
                _ => return None,
            };
            alt_prefixed(&[byte])
        }
        key => {
            // Option produces characters on macOS (like Terminal.app's
            // default), so prefer what the platform typed.
            let text = keystroke
                .key_char
                .clone()
                .or_else(|| (key == "space").then(|| " ".to_string()))
                .or_else(|| (key.chars().count() == 1).then(|| key.to_string()))?;
            text.into_bytes()
        }
    };
    Some(bytes)
}

/// Keys that type text go through the platform's input method (dead keys,
/// IME composition), not `key_bytes`: no Control or ⌘, and not a named key
/// like an arrow, Enter or Tab.
pub fn types_text(keystroke: &Keystroke) -> bool {
    let m = &keystroke.modifiers;
    if m.control || m.platform || m.function {
        return false;
    }
    // Named keys (enter, tab, backspace, arrows…) carry a key_char too, but
    // the input method doesn't turn them into text: they stay ours.
    keystroke.key == "space" || keystroke.key.chars().count() == 1
}

/// A terminal's scrollback and screen as text (oldest first): the last
/// `max_lines` lines, trailing blank lines dropped.
fn history_of<T>(term: &Term<T>, max_lines: usize) -> String {
    let grid = term.grid();
    let mut lines: Vec<String> = Vec::new();
    for line in term.topmost_line().0..=term.bottommost_line().0 {
        let row = &grid[alacritty_terminal::index::Line(line)];
        lines.push(styled_row((0..term.columns()).map(|c| &row[Column(c)])));
    }
    let used = lines
        .iter()
        .rposition(|l| !l.is_empty())
        .map_or(0, |i| i + 1);
    lines[used.saturating_sub(max_lines)..used].join("\n")
}

/// One grid row as text with SGR escapes for its colors and styles, so a
/// replay draws it the same. Plain cells add no escapes; trailing blank
/// cells are dropped; a row that styled anything ends with a reset.
fn styled_row<'a>(cells: impl Iterator<Item = &'a alacritty_terminal::term::cell::Cell>) -> String {
    use alacritty_terminal::term::cell::Cell;
    let cells: Vec<&Cell> = cells
        .filter(|c| !c.flags.contains(Flags::WIDE_CHAR_SPACER))
        .collect();
    let blank = |c: &Cell| {
        c.c == ' '
            && c.bg == Color::Named(NamedColor::Background)
            && !c.flags.intersects(Flags::INVERSE)
    };
    let end = cells.iter().rposition(|c| !blank(c)).map_or(0, |i| i + 1);
    let mut out = String::new();
    let mut current: Option<(Color, Color, Flags)> = None;
    let mut styled = false;
    const STYLE: Flags = Flags::BOLD
        .union(Flags::DIM)
        .union(Flags::ITALIC)
        .union(Flags::ALL_UNDERLINES)
        .union(Flags::INVERSE)
        .union(Flags::HIDDEN)
        .union(Flags::STRIKEOUT);
    for cell in &cells[..end] {
        let attrs = (cell.fg, cell.bg, cell.flags & STYLE);
        if current != Some(attrs) {
            let sgr = sgr_for(attrs.0, attrs.1, attrs.2);
            if current.is_some() || sgr != "0" {
                out.push_str(&format!("\x1b[{sgr}m"));
                styled |= sgr != "0";
            }
            current = Some(attrs);
        }
        out.push(cell.c);
    }
    if styled {
        out.push_str("\x1b[0m");
    }
    out
}

/// SGR parameters for a cell's colors and styles ("0" = defaults).
fn sgr_for(fg: Color, bg: Color, flags: Flags) -> String {
    let mut p = vec!["0".to_string()];
    for (flag, code) in [
        (Flags::BOLD, "1"),
        (Flags::DIM, "2"),
        (Flags::ITALIC, "3"),
        (Flags::ALL_UNDERLINES, "4"),
        (Flags::INVERSE, "7"),
        (Flags::HIDDEN, "8"),
        (Flags::STRIKEOUT, "9"),
    ] {
        if flags.intersects(flag) {
            p.push(code.into());
        }
    }
    let color = |c: Color, base: u8, bright: u8, ext: u8| -> Option<String> {
        use NamedColor as N;
        Some(match c {
            Color::Named(n) => {
                let i = match n {
                    N::Black | N::DimBlack => 0,
                    N::Red | N::DimRed => 1,
                    N::Green | N::DimGreen => 2,
                    N::Yellow | N::DimYellow => 3,
                    N::Blue | N::DimBlue => 4,
                    N::Magenta | N::DimMagenta => 5,
                    N::Cyan | N::DimCyan => 6,
                    N::White | N::DimWhite => 7,
                    N::BrightBlack => return Some(format!("{}", bright)),
                    N::BrightRed => return Some(format!("{}", bright + 1)),
                    N::BrightGreen => return Some(format!("{}", bright + 2)),
                    N::BrightYellow => return Some(format!("{}", bright + 3)),
                    N::BrightBlue => return Some(format!("{}", bright + 4)),
                    N::BrightMagenta => return Some(format!("{}", bright + 5)),
                    N::BrightCyan => return Some(format!("{}", bright + 6)),
                    N::BrightWhite => return Some(format!("{}", bright + 7)),
                    // The defaults (and cursor colors) need no code.
                    _ => return None,
                };
                format!("{}", base + i)
            }
            Color::Indexed(i) => format!("{ext};5;{i}"),
            Color::Spec(rgb) => format!("{ext};2;{};{};{}", rgb.r, rgb.g, rgb.b),
        })
    };
    p.extend(color(fg, 30, 90, 38));
    p.extend(color(bg, 40, 100, 48));
    if p.len() == 1 {
        "0".into()
    } else {
        p.join(";")
    }
}

/// Saved history as terminal input: lines (CRLF) and a faint divider, so
/// the new shell's prompt starts below it.
fn restored_bytes(history: &str) -> Vec<u8> {
    let mut out = history.replace('\n', "\r\n");
    out.push_str("\r\n\x1b[2m── restored from the last session · new shell below ──\x1b[0m\r\n");
    out.into_bytes()
}

/// A mouse event a terminal program can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseReport {
    Press(MouseButtonCode),
    Release(MouseButtonCode),
    /// Movement with a button held (drag).
    Drag(MouseButtonCode),
    WheelUp,
    WheelDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButtonCode {
    Left,
    Middle,
    Right,
}

/// The bytes reporting `event` at visible cell (`row`, `col`), 0-based, to a
/// program that turned mouse reporting on (`mode`), or `None` if it didn't
/// ask for this kind of event. SGR encoding (1006) when requested, else the
/// classic X10 form (coordinates up to 223).
pub fn mouse_bytes(
    event: MouseReport,
    row: usize,
    col: usize,
    modifiers: &gpui::Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return None;
    }
    let button = |b: MouseButtonCode| match b {
        MouseButtonCode::Left => 0u8,
        MouseButtonCode::Middle => 1,
        MouseButtonCode::Right => 2,
    };
    let (mut code, pressed) = match event {
        MouseReport::Press(b) => (button(b), true),
        MouseReport::Release(b) => (button(b), false),
        MouseReport::Drag(b) => {
            if !mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                return None;
            }
            (button(b) + 32, true)
        }
        MouseReport::WheelUp => (64, true),
        MouseReport::WheelDown => (65, true),
    };
    code += 4 * u8::from(modifiers.shift)
        + 8 * u8::from(modifiers.alt)
        + 16 * u8::from(modifiers.control);
    let (x, y) = (col + 1, row + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if pressed { 'M' } else { 'm' };
        return Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes());
    }
    // X10: a release doesn't say which button (3), and coordinates are bytes.
    if !pressed {
        code = 3 + (code & !3);
    }
    let x = u8::try_from(x + 32).ok().filter(|v| *v < 255)?;
    let y = u8::try_from(y + 32).ok().filter(|v| *v < 255)?;
    Some(vec![0x1b, b'[', b'M', 32 + code, x, y])
}

/// Scrolling a full-screen program that didn't ask for the mouse (less,
/// man): arrow keys, like other terminals ("alternate scroll").
pub fn alternate_scroll_bytes(lines: i32, mode: TermMode) -> Option<Vec<u8>> {
    if !mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) || lines == 0 {
        return None;
    }
    let key: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
        (true, false) => b"\x1b[A",
        (true, true) => b"\x1bOA",
        (false, false) => b"\x1b[B",
        (false, true) => b"\x1bOB",
    };
    Some(key.repeat(lines.unsigned_abs() as usize))
}

/// What pasting `text` sends: newlines become carriage returns, and the text
/// is bracketed when the program asked for it.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        // Strip any end marker inside the paste so it can't break out.
        let text = text.replace("\x1b[201~", "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

// ---------------------------------------------------------------------------
// Live terminals

#[derive(Clone)]
struct Listener(UnboundedSender<Event>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.0.unbounded_send(event);
    }
}

/// A visible cell as a grid point (accounting for scrollback).
fn viewport_point<T>(term: &Term<T>, row: usize, col: usize) -> GridPoint {
    let offset = term.grid().display_offset();
    let row = row.min(term.screen_lines().saturating_sub(1));
    let col = col.min(term.columns().saturating_sub(1));
    term::viewport_to_point(offset, GridPoint::new(row, Column(col)))
}

fn side(right: bool) -> Side {
    if right { Side::Right } else { Side::Left }
}

/// Start a selection at a visible cell: one click selects characters, two
/// words, three lines.
fn select_start<T>(term: &mut Term<T>, row: usize, col: usize, right: bool, clicks: usize) {
    let point = viewport_point(term, row, col);
    let kind = match clicks {
        2 => SelectionType::Semantic,
        n if n >= 3 => SelectionType::Lines,
        _ => SelectionType::Simple,
    };
    term.selection = Some(Selection::new(kind, point, side(right)));
}

fn select_to<T>(term: &mut Term<T>, row: usize, col: usize, right: bool) {
    let point = viewport_point(term, row, col);
    if let Some(selection) = term.selection.as_mut() {
        selection.update(point, side(right));
    }
}

/// One live shell.
pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    tx: EventLoopSender,
    size: GridSize,
    generation: u64,
    /// Set by the program (OSC 0/2), e.g. the running command.
    pub title: Option<String>,
    /// Exit code once the shell has exited.
    pub exit: Option<Option<i32>>,
}

impl Terminal {
    fn spawn(
        program: Option<&(String, Vec<String>)>,
        cwd: &Path,
        size: GridSize,
        generation: u64,
        history: Option<&str>,
    ) -> std::io::Result<(Terminal, UnboundedReceiver<Event>)> {
        // Run the shell directly as a login shell. (Leaving `shell` unset
        // makes alacritty go through macOS `login`, which always exits 0 and
        // hides the shell's exit code.)
        let shell = match program {
            Some((program, args)) => tty::Shell::new(program.clone(), args.clone()),
            None => tty::Shell::new(login_shell(), vec!["-l".into()]),
        };
        // `..Default` covers Windows-only fields (`escape_args`).
        #[allow(clippy::needless_update)]
        let options = tty::Options {
            shell: Some(shell),
            working_directory: Some(cwd.to_path_buf()),
            drain_on_exit: true,
            env: HashMap::from_iter(
                [
                    ("TERM".to_string(), "xterm-256color".to_string()),
                    ("COLORTERM".to_string(), "truecolor".to_string()),
                    ("TERM_PROGRAM".to_string(), "overhead".to_string()),
                ]
                .into_iter()
                .chain(utf8_locale(|k| std::env::var(k).ok())),
            ),
            ..Default::default()
        };
        let pty = tty::new(&options, size.window_size(), generation)?;
        let (events_tx, events_rx) = unbounded();
        let listener = Listener(events_tx);
        let config = Config {
            scrolling_history: SCROLLBACK,
            ..Default::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, listener.clone())));
        // A previous run's history first, then the new shell's output.
        if let Some(history) = history {
            let mut parser = alacritty_terminal::vte::ansi::Processor::<
                alacritty_terminal::vte::ansi::StdSyncHandler,
            >::new();
            parser.advance(&mut *term.lock(), &restored_bytes(history));
        }
        let event_loop = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let tx = event_loop.channel();
        event_loop.spawn();
        Ok((
            Terminal {
                term,
                tx,
                size,
                generation,
                title: None,
                exit: None,
            },
            events_rx,
        ))
    }

    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        if self.exit.is_some() {
            return;
        }
        // Typing returns to the live screen and drops the selection, like
        // every terminal.
        let mut term = self.term.lock();
        term.scroll_display(Scroll::Bottom);
        term.selection = None;
        drop(term);
        let _ = self.tx.send(Msg::Input(bytes.into()));
    }

    /// The text of the scrollback and screen (oldest first), the last
    /// `max_lines` lines with trailing blank lines dropped: what's kept
    /// across restarts.
    pub fn history_text(&self, max_lines: usize) -> String {
        history_of(&self.term.lock(), max_lines)
    }

    pub fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    pub fn screen(&self, palette: &Palette) -> Screen {
        screen(&self.term.lock(), palette)
    }

    pub fn scroll(&self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
    }

    /// Start selecting at visible cell (`row`, `col`); `right` = the right
    /// half of the cell. One click selects characters, two words, three
    /// lines.
    pub fn select_start(&self, row: usize, col: usize, right: bool, clicks: usize) {
        select_start(&mut self.term.lock(), row, col, right, clicks);
    }

    /// Drag the selection's end to visible cell (`row`, `col`).
    pub fn select_to(&self, row: usize, col: usize, right: bool) {
        select_to(&mut self.term.lock(), row, col, right);
    }

    /// The selected text, if any (and not empty).
    pub fn selection_text(&self) -> Option<String> {
        self.term
            .lock()
            .selection_to_string()
            .filter(|t| !t.is_empty())
    }

    /// Columns × rows.
    pub fn size(&self) -> GridSize {
        self.size
    }

    pub fn resize(&mut self, size: GridSize) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.term.lock().resize(size);
        let _ = self.tx.send(Msg::Resize(size.window_size()));
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
    }
}

/// What happened to a terminal that the board cares about.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminalEvent {
    Exited(SessionId, Option<i32>),
}

/// Every live terminal, by session.
pub struct Terminals {
    live: HashMap<SessionId, Terminal>,
    palette: Palette,
    next_generation: u64,
}

impl EventEmitter<TerminalEvent> for Terminals {}

impl Terminals {
    pub fn new() -> Self {
        Terminals {
            live: HashMap::new(),
            palette: Palette::dark(),
            next_generation: 1,
        }
    }

    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    /// The colours terminals draw with (the app's appearance changed).
    pub fn set_palette(&mut self, palette: Palette) {
        self.palette = palette;
    }

    pub fn get(&self, id: SessionId) -> Option<&Terminal> {
        self.live.get(&id)
    }

    /// Start (or restart) the shell for `id` (`program`: something else to
    /// run, with its arguments). A missing `cwd` falls back to the home
    /// directory.
    pub fn open(
        &mut self,
        id: SessionId,
        program: Option<&(String, Vec<String>)>,
        cwd: &str,
        size: GridSize,
        history: Option<&str>,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        let expanded = expand_home(cwd);
        let cwd = if expanded.is_dir() {
            expanded
        } else {
            home_dir()
        };
        let generation = self.next_generation;
        self.next_generation += 1;
        let (terminal, mut events) = Terminal::spawn(program, &cwd, size, generation, history)?;
        self.live.insert(id, terminal);
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let alive = this.update(cx, |this, cx| this.on_event(id, generation, event, cx));
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
        Ok(())
    }

    /// The sessions with a terminal open.
    pub fn ids(&self) -> Vec<SessionId> {
        self.live.keys().copied().collect()
    }

    pub fn close(&mut self, id: SessionId, cx: &mut Context<Self>) {
        if self.live.remove(&id).is_some() {
            cx.notify();
        }
    }

    pub fn scroll(&mut self, id: SessionId, lines: i32, cx: &mut Context<Self>) {
        if let Some(t) = self.live.get(&id) {
            t.scroll(lines);
            cx.notify();
        }
    }

    pub fn resize(&mut self, id: SessionId, size: GridSize, cx: &mut Context<Self>) {
        if let Some(t) = self.live.get_mut(&id) {
            t.resize(size);
            cx.notify();
        }
    }

    /// Handle one PTY event; returns false once the terminal is gone.
    fn on_event(
        &mut self,
        id: SessionId,
        generation: u64,
        event: Event,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(t) = self
            .live
            .get_mut(&id)
            .filter(|t| t.generation == generation)
        else {
            return false;
        };
        match event {
            Event::Wakeup | Event::CursorBlinkingChange | Event::MouseCursorDirty => cx.notify(),
            Event::Title(title) => {
                t.title = Some(title);
                cx.notify();
            }
            Event::ResetTitle => {
                t.title = None;
                cx.notify();
            }
            Event::PtyWrite(text) => t.write(text.into_bytes()),
            Event::TextAreaSizeRequest(reply) => {
                let size = t.size.window_size();
                t.write(reply(size).into_bytes());
            }
            Event::ColorRequest(index, reply) => {
                let c = match index {
                    256 => self.palette.foreground,
                    257 => self.palette.background,
                    258 => self.palette.cursor,
                    i => indexed(i.min(255) as u8, &self.palette),
                };
                let color = Rgb {
                    r: (c >> 16) as u8,
                    g: (c >> 8) as u8,
                    b: c as u8,
                };
                t.write(reply(color).into_bytes());
            }
            // OSC 52 copy is allowed; reading the clipboard from a program is not.
            Event::ClipboardStore(_, text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text))
            }
            Event::ClipboardLoad(..) | Event::Bell => {}
            Event::ChildExit(status) => {
                let code = status.code();
                t.exit = Some(code);
                cx.emit(TerminalEvent::Exited(id, code));
                cx.notify();
            }
            Event::Exit => {
                if t.exit.is_none() {
                    t.exit = Some(None);
                    cx.emit(TerminalEvent::Exited(id, None));
                    cx.notify();
                }
            }
        }
        true
    }
}

fn home_dir() -> std::path::PathBuf {
    std::env::var_os("HOME").map_or_else(|| "/".into(), Into::into)
}

fn expand_home(path: &str) -> std::path::PathBuf {
    match path.strip_prefix('~') {
        Some(rest) => home_dir().join(rest.trim_start_matches('/')),
        None => path.into(),
    }
}

/// `LANG` for the shell when nothing names a locale. An app started from a
/// desktop launcher or the Dock often has none, and then shells run in the C
/// locale: bash's line editor turned a typed "é" into two Meta keys and
/// printed nothing. Like Alacritty, fall back to UTF-8.
fn utf8_locale(var: impl Fn(&str) -> Option<String>) -> Option<(String, String)> {
    let named = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .any(|k| var(k).is_some_and(|v| !v.is_empty()));
    let fallback = if cfg!(target_os = "macos") {
        "en_US.UTF-8"
    } else {
        "C.UTF-8"
    };
    (!named).then(|| ("LANG".to_string(), fallback.to_string()))
}

/// The user's shell program (`$SHELL`, else `/bin/sh`).
fn login_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into())
}

/// The user's shell name, for display (`zsh`).
pub fn shell_name() -> String {
    std::env::var("SHELL")
        .ok()
        .and_then(|s| s.rsplit('/').next().map(str::to_string))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "sh".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    fn term_with(bytes: &[u8], size: GridSize) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        parser.advance(&mut term, bytes);
        term
    }

    #[test]
    fn selecting_characters_words_and_lines() {
        let size = GridSize { cols: 20, rows: 3 };
        let mut term = term_with(b"hello world\r\nsecond line", size);
        // Drag from the left of "h" to the right of "o".
        select_start(&mut term, 0, 0, false, 1);
        select_to(&mut term, 0, 4, true);
        assert_eq!(term.selection_to_string().as_deref(), Some("hello"));
        // The screen paints selected cells on the selection color.
        let palette = Palette::dark();
        let s = screen(&term, &palette);
        assert_eq!(s.rows[0].runs[0].style.bg, Some(palette.selection));
        assert_eq!(s.rows[0].runs[0].len, 5);
        assert_ne!(s.rows[0].runs[1].style.bg, Some(palette.selection));
        // Double-click: the word; triple-click: the line.
        select_start(&mut term, 0, 7, false, 2);
        assert_eq!(term.selection_to_string().as_deref(), Some("world"));
        select_start(&mut term, 1, 2, false, 3);
        assert_eq!(term.selection_to_string().as_deref(), Some("second line\n"));
        // Across lines.
        select_start(&mut term, 0, 6, false, 1);
        select_to(&mut term, 1, 5, true);
        assert_eq!(term.selection_to_string().as_deref(), Some("world\nsecond"));
        // A point off the grid clamps to it.
        select_start(&mut term, 0, 0, false, 1);
        select_to(&mut term, 9, 99, true);
        let all = term.selection_to_string().unwrap();
        assert!(
            all.starts_with("hello world\n") && all.contains("second line"),
            "{all:?}"
        );
    }

    #[test]
    fn colors_and_styles_become_runs() {
        let palette = Palette::dark();
        let term = term_with(
            b"\x1b[31mred\x1b[0m plain \x1b[1;38;2;1;2;3mrgb\x1b[0m",
            GridSize { cols: 20, rows: 3 },
        );
        let s = screen(&term, &palette);
        assert_eq!(s.rows.len(), 3);
        let row = &s.rows[0];
        assert_eq!(row.text.trim_end(), "red plain rgb");
        assert_eq!(row.runs[0].len, 3);
        assert_eq!(row.runs[0].style.fg, palette.ansi[1]);
        assert_eq!(row.runs[1].style.fg, palette.foreground);
        let rgb_run = row.runs[2];
        assert_eq!(rgb_run.style.fg, 0x010203);
        assert!(rgb_run.style.bold);
        assert_eq!(
            row.runs.iter().map(|r| r.len).sum::<usize>(),
            row.text.len()
        );
        assert_eq!(s.cursor.map(|c| (c.row, c.col)), Some((0, 13)));
    }

    #[test]
    fn inverse_and_background_and_256_colors() {
        let palette = Palette::dark();
        let term = term_with(
            b"\x1b[7mi\x1b[0m\x1b[48;5;196mb\x1b[0m\x1b[38;5;244mg",
            GridSize { cols: 10, rows: 1 },
        );
        let runs = screen(&term, &palette).rows[0].runs.clone();
        assert_eq!(runs[0].style.fg, palette.background);
        assert_eq!(runs[0].style.bg, Some(palette.foreground));
        assert_eq!(runs[1].style.bg, Some(0xff0000));
        assert_eq!(runs[2].style.fg, 0x808080);
        assert_eq!(runs[3].style.bg, None);
    }

    #[test]
    fn wide_chars_take_two_cells_and_lines_wrap_into_rows() {
        let term = term_with("你好|\r\nabc".as_bytes(), GridSize { cols: 6, rows: 2 });
        let s = screen(&term, &Palette::dark());
        // One char per cell: the "|" after two wide chars is the fifth.
        assert_eq!(s.rows[0].text.chars().position(|c| c == '|'), Some(4));
        assert_eq!(s.rows[0].text.trim_end(), "你 好 |");
        assert_eq!(s.rows[1].text.trim_end(), "abc");
    }

    #[test]
    fn shells_get_a_utf8_locale_only_when_none_is_named() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let (key, value) = utf8_locale(env(&[])).unwrap();
        assert_eq!(key, "LANG");
        assert!(value.ends_with(".UTF-8"));
        assert_eq!(
            utf8_locale(env(&[("LANG", "")])).map(|(k, _)| k),
            Some("LANG".into())
        );
        // The user's own locale always wins.
        assert_eq!(utf8_locale(env(&[("LANG", "de_DE.UTF-8")])), None);
        assert_eq!(utf8_locale(env(&[("LC_ALL", "C")])), None);
        assert_eq!(utf8_locale(env(&[("LC_CTYPE", "UTF-8")])), None);
    }

    #[test]
    fn text_keys_go_through_the_input_method() {
        let key = |k: &str| Keystroke::parse(k).unwrap();
        // Letters (dead keys with ⌥ too) and space: the IME types them.
        for k in ["a", "alt-e", "shift-a", "space", "1"] {
            assert!(types_text(&key(k)), "{k}");
        }
        // Control, ⌘ and named keys are ours, even when they carry a char.
        for k in [
            "ctrl-c",
            "cmd-v",
            "enter",
            "tab",
            "backspace",
            "up",
            "escape",
        ] {
            assert!(!types_text(&key(k)), "{k}");
        }
        let mut enter = key("enter");
        enter.key_char = Some("\r".into());
        assert!(!types_text(&enter));
    }

    #[test]
    fn history_keeps_colors_and_styles() {
        let size = GridSize { cols: 40, rows: 3 };
        // Red, bold green on blue, a 256-color and a truecolor run, plain.
        let term = term_with(
            b"\x1b[31mred\x1b[0m \x1b[1;32;44mok\x1b[0m \x1b[38;5;208mo\x1b[38;2;1;2;3mt\x1b[0m plain",
            size,
        );
        let saved = history_of(&term, 10);
        assert_eq!(
            saved,
            "\x1b[0;31mred\x1b[0m \x1b[0;1;32;44mok\x1b[0m \x1b[0;38;5;208mo\x1b[0;38;2;1;2;3mt\x1b[0m plain\x1b[0m"
        );
        // Replayed, the cells come back with the same colors.
        // (Wide enough that the divider doesn't wrap the line away.)
        let back = term_with(&restored_bytes(&saved), GridSize { cols: 80, rows: 5 });
        let row = &back.grid()[alacritty_terminal::index::Line(0)];
        assert_eq!(row[Column(0)].fg, Color::Named(NamedColor::Red));
        assert_eq!(row[Column(4)].bg, Color::Named(NamedColor::Blue));
        assert!(row[Column(4)].flags.contains(Flags::BOLD));
        assert_eq!(row[Column(7)].fg, Color::Indexed(208));
        assert_eq!(row[Column(8)].fg, Color::Spec(Rgb { r: 1, g: 2, b: 3 }));
        assert_eq!(row[Column(10)].fg, Color::Named(NamedColor::Foreground));
    }

    #[test]
    fn history_is_kept_and_replayed_above_a_divider() {
        let size = GridSize { cols: 60, rows: 4 };
        // Six lines through a four-row screen: two go to scrollback.
        let term = term_with(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix", size);
        assert_eq!(history_of(&term, 100), "one\ntwo\nthree\nfour\nfive\nsix");
        assert_eq!(history_of(&term, 2), "five\nsix");
        // Replayed into a new terminal: the lines, then the divider.
        let restored = term_with(&restored_bytes("five\nsix"), size);
        let s = screen(&restored, &Palette::dark());
        assert_eq!(s.rows[0].text.trim_end(), "five");
        assert_eq!(s.rows[1].text.trim_end(), "six");
        assert!(s.rows[2].text.contains("restored from the last session"));
    }

    #[test]
    fn mouse_reports_follow_the_programs_mode() {
        let none = gpui::Modifiers::default();
        let click = TermMode::MOUSE_REPORT_CLICK;
        let left = MouseButtonCode::Left;
        // Not asked for: nothing (the click selects text instead).
        assert_eq!(
            mouse_bytes(MouseReport::Press(left), 0, 0, &none, TermMode::empty()),
            None
        );
        // X10: ESC [ M, button+32, col+33, row+33; a release is button 3.
        assert_eq!(
            mouse_bytes(MouseReport::Press(left), 4, 9, &none, click),
            Some(b"\x1b[M\x20\x2a\x25".to_vec())
        );
        assert_eq!(
            mouse_bytes(MouseReport::Release(left), 4, 9, &none, click),
            Some(b"\x1b[M\x23\x2a\x25".to_vec())
        );
        // Drags only when the program asked for motion.
        assert_eq!(
            mouse_bytes(MouseReport::Drag(left), 0, 0, &none, click),
            None
        );
        // SGR: decimal, 1-based, M / m; ctrl adds 16; wheel is 64 / 65.
        let sgr = click | TermMode::SGR_MOUSE | TermMode::MOUSE_DRAG;
        let ctrl = gpui::Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(
            mouse_bytes(
                MouseReport::Release(MouseButtonCode::Right),
                2,
                300,
                &ctrl,
                sgr
            ),
            Some(b"\x1b[<18;301;3m".to_vec())
        );
        assert_eq!(
            mouse_bytes(MouseReport::Drag(left), 0, 0, &none, sgr),
            Some(b"\x1b[<32;1;1M".to_vec())
        );
        assert_eq!(
            mouse_bytes(MouseReport::WheelDown, 0, 0, &none, sgr),
            Some(b"\x1b[<65;1;1M".to_vec())
        );
        // X10 can't say column 300.
        assert_eq!(
            mouse_bytes(MouseReport::Press(left), 0, 300, &none, click),
            None
        );
    }

    #[test]
    fn less_and_man_scroll_by_arrow_keys() {
        let alt = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(
            alternate_scroll_bytes(2, alt),
            Some(b"\x1b[A\x1b[A".to_vec())
        );
        assert_eq!(
            alternate_scroll_bytes(-1, alt | TermMode::APP_CURSOR),
            Some(b"\x1bOB".to_vec())
        );
        // The normal screen scrolls its own history instead.
        assert_eq!(alternate_scroll_bytes(2, TermMode::ALTERNATE_SCROLL), None);
    }

    #[test]
    fn hidden_cursor_is_none() {
        let term = term_with(b"\x1b[?25l", GridSize { cols: 4, rows: 1 });
        assert_eq!(screen(&term, &Palette::dark()).cursor, None);
    }

    /// A real PTY: the shell's exit code reaches us.
    #[test]
    fn exit_code_comes_through_the_pty() {
        let dir = std::env::temp_dir();
        let (term, mut events) = Terminal::spawn(
            Some(&("/bin/sh".to_string(), Vec::new())),
            &dir,
            GridSize { cols: 20, rows: 4 },
            1,
            None,
        )
        .unwrap();
        term.write(b"exit 3\r".as_slice());
        let code = futures::executor::block_on(async {
            while let Some(event) = events.next().await {
                if let Event::ChildExit(status) = event {
                    return status.code();
                }
            }
            None
        });
        assert_eq!(code, Some(3));
    }

    fn ks(s: &str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    #[test]
    fn keys_map_to_terminal_bytes() {
        let normal = KeyMode::default();
        let app = KeyMode { app_cursor: true };
        let mut typed = ks("a");
        typed.key_char = Some("a".into());
        assert_eq!(key_bytes(&typed, normal).unwrap(), b"a");
        assert_eq!(key_bytes(&ks("ctrl-c"), normal).unwrap(), [3]);
        assert_eq!(key_bytes(&ks("ctrl-["), normal).unwrap(), [0x1b]);
        assert_eq!(key_bytes(&ks("enter"), normal).unwrap(), b"\r");
        assert_eq!(key_bytes(&ks("backspace"), normal).unwrap(), b"\x7f");
        assert_eq!(key_bytes(&ks("up"), normal).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes(&ks("up"), app).unwrap(), b"\x1bOA");
        assert_eq!(key_bytes(&ks("shift-right"), app).unwrap(), b"\x1b[1;2C");
        assert_eq!(key_bytes(&ks("ctrl-left"), normal).unwrap(), b"\x1b[1;5D");
        assert_eq!(key_bytes(&ks("pagedown"), normal).unwrap(), b"\x1b[6~");
        assert_eq!(key_bytes(&ks("shift-tab"), normal).unwrap(), b"\x1b[Z");
        assert_eq!(key_bytes(&ks("f5"), normal).unwrap(), b"\x1b[15~");
        assert_eq!(key_bytes(&ks("space"), normal).unwrap(), b" ");
        // ⌘ combos stay app shortcuts.
        assert_eq!(key_bytes(&ks("cmd-k"), normal), None);
    }

    #[test]
    fn paste_converts_newlines_and_brackets() {
        assert_eq!(paste_bytes("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(
            paste_bytes("x\x1b[201~y", true),
            b"\x1b[200~xy\x1b[201~".to_vec()
        );
    }
}
