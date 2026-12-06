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
        // Long Exposure: the board is a night sky. Starlight and cool
        // tones everywhere; amber is the one warm colour and means "needs
        // you". Every text colour is ≥5.6:1 on every surface.
        Self {
            background: rgb(0x070a14).into(),
            grid: a(0xffffff, 0.55),
            surface: rgb(0x0c1120).into(),
            surface_raised: rgb(0x121a30).into(),
            border: rgb(0x1d2440).into(),
            border_strong: rgb(0x2a3256).into(),
            text: rgb(0xeef2ff).into(),
            text_muted: rgb(0xa3acc9).into(),
            text_faint: rgb(0x8a93b0).into(),
            accent: rgb(0x8fb0ff).into(),
            selection: rgb(0xeef2ff).into(),
            backdrop: a(0x02030a, 0.6),
            terminal_bg: rgb(0x05070e).into(),
            // Swarm nebulae, cycled per swarm: violet, deep blue, teal, rose.
            cluster_fills: vec![
                a(0x5a3fc0, 0.30),
                a(0x2a63b0, 0.30),
                a(0x1f8a95, 0.26),
                a(0x9a3f7a, 0.26),
            ],
        }
    }

    pub fn cluster_fill(&self, depth: usize) -> Hsla {
        self.cluster_fills[depth % self.cluster_fills.len()]
    }

    pub fn status(&self, status: Status) -> Hsla {
        match status {
            Status::Idle => self.text_faint,
            Status::Running => rgb(0x7fd4ff).into(),
            // Both mean "needs you": the one warm colour.
            Status::Waiting => rgb(0xffb547).into(),
            Status::Blocked => rgb(0xffa04d).into(),
            // Finished is quiet starlight, not a colour.
            Status::Done => rgb(0xcdd6f0).into(),
            Status::Failed => rgb(0xff6b6b).into(),
        }
    }

    /// Added lines in a diff. Done is colourless starlight, so it can't mark
    /// them; removed lines use the failed red.
    pub fn diff_added(&self) -> Hsla {
        rgb(0x7ee0a1).into()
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
            EntryKind::Tool => rgb(0x9fc4e8).into(),
            EntryKind::Message => self.text,
            EntryKind::Notice => rgb(0xffa04d).into(),
        }
    }
}
