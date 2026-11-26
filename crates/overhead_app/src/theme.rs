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
    /// Cluster tints, cycled by nesting depth.
    pub cluster_fills: Vec<Hsla>,
    pub cluster_borders: Vec<Hsla>,
}

impl Global for Theme {}

impl Theme {
    pub fn dark() -> Self {
        let a = |hex: u32, alpha: f32| {
            let mut c: Hsla = rgb(hex).into();
            c.a = alpha;
            c
        };
        Self {
            background: rgb(0x0e1014).into(),
            grid: a(0xffffff, 0.06),
            surface: rgb(0x171a21).into(),
            surface_raised: rgb(0x1f232c).into(),
            border: rgb(0x2a2f3a).into(),
            border_strong: rgb(0x3b4252).into(),
            text: rgb(0xe6e9ef).into(),
            text_muted: rgb(0x9aa3b2).into(),
            text_faint: rgb(0x5f6878).into(),
            accent: rgb(0x7aa2ff).into(),
            selection: rgb(0xe6e9ef).into(),
            backdrop: a(0x000000, 0.55),
            terminal_bg: rgb(0x0a0c0f).into(),
            cluster_fills: vec![a(0x7aa2ff, 0.05), a(0xb48ead, 0.06), a(0xa3be8c, 0.06)],
            cluster_borders: vec![a(0x7aa2ff, 0.28), a(0xb48ead, 0.30), a(0xa3be8c, 0.30)],
        }
    }

    pub fn cluster_fill(&self, depth: usize) -> Hsla {
        self.cluster_fills[depth % self.cluster_fills.len()]
    }

    pub fn cluster_border(&self, depth: usize) -> Hsla {
        self.cluster_borders[depth % self.cluster_borders.len()]
    }

    pub fn status(&self, status: Status) -> Hsla {
        match status {
            Status::Idle => self.text_faint,
            Status::Running => rgb(0x7aa2ff).into(),
            Status::Waiting => rgb(0xebcb8b).into(),
            Status::Blocked => rgb(0xd08770).into(),
            Status::Done => rgb(0xa3be8c).into(),
            Status::Failed => rgb(0xbf616a).into(),
        }
    }

    pub fn entry_text(&self, kind: EntryKind) -> Hsla {
        match kind {
            EntryKind::User => self.text,
            EntryKind::Thought => self.text_muted,
            EntryKind::Tool => rgb(0x88c0d0).into(),
            EntryKind::Message => self.text,
            EntryKind::Notice => rgb(0xd08770).into(),
        }
    }
}
