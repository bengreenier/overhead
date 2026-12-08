//! World-space layout for the canvas.
//!
//! Pure geometry: given a cluster tree and the board, compute where every
//! cluster frame, session card and reasoning node sits in world units. The
//! canvas view applies the camera transform on top. Keeping this free of gpui
//! means it's testable and easy to swap for a smarter algorithm later
//! (persisted positions, force-directed, etc).

use std::sync::Arc;

use gpui::SharedString;

use crate::grouping::{Cluster, ClusterKey};
use crate::model::{Board, EntryKind, ReasoningNode, SessionBody, SessionId, Status};
use crate::text::{TextMeasure, TextStyle};

/// World units reserved on each side of text for borders drawn inside the
/// node (up to 2 for a selected/waiting node plus 1 for a permission card).
/// Borders scale with zoom, so this holds at every zoom level.
pub const BORDER_ALLOWANCE: f32 = 3.0;

/// Top + bottom border of an attached card (permission, question).
pub const CARD_BORDER: f32 = 2.0;

/// Appended to the last entry of a live node.
pub const LIVE_CURSOR: char = '▍';

/// A branch's latest words for its zoomed-out caption: whole text, never a
/// wrapped fragment. The agent's latest prose (its last sentence or two),
/// else what its latest tool did ("edit client.rs (+38 −4)"), else its
/// prompt. Code, fences and shell output are skipped.
pub fn preview_of(node: &crate::model::ReasoningNode) -> String {
    use crate::model::EntryKind;
    for e in node.entries.iter().rev() {
        let text = e.text.trim();
        if text.is_empty() {
            continue;
        }
        match e.kind {
            EntryKind::Message | EntryKind::Thought => {
                if let Some(p) = last_prose(text) {
                    return p;
                }
            }
            EntryKind::Tool => return tool_phrase(text),
            EntryKind::User => {
                return text.lines().next().unwrap_or("").trim().to_string();
            }
            EntryKind::Notice => {}
        }
    }
    String::new()
}

/// The last sentence (two if it's short) of the last prose paragraph.
fn last_prose(text: &str) -> Option<String> {
    let mut in_fence = false;
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        let prose = !in_fence
            && !t.is_empty()
            && !t.starts_with('$')
            && !t.starts_with('|')
            && !line.starts_with("    ")
            && t.chars().filter(|c| c.is_alphabetic()).count() * 2 >= t.chars().count();
        if prose {
            let t = strip_links(
                t.trim_start_matches('#')
                    .trim_start_matches("- ")
                    .trim_start_matches("* "),
            )
            .replace(['*', '`'], "");
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(t.trim());
        } else if !current.is_empty() {
            paragraphs.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        paragraphs.push(current);
    }
    let last = paragraphs.pop()?;
    let sentences: Vec<&str> = last
        .split_inclusive(['.', '!', '?'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let n = sentences.len();
    Some(match n {
        0 => last.clone(),
        1 => sentences[0].to_string(),
        _ if sentences[n - 1].chars().count() < 40 => {
            format!("{} {}", sentences[n - 2], sentences[n - 1])
        }
        _ => sentences[n - 1].to_string(),
    })
}

/// Markdown links as their text: "[RFC 6749](https://…)" → "RFC 6749".
fn strip_links(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|i| open + i) else {
            // A link still streaming in ("See [RFC 67"): its text so far.
            if !rest[open..].contains(']') {
                out.push_str(&rest[..open]);
                rest = &rest[open + 1..];
            }
            break;
        };
        // Its address still streaming in: the text, and none of the URL.
        let Some(end) = rest[close..].find(')').map(|i| close + i) else {
            out.push_str(&rest[..open]);
            out.push_str(&rest[open + 1..close]);
            return out;
        };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// A tool call as a short phrase: its first line, paths cut to file names.
fn tool_phrase(text: &str) -> String {
    let first = text.lines().next().unwrap_or("").trim();
    let first = first.strip_prefix("$ ").unwrap_or(first);
    first
        .split(' ')
        .map(|w| match w.rsplit_once('/') {
            Some((_, name)) if !name.is_empty() && !w.starts_with("http") => name,
            _ => w,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn translate(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }

    #[cfg(test)]
    pub fn union(self, other: Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }

    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

/// Tunables for layout. Everything here is in world units (1.0 == 1px at
/// 100% zoom).
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutConfig {
    /// Direction children flow in, indexed by cluster depth (0 == canvas
    /// root). Depths past the end use the last entry.
    pub axes: Vec<Axis>,
    pub gap: f32,
    pub cluster_padding: f32,
    pub cluster_header: f32,
    /// Header band of a group nested in another (full-size layout).
    pub inner_cluster_header: f32,
    /// Extra header row on swarm clusters for the loop's run rail.
    pub rail_row: f32,
    /// Size of a cluster with nothing in it yet (an empty swarm): room for
    /// its header, rail and a line of guidance.
    pub empty_cluster: (f32, f32),
    /// The swarm being planned: its cluster shows the loop's plan instead of
    /// its sessions.
    pub planning: Option<crate::model::SwarmId>,

    pub card_header: f32,
    pub card_padding: f32,
    /// An agent session's first branch carries the session's title: its
    /// header is this tall (a title line over a line of details) instead
    /// of `node_header`. Full-size layout only; zoomed out the title floats
    /// over the stars in the session's `card_header` band.
    pub root_header: f32,

    pub node_width: f32,
    pub node_header: f32,
    pub node_padding: f32,
    /// Tallest a branch's entries get before they scroll inside the box.
    pub max_entries_height: f32,
    pub entry_gap: f32,
    pub entry_padding: f32,
    pub line_height: f32,
    pub fork_gap_x: f32,
    pub fork_gap_y: f32,

    /// Inset of a terminal's grid inside its card.
    pub terminal_padding: f32,
    /// Height of the row of approve/reject buttons on a permission card.
    pub permission_buttons: f32,
    /// Height of one option / text row on a question card.
    pub form_row: f32,
    /// Turns a node shows before folding older ones (0: show all).
    pub visible_turns: usize,
    /// Height of image thumbnails under a message.
    pub thumbnail: f32,
    /// Terminal text size (canvas units).
    pub terminal_font: f32,
    /// Zoomed out, where branches are stars: the most room a branch or a
    /// terminal's grid takes (`None`: full size). Full-size cards reserve
    /// up to `max_entries_height` that a star with its caption doesn't use,
    /// which left wide empty bands between swarms.
    pub compact: Option<f32>,
}

/// A branch's (or terminal grid's) height in the compact zoomed-out layout:
/// room for its star and a caption of a few lines below it. Every branch
/// gets all of it (a short one too): its star's name and state need about
/// 50px under the star, which at the middle band's least zoom (22%) is 200
/// canvas units with the gap to the next row; less and captions ran into
/// the row below.
pub const COMPACT_HEIGHT: f32 = 200.0;

/// A terminal's room in the compact layout: its caption is three lines
/// (state and the screen's last two), about 60px under its star, which at
/// 22% is 280 canvas units. At `COMPACT_HEIGHT` it ran out of its swarm's
/// area into the group below.
pub const COMPACT_TERMINAL_HEIGHT: f32 = 280.0;

/// A card's title band in the compact layout. The zoomed-out title is about
/// 20px tall; at 22% that's 92 canvas units. With the full-size band (44)
/// it rose out of the card into the swarm's own title above it.
pub const COMPACT_CARD_HEADER: f32 = 92.0;

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            axes: vec![Axis::Vertical, Axis::Horizontal],
            gap: 32.0,
            cluster_padding: 14.0,
            cluster_header: 38.0,
            inner_cluster_header: 26.0,
            rail_row: 24.0,
            empty_cluster: (460.0, 40.0),
            planning: None,
            card_header: 44.0,
            card_padding: 10.0,
            root_header: 46.0,
            node_width: 300.0,
            node_header: 26.0,
            node_padding: 10.0,
            max_entries_height: 420.0,
            entry_gap: 6.0,
            entry_padding: 6.0,
            line_height: 17.0,
            fork_gap_x: 18.0,
            fork_gap_y: 34.0,
            terminal_padding: 10.0,
            permission_buttons: 26.0,
            form_row: 22.0,
            visible_turns: 3,
            thumbnail: 72.0,
            terminal_font: crate::terminal::FONT_SIZE,
            compact: None,
        }
    }
}

impl LayoutConfig {
    /// The band above an agent session's branches: none at full size (the
    /// title is in the first branch's header), the floating title's band
    /// zoomed out.
    pub fn agent_header(&self) -> f32 {
        if self.compact.is_some() {
            self.card_header()
        } else {
            0.0
        }
    }

    /// The header of a branch: the first one's carries the session title at
    /// full size (see `root_header`).
    pub fn branch_header(&self, first: bool) -> f32 {
        if first && self.compact.is_none() {
            self.root_header
        } else {
            self.node_header
        }
    }

    /// The card's title band, taller in the compact layout (see
    /// [`COMPACT_CARD_HEADER`]).
    pub fn card_header(&self) -> f32 {
        if self.compact.is_some() {
            self.card_header.max(COMPACT_CARD_HEADER)
        } else {
            self.card_header
        }
    }

    pub fn axis(&self, depth: usize) -> Axis {
        self.axes
            .get(depth)
            .or(self.axes.last())
            .copied()
            .unwrap_or(Axis::Horizontal)
    }

    /// Width available to text inside an entry.
    pub fn entry_text_width(&self) -> f32 {
        self.node_width - 2.0 * (self.node_padding + self.entry_padding + BORDER_ALLOWANCE)
    }

    pub fn entry_height(&self, lines: usize) -> f32 {
        lines.max(1) as f32 * self.line_height + 2.0 * self.entry_padding
    }
}

#[derive(Clone, Debug)]
pub struct ClusterFrame {
    /// Keys from the outermost cluster down to this one; stable identity for
    /// animation.
    pub path: Vec<ClusterKey>,
    pub key: ClusterKey,
    pub title: SharedString,
    pub subtitle: Option<SharedString>,
    pub rect: Rect,
    pub session_count: usize,
}

#[derive(Clone, Debug)]
pub struct NodeFrame {
    /// The node's stable id (identity for selection, animation and actions).
    pub id: crate::model::NodeId,
    pub rect: Rect,
    /// Index (into the same `nodes` vec) of the node this one forked from.
    pub parent: Option<usize>,
    pub label: SharedString,
    /// Height of its header band (see `LayoutConfig::branch_header`).
    pub header: f32,
    /// The label is the session's worktree branch (its first branch):
    /// drawn after the Git logo.
    pub worktree: bool,
    pub status: Status,
    /// Folded because a sibling was chosen: header only, no children.
    pub collapsed: bool,
    pub entries: Vec<EntryFrame>,
    /// A pending approval request, drawn below the entries.
    pub permission: Option<PermissionFrame>,
    /// A pending question form (AskUserQuestion / elicitation).
    pub question: Option<QuestionFrame>,
    /// A subagent's branch: its kind ("general-purpose").
    pub subagent: Option<SharedString>,
    /// Background tasks the agent is still waiting on.
    pub background: usize,
    /// How full this branch's context window is (0–1).
    pub context: Option<f32>,
    /// Height of all the entries, and of the part the box shows: past
    /// `LayoutConfig::max_entries_height` they scroll inside the box.
    pub entries_h: f32,
    pub entries_view: f32,
    /// Its latest words for the zoomed-out caption (see [`preview_of`]).
    pub preview: SharedString,
    /// When the agent last produced output here (Unix seconds; saved).
    pub output_at: Option<u64>,
}

impl NodeFrame {
    /// How far the entries can scroll (0 when they fit).
    pub fn scroll_range(&self) -> f32 {
        (self.entries_h - self.entries_view).max(0.0)
    }

    /// See [`crate::model::ReasoningNode::needs_input`].
    pub fn needs_input(&self) -> bool {
        crate::model::waits_on_human(self.status, self.background) && !self.collapsed
    }

    /// The turn ended but the agent is still waiting on background tasks.
    pub fn in_background(&self) -> bool {
        self.status == Status::Waiting && self.background > 0
    }
}

/// The question card: wrapped message, fields as rows, and buttons.
#[derive(Clone, Debug)]
pub struct QuestionFrame {
    pub message: Arc<[SharedString]>,
    /// URL-mode request: the link to open.
    pub url: Option<SharedString>,
    pub fields: Vec<FieldFrame>,
}

#[derive(Clone, Debug)]
pub struct FieldFrame {
    pub key: String,
    /// Title / question text, wrapped (empty for text fields, whose label is
    /// on their row).
    pub heading: Arc<[SharedString]>,
    pub rows: Vec<FieldRow>,
}

#[derive(Clone, Debug)]
pub enum FieldRow {
    Option {
        value: String,
        label: SharedString,
        detail: Option<SharedString>,
        picked: bool,
        multi: bool,
    },
    /// Answered by typing in the composer (click to type into it).
    Text {
        label: SharedString,
        value: Option<SharedString>,
        /// Composer text goes here next.
        focused: bool,
        /// A number: gets −/+ steppers.
        number: bool,
    },
}

impl QuestionFrame {
    pub fn height(&self, config: &LayoutConfig) -> f32 {
        let line = config.line_height;
        let mut h = 2.0 * config.entry_padding + self.message.len() as f32 * line;
        if self.url.is_some() {
            h += line;
        }
        for field in &self.fields {
            h += config.entry_gap
                + field.heading.len() as f32 * line
                + field.rows.len() as f32 * config.form_row;
        }
        h + config.permission_buttons
    }
}

/// The approval card: the request text, wrapped, and the agent's options.
#[derive(Clone, Debug)]
pub struct PermissionFrame {
    pub lines: Arc<[SharedString]>,
    pub options: Vec<crate::model::PermissionChoice>,
}

/// One entry's text, already broken into the exact lines to draw.
#[derive(Clone, Debug)]
pub struct EntryFrame {
    /// Position in the node's entries (for actions on the entry).
    pub index: usize,
    /// A user message the agent can fork just before ("Branch from here").
    pub branchable: bool,
    pub kind: EntryKind,
    pub style: TextStyle,
    pub lines: Arc<[SharedString]>,
    /// Per line: a tool detail's tone (output, +/−), or `None` for the
    /// entry's own text. Same length as `lines`.
    pub tones: Arc<[Option<crate::tool_detail::Tone>]>,
    /// An agent message in Markdown: styled lines (same count as `lines`,
    /// which hold their plain text), drawn instead of `lines`.
    pub rich: Option<crate::markdown::RichLines>,
    /// Not an entry: the row that folds (or shows) this many earlier turns.
    pub fold: Option<Fold>,
    /// Thumbnails drawn under the text (images sent with a message).
    pub images: Arc<[std::path::PathBuf]>,
    /// A tool entry with output: whether it's showing (click toggles).
    pub output_open: Option<bool>,
    /// Not an entry yet: a message sent mid-turn that the agent hasn't
    /// taken in (`ReasoningNode::queued`). Drawn dimmed, after the entries.
    pub queued: bool,
    /// A message put into a running turn (`Entry::steered`): tagged.
    pub steered: bool,
    /// Not an entry: the one-line row a loop round's prompt folds to (or,
    /// shown, the row that folds it again). Click toggles.
    pub prompt_toggle: bool,
}

impl EntryFrame {
    pub fn height(&self, config: &LayoutConfig) -> f32 {
        let thumbs = if self.images.is_empty() {
            0.0
        } else {
            config.thumbnail + config.entry_padding
        };
        config.entry_height(self.lines.len()) + thumbs
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fold {
    /// "▸ N earlier turns" (click to show them).
    Hidden(usize),
    /// "▾ Fold N earlier turns".
    Shown(usize),
}

impl EntryKind {
    pub fn text_style(self) -> TextStyle {
        match self {
            EntryKind::Thought | EntryKind::Notice => TextStyle::Italic,
            EntryKind::Tool => TextStyle::Mono,
            EntryKind::User | EntryKind::Message => TextStyle::Body,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SessionFrame {
    pub id: SessionId,
    pub rect: Rect,
    /// Reasoning nodes for agent sessions (empty for terminals).
    pub nodes: Vec<NodeFrame>,
    /// Terminals: width of one cell in canvas units (0 for agents). The grid
    /// is drawn with exactly this advance so it matches the card.
    pub cell_width: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Scene {
    /// Outer clusters first, so painting in order nests correctly.
    pub clusters: Vec<ClusterFrame>,
    pub sessions: Vec<SessionFrame>,
    /// Loop plans of swarms in planning mode.
    pub plans: Vec<PlanFrame>,
    pub bounds: Rect,
}

/// A loop plan laid out as a left-to-right flow of steps (columns by depth,
/// rows where steps share a depth).
#[derive(Clone, Debug)]
pub struct PlanFrame {
    pub swarm: crate::model::SwarmId,
    pub rect: Rect,
    pub steps: Vec<PlanStepFrame>,
    pub edges: Vec<crate::loops::PlanEdge>,
    /// Where edges can run clear of every card (relative to `rect`).
    pub grid: PlanGrid,
}

/// A plan diagram's columns and rows, relative to the plan's corner. Cards
/// only sit inside a (column, row) cell, so the gaps between columns and
/// the corridors between rows are always clear: a routed edge runs there.
#[derive(Clone, Debug, Default)]
pub struct PlanGrid {
    /// Each column's (left, right).
    pub cols: Vec<(f32, f32)>,
    /// Each row's (top, bottom).
    pub rows: Vec<(f32, f32)>,
    /// Each step's (column, row).
    pub at: std::collections::HashMap<u8, (usize, usize)>,
}

impl PlanGrid {
    fn translate(&self, (dx, dy): (f32, f32)) -> PlanGrid {
        PlanGrid {
            cols: self.cols.iter().map(|(l, r)| (l + dx, r + dx)).collect(),
            rows: self.rows.iter().map(|(t, b)| (t + dy, b + dy)).collect(),
            at: self.at.clone(),
        }
    }

    /// The middle of the gap left of column `c`.
    fn gap_before(&self, c: usize) -> f32 {
        match (
            c.checked_sub(1).and_then(|p| self.cols.get(p)),
            self.cols.get(c),
        ) {
            (Some(prev), Some(this)) => (prev.1 + this.0) / 2.0,
            (None, Some(this)) => this.0 - PLAN_GAP / 2.0,
            _ => self.cols.last().map_or(0.0, |l| l.1 + PLAN_GAP / 2.0),
        }
    }

    /// The middle of the gap right of column `c`.
    fn gap_after(&self, c: usize) -> f32 {
        self.gap_before(c + 1)
    }

    /// The middle of the corridor under row `r` (under the last row: just
    /// below it).
    fn corridor_below(&self, r: usize) -> f32 {
        match (self.rows.get(r), self.rows.get(r + 1)) {
            (Some(this), Some(next)) => (this.1 + next.0) / 2.0,
            (Some(this), None) => this.1 + PLAN_ROW_GAP / 2.0,
            _ => self.rows_bottom(),
        }
    }

    pub fn rows_top(&self) -> f32 {
        self.rows.first().map_or(0.0, |r| r.0)
    }

    pub fn rows_bottom(&self) -> f32 {
        self.rows.last().map_or(0.0, |r| r.1)
    }
}

/// How a plan edge is drawn (world coordinates).
#[derive(Clone, Debug, PartialEq)]
pub enum EdgeShape {
    /// A cubic Bézier: start, two controls, end.
    Curve([(f32, f32); 4]),
    /// Straight runs (drawn with rounded corners) through the gaps.
    Route(Vec<(f32, f32)>),
}

/// How close a curve may come to a card it doesn't join.
const PLAN_EDGE_CLEARANCE: f32 = 10.0;
/// Where a loop-back's arc bottoms out (or tops out, over), past the rows.
const BACK_DIP: f32 = 70.0;
/// Where a routed loop-back runs along, past the rows (above the labels).
const BACK_LANE: f32 = 50.0;

impl EdgeShape {
    /// Points along it, close enough together to test against cards.
    fn samples(&self) -> Vec<(f32, f32)> {
        match self {
            EdgeShape::Curve([p0, p1, p2, p3]) => (0..=64)
                .map(|i| {
                    let t = i as f32 / 64.0;
                    let u = 1.0 - t;
                    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                    (
                        a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0,
                        a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1,
                    )
                })
                .collect(),
            EdgeShape::Route(points) => points
                .windows(2)
                .flat_map(|w| {
                    let ((x0, y0), (x1, y1)) = (w[0], w[1]);
                    let n = ((x1 - x0).abs().max((y1 - y0).abs()) / 4.0).ceil().max(1.0) as usize;
                    (0..=n).map(move |i| {
                        let t = i as f32 / n as f32;
                        (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t)
                    })
                })
                .collect(),
        }
    }

    /// Whether it comes within `margin` of `card` (negative: inside it by
    /// that much).
    fn passes_within(&self, card: &Rect, margin: f32) -> bool {
        let inside = Rect::new(
            card.x - margin,
            card.y - margin,
            card.w + 2.0 * margin,
            card.h + 2.0 * margin,
        );
        self.samples()
            .iter()
            .any(|(x, y)| inside.contains_point(*x, *y))
    }

    /// The direction it arrives in (for the arrowhead).
    pub fn end_dir(&self) -> (f32, f32) {
        let (a, b) = match self {
            EdgeShape::Curve([_, _, c, end]) => (*c, *end),
            EdgeShape::Route(p) if p.len() >= 2 => (p[p.len() - 2], p[p.len() - 1]),
            EdgeShape::Route(_) => ((0.0, 0.0), (1.0, 0.0)),
        };
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let n = (dx * dx + dy * dy).sqrt();
        if n < 0.001 {
            (1.0, 0.0)
        } else {
            (dx / n, dy / n)
        }
    }

    pub fn start(&self) -> (f32, f32) {
        match self {
            EdgeShape::Curve(p) => p[0],
            EdgeShape::Route(p) => p.first().copied().unwrap_or_default(),
        }
    }

    pub fn end(&self) -> (f32, f32) {
        match self {
            EdgeShape::Curve(p) => p[3],
            EdgeShape::Route(p) => p.last().copied().unwrap_or_default(),
        }
    }

    /// Where a forward edge's label goes: above the middle of its curve,
    /// or on the long run of a route (it's in a corridor, clear of cards).
    pub fn label_at(&self) -> (f32, f32) {
        match self {
            EdgeShape::Curve([a, _, _, b]) => ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0 - 16.0),
            EdgeShape::Route(p) => p
                .windows(2)
                .filter(|w| (w[0].1 - w[1].1).abs() < 0.01)
                .max_by(|a, b| (a[1].0 - a[0].0).abs().total_cmp(&(b[1].0 - b[0].0).abs()))
                .map_or(self.start(), |w| ((w[0].0 + w[1].0) / 2.0, w[0].1)),
        }
    }
}

/// A label chip's rough extent around its center (11px text).
pub fn label_rect(label: &str, (x, y): (f32, f32)) -> Rect {
    let w = label.chars().count() as f32 * 6.0 + 16.0;
    Rect::new(x - w / 2.0, y - 10.0, w, 20.0)
}

fn center_x(r: &Rect) -> f32 {
    r.x + r.w / 2.0
}

fn center_y(r: &Rect) -> f32 {
    r.y + r.h / 2.0
}

/// How to draw `edge` between `from` and `to` (world rects; on screen,
/// they may be mid-animation). `grid`: the plan's, `origin`: the plan's
/// corner, `cards`: every step's rect (a routed loop-back leaves and
/// enters through a card's side when something sits right under it).
pub fn plan_edge_shape(
    edge: &crate::loops::PlanEdge,
    from: Rect,
    to: Rect,
    grid: &PlanGrid,
    origin: (f32, f32),
    cards: &[Rect],
) -> EdgeShape {
    let grid = grid.translate(origin);
    if !edge.routed {
        return plan_edge_curve(edge, from, to, &grid);
    }
    let (Some(&(cf, rf)), Some(&(ct, rt))) = (grid.at.get(&edge.from), grid.at.get(&edge.to))
    else {
        return plan_edge_curve(edge, from, to, &grid);
    };
    if !edge.back {
        // Out the right side into the gap, along a corridor between rows,
        // down (or up) the gap before the target, into its left side.
        let corridor = if rt < rf {
            grid.corridor_below(rt)
        } else if rt > rf {
            grid.corridor_below(rt - 1)
        } else {
            grid.corridor_below(rt)
        };
        let (x1, x2) = (grid.gap_after(cf), grid.gap_before(ct));
        let (y0, y3) = (center_y(&from), center_y(&to));
        return EdgeShape::Route(vec![
            (from.right(), y0),
            (x1, y0),
            (x1, corridor),
            (x2, corridor),
            (x2, y3),
            (to.x, y3),
        ]);
    }
    // Only these two cards' own column cells matter for a straight drop.
    let clear = |x: f32, y0: f32, y1: f32, skip: &Rect| {
        let (lo, hi) = (y0.min(y1), y0.max(y1));
        !cards.iter().any(|c| {
            let m = PLAN_EDGE_CLEARANCE;
            c != skip && x > c.x - m && x < c.right() + m && c.y - m < hi && c.bottom() + m > lo
        })
    };
    if edge.from == edge.to {
        // A tight loop in the corridor right under (or over) the card.
        let (edge_y, y) = if edge.over {
            let above = match rf.checked_sub(1) {
                Some(r) => grid.corridor_below(r),
                None => grid.rows_top() - PLAN_ROW_GAP / 2.0,
            };
            (from.y, above)
        } else {
            (from.bottom(), grid.corridor_below(rf))
        };
        let cx = center_x(&from);
        return EdgeShape::Route(vec![
            (cx + 40.0, edge_y),
            (cx + 40.0, y),
            (cx - 40.0, y),
            (cx - 40.0, edge_y),
        ]);
    }
    let (lane, side) = if edge.over {
        (grid.rows_top() - BACK_LANE, 0.25)
    } else {
        (grid.rows_bottom() + BACK_LANE, 0.75)
    };
    let edge_y = |r: &Rect| if edge.over { r.y } else { r.bottom() };
    let mut points = Vec::new();
    // Leave straight down (up) if nothing's in the way, else out the left
    // side and down (up) the gap before the column.
    if clear(center_x(&from), edge_y(&from), lane, &from) {
        points.push((center_x(&from), edge_y(&from)));
        points.push((center_x(&from), lane));
    } else {
        let (x, y) = (grid.gap_before(cf), from.y + from.h * side);
        points.extend([(from.x, y), (x, y), (x, lane)]);
    }
    if clear(center_x(&to), lane, edge_y(&to), &to) {
        points.push((center_x(&to), lane));
        points.push((center_x(&to), edge_y(&to)));
    } else {
        let (x, y) = (grid.gap_before(ct), to.y + to.h * side);
        points.extend([(x, lane), (x, y), (to.x, y)]);
    }
    EdgeShape::Route(points)
}

/// The usual curve: forward edges an S from right side to left side;
/// loop-backs an arc under the rows (or over them), between the cards'
/// bottoms (tops).
fn plan_edge_curve(
    edge: &crate::loops::PlanEdge,
    from: Rect,
    to: Rect,
    grid: &PlanGrid,
) -> EdgeShape {
    if !edge.back {
        let (a, b) = ((from.right(), center_y(&from)), (to.x, center_y(&to)));
        let mid = (b.0 - a.0) / 2.0;
        return EdgeShape::Curve([a, (a.0 + mid, a.1), (b.0 - mid, b.1), b]);
    }
    let edge_y = |r: &Rect| if edge.over { r.y } else { r.bottom() };
    let (a, b) = if edge.from == edge.to {
        let cx = center_x(&from);
        ((cx + 40.0, edge_y(&from)), (cx - 40.0, edge_y(&from)))
    } else {
        (
            (center_x(&from), edge_y(&from)),
            (center_x(&to), edge_y(&to)),
        )
    };
    let y = if edge.over {
        grid.rows_top() - BACK_DIP
    } else {
        grid.rows_bottom() + BACK_DIP
    };
    EdgeShape::Curve([a, (a.0 + 30.0, y), (b.0 - 30.0, y), b])
}

#[derive(Clone, Debug)]
pub struct PlanStepFrame {
    pub id: u8,
    pub kind: crate::loops::StepKind,
    pub rect: Rect,
    pub title: SharedString,
    pub lines: Arc<[SharedString]>,
    /// Outcome ports, drawn in rows at the bottom of the card.
    pub ports: Arc<[crate::loops::PlanPort]>,
    /// Which ports go on each row (indices into `ports`), packed to the
    /// card's width so none is cut off.
    pub port_rows: Arc<[Vec<usize>]>,
    pub problems: Arc<[String]>,
}

/// What a port chip says: "approved → Done", "fails → Fix", "then →
/// nowhere". `title`: a step's title by id.
pub fn port_text(port: &crate::loops::PlanPort, title: impl Fn(u8) -> Option<String>) -> String {
    let to = match port.to {
        None => "nowhere".to_string(),
        Some(crate::loops::Next::Finish) => "Done".to_string(),
        Some(crate::loops::Next::Step(id)) => title(id.0).unwrap_or_else(|| "?".into()),
    };
    format!("{} → {to}", port.label)
}

/// A port chip's width at 100% (10px text, estimated wide so a chip never
/// overflows its row): padding, border, and the unwire × when it's wired.
fn port_chip_w(text: &str, wired: bool) -> f32 {
    text.chars().count() as f32 * 10.0 * 0.6 + 14.0 + if wired { 14.0 } else { 0.0 }
}

/// Gap between port chips (the canvas uses the same).
pub const PLAN_PORT_GAP: f32 = 4.0;
/// A step card grows to fit its ports up to this wide; past it they wrap.
const PLAN_STEP_MAX_W: f32 = 440.0;

/// Pack chips of `widths` into rows no wider than `room`.
fn pack_rows(widths: &[f32], room: f32) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut used = 0.0;
    for (i, w) in widths.iter().enumerate() {
        match rows.last_mut() {
            Some(row) if used + PLAN_PORT_GAP + w <= room => {
                row.push(i);
                used += PLAN_PORT_GAP + w;
            }
            _ => {
                rows.push(vec![i]);
                used = *w;
            }
        }
    }
    rows
}

/// Plan diagram metrics.
pub const PLAN_STEP_HEADER: f32 = 30.0;
pub const PLAN_STEP_PAD: f32 = 10.0;
/// The row of outcome ports at the bottom of a step card.
pub const PLAN_PORT_ROW: f32 = 28.0;
const PLAN_GAP: f32 = 72.0;
/// Room under the row for loop-back arcs and their guard chips.
pub const PLAN_BACK: f32 = 84.0;
/// Extra room per additional loop-back edge (their labels stack).
pub const PLAN_BACK_ROW: f32 = 28.0;

/// Vertical gap between stacked rows of a plan diagram.
const PLAN_ROW_GAP: f32 = 48.0;

/// Each step's (column, row) in a plan diagram. Column: the longest path
/// to it from Goal over forward edges; Done always gets the last column.
/// Row: order of appearance among the steps sharing a column.
///
/// Mid-edit, some steps may be cut off (nothing from Goal reaches them).
/// They still keep every forward edge pointing right (an edge drawn
/// right-to-left would cut back through the cards), sit as close as they
/// can to the steps they lead into, and go in rows under the rest, so the
/// plan you're editing keeps its shape.
fn plan_positions(
    graph: &crate::loops::PlanGraph,
) -> (
    std::collections::HashMap<u8, usize>,
    std::collections::HashMap<u8, usize>,
) {
    use crate::loops::StepKind;
    use std::collections::HashMap;
    let forward: Vec<(u8, u8)> = graph
        .edges
        .iter()
        .filter(|e| !e.back && e.from != e.to)
        .map(|e| (e.from, e.to))
        .collect();
    let mut column: HashMap<u8, usize> = HashMap::new();
    let start = graph.steps.iter().find(|s| s.kind == StepKind::Start);
    if let Some(start) = start {
        column.insert(start.id, 0);
    }
    // What Goal reaches (over any edge). Done always counts: it's the end
    // of the plan, wired or not.
    let mut reached: std::collections::HashSet<u8> = start.iter().map(|s| s.id).collect();
    reached.extend(
        graph
            .steps
            .iter()
            .filter(|s| s.kind == StepKind::Done)
            .map(|s| s.id),
    );
    let mut frontier: Vec<u8> = start.iter().map(|s| s.id).collect();
    while let Some(id) = frontier.pop() {
        for e in graph.edges.iter().filter(|e| e.from == id) {
            if reached.insert(e.to) {
                frontier.push(e.to);
            }
        }
    }
    // Steps nothing leads into start next to Goal; cut-off ones a column
    // further, so none sits under the entry (loop-backs rise into it from
    // below).
    for step in &graph.steps {
        if step.kind != StepKind::Start && !forward.iter().any(|(_, to)| *to == step.id) {
            column.insert(step.id, if reached.contains(&step.id) { 1 } else { 2 });
        }
    }
    // Longest path by relaxation; forward edges form a DAG, so this settles
    // within one pass per step.
    for _ in 0..graph.steps.len() {
        let mut changed = false;
        for &(from, to) in &forward {
            if let Some(&c) = column.get(&from) {
                let next = c + 1;
                if column.get(&to).is_none_or(|&t| t < next) {
                    column.insert(to, next);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    for step in &graph.steps {
        column.entry(step.id).or_insert(1);
    }
    // Cut-off steps move right, up to the column before the nearest step
    // they lead into (latest first, so a chain of them moves together).
    let mut cut_off: Vec<u8> = graph
        .steps
        .iter()
        .map(|s| s.id)
        .filter(|id| !reached.contains(id))
        .collect();
    cut_off.sort_by_key(|id| std::cmp::Reverse(column[id]));
    for id in cut_off {
        let next = forward
            .iter()
            .filter(|(from, _)| *from == id)
            .map(|(_, to)| column[to])
            .min();
        if let Some(next) = next
            && next > column[&id] + 1
        {
            column.insert(id, next - 1);
        }
    }
    let last = graph
        .steps
        .iter()
        .filter(|s| s.kind != StepKind::Done)
        .map(|s| column[&s.id])
        .max()
        .unwrap_or(0);
    for step in graph.steps.iter().filter(|s| s.kind == StepKind::Done) {
        column.insert(step.id, last + 1);
    }
    // Row: a step stays on the row of the topmost step leading into it (so
    // a branch's steps, and the Join of a Split inside it, stay on that
    // branch's row), or the next free row under it.
    // A long edge along a row keeps that row clear between its ends: a step
    // that would sit in its way moves down (repeated until nothing does).
    // Within a column, steps that only lead back (a fix that loops back to
    // its check) go last, lowest: their loop-back dips under the rows
    // without crossing a step.
    // Cut-off steps last: they go under everything else.
    let mut order: Vec<&crate::loops::PlanStep> = graph.steps.iter().collect();
    let leads_on = |id: u8| forward.iter().any(|(from, _)| *from == id);
    order.sort_by_key(|s| (!reached.contains(&s.id), column[&s.id], !leads_on(s.id)));
    let mut reserved: std::collections::HashSet<(usize, usize)> = Default::default();
    let mut row: HashMap<u8, usize> = HashMap::new();
    for _ in 0..graph.steps.len().max(1) {
        row.clear();
        let mut taken = reserved.clone();
        // The first row under the reached steps (set once they're placed).
        let mut floor: Option<usize> = None;
        for step in &order {
            let c = column[&step.id];
            let mut want = forward
                .iter()
                .filter(|(_, to)| *to == step.id)
                .filter_map(|(from, _)| row.get(from).copied())
                .min()
                .unwrap_or(0);
            if !reached.contains(&step.id) {
                let floor = *floor.get_or_insert_with(|| row.values().max().map_or(0, |r| r + 1));
                want = want.max(floor);
            }
            let r = (want..).find(|r| !taken.contains(&(c, *r))).unwrap_or(want);
            taken.insert((c, r));
            row.insert(step.id, r);
        }
        let before = reserved.len();
        for &(from, to) in &forward {
            let (a, b) = (column[&from], column[&to]);
            if b > a + 1 && row[&from] == row[&to] {
                reserved.extend((a + 1..b).map(|c| (c, row[&from])));
            }
        }
        if reserved.len() == before {
            break;
        }
    }
    (column, row)
}

fn layout_plan(cx: &mut LayoutCx, swarm: crate::model::SwarmId) -> Option<PlanFrame> {
    let s = cx.board.swarm(swarm)?;
    let graph = s.plan.graph(&s.goal);
    let line = cx.config.line_height;
    let title_of = |id: u8| {
        graph
            .steps
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.title.clone())
    };
    let mut steps: Vec<PlanStepFrame> = graph
        .steps
        .iter()
        .map(|step| {
            let base = match step.kind {
                crate::loops::StepKind::Agent => 300.0,
                _ => 220.0,
            };
            // Ports: the card widens to fit them on one row, up to a
            // limit; past it they wrap onto more rows.
            let chips: Vec<f32> = step
                .ports
                .iter()
                .map(|p| port_chip_w(&port_text(p, title_of), p.to.is_some()))
                .collect();
            let inset = 2.0 * PLAN_STEP_PAD + 2.0 * BORDER_ALLOWANCE;
            let one_row: f32 =
                chips.iter().sum::<f32>() + PLAN_PORT_GAP * chips.len().saturating_sub(1) as f32;
            let w = (one_row + inset).clamp(base, PLAN_STEP_MAX_W.max(base));
            let port_rows = pack_rows(&chips, w - inset);
            let text_w = w - inset;
            let lines: Vec<SharedString> = step
                .detail
                .iter()
                .flat_map(|d| cx.measure.wrap(d, TextStyle::Body, text_w).to_vec())
                .collect();
            let ports = port_rows.len() as f32 * PLAN_PORT_ROW;
            let h = PLAN_STEP_HEADER + lines.len() as f32 * line + 2.0 * PLAN_STEP_PAD + ports;
            PlanStepFrame {
                id: step.id,
                kind: step.kind,
                rect: Rect::new(0.0, 0.0, w, h),
                title: step.title.clone().into(),
                lines: lines.into(),
                ports: step.ports.clone().into(),
                port_rows: port_rows.into(),
                problems: step.problems.clone().into(),
            }
        })
        .collect();
    // Columns by depth along the graph (loop-backs ignored), so a straight
    // plan is one row; steps at the same depth stack in rows. Every row is
    // as tall as the tallest step, and steps center in their row and column.
    let (column, row) = plan_positions(&graph);
    let columns = column.values().copied().max().map_or(0, |c| c + 1);
    let rows = row.values().copied().max().map_or(0, |r| r + 1);
    let mut col_w = vec![0.0f32; columns];
    for step in &steps {
        let c = column[&step.id];
        col_w[c] = col_w[c].max(step.rect.w);
    }
    // A gap fits the labels of the edges crossing it (11px chips; a rough
    // per-character width is enough to keep a chip off the next card).
    let mut gap = vec![PLAN_GAP; columns];
    for edge in graph
        .edges
        .iter()
        .filter(|e| !e.back && !e.label.is_empty())
    {
        if let (Some(&a), Some(&b)) = (column.get(&edge.from), column.get(&edge.to))
            && b == a + 1
        {
            let chip = edge.label.chars().count() as f32 * 6.0 + 16.0;
            gap[a] = gap[a].max(chip + 24.0);
        }
    }
    let mut col_x = Vec::with_capacity(columns);
    let mut x = 0.0;
    for (c, w) in col_w.iter().enumerate() {
        col_x.push(x);
        x += w + gap[c];
    }
    let row_h = steps.iter().map(|s| s.rect.h).fold(0.0, f32::max);
    for step in &mut steps {
        let (c, r) = (column[&step.id], row[&step.id]);
        step.rect = Rect::new(
            col_x[c] + (col_w[c] - step.rect.w) / 2.0,
            r as f32 * (row_h + PLAN_ROW_GAP) + (row_h - step.rect.h) / 2.0,
            step.rect.w,
            step.rect.h,
        );
    }
    let w = (x - gap.last().copied().unwrap_or(PLAN_GAP)).max(0.0);
    let rows_h = rows as f32 * row_h + rows.saturating_sub(1) as f32 * PLAN_ROW_GAP;
    // A loop-back dips under the rows, unless a step sits under one of its
    // ends (it would cut through it) and both ends are in the top row: then
    // it arcs over the top.
    let mut edges = graph.edges.clone();
    for edge in edges.iter_mut().filter(|e| e.back) {
        let blocked = |id: u8| {
            column.get(&id).is_some_and(|c| {
                steps
                    .iter()
                    .any(|s| column[&s.id] == *c && row[&s.id] > row[&id])
            })
        };
        // A step stacked below the row between its ends: dipping under,
        // the arc would sweep through it.
        let between = match (column.get(&edge.from), column.get(&edge.to)) {
            (Some(&a), Some(&b)) => steps.iter().any(|s| {
                let c = column[&s.id];
                row[&s.id] > 0 && c > a.min(b) && c < a.max(b)
            }),
            _ => false,
        };
        // Over the top only works from the top row; lower down it would cut
        // through the steps above, so it stays under.
        let top_row = |id: u8| row.get(&id).is_none_or(|r| *r == 0);
        edge.over = (blocked(edge.from) || blocked(edge.to) || between)
            && top_row(edge.from)
            && top_row(edge.to);
    }
    // Each labelled loop-back gets its own label row, under or over.
    let room = |over: bool| {
        let n = edges
            .iter()
            .filter(|e| e.back && e.over == over && !e.label.is_empty())
            .count();
        let any = edges.iter().any(|e| e.back && e.over == over);
        if any {
            PLAN_BACK + PLAN_BACK_ROW * n.saturating_sub(1) as f32
        } else {
            0.0
        }
    };
    let (top, bottom) = (room(true), room(false).max(PLAN_BACK));
    for step in &mut steps {
        step.rect = step.rect.translate(0.0, top);
    }
    let grid = PlanGrid {
        cols: (0..columns)
            .map(|c| (col_x[c], col_x[c] + col_w[c]))
            .collect(),
        rows: (0..rows)
            .map(|r| {
                let y = top + r as f32 * (row_h + PLAN_ROW_GAP);
                (y, y + row_h)
            })
            .collect(),
        at: steps
            .iter()
            .map(|s| (s.id, (column[&s.id], row[&s.id])))
            .collect(),
    };
    // An edge whose curve, or label, would touch a card runs through the
    // gaps instead.
    let cards: Vec<Rect> = steps.iter().map(|s| s.rect).collect();
    let rect_of = |id: u8| steps.iter().find(|s| s.id == id).map(|s| s.rect);
    for edge in &mut edges {
        let (Some(from), Some(to)) = (rect_of(edge.from), rect_of(edge.to)) else {
            continue;
        };
        let curve = plan_edge_curve(edge, from, to, &grid);
        let others = cards.iter().filter(|c| **c != from && **c != to);
        let label = (!edge.back && !edge.label.is_empty())
            .then(|| label_rect(&edge.label, curve.label_at()));
        // A near miss counts: an edge grazing a card reads as touching it.
        edge.routed = others
            .clone()
            .any(|c| curve.passes_within(c, PLAN_EDGE_CLEARANCE))
            || label.is_some_and(|l| cards.iter().any(|c| c.intersects(&l)));
    }
    Some(PlanFrame {
        swarm,
        rect: Rect::new(0.0, 0.0, w, top + rows_h + bottom),
        steps,
        edges,
        grid,
    })
}

impl Scene {
    pub fn translate(&mut self, dx: f32, dy: f32) {
        for c in &mut self.clusters {
            c.rect = c.rect.translate(dx, dy);
        }
        for s in &mut self.sessions {
            s.rect = s.rect.translate(dx, dy);
            for n in &mut s.nodes {
                n.rect = n.rect.translate(dx, dy);
            }
        }
        for p in &mut self.plans {
            p.rect = p.rect.translate(dx, dy);
            for step in &mut p.steps {
                step.rect = step.rect.translate(dx, dy);
            }
        }
        self.bounds = self.bounds.translate(dx, dy);
    }

    fn append(&mut self, mut other: Scene) {
        self.clusters.append(&mut other.clusters);
        self.sessions.append(&mut other.sessions);
        self.plans.append(&mut other.plans);
    }
}

/// A full layout with no cache (tests; the canvas uses `layout_budgeted`).
#[cfg(test)]
pub fn layout(
    board: &Board,
    root: &Cluster,
    config: &LayoutConfig,
    measure: &mut dyn TextMeasure,
) -> Scene {
    layout_with(board, root, config, measure, None)
}

/// Each session's frame from earlier layouts, reused while the session's
/// revision (`Board::revision`) and the layout config are unchanged. One
/// branch streaming then re-lays-out its own session, not the whole board.
#[derive(Default)]
pub struct SessionCache {
    config: Option<LayoutConfig>,
    frames: std::collections::HashMap<SessionId, ((u64, u64), SessionFrame)>,
    /// Budgeted layouts so far, and the one each session was last laid out
    /// fresh in (the stalest go first when time is short).
    calls: u64,
    fresh_at: std::collections::HashMap<SessionId, u64>,
    /// Measured entries by a hash of everything that shapes them (text,
    /// kind, output shown, width…), two generations: a streaming branch
    /// re-lays-out its whole session, but only its growing entry is new;
    /// the rest (Markdown parsed and wrapped) come from here.
    entries: std::collections::HashMap<u64, EntryFrame>,
    entries_old: std::collections::HashMap<u64, EntryFrame>,
}

/// Entries kept per generation before the older one is dropped.
const ENTRY_CACHE: usize = 16_384;

impl SessionCache {
    fn entry(&mut self, key: u64) -> Option<EntryFrame> {
        if let Some(frame) = self.entries.get(&key) {
            return Some(frame.clone());
        }
        let frame = self.entries_old.remove(&key)?;
        self.keep_entry(key, frame.clone());
        Some(frame)
    }

    fn keep_entry(&mut self, key: u64, frame: EntryFrame) {
        if self.entries.len() >= ENTRY_CACHE {
            self.entries_old = std::mem::take(&mut self.entries);
        }
        self.entries.insert(key, frame);
    }
}

impl SessionCache {
    /// How many budgeted layouts ago session `id` was last laid out fresh.
    #[cfg(test)]
    pub fn staleness(&self, id: SessionId) -> Option<u64> {
        Some(self.calls - self.fresh_at.get(&id)?)
    }
}

/// How much relayout one frame may do: changed sessions in `urgent` (on
/// screen) are always laid out; others only until `until`, after which they
/// keep their previous frame and wait for the next call.
pub struct Budget {
    pub until: std::time::Instant,
    pub urgent: std::collections::HashSet<SessionId>,
}

/// [`layout_with`] within `budget`; also returns whether changed sessions
/// were left for later (call again next frame).
pub fn layout_budgeted(
    board: &Board,
    root: &Cluster,
    config: &LayoutConfig,
    measure: &mut dyn TextMeasure,
    cache: &mut SessionCache,
    budget: &Budget,
) -> (Scene, bool) {
    let mut deferred = false;
    let scene = layout_inner(
        board,
        root,
        config,
        measure,
        Some(cache),
        Some(budget),
        &mut deferred,
    );
    (scene, deferred)
}

/// `layout`, reusing unchanged sessions' frames from `cache` (the app uses
/// [`layout_budgeted`]).
#[cfg(test)]
pub fn layout_with(
    board: &Board,
    root: &Cluster,
    config: &LayoutConfig,
    measure: &mut dyn TextMeasure,
    cache: Option<&mut SessionCache>,
) -> Scene {
    layout_inner(board, root, config, measure, cache, None, &mut false)
}

fn layout_inner(
    board: &Board,
    root: &Cluster,
    config: &LayoutConfig,
    measure: &mut dyn TextMeasure,
    mut cache: Option<&mut SessionCache>,
    budget: Option<&Budget>,
    deferred: &mut bool,
) -> Scene {
    if let Some(cache) = cache.as_deref_mut() {
        if cache.config.as_ref() != Some(config) {
            cache.frames.clear();
            cache.entries.clear();
            cache.entries_old.clear();
            cache.config = Some(config.clone());
        }
        let live: std::collections::HashSet<SessionId> =
            board.sessions.iter().map(|s| s.id).collect();
        cache.frames.retain(|id, _| live.contains(id));
        cache.fresh_at.retain(|id, _| live.contains(id));
    }
    let mut cx = LayoutCx {
        board,
        config,
        measure,
        cache,
        budget,
        deferred: false,
    };
    if let (Some(b), Some(cache)) = (budget, cx.cache.as_deref_mut()) {
        cache.calls += 1;
        // Off-screen sessions that changed, stalest first, while time
        // lasts; the layout pass below reuses the rest's old frames.
        let mut stale: Vec<(u64, SessionId)> = board
            .sessions
            .iter()
            .filter(|s| !b.urgent.contains(&s.id))
            .filter(|s| {
                cache
                    .frames
                    .get(&s.id)
                    .is_some_and(|(k, _)| *k != board.revision(s.id))
            })
            .map(|s| (cache.fresh_at.get(&s.id).copied().unwrap_or(0), s.id))
            .collect();
        stale.sort_unstable();
        for (_, id) in stale {
            if std::time::Instant::now() >= b.until {
                break;
            }
            refresh_session(&mut cx, id);
        }
    }
    let scene = layout_cluster(&mut cx, root, 0, &mut Vec::new());
    *deferred = cx.deferred;
    scene
}

struct LayoutCx<'a> {
    board: &'a Board,
    config: &'a LayoutConfig,
    measure: &'a mut dyn TextMeasure,
    cache: Option<&'a mut SessionCache>,
    budget: Option<&'a Budget>,
    /// A changed session kept its old frame (over budget).
    deferred: bool,
}

/// Lay out `cluster` with its top-left at the origin.
fn layout_cluster(
    cx: &mut LayoutCx,
    cluster: &Cluster,
    depth: usize,
    path: &mut Vec<ClusterKey>,
) -> Scene {
    let config = cx.config;
    let framed = cluster.key.is_some();
    let (inset_x, inset_y) = if framed {
        let rail = match cluster.key {
            Some(ClusterKey::Swarm(Some(_))) => config.rail_row,
            _ => 0.0,
        };
        // A group inside a group (a worktree in a swarm) has a small label,
        // not a second title row; zoomed out its band holds the name.
        let header = if depth >= 2 && config.compact.is_none() {
            config.inner_cluster_header
        } else {
            config.cluster_header
        };
        (config.cluster_padding, header + rail)
    } else {
        (0.0, 0.0)
    };
    let axis = config.axis(depth);

    let mut scene = Scene::default();
    let mut cursor = 0.0f32;
    let mut cross = 0.0f32;

    let place =
        |item: Scene, w: f32, h: f32, scene: &mut Scene, cursor: &mut f32, cross: &mut f32| {
            let mut item = item;
            let (dx, dy) = match axis {
                Axis::Horizontal => (inset_x + *cursor, inset_y),
                Axis::Vertical => (inset_x, inset_y + *cursor),
            };
            item.translate(dx, dy);
            scene.append(item);
            match axis {
                Axis::Horizontal => {
                    *cursor += w + config.gap;
                    *cross = cross.max(h);
                }
                Axis::Vertical => {
                    *cursor += h + config.gap;
                    *cross = cross.max(w);
                }
            }
        };

    // A swarm being planned shows its plan instead of its sessions.
    let planned = match cluster.key {
        Some(ClusterKey::Swarm(Some(id))) if framed && config.planning == Some(id) => {
            layout_plan(cx, id)
        }
        _ => None,
    };
    let planning_this = planned.is_some();
    if let Some(plan) = planned {
        let (w, h) = (plan.rect.w, plan.rect.h);
        let item = Scene {
            bounds: plan.rect,
            plans: vec![plan],
            ..Default::default()
        };
        place(item, w, h, &mut scene, &mut cursor, &mut cross);
    }
    for child in cluster.children.iter().filter(|_| !planning_this) {
        if let Some(key) = child.key {
            path.push(key);
        }
        let sub = layout_cluster(cx, child, depth + 1, path);
        if child.key.is_some() {
            path.pop();
        }
        let (w, h) = (sub.bounds.w, sub.bounds.h);
        place(sub, w, h, &mut scene, &mut cursor, &mut cross);
    }
    for &id in cluster.sessions.iter().filter(|_| !planning_this) {
        let Some(frame) = layout_session(cx, id) else {
            continue;
        };
        let (w, h) = (frame.rect.w, frame.rect.h);
        let item = Scene {
            sessions: vec![frame],
            ..Default::default()
        };
        place(item, w, h, &mut scene, &mut cursor, &mut cross);
    }

    let main = (cursor - config.gap).max(0.0);
    let (mut content_w, mut content_h) = match axis {
        Axis::Horizontal => (main, cross),
        Axis::Vertical => (cross, main),
    };
    if framed && !planning_this && cluster.children.is_empty() && cluster.sessions.is_empty() {
        content_w = content_w.max(config.empty_cluster.0);
        content_h = content_h.max(config.empty_cluster.1);
    }
    let w = content_w + 2.0 * inset_x;
    let h = content_h + inset_y + if framed { config.cluster_padding } else { 0.0 };
    scene.bounds = Rect::new(0.0, 0.0, w, h);

    if let Some(key) = cluster.key {
        // Parent frames must paint before children.
        scene.clusters.insert(
            0,
            ClusterFrame {
                path: path.clone(),
                key,
                title: match key {
                    ClusterKey::Swarm(None) => {
                        crate::grouping::standalone_title(cx.board, cluster).into()
                    }
                    key => key.title(cx.board).into(),
                },
                subtitle: key.subtitle(cx.board).map(Into::into),
                rect: scene.bounds,
                session_count: cluster.session_count(),
            },
        );
    }
    scene
}

fn layout_session(cx: &mut LayoutCx, id: SessionId) -> Option<SessionFrame> {
    let key = cx.board.revision(id);
    if let Some((k, frame)) = cx.cache.as_deref().and_then(|c| c.frames.get(&id)) {
        if *k == key {
            return Some(frame.clone());
        }
        // Changed and off screen, and the time went to staler sessions:
        // its old frame for now (its key stays stale, so a later call
        // redoes it).
        if let Some(b) = cx.budget
            && !b.urgent.contains(&id)
        {
            cx.deferred = true;
            return Some(frame.clone());
        }
    }
    let frame = layout_session_fresh(cx, id)?;
    remember(cx, id, key, &frame);
    Some(frame)
}

/// Lay out session `id` now and cache it (the budget's pre-pass).
fn refresh_session(cx: &mut LayoutCx, id: SessionId) {
    let key = cx.board.revision(id);
    if let Some(frame) = layout_session_fresh(cx, id) {
        remember(cx, id, key, &frame);
    }
}

fn remember(cx: &mut LayoutCx, id: SessionId, key: (u64, u64), frame: &SessionFrame) {
    if let Some(cache) = cx.cache.as_deref_mut() {
        cache.frames.insert(id, (key, frame.clone()));
        cache.fresh_at.insert(id, cache.calls);
    }
}

fn layout_session_fresh(cx: &mut LayoutCx, id: SessionId) -> Option<SessionFrame> {
    let config = cx.config;
    let session = cx.board.session(id)?;
    let pad = config.card_padding;
    let frame = match &session.body {
        SessionBody::Agent(agent) => {
            let mut nodes = Vec::new();
            let top = config.agent_header();
            let (w, h) = layout_node(cx, &agent.root, pad, top, None, &mut nodes);
            // The first branch is named for the worktree it works in (the
            // Git logo, then "auth/tokens"), not a generic "main line" (kept
            // when it has none). Long names truncate where they're drawn.
            if agent.root.label == "trunk"
                && let Some(wt) = session.worktree.and_then(|w| cx.board.worktree(w))
                && let Some(root) = nodes.first_mut()
            {
                root.label = wt.branch.clone().into();
                root.worktree = true;
            }
            SessionFrame {
                id,
                rect: Rect::new(0.0, 0.0, w + 2.0 * pad, top + h + pad),
                nodes,
                cell_width: 0.0,
            }
        }
        SessionBody::Terminal(term) => {
            // Exact: the grid is cols × rows cells, plus padding and the
            // card's 1px border on each side.
            let cell_width = cx.measure.cell_width(config.terminal_font);
            let inset = 2.0 * (config.terminal_padding + 1.0);
            let w = f32::from(term.cols) * cell_width + inset;
            let h =
                f32::from(term.rows) * crate::terminal::line_height(config.terminal_font) + inset;
            // Compact: every grid takes the same room, a little more than a
            // branch for its longer caption (see COMPACT_TERMINAL_HEIGHT).
            let h = config
                .compact
                .map_or(h, |c| c * COMPACT_TERMINAL_HEIGHT / COMPACT_HEIGHT);
            SessionFrame {
                id,
                rect: Rect::new(0.0, 0.0, w, config.card_header() + h),
                nodes: Vec::new(),
                cell_width,
            }
        }
    };
    Some(frame)
}

/// Wrap every entry of `node` into exact lines.
fn measure_entries(cx: &mut LayoutCx, node: &ReasoningNode) -> Vec<EntryFrame> {
    if node.collapsed {
        return Vec::new();
    }
    let width = cx.config.entry_text_width();
    let last = node.entries.len().saturating_sub(1);
    // Older turns fold away; only what's shown is measured.
    let (start, earlier) = node.fold_point(cx.config.visible_turns);
    let (skip, fold) = match (earlier, node.history_open) {
        (0, _) => (0, None),
        (n, false) => (start, Some(Fold::Hidden(n))),
        (n, true) => (0, Some(Fold::Shown(n))),
    };
    let fold_row = fold.map(|fold| {
        let text = match fold {
            Fold::Hidden(n) => format!("▸ {n} earlier {}", if n == 1 { "turn" } else { "turns" }),
            Fold::Shown(n) => format!(
                "▾ Fold {n} earlier {}",
                if n == 1 { "turn" } else { "turns" }
            ),
        };
        EntryFrame {
            index: usize::MAX,
            branchable: false,
            kind: EntryKind::Notice,
            style: TextStyle::Body,
            lines: vec![SharedString::from(text)].into(),
            tones: vec![None].into(),
            rich: None,
            fold: Some(fold),
            images: Arc::from([]),
            output_open: None,
            queued: false,
            steered: false,
            prompt_toggle: false,
        }
    });
    let mut frames: Vec<EntryFrame> = fold_row
        .into_iter()
        .chain(
            node.entries
                .iter()
                .enumerate()
                .skip(skip)
                .flat_map(|(i, entry)| {
                    // A loop's prompt: one line, the round's own work below
                    // it; shown whole under a row that folds it again.
                    let toggle = entry.loop_prompt.then(|| {
                        let text = if node.prompt_open {
                            "▾ Hide this round's prompt"
                        } else {
                            "▸ This round's prompt"
                        };
                        EntryFrame {
                            index: i,
                            branchable: false,
                            kind: EntryKind::Notice,
                            style: TextStyle::Body,
                            lines: vec![SharedString::from(text)].into(),
                            tones: vec![None].into(),
                            rich: None,
                            fold: None,
                            images: Arc::from([]),
                            output_open: None,
                            queued: false,
                            steered: false,
                            prompt_toggle: true,
                        }
                    });
                    if entry.loop_prompt && !node.prompt_open {
                        return toggle.into_iter().collect::<Vec<_>>();
                    }
                    let live = node.status.is_live() && i == last;
                    let output_open = entry
                        .detail
                        .as_ref()
                        .filter(|d| entry.kind == EntryKind::Tool && !d.lines.is_empty())
                        .map(|_| node.tool_output_open(i));
                    let key = entry_key(i, entry, live, output_open, width);
                    if let Some(frame) = cx.cache.as_deref_mut().and_then(|c| c.entry(key)) {
                        return toggle.into_iter().chain(std::iter::once(frame)).collect();
                    }
                    let frame = measure_entry(cx, node, i, entry, live, width);
                    if let Some(cache) = cx.cache.as_deref_mut() {
                        cache.keep_entry(key, frame.clone());
                    }
                    toggle.into_iter().chain(std::iter::once(frame)).collect()
                }),
        )
        .collect();
    frames.extend(node.queued.iter().map(|text| {
        let style = EntryKind::User.text_style();
        let lines = cx.measure.wrap(text, style, width).to_vec();
        EntryFrame {
            index: usize::MAX,
            branchable: false,
            kind: EntryKind::User,
            style,
            tones: vec![None; lines.len()].into(),
            lines: lines.into(),
            rich: None,
            fold: None,
            images: Arc::from([]),
            output_open: None,
            queued: true,
            steered: false,
            prompt_toggle: false,
        }
    }));
    frames
}

/// What decides how entry `i` measures, hashed (see `SessionCache::entries`).
fn entry_key(
    i: usize,
    entry: &crate::model::Entry,
    live: bool,
    output_open: Option<bool>,
    width: f32,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    i.hash(&mut h);
    std::mem::discriminant(&entry.kind).hash(&mut h);
    entry.tool.as_ref().map(std::mem::discriminant).hash(&mut h);
    entry.text.hash(&mut h);
    entry.cursor.is_some().hash(&mut h);
    entry.steered.hash(&mut h);
    entry.images.hash(&mut h);
    live.hash(&mut h);
    output_open.hash(&mut h);
    if output_open.is_some()
        && let Some(detail) = &entry.detail
    {
        detail.more.hash(&mut h);
        for line in &detail.lines {
            line.text.hash(&mut h);
            std::mem::discriminant(&line.tone).hash(&mut h);
        }
    }
    width.to_bits().hash(&mut h);
    h.finish()
}

/// Wrap one entry into exact lines.
fn measure_entry(
    cx: &mut LayoutCx,
    node: &ReasoningNode,
    i: usize,
    entry: &crate::model::Entry,
    live: bool,
    width: f32,
) -> EntryFrame {
    let style = entry.kind.text_style();
    let mut text = match (entry.kind, entry.tool) {
        (EntryKind::Tool, Some(status)) => {
            format!("{} {}", status.glyph(), entry.text)
        }
        (EntryKind::Tool, None) => format!("$ {}", entry.text),
        _ => entry.text.clone(),
    };
    if live {
        text.push(LIVE_CURSOR);
    }
    // Agent replies in Markdown: wrapped block by block, styled runs.
    if entry.kind == EntryKind::Message && crate::markdown::looks_like_markdown(&text) {
        let blocks = crate::markdown::parse(&text);
        let rich: crate::markdown::RichLines =
            crate::markdown::layout(&blocks, &mut *cx.measure, width).into();
        let lines: Vec<SharedString> = rich.iter().map(|l| l.text().into()).collect();
        return EntryFrame {
            index: i,
            branchable: false,
            kind: entry.kind,
            style,
            tones: vec![None; lines.len()].into(),
            lines: lines.into(),
            rich: Some(rich),
            fold: None,
            images: entry.images.clone().into(),
            output_open: None,
            queued: false,
            steered: false,
            prompt_toggle: false,
        };
    }
    let head = cx.measure.wrap(&text, style, width);
    let mut lines: Vec<SharedString> = head.to_vec();
    let mut tones = vec![None; lines.len()];
    let detail = entry
        .detail
        .as_ref()
        .filter(|d| entry.kind == EntryKind::Tool && !d.lines.is_empty());
    let output_open = detail.map(|_| node.tool_output_open(i));
    // Folded output: one faint line saying how much.
    if let (Some(detail), Some(false)) = (detail, output_open) {
        let n = detail.lines.len() + detail.more;
        lines.push(SharedString::from(format!(
            "▸ {n} {}",
            if n == 1 { "line" } else { "lines" }
        )));
        tones.push(Some(crate::tool_detail::Tone::Faint));
    }
    // A tool call's output or diff, under its title, in small mono.
    if let Some(detail) = detail.filter(|_| output_open == Some(true)) {
        use crate::tool_detail::Tone;
        let more = (detail.more > 0).then(|| crate::tool_detail::DetailLine {
            tone: Tone::Faint,
            text: format!("… {} more lines", detail.more),
        });
        for line in detail.lines.iter().chain(more.as_ref()) {
            let text = if line.text.is_empty() {
                " "
            } else {
                &line.text
            };
            for piece in cx.measure.wrap(text, TextStyle::Mono, width).iter() {
                lines.push(piece.clone());
                tones.push(Some(line.tone));
            }
        }
    }
    EntryFrame {
        index: i,
        branchable: entry.kind == EntryKind::User && entry.cursor.is_some(),
        kind: entry.kind,
        style,
        lines: lines.into(),
        tones: tones.into(),
        rich: None,
        fold: None,
        images: entry.images.clone().into(),
        output_open,
        queued: false,
        steered: entry.steered,
        prompt_toggle: false,
    }
}

fn measure_permission(cx: &mut LayoutCx, node: &ReasoningNode) -> Option<PermissionFrame> {
    let request = node.permission.as_ref().filter(|_| !node.collapsed)?;
    let text = format!("Wants to: {}", request.title);
    Some(PermissionFrame {
        lines: cx
            .measure
            .wrap(&text, TextStyle::Body, cx.config.entry_text_width()),
        options: request.options.clone(),
    })
}

fn measure_question(cx: &mut LayoutCx, node: &ReasoningNode) -> Option<QuestionFrame> {
    use crate::model::{FieldKind, FormAnswer};
    let form = node.question.as_ref().filter(|_| !node.collapsed)?;
    let width = cx.config.entry_text_width();
    let fields = form
        .fields
        .iter()
        .map(|field| {
            let heading_text = match (&field.title, &field.prompt) {
                (Some(t), Some(p)) => format!("{t}: {p}"),
                (Some(t), None) => t.clone(),
                (None, Some(p)) => p.clone(),
                (None, None) => String::new(),
            };
            let option_row =
                |value: &str, label: &str, detail: Option<&String>, multi| FieldRow::Option {
                    picked: form.is_picked(&field.key, value),
                    value: value.to_string(),
                    label: label.to_string().into(),
                    detail: detail.map(|d| d.clone().into()),
                    multi,
                };
            let (heading, rows) = match &field.kind {
                FieldKind::Choice { options, multi } => (
                    heading_text,
                    options
                        .iter()
                        .map(|o| option_row(&o.value, &o.label, o.description.as_ref(), *multi))
                        .collect(),
                ),
                FieldKind::Boolean => (
                    heading_text,
                    vec![
                        option_row("true", "Yes", None, false),
                        option_row("false", "No", None, false),
                    ],
                ),
                FieldKind::Text | FieldKind::Number { .. } => {
                    let value = match form.answers.get(&field.key) {
                        Some(FormAnswer::Text(t)) => Some(t.clone().into()),
                        Some(FormAnswer::Number(n)) => Some(n.to_string().into()),
                        _ => None,
                    };
                    let label = field.title.clone().unwrap_or_else(|| "Answer".into());
                    let focused = form.typing_field().is_some_and(|f| f.key == field.key);
                    (
                        String::new(),
                        vec![FieldRow::Text {
                            label: label.into(),
                            value,
                            focused,
                            number: matches!(field.kind, FieldKind::Number { .. }),
                        }],
                    )
                }
            };
            FieldFrame {
                key: field.key.clone(),
                heading: if heading.is_empty() {
                    Arc::from([])
                } else {
                    cx.measure.wrap(&heading, TextStyle::Body, width)
                },
                rows,
            }
        })
        .collect();
    Some(QuestionFrame {
        message: cx.measure.wrap(&form.message, TextStyle::Body, width),
        url: form.url.clone().map(Into::into),
        fields,
    })
}

/// Heights of the cards attached below a node's entries.
fn card_heights(
    config: &LayoutConfig,
    permission: Option<&PermissionFrame>,
    question: Option<&QuestionFrame>,
) -> Vec<f32> {
    permission
        .map(|p| config.entry_height(p.lines.len()) + config.permission_buttons)
        .into_iter()
        .chain(question.map(|q| q.height(config)))
        .collect()
}

/// Children shown under a node; a folded node hides its subtree.
fn visible_forks(node: &ReasoningNode) -> impl Iterator<Item = &ReasoningNode> {
    node.forks.iter().filter(move |_| !node.collapsed)
}

fn node_height(
    config: &LayoutConfig,
    header: f32,
    collapsed: bool,
    entries: &[EntryFrame],
    cards: &[f32],
) -> f32 {
    if collapsed {
        return header;
    }
    // Cards render below the entries block (which keeps its own bottom
    // padding), each with a 1px border and a bottom margin of `node_padding`.
    let cards_h: f32 = cards
        .iter()
        .map(|h| h + CARD_BORDER + config.node_padding)
        .sum();
    let entries_h = entries_height(config, entries).min(config.max_entries_height);
    header + entries_h + cards_h + 2.0 * config.node_padding
}

/// Height of a branch's entries stacked with their gaps (uncapped).
fn entries_height(config: &LayoutConfig, entries: &[EntryFrame]) -> f32 {
    entries.iter().map(|e| e.height(config)).sum::<f32>()
        + config.entry_gap * entries.len().saturating_sub(1) as f32
}

/// Lays out `node` and its forks with the subtree's top-left at (x, y).
/// Returns the subtree's (width, height).
fn layout_node(
    cx: &mut LayoutCx,
    node: &ReasoningNode,
    x: f32,
    y: f32,
    parent: Option<usize>,
    out: &mut Vec<NodeFrame>,
) -> (f32, f32) {
    let config = cx.config;
    let entries = measure_entries(cx, node);
    let permission = measure_permission(cx, node);
    let question = measure_question(cx, node);
    let header = config.branch_header(parent.is_none());
    let node_h = node_height(
        config,
        header,
        node.collapsed,
        &entries,
        &card_heights(config, permission.as_ref(), question.as_ref()),
    );
    // Compact: every branch takes the same room (see COMPACT_HEIGHT).
    let node_h = config.compact.unwrap_or(node_h);

    // The node first (its x is set once its children's width is known),
    // then its children left to right from 0, shifted under it after: each
    // branch is measured once (measuring subtrees first re-measured every
    // branch once per level above it).
    let index = out.len();
    let entries_h = if node.collapsed {
        0.0
    } else {
        entries_height(config, &entries)
    };
    out.push(NodeFrame {
        id: node.id,
        rect: Rect::new(0.0, y, config.node_width, node_h),
        parent,
        label: crate::model::shown_label(&node.label).to_string().into(),
        header,
        worktree: false,
        status: node.status,
        collapsed: node.collapsed,
        preview: preview_of(node).into(),
        entries,
        permission,
        question,
        subagent: node.subagent.clone().map(Into::into),
        background: node.background.len(),
        context: node.usage.and_then(|u| u.context_fraction()),
        output_at: node.output_at,
        entries_h,
        entries_view: entries_h.min(config.max_entries_height),
    });

    let child_y = y + node_h + config.fork_gap_y;
    let (mut children_w, mut children_h, mut children) = (0.0f32, 0.0f32, 0usize);
    for fork in visible_forks(node) {
        if children > 0 {
            children_w += config.fork_gap_x;
        }
        let (w, h) = layout_node(cx, fork, children_w, child_y, Some(index), out);
        children_w += w;
        children_h = children_h.max(h);
        children += 1;
    }
    let subtree_w = config.node_width.max(children_w);
    let shift = x + (subtree_w - children_w) / 2.0;
    for frame in &mut out[index + 1..] {
        frame.rect.x += shift;
    }
    out[index].rect.x = x + (subtree_w - config.node_width) / 2.0;

    let subtree_h = if children == 0 {
        node_h
    } else {
        node_h + config.fork_gap_y + children_h
    };
    (subtree_w, subtree_h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoomed_out_captions_are_whole_words_not_wrapped_fragments() {
        use crate::model::{Entry, EntryKind, ReasoningNode, Status};
        let node =
            |entries: Vec<Entry>| ReasoningNode::new("trunk", Status::Done).with_entries(entries);
        // The last sentence of the last prose paragraph; code skipped.
        let n = node(vec![Entry::new(
            EntryKind::Message,
            "## Single-flight refresh\n\nOne **shared future** per token.\n\n```rust\nlet token = self.refresh.shared(\n).await?;\n```\n\nSee RFC 6749 for the details of refresh token rotation.",
        )]);
        assert_eq!(
            preview_of(&n),
            "See RFC 6749 for the details of refresh token rotation."
        );
        // Links read as their text.
        let n = node(vec![Entry::new(
            EntryKind::Message,
            "See [RFC 6749](https://www.ietf.org/doc/html/rfc6749).",
        )]);
        assert_eq!(preview_of(&n), "See RFC 6749.");
        // Mid-stream, an unfinished link still reads as its text.
        for partial in ["See [RFC 6749](https://data", "See [RFC 67"] {
            let n = node(vec![Entry::new(EntryKind::Message, partial)]);
            assert!(
                matches!(preview_of(&n).as_str(), "See RFC 6749" | "See RFC 67"),
                "{partial}: {}",
                preview_of(&n)
            );
        }
        // A short last sentence brings the one before it.
        let n = node(vec![Entry::new(
            EntryKind::Message,
            "Viable as a baseline. Needs a fallback anyway.",
        )]);
        assert_eq!(
            preview_of(&n),
            "Viable as a baseline. Needs a fallback anyway."
        );
        // A tool call: what it did, paths cut to file names.
        let n = node(vec![Entry::new(
            EntryKind::Tool,
            "$ read_file src/auth/session.rs (412 lines)\n…",
        )]);
        assert_eq!(preview_of(&n), "read_file session.rs (412 lines)");
        // Nothing yet but the prompt.
        let n = node(vec![Entry::new(
            EntryKind::User,
            "Tokens expire every 15m.\nMore.",
        )]);
        assert_eq!(preview_of(&n), "Tokens expire every 15m.");
        assert_eq!(crate::model::shown_label("trunk"), "main line");
        assert_eq!(crate::model::shown_label("Proposal A"), "Proposal A");
    }

    #[test]
    fn compact_layout_gives_every_branch_a_stars_room() {
        let board = mock::board();
        let clusters = build_clusters(&board, &[GroupKey::Swarm, GroupKey::Worktree]);
        let mut measure = FixedTextMeasure { advance: 7.0 };
        let full = layout_with(
            &board,
            &clusters,
            &LayoutConfig::default(),
            &mut measure,
            None,
        );
        let config = LayoutConfig {
            compact: Some(COMPACT_HEIGHT),
            ..LayoutConfig::default()
        };
        let compact = layout_with(&board, &clusters, &config, &mut measure, None);
        // Every branch and terminal takes exactly a star's room: tall
        // ones shrink to it, short ones grow to it (their caption needs it
        // at the middle band's least zoom, or it runs into the next row).
        for s in &compact.sessions {
            for n in &s.nodes {
                assert_eq!(n.rect.h, COMPACT_HEIGHT, "{:?}", n.rect);
            }
            if s.nodes.is_empty() {
                assert_eq!(
                    s.rect.h,
                    config.card_header() + COMPACT_TERMINAL_HEIGHT,
                    "{:?}",
                    s.rect
                );
            }
        }
        let tall = full
            .sessions
            .iter()
            .flat_map(|s| &s.nodes)
            .filter(|n| n.rect.h > COMPACT_HEIGHT)
            .count();
        assert!(tall > 0, "the board has tall branches to shrink");
        // Nothing else changes: same sessions, same branches, same widths.
        assert_eq!(compact.sessions.len(), full.sessions.len());
        for (c, f) in compact.sessions.iter().zip(&full.sessions) {
            assert_eq!(c.id, f.id);
            assert_eq!(c.nodes.len(), f.nodes.len());
            assert_eq!(c.rect.w, f.rect.w);
        }
    }

    #[test]
    fn first_branch_is_named_for_its_worktree() {
        let board = mock::board();
        let scene = layout(
            &board,
            &build_clusters(&board, &[GroupKey::Swarm, GroupKey::Worktree]),
            &LayoutConfig::default(),
            &mut FixedTextMeasure { advance: 6.5 },
        );
        let root_of = |title: &str| {
            let s = board.sessions.iter().find(|s| s.title == title).unwrap();
            let f = scene.sessions.iter().find(|f| f.id == s.id).unwrap();
            f.nodes[0].label.to_string()
        };
        assert_eq!(root_of("Design token refresh"), "auth/tokens");
        // Later branches keep their own names.
        let s = board
            .sessions
            .iter()
            .find(|s| s.title == "Design token refresh")
            .unwrap();
        let f = scene.sessions.iter().find(|f| f.id == s.id).unwrap();
        assert!(f.nodes[0].worktree);
        assert!(f.nodes[1..].iter().all(|n| !n.worktree));
    }
    use crate::grouping::{GroupKey, build_clusters};
    use crate::mock;
    use crate::text::FixedTextMeasure;

    fn scene(levels: &[GroupKey]) -> Scene {
        let board = mock::board();
        layout(
            &board,
            &build_clusters(&board, levels),
            &LayoutConfig::default(),
            &mut FixedTextMeasure { advance: 6.5 },
        )
    }

    /// Counts the text a layout wraps.
    struct Counting {
        inner: FixedTextMeasure,
        wraps: usize,
    }

    impl TextMeasure for Counting {
        fn cell_width(&mut self, font_size: f32) -> f32 {
            self.inner.cell_width(font_size)
        }
        fn wrap(&mut self, text: &str, style: TextStyle, width: f32) -> Arc<[SharedString]> {
            self.wraps += 1;
            self.inner.wrap(text, style, width)
        }
    }

    #[test]
    fn streaming_re_measures_only_the_growing_entry() {
        let mut board = mock::board();
        let levels = [GroupKey::Swarm, GroupKey::Worktree];
        let config = LayoutConfig::default();
        let mut cache = SessionCache::default();
        let mut m = Counting {
            inner: FixedTextMeasure { advance: 6.5 },
            wraps: 0,
        };
        let clusters = build_clusters(&board, &levels);
        layout_with(&board, &clusters, &config, &mut m, Some(&mut cache));
        let id = board.sessions[0].id;
        let target = board.target_at(id, &[]).expect("a branch");
        let entries = board.node(&target).map_or(0, |n| n.entries.len());
        assert!(entries > 1, "needs earlier entries to reuse");
        board.apply(crate::model::AgentUpdate::AppendText {
            target: target.clone(),
            text: " streamed on".into(),
        });
        m.wraps = 0;
        let cached = layout_with(&board, &clusters, &config, &mut m, Some(&mut cache));
        // The growing entry (plain text: one wrap); the others come from
        // the cache.
        assert!(m.wraps <= 1, "{} wraps", m.wraps);
        let fresh = layout(
            &board,
            &clusters,
            &config,
            &mut FixedTextMeasure { advance: 6.5 },
        );
        let lines = |scene: &Scene| -> Vec<Vec<SharedString>> {
            scene
                .sessions
                .iter()
                .find(|s| s.id == id)
                .into_iter()
                .flat_map(|s| s.nodes.iter())
                .flat_map(|n| n.entries.iter().map(|e| e.lines.to_vec()))
                .collect()
        };
        assert_eq!(lines(&cached), lines(&fresh));
        assert!(
            lines(&cached).concat().concat().contains("streamed on"),
            "the new text is there"
        );
    }

    #[test]
    fn streaming_one_branch_re_lays_out_only_its_session() {
        let mut board = mock::board();
        let levels = [GroupKey::Swarm, GroupKey::Worktree];
        let config = LayoutConfig::default();
        let mut cache = SessionCache::default();
        let mut m = Counting {
            inner: FixedTextMeasure { advance: 6.5 },
            wraps: 0,
        };
        layout_with(
            &board,
            &build_clusters(&board, &levels),
            &config,
            &mut m,
            Some(&mut cache),
        );
        let full = m.wraps;
        assert!(full > 0);

        // One branch streams a chunk.
        let target = board
            .target_at(board.sessions[0].id, &[])
            .expect("a branch");
        board.apply(crate::model::AgentUpdate::AppendText {
            target: target.clone(),
            text: " and a little more".into(),
        });
        m.wraps = 0;
        let cached = layout_with(
            &board,
            &build_clusters(&board, &levels),
            &config,
            &mut m,
            Some(&mut cache),
        );
        assert!(
            m.wraps < full,
            "only the changed session is re-measured ({} of {full})",
            m.wraps
        );

        // And the result is exactly what a full layout gives.
        let fresh = layout(
            &board,
            &build_clusters(&board, &levels),
            &config,
            &mut FixedTextMeasure { advance: 6.5 },
        );
        assert_eq!(cached.sessions.len(), fresh.sessions.len());
        for (a, b) in cached.sessions.iter().zip(&fresh.sessions) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.rect, b.rect);
            assert_eq!(a.nodes.len(), b.nodes.len());
            for (x, y) in a.nodes.iter().zip(&b.nodes) {
                assert_eq!(x.rect, y.rect);
                assert_eq!(x.entries.len(), y.entries.len());
                for (ex, ey) in x.entries.iter().zip(&y.entries) {
                    assert_eq!(ex.lines, ey.lines);
                }
            }
        }
        // A config change starts over.
        let wider = LayoutConfig {
            node_width: 360.0,
            ..LayoutConfig::default()
        };
        m.wraps = 0;
        layout_with(
            &board,
            &build_clusters(&board, &levels),
            &wider,
            &mut m,
            Some(&mut cache),
        );
        assert!(m.wraps >= full, "new config re-measures everything");
    }

    #[test]
    fn node_height_matches_measured_lines() {
        let config = LayoutConfig::default();
        let s = scene(&[]);
        for session in &s.sessions {
            for node in session.nodes.iter().filter(|n| !n.collapsed) {
                let lines: usize = node.entries.iter().map(|e| e.lines.len()).sum();
                let entries = lines as f32 * config.line_height
                    + node.entries.len() as f32 * 2.0 * config.entry_padding
                    + config.entry_gap * node.entries.len().saturating_sub(1) as f32;
                assert!((node.entries_h - entries).abs() < 1e-3);
                let expected = node.header
                    + 2.0 * config.node_padding
                    + entries.min(config.max_entries_height);
                assert!((node.rect.h - expected).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn question_cards_add_their_measured_height() {
        use crate::model::{FieldKind, FormField, FormOption, QuestionForm, SessionBody};
        let config = LayoutConfig::default();
        let lay = |board: &Board| {
            layout(
                board,
                &build_clusters(board, &[]),
                &config,
                &mut FixedTextMeasure { advance: 6.5 },
            )
        };
        let mut board = mock::board();
        let session = board
            .sessions
            .iter()
            .find(|s| matches!(s.body, SessionBody::Agent(_)))
            .unwrap()
            .id;
        let target = board.root_target(session).unwrap();
        let height = |scene: &Scene| {
            let s = scene.sessions.iter().find(|s| s.id == session).unwrap();
            let n = s.nodes.iter().find(|n| n.id == target.node).unwrap();
            (n.rect.h, n.question.clone())
        };
        let (before, none) = height(&lay(&board));
        assert!(none.is_none());

        let option = |v: &str| FormOption {
            value: v.into(),
            label: v.into(),
            description: None,
        };
        board.apply(crate::model::AgentUpdate::QuestionAsked {
            target: target.clone(),
            form: QuestionForm {
                message:
                    "A long enough question that it has to wrap onto a second line in the card"
                        .into(),
                fields: vec![
                    FormField {
                        key: "q".into(),
                        title: Some("Pick".into()),
                        prompt: None,
                        kind: FieldKind::Choice {
                            options: vec![option("a"), option("b"), option("c")],
                            multi: false,
                        },
                        required: false,
                    },
                    FormField {
                        key: "t".into(),
                        title: Some("Other".into()),
                        prompt: None,
                        kind: FieldKind::Text,
                        required: false,
                    },
                ],
                answers: Default::default(),
                url: None,
                focus: None,
            },
        });
        let (after, frame) = height(&lay(&board));
        let frame = frame.unwrap();
        assert!(frame.message.len() >= 2, "message wraps exactly");
        assert_eq!(frame.fields[0].rows.len(), 3);
        assert_eq!(
            frame.fields[1].heading.len(),
            0,
            "text fields label their row"
        );
        let expected = frame.height(&config) + CARD_BORDER + config.node_padding;
        assert!(
            (after - before - expected).abs() < 1e-3,
            "{after} - {before} != {expected}"
        );
    }

    #[test]
    fn empty_swarms_get_a_cluster_with_room_for_their_rail() {
        let mut board = mock::board();
        let id = board.create_swarm("fresh");
        let config = LayoutConfig::default();
        let scene = layout(
            &board,
            &build_clusters(&board, &[GroupKey::Swarm, GroupKey::Worktree]),
            &config,
            &mut FixedTextMeasure { advance: 6.5 },
        );
        let frame = scene
            .clusters
            .iter()
            .find(|c| c.key == ClusterKey::Swarm(Some(id)))
            .expect("empty swarm is drawn");
        assert_eq!(frame.session_count, 0);
        assert!(frame.rect.w >= config.empty_cluster.0);
        let min_h = config.cluster_header + config.rail_row + config.empty_cluster.1;
        assert!(frame.rect.h >= min_h, "{} < {min_h}", frame.rect.h);
        // It doesn't overlap the other clusters.
        for other in scene
            .clusters
            .iter()
            .filter(|c| c.path.len() == frame.path.len() && c.key != frame.key)
        {
            assert!(!other.rect.intersects(&frame.rect));
        }
    }

    #[test]
    fn planning_a_swarm_swaps_its_sessions_for_the_plan() {
        let board = mock::board();
        // auth-rewrite has the default (straight) plan.
        let swarm = board.swarms[0].id;
        let config = LayoutConfig {
            planning: Some(swarm),
            ..Default::default()
        };
        let levels = [GroupKey::Swarm, GroupKey::Worktree];
        let scene = layout(
            &board,
            &build_clusters(&board, &levels),
            &config,
            &mut FixedTextMeasure { advance: 6.5 },
        );
        assert_eq!(scene.plans.len(), 1);
        let plan = &scene.plans[0];
        assert_eq!(plan.steps.len(), 3);
        // Steps run left to right without overlapping, inside the swarm's frame.
        for pair in plan.steps.windows(2) {
            assert!(pair[0].rect.x + pair[0].rect.w < pair[1].rect.x);
        }
        let frame = scene
            .clusters
            .iter()
            .find(|c| c.key == ClusterKey::Swarm(Some(swarm)))
            .unwrap();
        assert!(frame.rect.contains_point(plan.rect.x, plan.rect.y));
        assert!(
            frame
                .rect
                .contains_point(plan.rect.x + plan.rect.w, plan.rect.y + plan.rect.h)
        );
        // The swarm's sessions are hidden; the others are still there.
        for s in &scene.sessions {
            assert_ne!(board.session(s.id).unwrap().swarm, Some(swarm));
        }
        assert!(!scene.sessions.is_empty());
    }

    #[test]
    fn every_session_is_placed_inside_its_clusters() {
        let s = scene(&[GroupKey::Swarm, GroupKey::Worktree]);
        assert_eq!(s.sessions.len(), mock::board().sessions.len());
        for session in &s.sessions {
            let containing = s
                .clusters
                .iter()
                .filter(|c| c.rect.union(session.rect) == c.rect)
                .count();
            assert_eq!(
                containing, 2,
                "session {} should be nested in swarm + worktree",
                session.id
            );
        }
    }

    #[test]
    fn sessions_do_not_overlap() {
        let s = scene(&[GroupKey::Swarm, GroupKey::Worktree]);
        for (i, a) in s.sessions.iter().enumerate() {
            for b in &s.sessions[i + 1..] {
                assert!(!a.rect.intersects(&b.rect), "{} overlaps {}", a.id, b.id);
            }
        }
    }

    #[test]
    fn collapsed_branches_fold_to_a_header_and_hide_children() {
        let mut board = mock::board();
        let force_relogin = board.target_at(SessionId(2), &[1]).unwrap();
        let backfill = board.target_at(SessionId(2), &[0]).unwrap();
        let backfill_children: Vec<_> = [&[0usize, 0][..], &[0, 1]]
            .iter()
            .map(|p| board.target_at(SessionId(2), p).unwrap().node)
            .collect();
        board.choose_branch(&force_relogin);
        let config = LayoutConfig::default();
        let s = layout(
            &board,
            &build_clusters(&board, &[]),
            &config,
            &mut FixedTextMeasure { advance: 6.5 },
        );
        let frame = s.sessions.iter().find(|f| f.id == SessionId(2)).unwrap();
        let folded = frame.nodes.iter().find(|n| n.id == backfill.node).unwrap();
        assert!(folded.collapsed);
        assert_eq!(folded.rect.h, config.node_header);
        // "Online backfill"'s own forks are hidden.
        assert!(
            frame
                .nodes
                .iter()
                .all(|n| !backfill_children.contains(&n.id))
        );
    }

    #[test]
    fn thumbnails_add_a_row_to_the_entry() {
        let config = LayoutConfig::default();
        let mut frame = EntryFrame {
            index: 0,
            branchable: false,
            kind: EntryKind::User,
            style: TextStyle::Body,
            lines: vec![SharedString::from("look")].into(),
            tones: vec![None].into(),
            rich: None,
            fold: None,
            output_open: None,
            images: Arc::from([]),
            queued: false,
            steered: false,
            prompt_toggle: false,
        };
        let plain = frame.height(&config);
        frame.images = vec![std::path::PathBuf::from("/a.png")].into();
        assert_eq!(
            frame.height(&config),
            plain + config.thumbnail + config.entry_padding
        );
    }

    #[test]
    fn earlier_tool_output_folds_to_a_line_count() {
        use crate::model::{AgentUpdate, Board, Placement, Status, ToolStatus};
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "u0", "m");
        board.apply(AgentUpdate::ToolCall {
            target: t.clone(),
            id: "a".into(),
            title: Some("ls".into()),
            status: Some(ToolStatus::Done),
            detail: crate::tool_detail::ToolDetail::from_content(&serde_json::json!([{
                "type": "content", "content": {"type": "text", "text": "a\nb\nc"}
            }])),
        });
        let tool = |board: &Board| {
            let s = layout(
                board,
                &build_clusters(board, &[]),
                &LayoutConfig::default(),
                &mut FixedTextMeasure { advance: 6.5 },
            );
            let frame = s.sessions.iter().find(|f| f.id == t.session).unwrap();
            frame.nodes[0].entries[1].clone()
        };
        // Latest turn: title + three output lines.
        let open = tool(&board);
        assert_eq!(open.output_open, Some(true));
        assert_eq!(open.lines.len(), 4);
        // A turn later: title + "▸ 3 lines".
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
        board.send(&t, "u1");
        let folded = tool(&board);
        assert_eq!(folded.output_open, Some(false));
        assert_eq!(folded.lines.len(), 2);
        assert_eq!(folded.lines[1].as_ref(), "▸ 3 lines");
    }

    #[test]
    fn older_turns_fold_into_one_row() {
        use crate::model::{AgentUpdate, Board, Placement, Status};
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "turn 0", "m");
        let reply = |board: &mut Board, i: usize| {
            board.apply(AgentUpdate::Chunk {
                target: t.clone(),
                kind: EntryKind::Message,
                id: Some(format!("m{i}")),
                text: format!("reply {i}"),
            });
            board.apply(AgentUpdate::SetStatus {
                target: t.clone(),
                status: Status::Waiting,
            });
        };
        reply(&mut board, 0);
        for i in 1..6 {
            board.send(&t, &format!("turn {i}"));
            reply(&mut board, i);
        }
        let entries = |board: &Board, config: &LayoutConfig| {
            let s = layout(
                board,
                &build_clusters(board, &[]),
                config,
                &mut FixedTextMeasure { advance: 6.5 },
            );
            let frame = s.sessions.iter().find(|f| f.id == t.session).unwrap();
            frame.nodes[0].entries.clone()
        };
        let config = LayoutConfig::default();
        // Six turns, three shown: a fold row, then turns 3–5.
        let shown = entries(&board, &config);
        assert_eq!(shown[0].fold, Some(Fold::Hidden(3)));
        assert_eq!(shown[0].lines[0].as_ref(), "▸ 3 earlier turns");
        assert_eq!(shown[1].lines[0].as_ref(), "turn 3");
        assert_eq!(shown.len(), 1 + 6);
        // Kept entries keep their real index (copy/branch act on them).
        assert_eq!(shown[1].index, 6);
        // Opened: everything, with a row to fold it again.
        board.toggle_history(&t);
        let all = entries(&board, &config);
        assert_eq!(all[0].fold, Some(Fold::Shown(3)));
        assert_eq!(all.len(), 1 + 12);
        // "All" never folds.
        let config = LayoutConfig {
            visible_turns: 0,
            ..LayoutConfig::default()
        };
        board.toggle_history(&t);
        assert!(entries(&board, &config).iter().all(|e| e.fold.is_none()));
    }

    #[test]
    fn long_output_scrolls_inside_a_capped_box() {
        use crate::model::{AgentUpdate, Board, Placement};
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "go", "m");
        let config = LayoutConfig::default();
        let frame = |board: &Board| {
            let s = layout(
                board,
                &build_clusters(board, &[]),
                &config,
                &mut FixedTextMeasure { advance: 6.5 },
            );
            let f = s.sessions.iter().find(|f| f.id == t.session).unwrap();
            f.nodes[0].clone()
        };
        let short = frame(&board);
        assert_eq!(short.scroll_range(), 0.0);
        board.apply(AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Message,
            id: Some("m".into()),
            text: "line\n\n".repeat(200),
        });
        let long = frame(&board);
        assert_eq!(long.entries_view, config.max_entries_height);
        assert!(long.scroll_range() > 1000.0);
        let cap = long.header + 2.0 * config.node_padding + config.max_entries_height;
        assert!((long.rect.h - cap).abs() < 1e-3, "the box stops growing");
    }

    #[test]
    fn forks_spread_side_by_side_under_a_centered_parent() {
        let s = scene(&[]);
        let mut checked = 0;
        for session in &s.sessions {
            let nodes = &session.nodes;
            for (i, a) in nodes.iter().enumerate() {
                for b in &nodes[i + 1..] {
                    assert!(
                        !a.rect.intersects(&b.rect),
                        "{:?} overlaps {:?}",
                        a.id,
                        b.id
                    );
                }
                let kids: Vec<_> = nodes.iter().filter(|n| n.parent == Some(i)).collect();
                let leaves = kids.iter().all(|k| {
                    !nodes
                        .iter()
                        .any(|n| n.parent.is_some_and(|p| nodes[p].id == k.id))
                });
                if kids.is_empty() || !leaves {
                    continue;
                }
                let left = kids.iter().map(|k| k.rect.x).fold(f32::MAX, f32::min);
                let right = kids.iter().map(|k| k.rect.right()).fold(f32::MIN, f32::max);
                let center = a.rect.x + a.rect.w / 2.0;
                assert!(
                    (center - (left + right) / 2.0).abs() < 0.01,
                    "parent off center"
                );
                checked += 1;
            }
        }
        assert!(checked > 0, "mock has forks");
    }

    #[test]
    fn forks_sit_below_parent_and_inside_card() {
        let s = scene(&[]);
        let forked = s
            .sessions
            .iter()
            .find(|f| f.nodes.iter().any(|n| n.parent.is_some()))
            .expect("mock has a forked session");
        for node in &forked.nodes {
            assert_eq!(forked.rect.union(node.rect), forked.rect);
            if let Some(p) = node.parent {
                assert!(node.rect.y > forked.nodes[p].rect.bottom());
            }
        }
    }

    #[test]
    fn a_branching_plan_lays_out_without_overlaps() {
        // The demo's perf-sweep loop branches after its check.
        let board = mock::board();
        let swarm = board.swarms[1].id;
        let config = LayoutConfig {
            planning: Some(swarm),
            ..Default::default()
        };
        let scene = layout(
            &board,
            &build_clusters(&board, &[GroupKey::Swarm, GroupKey::Worktree]),
            &config,
            &mut FixedTextMeasure { advance: 6.5 },
        );
        let plan = &scene.plans[0];
        assert_eq!(plan.steps.len(), 8, "Goal, six steps, Done");
        for (i, a) in plan.steps.iter().enumerate() {
            for b in &plan.steps[i + 1..] {
                let apart = a.rect.right() <= b.rect.x
                    || b.rect.right() <= a.rect.x
                    || a.rect.bottom() <= b.rect.y
                    || b.rect.bottom() <= a.rect.y;
                assert!(apart, "{} overlaps {}", a.title, b.title);
            }
            assert!(a.rect.bottom() <= plan.rect.y + plan.rect.h);
        }
        // Review and Optimize share a column, one above the other.
        let rect = |title: &str| plan.steps.iter().find(|s| s.title == title).unwrap().rect;
        assert_eq!(
            rect("Review").x + rect("Review").w / 2.0,
            rect("Optimize").x + rect("Optimize").w / 2.0
        );
        assert!(rect("Optimize").y > rect("Review").bottom());
    }

    #[test]
    fn plan_diagrams_put_steps_in_columns_by_depth() {
        use crate::loops::{PlanEdge, PlanGraph, PlanStep, StepKind};
        let step = |id: u8, kind| PlanStep {
            id,
            kind,
            title: String::new(),
            detail: Vec::new(),
            ports: Vec::new(),
            problems: Vec::new(),
        };
        let edge = |from: u8, to: u8, back: bool| PlanEdge {
            from,
            to,
            label: String::new(),
            back,
            over: false,
            routed: false,
        };
        // Goal → Work → Check; the check passes to Review and fails to Fix
        // (both one deeper, so they stack); Fix loops back to the check;
        // Review → Done. A straight plan would be one row.
        let graph = PlanGraph {
            steps: vec![
                step(0, StepKind::Start),
                step(1, StepKind::Agent),
                step(2, StepKind::Check),
                step(3, StepKind::Judge),
                step(4, StepKind::Agent),
                step(255, StepKind::Done),
            ],
            edges: vec![
                edge(0, 1, false),
                edge(1, 2, false),
                edge(2, 3, false),
                edge(2, 4, false),
                edge(4, 2, true),
                edge(3, 255, false),
                edge(1, 1, true),
            ],
        };
        let (column, row) = plan_positions(&graph);
        let at = |id: u8| (column[&id], row[&id]);
        assert_eq!(at(0), (0, 0));
        assert_eq!(at(1), (1, 0));
        assert_eq!(at(2), (2, 0));
        assert_eq!(at(3), (3, 0));
        assert_eq!(at(4), (3, 1), "Fix stacks under Review");
        assert_eq!(at(255), (4, 0), "Done is last");

        // A Split whose second branch splits again: the inner Join stays on
        // that branch's row, so the first branch's edge to the outer Join
        // doesn't run through it (ids in plan order, inner Join last).
        let graph = PlanGraph {
            steps: vec![
                step(0, StepKind::Start),
                step(1, StepKind::Split),
                step(2, StepKind::Agent),
                step(3, StepKind::Judge),
                step(4, StepKind::Split),
                step(5, StepKind::Agent),
                step(6, StepKind::Agent),
                step(8, StepKind::Join),
                step(7, StepKind::Join),
                step(255, StepKind::Done),
            ],
            edges: vec![
                edge(0, 1, false),
                edge(1, 2, false),
                edge(1, 4, false),
                edge(2, 3, false),
                edge(3, 8, false),
                edge(4, 5, false),
                edge(4, 6, false),
                edge(5, 7, false),
                edge(6, 7, false),
                edge(7, 8, false),
                edge(8, 255, false),
            ],
        };
        let (column, row) = plan_positions(&graph);
        let at = |id: u8| (column[&id], row[&id]);
        assert_eq!(at(3), (3, 0), "the first branch's judge");
        assert_eq!(at(7), (4, 1), "the inner Join, on its branch's row");
        assert_eq!(at(8), (5, 0));

        // Check passes on to Review and fails to Fix (which loops back) or,
        // after its retries, Decide: Fix and Decide share a column, and the
        // Check → Review edge runs along the row, so neither sits on it.
        let graph = PlanGraph {
            steps: vec![
                step(0, StepKind::Start),
                step(1, StepKind::Check),
                step(2, StepKind::Agent),
                step(3, StepKind::Human),
                step(4, StepKind::Judge),
                step(255, StepKind::Done),
            ],
            edges: vec![
                edge(0, 1, false),
                edge(1, 4, false),
                edge(1, 2, false),
                edge(2, 1, true),
                edge(1, 3, false),
                edge(3, 4, false),
                edge(4, 255, false),
            ],
        };
        let (column, row) = plan_positions(&graph);
        let at = |id: u8| (column[&id], row[&id]);
        assert_eq!(at(1), (1, 0));
        assert_eq!(at(4), (3, 0), "Review on the main row");
        assert_ne!(row[&2], 0, "Fix out of the Check → Review edge's way");
        assert_ne!(row[&3], 0);
        assert!(
            row[&2] > row[&3],
            "Fix only loops back: below Decide, so its loop-back crosses nothing"
        );
    }

    #[test]
    fn cut_off_steps_keep_edges_pointing_right_and_sit_under_the_plan() {
        use crate::loops::{PlanEdge, PlanGraph, PlanStep, StepKind};
        let step = |id: u8, kind| PlanStep {
            id,
            kind,
            title: String::new(),
            detail: Vec::new(),
            ports: Vec::new(),
            problems: Vec::new(),
        };
        let edge = |from: u8, to: u8, back: bool| PlanEdge {
            from,
            to,
            label: String::new(),
            back,
            over: false,
            routed: false,
        };
        // Goal → Work, Work unwired mid-edit; Check → Review → Done and Fix
        // → Check (a loop-back) are cut off from Goal, and so is a stray
        // Note that leads into Review.
        let graph = PlanGraph {
            steps: vec![
                step(0, StepKind::Start),
                step(1, StepKind::Agent),
                step(2, StepKind::Check),
                step(3, StepKind::Judge),
                step(4, StepKind::Agent),
                step(5, StepKind::Agent),
                step(255, StepKind::Done),
            ],
            edges: vec![
                edge(0, 1, false),
                edge(2, 3, false),
                edge(2, 4, false),
                edge(4, 2, true),
                edge(3, 255, false),
                edge(5, 3, false),
            ],
        };
        let (column, row) = plan_positions(&graph);
        for e in graph.edges.iter().filter(|e| !e.back) {
            assert!(
                column[&e.to] > column[&e.from],
                "{} → {} must point right: {column:?}",
                e.from,
                e.to
            );
        }
        let mut cells = std::collections::HashSet::new();
        for s in &graph.steps {
            assert!(
                cells.insert((column[&s.id], row[&s.id])),
                "two steps share a cell"
            );
        }
        assert_eq!((column[&1], row[&1]), (1, 0), "Work stays where it was");
        assert_eq!(row[&255], 0, "Done stays on the main row");
        for id in [2, 3, 4, 5] {
            assert!(row[&id] > 0, "cut-off step {id} sits under the plan");
        }
        assert_eq!(
            column[&5] + 1,
            column[&3],
            "the stray sits right before Review"
        );
    }

    /// The built-ins, and a plan with parallel branches, a capped retry
    /// and a question.
    fn sample_plans() -> Vec<(String, crate::loops::LoopPlan)> {
        let mut plans: Vec<(String, crate::loops::LoopPlan)> = crate::loop_library::built_ins()
            .into_iter()
            .map(|e| (e.name, e.plan))
            .collect();
        let example = serde_json::json!({"steps": [
            {"id": "spec", "kind": "agent", "prompt": "spec"},
            {"id": "split", "kind": "split", "lanes": ["code", "tests"],
             "exits": {"code": "implement", "tests": "write-tests"}},
            {"id": "implement", "kind": "agent", "prompt": "x", "exits": {"pass": "join"}},
            {"id": "write-tests", "kind": "agent", "prompt": "x", "exits": {"pass": "join"}},
            {"id": "join", "kind": "join", "exits": {"pass": "check", "fail": "spec"}},
            {"id": "check", "kind": "check", "command": "make test",
             "exits": {"pass": "merge", "fail": {"to": "fix", "max": 1, "then": "decide"}}},
            {"id": "fix", "kind": "agent", "prompt": "x", "exits": {"pass": "check"}},
            {"id": "decide", "kind": "human", "prompt": "go on?",
             "exits": {"pass": "merge", "fail": "done"}},
            {"id": "merge", "kind": "merge", "exits": {"pass": "done", "fail": "done"}}
        ]});
        plans.push((
            "example".into(),
            crate::loop_library::from_json(&example, &Default::default()).unwrap(),
        ));
        // Implement, two branches, Join and Review, both failing back to
        // Implement.
        let review = serde_json::json!({"steps": [
            {"id": "implement", "kind": "agent", "prompt": "x"},
            {"id": "split", "kind": "split", "lanes": ["branch 1", "branch 2"],
             "exits": {"branch 1": "join", "branch 2": "join"}},
            {"id": "join", "kind": "join", "exits": {"pass": "review", "fail": "implement"}},
            {"id": "review", "kind": "judge", "exits": {"pass": "done", "fail": "implement"}}
        ]});
        plans.push((
            "parallel review".into(),
            crate::loop_library::from_json(&review, &Default::default()).unwrap(),
        ));
        plans
    }

    /// Each sample plan as is, and with each of its ports unwired in turn
    /// (what the diagram shows mid-edit).
    fn sample_plans_and_edits() -> Vec<(String, crate::loops::LoopPlan)> {
        use crate::loops::{LoopChange, StepChange};
        let mut out = Vec::new();
        for (name, plan) in sample_plans() {
            for step in &plan.steps {
                for exit in &step.exits {
                    let mut edited = plan.clone();
                    edited.apply(&LoopChange::Step(
                        step.id,
                        StepChange::Unwire(exit.outcome.clone()),
                    ));
                    out.push((
                        format!("{name}, {:?} unwired on {}", exit.outcome, step.title),
                        edited,
                    ));
                }
            }
            out.push((name, plan));
        }
        out
    }

    #[test]
    fn plan_edges_and_labels_never_touch_a_card() {
        let mut routed = 0;
        let mut checked = 0;
        for (name, plan) in sample_plans_and_edits() {
            let mut board = Board::default();
            let swarm = board.create_swarm("s");
            let s = board.swarm_mut(swarm).unwrap();
            s.goal = "ship it".into();
            s.plan = plan;
            let config = LayoutConfig {
                planning: Some(swarm),
                ..Default::default()
            };
            let scene = layout(
                &board,
                &build_clusters(&board, &[GroupKey::Swarm, GroupKey::Worktree]),
                &config,
                &mut FixedTextMeasure { advance: 6.5 },
            );
            let frame = &scene.plans[0];
            let cards: Vec<Rect> = frame.steps.iter().map(|s| s.rect).collect();
            let rect = |id: u8| frame.steps.iter().find(|s| s.id == id).unwrap().rect;
            for edge in &frame.edges {
                let (from, to) = (rect(edge.from), rect(edge.to));
                let shape = plan_edge_shape(
                    edge,
                    from,
                    to,
                    &frame.grid,
                    (frame.rect.x, frame.rect.y),
                    &cards,
                );
                let title = |id: u8| {
                    frame
                        .steps
                        .iter()
                        .find(|s| s.id == id)
                        .map_or(String::new(), |s| s.title.to_string())
                };
                for card in frame
                    .steps
                    .iter()
                    .filter(|c| c.rect != from && c.rect != to)
                {
                    // Not through it, nor brushing past.
                    assert!(
                        !shape.passes_within(&card.rect, 4.0),
                        "{name}: {} → {} runs through {}",
                        title(edge.from),
                        title(edge.to),
                        card.title
                    );
                }
                if !edge.back && !edge.label.is_empty() {
                    let label = label_rect(&edge.label, shape.label_at());
                    for card in &frame.steps {
                        assert!(
                            !card.rect.intersects(&label),
                            "{name}: the “{}” label sits on {}",
                            edge.label,
                            card.title
                        );
                    }
                }
                routed += usize::from(edge.routed);
                checked += 1;
            }
        }
        assert!(checked > 100, "{checked}");
        assert!(routed > 0, "some edit needs a route");
    }

    #[test]
    fn unwiring_any_port_of_a_template_keeps_the_diagram_readable() {
        use crate::loops::{LoopChange, StepChange};
        let plans = sample_plans();
        let mut checked = 0;
        for (name, plan) in &plans {
            for step in &plan.steps {
                for exit in &step.exits {
                    let mut plan = plan.clone();
                    plan.apply(&LoopChange::Step(
                        step.id,
                        StepChange::Unwire(exit.outcome.clone()),
                    ));
                    let graph = plan.graph("goal");
                    let (column, row) = plan_positions(&graph);
                    for e in graph.edges.iter().filter(|e| !e.back && e.from != e.to) {
                        assert!(
                            column[&e.to] > column[&e.from],
                            "{}: unwiring {:?} on {}: {} → {} points left",
                            name,
                            exit.outcome,
                            step.title,
                            e.from,
                            e.to
                        );
                    }
                    let mut cells = std::collections::HashSet::new();
                    for s in &graph.steps {
                        assert!(cells.insert((column[&s.id], row[&s.id])));
                    }
                    // The entry stays first, on the main row, alone in its
                    // column.
                    let entry = plan.entry().unwrap().0;
                    assert!(
                        graph
                            .steps
                            .iter()
                            .all(|s| s.id == entry || column[&s.id] != 1)
                    );
                    assert_eq!(
                        (column[&entry], row[&entry]),
                        (1, 0),
                        "{name}: unwiring {:?} on {}",
                        exit.outcome,
                        step.title
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 20, "{checked}");
    }
}
