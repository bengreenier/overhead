use gpui::{Global, Hsla, rgb};

use crate::model::{EntryKind, Status};

/// App-wide colors. A single dark theme for now; settings can swap this
/// global later.
#[derive(Clone, Debug)]
pub struct Theme {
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
    /// Swarm nebula colours, cycled per swarm.
    pub cluster_fills: Vec<Hsla>,
}

impl Global for Theme {}

impl Theme {
    pub fn dark() -> Self {
        let a = |hex: u32, alpha: f32| {
            let mut c: Hsla = rgb(hex).into();
            c.a = alpha;
            c
        };
        // The category standard (Zed / Raycast bar): graphite neutrals,
        // hairline borders; blue only for "running", amber only for "needs
        // you", red only for "failed"; finished work reads neutral. The
        // accent (controls, links, focus) is a light neutral: when it was
        // the running blue, a ▶ Start beside a swarm read as a loop already
        // working. Text colours are ≥4.5:1 on every surface.
        Self {
            background: rgb(0x16171a).into(),
            grid: a(0xffffff, 0.09),
            surface: rgb(0x1f2024).into(),
            surface_raised: rgb(0x27292e).into(),
            border: rgb(0x303238).into(),
            border_strong: rgb(0x3e4148).into(),
            text: rgb(0xe8e9eb).into(),
            text_muted: rgb(0xa9adb4).into(),
            text_faint: rgb(0x8c9098).into(),
            accent: rgb(0xcfd2d7).into(),
            selection: rgb(0xe8e9eb).into(),
            backdrop: a(0x000000, 0.55),
            terminal_bg: rgb(0x121316).into(),
            // Swarm section areas, cycled per swarm: a faint tint, enough to
            // tell neighbours apart without colouring the board.
            cluster_fills: vec![
                a(0x8ab4ff, 0.045),
                a(0xb7a2ff, 0.045),
                a(0x7fd6c2, 0.04),
                a(0xffb3c7, 0.04),
            ],
        }
    }

    pub fn cluster_fill(&self, depth: usize) -> Hsla {
        self.cluster_fills[depth % self.cluster_fills.len()]
    }

    pub fn status(&self, status: Status) -> Hsla {
        match status {
            Status::Idle => self.text_faint,
            Status::Running => rgb(0x5b9cff).into(),
            // Both mean "needs you": the one warm colour.
            Status::Waiting => rgb(0xf5a524).into(),
            Status::Blocked => rgb(0xf59324).into(),
            // Finished is quiet: the muted text colour, not a hue.
            Status::Done => rgb(0xa9adb4).into(),
            Status::Failed => rgb(0xf26b6b).into(),
        }
    }

    /// Added lines in a diff. Done is neutral grey, so it can't mark them;
    /// removed lines use the failed red.
    pub fn diff_added(&self) -> Hsla {
        rgb(0x6fcf8f).into()
    }

    /// Code colours (the review panel's diff).
    pub fn syntax(&self, token: crate::syntax::Token) -> Hsla {
        use crate::syntax::Token;
        match token {
            Token::Keyword => rgb(0xc3a6ff).into(),
            Token::String => rgb(0xe8c58a).into(),
            Token::Comment => self.text_faint,
            Token::Number => rgb(0xf0a07a).into(),
        }
    }

    pub fn entry_text(&self, kind: EntryKind) -> Hsla {
        match kind {
            EntryKind::User => self.text,
            EntryKind::Thought => self.text_muted,
            EntryKind::Tool => rgb(0xa7bad3).into(),
            EntryKind::Message => self.text,
            // Not amber: amber means "needs you".
            EntryKind::Notice => self.text_muted,
        }
    }
}
