use gpui::{Global, Hsla, rgb};

use crate::model::{EntryKind, Status};

/// App-wide colors: dark (the default) or light (Settings → General →
/// Appearance). Swapped as a whole; nothing reads a colour that isn't here.
#[derive(Clone, Debug)]
pub struct Theme {
    /// Which of the two this is (the terminal palette and the window's own
    /// chrome follow it).
    pub light: bool,
    pub background: Hsla,
    pub grid: Hsla,
    pub surface: Hsla,
    pub surface_raised: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_faint: Hsla,
    pub accent: Hsla,
    /// The selected box's outline: neutral, so it never reads as a status
    /// (blue is "running", warm is "needs you").
    pub selection: Hsla,
    pub backdrop: Hsla,
    pub terminal_bg: Hsla,
    /// Swarm section areas, cycled per swarm.
    pub cluster_fills: Vec<Hsla>,
    /// The state colours: the only hues on the board.
    pub running: Hsla,
    pub waiting: Hsla,
    pub blocked: Hsla,
    pub failed: Hsla,
    /// Label chips: a hairline and a whisper of fill, neutral.
    pub chip_border: Hsla,
    pub chip_fill: Hsla,
    pub chip_text: Hsla,
    /// Diff and code colours (the review panel).
    pub diff_added: Hsla,
    pub keyword: Hsla,
    pub string: Hsla,
    pub number: Hsla,
    /// Tool calls in a branch's entries.
    pub tool: Hsla,
}

impl Global for Theme {}

fn alpha(hex: u32, a: f32) -> Hsla {
    let mut c: Hsla = rgb(hex).into();
    c.a = a;
    c
}

fn hex(hex: u32) -> Hsla {
    rgb(hex).into()
}

impl Theme {
    /// Dark or light.
    pub fn for_light(light: bool) -> Self {
        if light { Self::light() } else { Self::dark() }
    }

    pub fn dark() -> Self {
        // The category standard (Zed / Raycast bar): graphite neutrals,
        // hairline borders; blue only for "running", amber only for "needs
        // you", red only for "failed"; finished work reads neutral. The
        // accent (controls, links, focus) is a light neutral: when it was
        // the running blue, a ▶ Start beside a swarm read as a loop already
        // working. Text colours are ≥4.5:1 on every surface.
        Self {
            light: false,
            background: hex(0x16171a),
            grid: alpha(0xffffff, 0.09),
            surface: hex(0x1f2024),
            surface_raised: hex(0x27292e),
            border: hex(0x303238),
            border_strong: hex(0x3e4148),
            text: hex(0xe8e9eb),
            text_muted: hex(0xa9adb4),
            text_faint: hex(0x8c9098),
            accent: hex(0xcfd2d7),
            selection: hex(0xe8e9eb),
            backdrop: alpha(0x000000, 0.55),
            terminal_bg: hex(0x121316),
            // A faint tint, enough to tell neighbours apart without
            // colouring the board.
            cluster_fills: vec![
                alpha(0x8ab4ff, 0.045),
                alpha(0xb7a2ff, 0.045),
                alpha(0x7fd6c2, 0.04),
                alpha(0xffb3c7, 0.04),
            ],
            running: hex(0x5b9cff),
            waiting: hex(0xf5a524),
            blocked: hex(0xf59324),
            failed: hex(0xf26b6b),
            chip_border: alpha(0xffffff, 0.16),
            chip_fill: alpha(0xffffff, 0.04),
            chip_text: hex(0xb4b9c1),
            diff_added: hex(0x6fcf8f),
            keyword: hex(0xc3a6ff),
            string: hex(0xe8c58a),
            number: hex(0xf0a07a),
            tool: hex(0xa7bad3),
        }
    }

    /// The same rules in daylight: white cards on a pale grey canvas,
    /// near-black text, and state hues taken deeper so each still reads
    /// (≥4.5:1 as text on white; amber can't be both bright and legible,
    /// so it goes ochre).
    pub fn light() -> Self {
        Self {
            light: true,
            background: hex(0xedeef0),
            grid: alpha(0x000000, 0.10),
            surface: hex(0xffffff),
            surface_raised: hex(0xf2f3f5),
            border: hex(0xdcdee2),
            border_strong: hex(0xc4c7cd),
            text: hex(0x1b1c20),
            text_muted: hex(0x555a63),
            text_faint: hex(0x666b74),
            accent: hex(0x33363c),
            selection: hex(0x1b1c20),
            backdrop: alpha(0x000000, 0.22),
            terminal_bg: hex(0xfbfbfc),
            // Cool, quiet hues: on the grey canvas the violet and rose
            // fills went mauve and read as a colour of their own.
            cluster_fills: vec![
                alpha(0x3b6fd8, 0.05),
                alpha(0x2a9d84, 0.05),
                alpha(0x5a6b85, 0.06),
                alpha(0x5f8f3e, 0.045),
            ],
            running: hex(0x2563d9),
            waiting: hex(0xa86400),
            blocked: hex(0xa85600),
            failed: hex(0xc42a31),
            chip_border: alpha(0x000000, 0.16),
            chip_fill: alpha(0x000000, 0.03),
            chip_text: hex(0x4b5058),
            diff_added: hex(0x1a7f45),
            keyword: hex(0x7442c8),
            string: hex(0x8a5a00),
            number: hex(0xb04a14),
            tool: hex(0x47607f),
        }
    }

    /// The terminal palette that goes with this theme.
    pub fn terminal_palette(&self) -> crate::terminal::Palette {
        if self.light {
            crate::terminal::Palette::light()
        } else {
            crate::terminal::Palette::dark()
        }
    }

    pub fn cluster_fill(&self, depth: usize) -> Hsla {
        self.cluster_fills[depth % self.cluster_fills.len()]
    }

    pub fn status(&self, status: Status) -> Hsla {
        match status {
            Status::Idle => self.text_faint,
            Status::Running => self.running,
            // Both mean "needs you": the one warm colour.
            Status::Waiting => self.waiting,
            Status::Blocked => self.blocked,
            // Finished is quiet: the muted text colour, not a hue.
            Status::Done => self.text_muted,
            Status::Failed => self.failed,
        }
    }

    /// Added lines in a diff. Done is neutral grey, so it can't mark them;
    /// removed lines use the failed red.
    pub fn diff_added(&self) -> Hsla {
        self.diff_added
    }

    /// Code colours (the review panel's diff).
    pub fn syntax(&self, token: crate::syntax::Token) -> Hsla {
        use crate::syntax::Token;
        match token {
            Token::Keyword => self.keyword,
            Token::String => self.string,
            Token::Comment => self.text_faint,
            Token::Number => self.number,
        }
    }

    pub fn entry_text(&self, kind: EntryKind) -> Hsla {
        match kind {
            EntryKind::User => self.text,
            EntryKind::Thought => self.text_muted,
            EntryKind::Tool => self.tool,
            EntryKind::Message => self.text,
            // Not amber: amber means "needs you".
            EntryKind::Notice => self.text_muted,
        }
    }
}

/// The fade over a scrolling sheet's bottom edge while there's more below
/// (Settings, ⌘/). A fade alone was easy to miss, so it says so too.
pub fn more_below(theme: &Theme) -> gpui::Div {
    use gpui::{ParentElement, Styled, div, px};
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(56.))
        .flex()
        .items_end()
        .justify_center()
        .pb_1p5()
        .bg(gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(theme.background.opacity(0.), 0.),
            gpui::linear_color_stop(theme.background, 0.75),
        ))
        .text_xs()
        .text_color(theme.text_faint)
        .child("More below ↓")
}

#[cfg(test)]
mod tests {
    use super::Theme;
    use gpui::Hsla;

    /// WCAG contrast ratio between two opaque colours.
    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let lum = |c: Hsla| {
            let rgba = c.to_rgb();
            let f = |v: f32| {
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(rgba.r) + 0.7152 * f(rgba.g) + 0.0722 * f(rgba.b)
        };
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn text_and_state_colours_read_on_every_surface_in_both_themes() {
        for theme in [Theme::dark(), Theme::light()] {
            for ground in [theme.background, theme.surface, theme.surface_raised] {
                for (name, ink) in [
                    ("text", theme.text),
                    ("muted", theme.text_muted),
                    ("faint", theme.text_faint),
                    ("running", theme.running),
                    ("failed", theme.failed),
                ] {
                    let ratio = contrast(ink, ground);
                    assert!(ratio >= 4.5, "{name} {ratio:.2}:1 (light: {})", theme.light);
                }
                // Amber is a status word beside a dot, at 11px+: large-ish
                // UI text, 3:1.
                let ratio = contrast(theme.waiting, ground);
                assert!(
                    ratio >= 3.0,
                    "waiting {ratio:.2}:1 (light: {})",
                    theme.light
                );
            }
        }
    }
}
