//! The infinite canvas: a pannable, zoomable, animated view over the board.
//!
//! gpui has no transform on element subtrees, so the camera is applied by hand:
//! every frame/card/node is placed absolutely at `(world - camera) * zoom` and
//! text sizes are scaled by `zoom`.
//!
//! Layout produces *targets*; [`Tracks`] springs each item from where it is to
//! where layout wants it. Clusters and cards animate in world space; reasoning
//! nodes animate relative to their card so a moving card carries its nodes
//! rigidly. Removed items linger as fading ghosts.
//!
//! The canvas also owns *selection*: a [`Target`] (session + branch) that the
//! composer sends to.

use std::collections::{HashMap, HashSet};
use std::time::Instant;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui::{
    Action, AnyElement, Bounds, Context, Entity, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    PathBuilder, Pixels, Point, Render, ScrollWheelEvent, SharedString, Window, canvas, div, point,
    prelude::*, px, quad,
};

use crate::anim::{Animated, Spring, Tracks, omega_for};
use crate::commands::{
    ComposeBranchAt, ComposeLoopText, ControlLoop, CopyEntry, FocusFormField, FocusTerminal,
    FormDecision, PickAnswer, ResolvePermission, RespondToForm, SelectPlanStep, StepFormNumber,
    ToggleHistory, TogglePlanning,
};
use crate::grouping::{ClusterKey, build_clusters};
use crate::labels::{self, LabelKey};
use crate::layout::{
    Axis, ClusterFrame, EntryFrame, FieldRow, LayoutConfig, NodeFrame, Rect, Scene, SessionFrame,
};
use crate::loops::{LoopControl, RunState};
use crate::model::SwarmId;
use crate::model::{
    Board, BoardEvent, EntryKind, NodeId, Session, SessionBody, SessionId, Status, Target,
};
use crate::settings::Settings;
use crate::terminal::{CursorKind, Screen, Terminals};
use crate::text::{GpuiTextMeasure, TextStyle, UI_FONT, mono_font};
use crate::theme::Theme;

/// Below this zoom (with level of detail on) branches are dots with their
/// names and state instead of cards. At 65% a card's body text is ~8.5px; at
/// the old 45% it was ~6px, cards no one could read in place of names one
/// could.
const LOD_ZOOM: f32 = 0.65;
/// Screen-size text used when zoomed out, so labels stay legible.
const LOD_TEXT: f32 = 11.0;
/// Below this zoom the sky is stars only: no labels under the branches.
const FAR_ZOOM: f32 = 0.22;
/// Runs a closure when dropped (end-of-scope measurements).
struct Deferred<F: FnMut()>(F);

impl<F: FnMut()> Drop for Deferred<F> {
    fn drop(&mut self) {
        (self.0)()
    }
}

/// Which release plays when the board is ready (see `Intro`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum IntroKind {
    /// There was a wait: the black hole held, then lets the galaxy go.
    Lensing,
    /// No wait worth showing: a quick quarter-turn unwind, no black hole.
    Quick,
}

impl IntroKind {
    fn duration_ms(self) -> f32 {
        match self {
            IntroKind::Lensing => 1600.,
            IntroKind::Quick => 700.,
        }
    }
}

/// Opening a board: a black hole holds while the agent starts, then the
/// galaxy is released from it (DESIGN.md).
struct Intro {
    /// The first frame drawn (the window may appear well after the canvas
    /// is built, so the clock starts here).
    started: Option<Instant>,
    /// The board and agent are ready; `Some(true)` for the quick unwind
    /// (nothing to wait for, e.g. the demo board).
    ready: Option<bool>,
    release: Option<(Instant, IntroKind)>,
}

/// The black hole shows for at least this long on a cold start.
const INTRO_MIN_HOLD_MS: f32 = 800.;

/// The intro this frame.
#[derive(Clone, Copy)]
struct IntroFrame {
    hold: bool,
    kind: IntroKind,
    /// Milliseconds since the release (0 while holding).
    ms: f32,
    /// How long it has been holding.
    held_ms: f32,
}

impl IntroFrame {
    /// Stars' overall progress (before each star's own lead).
    fn stars(&self) -> f32 {
        if self.hold {
            return 0.;
        }
        match self.kind {
            IntroKind::Lensing => (self.ms / 1100.).clamp(0., 1.),
            IntroKind::Quick => (self.ms / 700.).clamp(0., 1.),
        }
    }
    fn after(&self, lensing: (f32, f32), quick: (f32, f32)) -> f32 {
        if self.hold {
            return 0.;
        }
        let (from, len) = match self.kind {
            IntroKind::Lensing => lensing,
            IntroKind::Quick => quick,
        };
        ((self.ms - from) / len).clamp(0., 1.)
    }
    /// Connection lines draw in once the stars have landed.
    fn edges(&self) -> f32 {
        self.after((1000., 400.), (420., 280.))
    }
    /// Swarm areas (nebulae and names), then session titles.
    fn areas(&self) -> f32 {
        self.after((1200., 400.), (350., 350.))
    }
    fn labels(&self) -> f32 {
        self.after((1250., 350.), (490., 210.))
    }
    /// The black hole: full while holding, fading during the release.
    fn hole(&self) -> f32 {
        if self.hold {
            return if self.held_ms > 150. { 1. } else { 0. };
        }
        match self.kind {
            IntroKind::Lensing => (1. - (self.ms - 300.) / 600.).clamp(0., 1.),
            IntroKind::Quick => 0.,
        }
    }
}

/// Something under the pointer whose name may be shown on hover.
#[derive(Clone, Debug, PartialEq)]
enum HoverTitle {
    Branch(Target),
    Session(SessionId),
    Cluster(Vec<ClusterKey>),
}

/// How long a spark takes to run down a connection.
const SPARK_SECS: f32 = 0.9;
/// The pause after a spark lands before a streaming branch sends the next.
const SPARK_GAP: f32 = 0.35;

/// A branch's output, as the canvas last saw it.
#[derive(Clone, Copy)]
struct OutputMark {
    /// Fingerprint of its output (`output_print`).
    print: u64,
    /// When the output last changed ("just now").
    changed: Option<Instant>,
    /// When the spark now running down its connection set off.
    spark: Option<Instant>,
    /// When it started working, while it is ("running · 4m", and how much
    /// of its connection is lit). Runtime only: loading settles every
    /// branch out of running.
    running: Option<Instant>,
}
/// Longest frame step fed to the springs, so a stall doesn't teleport.
const MAX_DT: f32 = 1.0 / 30.0;
/// A branch waiting on a human, in canvas-local screen space. The workspace
/// paints a breathing ring over these without re-rendering the canvas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PulseRing {
    pub rect: Rect,
    pub radius: f32,
    pub color: Hsla,
}

/// Stable identity of an animated item.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Cluster(Vec<ClusterKey>),
    /// A step of a swarm's plan diagram (planning mode).
    PlanStep(SwarmId, u8),
    Session(SessionId),
    /// Rect is relative to the session card's origin. Keyed by the node's
    /// stable id, so a branch that moves in the tree slides rather than
    /// fading out and back in.
    Node(SessionId, NodeId),
}

/// The view transform for one frame.
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    /// World coordinate shown at the canvas' top-left.
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
}

impl Camera {
    fn to_screen(self, r: Rect) -> Rect {
        Rect::new(
            (r.x - self.x) * self.zoom,
            (r.y - self.y) * self.zoom,
            r.w * self.zoom,
            r.h * self.zoom,
        )
    }

    fn to_world(self, x: f32, y: f32) -> (f32, f32) {
        (self.x + x / self.zoom, self.y + y / self.zoom)
    }

    fn visible(self, w: f32, h: f32) -> Rect {
        Rect::new(self.x, self.y, w / self.zoom, h / self.zoom)
    }
}

/// A jump being held on its target: (target, the rect framed, the camera
/// target it set, when).
type FocusHold = (Target, Rect, (f32, f32, f32), std::time::Instant);

/// How long after a jump a target that moves (the layout settling) is
/// followed.
const FOCUS_HOLD: std::time::Duration = std::time::Duration::from_millis(1500);

/// Layout time one frame may spend on off-screen sessions that changed
/// (on-screen ones are always laid out); the rest waits for the next frame.
const RELAYOUT_BUDGET: std::time::Duration = std::time::Duration::from_millis(2);
/// How soon a relayout comes back for off-screen sessions it left over.
const BACKLOG_EVERY: std::time::Duration = std::time::Duration::from_millis(250);

/// Camera as springs on (world center, zoom), so animated zooms stay centered.
///
/// Zoom springs in log space (scaled so spring epsilons are meaningful): equal
/// zoom ratios animate at equal speed, and small zoom changes don't snap.
struct CameraRig {
    cx: Spring,
    cy: Spring,
    log_zoom: Spring,
}

const LOG_ZOOM_SCALE: f32 = 1000.0;

fn to_log(zoom: f32) -> f32 {
    zoom.ln() * LOG_ZOOM_SCALE
}

fn from_log(v: f32) -> f32 {
    (v / LOG_ZOOM_SCALE).exp()
}

impl CameraRig {
    fn new(cx: f32, cy: f32, zoom: f32) -> Self {
        Self {
            cx: Spring::new(cx),
            cy: Spring::new(cy),
            log_zoom: Spring::new(to_log(zoom)),
        }
    }

    fn zoom(&self) -> f32 {
        from_log(self.log_zoom.value)
    }

    fn zoom_target(&self) -> f32 {
        from_log(self.log_zoom.target)
    }

    fn set_zoom_target(&mut self, zoom: f32) {
        self.log_zoom.target = to_log(zoom);
    }

    fn camera(&self, w: f32, h: f32) -> Camera {
        let zoom = self.zoom();
        Camera {
            x: self.cx.value - w / 2.0 / zoom,
            y: self.cy.value - h / 2.0 / zoom,
            zoom,
        }
    }

    fn animate_to(&mut self, cx: f32, cy: f32, zoom: f32) {
        self.cx.target = cx;
        self.cy.target = cy;
        self.set_zoom_target(zoom);
    }

    fn snap_to(&mut self, cx: f32, cy: f32, zoom: f32) {
        self.cx.snap(cx);
        self.cy.snap(cy);
        self.log_zoom.snap(to_log(zoom));
    }

    fn step(&mut self, dt: f32, omega: Option<f32>) {
        self.cx.step(dt, omega);
        self.cy.step(dt, omega);
        self.log_zoom.step(dt, omega);
    }

    fn is_settled(&self) -> bool {
        self.cx.is_settled() && self.cy.is_settled() && self.log_zoom.is_settled()
    }

    /// Where the camera is headed (centre, log zoom), exactly as set: equal
    /// to an earlier reading only if nothing has moved it since.
    fn target(&self) -> (f32, f32, f32) {
        (self.cx.target, self.cy.target, self.log_zoom.target)
    }
}

struct GhostSession {
    session: Session,
    frame: SessionFrame,
}

/// Per-frame drawing state shared by the render helpers.
/// Shortcuts named in canvas hints, read from the live keymap each render
/// (they can be changed in Settings; None: no shortcut).
#[derive(Clone, Default)]
struct HintKeys {
    reply: Option<String>,
    palette: Option<String>,
    next_needs_input: Option<String>,
}

impl HintKeys {
    fn read(cx: &gpui::App) -> Self {
        use crate::keymap::keys;
        Self {
            reply: keys(cx, &crate::commands::ComposeReply),
            palette: keys(cx, &crate::commands::ToggleCommandPalette),
            next_needs_input: keys(cx, &crate::commands::NextNeedsInput),
        }
    }
}

/// A branch star far out: a dot, and a ring when selected.
struct FarDot {
    x: f32,
    y: f32,
    core: f32,
    color: Hsla,
    /// Outlines round it: (gap outside the dot, colour).
    rings: Vec<(f32, Hsla)>,
}

/// Paint far-out stars in one element (see `Paint::far_dots`).
fn render_far_dots(dots: Vec<FarDot>) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let o = bounds.origin;
            for d in &dots {
                window.paint_quad(
                    gpui::fill(
                        gpui::Bounds::new(
                            o + point(px(d.x - d.core), px(d.y - d.core)),
                            gpui::size(px(d.core * 2.), px(d.core * 2.)),
                        ),
                        d.color,
                    )
                    .corner_radii(px(d.core)),
                );
                for &(gap, ring) in &d.rings {
                    let r = d.core + gap;
                    window.paint_quad(gpui::quad(
                        gpui::Bounds::new(
                            o + point(px(d.x - r), px(d.y - r)),
                            gpui::size(px(r * 2.), px(r * 2.)),
                        ),
                        px(r),
                        gpui::transparent_black(),
                        px(1.),
                        ring,
                        Default::default(),
                    ));
                }
            }
        },
    )
    .absolute()
    .size_full()
}

/// Two columns of three dots in a header's left margin, shown while the
/// header is hovered: it can be dragged.
fn drag_grip(z: f32, theme: &Theme, group: SharedString) -> gpui::Div {
    let dot = || {
        div()
            .size(px((2. * z).max(1.)))
            .rounded_full()
            .bg(theme.text_faint)
    };
    let column = || {
        div()
            .flex()
            .flex_col()
            .gap(px((2. * z).max(1.)))
            .child(dot())
            .child(dot())
            .child(dot())
    };
    div()
        .absolute()
        .left(px(2. * z))
        .top_0()
        .bottom_0()
        .flex()
        .items_center()
        .gap(px((2. * z).max(1.)))
        .opacity(0.)
        .group_hover(group, |s| s.opacity(1.))
        .child(column())
        .child(column())
}

/// Where a session is picked up to move it (world): its first card's
/// header, or a terminal's; zoomed out (the compact layout), the band its
/// title floats in above its dots, at every zoom.
fn session_handle(f: &SessionFrame, config: &LayoutConfig) -> Rect {
    match f.nodes.first() {
        Some(root) if config.compact.is_none() => {
            Rect::new(root.rect.x, root.rect.y, root.rect.w, root.header)
        }
        _ => Rect::new(f.rect.x, f.rect.y, f.rect.w, config.card_header()),
    }
}

/// Dragging a session by its header (its first card's, or a terminal's).
#[derive(Clone, Copy, Debug)]
struct SessionDrag {
    id: SessionId,
    start: Point<Pixels>,
    at: Point<Pixels>,
    /// Past a few pixels: a press that never moves stays a click.
    moving: bool,
}

/// Where a dragged session would land: before or after a sibling in the
/// group under the pointer, and the line that shows it (world).
#[derive(Clone, Debug, PartialEq)]
struct DropSlot {
    before: Option<SessionId>,
    after: Option<SessionId>,
    /// Dropped in another swarm's group: it joins that swarm.
    swarm: Option<Option<SwarmId>>,
    /// Why it can't go there (another worktree, say), instead of a move.
    blocked: Option<&'static str>,
    line: Rect,
    /// It's already in this group: reorder among `group` (its sessions,
    /// it included) so nothing outside the group moves.
    same_group: bool,
    group: Vec<SessionId>,
}

/// Where `dragged` would land with the pointer at world `(wx, wy)`: in the
/// innermost group there, ordered along that group's flow. `None` outside
/// every group.
fn drop_slot(
    scene: &Scene,
    config: &LayoutConfig,
    board: &Board,
    dragged: SessionId,
    (wx, wy): (f32, f32),
) -> Option<DropSlot> {
    let session = board.session(dragged)?;
    let deepest = |x: f32, y: f32| {
        scene
            .clusters
            .iter()
            .filter(|c| c.rect.contains_point(x, y))
            .max_by_key(|c| c.path.len())
    };
    let target = deepest(wx, wy)?;
    let center = |r: Rect| (r.x + r.w / 2., r.y + r.h / 2.);
    let siblings: Vec<&SessionFrame> = scene
        .sessions
        .iter()
        .filter(|f| f.id != dragged)
        .filter(|f| {
            let (cx, cy) = center(f.rect);
            deepest(cx, cy).is_some_and(|c| c.path == target.path)
        })
        .collect();
    let same_group = scene
        .sessions
        .iter()
        .find(|f| f.id == dragged)
        .is_some_and(|f| {
            let (cx, cy) = center(f.rect);
            deepest(cx, cy).is_some_and(|c| c.path == target.path)
        });
    let group: Vec<SessionId> = siblings
        .iter()
        .map(|f| f.id)
        .chain(std::iter::once(dragged))
        .collect();
    let mut swarm = None;
    let mut blocked = None;
    for key in &target.path {
        match *key {
            ClusterKey::Swarm(id) if session.swarm != id => swarm = Some(id),
            ClusterKey::Worktree(id) if session.worktree != id => {
                blocked = Some("A session stays in its worktree (its own checkout)");
            }
            ClusterKey::Kind(kind) if session.kind() != kind => {
                blocked = Some("Agents and terminals keep their own groups");
            }
            ClusterKey::Status(status) if session.status != status => {
                blocked = Some("Grouped by state: a session moves when its state does");
            }
            _ => {}
        }
    }
    let horizontal = config.axis(target.path.len()) == Axis::Horizontal;
    let along = |x: f32, y: f32| if horizontal { x } else { y };
    let mut ordered = siblings.clone();
    ordered.sort_by(|a, b| {
        let (ax, ay) = center(a.rect);
        let (bx, by) = center(b.rect);
        along(ax, ay).total_cmp(&along(bx, by))
    });
    let before = ordered
        .iter()
        .find(|f| {
            let (cx, cy) = center(f.rect);
            along(cx, cy) > along(wx, wy)
        })
        .copied();
    let after = if before.is_none() {
        ordered.last().copied()
    } else {
        None
    };
    let half = config.gap / 2.;
    let line = match (before, after) {
        (Some(b), _) if horizontal => Rect::new(b.rect.x - half - 1.5, b.rect.y, 3., b.rect.h),
        (Some(b), _) => Rect::new(b.rect.x, b.rect.y - half - 1.5, b.rect.w, 3.),
        (None, Some(a)) if horizontal => {
            Rect::new(a.rect.right() + half - 1.5, a.rect.y, 3., a.rect.h)
        }
        (None, Some(a)) => Rect::new(a.rect.x, a.rect.bottom() + half - 1.5, a.rect.w, 3.),
        (None, None) => {
            let r = target.rect;
            let pad = config.cluster_padding;
            Rect::new(
                r.x + pad,
                r.y + config.cluster_header,
                (r.w - 2. * pad).max(3.),
                3.,
            )
        }
    };
    Some(DropSlot {
        before: before.map(|f| f.id),
        after: after.map(|f| f.id),
        swarm,
        blocked,
        line,
        same_group,
        group,
    })
}

struct Paint<'a> {
    cam: Camera,
    /// The card's title band in the current layout (canvas units).
    card_header: f32,
    theme: &'a Theme,
    lod: bool,
    selected: Option<&'a Target>,
    /// The entry to tint (the current find match).
    highlight: Option<&'a (Target, usize)>,
    /// The world rect on screen: entries outside it aren't built.
    visible: Rect,
    terms: &'a HashMap<SessionId, TermView>,
    /// Branches scrolled away from their latest output.
    scroll: &'a HashMap<Target, f32>,
    /// When each branch last produced output (as of the previous frame;
    /// only known since the app started).
    changed: &'a HashMap<Target, OutputMark>,
    /// Zoomed-out names that don't fit: hide and show on hover (else "…").
    hover_titles: bool,
    /// The one item whose hidden name is shown right now (pointer over it).
    hovered: Option<&'a HoverTitle>,
    /// Labels and notes on sessions and swarms.
    annotations: &'a [crate::model::Annotation],
    /// The find bar's text (its current match's words are marked).
    find_query: Option<&'a str>,
    /// Sessions are grouped by worktree, so a group header already names
    /// each one's worktree.
    worktree_grouped: bool,
    /// First branches whose worktree an earlier session in the same swarm
    /// already names: theirs would say it again (node ids are board-wide).
    repeated_worktree: &'a std::collections::HashSet<NodeId>,
    /// Shortcuts the canvas's hints name, from the live keymap.
    keys: &'a HintKeys,
    /// Zoomed out: every star's screen point (`caption_width`).
    stars: &'a [(f32, f32)],
    /// Far out (dots only): branch stars to paint in one pass instead of
    /// an element each (a 1,024-session board had ~4,000 of them, and
    /// gpui's layout and paint of those was most of each frame).
    far_dots: &'a std::cell::RefCell<Vec<FarDot>>,
    /// Zoomed out: where each session's title sits (`area_reach`).
    titles: &'a [TitleSpot],
    /// Zoomed out: which form of each name shows (`place_labels`).
    plan: &'a labels::Plan,
    /// Text widths in the UI font, measured.
    widths: &'a dyn labels::Widths,
}

/// Where `query` occurs in `line`, ignoring ASCII case (byte ranges).
fn match_ranges(line: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let hay = line.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = hay[from..].find(&q) {
        let start = from + i;
        out.push(start..start + q.len());
        from = start + q.len();
    }
    out
}

impl Paint<'_> {
    /// A branch's name, or `None` for a first branch named for a worktree
    /// the group header above it already names (it would say it twice).
    fn branch_name<'f>(&self, frame: &'f NodeFrame) -> Option<&'f SharedString> {
        (!(frame.worktree && (self.worktree_grouped || self.repeated_worktree.contains(&frame.id))))
            .then_some(&frame.label)
    }

    fn annotation(&self, subject: crate::model::Subject) -> Option<&crate::model::Annotation> {
        self.annotations.iter().find(|a| a.subject == subject)
    }
}

/// The cell at an offset (px) from a terminal grid's origin: (row, col,
/// whether the point is in the cell's right half).
fn cell_at(dx: f32, dy: f32, cell: f32, line_h: f32) -> (usize, usize, bool) {
    let col = (dx / cell).floor().max(0.0);
    let row = (dy / line_h).floor().max(0.0);
    let right = dx - col * cell > cell / 2.0;
    (row as usize, col as usize, right)
}

/// A terminal resize in progress (dragging its grip).
#[derive(Clone, Copy)]
struct TerminalResize {
    id: SessionId,
    start: Point<Pixels>,
    from: (u16, u16),
    asked: (u16, u16),
}

/// Grip size, in screen pixels, at a terminal card's bottom-right corner.
const GRIP: f32 = 16.0;

/// The terminal size a grip drag of (`dx`, `dy`) screen pixels asks for,
/// from `from` (cols, rows), given a cell of `cell` × `line_h` on screen.
fn resized_grid(from: (u16, u16), dx: f32, dy: f32, cell: f32, line_h: f32) -> (u16, u16) {
    let cols = (f32::from(from.0) + dx / cell).round().clamp(20.0, 400.0) as u16;
    let rows = (f32::from(from.1) + dy / line_h).round().clamp(4.0, 200.0) as u16;
    (cols, rows)
}

/// Cursor blink half-period (on, then off).
const BLINK: std::time::Duration = std::time::Duration::from_millis(530);

/// Whether a cursor that started blinking `elapsed` ago is showing.
fn cursor_phase_on(elapsed: std::time::Duration) -> bool {
    (elapsed.as_millis() / BLINK.as_millis()).is_multiple_of(2)
}

/// What a terminal card draws this frame.
struct TermView {
    /// `None` if no shell is running (e.g. it failed to start).
    screen: Option<Screen>,
    /// Where the grid lands on screen, written while painting (for mouse
    /// selection): origin, cell width, line height.
    grid_at: GridAt,
    cell_width: f32,
    /// Text size and line height (canvas units; Settings → Terminals).
    font_size: f32,
    line_height: f32,
    title: Option<String>,
    focused: bool,
    /// The focused cursor's blink phase (always on when unfocused).
    cursor_on: bool,
    cursor: u32,
}

/// A terminal grid's on-screen origin and cell size, per session, as last
/// painted.
type GridAt = std::rc::Rc<std::cell::RefCell<HashMap<SessionId, (Point<Pixels>, f32, f32)>>>;

pub struct CanvasView {
    board: Entity<Board>,
    /// The note shown over the canvas (✎ on a card or swarm header).
    open_note: Option<crate::model::Subject>,
    /// Show only sessions with this label (the rest dim).
    label_filter: Option<String>,
    /// The find bar's text, for marking the current match.
    find_query: Option<String>,
    /// Terminal grids as last painted (mouse selection maps through these).
    grids: GridAt,
    /// The terminal being selected with the mouse.
    selecting: Option<SessionId>,
    terminals: Entity<Terminals>,
    /// The terminal receiving keystrokes, if any (set by the workspace).
    focused_terminal: Option<SessionId>,
    /// A press reported to the focused terminal's program (it asked for the
    /// mouse): the button and the last cell, for drags and the release.
    mouse_report: Option<(SessionId, crate::terminal::MouseButtonCode, (usize, usize))>,
    /// Dragging a terminal's resize grip: where the drag started and the
    /// size then, and the size last asked for.
    resizing: Option<TerminalResize>,
    /// The focused terminal's cursor blinks from here (reset by typing),
    /// redrawn by `_blink` while a terminal has focus.
    blink_since: std::time::Instant,
    _blink: Option<gpui::Task<()>>,
    /// Fractional lines of scrollback from trackpad scrolling.
    scroll_carry: f32,
    layout_config: LayoutConfig,
    measure: GpuiTextMeasure,
    /// Zoomed-out label widths, measured from the font.
    widths: std::rc::Rc<labels::GlyphWidths>,
    /// The form each zoomed-out label showed last frame (`labels::GROW_SLACK`).
    label_rungs: HashMap<LabelKey, usize>,
    /// Unchanged sessions' frames, reused across relayouts.
    session_cache: crate::layout::SessionCache,
    /// The other layout mode's cache (full vs compact zoomed-out), swapped
    /// in when the mode flips, so crossing back and forth stays cheap.
    other_cache: crate::layout::SessionCache,
    /// Added to every layout: flipping layout modes shifts the board so the
    /// session under the pointer (or the view's centre) stays put.
    scene_offset: (f32, f32),
    /// The next spark frame, when sparks are all that's moving.
    spark_tick: Option<gpui::Task<()>>,
    /// The last relayout left off-screen sessions with old frames (over
    /// budget), and the timer that comes back for them.
    layout_backlog: bool,
    backlog_tick: Option<gpui::Task<()>>,
    scene: Scene,
    tracks: Tracks<Key>,
    rig: CameraRig,
    /// Sessions removed from the board, waiting to be turned into ghosts.
    removed: HashMap<SessionId, Session>,
    ghost_sessions: HashMap<SessionId, GhostSession>,
    ghost_clusters: HashMap<Vec<ClusterKey>, ClusterFrame>,
    /// Branches that left a live session (e.g. folded away); rect relative
    /// to the card.
    ghost_nodes: HashMap<(SessionId, NodeId), NodeFrame>,
    /// A session being dragged by its header to a new place in its group.
    session_drag: Option<SessionDrag>,
    /// Where cards and branches were drawn last frame (world), for hit testing.
    hit_cards: Vec<(SessionId, Rect)>,
    hit_nodes: Vec<(Target, Rect)>,
    /// How far each branch's entries are scrolled (world px from the top).
    /// A branch not listed follows its latest output.
    node_scroll: HashMap<Target, f32>,
    selected: Option<Target>,
    pending_focus: Option<Target>,
    /// A jump just landed: (target, the rect it framed, where the camera
    /// was sent, when). Switching layout modes re-packs the board over a
    /// few frames (off-screen sessions catch up later), which can move the
    /// target after it was framed; while the camera is still on its way
    /// there, a moved target is framed again.
    focus_hold: Option<FocusHold>,
    /// Frame this entry of the focused branch, not the whole branch.
    pending_entry: Option<usize>,
    /// An entry drawn highlighted (the current find match).
    highlight: Option<(Target, usize)>,
    /// Where each render is noted, for the FPS meter.
    frame_log: Option<crate::fps::SharedFrameLog>,
    /// Frame this swarm's cluster on the next frame (e.g. a new, empty one).
    pending_swarm: Option<SwarmId>,
    /// Step selected in planning mode.
    plan_step: Option<crate::loops::StepId>,
    /// A dry run's current steps (its swarm), highlighted on the diagram.
    dry_run: Option<(SwarmId, Vec<crate::loops::StepId>)>,
    /// Size of the planned swarm's diagram last layout.
    last_plan_size: Option<(f32, f32)>,
    /// Viewport size last frame; planning re-frames when it changes (the
    /// inspector docks beside the canvas and narrows it).
    last_viewport: (f32, f32),
    /// The camera target the last zoom-to-fit set, and the board bounds it
    /// framed. While the camera is still there, a board that grows (agents
    /// streaming, the demo filling in) or a resized window fits again, so
    /// "fit" keeps meaning everything, not what existed at the time.
    fitted: Option<((f32, f32, f32), Rect)>,
    drag_last: Option<Point<Pixels>>,
    /// Fit the whole board on the next frame; `snap` skips the animation.
    pending_fit: Option<bool>,
    last_frame: Option<Instant>,
    /// Waiting branches on screen, for the workspace's pulse overlay.
    rings: Rc<RefCell<Vec<PulseRing>>>,
    /// Board or settings changed since the last layout. Camera motion and the
    /// pulse only repaint; they don't re-run layout.
    layout_dirty: bool,
    /// Canvas bounds in window coordinates, captured during prepaint.
    viewport: Rc<Cell<Bounds<Pixels>>>,
    /// Per branch: its output and when it last changed, for "just now"
    /// and the spark that runs down its connection when it does.
    output_marks: HashMap<Target, OutputMark>,
    /// What's under the pointer, innermost first (branch, session, then
    /// clusters from inner to outer). Only the first whose name is hidden
    /// gets a hover label, so nested areas never stack two.
    hover_chain: Vec<HoverTitle>,
    /// The opening animation, until it has played (or was skipped).
    intro: Option<Intro>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl CanvasView {
    /// Show `subject`'s note (or hide it if it's the one showing).
    pub fn toggle_note(&mut self, subject: crate::model::Subject, cx: &mut Context<Self>) {
        self.open_note = (self.open_note != Some(subject)).then_some(subject);
        cx.notify();
    }

    pub fn set_find_query(&mut self, query: Option<String>, cx: &mut Context<Self>) {
        self.find_query = query.filter(|q| !q.trim().is_empty());
        cx.notify();
    }

    pub fn label_filter(&self) -> Option<&str> {
        self.label_filter.as_deref()
    }

    /// Dim everything without `label` (`None`: show everything).
    pub fn set_label_filter(&mut self, label: Option<String>, cx: &mut Context<Self>) {
        self.label_filter = label;
        cx.notify();
    }

    /// A deleted session came back (undo): no exit animation for it.
    pub fn restored(&mut self, id: SessionId, cx: &mut Context<Self>) {
        self.removed.remove(&id);
        self.layout_dirty = true;
        cx.notify();
    }

    /// Show `subject`'s note.
    pub fn show_note(&mut self, subject: crate::model::Subject, cx: &mut Context<Self>) {
        self.open_note = Some(subject);
        cx.notify();
    }

    pub fn new(board: Entity<Board>, terminals: Entity<Terminals>, cx: &mut Context<Self>) -> Self {
        // The board may still be loading here, so whether there's anything
        // to release is decided at release time (`intro_frame`).
        let play_intro = cx.global::<Settings>().intro_animation;
        let subscriptions = vec![
            // Terminal output repaints; it never changes layout.
            cx.observe(&terminals, |_, _, cx| cx.notify()),
            cx.observe(&board, |this, _, cx| {
                this.layout_dirty = true;
                cx.notify()
            }),
            cx.observe_global::<Settings>(|this, cx| {
                this.layout_dirty = true;
                cx.notify()
            }),
            cx.subscribe(&board, |this, _, event: &BoardEvent, cx| match event {
                BoardEvent::SessionRemoved(session) => {
                    if this
                        .selected
                        .as_ref()
                        .is_some_and(|t| t.session == session.id)
                    {
                        this.selected = None;
                    }
                    this.removed.insert(session.id, (**session).clone());
                    cx.notify();
                }
            }),
        ];
        // "4m ago" labels age even when nothing else changes: redraw now and
        // then (cheap; the canvas is otherwise idle).
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(30))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            board,
            terminals,
            focused_terminal: None,
            mouse_report: None,
            resizing: None,
            blink_since: std::time::Instant::now(),
            _blink: None,
            scroll_carry: 0.0,
            layout_config: LayoutConfig::default(),
            measure: GpuiTextMeasure::new(cx.text_system().clone()),
            widths: std::rc::Rc::new(labels::GlyphWidths::new(cx.text_system().clone())),
            label_rungs: HashMap::new(),
            session_cache: Default::default(),
            other_cache: Default::default(),
            scene_offset: (0.0, 0.0),
            spark_tick: None,
            layout_backlog: false,
            backlog_tick: None,
            scene: Scene::default(),
            tracks: Tracks::default(),
            rig: CameraRig::new(0.0, 0.0, 1.0),
            removed: HashMap::new(),
            ghost_sessions: HashMap::new(),
            ghost_clusters: HashMap::new(),
            ghost_nodes: HashMap::new(),
            hit_cards: Vec::new(),
            session_drag: None,
            hit_nodes: Vec::new(),
            open_note: None,
            label_filter: None,
            find_query: None,
            node_scroll: HashMap::new(),
            selected: None,
            pending_focus: None,
            focus_hold: None,
            pending_entry: None,
            highlight: None,
            frame_log: None,
            pending_swarm: None,
            last_viewport: (0.0, 0.0),
            fitted: None,
            plan_step: None,
            dry_run: None,
            last_plan_size: None,
            drag_last: None,
            grids: Default::default(),
            selecting: None,
            pending_fit: Some(true),
            last_frame: None,
            rings: Rc::default(),
            layout_dirty: true,
            viewport: Rc::default(),
            output_marks: HashMap::new(),
            hover_chain: Vec::new(),
            intro: play_intro.then_some(Intro {
                started: None,
                ready: None,
                release: None,
            }),
            _subscriptions: subscriptions,
        }
    }

    /// Shared list of waiting branches on screen (canvas-local coordinates).
    pub fn pulse_rings(&self) -> Rc<RefCell<Vec<PulseRing>>> {
        self.rings.clone()
    }

    /// Move the selected session one place back (or on) among the sessions
    /// of its group, in the order they're laid out. Returns whether it
    /// moved.
    pub fn move_selected_session(&mut self, later: bool, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.selected_session() else {
            return false;
        };
        let center = |r: Rect| (r.x + r.w / 2., r.y + r.h / 2.);
        let deepest = |x: f32, y: f32| {
            self.scene
                .clusters
                .iter()
                .filter(|c| c.rect.contains_point(x, y))
                .max_by_key(|c| c.path.len())
                .map(|c| c.path.clone())
        };
        let Some(me) = self.scene.sessions.iter().find(|f| f.id == id) else {
            return false;
        };
        let (mx, my) = center(me.rect);
        let group = deepest(mx, my);
        let depth = group.as_ref().map_or(0, |p| p.len());
        let horizontal = self.layout_config.axis(depth) == Axis::Horizontal;
        let mut siblings: Vec<(SessionId, f32)> = self
            .scene
            .sessions
            .iter()
            .filter(|f| {
                let (x, y) = center(f.rect);
                deepest(x, y) == group
            })
            .map(|f| {
                let (x, y) = center(f.rect);
                (f.id, if horizontal { x } else { y })
            })
            .collect();
        siblings.sort_by(|a, b| a.1.total_cmp(&b.1));
        let Some(at) = siblings.iter().position(|(s, _)| *s == id) else {
            return false;
        };
        let neighbor = if later {
            siblings.get(at + 1)
        } else {
            at.checked_sub(1).and_then(|i| siblings.get(i))
        };
        let Some(&(other, _)) = neighbor else {
            return false;
        };
        self.board.update(cx, |board, cx| {
            board.remember_arrangement();
            let group: Vec<SessionId> = siblings.iter().map(|(s, _)| *s).collect();
            let moved = if later {
                board.reorder_within(&group, id, None, Some(other))
            } else {
                board.reorder_within(&group, id, Some(other), None)
            };
            if moved {
                cx.notify();
            } else {
                board.forget_arrangement();
            }
            moved
        })
    }

    pub fn zoom(&self) -> f32 {
        self.rig.zoom_target()
    }

    /// The branch input goes to.
    pub fn selected(&self) -> Option<&Target> {
        self.selected.as_ref()
    }

    pub fn selected_session(&self) -> Option<SessionId> {
        self.selected.as_ref().map(|t| t.session)
    }

    /// Select a branch without moving the camera.
    pub fn select_target(&mut self, target: Target, cx: &mut Context<Self>) {
        self.selected = Some(target);
        cx.notify();
    }

    /// Select the nearest branch or terminal `dir` from the selected one
    /// (from the middle of the view when nothing is), and pan to it if it's
    /// off screen, keeping the zoom.
    pub fn select_neighbor(&mut self, dir: crate::commands::Direction, cx: &mut Context<Self>) {
        // A plan is open: the arrows move between its steps (what clicking a
        // card does), not between branches behind it.
        if let Some(swarm) = self.layout_config.planning {
            return self.select_plan_neighbor(swarm, dir, cx);
        }
        let board = self.board.read(cx);
        let mut places: Vec<(Target, Rect)> = self.hit_nodes.clone();
        places.extend(self.hit_cards.iter().filter_map(|(id, r)| {
            matches!(board.session(*id)?.body, SessionBody::Terminal(_)).then_some((
                Target {
                    session: *id,
                    node: crate::model::NodeId(0),
                },
                *r,
            ))
        }));
        let (w, h) = self.viewport_size();
        let cam = self.current_camera();
        let view = cam.visible(w, h);
        let from = self
            .selected
            .as_ref()
            .and_then(|t| places.iter().find(|(p, _)| p == t).map(|(_, r)| *r));
        let next = match from {
            Some(from) => neighbor(from, &places, dir),
            // Nothing selected: the one nearest the middle of the view.
            None => {
                let mid = Rect::new(view.x + view.w / 2., view.y + view.h / 2., 0., 0.);
                places
                    .iter()
                    .min_by(|a, b| distance(mid, a.1).total_cmp(&distance(mid, b.1)))
                    .map(|(t, _)| t.clone())
            }
        };
        let Some(next) = next else {
            return;
        };
        let rect = places.iter().find(|(t, _)| *t == next).map(|(_, r)| *r);
        self.selected = Some(next);
        if let Some(r) = rect {
            let (cx_, cy_) = (r.x + r.w / 2., r.y + r.h / 2.);
            if !view.contains_point(cx_, cy_) {
                self.rig.animate_to(cx_, cy_, self.rig.zoom_target());
            }
        }
        cx.notify();
    }

    /// Arrow keys on an open plan: the step beside the selected one (or, with
    /// none selected, the first), editable steps only (not Goal or Done).
    fn select_plan_neighbor(
        &mut self,
        swarm: SwarmId,
        dir: crate::commands::Direction,
        cx: &mut Context<Self>,
    ) {
        use crate::loops::{StepId, StepKind};
        let places: Vec<(StepId, Rect)> = self
            .scene
            .plans
            .iter()
            .filter(|p| p.swarm == swarm)
            .flat_map(|p| p.steps.iter())
            .filter(|s| !matches!(s.kind, StepKind::Start | StepKind::Done))
            .map(|s| (StepId(s.id), s.rect))
            .collect();
        let from = self
            .plan_step
            .and_then(|id| places.iter().find(|(s, _)| *s == id).map(|(_, r)| *r));
        let next = match from {
            Some(from) => neighbor(from, &places, dir),
            // The first step (leftmost, then topmost).
            None => places
                .iter()
                .min_by(|a, b| a.1.x.total_cmp(&b.1.x).then(a.1.y.total_cmp(&b.1.y)))
                .map(|(s, _)| *s),
        };
        let Some(next) = next else {
            return;
        };
        let rect = places.iter().find(|(s, _)| *s == next).map(|(_, r)| *r);
        self.select_plan_step(Some(next), cx);
        if let Some(r) = rect {
            let (w, h) = self.viewport_size();
            let view = self.current_camera().visible(w, h);
            let (cx_, cy_) = (r.x + r.w / 2., r.y + r.h / 2.);
            if !view.contains_point(cx_, cy_) {
                self.rig.animate_to(cx_, cy_, self.rig.zoom_target());
            }
        }
    }

    /// Select a branch and animate the camera to it once it's laid out.
    pub fn focus(&mut self, target: Target, cx: &mut Context<Self>) {
        self.selected = Some(target.clone());
        self.pending_focus = Some(target);
        self.pending_entry = None;
        cx.notify();
    }

    /// Select a branch, fly to one of its entries and highlight it.
    pub fn focus_entry(&mut self, target: Target, entry: usize, cx: &mut Context<Self>) {
        self.selected = Some(target.clone());
        self.highlight = Some((target.clone(), entry));
        self.pending_focus = Some(target);
        self.pending_entry = Some(entry);
        cx.notify();
    }

    /// Where terminal `id`'s cursor is on screen (window coordinates), as
    /// last drawn: for the IME's composition and candidate window.
    pub fn terminal_cursor_bounds(&self, id: SessionId, cx: &gpui::App) -> Option<Bounds<Pixels>> {
        let (origin, cell, line_h) = *self.grids.borrow().get(&id)?;
        let terminals = self.terminals.read(cx);
        let cursor = terminals.get(id)?.screen(terminals.palette()).cursor?;
        Some(Bounds::new(
            point(
                origin.x + px(cursor.col as f32 * cell),
                origin.y + px(cursor.row as f32 * line_h),
            ),
            gpui::size(px(cell), px(line_h)),
        ))
    }

    pub fn set_frame_log(&mut self, log: crate::fps::SharedFrameLog) {
        self.frame_log = Some(log);
    }

    pub fn clear_highlight(&mut self, cx: &mut Context<Self>) {
        if self.highlight.take().is_some() {
            cx.notify();
        }
    }

    /// The swarm in planning mode, if any.
    pub fn planning(&self) -> Option<SwarmId> {
        self.layout_config.planning
    }

    /// The plan step selected in planning mode.
    pub fn plan_step(&self) -> Option<crate::loops::StepId> {
        self.plan_step
    }

    /// Highlight a dry run's steps on `swarm`'s diagram (`None`: no dry run).
    pub fn set_dry_run(
        &mut self,
        dry: Option<(SwarmId, Vec<crate::loops::StepId>)>,
        cx: &mut Context<Self>,
    ) {
        if self.dry_run != dry {
            self.dry_run = dry;
            cx.notify();
        }
    }

    pub fn select_plan_step(&mut self, step: Option<crate::loops::StepId>, cx: &mut Context<Self>) {
        if self.plan_step != step {
            self.plan_step = step;
            cx.notify();
        }
    }

    /// Enter planning mode for `id` (or leave it, if already planning it).
    pub fn toggle_planning(&mut self, id: SwarmId, cx: &mut Context<Self>) {
        self.layout_config.planning = if self.layout_config.planning == Some(id) {
            None
        } else {
            Some(id)
        };
        self.plan_step = None;
        self.focus_swarm(id, cx);
    }

    /// Bring a swarm's cluster into view.
    pub fn focus_swarm(&mut self, id: SwarmId, cx: &mut Context<Self>) {
        self.pending_swarm = Some(id);
        self.layout_dirty = true;
        cx.notify();
    }

    /// Focus a session's active branch.
    pub fn focus_session(&mut self, id: SessionId, cx: &mut Context<Self>) {
        if let Some(target) = self.board.read(cx).active_target(id) {
            self.focus(target, cx);
        }
    }

    pub fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        let settings = cx.global::<Settings>().clone();
        let zoom = settings.clamp_zoom(self.rig.zoom_target() * factor);
        self.use_layout_for(zoom, None, None, true, &settings, cx);
        self.rig.set_zoom_target(zoom);
        cx.notify();
    }

    /// 100%, landing on something: the selected branch, else the branch
    /// nearest the middle of the view (not whatever sky was there).
    pub fn actual_size(&mut self, cx: &mut Context<Self>) {
        let settings = cx.global::<Settings>().clone();
        let zoom = settings.clamp_zoom(1.0);
        // Full-size cards first, so the landing spot is where they are.
        let keep = self.selected.as_ref().map(|t| t.session);
        self.use_layout_for(zoom, None, keep, true, &settings, cx);
        let nodes = || {
            self.scene
                .sessions
                .iter()
                .flat_map(|s| s.nodes.iter().map(move |n| (s.id, n)))
        };
        let selected = self.selected.as_ref().and_then(|t| {
            nodes()
                .find(|(id, n)| *id == t.session && n.id == t.node)
                .map(|(id, n)| (id, n.rect))
        });
        let nearest = || {
            let (vw, vh) = self.viewport_size();
            let (mx, my) = self
                .rig
                .camera(vw.max(1.), vh.max(1.))
                .to_world(vw / 2., vh / 2.);
            let d = |r: &Rect| (r.x + r.w / 2. - mx).powi(2) + (r.y + r.h / 2. - my).powi(2);
            nodes()
                .map(|(id, n)| (id, n.rect))
                .chain(self.scene.sessions.iter().map(|s| (s.id, s.rect)))
                .min_by(|a, b| d(&a.1).total_cmp(&d(&b.1)))
        };
        match selected.or_else(nearest) {
            Some((session, r)) => {
                let (vw, vh) = self.viewport_size();
                let session = self
                    .scene
                    .sessions
                    .iter()
                    .find(|s| s.id == session)
                    .map(|s| s.rect);
                let (x, y) = actual_size_spot(r, session, vw / zoom, vh / zoom);
                self.rig.animate_to(x, y, zoom);
            }
            None => self.rig.set_zoom_target(zoom),
        }
        cx.notify();
    }

    pub fn fit(&mut self, cx: &mut Context<Self>) {
        self.pending_fit = Some(false);
        cx.notify();
    }

    fn viewport_size(&self) -> (f32, f32) {
        let size = self.viewport.get().size;
        (f32::from(size.width), f32::from(size.height))
    }

    /// The layout mode a camera headed for `zoom` wants: compact once
    /// branches are stars (Settings → Compact when zoomed out), else full.
    fn compact_for(zoom: f32, settings: &Settings) -> Option<f32> {
        (settings.compact_far && settings.level_of_detail && zoom < LOD_ZOOM)
            .then_some(crate::layout::COMPACT_HEIGHT)
    }

    /// Switch to the layout `zoom` wants, now, if it isn't the current one.
    /// The board shifts so what's at screen point `at` (default: the view's
    /// centre), or session `keep` when given, stays where it is on screen;
    /// everything else animates to its new place around it. `at: None,
    /// keep: None` with `anchored: false` switches without shifting (for a
    /// camera target computed against the new mode already).
    fn use_layout_for(
        &mut self,
        zoom: f32,
        at: Option<(f32, f32)>,
        keep: Option<SessionId>,
        anchored: bool,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) {
        let compact = Self::compact_for(zoom, settings);
        if compact == self.layout_config.compact {
            return;
        }
        let (vw, vh) = self.viewport_size();
        let (sx, sy) = at.unwrap_or((vw / 2., vh / 2.));
        let (wx, wy) = self.current_camera().to_world(sx, sy);
        // The session to hold still: the one asked for, else the one under
        // the point, else the nearest; and where on it the point is.
        let anchor = anchored
            .then(|| {
                let d = |r: &Rect| {
                    let cx = wx.clamp(r.x, r.right());
                    let cy = wy.clamp(r.y, r.bottom());
                    (cx - wx).powi(2) + (cy - wy).powi(2)
                };
                match keep {
                    Some(id) => self
                        .scene
                        .sessions
                        .iter()
                        .find(|s| s.id == id)
                        .map(|s| ((s.id, None), s.rect)),
                    // The nearest branch (or terminal): finer than its
                    // session, whose inside re-packs too.
                    None => anchors(&self.scene).min_by(|a, b| d(&a.1).total_cmp(&d(&b.1))),
                }
            })
            .flatten()
            .map(|(key, r)| {
                let fx = ((wx - r.x) / r.w.max(1.)).clamp(0., 1.);
                let fy = ((wy - r.y) / r.h.max(1.)).clamp(0., 1.);
                // Past the rect's edge the point keeps its plain offset.
                let rest = (wx - (r.x + fx * r.w), wy - (r.y + fy * r.h));
                (key, fx, fy, rest)
            });
        std::mem::swap(&mut self.session_cache, &mut self.other_cache);
        self.layout_config.compact = compact;
        self.relayout(settings, cx);
        self.layout_dirty = false;
        if let Some((key, fx, fy, rest)) = anchor
            && let Some(r) = match key.1 {
                None => self
                    .scene
                    .sessions
                    .iter()
                    .find(|s| s.id == key.0)
                    .map(|s| s.rect),
                Some(_) => anchors(&self.scene)
                    .find(|(k, _)| *k == key)
                    .map(|(_, r)| r),
            }
        {
            let dx = wx - (r.x + fx * r.w + rest.0);
            let dy = wy - (r.y + fy * r.h + rest.1);
            self.scene.translate(dx, dy);
            self.scene_offset.0 += dx;
            self.scene_offset.1 += dy;
        }
        cx.notify();
    }

    /// What `drawn_bounds` would be in layout mode `compact` (laid out now
    /// if it isn't the current mode, into that mode's cache).
    fn bounds_in_mode(
        &mut self,
        compact: Option<f32>,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> Rect {
        if compact == self.layout_config.compact {
            return drawn_bounds(&self.scene);
        }
        let mut config = self.layout_config.clone();
        config.compact = compact;
        let board = self.board.read(cx);
        let clusters = build_clusters(board, settings.grouping_levels());
        // Everything, now: a fit needs the whole board's bounds.
        let everything = crate::layout::Budget {
            until: Instant::now() + std::time::Duration::from_secs(10),
            urgent: Default::default(),
        };
        let (mut scene, _) = crate::layout::layout_budgeted(
            board,
            &clusters,
            &config,
            &mut self.measure,
            &mut self.other_cache,
            &everything,
        );
        scene.translate(self.scene_offset.0, self.scene_offset.1);
        drawn_bounds(&scene)
    }

    /// The board and agent are ready: let the galaxy go. `quick` when there
    /// was nothing to wait for (the demo board): the quick unwind, no black
    /// hole. Otherwise the black hole releases it (after its minimum hold).
    pub fn intro_ready(&mut self, quick: bool, cx: &mut Context<Self>) {
        if let Some(intro) = &mut self.intro
            && intro.ready.is_none()
        {
            intro.ready = Some(quick);
            cx.notify();
        }
    }

    /// Any key, click or scroll: jump to the end.
    pub fn skip_intro(&mut self, cx: &mut Context<Self>) {
        if self.intro.take().is_some() {
            cx.notify();
        }
    }

    /// Where the intro is this frame (and drop it once it has played).
    fn intro_frame(&mut self) -> Option<IntroFrame> {
        let intro = self.intro.as_mut()?;
        let started = *intro.started.get_or_insert_with(Instant::now);
        let held_ms = started.elapsed().as_secs_f32() * 1000.;
        if intro.release.is_none() {
            match intro.ready {
                Some(true) => intro.release = Some((Instant::now(), IntroKind::Quick)),
                Some(false) if held_ms >= INTRO_MIN_HOLD_MS => {
                    intro.release = Some((Instant::now(), IntroKind::Lensing))
                }
                // Never hold forever (an agent that never reports ready).
                _ if held_ms >= 10_000. => {
                    intro.release = Some((Instant::now(), IntroKind::Lensing))
                }
                _ => {}
            }
        }
        // Released onto an empty board: nothing to show (the first-run
        // panel takes over).
        if intro.release.is_some() && self.scene.sessions.is_empty() {
            self.intro = None;
            return None;
        }
        let frame = match intro.release {
            None => IntroFrame {
                hold: true,
                kind: IntroKind::Lensing,
                ms: 0.,
                held_ms,
            },
            Some((at, kind)) => {
                let ms = at.elapsed().as_secs_f32() * 1000.;
                if ms >= kind.duration_ms() {
                    self.intro = None;
                    return None;
                }
                IntroFrame {
                    hold: false,
                    kind,
                    ms,
                    held_ms,
                }
            }
        };
        Some(frame)
    }

    /// Record what's under the pointer for zoomed-out hover titles.
    fn track_hover(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let camera = self.current_camera();
        let settings = cx.global::<Settings>();
        let lod = settings.level_of_detail && camera.zoom < LOD_ZOOM;
        let mut chain = Vec::new();
        if lod && settings.hover_titles {
            let (x, y) = self.local(position);
            let (wx, wy) = camera.to_world(x, y);
            if let Some((t, _)) = self
                .hit_nodes
                .iter()
                .rev()
                .find(|(_, r)| r.contains_point(wx, wy))
            {
                chain.push(HoverTitle::Branch(t.clone()));
            }
            // A session's area includes its title band, which can rise above
            // the card when zoomed out (see `lod_title`).
            let header = self.layout_config.card_header() * camera.zoom;
            let band = header.max(LOD_TEXT + 9.);
            if let Some((id, _)) = self.hit_cards.iter().rev().find(|(_, r)| {
                let s = camera.to_screen(*r);
                let top = s.y + header - band;
                x >= s.x && x <= s.x + s.w && y >= top.min(s.y) && y <= s.y + s.h
            }) {
                chain.push(HoverTitle::Session(*id));
            }
            let mut clusters: Vec<&ClusterFrame> = self
                .scene
                .clusters
                .iter()
                .filter(|c| c.rect.contains_point(wx, wy))
                .collect();
            clusters.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
            chain.extend(
                clusters
                    .into_iter()
                    .map(|c| HoverTitle::Cluster(c.path.clone())),
            );
        }
        if chain != self.hover_chain {
            self.hover_chain = chain;
            cx.notify();
        }
    }

    fn local(&self, position: Point<Pixels>) -> (f32, f32) {
        let origin = self.viewport.get().origin;
        (
            f32::from(position.x - origin.x),
            f32::from(position.y - origin.y),
        )
    }

    fn current_camera(&self) -> Camera {
        let (w, h) = self.viewport_size();
        self.rig.camera(w, h)
    }

    /// Camera target that frames `rect` in the viewport.
    /// What a jump to `rect` (inside the session at `session`) should frame
    /// at `zoom`: as much of its swarm's top-left as fits too, so the view
    /// opens on the swarm's name and the branch's siblings rather than
    /// mid-board under a loop row nobody can place. Falls back to the
    /// swarm's top alone, then to `rect`.
    fn with_context(&self, rect: Rect, session: Rect, zoom: f32) -> Rect {
        let (w, h) = self.viewport_size();
        let fits = |r: &Rect| r.w * zoom <= w - 96.0 && r.h * zoom <= h - 96.0;
        let Some(swarm) = self.scene.clusters.iter().find(|c| {
            c.path.len() == 1
                && c.rect.x <= session.x
                && c.rect.y <= session.y
                && c.rect.x + c.rect.w >= session.x + session.w
                && c.rect.y + c.rect.h >= session.y + session.h
        }) else {
            return rect;
        };
        context_candidates(rect, swarm.rect)
            .into_iter()
            .find(fits)
            .unwrap_or(rect)
    }

    /// Like `frame_rect`, but a rect shorter than the window sits near its
    /// top rather than in the middle: a jump shows the swarm's name at the
    /// top and what follows below it, not a band of empty canvas above.
    ///
    /// Sideways, it slides (keeping `rect` in view) so neither window edge
    /// cuts through a card: a jump showed half of the next session's card.
    fn frame_top(&self, rect: Rect, settings: &Settings, max_zoom: f32) -> (f32, f32, f32) {
        let (x, y, z) = self.frame_rect(rect, settings, max_zoom);
        let (w, h) = self.viewport_size();
        let spare = h - 96.0 - rect.h * z;
        let y = if spare > 0.0 { y + spare / 2.0 / z } else { y };
        let (top, bottom) = (y - h / 2.0 / z, y + h / 2.0 / z);
        let cards: Vec<(f32, f32)> = self
            .scene
            .sessions
            .iter()
            .flat_map(|s| s.nodes.iter().map(|n| n.rect))
            .filter(|r| r.y < bottom && r.y + r.h > top)
            .map(|r| (r.x, r.x + r.w))
            .collect();
        let x = clear_center(rect.x, rect.x + rect.w, w / z, &cards, x);
        (x, y, z)
    }

    fn frame_rect(&self, rect: Rect, settings: &Settings, max_zoom: f32) -> (f32, f32, f32) {
        let (w, h) = self.viewport_size();
        let margin = 48.0;
        let zoom = ((w - 2.0 * margin) / rect.w.max(1.0))
            .min((h - 2.0 * margin) / rect.h.max(1.0))
            .min(max_zoom);
        (
            rect.x + rect.w / 2.0,
            rect.y + rect.h / 2.0,
            settings.clamp_zoom(zoom),
        )
    }

    /// The workspace moved keyboard focus into (or out of) a terminal.
    pub fn set_focused_terminal(&mut self, id: Option<SessionId>, cx: &mut Context<Self>) {
        if self.focused_terminal != id {
            self.focused_terminal = id;
            self.scroll_carry = 0.0;
            self.blink_since = std::time::Instant::now();
            // Redraw on each blink, only while a terminal has the keyboard.
            self._blink = id.map(|_| {
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(BLINK).await;
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                })
            });
            cx.notify();
        }
    }

    /// Typing shows the cursor (and restarts its blink).
    pub fn reset_blink(&mut self, cx: &mut Context<Self>) {
        self.blink_since = std::time::Instant::now();
        cx.notify();
    }

    fn cursor_on(&self) -> bool {
        cursor_phase_on(self.blink_since.elapsed())
    }

    fn on_scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.skip_intro(cx);
        let delta = event.delta.pixel_delta(px(16.));
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        let camera = self.current_camera();

        // Over the focused terminal, plain scroll moves through its scrollback.
        if let Some(id) = self.focused_terminal
            && !(event.modifiers.shift || event.modifiers.platform)
        {
            let (ax, ay) = self.local(event.position);
            let (wx, wy) = camera.to_world(ax, ay);
            if self
                .hit_cards
                .iter()
                .any(|(s, r)| *s == id && r.contains_point(wx, wy))
            {
                let line_h = crate::terminal::line_height(self.layout_config.terminal_font);
                self.scroll_carry += dy / (line_h * camera.zoom);
                let lines = self.scroll_carry.trunc();
                self.scroll_carry -= lines;
                if lines != 0.0 {
                    let lines = lines as i32;
                    // A program that asked for the mouse gets wheel events;
                    // a full-screen one (less) gets arrow keys; otherwise the
                    // terminal scrolls its own history.
                    let cell = self
                        .grid_cell(event.position, cx)
                        .map(|(_, r, c, _)| (r, c));
                    let sent = self.terminals.read(cx).get(id).is_some_and(|term| {
                        use crate::terminal::{MouseReport, alternate_scroll_bytes, mouse_bytes};
                        let mode = term.mode();
                        let wheel = if lines > 0 {
                            MouseReport::WheelUp
                        } else {
                            MouseReport::WheelDown
                        };
                        let report = cell
                            .and_then(|(r, c)| mouse_bytes(wheel, r, c, &event.modifiers, mode));
                        let bytes = match report {
                            Some(one) => Some(one.repeat(lines.unsigned_abs() as usize)),
                            None => alternate_scroll_bytes(lines, mode),
                        };
                        bytes.map(|b| term.write(b)).is_some()
                    });
                    if !sent {
                        self.terminals.update(cx, |t, cx| t.scroll(id, lines, cx));
                    }
                }
                return;
            }
        }
        let settings = cx.global::<Settings>();

        // Over a branch whose output overflows its box, plain scroll moves
        // through that output (zoom from the empty canvas around it).
        if !(event.modifiers.shift || event.modifiers.platform)
            && !(settings.level_of_detail && camera.zoom < LOD_ZOOM)
        {
            let (ax, ay) = self.local(event.position);
            let (wx, wy) = camera.to_world(ax, ay);
            let config = &self.layout_config;
            let scene = &self.scene;
            let hit = self.hit_nodes.iter().rev().find_map(|(t, r)| {
                let header = scene
                    .sessions
                    .iter()
                    .find(|f| f.id == t.session)
                    .and_then(|f| f.nodes.iter().find(|n| n.id == t.node))
                    .map_or(config.node_header, |n| n.header);
                let window = r.y + header + config.node_padding;
                (r.contains_point(wx, wy) && wy >= window).then_some(t)
            });
            let frame = hit.and_then(|t| {
                self.scene
                    .sessions
                    .iter()
                    .find(|s| s.id == t.session)?
                    .nodes
                    .iter()
                    .find(|n| n.id == t.node)
                    .filter(|n| n.scroll_range() > 0.0)
            });
            if let (Some(target), Some(frame)) = (hit.cloned(), frame) {
                let top = scroll_top(frame, self.node_scroll.get(&target).copied());
                set_scroll(&mut self.node_scroll, target, frame, top - dy / camera.zoom);
                cx.notify();
                return;
            }
        }

        if event.modifiers.shift || event.modifiers.platform {
            // Modified scroll pans (handy on trackpads).
            self.rig.snap_to(
                self.rig.cx.value - dx / camera.zoom,
                self.rig.cy.value - dy / camera.zoom,
                camera.zoom,
            );
        } else {
            // Plain scroll zooms around the cursor, within the configured limits.
            let factor = (dy * 0.0025 * settings.zoom_sensitivity).exp();
            let zoom = settings.clamp_zoom(camera.zoom * factor);
            let (ax, ay) = self.local(event.position);
            // Crossing into (or out of) stars re-packs the board around
            // what's under the pointer; the camera doesn't move.
            let settings = settings.clone();
            self.use_layout_for(zoom, Some((ax, ay)), None, true, &settings, cx);
            let (wx, wy) = camera.to_world(ax, ay);
            let (w, h) = self.viewport_size();
            self.rig
                .snap_to(wx - (ax - w / 2.0) / zoom, wy - (ay - h / 2.0) / zoom, zoom);
        }
        cx.notify();
    }

    /// Clicking a branch targets it; clicking elsewhere on a card targets the
    /// session's active branch; clicking empty canvas clears the target.
    fn on_mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.skip_intro(cx);
        // A terminal's corner grip: drag to change its columns and rows.
        if event.button == MouseButton::Left
            && let Some((id, size)) = self.grip_at(event.position, cx)
        {
            self.resizing = Some(TerminalResize {
                id,
                start: event.position,
                from: size,
                asked: size,
            });
            self.drag_last = None;
            return;
        }
        // Pressing on a terminal's text selects it (click: characters,
        // double: words, triple: lines) instead of panning.
        // A focused terminal whose program asked for the mouse gets the
        // press (shift still selects, as in other terminals).
        if let Some((id, row, col, _)) = self.grid_cell(event.position, cx)
            && self.focused_terminal == Some(id)
            && !event.modifiers.shift
        {
            use crate::terminal::{MouseButtonCode, MouseReport, mouse_bytes};
            let button = match event.button {
                MouseButton::Middle => MouseButtonCode::Middle,
                MouseButton::Right => MouseButtonCode::Right,
                _ => MouseButtonCode::Left,
            };
            let sent = self.terminals.read(cx).get(id).is_some_and(|term| {
                mouse_bytes(
                    MouseReport::Press(button),
                    row,
                    col,
                    &event.modifiers,
                    term.mode(),
                )
                .map(|b| term.write(b))
                .is_some()
            });
            if sent {
                self.mouse_report = Some((id, button, (row, col)));
                self.drag_last = None;
                return;
            }
        }
        // Right-clicks are only for terminal programs (above).
        if event.button == MouseButton::Right {
            return;
        }
        if event.button == MouseButton::Left
            && let Some((id, row, col, right)) = self.grid_cell(event.position, cx)
        {
            self.terminals.update(cx, |t, _| {
                if let Some(term) = t.get(id) {
                    term.select_start(row, col, right, event.click_count);
                }
            });
            self.selecting = Some(id);
            self.drag_last = None;
            cx.notify();
            return;
        }
        let (x, y) = self.local(event.position);
        let (wx, wy) = self.current_camera().to_world(x, y);
        // A press on a plan step is for its ports and buttons (dragging an
        // outcome onto another step), not for panning.
        if self
            .scene
            .plans
            .iter()
            .flat_map(|p| &p.steps)
            .any(|s| s.rect.contains_point(wx, wy))
        {
            self.drag_last = None;
            return;
        }
        // A press on a session's header (its first card's, or a terminal's)
        // picks the session up to move it; anywhere else pans.
        let grabbed = (event.click_count == 1)
            .then(|| {
                self.scene
                    .sessions
                    .iter()
                    .rev()
                    .find(|f| session_handle(f, &self.layout_config).contains_point(wx, wy))
                    .map(|f| f.id)
            })
            .flatten();
        let node = self
            .hit_nodes
            .iter()
            .rev()
            .find(|(_, r)| r.contains_point(wx, wy))
            .map(|(t, _)| t.clone());
        if let Some(id) = grabbed {
            self.session_drag = Some(SessionDrag {
                id,
                start: event.position,
                at: event.position,
                moving: false,
            });
        }
        self.selected = node.or_else(|| {
            let (id, _) = self
                .hit_cards
                .iter()
                .rev()
                .find(|(_, r)| r.contains_point(wx, wy))?;
            self.board.read(cx).active_target(*id)
        });
        self.drag_last = grabbed.is_none().then_some(event.position);
        cx.notify();
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(resize) = self.resizing {
            if event.pressed_button.is_none() {
                self.resizing = None;
                return;
            }
            let Some(cell_width) = self
                .scene
                .sessions
                .iter()
                .find(|f| f.id == resize.id)
                .map(|f| f.cell_width)
            else {
                return;
            };
            let z = self.current_camera().zoom;
            let line_h = crate::terminal::line_height(self.layout_config.terminal_font);
            let delta = event.position - resize.start;
            let size = resized_grid(
                resize.from,
                f32::from(delta.x),
                f32::from(delta.y),
                cell_width * z,
                line_h * z,
            );
            if size != resize.asked {
                self.resizing = Some(TerminalResize {
                    asked: size,
                    ..resize
                });
                window.dispatch_action(
                    Box::new(crate::commands::ResizeTerminal(resize.id, size.0, size.1)),
                    cx,
                );
            }
            return;
        }
        if let Some((id, button, last)) = self.mouse_report {
            if event.pressed_button.is_none() {
                self.mouse_report = None;
                return;
            }
            if let Some((row, col, _)) = self.cell_in(id, event.position, cx)
                && (row, col) != last
            {
                self.mouse_report = Some((id, button, (row, col)));
                if let Some(term) = self.terminals.read(cx).get(id)
                    && let Some(bytes) = crate::terminal::mouse_bytes(
                        crate::terminal::MouseReport::Drag(button),
                        row,
                        col,
                        &event.modifiers,
                        term.mode(),
                    )
                {
                    term.write(bytes);
                }
            }
            return;
        }
        if let Some(id) = self.selecting {
            if event.pressed_button.is_none() {
                self.selecting = None;
                return;
            }
            if let Some((row, col, right)) = self.cell_in(id, event.position, cx) {
                self.terminals.update(cx, |t, _| {
                    if let Some(term) = t.get(id) {
                        term.select_to(row, col, right);
                    }
                });
                cx.notify();
            }
            return;
        }
        if let Some(drag) = self.session_drag.as_mut() {
            if event.pressed_button.is_none() {
                self.session_drag = None;
                cx.notify();
                return;
            }
            drag.at = event.position;
            let d = event.position - drag.start;
            if f32::from(d.x).hypot(f32::from(d.y)) > 4. {
                drag.moving = true;
            }
            cx.notify();
            return;
        }
        self.track_hover(event.position, cx);
        let Some(last) = self.drag_last else { return };
        if event.pressed_button.is_none() {
            self.drag_last = None;
            return;
        }
        let delta = event.position - last;
        let zoom = self.rig.zoom();
        self.rig.snap_to(
            self.rig.cx.value - f32::from(delta.x) / zoom,
            self.rig.cy.value - f32::from(delta.y) / zoom,
            zoom,
        );
        self.drag_last = Some(event.position);
        cx.notify();
    }

    fn end_drag(&mut self, event: &gpui::MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(drag) = self.session_drag.take()
            && drag.moving
        {
            let (x, y) = self.local(event.position);
            let world = self.current_camera().to_world(x, y);
            let slot = drop_slot(
                &self.scene,
                &self.layout_config,
                self.board.read(cx),
                drag.id,
                world,
            );
            if let Some(slot) = slot.filter(|s| s.blocked.is_none()) {
                self.board.update(cx, |board, cx| {
                    board.remember_arrangement();
                    let mut moved = false;
                    if let Some(swarm) = slot.swarm {
                        moved |= board.reswarm(drag.id, swarm);
                    }
                    moved |= if slot.same_group {
                        board.reorder_within(&slot.group, drag.id, slot.before, slot.after)
                    } else {
                        board.move_session(drag.id, slot.before, slot.after)
                    };
                    if moved {
                        cx.notify();
                    } else {
                        board.forget_arrangement();
                    }
                });
            }
            cx.notify();
        }
        self.drag_last = None;
        self.selecting = None;
        self.resizing = None;
        if let Some((id, button, (row, col))) = self.mouse_report.take()
            && let Some(term) = self.terminals.read(cx).get(id)
            && let Some(bytes) = crate::terminal::mouse_bytes(
                crate::terminal::MouseReport::Release(button),
                row,
                col,
                &event.modifiers,
                term.mode(),
            )
        {
            term.write(bytes);
        }
    }

    /// A terminal whose resize grip is under `position`, with its size.
    fn grip_at(&self, position: Point<Pixels>, cx: &gpui::App) -> Option<(SessionId, (u16, u16))> {
        let camera = self.current_camera();
        let (x, y) = self.local(position);
        let board = self.board.read(cx);
        self.hit_cards.iter().rev().find_map(|(id, r)| {
            let SessionBody::Terminal(t) = &board.session(*id)?.body else {
                return None;
            };
            let s = camera.to_screen(*r);
            let (right, bottom) = (s.x + s.w, s.y + s.h);
            (x <= right && x >= right - GRIP && y <= bottom && y >= bottom - GRIP)
                .then_some((*id, (t.cols, t.rows)))
        })
    }

    /// The terminal cell under a window position, if it's on a terminal's
    /// text: (session, row, col, right half of the cell).
    fn grid_cell(
        &self,
        position: Point<Pixels>,
        cx: &gpui::App,
    ) -> Option<(SessionId, usize, usize, bool)> {
        let ids: Vec<SessionId> = self.grids.borrow().keys().copied().collect();
        ids.into_iter().find_map(|id| {
            let (origin, cell, line_h) = *self.grids.borrow().get(&id)?;
            let size = self.terminals_size(id, cx)?;
            let (dx, dy) = (
                f32::from(position.x - origin.x),
                f32::from(position.y - origin.y),
            );
            let inside =
                dx >= 0.0 && dy >= 0.0 && dx < cell * size.0 as f32 && dy < line_h * size.1 as f32;
            inside.then(|| {
                let (row, col, right) = cell_at(dx, dy, cell, line_h);
                (id, row, col, right)
            })
        })
    }

    /// The cell of terminal `id` under a position, clamped to its grid (a
    /// drag may leave it).
    fn cell_in(
        &self,
        id: SessionId,
        position: Point<Pixels>,
        cx: &gpui::App,
    ) -> Option<(usize, usize, bool)> {
        let (origin, cell, line_h) = *self.grids.borrow().get(&id)?;
        let (cols, rows) = self.terminals_size(id, cx)?;
        let dx = f32::from(position.x - origin.x).clamp(0.0, cell * cols as f32 - 0.5);
        let dy = f32::from(position.y - origin.y).clamp(0.0, line_h * rows as f32 - 0.5);
        Some(cell_at(dx, dy, cell, line_h))
    }

    /// (columns, rows) of terminal `id` as laid out.
    fn terminals_size(&self, id: SessionId, cx: &gpui::App) -> Option<(usize, usize)> {
        let size = self.terminals.read(cx).get(id)?.size();
        Some((usize::from(size.cols), usize::from(size.rows)))
    }

    /// Recompute layout and remember what disappeared so it can fade out.
    fn relayout(&mut self, settings: &Settings, cx: &mut Context<Self>) {
        let started = Instant::now();
        let _report = Deferred(move || crate::perf::layout_took(started.elapsed()));
        self.layout_config.axes = settings.flow.axes();
        self.layout_config.visible_turns = settings.visible_turns;
        self.layout_config.terminal_font = settings.terminal_font_size;
        self.layout_config.max_entries_height = settings.branch_height;
        let board = self.board.read(cx);
        let clusters = build_clusters(board, settings.grouping_levels());
        // On-screen sessions (and a margin) are always laid out fresh;
        // off-screen changes wait once this frame's budget is spent.
        let (vw, vh) = self.viewport_size();
        let view = self
            .rig
            .camera(vw.max(1.0), vh.max(1.0))
            .visible(vw.max(1.0), vh.max(1.0));
        let near = Rect::new(
            view.x - view.w * 0.5,
            view.y - view.h * 0.5,
            view.w * 2.0,
            view.h * 2.0,
        );
        let budget = crate::layout::Budget {
            until: started + RELAYOUT_BUDGET,
            urgent: self
                .scene
                .sessions
                .iter()
                .filter(|s| s.rect.intersects(&near))
                .map(|s| s.id)
                .collect(),
        };
        let (scene, deferred) = crate::layout::layout_budgeted(
            board,
            &clusters,
            &self.layout_config,
            &mut self.measure,
            &mut self.session_cache,
            &budget,
        );
        self.layout_backlog = deferred;
        let mut scene = scene;
        scene.translate(self.scene_offset.0, self.scene_offset.1);
        let previous = std::mem::replace(&mut self.scene, scene);

        // What's on the board now, by key (lookups below are per previous
        // item; scanning the scene for each was quadratic on big boards).
        let current_clusters: HashSet<Vec<ClusterKey>> =
            self.scene.clusters.iter().map(|c| c.path.clone()).collect();
        let current_nodes: HashMap<SessionId, HashSet<NodeId>> = self
            .scene
            .sessions
            .iter()
            .map(|s| (s.id, s.nodes.iter().map(|n| n.id).collect()))
            .collect();
        for frame in previous.clusters {
            if !current_clusters.contains(&frame.path) {
                self.ghost_clusters.insert(frame.path.clone(), frame);
            }
        }
        for frame in previous.sessions {
            match current_nodes.get(&frame.id) {
                Some(live) => {
                    // Session still here: remember branches that went away.
                    for node in &frame.nodes {
                        if !live.contains(&node.id) {
                            let mut ghost = node.clone();
                            ghost.rect = ghost.rect.translate(-frame.rect.x, -frame.rect.y);
                            self.ghost_nodes.insert((frame.id, node.id), ghost);
                        }
                    }
                }
                None => {
                    if let Some(session) = self.removed.remove(&frame.id) {
                        self.ghost_sessions
                            .insert(frame.id, GhostSession { session, frame });
                    }
                }
            }
        }
        self.removed.clear();
        // Anything that came back is live again, not a ghost.
        self.ghost_clusters
            .retain(|path, _| !current_clusters.contains(path));
        self.ghost_nodes.retain(|(id, node), _| {
            !current_nodes
                .get(id)
                .is_some_and(|nodes| nodes.contains(node))
        });

        // Keep the selection pointing at something that exists.
        if let Some(target) = &self.selected {
            let exists = match board.session(target.session).map(|s| &s.body) {
                Some(SessionBody::Agent(_)) => board.node(target).is_some_and(|n| !n.collapsed),
                Some(SessionBody::Terminal(_)) => true,
                None => false,
            };
            if !exists {
                self.selected = board.active_target(target.session);
            }
        }
    }
}

/// Things the canvas tells its owner about.
pub enum CanvasEvent {
    /// Pulse rings changed position (the overlay must repaint).
    RingsMoved,
}

impl gpui::EventEmitter<CanvasEvent> for CanvasView {}

impl Render for CanvasView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // OVERHEAD_PERF=1: times this frame's build (reports on drop).
        let _perf = crate::perf::FrameTimer::start();
        let theme = cx.global::<Theme>().clone();
        let settings = cx.global::<Settings>().clone();
        if settings.show_fps
            && let Some(log) = &self.frame_log
        {
            log.borrow_mut().record(std::time::Instant::now());
        }

        let now = Instant::now();
        let dt = self
            .last_frame
            .map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(MAX_DT));
        self.last_frame = Some(now);
        let omega = omega_for(settings.animation_duration);
        self.tracks.step(dt, omega);
        self.rig.step(dt, omega);

        // The layout mode follows where the camera is headed. A jump to a
        // branch keeps that branch's session still; anything else keeps
        // the view's centre (fits switch modes themselves, below).
        if let Some(id) = self.pending_focus.as_ref().map(|t| t.session) {
            let zoom = self.rig.zoom_target().max(1.0);
            self.use_layout_for(zoom, None, Some(id), true, &settings, cx);
        } else if self.pending_swarm.is_some() {
            self.use_layout_for(1.0, None, None, true, &settings, cx);
        } else if self.pending_fit.is_none() {
            let zoom = self.rig.zoom_target();
            self.use_layout_for(zoom, None, None, true, &settings, cx);
        }
        if std::mem::take(&mut self.layout_dirty) {
            self.relayout(&settings, cx);
            // Off-screen sessions left over: catch up a little later (the
            // next change usually comes first and takes another slice). Not
            // every frame: that kept a busy board redrawing nonstop.
            if self.layout_backlog && self.backlog_tick.is_none() {
                self.backlog_tick = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(BACKLOG_EVERY).await;
                    let _ = this.update(cx, |this, cx| {
                        this.backlog_tick = None;
                        if this.layout_backlog {
                            this.layout_dirty = true;
                            cx.notify();
                        }
                    });
                }));
            }
            // Editing a plan resizes its diagram: keep all of it in view.
            if let Some(id) = self.layout_config.planning {
                let size = self
                    .scene
                    .plans
                    .iter()
                    .find(|p| p.swarm == id)
                    .map(|p| (p.rect.w, p.rect.h));
                if size != self.last_plan_size {
                    if self.last_plan_size.is_some() {
                        self.pending_swarm = Some(id);
                    }
                    self.last_plan_size = size;
                }
            } else {
                self.last_plan_size = None;
            }
        }

        let (vw, vh) = self.viewport_size();
        let measured = vw > 0.0 && vh > 0.0;
        let viewport_changed = (vw, vh) != self.last_viewport;
        if viewport_changed {
            self.last_viewport = (vw, vh);
            if let Some(id) = self.layout_config.planning {
                self.pending_swarm = Some(id);
            }
        }
        if measured {
            if self.pending_fit.is_none()
                && let Some((target, bounds)) = self.fitted
                && target == self.rig.target()
                && (bounds != self.scene.bounds || viewport_changed)
            {
                self.pending_fit = Some(false);
            }
            if let Some(snap) = self.pending_fit.take() {
                // Fit the full layout; if that lands where branches are
                // stars, fit the compact one instead (stopping short of
                // where stars turn back into cards), so the fit and the
                // layout it frames agree and it can't flip back and forth.
                let full = self.bounds_in_mode(None, &settings, cx);
                let (mut x, mut y, mut z) = self.frame_rect(full, &settings, 1.0);
                if let Some(compact) = Self::compact_for(z, &settings) {
                    let bounds = self.bounds_in_mode(Some(compact), &settings, cx);
                    let (fx, fy, fz) = self.frame_rect(bounds, &settings, 1.0);
                    (x, y, z) = (fx, fy, settings.clamp_zoom(fz.min(LOD_ZOOM * 0.98)));
                }
                // Targets were computed in that mode: switch without a shift.
                self.use_layout_for(z, None, None, false, &settings, cx);
                if snap {
                    self.rig.snap_to(x, y, z);
                } else {
                    self.rig.animate_to(x, y, z);
                }
                self.fitted = Some((self.rig.target(), self.scene.bounds));
            }
            if let Some(target) = self.pending_focus.take()
                && let Some(frame) = self.scene.sessions.iter().find(|s| s.id == target.session)
            {
                // Frame the branch itself (or one of its entries); fall back
                // to the whole card.
                let node = frame.nodes.iter().find(|n| n.id == target.node);
                let config = &self.layout_config;
                let entry = self.pending_entry.take().and_then(|i| {
                    let n = node?;
                    // Scroll the branch so the entry sits mid-window.
                    let at = entry_rect(config, n, 0.0, i)?;
                    let offset = at.y - (n.rect.y + n.header + config.node_padding);
                    let top = (offset - (n.entries_view - at.h) / 2.0).clamp(0.0, n.scroll_range());
                    set_scroll(&mut self.node_scroll, target.clone(), n, top);
                    entry_rect(config, n, top, i)
                });
                let framed_entry = entry.is_some();
                let rect = entry.or(node.map(|n| n.rect)).unwrap_or(frame.rect);
                // At least 100%, the size text is set for (closer if
                // already closer), so a jump lands somewhere readable.
                let zoom = self.rig.zoom_target().max(1.0);
                let session_rect = frame.rect;
                let framed = if framed_entry {
                    // With its branch's header when that fits: the entry
                    // alone put the header (title, chips) under the find bar.
                    let (_, vh) = self.viewport_size();
                    node.map(|n| with_header(rect, n.rect))
                        .filter(|r| r.h * zoom <= vh - 96.0)
                        .unwrap_or(rect)
                } else {
                    self.with_context(rect, session_rect, zoom)
                };
                let (x, y, z) = self.frame_top(framed, &settings, zoom);
                self.rig.animate_to(x, y, z);
                self.focus_hold = (!framed_entry)
                    .then(|| (target, rect, self.rig.target(), std::time::Instant::now()));
            }
            // The jump's target moved while the layout settled: frame it
            // again (unless the camera was sent somewhere else since).
            if let Some((target, rect, aim, since)) = self.focus_hold.clone() {
                let now = self
                    .scene
                    .sessions
                    .iter()
                    .find(|s| s.id == target.session)
                    .map(|f| {
                        let node = f
                            .nodes
                            .iter()
                            .find(|n| n.id == target.node)
                            .map_or(f.rect, |n| n.rect);
                        (node, f.rect)
                    });
                // (Loosely: clamping the zoom round-trips it through logs.)
                let (tx, ty, tz) = self.rig.target();
                let moved = (tx - aim.0).abs() > 0.5
                    || (ty - aim.1).abs() > 0.5
                    || (tz - aim.2).abs() > 1e-3;
                if since.elapsed() > FOCUS_HOLD || moved {
                    self.focus_hold = None;
                } else if let Some((now, session)) = now
                    && now != rect
                {
                    let zoom = self.rig.zoom_target().max(1.0);
                    let framed = self.with_context(now, session, zoom);
                    let (x, y, z) = self.frame_top(framed, &settings, zoom);
                    self.rig.animate_to(x, y, z);
                    self.focus_hold = Some((target, now, self.rig.target(), since));
                }
            }
            if let Some(id) = self.pending_swarm.take()
                && let Some(frame) = self
                    .scene
                    .clusters
                    .iter()
                    .find(|c| c.key == ClusterKey::Swarm(Some(id)))
            {
                // Near the top, sliding clear of cards (as jumps do): centred,
                // a plan opened under a band of empty canvas.
                let (x, y, z) = self.frame_top(frame.rect, &settings, 1.0);
                self.rig.animate_to(x, y, z);
            }
        }
        // Keep the camera inside the (possibly just changed) zoom limits.
        let clamped = settings.clamp_zoom(self.rig.zoom_target());
        self.rig.set_zoom_target(clamped);

        let cam = self.rig.camera(vw.max(1.0), vh.max(1.0));
        let z = cam.zoom;
        let window_size = window.viewport_size();
        let visible = cam.visible(f32::from(window_size.width), f32::from(window_size.height));
        let board = self.board.read(cx);
        // Each swarm's loop, for the run rail in its cluster header.
        let rails: HashMap<SwarmId, Rail> = board
            .swarms
            .iter()
            .map(|s| {
                (
                    s.id,
                    Rail {
                        swarm: s.id,
                        goal_missing: s.goal.trim().is_empty(),
                        approval: s
                            .run
                            .as_ref()
                            .and_then(|r| r.awaiting_approval().map(str::to_string))
                            .map(Into::into),
                        status: {
                            let status = crate::commands::loop_status(board, s);
                            match crate::loops::notes(s).len() {
                                0 => status,
                                1 => format!("{status} · 1 note"),
                                n => format!("{status} · {n} notes"),
                            }
                        }
                        .into(),
                        state: s.run.as_ref().map(|r| r.state.clone()),
                        planning: self.layout_config.planning == Some(s.id),
                    },
                )
            })
            .collect();
        let terms = {
            let terminals = self.terminals.read(cx);
            let palette = terminals.palette();
            self.scene
                .sessions
                .iter()
                .filter(|f| f.cell_width > 0.0)
                .map(|f| {
                    let live = terminals.get(f.id);
                    let view = TermView {
                        grid_at: self.grids.clone(),
                        screen: live.map(|t| t.screen(palette)),
                        cell_width: f.cell_width,
                        font_size: self.layout_config.terminal_font,
                        line_height: crate::terminal::line_height(self.layout_config.terminal_font),
                        title: live.and_then(|t| t.title.clone()),
                        focused: self.focused_terminal == Some(f.id),
                        cursor_on: self.cursor_on(),
                        cursor: palette.cursor,
                    };
                    (f.id, view)
                })
                .collect::<HashMap<_, _>>()
        };
        // The opening animation this frame (see `Intro`); before `paint`
        // borrows `self`.
        let intro = self.intro_frame();
        let node_scroll = self.node_scroll.clone();
        let output_marks = self.output_marks.clone();
        // The innermost thing under the pointer whose name is actually
        // hidden: the only hover label drawn this frame.
        let lod_now = settings.level_of_detail && z < LOD_ZOOM;
        // Zoomed out: where every star is, so a caption can use the room up
        // to its neighbours instead of only its own narrow column.
        let stars: Vec<(f32, f32)> = if lod_now {
            let header = self.layout_config.card_header() * z;
            self.scene
                .sessions
                .iter()
                .flat_map(|s| {
                    // A terminal is one star where `render_card` puts it.
                    let terminal = s.nodes.is_empty().then(|| {
                        let r = cam.to_screen(s.rect);
                        if z >= FAR_ZOOM {
                            (r.x + r.w / 2., r.y + header + 10f32.min(r.h / 2.))
                        } else {
                            (r.x + r.w / 2., r.y + r.h / 2.)
                        }
                    });
                    s.nodes
                        .iter()
                        .map(|n| star_point(cam.to_screen(n.rect)))
                        .chain(terminal)
                })
                .collect()
        } else {
            Vec::new()
        };
        // Sorted top to bottom: lookups take the rows they need
        // (`stars_between`), not every star for every star.
        let mut stars = stars;
        stars.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
        // Which form of each name shows, and which drop out (`labels`).
        let worktree_grouped = {
            let levels = settings.grouping_levels();
            let named = match levels
                .iter()
                .position(|k| *k == crate::grouping::GroupKey::Worktree)
            {
                Some(0) => true,
                Some(_) => !lod_now || inner_title_fits(z),
                None => false,
            };
            named && levels.contains(&crate::grouping::GroupKey::Worktree)
        };
        // Zoomed out, the worktree under a session's star once per swarm:
        // the second session in the same worktree doesn't repeat it. (Full
        // size, each card's details line names its own.)
        let repeated_worktree: std::collections::HashSet<NodeId> = if !lod_now {
            Default::default()
        } else {
            let mut seen = std::collections::HashSet::new();
            self.scene
                .sessions
                .iter()
                .filter_map(|f| {
                    let root = f.nodes.first().filter(|n| n.worktree)?;
                    let s = board.session(f.id)?;
                    (!seen.insert((s.swarm, s.worktree))).then_some(root.id)
                })
                .collect()
        };
        let label_plan = if lod_now && z >= FAR_ZOOM {
            let named = |n: &NodeFrame| {
                !(n.worktree && (worktree_grouped || repeated_worktree.contains(&n.id)))
            };
            let plan = place_labels(&PlanInput {
                sessions: &self.scene.sessions,
                board,
                cam: &cam,
                visible,
                card_header: self.layout_config.card_header(),
                selected: self.selected.as_ref(),
                stars: &stars,
                marks: &self.output_marks,
                named: &named,
                hover_titles: settings.hover_titles,
                widths: &*self.widths,
                previous: &self.label_rungs,
            });
            self.label_rungs = plan.rungs();
            plan
        } else {
            self.label_rungs.clear();
            labels::Plan::default()
        };
        // Where each session's title sits, as placed (swarm areas grow to
        // hold them).
        let titles: Vec<TitleSpot> = if lod_now {
            self.scene
                .sessions
                .iter()
                .map(|s| {
                    let r = cam.to_screen(s.rect);
                    TitleSpot {
                        x: r.x + r.w / 2.,
                        top: r.y,
                        need: label_plan
                            .get(LabelKey::Session(s.id))
                            .filter(|p| p.form.is_some())
                            .map_or(TITLE_EXTRA, |p| p.rect.w)
                            / 2.,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let hovered: Option<HoverTitle> = (lod_now && settings.hover_titles)
            .then(|| {
                self.hover_chain.iter().find(|h| match h {
                    HoverTitle::Branch(t) => label_plan
                        .get(LabelKey::Branch(t.session, t.node))
                        .is_some_and(labels::Placed::needs_hover),
                    HoverTitle::Session(id) => {
                        z >= FAR_ZOOM
                            && label_plan
                                .get(LabelKey::Session(*id))
                                .is_some_and(labels::Placed::needs_hover)
                    }
                    HoverTitle::Cluster(path) => self
                        .scene
                        .clusters
                        .iter()
                        .find(|c| &c.path == path)
                        .is_some_and(|c| {
                            let outermost = c.path.len() == 1;
                            let shown = outermost || inner_title_fits(z);
                            !shown
                                || cluster_name(c, c.rect.w * z, z, true, &*self.widths)
                                    .is_none_or(|f| !f.whole)
                        }),
                })
            })
            .flatten()
            .cloned();
        let annotations = self.board.read(cx).annotations.clone();
        let find_query = self.find_query.clone();
        let hint_keys = HintKeys::read(cx);
        let far_dots = std::cell::RefCell::new(Vec::new());
        let paint = Paint {
            keys: &hint_keys,
            stars: &stars,
            far_dots: &far_dots,
            titles: &titles,
            card_header: self.layout_config.card_header(),
            find_query: find_query.as_deref(),
            annotations: &annotations,
            cam,
            theme: &theme,
            lod: settings.level_of_detail && z < LOD_ZOOM,
            selected: self.selected.as_ref(),
            highlight: self.highlight.as_ref(),
            visible,
            terms: &terms,
            scroll: &node_scroll,
            changed: &output_marks,
            hover_titles: settings.hover_titles,
            hovered: hovered.as_ref(),
            // Only while the worktree's header is drawn: zoomed out, an
            // inner group drops its name when its band is too short, and
            // then the first branch is the one place that names it.
            repeated_worktree: &repeated_worktree,
            worktree_grouped,
            plan: &label_plan,
            widths: &*self.widths,
        };

        let mut cluster_layer: Vec<AnyElement> = Vec::new();
        let mut card_layer: Vec<AnyElement> = Vec::new();
        let mut connectors: Vec<(Point<Pixels>, Point<Pixels>, Hsla)> = Vec::new();
        let mut hit_cards = Vec::new();
        let mut hit_nodes = Vec::new();
        let mut card_rects: HashMap<SessionId, Animated> = HashMap::new();
        let mut rings = Vec::new();
        // Sparks running down connections into branches that just produced
        // output (from, to, progress 0–1, colour).
        let mut sparks: Vec<(Point<Pixels>, Point<Pixels>, f32, Hsla)> = Vec::new();
        // Branches needing the human that are off screen: pinned to the edge.
        let mut beacons: Vec<(Target, SharedString, f32, f32, Hsla)> = Vec::new();
        let now = Instant::now();
        // Sparks only while someone can see them.
        let window_active = window.is_window_active();
        // The opening animation: stars released from a black hole at the
        // middle of the view (see `Intro`).
        let intro_centre = cam.to_world(vw / 2., vh / 2.);
        let intro_reach = self
            .scene
            .sessions
            .iter()
            .flat_map(|s| {
                s.nodes
                    .iter()
                    .map(move |n| n.rect.translate(s.rect.x, s.rect.y))
            })
            .map(|r| {
                ((r.x + r.w / 2. - intro_centre.0).powi(2)
                    + (r.y + r.h / 2. - intro_centre.1).powi(2))
                .sqrt()
            })
            .fold(1f32, f32::max);
        // Lensed arcs on the ring for stars just leaving it (centre, radius,
        // angle, length, colour) — screen space.
        let mut arcs: Vec<(f32, f32, f32, f32, f32, Hsla)> = Vec::new();

        self.tracks.begin();

        // Planning one swarm dims everything else.
        let planning = self.layout_config.planning;
        let dim = |a: Animated, in_focus: bool| Animated {
            opacity: if in_focus { a.opacity } else { a.opacity * 0.3 },
            ..a
        };
        // Top-level areas that line up on the left keep lining up when a
        // title widens one of them: the wider reach goes to all of them
        // (one alone stuck out, and the board looked ragged).
        let left_reach: Vec<(f32, f32)> = self
            .scene
            .clusters
            .iter()
            .filter(|f| f.path.len() == 1)
            .map(|f| {
                let r = cam.to_screen(f.rect);
                (r.x, area_reach(r, paint.titles).0)
            })
            .collect();
        for frame in &self.scene.clusters {
            let a = self
                .tracks
                .place(&Key::Cluster(frame.path.clone()), frame.rect);
            let a = dim(
                a,
                planning.is_none_or(|p| frame.path.first() == Some(&ClusterKey::Swarm(Some(p)))),
            );
            let a = match intro {
                Some(i) => Animated {
                    opacity: a.opacity * i.areas(),
                    ..a
                },
                None => a,
            };
            if a.rect.intersects(&visible) && a.opacity > 0.002 {
                cluster_layer.push(render_cluster(
                    frame,
                    a,
                    &cam,
                    &theme,
                    &rails,
                    paint.lod,
                    paint
                        .hover_titles
                        .then(|| paint.hovered == Some(&HoverTitle::Cluster(frame.path.clone()))),
                    paint.annotations,
                    settings.swarm_glow,
                    {
                        let r = cam.to_screen(a.rect);
                        let (left, right) = area_reach(r, paint.titles);
                        let shared = if frame.path.len() == 1 {
                            aligned_reach(r.x, &left_reach)
                        } else {
                            0.
                        };
                        (left.max(shared), right)
                    },
                    paint.widths,
                ));
            }
        }

        for frame in &self.scene.sessions {
            let Some(session) = board.session(frame.id) else {
                continue;
            };
            let card = self.tracks.place(&Key::Session(frame.id), frame.rect);
            let card = dim(
                card,
                planning.is_none_or(|p| session.swarm == Some(p))
                    && self
                        .label_filter
                        .as_deref()
                        .is_none_or(|l| board.session_has_label(frame.id, l)),
            );
            card_rects.insert(frame.id, card);
            // Nodes must be placed every frame (even when culled) to stay tracked.
            let nodes: Vec<(Animated, &NodeFrame)> = frame
                .nodes
                .iter()
                .map(|n| {
                    let rel = n.rect.translate(-frame.rect.x, -frame.rect.y);
                    let a = self.tracks.place(&Key::Node(frame.id, n.id), rel);
                    let rect = a.rect.translate(card.rect.x, card.rect.y);
                    (
                        Animated {
                            rect,
                            opacity: a.opacity * card.opacity,
                        },
                        n,
                    )
                })
                .collect();
            // The intro: branches (stars) unwind out of the black hole; the
            // session's own card/title fades in once they've landed.
            let (card, nodes) = match intro {
                Some(i) => {
                    let nodes = nodes
                        .into_iter()
                        .map(|(a, n)| {
                            let (a, p, arc) = intro_warp(a, &i, intro_centre, intro_reach, z);
                            if let Some((r, ang, len)) = arc {
                                let (sx, sy) = (vw / 2., vh / 2.);
                                arcs.push((sx, sy, r, ang, len, theme.status(n.status)));
                            }
                            let _ = p;
                            (a, n)
                        })
                        .collect::<Vec<_>>();
                    (
                        Animated {
                            opacity: card.opacity * i.labels(),
                            ..card
                        },
                        nodes,
                    )
                }
                None => (card, nodes),
            };

            hit_cards.push((frame.id, card.rect));
            for (a, n) in &nodes {
                hit_nodes.push((
                    Target {
                        session: frame.id,
                        node: n.id,
                    },
                    a.rect,
                ));
            }
            for (a, n) in &nodes {
                let target = Target {
                    session: frame.id,
                    node: n.id,
                };
                let print = output_print(n);
                let mark = self
                    .output_marks
                    .entry(target.clone())
                    .or_insert(OutputMark {
                        print,
                        changed: None,
                        spark: None,
                        running: None,
                    });
                match (n.status.is_live(), mark.running) {
                    (true, None) => mark.running = Some(now),
                    (false, Some(_)) => mark.running = None,
                    _ => {}
                }
                if mark.print != print {
                    mark.print = print;
                    mark.changed = Some(now);
                    // A spark on its way keeps going: restarting it on every
                    // chunk of a stream left it flickering near the top of
                    // the line. The next one leaves after this one lands, so
                    // a streaming branch sends a steady trickle.
                    let landed = mark.spark.is_none_or(|t| {
                        now.duration_since(t).as_secs_f32() >= SPARK_SECS + SPARK_GAP
                    });
                    if landed {
                        mark.spark = Some(now);
                    }
                }
                let progress = mark
                    .spark
                    .map(|t| now.duration_since(t).as_secs_f32() / SPARK_SECS)
                    .filter(|p| *p < 1.0);
                // Far out a spark would run down a line a few pixels long:
                // unseen, yet ~15 shapes each, and a streaming board had
                // hundreds (most of the line layer's time). The lit trail
                // already says the branch is working.
                if let (Some(t), Some(parent)) = (progress, n.parent)
                    && window_active
                    && z >= FAR_ZOOM
                    && let Some((pa, _)) = nodes.get(parent)
                    && a.rect.intersects(&visible)
                {
                    let (from, to) = (cam.to_screen(pa.rect), cam.to_screen(a.rect));
                    let (start, end) = if paint.lod {
                        let (fx, fy) = star_point(from);
                        let (tx, ty) = star_point(to);
                        (point(px(fx), px(fy)), point(px(tx), px(ty)))
                    } else {
                        (
                            point(px(from.x + from.w / 2.0), px(from.bottom())),
                            point(px(to.x + to.w / 2.0), px(to.y)),
                        )
                    };
                    let color = if n.status.is_live() {
                        theme.status(n.status)
                    } else {
                        theme.text
                    };
                    sparks.push((start, end, t, color));
                }
                if n.needs_input() && !a.rect.intersects(&visible) && intro.is_none() {
                    let r = cam.to_screen(a.rect);
                    beacons.push((
                        target,
                        session.title.clone().into(),
                        r.x + r.w / 2.,
                        r.y + r.h / 2.,
                        theme.status(n.status),
                    ));
                }
            }
            if !card.rect.intersects(&visible) {
                continue;
            }
            for (a, n) in nodes.iter().filter(|_| intro.is_none()) {
                if n.needs_input() {
                    // Zoomed out the branch is a star: the ring pulses round it.
                    let (rect, radius) = if paint.lod {
                        let (x, y) = star_point(cam.to_screen(a.rect));
                        (Rect::new(x - 9., y - 9., 18., 18.), 9.)
                    } else {
                        (cam.to_screen(a.rect), 8.0 * z)
                    };
                    rings.push(PulseRing {
                        rect,
                        radius,
                        color: theme.status(n.status),
                    });
                }
            }
            push_session(
                session,
                card,
                &nodes,
                &paint,
                &mut card_layer,
                &mut connectors,
            );
        }

        // Planning mode: the plan's steps and edges.
        let mut plan_edges: Vec<PlanEdgePaint> = Vec::new();
        // The selected step's "Add after" bar: painted over the plan's
        // lines (under them, a loop arc ran through its words).
        let mut plan_toolbars: Vec<AnyElement> = Vec::new();
        for plan in self.scene.plans.clone() {
            let place = |r: Rect| -> Rect { r };
            let mut placed_steps = HashMap::new();
            let titles: HashMap<u8, SharedString> =
                plan.steps.iter().map(|s| (s.id, s.title.clone())).collect();
            let dry: Vec<u8> = self
                .dry_run
                .iter()
                .filter(|(id, _)| *id == plan.swarm)
                .flat_map(|(_, steps)| steps.iter().map(|s| s.0))
                .collect();
            for step in &plan.steps {
                let a = self
                    .tracks
                    .place(&Key::PlanStep(plan.swarm, step.id), place(step.rect));
                placed_steps.insert(step.id, a.rect);
                // Zoomed out the diagram is drawn as one summary (below);
                // its steps are still placed so they stay tracked.
                if paint.lod {
                    continue;
                }
                let selected = self.plan_step.map(|s| s.0) == Some(step.id);
                let running = board
                    .swarm(plan.swarm)
                    .and_then(|s| s.run.as_ref())
                    .filter(|r| !matches!(r.state, crate::loops::RunState::Finished(_)))
                    .is_some_and(|r| r.steps().contains(&crate::loops::StepId(step.id)));
                let activity = if dry.contains(&step.id) {
                    StepActivity::DryRun
                } else if running {
                    StepActivity::Running
                } else {
                    StepActivity::Idle
                };
                card_layer.push(render_plan_step(
                    plan.swarm, step, a, &cam, &theme, selected, activity, &titles,
                ));
                // Under the selected step: add a step after it, by mouse.
                if selected
                    && !matches!(
                        step.kind,
                        crate::loops::StepKind::Start | crate::loops::StepKind::Done
                    )
                {
                    plan_toolbars.push(render_add_toolbar(
                        plan.swarm,
                        crate::loops::StepId(step.id),
                        cam.to_screen(a.rect),
                        z,
                        &theme,
                    ));
                }
            }
            if paint.lod {
                if let Some(swarm) = board.swarm(plan.swarm) {
                    let running: Vec<u8> = swarm
                        .run
                        .as_ref()
                        .filter(|r| !matches!(r.state, crate::loops::RunState::Finished(_)))
                        .map(|r| r.steps().iter().map(|s| s.0).collect())
                        .unwrap_or_default();
                    card_layer.push(render_plan_far(
                        cam.to_screen(plan.rect),
                        &plan_chips(&plan),
                        plan.edges.iter().any(|e| e.back),
                        &running,
                        &crate::commands::loop_status(board, swarm),
                        &swarm_work_line(board, plan.swarm),
                        &theme,
                        paint.widths,
                    ));
                }
                continue;
            }
            // Each edge's shape comes from layout (a curve, or a route
            // through the gaps when the curve would touch a card), drawn
            // between the steps where they are now (they may be sliding).
            let origin = (plan.rect.x, plan.rect.y);
            let cards: Vec<Rect> = placed_steps.values().copied().collect();
            let to_screen = |(x, y): (f32, f32)| ((x - cam.x) * z, (y - cam.y) * z);
            // Loop-back labels stack in rows under the rows of steps (or
            // over them).
            let rows_top = to_screen((0.0, plan.grid.rows_top() + origin.1)).1;
            let rows_bottom = to_screen((0.0, plan.grid.rows_bottom() + origin.1)).1;
            let (mut back_row, mut over_row) = (0.0f32, 0.0f32);
            for edge in &plan.edges {
                let (Some(from), Some(to)) =
                    (placed_steps.get(&edge.from), placed_steps.get(&edge.to))
                else {
                    continue;
                };
                let shape =
                    crate::layout::plan_edge_shape(edge, *from, *to, &plan.grid, origin, &cards);
                let color = if edge.back {
                    theme.status(Status::Blocked)
                } else if edge.label.is_empty() {
                    theme.text_faint
                } else {
                    theme.status(Status::Done)
                };
                let screen_shape = match &shape {
                    crate::layout::EdgeShape::Curve(p) => {
                        crate::layout::EdgeShape::Curve(p.map(to_screen))
                    }
                    crate::layout::EdgeShape::Route(p) => {
                        crate::layout::EdgeShape::Route(p.iter().copied().map(to_screen).collect())
                    }
                };
                plan_edges.push((screen_shape.clone(), color));
                // The step's port already says "done → Done"; a pill on
                // the line only when it adds something (a cap, a new round,
                // a stop).
                if !edge_label_adds(&edge.label) {
                    continue;
                }
                if edge.back {
                    let over = edge.over;
                    let y = if over {
                        rows_top - (74.0 + crate::layout::PLAN_BACK_ROW * over_row) * z
                    } else {
                        rows_bottom + (74.0 + crate::layout::PLAN_BACK_ROW * back_row) * z
                    };
                    let (a, b) = (screen_shape.start(), screen_shape.end());
                    card_layer.push(render_edge_label(
                        &edge.label,
                        (a.0 + b.0) / 2.0,
                        y,
                        z,
                        &theme,
                        color,
                    ));
                    if over {
                        over_row += 1.0;
                    } else {
                        back_row += 1.0;
                    }
                } else {
                    let (x, y) = to_screen(shape.label_at());
                    card_layer.push(render_edge_label(&edge.label, x, y, z, &theme, color));
                }
            }
        }
        // Ghosts: things that left the layout and are fading out.
        for (key, a) in self.tracks.end() {
            match key {
                // Plan steps just disappear when planning ends.
                Key::PlanStep(..) => {}
                Key::Cluster(path) => {
                    if let Some(frame) = self.ghost_clusters.get(&path) {
                        cluster_layer.insert(
                            0,
                            render_cluster(
                                frame,
                                a,
                                &cam,
                                &theme,
                                &rails,
                                paint.lod,
                                paint.hover_titles.then(|| {
                                    paint.hovered == Some(&HoverTitle::Cluster(frame.path.clone()))
                                }),
                                paint.annotations,
                                settings.swarm_glow,
                                (0., 0.),
                                paint.widths,
                            ),
                        );
                    }
                }
                Key::Session(id) => {
                    if let Some(ghost) = self.ghost_sessions.get(&id) {
                        let nodes: Vec<(Animated, &NodeFrame)> = ghost
                            .frame
                            .nodes
                            .iter()
                            .map(|n| {
                                let rect = n.rect.translate(
                                    a.rect.x - ghost.frame.rect.x,
                                    a.rect.y - ghost.frame.rect.y,
                                );
                                (
                                    Animated {
                                        rect,
                                        opacity: a.opacity,
                                    },
                                    n,
                                )
                            })
                            .collect();
                        let mut ghost_layer = Vec::new();
                        push_session(
                            &ghost.session,
                            a,
                            &nodes,
                            &Paint {
                                selected: None,
                                highlight: None,
                                ..paint
                            },
                            &mut ghost_layer,
                            &mut connectors,
                        );
                        card_layer.splice(0..0, ghost_layer);
                    }
                }
                Key::Node(id, node) => {
                    // A branch left a session that's still on screen.
                    if let (Some(ghost), Some(card)) =
                        (self.ghost_nodes.get(&(id, node)), card_rects.get(&id))
                    {
                        let a = Animated {
                            rect: a.rect.translate(card.rect.x, card.rect.y),
                            opacity: a.opacity * card.opacity,
                        };
                        card_layer.extend(render_node(id, ghost, a, &paint, None));
                    }
                }
            }
        }
        let tracks = &self.tracks;
        self.ghost_clusters
            .retain(|path, _| tracks.contains(&Key::Cluster(path.clone())));
        self.ghost_sessions
            .retain(|id, _| tracks.contains(&Key::Session(*id)));
        self.ghost_nodes
            .retain(|(id, node), _| tracks.contains(&Key::Node(*id, *node)));
        // Lineage: a dashed arc from the branch whose agent started a
        // helper (board tools' spawn_agent) to the helper's trunk.
        let mut lineage: Vec<(Point<Pixels>, Point<Pixels>, Hsla)> = Vec::new();
        let mut lineage_labels: Vec<(f32, f32, bool)> = Vec::new();
        let board = self.board.read(cx);
        if intro.is_none() && !board.lineage.helpers.is_empty() {
            let at: HashMap<&Target, Rect> = hit_nodes.iter().map(|(t, r)| (t, *r)).collect();
            // Helper branches hang under their agent's branch already; only
            // helper sessions get an arc.
            for spawned in board.lineage.helpers.iter().filter(|h| h.node.is_none()) {
                let Some(session) = board.session(spawned.session) else {
                    continue;
                };
                let SessionBody::Agent(agent) = &session.body else {
                    continue;
                };
                let trunk = Target {
                    session: session.id,
                    node: agent.root.id,
                };
                let (Some(from), Some(to)) = (at.get(&spawned.by), at.get(&trunk)) else {
                    continue;
                };
                let (from, to) = (cam.to_screen(*from), cam.to_screen(*to));
                // Both ends off the same side: the arc can't cross the view.
                if from.right() < 0. && to.right() < 0.
                    || from.x > vw && to.x > vw
                    || from.bottom() < 0. && to.bottom() < 0.
                    || from.y > vh && to.y > vh
                {
                    continue;
                }
                let (start, end) = lineage_ends(from, to, paint.lod, z);
                let alpha = if agent.root.status.is_live() {
                    0.85
                } else {
                    0.45
                };
                // Neutral: blue means working. Named at its crest, so the
                // arc says what it is.
                lineage.push((start, end, theme.text_muted.opacity(alpha)));
                // Named at every zoom (zoomed out, an unnamed dashed line
                // between two titles said nothing), with an arrow toward
                // the session that was started. Zoomed out the line is
                // straight: the word sits just above it, where there's room.
                let (x0, y0, x3, y3) = (
                    f32::from(start.x),
                    f32::from(start.y),
                    f32::from(end.x),
                    f32::from(end.y),
                );
                let rightward = x3 >= x0;
                if !paint.lod {
                    let bow = ((x3 - x0).abs() * 0.18).min(90. * z.max(0.3));
                    lineage_labels.push(((x0 + x3) / 2., (y0 + y3) / 2. - bow * 0.75, rightward));
                } else if (x3 - x0).abs() > 90. {
                    lineage_labels.push(((x0 + x3) / 2., (y0 + y3) / 2. - 7., rightward));
                }
            }
        }
        // The open note, over everything (not zoomed out, not once empty).
        let mut popovers: Vec<AnyElement> = Vec::new();
        // A session being moved: where it would land, and what happens.
        if let Some(drag) = self.session_drag.filter(|d| d.moving) {
            let (px_, py_) = self.local(drag.at);
            let slot = drop_slot(
                &self.scene,
                &self.layout_config,
                board,
                drag.id,
                cam.to_world(px_, py_),
            );
            let title = board
                .session(drag.id)
                .map(|s| s.title.clone())
                .unwrap_or_default();
            let swarm_name = |id: Option<SwarmId>| {
                id.and_then(|id| board.swarm(id))
                    .map_or(crate::grouping::OUTSIDE_SWARMS.to_string(), |s| {
                        s.name.clone()
                    })
            };
            let (words, ok) = match &slot {
                None => (format!("Move {title}: drop it in a group"), false),
                Some(DropSlot {
                    blocked: Some(why), ..
                }) => (why.to_string(), false),
                Some(DropSlot {
                    swarm: Some(id), ..
                }) => (format!("Move {title} to {}", swarm_name(*id)), true),
                Some(_) => (format!("Move {title} here"), true),
            };
            if let Some(slot) = slot.as_ref().filter(|_| ok) {
                // A wide tree's edge can be off screen: keep the line at the
                // window's edge then, so it still says which side.
                let mut r = cam.to_screen(slot.line);
                r.x = r.x.clamp(2., (vw - 5.).max(2.));
                r.y = r.y.clamp(2., (vh - 5.).max(2.));
                r.w = r.w.min(vw - r.x - 2.);
                r.h = r.h.min(vh - r.y - 2.);
                popovers.push(
                    div()
                        .absolute()
                        .left(px(r.x))
                        .top(px(r.y))
                        .w(px(r.w.max(3.)))
                        .h(px(r.h.max(3.)))
                        .rounded(px(2.))
                        .bg(theme.accent)
                        .into_any_element(),
                );
            }
            popovers.push(
                div()
                    .absolute()
                    .left(px(px_ + 14.))
                    .top(px(py_ + 12.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.border_strong)
                    .bg(theme.surface_raised)
                    .text_size(px(12.))
                    .font_family(UI_FONT)
                    .text_color(if ok { theme.text } else { theme.text_muted })
                    .whitespace_nowrap()
                    .child(words)
                    .into_any_element(),
            );
        }
        for (x, y, rightward) in lineage_labels {
            let size = (10. * z).max(10.);
            // Full size, clear of the arc's peak: sat on it, the dashes ran
            // through the arrow ("started ⇢"). Zoomed out the line is
            // straight and the word already sits above it; lifted further,
            // it ran into the session titles.
            let line = size * 1.25;
            let text = if rightward {
                "started →"
            } else {
                "← started"
            };
            let top = if paint.lod {
                // Zoomed out it shares the row under the session titles: just
                // above the line if that's clear of every placed name, else
                // just below it, else not at all (the dashed line still says
                // it). Above, "started" ran into "refresh".
                let w = paint.widths.width(text, size) + 4.;
                let clear = |top: f32| {
                    let r = Rect::new(x - w / 2., top, w, line);
                    !paint
                        .plan
                        .placed
                        .values()
                        .any(|p| p.rect.h > 0. && p.rect.intersects(&r))
                };
                let (above, below) = (y - size, y + 7. + 3.);
                match (clear(above), clear(below)) {
                    (true, _) => above,
                    (false, true) => below,
                    (false, false) => continue,
                }
            } else {
                y - line - 4.
            };
            popovers.push(
                div()
                    .absolute()
                    .left(px(x - 40.))
                    .top(px(top))
                    .w(px(80.))
                    .text_center()
                    .text_size(px(size))
                    .line_height(px(line))
                    .font_family(UI_FONT)
                    .text_color(theme.text_faint)
                    .child(text)
                    .into_any_element(),
            );
        }
        if let Some(subject) = self.open_note
            && !paint.lod
            && intro.is_none()
            && let Some(note) = paint
                .annotation(subject)
                .map(|a| a.note.as_str())
                .filter(|n| !n.is_empty())
        {
            let anchor = match subject {
                crate::model::Subject::Session(id) => card_rects
                    .get(&id)
                    .map(|a| (cam.to_screen(a.rect), 44. * z)),
                crate::model::Subject::Branch(session, node) => hit_nodes
                    .iter()
                    .find(|(t, _)| t.session == session && t.node == node)
                    .map(|(_, r)| (cam.to_screen(*r), 36. * z)),
                crate::model::Subject::Swarm(id) => self
                    .scene
                    .clusters
                    .iter()
                    .find(|c| c.path.as_slice() == [ClusterKey::Swarm(Some(id))])
                    .map(|c| (cam.to_screen(c.rect), 40. * z)),
            };
            if let Some((r, header)) = anchor {
                popovers.push(note_panel(subject, note, r, header, z, &theme));
            }
        }
        self.hit_cards = hit_cards;
        self.hit_nodes = hit_nodes;
        // The overlay that paints the rings lives in the workspace and only
        // repaints when the workspace does: tell it when they moved.
        if *self.rings.borrow() != rings {
            *self.rings.borrow_mut() = rings;
            cx.emit(CanvasEvent::RingsMoved);
        }

        if !measured || self.tracks.is_animating() || !self.rig.is_settled() || intro.is_some() {
            window.request_animation_frame();
            crate::perf::wants_next();
        } else if !sparks.is_empty() && self.spark_tick.is_none() {
            // Only sparks are moving. A few move at 60 fps (at 30 a moving
            // dot visibly steps). With many agents streaming there's always
            // one in flight, and full-rate redraws kept the canvas busy
            // (~45% CPU at 144 sessions in the stress test): those get 30.
            let every = if sparks.len() <= 12 { 16 } else { 33 };
            self.spark_tick = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(every))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.spark_tick = None;
                    cx.notify();
                });
            }));
        }

        let viewport = self.viewport.clone();
        let show_grid = settings.show_grid;
        let grid_color = theme.grid;
        let background = canvas(
            move |bounds, _, _| viewport.set(bounds),
            move |bounds, _, window, _| {
                if show_grid {
                    paint_grid(bounds, &cam, grid_color, window);
                }
            },
        )
        .absolute()
        .size_full();
        let plan_edge_layer = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let origin = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                for (shape, color) in plan_edges {
                    paint_plan_edge(&shape, origin, color, z, window);
                }
            },
        )
        .absolute()
        .size_full();

        // Connectors run between nodes, over the card background, so they
        // paint above the card layer.
        let edge_alpha = intro.map_or(1., |i| i.edges());
        let straight = settings.level_of_detail && z < LOD_ZOOM;
        let connector_layer = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let _timed = crate::perf::Timed::start(crate::perf::Work::Paths);
                paint_connectors(&connectors, edge_alpha, straight, bounds, z, window);
                for (from, to, color) in lineage {
                    paint_lineage(
                        bounds.origin + from,
                        bounds.origin + to,
                        color,
                        z,
                        !straight,
                        window,
                    );
                }
                for (cx_, cy_, r, ang, len, color) in arcs {
                    paint_lensed_arc(bounds.origin, cx_, cy_, r, ang, len, color, window);
                }
                for (from, to, t, color) in sparks {
                    paint_spark(
                        bounds.origin + from,
                        bounds.origin + to,
                        t,
                        straight,
                        color,
                        window,
                    );
                }
            },
        )
        .absolute()
        .size_full();

        div()
            .id("canvas")
            .relative()
            .size_full()
            .overflow_hidden()
            // Moves stop reaching the canvas once the pointer leaves it, so
            // forget what it was over (no hover title left hanging).
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered && !this.hover_chain.is_empty() {
                    this.hover_chain.clear();
                    cx.notify();
                }
            }))
            .bg(theme.background)
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::end_drag))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::end_drag))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::end_drag))
            .child(background)
            // The black hole sits just above the sky: stars leave over it.
            .children(intro.map(|i| render_black_hole(&i, vw, vh)))
            .children(cluster_layer)
            .children(card_layer)
            .child(render_far_dots(paint.far_dots.take()))
            .child(connector_layer)
            .child(plan_edge_layer)
            .children(plan_toolbars)
            .children(popovers)
            .children(render_beacons(
                beacons,
                // What's on screen, so the tabs land in the gaps.
                &self
                    .hit_cards
                    .iter()
                    .map(|(_, r)| *r)
                    .chain(self.hit_nodes.iter().map(|(_, r)| *r))
                    .map(|r| cam.to_screen(r))
                    .collect::<Vec<_>>(),
                self.viewport.get(),
                &theme,
                hint_keys.next_needs_input.as_deref(),
            ))
            // Last painted: when the whole frame is done (OVERHEAD_PERF).
            .child(
                canvas(|_, _, _| {}, |_, _, _, _| crate::perf::painted())
                    .absolute()
                    .size_0(),
            )
    }
}

/// Render a session card plus (for agents) its reasoning nodes and fork
/// connectors.
fn push_session(
    session: &Session,
    card: Animated,
    nodes: &[(Animated, &NodeFrame)],
    paint: &Paint,
    out: &mut Vec<AnyElement>,
    connectors: &mut Vec<(Point<Pixels>, Point<Pixels>, Hsla)>,
) {
    let selected = paint.selected.is_some_and(|t| t.session == session.id);
    let annotation = paint.annotation(crate::model::Subject::Session(session.id));
    // Far out an agent session is only its stars: its (empty) card isn't
    // drawn unless it's selected (its outline).
    let far_agent = paint.lod
        && paint.cam.zoom < FAR_ZOOM
        && matches!(session.body, SessionBody::Agent(_))
        && !selected;
    if !far_agent {
        out.push(render_card(
            session,
            card,
            selected,
            paint.lod,
            &paint.cam,
            paint.theme,
            paint.terms.get(&session.id),
            annotation,
            paint.keys.palette.as_deref(),
            paint.card_header,
            paint.stars,
        ));
    }

    for (a, frame) in nodes {
        if let Some(parent) = frame.parent
            && let Some((pa, pa_frame)) = nodes.get(parent)
        {
            let from = paint.cam.to_screen(pa.rect);
            let to = paint.cam.to_screen(a.rect);
            let fade = if frame.collapsed { 0.3 } else { 1.0 };
            // Faint starlight; a branch that's working lights its line.
            let color = if frame.status.is_live() {
                paint.theme.status(frame.status).opacity(0.85)
            } else {
                paint.theme.text_muted.opacity(0.55)
            };
            let (start, end) = if paint.lod {
                // Zoomed out: constellation lines, star to star, leaving
                // from under the parent's caption so they never cross it.
                let (tx, ty) = star_point(to);
                let (fx, fy) = star_line_start(session.id, pa_frame, from, paint, (tx, ty));
                (point(px(fx), px(fy)), point(px(tx), px(ty)))
            } else {
                (
                    point(px(from.x + from.w / 2.0), px(from.bottom())),
                    point(px(to.x + to.w / 2.0), px(to.y)),
                )
            };
            // A long exposure: a working branch lights its line from itself
            // back toward its parent, longer the longer it has run (all of
            // it after `TRAIL_FULL_SECS`).
            let lit = frame
                .status
                .is_live()
                .then(|| {
                    paint
                        .changed
                        .get(&Target {
                            session: session.id,
                            node: frame.id,
                        })
                        .and_then(|m| m.running)
                })
                .flatten()
                .map(|t| trail_fraction(t.elapsed()));
            match lit {
                Some(f) if f < 1.0 => {
                    let mid = point(end.x + (start.x - end.x) * f, end.y + (start.y - end.y) * f);
                    let faint = paint.theme.text_muted.opacity(0.55);
                    connectors.push((start, mid, faint.opacity(fade * a.opacity)));
                    connectors.push((mid, end, color.opacity(fade * a.opacity)));
                }
                _ => connectors.push((start, end, color.opacity(fade * a.opacity))),
            }
        }
        let root = (frame.parent.is_none() && !paint.lod)
            .then(|| agent_details(session))
            .flatten()
            .map(|(detail, cost)| RootTitle {
                title: session.title.clone().into(),
                pinned: session.pinned,
                detail,
                cost,
                annotation: paint.annotation(crate::model::Subject::Session(session.id)),
            });
        out.extend(render_node(session.id, frame, *a, paint, root.as_ref()));
    }
    // Far out it's points of light under their swarm's name; session titles
    // join in the middle band.
    if paint.lod && paint.cam.zoom >= FAR_ZOOM {
        out.push(lod_title(session, card, paint));
    }
    // Zoomed out, the band its title floats in is its handle (as a card's
    // header is up close): say so with the hand, at every zoom.
    if paint.lod {
        let r = paint.cam.to_screen(card.rect);
        out.push(
            div()
                .absolute()
                .left(px(r.x))
                .top(px(r.y))
                .w(px(r.w))
                .h(px((paint.card_header * paint.cam.zoom).max(6.)))
                .cursor(gpui::CursorStyle::OpenHand)
                .into_any_element(),
        );
    }
}

/// Zoomed out: the session's title floating over its constellation, in
/// readable, zoom-independent text truncated to its width.
fn lod_title(session: &Session, card: Animated, paint: &Paint) -> AnyElement {
    let theme = paint.theme;
    let r = paint.cam.to_screen(card.rect);
    let header = paint.card_header * paint.cam.zoom;
    let band = header.max(LOD_TEXT + 9.);
    if r.w < 16. {
        return div().into_any_element();
    }
    let size = TITLE_TEXT;
    // The form `place_labels` chose: the whole name (with its labels when
    // there's room), a shorter whole form, or none (its dot, and the name
    // on hover).
    let placed = paint.plan.get(LabelKey::Session(session.id));
    let form = placed.and_then(|p| p.form.as_ref());
    let width = form.map_or(TITLE_EXTRA, |f| f.width + TITLE_EXTRA);
    let x = r.x + r.w / 2. - width / 2.;
    let labels: Vec<&String> = form
        .filter(|f| f.chips)
        .and_then(|_| paint.annotation(crate::model::Subject::Session(session.id)))
        .map(|a| a.labels.iter().take(2).collect())
        .unwrap_or_default();
    let hovered = paint.hovered == Some(&HoverTitle::Session(session.id));
    let needs_hover = placed.is_some_and(labels::Placed::needs_hover);
    div()
        .absolute()
        .left(px(x))
        // Bottom-aligned with the header area, so when the header is shorter
        // than the text it rises above the card instead of covering stars.
        .top(px(r.y + header - band))
        .w(px(width))
        .h(px(band.min(r.h)))
        .opacity(card.opacity)
        .font_family(UI_FONT)
        .text_size(px(size))
        .line_height(px(band.min(r.h)))
        .text_color(theme.text)
        .flex()
        .justify_center()
        .items_center()
        .gap(px(6.))
        // The first branch's own state, like its header at full size: the
        // session's roll-up (amber when any fork needs you) made "Design
        // token refresh" amber here and grey up close. Forks that need you
        // show on their own dots just below.
        .child(star_dot(
            match &session.body {
                SessionBody::Agent(agent) => agent.root.status,
                SessionBody::Terminal(_) => session.status,
            },
            7.,
            theme,
        ))
        .when_some(form, |d, f| {
            d.child(div().whitespace_nowrap().child(f.text.clone()))
        })
        .when(!labels.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .gap(px(4.))
                    .children(labels.into_iter().map(|l| label_chip(l, 1., theme))),
            )
        })
        .when(needs_hover && hovered, |d| {
            let est = paint.widths.width(&session.title, size) + 16.;
            d.child(hover_label(
                session.title.clone().into(),
                size,
                width / 2. - est / 2.,
                theme,
            ))
        })
        .into_any_element()
}

/// Zoomed out, does an inner group's name fit its header band? (The
/// outermost group always shows its name.)
fn inner_title_fits(z: f32) -> bool {
    let size = (15. * z).max(LOD_TEXT);
    LayoutConfig::default().cluster_header * z >= size * 1.15 + 2.
}

/// The widest a far-out name may be under its star.
const FAR_NAME_MAX: f32 = 160.;

/// Where a far-out star's status word goes (its top-left): below the star,
/// else above or to its right, whichever first covers no other star. None
/// when each does (the ring still marks it, and the top bar counts it).
/// Never to its left: far out, group names sit there.
fn far_word_spot(
    (sx, sy): (f32, f32),
    core: f32,
    (w, h): (f32, f32),
    stars: &[(f32, f32)],
) -> Option<(f32, f32)> {
    let spots = [
        (sx - w / 2., sy + core + 3.),
        (sx - w / 2., sy - core - 3. - h),
        (sx + core + 4., sy - h / 2.),
    ];
    let clear = |(x, y): (f32, f32)| {
        !stars_between(stars, y - 4., y + h + 4.)
            .iter()
            .any(|&(px_, py_)| {
                // Itself (the list is where layout puts stars; this one may be
                // a few pixels along its animation).
                (px_ - sx).abs() + (py_ - sy).abs() > core + 4.
                // A star (about 3pt across) touching the box, with a little
                // room; more than that caught the star's own row.
                && px_ > x - 5.
                && px_ < x + w + 5.
            })
    };
    spots.into_iter().find(|s| clear(*s))
}

/// How wide a star's caption may be: its own column, or the gap to the
/// nearest star beside it on the same band (captions are centred, so each
/// reaches halfway: two neighbours' never meet), at most 280px.
/// The stars (sorted by y, as `Paint::stars` is) with `y0 < y < y1`.
fn stars_between(stars: &[(f32, f32)], y0: f32, y1: f32) -> &[(f32, f32)] {
    let from = stars.partition_point(|&(_, y)| y <= y0);
    let to = stars.partition_point(|&(_, y)| y < y1);
    &stars[from..to.max(from)]
}

fn caption_width(r: Rect, stars: &[(f32, f32)]) -> f32 {
    let own = r.w.max(60.);
    let (sx, sy) = star_point(r);
    let band = 3. * (LOD_TEXT + 4.);
    let nearest = stars_between(stars, sy - band, sy + band)
        .iter()
        .filter(|(x, _)| (x - sx).abs() > 0.5)
        .map(|(x, _)| (x - sx).abs())
        .fold(f32::INFINITY, f32::min);
    if nearest.is_finite() {
        (nearest - 12.).min(280.).max(own)
    } else {
        // Alone on its band: room for a full name (a wider column keeps
        // its width: `clamp` would panic).
        if own >= 280. {
            own
        } else {
            own.clamp(200., 280.)
        }
    }
}

/// Where a session's title sits zoomed out, as placed (`area_reach`).
#[derive(Clone, Copy)]
struct TitleSpot {
    /// Centre and top of its card, on screen.
    x: f32,
    top: f32,
    /// Half the width its title (dot and name, as placed) takes.
    need: f32,
}

/// Width a zoomed-out session title takes besides its name: padding, its
/// dot and the gap after it, padding.
const TITLE_EXTRA: f32 = 8. + 7. + 6. + 8.;
/// Text size of zoomed-out session titles.
const TITLE_TEXT: f32 = LOD_TEXT + 2.;
/// Label chips' text size, and the room each takes besides its text.
const CHIP_TEXT: f32 = 10.5;
const CHIP_PAD: f32 = 16.;

/// When a working branch has been at it a minute or more, for how long.
fn running_for(
    session: SessionId,
    frame: &NodeFrame,
    marks: &HashMap<Target, OutputMark>,
) -> Option<std::time::Duration> {
    marks
        .get(&Target {
            session,
            node: frame.id,
        })
        .and_then(|m| m.running)
        .map(|t| t.elapsed())
        .filter(|d| frame.status.is_live() && d.as_secs() >= 60)
}

/// The state word under a zoomed-out star.
fn star_word(frame: &NodeFrame, running_for: Option<std::time::Duration>) -> SharedString {
    if frame.needs_input() {
        "needs input".into()
    } else if frame.in_background() {
        "background".into()
    } else if let Some(d) = running_for {
        format!("{} · {}", frame.status.label(), duration_short(d)).into()
    } else {
        frame.status.label().into()
    }
}

/// Lines under a zoomed-out star for its latest words (0–2): what its box
/// has room for below the name and state.
fn star_room(r: Rect) -> usize {
    let line_h = LOD_TEXT + 4.;
    ((r.h - 24. - 2. * line_h) / line_h).floor().clamp(0., 2.) as usize
}

/// What the middle band needs to place its labels.
struct PlanInput<'a> {
    sessions: &'a [crate::layout::SessionFrame],
    board: &'a Board,
    cam: &'a Camera,
    /// The world rect on screen.
    visible: Rect,
    card_header: f32,
    selected: Option<&'a Target>,
    stars: &'a [(f32, f32)],
    marks: &'a HashMap<Target, OutputMark>,
    /// Whether a branch shows a name (`Paint::branch_name`).
    named: &'a dyn Fn(&NodeFrame) -> bool,
    hover_titles: bool,
    widths: &'a dyn labels::Widths,
    previous: &'a HashMap<LabelKey, usize>,
}

/// Zoomed out (the middle band): every session title, branch name and
/// branch's latest words on screen, placed by importance (`labels`). What
/// needs you is placed first and keeps its whole name; a neighbour steps
/// down to a shorter whole form or drops its name (shown on hover).
fn place_labels(input: &PlanInput) -> labels::Plan {
    use labels::{Anchor, Candidate};
    let PlanInput {
        cam, widths, board, ..
    } = *input;
    let z = cam.zoom;
    let margin = 200. / z;
    let near = Rect::new(
        input.visible.x - margin,
        input.visible.y - margin,
        input.visible.w + 2. * margin,
        input.visible.h + 2. * margin,
    );
    let line_h = LOD_TEXT + 4.;
    let header = input.card_header * z;
    let mut names = Vec::new();
    // Sessions with labels, and the room those take.
    let mut chip_room = Vec::new();
    // Branches with words to show: (key, star x, lines, rank).
    let mut glimpses = Vec::new();
    for s in input.sessions.iter().filter(|s| s.rect.intersects(&near)) {
        let Some(session) = board.session(s.id) else {
            continue;
        };
        let r = cam.to_screen(s.rect);
        let selected = input.selected.is_some_and(|t| t.session == s.id);
        if r.w >= 16. {
            let forms = labels::forms(
                &session.title,
                TITLE_TEXT,
                360. - TITLE_EXTRA,
                1,
                !input.hover_titles,
                widths,
            );
            // Its labels follow a whole name when there's room for both.
            let chips: f32 = board
                .annotations
                .iter()
                .find(|a| a.subject == crate::model::Subject::Session(s.id))
                .map_or(0., |a| {
                    a.labels
                        .iter()
                        .take(2)
                        .map(|l| widths.width(l, CHIP_TEXT) + CHIP_PAD + 4.)
                        .sum()
                });
            if chips > 0. {
                chip_room.push((s.id, chips));
            }
            let band = header.max(LOD_TEXT + 9.);
            names.push(Candidate {
                key: LabelKey::Session(s.id),
                rank: (
                    labels::priority(session.status.needs_input(), selected, session.status),
                    0,
                ),
                anchor: Anchor::Above {
                    x: r.x + r.w / 2.,
                    y: r.y + header,
                },
                line_h: band.min(r.h),
                extra: TITLE_EXTRA,
                min_w: 0.,
                fixed_lines: 0,
                forms,
                forced: false,
                named: true,
            });
        }
        for n in &s.nodes {
            let r = cam.to_screen(n.rect);
            if r.w < 48. {
                continue;
            }
            let (sx, sy) = star_point(r);
            let room = star_room(r);
            let named = (input.named)(n);
            let word = star_word(n, running_for(s.id, n, input.marks));
            // A worktree's name follows its logo.
            let extra = if n.worktree { LOD_TEXT + 4. } else { 0. };
            let lines = if room >= 1 && !n.worktree { 2 } else { 1 };
            let forms = if named {
                labels::forms(
                    &n.label,
                    LOD_TEXT,
                    260. - extra,
                    lines,
                    !input.hover_titles,
                    widths,
                )
            } else {
                Vec::new()
            };
            let rank = labels::priority(
                n.needs_input(),
                input.selected
                    == Some(&Target {
                        session: s.id,
                        node: n.id,
                    }),
                n.status,
            );
            names.push(Candidate {
                key: LabelKey::Branch(s.id, n.id),
                rank: (rank, 1),
                anchor: Anchor::Below {
                    x: sx,
                    y: sy + star_core(n) + 6.,
                },
                line_h,
                extra,
                min_w: widths.width(&word, LOD_TEXT) + 4.,
                // Its state always shows.
                fixed_lines: 1,
                forms,
                forced: true,
                named,
            });
            if room > 0 && !n.preview.is_empty() {
                glimpses.push((s.id, n, sx, room, rank));
            }
        }
    }
    let mut plan = labels::Plan::default();
    plan.place(names, input.stars, input.previous);
    // Labels after a whole name, where they fit once every name has room.
    for (id, chips) in chip_room {
        let key = LabelKey::Session(id);
        if let Some(form) = plan
            .get(key)
            .and_then(|p| p.form.clone())
            .filter(|f| f.whole)
        {
            plan.grow(
                key,
                labels::Form {
                    width: form.width + 6. + chips,
                    chips: true,
                    ..form
                },
                TITLE_EXTRA,
            );
        }
    }
    // Latest words last, in what room the names left; a name on two
    // lines takes one of theirs.
    let words = glimpses
        .into_iter()
        .filter_map(|(session, n, sx, room, rank)| {
            let name = plan.get(LabelKey::Branch(session, n.id))?;
            let left = room - name.form.as_ref().map_or(0, |f| f.lines.saturating_sub(1));
            let mut forms: Vec<labels::Form> = Vec::new();
            for (lines, width) in [(2, 240.), (2, 170.), (1, 240.), (1, 170.), (1, 110.)] {
                if lines > left {
                    continue;
                }
                let text = labels::excerpt(&n.preview, LOD_TEXT, width, lines, widths);
                let form = labels::Form {
                    width: text
                        .iter()
                        .map(|l| widths.width(l, LOD_TEXT))
                        .fold(0., f32::max),
                    lines: text.len(),
                    text: text.join("\n").into(),
                    whole: true,
                    chips: false,
                };
                if !forms.iter().any(|f| f.text == form.text) {
                    forms.push(form);
                }
            }
            Some(Candidate {
                key: LabelKey::Preview(session, n.id),
                rank: (rank, 0),
                anchor: Anchor::Below {
                    x: sx,
                    y: name.rect.bottom(),
                },
                line_h,
                extra: 4.,
                min_w: 0.,
                fixed_lines: 0,
                forms,
                forced: false,
                named: false,
            })
        })
        .collect();
    plan.place(words, input.stars, input.previous);
    plan
}

/// A group's zoomed-out name: the longest whole form that fits across it
/// (`labels::forms`), or `None` (hidden, shown on hover).
fn cluster_name(
    frame: &ClusterFrame,
    width: f32,
    z: f32,
    hover_titles: bool,
    widths: &dyn labels::Widths,
) -> Option<labels::Form> {
    let outermost = frame.path.len() == 1;
    let size = (15. * z).max(LOD_TEXT + if outermost { 1. } else { 0. });
    let pad = (16. * z).max(6.);
    let medium = labels::Medium(widths);
    let widths: &dyn labels::Widths = if outermost { &medium } else { widths };
    labels::forms(
        &frame.title,
        size,
        width - 2. * pad,
        1,
        !hover_titles,
        widths,
    )
    .into_iter()
    .next()
}

/// How far (screen px) the zoomed-out titles of the sessions inside a
/// group's screen rect `r` reach past its left and right edges. A title is
/// screen-sized and centred over its card, so over a narrow card at the
/// group's edge it ran out of the swarm's area ("Profile cold start"'s dot
/// sat outside perf-sweep at 25%).
fn area_reach(r: Rect, titles: &[TitleSpot]) -> (f32, f32) {
    const MARGIN: f32 = 6.;
    const MOST: f32 = 160.;
    let (left, right) = titles
        .iter()
        .filter(|t| t.x >= r.x && t.x <= r.x + r.w && t.top >= r.y && t.top <= r.y + r.h)
        .fold((0f32, 0f32), |(l, rt), t| {
            (
                l.max(r.x - (t.x - t.need - MARGIN)),
                rt.max(t.x + t.need + MARGIN - (r.x + r.w)),
            )
        });
    (left.clamp(0., MOST), right.clamp(0., MOST))
}

/// The widest left reach among areas whose left edge is at `x` (to a
/// pixel), so a column of areas grows its left edge together.
fn aligned_reach(x: f32, areas: &[(f32, f32)]) -> f32 {
    areas
        .iter()
        .filter(|(ax, _)| (ax - x).abs() < 1.)
        .map(|(_, reach)| *reach)
        .fold(0., f32::max)
}

/// A cluster's on-screen width.
fn r_w(a: Animated, cam: &Camera) -> f32 {
    cam.to_screen(a.rect).w
}

/// A name that didn't fit, shown whole over the sky while it's the
/// innermost hovered thing (see `HoverTitle`).
fn hover_label(text: SharedString, size: f32, left: f32, theme: &Theme) -> gpui::Div {
    div()
        .absolute()
        .left(px(left))
        .top(px(-(size * 1.6 + 6.)))
        .px(px(8.))
        .py(px(3.))
        .rounded(px(6.))
        .bg(theme.surface_raised)
        .border_1()
        .border_color(theme.border_strong)
        .text_size(px(size))
        .line_height(px(size * 1.3))
        .text_color(theme.text)
        .whitespace_nowrap()
        .child(text)
}

/// Absolutely position a div at an animated world rect.
fn placed(a: Animated, cam: &Camera) -> gpui::Div {
    let s = cam.to_screen(a.rect);
    div()
        .absolute()
        .left(px(s.x))
        .top(px(s.y))
        .w(px(s.w))
        .h(px(s.h))
        .when(a.opacity < 0.999, |d| d.opacity(a.opacity))
}

/// A swarm's loop as shown in its cluster header.
struct Rail {
    swarm: SwarmId,
    goal_missing: bool,
    /// A check command waiting for approval.
    approval: Option<SharedString>,
    status: SharedString,
    state: Option<RunState>,
    /// Its plan is open: the side panel has Plan/Start and the Goal card
    /// shows the goal, so the header doesn't repeat them.
    planning: bool,
}

fn render_rail(rail: &Rail, z: f32, theme: &Theme) -> impl IntoElement {
    let button = |label: &'static str, control: LoopControl, color: Hsla| {
        let action = ControlLoop(rail.swarm, control);
        let tip = match control {
            LoopControl::Start => "Start the loop: run the plan until its check passes",
            LoopControl::Pause => "Pause after the current step",
            LoopControl::Resume => "Resume the loop",
            LoopControl::Stop => "Stop the loop",
            LoopControl::Approve => "Let the loop run this check command",
        };
        div()
            .id(SharedString::from(format!("loop-{}-{label}", rail.swarm)))
            .flex_none()
            .px(px(7. * z))
            .rounded(px(4. * z))
            .border(px(z.max(0.5)))
            .border_color(color)
            .text_color(color)
            .cursor_pointer()
            .hover(|d| d.bg(color.opacity(0.15)))
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
            .tooltip(crate::tooltip::tip(tip))
            .child(label)
    };
    let accent = theme.accent;
    let muted = theme.text_muted;
    let danger = theme.status(Status::Failed);
    let running = rail.state == Some(RunState::Running);
    let color = if running { accent } else { muted };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6. * z))
        .text_size(px(11. * z))
        // Named as a loop, with what it does on hover: "↺ Repeat until done
        // · not started" alone read as a stray status nobody could place.
        .child(
            div()
                .id(SharedString::from(format!("loop-status-{}", rail.swarm)))
                .text_color(color)
                .tooltip(crate::tooltip::tip(
                    "This swarm's loop: Start runs rounds of its agents toward the \
                     goal until it's done or hits a limit; Plan shows and edits the steps",
                ))
                .child(format!("↺ Loop: {}", rail.status)),
        )
        .when(!rail.planning, |d| {
            d.child({
                let action = TogglePlanning(rail.swarm);
                div()
                    .id(SharedString::from(format!("plan-{}", rail.swarm)))
                    .flex_none()
                    .px(px(7. * z))
                    .rounded(px(4. * z))
                    .border(px(z.max(0.5)))
                    .border_color(muted)
                    .text_color(muted)
                    .cursor_pointer()
                    .hover(|d| d.bg(muted.opacity(0.15)))
                    .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
                    .tooltip(crate::tooltip::tip(
                        "Edit the loop's plan: steps, check command, limits",
                    ))
                    .child("✎ Plan")
            })
        })
        .when_some(rail.approval.clone(), |d, command| {
            d.child(
                div()
                    .text_color(theme.status(Status::Blocked))
                    .child(format!("$ {command}")),
            )
            .child(button(
                "Approve check",
                LoopControl::Approve,
                theme.status(Status::Blocked),
            ))
        })
        .map(|d| match &rail.state {
            None | Some(RunState::Finished(_)) if rail.planning => d,
            None | Some(RunState::Finished(_)) => {
                d.child(button("▶ Start", LoopControl::Start, accent))
            }
            Some(RunState::Running) => d
                .child(button("⏸ Pause", LoopControl::Pause, muted))
                .child(button("■ Stop", LoopControl::Stop, danger)),
            Some(RunState::Paused) => d
                .child(button("▶ Resume", LoopControl::Resume, accent))
                .child(button("■ Stop", LoopControl::Stop, danger)),
        })
}

#[allow(clippy::too_many_arguments)]
fn render_cluster(
    frame: &ClusterFrame,
    a: Animated,
    cam: &Camera,
    theme: &Theme,
    rails: &HashMap<SwarmId, Rail>,
    lod: bool,
    // Titles on hover: None when off; else whether this cluster is the one
    // whose hidden name is shown.
    hover: Option<bool>,
    annotations: &[crate::model::Annotation],
    // The swarm's coloured glow (Settings → Swarm glow).
    glow: bool,
    // Zoomed out: how far (screen px, left and right) its sessions' titles
    // reach past its edges; its area grows to hold them (`area_reach`).
    reach: (f32, f32),
    widths: &dyn labels::Widths,
) -> AnyElement {
    let (hover_titles, hovered) = (hover.is_some(), hover.unwrap_or(false));
    let z = cam.zoom;
    let rail = match frame.key {
        ClusterKey::Swarm(Some(id)) => rails.get(&id),
        _ => None,
    };

    if lod {
        // Zoomed out: just the name, at a size that stays readable. Where
        // the header band is too short for it, inner clusters drop their
        // name (the outermost keeps it, overhanging slightly).
        let outermost = frame.path.len() == 1;
        // The outermost group leads: a step larger and heavier.
        let size = (15. * z).max(LOD_TEXT + if outermost { 1. } else { 0. });
        let band = LayoutConfig::default().cluster_header * z;
        let fits = if outermost {
            band >= size * 1.15 + 2.
        } else {
            inner_title_fits(z)
        };
        let pad = (16. * z).max(6.);
        // A name cut down to "Pr…" says nothing: when it won't fit across
        // the cluster, hide it and show it whole on hover instead.
        // Stars only (no captions) and the name can't fit its band: beside
        // the group, to its left and whole (over the band it sat on the
        // group's first stars). With captions, centred over the group still
        // has room, and keeps its labels.
        let beside = outermost && !fits && z < FAR_ZOOM;
        // The longest whole form of its name that fits across it; none
        // (hidden, whole on hover) rather than "Pr…".
        let name = (fits || outermost)
            .then(|| cluster_name(frame, r_w(a, cam), z, hover_titles, widths))
            .flatten()
            .filter(|_| !beside);
        let hidden = !beside && hover_titles && name.as_ref().is_none_or(|f| !f.whole);
        let name_w = widths.medium(&frame.title, size) + 4.;
        return placed(a, cam)
            .rounded(px(14. * z))
            // Not clipped: the nebula fades out past the cluster's edge.
            .font_family(UI_FONT)
            .children(nebula(frame, a, cam, theme, reach).filter(|_| glow))
            .when(beside, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(-(name_w + 10.)))
                        .top(px(0.))
                        .w(px(name_w))
                        .text_right()
                        .text_size(px(size))
                        .line_height(px(size * 1.15))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .whitespace_nowrap()
                        .child(frame.title.clone()),
                )
            })
            // Name and labels centred over the group, like the names of
            // the dots under it (left-aligned, the header sat apart from a
            // lone centred dot).
            .when_some(name, |d, name| {
                let labels: Vec<SharedString> = match frame.path.as_slice() {
                    [ClusterKey::Swarm(Some(id))] => annotations
                        .iter()
                        .find(|a| a.subject == crate::model::Subject::Swarm(*id))
                        .map(|an| an.labels.iter().take(2).cloned().map(Into::into).collect())
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                // Labels only beside the whole name, when they fit.
                let need: f32 = labels
                    .iter()
                    .map(|l| widths.width(l, CHIP_TEXT) + CHIP_PAD + 4.)
                    .sum::<f32>()
                    + name.width
                    + 2. * pad
                    + 10.;
                let labels = if name.whole && r_w(a, cam) >= need {
                    labels
                } else {
                    Vec::new()
                };
                d.child(
                    div()
                        .w_full()
                        .px(px(pad))
                        .pt(px(((band - size * 1.15) / 2.).max(2.)))
                        .flex()
                        .justify_center()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(size))
                                .line_height(px(size * 1.15))
                                .when(outermost, |d| d.font_weight(gpui::FontWeight::MEDIUM))
                                .text_color(theme.text)
                                .whitespace_nowrap()
                                .child(name.text.clone()),
                        )
                        .when(!labels.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .gap(px(4.))
                                    .children(labels.iter().map(|l| label_chip(l, 1., theme))),
                            )
                        }),
                )
            })
            .when(hidden && hovered, |d| {
                d.child(hover_label(frame.title.clone(), size, pad, theme))
            })
            .into_any_element();
    }

    // A group running off the left edge keeps its header on screen (like a
    // sticky section header): "auth-rewrite", not "uth-rewrite". It stops
    // short of the group's right edge so it never leaves its group.
    let r = cam.to_screen(a.rect);
    let stick = (-r.x).clamp(0., (r.w - 240. * z).max(0.));
    // An untitled group (sessions outside any swarm) has no header row:
    // a bare "1 session" said nothing.
    let titled = !frame.title.is_empty();
    // A group inside a swarm (a worktree): a small label naming it, not a
    // second title row competing with the swarm's.
    let inner = frame.path.len() > 1;
    placed(a, cam)
        .rounded(px(14. * z))
        // Not clipped: the nebula fades out past the cluster's edge.
        .font_family(UI_FONT)
        .children(nebula(frame, a, cam, theme, reach).filter(|_| glow))
        .when(titled && inner, |d| {
            let worktree = matches!(frame.key, ClusterKey::Worktree(Some(_)));
            d.child(
                div()
                    .id(SharedString::from(format!("inner-{:?}", frame.path)))
                    .flex()
                    .items_center()
                    .gap(px(6. * z))
                    .pl(px(16. * z + stick))
                    .pr(px(16. * z))
                    .pt(px(6. * z))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_size(px(12. * z))
                    .when(worktree, |d| {
                        d.child(
                            gpui::svg()
                                .path(crate::assets::GIT_ICON)
                                .flex_none()
                                .size(px(12. * z))
                                .text_color(theme.text_muted),
                        )
                    })
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_muted)
                            .child(frame.title.clone()),
                    )
                    .child(
                        div()
                            .text_color(theme.text_faint)
                            .child(crate::model::plural(frame.session_count, "session")),
                    )
                    // Where it lives, on hover (the full path was a second
                    // headline).
                    .when_some(frame.subtitle.clone(), |d, path| {
                        d.tooltip(crate::tooltip::tip(path.to_string()))
                    }),
            )
        })
        .when(titled && !inner, |d| {
            d.child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8. * z))
                    .pl(px(16. * z + stick))
                    .pr(px(16. * z))
                    .pt(px(10. * z))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(
                        div()
                            .text_size(px(16. * z))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(frame.title.clone()),
                    )
                    // A swarm's labels (and a mark if it has a note).
                    .children(
                        match frame.path.as_slice() {
                            [ClusterKey::Swarm(Some(id))] => annotations
                                .iter()
                                .find(|a| a.subject == crate::model::Subject::Swarm(*id)),
                            _ => None,
                        }
                        .map(|a| annotation_marks(a, z, theme)),
                    )
                    .child(
                        div()
                            .text_size(px(11. * z))
                            .text_color(theme.text_faint)
                            .child(crate::model::plural(frame.session_count, "session")),
                    )
                    // The goal; while its plan is open the Goal card shows it.
                    .when_some(
                        frame
                            .subtitle
                            .clone()
                            .filter(|_| !rail.is_some_and(|r| r.planning)),
                        |d, sub| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .flex_shrink()
                                    .text_size(px(12. * z))
                                    .text_color(theme.text_muted)
                                    .truncate()
                                    .child(sub),
                            )
                        },
                    ),
            )
        })
        // Swarms get a row for their loop (layout reserves `rail_row`).
        .when_some(rail.filter(|_| frame.session_count == 0), |d, rail| {
            // An empty swarm: say what happens next.
            let (hint, action): (&str, Box<dyn Action>) = if rail.goal_missing {
                (
                    "No goal yet. Set one, then start the loop.",
                    Box::new(ComposeLoopText(rail.swarm, crate::loops::TextField::Goal)),
                )
            } else {
                // The rail right above has ▶ Start: no second button.
                (
                    "No sessions yet. ▶ Start runs the loop's first round here.",
                    Box::new(ControlLoop(rail.swarm, LoopControl::Start)),
                )
            };
            let button = rail.goal_missing;
            let label = "Set goal…";
            d.child(
                div()
                    .absolute()
                    .left(px(16. * z))
                    .right(px(16. * z))
                    .bottom(px(14. * z))
                    .flex()
                    .items_center()
                    .gap(px(8. * z))
                    .text_size(px(12. * z))
                    .text_color(theme.text_muted)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(div().min_w_0().truncate().child(hint))
                    .when(button, |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("empty-{}", rail.swarm)))
                                .flex_none()
                                .px(px(8. * z))
                                .rounded(px(4. * z))
                                .border(px(z.max(0.5)))
                                .border_color(theme.accent)
                                .text_color(theme.accent)
                                .cursor_pointer()
                                .hover(|d| d.bg(theme.accent.opacity(0.15)))
                                .on_click(move |_, window, cx| {
                                    window.dispatch_action(action.boxed_clone(), cx)
                                })
                                .child(label),
                        )
                    }),
            )
        })
        .when_some(rail, |d, rail| {
            d.child(
                div()
                    .flex()
                    .pl(px(16. * z + stick))
                    .pr(px(16. * z))
                    .pt(px(4. * z))
                    .overflow_hidden()
                    .child(render_rail(rail, z, theme)),
            )
        })
        .into_any_element()
}

/// A swarm's section area: a faint tint of its colour over the cluster's
/// whole rect, rounded, behind its sessions (outermost clusters only; inner
/// ones are just their label).
fn nebula(
    frame: &ClusterFrame,
    a: Animated,
    cam: &Camera,
    theme: &Theme,
    (left, right): (f32, f32),
) -> Option<gpui::Div> {
    if frame.path.len() != 1 {
        return None;
    }
    let r = cam.to_screen(a.rect);
    let hue = frame
        .title
        .bytes()
        .fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
    let color = theme.cluster_fill(hue);
    Some(
        div()
            .absolute()
            .left(px(-left))
            .top_0()
            .w(px((r.w + left + right).max(1.)))
            .h(px(r.h.max(1.)))
            .rounded(px((16. * cam.zoom).max(4.)))
            .bg(color),
    )
}

/// A status dot: a solid dot of its state's colour.
fn star_dot(status: Status, size: f32, theme: &Theme) -> impl IntoElement {
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .bg(theme.status(status))
}

#[allow(clippy::too_many_arguments)]
fn render_card(
    session: &Session,
    a: Animated,
    selected: bool,
    lod: bool,
    cam: &Camera,
    theme: &Theme,
    term_view: Option<&TermView>,
    annotation: Option<&crate::model::Annotation>,
    palette_keys: Option<&str>,
    card_header: f32,
    stars: &[(f32, f32)],
) -> AnyElement {
    let z = cam.zoom;
    let (detail, cost) = match &session.body {
        SessionBody::Agent(_) => agent_details(session).unwrap_or_default(),
        SessionBody::Terminal(term) => {
            let mut detail = match term_view.and_then(|v| v.title.clone()) {
                Some(title) => format!("{title} · {}", term.cwd),
                None => format!("{} · {}", term.shell, term.cwd),
            };
            match term.exit {
                Some(Some(code)) => detail.push_str(&format!(" · exited {code}")),
                Some(None) => detail.push_str(" · ended"),
                None => {}
            }
            (detail, None)
        }
    };

    let focused = term_view.is_some_and(|v| v.focused);
    // An agent session is a constellation, not a box: its title floats over
    // its branches, which are the cards. A terminal stays a solid card.
    let agent = matches!(session.body, SessionBody::Agent(_));
    let border = if selected || focused {
        // Softer than the selected branch's outline inside it.
        theme.selection.opacity(0.45)
    } else {
        theme.border
    };
    let card = placed(a, cam)
        .rounded(px(10. * z))
        .when(!agent, |d| {
            d.border(px(if selected { 2. } else { 1. }))
                .border_color(border)
                .bg(theme.surface)
        })
        .overflow_hidden()
        .font_family(UI_FONT);

    if lod {
        if agent {
            // Its title floats above (`lod_title`); its branches are stars.
            return card.into_any_element();
        }
        // A terminal zoomed out is a star like a branch, lit while its shell
        // runs: far out just the star at its centre; in the middle band the
        // star under its title, with its state and last lines beneath.
        let exit = match &session.body {
            SessionBody::Terminal(t) => t.exit,
            SessionBody::Agent(_) => None,
        };
        let alive = exit.is_none();
        let color = if alive {
            theme.status(Status::Running)
        } else {
            theme.text_faint
        };
        let r = cam.to_screen(a.rect);
        let middle = cam.zoom >= FAR_ZOOM;
        let header = card_header * cam.zoom;
        let (sx, sy) = if middle {
            (r.x + r.w / 2., r.y + header + 10f32.min(r.h / 2.))
        } else {
            (r.x + r.w / 2., r.y + r.h / 2.)
        };
        let core = 3.;
        let star = div()
            .absolute()
            .left(px(sx - core))
            .top(px(sy - core))
            .size(px(core * 2.))
            .rounded_full()
            .bg(color);
        let label = (middle && r.w >= 48.).then(|| {
            let word = match exit {
                None => "running".to_string(),
                Some(Some(code)) => format!("exited {code}"),
                Some(None) => "ended".to_string(),
            };
            let lines: Vec<String> = term_view
                .and_then(|v| v.screen.as_ref())
                .map(|screen| {
                    let mut out: Vec<String> = screen
                        .rows
                        .iter()
                        .rev()
                        .filter_map(|row| readable_line(&row.text))
                        .take(2)
                        .collect();
                    out.reverse();
                    out
                })
                .unwrap_or_default();
            let line_h = LOD_TEXT + 4.;
            // As wide as its card at most, and never past halfway to the
            // star beside it: a long last line ran into the next caption.
            let width =
                caption_width(Rect::new(sx - 30., sy - 10., 60., 20.), stars).min(r.w.max(60.));
            div()
                .absolute()
                .left(px(sx - width / 2.))
                .top(px(sy + core + 6.))
                .w(px(width))
                .flex()
                .flex_col()
                .items_center()
                .text_size(px(LOD_TEXT))
                .line_height(px(line_h))
                .font_family(UI_FONT)
                .child(
                    div()
                        .w(px(width))
                        .text_center()
                        .whitespace_nowrap()
                        .truncate()
                        .text_color(color)
                        .child(word),
                )
                .children(lines.into_iter().map(|line| {
                    div()
                        .w(px(width))
                        .text_center()
                        .whitespace_nowrap()
                        .truncate()
                        .font_family(mono_font())
                        .text_color(theme.text_faint)
                        .child(line)
                }))
        });
        return div()
            .absolute()
            .left_0()
            .top_0()
            .size_full()
            .opacity(a.opacity)
            .child(star)
            .children(label)
            .into_any_element();
    }

    // At full size an agent session's title is in its first branch's
    // header (`RootTitle`); its own card is only the area its branches share.
    if agent {
        return card.into_any_element();
    }
    // Like a group header, a session running off the left edge keeps its
    // title on screen (stopping short of the card's right edge).
    let left = cam.to_screen(a.rect);
    let stick = (-left.x).clamp(0., (left.w - 200. * z).max(0.));
    // Labels only while the whole title fits beside them: with the card
    // half off screen, the title shrank to "D" and its chips stayed whole.
    let marks = annotation.filter(|an| {
        let room = left.w - stick - (12. + 12. + 8. + 8.) * z;
        let title_w = session.title.chars().count() as f32 * 14. * z * 0.55;
        title_w + marks_width(an, z) + 8. * z <= room
    });
    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8. * z))
        .h(px(44. * z))
        .pl(px(12. * z + stick))
        .pr(px(12. * z))
        .when(!agent, |d| {
            d.border_b_1()
                .border_color(theme.border)
                .bg(theme.surface_raised)
                .cursor(gpui::CursorStyle::OpenHand)
        })
        .whitespace_nowrap()
        .overflow_hidden()
        .child(star_dot(session.status, 8. * z, theme))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(14. * z))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text)
                .child(session.title.clone()),
        )
        .when(session.pinned, |d| {
            d.child(
                div()
                    .flex_none()
                    .text_size(px(11. * z))
                    .text_color(theme.text_faint)
                    .child("pinned"),
            )
        })
        .children(marks.map(|a| annotation_marks(a, z, theme)))
        // No kind badge: the body (branches or a terminal) says what it is.
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11. * z))
                .text_color(theme.text_faint)
                .truncate()
                .child(detail),
        )
        .when_some(cost, |d, cost| {
            d.child(
                div()
                    .flex_none()
                    .text_size(px(11. * z))
                    .text_color(theme.text_muted)
                    .child(cost),
            )
        });

    let card = card.flex().flex_col().child(header);
    match &session.body {
        SessionBody::Terminal(_) => card
            .child(render_terminal(
                session.id,
                term_view,
                cam,
                theme,
                palette_keys,
            ))
            .into_any_element(),
        // Agent nodes are positioned separately (see `render_node`).
        SessionBody::Agent(_) => card.into_any_element(),
    }
}

/// A header's text size on screen: its size at this zoom, but never under
/// 9px. Header text is one truncated line (never measured by layout), so
/// its state stays readable down to `LOD_ZOOM`, where the box shrinks.
fn legible(size: f32, z: f32) -> Pixels {
    px((size * z).max(9.))
}

/// An agent session's model (and live branch count) and its cost, kept
/// apart so a narrow header truncates the model, not the cost. No cost when
/// it's a list-price guess for a local model.
fn agent_details(session: &Session) -> Option<(String, Option<String>)> {
    let SessionBody::Agent(agent) = &session.body else {
        return None;
    };
    let live = agent.root.count_live();
    let mut detail = agent.model.clone();
    if live > 1 {
        detail.push_str(&format!(" · {live} live branches"));
    }
    let cost = agent
        .root
        .total_cost()
        .filter(|_| !crate::backend::costs_are_estimates())
        .map(|c| format!("${c:.2}"));
    Some((detail, cost))
}

/// The forms a session's model line can take, longest first, ending empty:
/// "claude-opus-5-5 · 2 live branches" → "opus 5.5 · 2 live branches" →
/// "opus 5.5 · 2 live" → "opus 5.5" → "". Always the short model name
/// (the full id is on hover): shortened only when crowded, the same model
/// read two ways on two cards.
fn model_forms(detail: &str) -> Vec<String> {
    let (model, rest) = match detail.split_once(" · ") {
        Some((m, r)) => (m, Some(r)),
        None => (detail, None),
    };
    let short = short_model(model);
    let mut forms = Vec::new();
    if let Some(rest) = rest {
        forms.push(format!("{short} · {rest}"));
        if let Some(n) = rest.strip_suffix(" live branches") {
            forms.push(format!("{short} · {n} live"));
        }
    }
    forms.push(short);
    forms.push(String::new());
    forms.dedup();
    forms
}

/// "claude-opus-5-5" → "opus 5.5", "claude-sonnet-4-20250514" → "sonnet 4";
/// any other model name is already its own short form.
fn short_model(model: &str) -> String {
    let Some(rest) = model.strip_prefix("claude-") else {
        return model.to_string();
    };
    let (mut words, mut version) = (Vec::new(), Vec::new());
    for part in rest.split('-') {
        if part.chars().all(|c| c.is_ascii_digit()) {
            // A date stamp isn't part of the name.
            if part.len() < 8 {
                version.push(part);
            }
        } else {
            words.push(part);
        }
    }
    let mut short = words.join(" ");
    if !version.is_empty() {
        short.push(' ');
        short.push_str(&version.join("."));
    }
    short
}

/// How wide the context meter draws: the bar, then "20% context".
fn context_width(fraction: f32, z: f32, word: bool, widths: &dyn labels::Widths) -> f32 {
    let pct = (fraction * 100.0).round() as u32;
    let text = if word {
        format!("{pct}% context")
    } else {
        format!("{pct}%")
    };
    27. * z + widths.width(&text, f32::from(legible(10., z)))
}

/// What the first branch of an agent session shows of the session in its
/// header at full size: the title band there replaced a row above it.
struct RootTitle<'a> {
    title: SharedString,
    pinned: bool,
    detail: String,
    cost: Option<String>,
    annotation: Option<&'a crate::model::Annotation>,
}

/// Label chips (the first few, then "+n") and ✎ when there's a note.
/// About how wide `annotation_marks` draws (chips, "+n", the note mark).
fn marks_width(a: &crate::model::Annotation, z: f32) -> f32 {
    let chips: f32 = a
        .labels
        .iter()
        .chain(a.auto_labels.iter())
        .take(3)
        .map(|l| (l.chars().count() as f32 * 10.5 * 0.55 + 16.) * z + 4. * z)
        .sum();
    let more = if a.labels.len() + a.auto_labels.len() > 3 {
        20. * z
    } else {
        0.
    };
    let note = if a.note.is_empty() { 0. } else { 18. * z };
    chips + more + note
}

/// How wide `annotation_marks` draws, measured: what's left beside it is
/// exact enough to choose the model's form by.
fn marks_measured(a: &crate::model::Annotation, z: f32, widths: &dyn labels::Widths) -> f32 {
    let all: Vec<&String> = a.labels.iter().chain(a.auto_labels.iter()).collect();
    let mut parts: Vec<f32> = all
        .iter()
        .take(3)
        .map(|l| widths.width(l, 10.5 * z) + 14. * z)
        .collect();
    if all.len() > 3 {
        parts.push(widths.width(&format!("+{}", all.len() - 3), 10. * z));
    }
    if !a.note.is_empty() {
        parts.push(widths.width("✎", 11. * z) + 6. * z);
    }
    parts.iter().sum::<f32>() + 4. * z * parts.len().saturating_sub(1) as f32
}

fn annotation_marks(a: &crate::model::Annotation, z: f32, theme: &Theme) -> gpui::Div {
    const SHOWN: usize = 3;
    // A person's labels first, then the metadata model's (fainter).
    let all: Vec<(&String, bool)> = a
        .labels
        .iter()
        .map(|l| (l, false))
        .chain(a.auto_labels.iter().map(|l| (l, true)))
        .collect();
    let more = all.len().saturating_sub(SHOWN);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4. * z))
        .children(all.into_iter().take(SHOWN).map(|(l, auto)| {
            let chip = label_chip(l, z, theme);
            if auto {
                // Fainter than yours, and italic; 0.75 keeps every hue above
                // 4.5:1 on the canvas (0.6 dropped some to 3.6).
                chip.opacity(0.75).italic()
            } else {
                chip
            }
        }))
        .when(more > 0, |d| {
            d.child(
                div()
                    .text_size(px(10. * z))
                    .text_color(theme.text_faint)
                    .child(format!("+{more}")),
            )
        })
        .when(!a.note.is_empty(), |d| {
            let subject = a.subject;
            d.child(
                div()
                    .id(SharedString::from(format!("note-{subject:?}")))
                    .px(px(3. * z))
                    .rounded(px(3. * z))
                    .text_size(px(11. * z))
                    .text_color(theme.text_muted)
                    .cursor_pointer()
                    .hover(|d| d.text_color(theme.text).bg(theme.surface_raised))
                    .tooltip(crate::tooltip::tip(note_tip(&a.note)))
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(Box::new(crate::commands::ToggleNote(subject)), cx)
                    })
                    .child("✎"),
            )
        })
}

/// What ✎ says on hover: that it's a note, how it starts, and that a
/// click opens it (on its own the mark explained nothing).
fn note_tip(note: &str) -> String {
    const MAX: usize = 60;
    let first = note
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let preview: String = if first.chars().count() > MAX {
        // Whole words: a word cut short reads like a typo.
        let cut: String = first.chars().take(MAX).collect();
        let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
        format!("{}…", cut.trim_end())
    } else {
        first.to_string()
    };
    if preview.is_empty() {
        "Note · click to open".to_string()
    } else {
        format!("Note: {preview} · click to open")
    }
}

/// One label as a chip, in its own steady hue.
fn label_chip(label: &str, z: f32, theme: &Theme) -> gpui::Div {
    // Neutral: on this board colour means state, and a hue per label put
    // amber, red, green and blue chips beside the status dots.
    div()
        .flex_none()
        .px(px(6. * z))
        .h(px(18. * z))
        .flex()
        .items_center()
        .rounded(px(9. * z))
        .border_1()
        .border_color(theme.chip_border)
        .bg(theme.chip_fill)
        .text_size(px(10.5 * z))
        .text_color(theme.chip_text)
        .whitespace_nowrap()
        .child(label.to_string())
}

/// An open note, over everything, under the header of what it's on
/// (screen rect `r`, header height `header`).
fn note_panel(
    subject: crate::model::Subject,
    note: &str,
    r: Rect,
    header: f32,
    z: f32,
    theme: &Theme,
) -> AnyElement {
    let width = (360. * z).min(r.w.max(260. * z));
    let button = |id: &str, label: &'static str, action: Box<dyn Action>| {
        div()
            .id(SharedString::from(format!("{id}-{subject:?}")))
            .px(px(6. * z))
            .rounded(px(4. * z))
            .text_size(px(11. * z))
            .text_color(theme.text_muted)
            .cursor_pointer()
            .hover(|d| d.text_color(theme.text).bg(theme.surface))
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
            .child(label)
    };
    div()
        .absolute()
        .left(px(r.x + 12. * z))
        .top(px(r.y + header))
        .w(px(width))
        .max_h(px(420. * z))
        .overflow_hidden()
        .shadow(vec![gpui::BoxShadow {
            color: gpui::hsla(0., 0., 0., 0.45),
            offset: point(px(0.), px(6. * z)),
            blur_radius: px(24. * z),
            spread_radius: px(0.),
        }])
        .flex()
        .flex_col()
        .gap(px(6. * z))
        .p(px(12. * z))
        // One elevation: it floats (raised surface and its shadow), no
        // border under the shadow and no coloured edge.
        .rounded(px(12. * z))
        .bg(theme.surface_raised)
        .font_family(UI_FONT)
        .child(
            div()
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_size(px(10. * z))
                        .text_color(theme.text_faint)
                        .child("NOTE"),
                )
                .child(button(
                    "note-edit",
                    "Edit",
                    Box::new(crate::commands::ComposeNote(subject)),
                ))
                .child(button(
                    "note-close",
                    "✕",
                    Box::new(crate::commands::ToggleNote(subject)),
                )),
        )
        .children(note.lines().map(|line| {
            // A blank line is a paragraph break, not a whole empty line.
            if line.trim().is_empty() {
                return div().h(px(2. * z));
            }
            div()
                .text_size(px(12.5 * z))
                .line_height(px(18. * z))
                .text_color(theme.text)
                .child(line.to_string())
        }))
        .into_any_element()
}

fn render_terminal(
    session: SessionId,
    view: Option<&TermView>,
    cam: &Camera,
    theme: &Theme,
    palette_keys: Option<&str>,
) -> impl IntoElement {
    let z = cam.zoom;
    let pad = LayoutConfig::default().terminal_padding;
    let body = div()
        .id(SharedString::from(format!("term-{session}")))
        .flex_1()
        .m(px(1.))
        .p(px(pad * z))
        .bg(theme.terminal_bg)
        .cursor(gpui::CursorStyle::IBeam)
        // Clicking a terminal puts the keyboard in it.
        .on_click(move |_, window, cx| {
            window.dispatch_action(FocusTerminal(session).boxed_clone(), cx)
        });
    let Some(view) = view else {
        return body.into_any_element();
    };
    let Some(screen) = view.screen.clone() else {
        return body
            .font_family(mono_font())
            .text_size(px(view.font_size * z))
            .text_color(theme.text_muted)
            .child(match palette_keys {
                Some(k) => format!("No shell running. Restart it from the command palette ({k})"),
                None => "No shell running. Restart it from the command palette".to_string(),
            })
            .into_any_element();
    };
    let cell = view.cell_width * z;
    let line_h = view.line_height * z;
    let size = view.font_size * z;
    let focused = view.focused;
    let cursor_on = view.cursor_on;
    let cursor_color = view.cursor;
    let grid_at = view.grid_at.clone();
    let grid = canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            grid_at
                .borrow_mut()
                .insert(session, (bounds.origin, cell, line_h));
            if size < 3.0 {
                return; // Too small to read; the card background stands in.
            }
            let base = crate::terminal::font();
            let color = |c: u32| -> Hsla { gpui::rgb(c).into() };
            let cursor_bounds = screen.cursor.map(|c| {
                let origin = point(
                    bounds.origin.x + px(cell * c.col as f32),
                    bounds.origin.y + px(line_h * c.row as f32),
                );
                let (w, h, dy) = match c.shape {
                    CursorKind::Block => (cell, line_h, 0.0),
                    CursorKind::Beam => ((2.0 * z).max(1.0), line_h, 0.0),
                    CursorKind::Underline => {
                        (cell, (2.0 * z).max(1.0), line_h - (2.0 * z).max(1.0))
                    }
                };
                (
                    Bounds::new(origin + point(px(0.), px(dy)), gpui::size(px(w), px(h))),
                    c.shape,
                )
            });
            // A focused block cursor sits behind its character.
            if focused
                && cursor_on
                && let Some((b, CursorKind::Block)) = cursor_bounds
            {
                window.paint_quad(gpui::fill(b, color(cursor_color)));
            }
            for (i, row) in screen.rows.iter().enumerate() {
                if row.runs.iter().all(|r| r.style.bg.is_none()) && row.text.trim().is_empty() {
                    continue;
                }
                let runs: Vec<gpui::TextRun> = row
                    .runs
                    .iter()
                    .map(|r| {
                        let mut font = base.clone();
                        if r.style.bold {
                            font.weight = gpui::FontWeight::BOLD;
                        }
                        if r.style.italic {
                            font.style = gpui::FontStyle::Italic;
                        }
                        let fg = color(r.style.fg);
                        gpui::TextRun {
                            len: r.len,
                            font,
                            color: fg,
                            background_color: r.style.bg.map(color),
                            underline: r.style.underline.then_some(gpui::UnderlineStyle {
                                thickness: px(1.),
                                color: Some(fg),
                                wavy: false,
                            }),
                            strikethrough: r.style.strike.then_some(gpui::StrikethroughStyle {
                                thickness: px(1.),
                                color: Some(fg),
                            }),
                        }
                    })
                    .collect();
                let line = window.text_system().shape_line(
                    row.text.clone().into(),
                    px(size),
                    &runs,
                    Some(px(cell)),
                );
                let origin = point(bounds.origin.x, bounds.origin.y + px(line_h * i as f32));
                let _ = line.paint_background(origin, px(line_h), window, cx);
                let _ = line.paint(origin, px(line_h), window, cx);
            }
            match cursor_bounds {
                Some((b, CursorKind::Block)) if !focused => window.paint_quad(gpui::outline(
                    b,
                    color(cursor_color),
                    gpui::BorderStyle::Solid,
                )),
                Some((b, CursorKind::Beam | CursorKind::Underline)) if !focused || cursor_on => {
                    window.paint_quad(gpui::fill(b, color(cursor_color)))
                }
                _ => {}
            }
        },
    )
    .size_full();
    // The resize grip (dragged via the canvas: `grip_at`).
    let grip = div()
        .id(SharedString::from(format!("grip-{session}")))
        .tooltip(crate::tooltip::tip("Drag to resize the terminal"))
        .absolute()
        .right(px(1.))
        .bottom(px(1.))
        .text_size(px(10. * z))
        .line_height(px(10. * z))
        .text_color(theme.text_faint)
        .child("◢");
    body.relative().child(grid).child(grip).into_any_element()
}

/// A terminal row as a short readable line for the zoomed-out preview:
/// prompt-theme glyphs (private-use icons, powerline arrows) dropped and
/// spaces collapsed. `None` for a blank row or a bare prompt ("❯", "$").
fn readable_line(text: &str) -> Option<String> {
    let kept: String = text
        .chars()
        .filter(|c| {
            let u = *c as u32;
            !(0xE000..=0xF8FF).contains(&u)
                && !(0xF0000..=0x10FFFF).contains(&u)
                && *c != '\u{FFFD}'
        })
        .collect();
    let line = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let meaningful = line.chars().filter(|c| c.is_alphanumeric()).count();
    (meaningful >= 2).then_some(line)
}

/// Where a zoomed-out branch's star sits in its (screen) rect: centred,
/// near the top, so a label fits beneath it.
/// Things a layout flip can hold still: each branch, keyed by (session,
/// branch), and each terminal (a session without branches), by (session,
/// None).
fn anchors(scene: &Scene) -> impl Iterator<Item = ((SessionId, Option<NodeId>), Rect)> + '_ {
    scene.sessions.iter().flat_map(|s| {
        let whole = s.nodes.is_empty().then_some(((s.id, None), s.rect));
        whole
            .into_iter()
            .chain(s.nodes.iter().map(move |n| ((s.id, Some(n.id)), n.rect)))
    })
}

/// What's drawn (branches, terminals, swarm headers), not the layout's
/// reserved width, so a small window isn't lopsided: what zoom-to-fit
/// frames.
fn drawn_bounds(scene: &Scene) -> Rect {
    scene
        .sessions
        .iter()
        .flat_map(|s| {
            // Node rects are already in board coordinates.
            let nodes: Vec<Rect> = s.nodes.iter().map(|n| n.rect).collect();
            if nodes.is_empty() {
                vec![s.rect]
            } else {
                nodes
            }
        })
        .chain(
            scene
                .clusters
                .iter()
                .map(|c| Rect::new(c.rect.x, c.rect.y, 1., 1.)),
        )
        .reduce(|a, b| {
            let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
            let (x1, y1) = (a.right().max(b.right()), a.bottom().max(b.bottom()));
            Rect::new(x0, y0, x1 - x0, y1 - y0)
        })
        .unwrap_or(scene.bounds)
}

/// The Git logo, `size` square: marks a branch named for its worktree.
/// Muted, not Git's orange: on a canvas where colour means state, an
/// orange-red mark read as "failed".
/// Hover says what it means (the help sheet's "Worktree").
fn git_icon(id: crate::model::NodeId, size: f32, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("git-icon-{}", id.0)))
        .flex_none()
        .tooltip(crate::tooltip::tip(
            "Worktree: its own checkout of the repository, so agents don't collide",
        ))
        .child(
            gpui::svg()
                .path(crate::assets::GIT_ICON)
                .size(px(size))
                .text_color(theme.text_muted),
        )
}

/// Distance between two rects' centres.
fn distance(a: Rect, b: Rect) -> f32 {
    let (ax, ay) = (a.x + a.w / 2., a.y + a.h / 2.);
    let (bx, by) = (b.x + b.w / 2., b.y + b.h / 2.);
    ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt()
}

/// The place nearest `from` going `dir`: it must lie wholly past `from`'s
/// edge that way (a taller card beside it isn't "below" it), and straying
/// sideways costs double, so ↓ prefers what's straight below over what's
/// below and far across.
fn neighbor<T: Clone>(
    from: Rect,
    places: &[(T, Rect)],
    dir: crate::commands::Direction,
) -> Option<T> {
    use crate::commands::Direction;
    // How far apart two spans are (0 when they overlap).
    let apart = |a0: f32, a1: f32, b0: f32, b1: f32| (b0 - a1).max(a0 - b1).max(0.);
    places
        .iter()
        .filter(|(_, r)| *r != from)
        .filter_map(|(t, r)| {
            let (gap, across) = match dir {
                Direction::Right => (
                    r.x - from.right(),
                    apart(from.y, from.bottom(), r.y, r.bottom()),
                ),
                Direction::Left => (
                    from.x - r.right(),
                    apart(from.y, from.bottom(), r.y, r.bottom()),
                ),
                Direction::Down => (
                    r.y - from.bottom(),
                    apart(from.x, from.right(), r.x, r.right()),
                ),
                Direction::Up => (
                    from.y - r.bottom(),
                    apart(from.x, from.right(), r.x, r.right()),
                ),
            };
            (gap >= -1.).then_some((t, gap.max(0.) + 2. * across))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(t, _)| t.clone())
}

fn star_point(r: Rect) -> (f32, f32) {
    (r.x + r.w / 2., r.y + 10f32.min(r.h / 2.))
}

/// A star's core radius: 2.2px for an empty branch, up to ~5px for a long
/// one.
fn star_core(frame: &NodeFrame) -> f32 {
    let lines: usize = frame.entries.iter().map(|e| e.lines.len()).sum();
    2.2 + (lines as f32).sqrt().min(12.) * 0.24
}

/// The box a star's caption (name, state, latest words) takes on screen,
/// as placed, so lines to its children can keep out of the words.
fn star_caption_box(session: SessionId, frame: &NodeFrame, r: Rect, paint: &Paint) -> Option<Rect> {
    let name = paint.plan.get(LabelKey::Branch(session, frame.id))?;
    let words = paint
        .plan
        .get(LabelKey::Preview(session, frame.id))
        .filter(|p| p.form.is_some());
    let (sx, sy) = star_point(r);
    let y = sy + star_core(frame) + 6.;
    let (w, h) = match words {
        Some(p) => (name.rect.w.max(p.rect.w), name.rect.h + p.rect.h),
        None => (name.rect.w, name.rect.h),
    };
    let w = w + 8.;
    Some(Rect::new(sx - w / 2., y - 2., w, h + 6.))
}

/// Where a zoomed-out line to a child star at `(tx, ty)` leaves its parent
/// star (`r`, on screen): under the parent's caption when there's room,
/// else from the caption's side nearest the child, so it never crosses the
/// words.
fn star_line_start(
    session: SessionId,
    frame: &NodeFrame,
    r: Rect,
    paint: &Paint,
    (tx, ty): (f32, f32),
) -> (f32, f32) {
    let (sx, sy) = star_point(r);
    let Some(cap) = star_caption_box(session, frame, r, paint) else {
        return (sx, sy);
    };
    if cap.bottom() < ty - 8. {
        return (sx, cap.bottom());
    }
    let y = cap.y + cap.h / 2.;
    if tx < cap.x {
        (cap.x, y)
    } else if tx > cap.right() {
        (cap.right(), y)
    } else {
        (sx, sy)
    }
}

/// A branch seen from far away: a star whose size is how much it has
/// produced and whose colour is its state, with (in the middle band) its
/// name, state and latest line beneath it. No box.
fn render_star(
    session: SessionId,
    frame: &NodeFrame,
    a: Animated,
    selected: bool,
    waiting: bool,
    color: Hsla,
    paint: &Paint,
) -> Option<AnyElement> {
    let theme = paint.theme;
    let r = paint.cam.to_screen(a.rect);
    let (sx, sy) = star_point(r);
    let core = star_core(frame);
    let opacity = a.opacity * if frame.collapsed { 0.4 } else { 1.0 };

    // Middle band: name, state and the latest words, centred under the
    // star, in the forms `place_labels` chose.
    let placed = (paint.cam.zoom >= FAR_ZOOM)
        .then(|| paint.plan.get(LabelKey::Branch(session, frame.id)))
        .flatten();
    let label = placed.map(|placed| {
        let word = star_word(frame, running_for(session, frame, paint.changed));
        let words = paint
            .plan
            .get(LabelKey::Preview(session, frame.id))
            .and_then(|p| p.form.as_ref());
        let line_h = LOD_TEXT + 4.;
        let width = placed.rect.w.max(words.map_or(0., |f| f.width + 4.)) + 8.;
        // Each line as placed: measured to fit, so never wrapped or cut
        // again here.
        let lines = |text: &SharedString, color: Hsla| {
            text.split('\n')
                .map(|l| {
                    div()
                        .whitespace_nowrap()
                        .text_color(color)
                        .child(SharedString::from(l.to_string()))
                })
                .collect::<Vec<_>>()
        };
        div()
            .absolute()
            .left(px(sx - width / 2.))
            .top(px(sy + core + 6.))
            .w(px(width))
            .flex()
            .flex_col()
            .items_center()
            .text_size(px(LOD_TEXT))
            .line_height(px(line_h))
            .font_family(UI_FONT)
            .when_some(placed.form.as_ref(), |d, name| {
                if frame.worktree {
                    // The logo, then the name, centred together.
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(git_icon(frame.id, LOD_TEXT, theme))
                            .children(lines(&name.text, theme.text)),
                    )
                } else {
                    d.children(lines(&name.text, theme.text))
                }
            })
            // A calm state word stays only with its name: alone, it sat
            // beside a neighbour's name and read as part of it ("done
            // Batch by created_at"). The dot's colour still says it.
            .when(
                !placed.dropped() || waiting || selected || frame.status == Status::Failed,
                |d| d.child(div().whitespace_nowrap().text_color(color).child(word)),
            )
            .when_some(words, |d, f| d.children(lines(&f.text, theme.text_faint)))
    });

    // Far out (no captions): what needs you says so in words, and wears a
    // ring, so it never rests on colour alone. Done, running and idle
    // already differ in brightness and glow, and labelling every star at
    // this size would bury the board.
    let far = paint.cam.zoom < FAR_ZOOM && r.w >= 4.;
    let far_word = far
        .then(|| {
            if waiting {
                Some("needs input")
            } else if frame.status == Status::Failed {
                Some("failed")
            } else {
                None
            }
        })
        .flatten()
        .and_then(|word| {
            // Under the star, unless another star is there (far out,
            // groups sit close): then above, right or left of it.
            let size = LOD_TEXT - 1.;
            // Which branch it is, over the word, when a whole form of its
            // name fits; "needs input" alone said something does, not what.
            let name = labels::forms(&frame.label, size, FAR_NAME_MAX, 1, false, paint.widths)
                .into_iter()
                .next();
            let line = size * 1.4;
            // Its box as drawn (the line is taller than the letters).
            let w = paint
                .widths
                .width(word, size)
                .max(name.as_ref().map_or(0., |n| n.width))
                + 4.;
            let h = line * if name.is_some() { 2. } else { 1. } + 2.;
            let (x, y) = far_word_spot((sx, sy), core, (w, h), paint.stars)?;
            Some(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .flex()
                    .flex_col()
                    .items_center()
                    .whitespace_nowrap()
                    .font_family(UI_FONT)
                    .text_size(px(size))
                    .line_height(px(line))
                    .children(name.map(|n| div().text_color(theme.text).child(n.text)))
                    .child(div().text_color(color).child(word)),
            )
        });
    let far_ring = (far && waiting).then(|| {
        div()
            .absolute()
            .left(px(sx - core - 3.))
            .top(px(sy - core - 3.))
            .size(px(core * 2. + 6.))
            .rounded_full()
            .border_1()
            .border_color(color)
    });

    // A name that didn't fit under its star: shown whole, just above the
    // star, while the pointer is on this branch (and nothing inside it).
    let hidden_name = (paint.hover_titles
        && matches!(paint.hovered, Some(HoverTitle::Branch(t)) if t.node == frame.id)
        && placed.is_some_and(labels::Placed::needs_hover))
    .then(|| {
        let est = paint.widths.width(&frame.label, LOD_TEXT) + 16.;
        div()
            .absolute()
            .left(px(r.x))
            .top(px(r.y))
            .w(px(r.w))
            .font_family(UI_FONT)
            .child(hover_label(
                frame.label.clone(),
                LOD_TEXT,
                r.w / 2. - est / 2.,
                theme,
            ))
    });

    // Far out, a star with nothing but its dot and rings is painted with
    // the rest in one pass (`Paint::far_dots`), not as elements: ~4,000 of
    // them on a 1,024-session board were most of each frame.
    if paint.cam.zoom < FAR_ZOOM && far_word.is_none() && label.is_none() && hidden_name.is_none() {
        let mut rings = Vec::new();
        if waiting {
            rings.push((3., color.opacity(opacity)));
        }
        if selected {
            rings.push((5., theme.selection.opacity(0.8 * opacity)));
        }
        paint.far_dots.borrow_mut().push(FarDot {
            x: sx,
            y: sy,
            core,
            color: color.opacity(opacity),
            rings,
        });
        return None;
    }
    let star = div()
        .absolute()
        .left(px(sx - core))
        .top(px(sy - core))
        .size(px(core * 2.))
        .rounded_full()
        .bg(color)
        // Only a star that wants attention glows. A dim star's halo peaked
        // near 4% alpha, nearly invisible, yet with thousands of them at
        // zoom-to-fit their blurred shadows were most of the GPU's work.
        // Far out (dots only) not even those: there the halo spreads under
        // a few pixels' worth of dot and can't be seen (checked magnified),
        // yet a board of waiting stars at fit spent half its GPU time on
        // them (p95 7.5 → 3.4 ms a frame without). Colour and the waiting
        // ring still mark them.
;
    let ring = selected.then(|| {
        div()
            .absolute()
            .left(px(sx - core - 5.))
            .top(px(sy - core - 5.))
            .size(px(core * 2. + 10.))
            .rounded_full()
            .border_1()
            .border_color(theme.selection.opacity(0.8))
    });

    Some(
        div()
            .absolute()
            .left_0()
            .top_0()
            .size_full()
            .opacity(opacity)
            .child(star)
            .children(ring)
            .children(far_ring)
            .children(far_word)
            .children(label)
            .children(hidden_name)
            .into_any_element(),
    )
}

/// A branch: its card, its star zoomed out, or (far out) nothing: its dot
/// goes to `paint.far_dots`.
fn render_node(
    session: SessionId,
    frame: &NodeFrame,
    a: Animated,
    paint: &Paint,
    root: Option<&RootTitle>,
) -> Option<AnyElement> {
    let z = paint.cam.zoom;
    let theme = paint.theme;
    let status = frame.status;
    let live = status.is_live();
    let waiting = frame.needs_input();
    let status_color = if frame.in_background() {
        theme.text_muted
    } else {
        theme.status(status)
    };
    let selected = paint
        .selected
        .is_some_and(|t| t.session == session && t.node == frame.id);
    // Same constants layout used; see `LayoutConfig::default`.
    let config = LayoutConfig::default();

    let border = if selected {
        theme.selection
    } else if waiting {
        // Full strength: needing the human is the loudest state on the board.
        // The workspace overlay adds a breathing ring on top.
        status_color
    } else if live {
        status_color
    } else {
        theme.border
    };
    let opacity = if frame.collapsed { 0.5 } else { 1.0 };

    let panel = placed(
        Animated {
            opacity: a.opacity * opacity,
            ..a
        },
        &paint.cam,
    )
    .rounded(px(12. * z))
    // Borders scale with zoom so they never eat into the text width layout
    // measured (see `layout::BORDER_ALLOWANCE`). The border is the card's
    // one elevation: its state's colour when it's working or needs you.
    .border(px((if selected || waiting { 2. } else { 1. } * z).max(0.5)))
    .border_color(border)
    .bg(theme.surface)
    .overflow_hidden()
    .font_family(UI_FONT);

    if paint.lod {
        return render_star(session, frame, a, selected, waiting, status_color, paint);
    }

    let header_group = SharedString::from(format!("hdr-{session}-{}", frame.id));
    // Actions on the branch, shown while its header is hovered (also in ⌘K).
    let header_actions = (!frame.collapsed && frame.subagent.is_none()).then(|| {
        let target = Target {
            session,
            node: frame.id,
        };
        let button = |id: &str, label: &'static str, tip: &'static str, action: Box<dyn Action>| {
            div()
                .id(SharedString::from(format!("{header_group}-{id}")))
                .flex_none()
                .px(px(5. * z))
                .rounded(px(3. * z))
                .text_size(px(10. * z))
                .text_color(theme.accent)
                .cursor_pointer()
                .hover(|d| d.bg(theme.surface_raised))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    window.dispatch_action(action.boxed_clone(), cx)
                })
                .tooltip(crate::tooltip::tip(tip))
                .child(label)
        };
        let toolbar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2. * z))
            .px(px(3. * z))
            .py(px(2. * z))
            .rounded(px(6. * z))
            .border_1()
            .border_color(theme.border_strong)
            .bg(theme.surface_raised)
            .child(button(
                "aside",
                "ask",
                "Ask a copy of this agent a question; the branch keeps working",
                Box::new(crate::commands::ComposeAside(target.clone())),
            ))
            .child(button(
                "review",
                "changes",
                "See what this session changed: a diff, with Merge",
                Box::new(crate::commands::ReviewChanges(session)),
            ))
            .when_some(root, |d, r| {
                d.child(button(
                    "pin",
                    if r.pinned { "unpin" } else { "pin" },
                    if r.pinned {
                        "Unpin: back into its group's order"
                    } else {
                        "Pin: keep this session first in its group"
                    },
                    Box::new(crate::commands::TogglePin(session)),
                ))
            })
            .child(button(
                "note",
                "summarize",
                "Have the small model rewrite this session's note now: what it's \
                 doing and what's left (✎ on the card opens it)",
                Box::new(crate::commands::RefreshNote(session)),
            ));
        // Just above the card's top edge, right-aligned: on the title row it
        // covered the name it acts on ("Profile cold sta"). Its zone spans
        // that strip and the header, so pointing at the header shows it and
        // moving up onto it keeps it (a group only reaches its own children,
        // and the toolbar sits outside the card's clip).
        let card = paint.cam.to_screen(a.rect);
        let tall = 24. * z;
        let zone = SharedString::from(format!("{header_group}-zone"));
        div()
            .absolute()
            .left(px(card.x))
            .top(px(card.y - tall))
            .w(px(card.w))
            .h(px(tall + frame.header * z))
            .group(zone.clone())
            .flex()
            .justify_end()
            .items_start()
            .pr(px(10. * z))
            .child(
                div().h(px(tall)).flex().items_end().child(
                    toolbar
                        // Hidden, not transparent: a hidden element registers
                        // no clicks, so the strip above a card never runs "pin".
                        .invisible()
                        .group_hover(zone, |s| s.visible()),
                ),
            )
    });
    // The first branch of an agent session carries the session: its title
    // (and labels) on the first line, the worktree, model and cost under it.
    // On the session's first card the number says what it is ("20%
    // context": the top bar's zoom is a percentage too); a fork's name row
    // can't spare the word, and its tooltip says it.
    let context_meter = |fraction: f32, word: bool| {
        let color = match crate::model::context_level(fraction) {
            crate::model::ContextLevel::Normal => theme.text_faint,
            crate::model::ContextLevel::High => theme.status(Status::Waiting),
            crate::model::ContextLevel::Critical => theme.status(Status::Failed),
        };
        let pct = (fraction * 100.0).round() as u32;
        div()
            .id(SharedString::from(format!("ctx-{session}-{}", frame.id)))
            .tooltip(crate::tooltip::tip(format!(
                "Context window {pct}% full; the agent compacts it when it fills"
            )))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(3. * z))
            .child(
                div()
                    .w(px(24. * z))
                    .h(px(3. * z))
                    .rounded(px(2. * z))
                    .bg(theme.border)
                    .child(
                        div()
                            .h_full()
                            .rounded(px(2. * z))
                            .w(px(24. * z * fraction.max(0.04)))
                            .bg(color),
                    ),
            )
            .child(
                div()
                    .text_size(legible(10., z))
                    .text_color(color)
                    .child(if word {
                        format!("{pct}% context")
                    } else {
                        format!("{pct}%")
                    }),
            )
    };
    // The model steps down to a short form, then leaves, instead of being
    // cut ("claude-op" read as another model's name); the meter's word
    // "context" gives way first, so the model keeps a form while one fits.
    let model_line = root.map(|r| {
        let size = f32::from(legible(11., z));
        let gap = 6. * z;
        let mut taken = 20. * z
            + r.annotation
                .map_or(0., |a| marks_measured(a, z, paint.widths) + gap)
            + r.cost
                .as_ref()
                .map_or(0., |c| paint.widths.width(c, size) + gap);
        if frame.worktree
            && let Some(name) = paint.branch_name(frame)
        {
            taken +=
                11. * z + paint.widths.width(name, size) + paint.widths.width("·", size) + 3. * gap;
        }
        let fit = |meter: f32| {
            let room = frame.rect.w * z - taken - meter;
            model_forms(&r.detail)
                .into_iter()
                .find(|f| paint.widths.width(f, size) <= room)
                .unwrap_or_default()
        };
        match frame.context {
            None => (fit(0.), true),
            Some(f) => {
                let with_word = fit(context_width(f, z, true, paint.widths) + gap);
                if with_word.is_empty() {
                    (fit(context_width(f, z, false, paint.widths) + gap), false)
                } else {
                    (with_word, true)
                }
            }
        }
    });
    let meta_row = root.map(|r| {
        div()
            .flex()
            .items_center()
            .gap(px(6. * z))
            .min_w_0()
            .text_size(legible(11., z))
            .text_color(theme.text_faint)
            .whitespace_nowrap()
            .overflow_hidden()
            .when(frame.worktree, |d| {
                d.when_some(paint.branch_name(frame), |d, name| {
                    d.child(git_icon(frame.id, 11. * z, theme))
                        .child(
                            div()
                                .flex_none()
                                .text_color(theme.text_muted)
                                .child(name.clone()),
                        )
                        .child("·")
                })
            })
            // Labels before the model: they're the person's own words.
            .children(r.annotation.map(|a| annotation_marks(a, z, theme)))
            .children(model_line.as_ref().map(|(shown, _)| {
                div()
                    .id(SharedString::from(format!("model-{session}")))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .when(*shown != r.detail, |d| {
                        d.tooltip(crate::tooltip::tip(r.detail.clone()))
                    })
                    .child(shown.clone())
            }))
            .when_some(frame.context, |d, f| {
                d.child(context_meter(f, model_line.as_ref().is_none_or(|m| m.1)))
            })
            .when_some(r.cost.clone(), |d, cost| {
                d.child(div().flex_none().text_color(theme.text_muted).child(cost))
            })
    });
    let status_text: String = {
        // Settled branches say how long ago they last spoke; one
        // waiting on you says how long it has been waiting.
        let mark = paint.changed.get(&Target {
            session,
            node: frame.id,
        });
        // Saved with the board, so it outlasts a restart; this
        // run's own mark for boards from before it was saved.
        let since = frame
            .output_at
            .map(since_unix)
            .or_else(|| mark.and_then(|m| m.changed).map(|t| t.elapsed()))
            .filter(|_| !live && !frame.collapsed);
        let running_for = mark
            .and_then(|m| m.running)
            .map(|t| t.elapsed())
            .filter(|d| live && !frame.collapsed && d.as_secs() >= 60);
        let word: String = if frame.collapsed {
            "folded".into()
        } else if frame.in_background() {
            format!("⧗ {} in background", frame.background)
        } else if status == Status::Waiting {
            "needs input".into()
        } else if status == Status::Blocked
            && frame.question.is_some()
            && frame.permission.is_none()
        {
            "needs answer".into()
        } else {
            status.label().to_string()
        };
        // Messages waiting for the agent's next step.
        let queued = frame.entries.iter().filter(|e| e.queued).count();
        let word = if queued > 0 && !frame.collapsed {
            format!("{word} · {queued} queued")
        } else {
            word
        };
        match (since, running_for) {
            (Some(d), _) => format!("{word} · {}", ago(d)),
            (None, Some(d)) => format!("{word} · {}", duration_short(d)),
            (None, None) => word,
        }
    };
    // Room the title row leaves its name: the card less its padding, the
    // dot, label marks and the status word. A name that doesn't fit is cut
    // at a word with "…" (gpui cut "Replace session cooki" mid-word).
    let title_room = {
        let card_w = a.rect.w * z;
        let status_w = paint.widths.width(&status_text, f32::from(legible(11., z)))
            + if waiting { 12. * z } else { 0. };
        let marks_w = paint
            .annotation(crate::model::Subject::Branch(session, frame.id))
            .map_or(0., |m| marks_measured(m, z, paint.widths) + 6. * z);
        let pinned_w = if root.is_some_and(|r| r.pinned) {
            paint.widths.width("pinned", f32::from(legible(11., z))) + 6. * z
        } else {
            0.
        };
        (card_w - 20. * z - 8. * z - 6. * z - status_w - 6. * z - marks_w - pinned_w - 4. * z)
            .max(0.)
    };
    let header = div()
        .flex()
        .items_center()
        .gap(px(6. * z))
        .min_w_0()
        .whitespace_nowrap()
        .overflow_hidden()
        // The branch's own state, matching its status word (a session's
        // aggregate "needs you" shows on the branch that needs you).
        .child(star_dot(
            status,
            if root.is_some() { 8. } else { 6. } * z,
            theme,
        ))
        // A subagent's branch: say so, and what kind.
        .children(frame.subagent.clone().map(|kind| {
            div()
                .flex_none()
                .px(px(4. * z))
                .rounded(px(3. * z))
                .bg(theme.background)
                .text_size(px(10. * z))
                .text_color(theme.text_muted)
                .child(format!("subagent: {kind}"))
        }))
        .when(
            root.is_none() && frame.worktree && paint.branch_name(frame).is_some(),
            |d| d.child(git_icon(frame.id, 12. * z, theme)),
        )
        .when_some(root, |d, r| {
            d.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(legible(14., z))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(labels::cut_words(
                        &r.title,
                        f32::from(legible(14., z)) * 1.04,
                        title_room,
                        paint.widths,
                    )),
            )
            .when(r.pinned, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(legible(11., z))
                        .text_color(theme.text_faint)
                        .child("pinned"),
                )
            })
            .child(div().flex_1())
        })
        .when(root.is_none(), |d| {
            d.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(legible(12., z))
                    .text_color(if frame.collapsed {
                        theme.text_muted
                    } else {
                        theme.text
                    })
                    .truncate()
                    .when(frame.collapsed, |d| d.line_through())
                    .map(|d| match paint.branch_name(frame) {
                        Some(name) => d.child(labels::cut_words(
                            name,
                            f32::from(legible(12., z)),
                            title_room,
                            paint.widths,
                        )),
                        // The first branch, named for the worktree the group
                        // header above already names: no heading at all. The
                        // session's name is on the line above and its prompt
                        // is the first thing in the card ("Trunk" meant
                        // nothing; either name repeated a neighbour).
                        None => d,
                    }),
            )
        })
        .children(
            paint
                .annotation(crate::model::Subject::Branch(session, frame.id))
                .map(|a| annotation_marks(a, z, theme)),
        )
        // A fork's title row is its name's room: its context shows only once
        // it's filling up (a meter on every fork cut "Proposal C · sliding
        // sessions" to "Proposal C · sliding ses"). The session's first card
        // always shows it, on its second line.
        .when(root.is_none(), |d| {
            d.children(
                frame
                    .context
                    .filter(|&f| {
                        crate::model::context_level(f) != crate::model::ContextLevel::Normal
                    })
                    .map(|f| context_meter(f, false)),
            )
        })
        // While waiting on them, the status label says it instead.
        .when(frame.background > 0 && !frame.in_background(), |d| {
            d.child(
                div()
                    .text_size(legible(11., z))
                    .text_color(theme.text_muted)
                    .child(format!("⧗ {} background", frame.background)),
            )
        })
        .child(
            div()
                .text_size(legible(11., z))
                .text_color(status_color)
                .when(waiting, |d| {
                    d.px(px(6. * z))
                        .rounded(px(4. * z))
                        .bg(status_color.opacity(0.22))
                })
                .child(status_text.clone()),
        );

    let header = div()
        .group(header_group.clone())
        .relative()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(3. * z))
        .h(px(frame.header * z))
        .px(px(10. * z))
        // The session's handle: drag it to move the session in its group.
        .when(root.is_some(), |d| d.cursor(gpui::CursorStyle::OpenHand))
        .when(!frame.collapsed, |d| d.border_b_1())
        .border_color(theme.border)
        .overflow_hidden()
        // Waiting on the human: a tinted header and the status as a
        // filled pill, so it outranks everything else in the box.
        .when(waiting, |d| d.bg(status_color.opacity(0.14)))
        .child(header)
        .children(meta_row)
        // The session's handle, said on hover: a grip in the left margin.
        .when(root.is_some(), |d| {
            d.child(drag_grip(z, theme, header_group.clone()))
        });
    let line_h = config.line_height * z;
    let target = Target {
        session,
        node: frame.id,
    };
    let stored = paint.scroll.get(&target).copied();
    // Following the newest entry (not scrolled up by hand): while the box
    // grows toward its new height (a spring), it's shorter than layout
    // says, so the bottom would be cut off (a queued message, the live
    // line). Scroll down by what the spring hasn't caught up yet.
    let following = stored.is_none_or(|s| s >= frame.scroll_range() - 0.5);
    let catching_up = if following {
        (frame.rect.h - a.rect.h).max(0.0)
    } else {
        0.0
    };
    let top = scroll_top(frame, stored) + catching_up;
    let entries = div()
        .flex()
        .flex_col()
        .gap(px(config.entry_gap * z))
        .mt(px(-top * z))
        .children(cull_entries(
            frame,
            a.rect,
            top,
            paint.visible,
            &config,
            z,
            |entry, at_top| {
                // A loop round's prompt, folded to a line (or the row that
                // folds it again): click to toggle.
                if entry.prompt_toggle {
                    let target = Target {
                        session,
                        node: frame.id,
                    };
                    return div()
                        .id(SharedString::from(format!(
                            "loop-prompt-{session}-{}",
                            frame.id
                        )))
                        .p(px(config.entry_padding * z))
                        .rounded(px(5. * z))
                        .bg(theme.surface_raised)
                        .text_size(px(entry.style.size() * z))
                        .line_height(px(line_h))
                        .text_color(theme.text_muted)
                        .cursor_pointer()
                        .hover(|d| d.text_color(theme.text))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            window.dispatch_action(
                                Box::new(crate::commands::ToggleLoopPrompt(target.clone())),
                                cx,
                            )
                        })
                        .children(entry.lines.iter().cloned())
                        .into_any_element();
                }
                // The fold row: one clickable line that shows/folds older turns.
                if entry.fold.is_some() {
                    let target = Target {
                        session,
                        node: frame.id,
                    };
                    return div()
                        .id(SharedString::from(format!("fold-{session}-{}", frame.id)))
                        .p(px(config.entry_padding * z))
                        .rounded(px(5. * z))
                        .text_size(px(entry.style.size() * z))
                        .line_height(px(line_h))
                        .text_color(theme.text_faint)
                        .cursor_pointer()
                        .hover(|d| d.text_color(theme.text).bg(theme.surface))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            window.dispatch_action(Box::new(ToggleHistory(target.clone())), cx)
                        })
                        .children(entry.lines.iter().cloned())
                        .into_any_element();
                }
                // A message sent mid-turn the agent hasn't read yet: dimmed,
                // tagged, no actions (it isn't part of the conversation yet).
                if entry.queued {
                    return div()
                        .relative()
                        // The 1px border comes out of the padding, so the box
                        // is as tall as layout measured.
                        .p(px((config.entry_padding * z - 1.0).max(0.0)))
                        .rounded(px(5. * z))
                        .border_1()
                        .border_dashed()
                        .border_color(theme.border)
                        .font_family(entry.style.family())
                        .text_size(px(entry.style.size() * z))
                        .line_height(px(line_h))
                        .text_color(theme.text_faint)
                        .children(entry.lines.iter().cloned())
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "queued-{session}-{}-{}",
                                    frame.id,
                                    entry.lines.first().map_or("", |l| l.as_ref())
                                )))
                                .absolute()
                                .top(px(-9. * z))
                                .right(px(6. * z))
                                .px(px(5. * z))
                                .rounded(px(3. * z))
                                .bg(theme.surface_raised)
                                .text_size(px(11. * z))
                                .line_height(px(16. * z))
                                .text_color(theme.text_muted)
                                .tooltip(crate::tooltip::tip(
                                    "Sent while the agent was working. It reads this at its next step; stopping the turn drops it.",
                                ))
                                .child("queued"),
                        )
                        .into_any_element();
                }
                // Lines were broken by layout with gpui's line wrapper; draw them
                // exactly, without re-wrapping, so heights match layout.
                let base = div()
                    .p(px(config.entry_padding * z))
                    .rounded(px(5. * z))
                    .font_family(entry.style.family())
                    .text_size(px(entry.style.size() * z))
                    .line_height(px(line_h))
                    .text_color(theme.entry_text(entry.kind))
                    .when(entry.style == TextStyle::Italic, |d| d.italic())
                    .when(entry.kind == EntryKind::User, |d| {
                        d.bg(theme.surface_raised)
                    })
                    .when(entry.kind == EntryKind::Tool, |d| d.bg(theme.surface))
                    // A tool call with output: click to open or fold it.
                    .when(entry.output_open.is_some(), |d| {
                        let target = Target {
                            session,
                            node: frame.id,
                        };
                        let index = entry.index;
                        d.cursor_pointer()
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                window.dispatch_action(
                                    Box::new(crate::commands::ToggleToolOutput(
                                        target.clone(),
                                        index,
                                    )),
                                    cx,
                                )
                            })
                    })
                    .when(
                        paint.highlight.is_some_and(|(t, i)| {
                            t.session == session && t.node == frame.id && *i == entry.index
                        }),
                        |d| d.bg(theme.accent.opacity(0.22)),
                    );
                // Hover actions: copy any entry; branch from a user message.
                let group =
                    SharedString::from(format!("entry-{session}-{}-{}", frame.id, entry.index));
                let target = Target {
                    session,
                    node: frame.id,
                };
                let hover_button =
                    |id: &str, label: &'static str, tip: &'static str, action: Box<dyn Action>| {
                        div()
                            .id(SharedString::from(format!("{group}-{id}")))
                            .px(px(5. * z))
                            .rounded(px(3. * z))
                            .bg(theme.background)
                            .text_size(px(11. * z))
                            .line_height(px(16. * z))
                            .text_color(theme.accent)
                            .cursor_pointer()
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                window.dispatch_action(action.boxed_clone(), cx)
                            })
                            .tooltip(crate::tooltip::tip(tip))
                            .child(label)
                    };
                // Floats on the entry's top edge. The gap between entries
                // can't hold it, so the words it overlaps fade out before
                // it (cut off flat, they read as covered text).
                let ground = if entry.kind == EntryKind::User {
                    theme.surface_raised
                } else {
                    theme.surface
                };
                let fade = div().w(px(28. * z)).bg(gpui::linear_gradient(
                    90.,
                    gpui::linear_color_stop(ground.opacity(0.), 0.),
                    gpui::linear_color_stop(ground, 1.),
                ));
                let base = base.relative().group(group.clone()).child(
                    div()
                        .absolute()
                        // On the entry's bottom edge when it's first in view:
                        // on its top edge, the branch's scroll window cut the
                        // chip off.
                        .when(at_top, |d| d.bottom(px(-9. * z)))
                        .when(!at_top, |d| d.top(px(-9. * z)))
                        .right(px(6. * z))
                        .flex()
                        .opacity(0.)
                        .group_hover(group.clone(), |s| s.opacity(1.))
                        .child(fade)
                        .child(
                    div()
                        .flex()
                        .gap(px(4. * z))
                        .p(px(2. * z))
                        .rounded(px(5. * z))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface_raised)
                        .child(hover_button(
                            "copy",
                            "⧉ copy",
                            "Copy this entry",
                            Box::new(CopyEntry(target.clone(), entry.index)),
                        ))
                        .when(entry.branchable, |d| {
                            d.child(hover_button(
                                "branch",
                                "⑂ branch",
                                "Branch from here: edit this message and continue on a new branch",
                                Box::new(ComposeBranchAt(target.clone(), entry.index)),
                            ))
                        }),
                        ),
                );
                // Where a steered message went into the running turn.
                let base = base.when(entry.steered, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("{group}-steered")))
                            .absolute()
                            .top(px(-9. * z))
                            .left(px(6. * z))
                            .px(px(5. * z))
                            .rounded(px(3. * z))
                            .bg(theme.surface_raised)
                            .text_size(px(11. * z))
                            .line_height(px(16. * z))
                            .text_color(theme.accent)
                            .tooltip(crate::tooltip::tip(
                                "Sent into the running turn: the agent read it here, mid-work.",
                            ))
                            .child("steered"),
                    )
                });
                if let Some(rich) = &entry.rich {
                    let key = format!("md-{session}-{}-{}", frame.id, entry.index);
                    return base
                        .children(rich.iter().enumerate().map(|(n, line)| {
                            render_rich_line(&key, &group, n, line, line_h, z, theme)
                        }))
                        .children(thumbnails(&entry.images, &config, z, theme))
                        .into_any_element();
                }
                // The current find match: mark the matched text itself.
                let query = paint.find_query.filter(|_| {
                    paint.highlight.is_some_and(|(t, i)| {
                        t.session == session && t.node == frame.id && *i == entry.index
                    })
                });
                base.children(
                    entry
                        .lines
                        .iter()
                        .zip(entry.tones.iter())
                        .map(|(line, tone)| {
                            use crate::tool_detail::Tone;
                            let ranges = query.map(|q| match_ranges(line, q)).unwrap_or_default();
                            let text = if ranges.is_empty() {
                                line.clone().into_any_element()
                            } else {
                                gpui::StyledText::new(line.clone())
                                    .with_highlights(ranges.into_iter().map(|r| {
                                        (
                                            r,
                                            gpui::HighlightStyle {
                                                background_color: Some(theme.accent.opacity(0.55)),
                                                color: Some(theme.text),
                                                ..Default::default()
                                            },
                                        )
                                    }))
                                    .into_any_element()
                            };
                            let line = div()
                                .h(px(line_h))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(text);
                            match tone {
                                None => line,
                                // Tool output / diff: small mono, colored by tone.
                                Some(tone) => line
                                    .font_family(TextStyle::Mono.family())
                                    .text_size(px(TextStyle::Mono.size() * z))
                                    .text_color(match tone {
                                        Tone::Output => theme.text_muted,
                                        Tone::Added => theme.diff_added(),
                                        Tone::Removed => theme.status(Status::Failed),
                                        Tone::Faint => theme.text_faint,
                                    }),
                            }
                        }),
                )
                .children(thumbnails(&entry.images, &config, z, theme))
                .into_any_element()
            },
        ));

    let permission = frame
        .permission
        .as_ref()
        .filter(|_| !frame.collapsed)
        .map(|p| {
            let target = Target {
                session,
                node: frame.id,
            };
            let warn = theme.status(Status::Blocked);
            div()
                .mx(px(config.node_padding * z))
                .mb(px(config.node_padding * z))
                .p(px(config.entry_padding * z))
                .rounded(px(5. * z))
                .border(px(z.max(0.5)))
                .border_color(warn)
                .bg(warn.opacity(0.08))
                .text_size(px(TextStyle::Body.size() * z))
                .line_height(px(line_h))
                .text_color(theme.text)
                .children(p.lines.iter().map(|line| {
                    div()
                        .h(px(line_h))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(line.clone())
                }))
                .child(
                    div()
                        .h(px(config.permission_buttons * z))
                        .flex()
                        .items_end()
                        .gap(px(6. * z))
                        .overflow_hidden()
                        .children(p.options.iter().map(|option| {
                            let action = ResolvePermission(target.clone(), option.id.clone());
                            let color = if option.allows {
                                theme.status(Status::Done)
                            } else {
                                theme.status(Status::Failed)
                            };
                            div()
                                .id(SharedString::from(format!(
                                    "perm-{session}-{}-{}",
                                    frame.id, option.id
                                )))
                                .px(px(8. * z))
                                .py(px(2. * z))
                                .rounded(px(4. * z))
                                .border(px(z.max(0.5)))
                                .border_color(color)
                                .text_size(px(11. * z))
                                .text_color(color)
                                // Long agent labels shrink with an ellipsis so
                                // every option stays visible; short ones don't.
                                .map(|d| {
                                    if option.label.chars().count() > 12 {
                                        d.min_w_0().flex_shrink().truncate()
                                    } else {
                                        d.flex_none().whitespace_nowrap()
                                    }
                                })
                                .cursor_pointer()
                                .hover(|d| d.bg(color.opacity(0.15)))
                                .on_click(move |_, window, cx| {
                                    window.dispatch_action(action.boxed_clone(), cx)
                                })
                                .child(option.label.clone())
                        })),
                )
        });

    let question = frame
        .question
        .as_ref()
        .filter(|_| !frame.collapsed)
        .map(|q| {
            let target = Target {
                session,
                node: frame.id,
            };
            let accent = theme.accent;
            let row_h = config.form_row * z;
            let text_lines = |lines: &[SharedString]| {
                lines
                    .iter()
                    .map(|line| {
                        div()
                            .h(px(line_h))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(line.clone())
                    })
                    .collect::<Vec<_>>()
            };
            let fields = q.fields.iter().map(|field| {
                let rows = field.rows.iter().enumerate().map(|(i, row)| match row {
                    FieldRow::Option {
                        value,
                        label,
                        detail,
                        picked,
                        multi,
                    } => {
                        let action = PickAnswer(target.clone(), field.key.clone(), value.clone());
                        let mark = match (multi, picked) {
                            (true, true) => "☑",
                            (true, false) => "☐",
                            (false, true) => "●",
                            (false, false) => "○",
                        };
                        div()
                            .id(SharedString::from(format!(
                                "q-{session}-{}-{}-{i}",
                                frame.id, field.key
                            )))
                            .h(px(row_h))
                            .flex()
                            .items_center()
                            .gap(px(6. * z))
                            .px(px(4. * z))
                            .rounded(px(4. * z))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .cursor_pointer()
                            .when(*picked, |d| d.bg(accent.opacity(0.15)))
                            .hover(|d| d.bg(accent.opacity(0.1)))
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(action.boxed_clone(), cx)
                            })
                            .child(div().flex_none().text_color(accent).child(mark))
                            .child(div().flex_none().child(label.clone()))
                            .children(detail.clone().map(|d| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.text_muted)
                                    .child(d)
                            }))
                            .into_any_element()
                    }
                    FieldRow::Text {
                        label,
                        value,
                        focused,
                        number,
                    } => {
                        let id = format!("q-{session}-{}-{}-{i}", frame.id, field.key);
                        let focus = FocusFormField(target.clone(), field.key.clone());
                        let stepper = |sign: i8, glyph: &'static str| {
                            let action = StepFormNumber(target.clone(), field.key.clone(), sign);
                            div()
                                .id(SharedString::from(format!("{id}-step{sign}")))
                                .flex_none()
                                .px(px(5. * z))
                                .rounded(px(3. * z))
                                .border(px(z.max(0.5)))
                                .border_color(theme.border)
                                .text_color(accent)
                                .cursor_pointer()
                                .hover(|d| d.bg(accent.opacity(0.15)))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    window.dispatch_action(action.boxed_clone(), cx)
                                })
                                .child(glyph)
                        };
                        div()
                            .id(SharedString::from(id.clone()))
                            .h(px(row_h))
                            .flex()
                            .items_center()
                            .gap(px(6. * z))
                            .px(px(4. * z))
                            .rounded(px(4. * z))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .cursor_text()
                            .when(*focused, |d| d.bg(accent.opacity(0.12)))
                            .hover(|d| d.bg(accent.opacity(0.08)))
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(focus.boxed_clone(), cx)
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme.text_muted)
                                    .child(format!("{label}:")),
                            )
                            .child(match value {
                                Some(v) => div().flex_1().min_w_0().truncate().child(v.clone()),
                                None => div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .italic()
                                    .text_color(theme.text_muted)
                                    .child(match (*focused, &paint.keys.reply) {
                                        (true, Some(k)) => format!("type in the composer ({k})"),
                                        (true, None) => "type in the composer".to_string(),
                                        (false, _) => "click to answer".to_string(),
                                    }),
                            })
                            .when(*number, |d| {
                                d.child(stepper(-1, "−")).child(stepper(1, "+"))
                            })
                            .into_any_element()
                    }
                });
                div()
                    .mt(px(config.entry_gap * z))
                    .children(text_lines(&field.heading))
                    .children(rows)
            });
            let button = |id: &str, label: &str, color: gpui::Hsla, action: RespondToForm| {
                div()
                    .id(SharedString::from(format!("q-{session}-{}-{id}", frame.id)))
                    .flex_none()
                    .px(px(8. * z))
                    .py(px(2. * z))
                    .rounded(px(4. * z))
                    .border(px(z.max(0.5)))
                    .border_color(color)
                    .text_size(px(11. * z))
                    .text_color(color)
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|d| d.bg(color.opacity(0.15)))
                    .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
                    .child(label.to_string())
            };
            let submit = if q.url.is_some() {
                "Open link"
            } else {
                "Submit"
            };
            div()
                .mx(px(config.node_padding * z))
                .mb(px(config.node_padding * z))
                .p(px(config.entry_padding * z))
                .rounded(px(5. * z))
                .border(px(z.max(0.5)))
                .border_color(accent)
                .bg(accent.opacity(0.08))
                .text_size(px(TextStyle::Body.size() * z))
                .line_height(px(line_h))
                .text_color(theme.text)
                .children(text_lines(&q.message))
                .children(
                    q.url
                        .clone()
                        .map(|url| div().h(px(line_h)).truncate().text_color(accent).child(url)),
                )
                .children(fields)
                .child(
                    div()
                        .h(px(config.permission_buttons * z))
                        .flex()
                        .items_end()
                        .gap(px(6. * z))
                        .child(button(
                            "submit",
                            submit,
                            theme.status(Status::Done),
                            RespondToForm(target.clone(), FormDecision::Submit),
                        ))
                        .child(button(
                            "skip",
                            "Skip",
                            theme.text_muted,
                            RespondToForm(target.clone(), FormDecision::Skip),
                        ))
                        .child(button(
                            "cancel",
                            "Cancel",
                            theme.status(Status::Failed),
                            RespondToForm(target.clone(), FormDecision::Cancel),
                        )),
                )
        });

    // The entries' window: past `max_entries_height` they scroll inside it,
    // with a thumb on the right edge saying where.
    let pad = config.node_padding * z;
    let range = frame.scroll_range();
    let viewport = div()
        .relative()
        .mx(px(pad))
        .my(px(pad))
        .h(px(frame.entries_view * z))
        .overflow_hidden()
        .child(entries)
        // Scrolled up on a branch that's still working: its new output is
        // below; this takes you back to it (and following it again).
        .when(
            range > 0.0 && live && top < range - 0.5 && paint.scroll.contains_key(&target),
            |d| {
                let color = theme.status(Status::Running);
                d.child(
                    div()
                        .absolute()
                        .bottom(px(6. * z))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id(SharedString::from(format!("follow-{session}-{}", frame.id)))
                                .px(px(8. * z))
                                .py(px(2. * z))
                                .rounded(px(10. * z))
                                .bg(theme.surface_raised)
                                .border(px(z.max(0.5)))
                                .border_color(color.opacity(0.6))
                                .text_size(px(11. * z))
                                .text_color(color)
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .hover(|d| d.bg(color.opacity(0.15)))
                                .on_click({
                                    let target = target.clone();
                                    move |_, window, cx| {
                                        cx.stop_propagation();
                                        window.dispatch_action(
                                            Box::new(crate::commands::FollowLatest(target.clone())),
                                            cx,
                                        )
                                    }
                                })
                                .child("↓ new output"),
                        ),
                )
            },
        )
        .when(range > 0.0, |d| {
            let view = frame.entries_view;
            let thumb = (view * view / frame.entries_h).max(24.0);
            let at = (view - thumb) * top / range;
            d.child(
                div()
                    .absolute()
                    .right_0()
                    .top(px(at * z))
                    .w(px(3. * z))
                    .h(px(thumb * z))
                    .rounded(px(2. * z))
                    .bg(theme.text_faint.opacity(0.5)),
            )
        });

    let card = panel
        .child(header)
        .when(!frame.collapsed, |d| d.child(viewport))
        .children(permission)
        .children(question);
    // The header's actions float above the card, outside its clip: a
    // zero-size anchor at the layer's origin holds both (absolute children
    // are placed against it).
    Some(match header_actions {
        Some(bar) => div()
            .absolute()
            .left_0()
            .top_0()
            .child(card)
            .child(bar)
            .into_any_element(),
        None => card.into_any_element(),
    })
}

/// One line of an agent's Markdown reply: indent and marker, then its
/// styled runs (bold, italic, `code`, links), drawn without re-wrapping.
fn render_rich_line(
    key: &str,
    group: &SharedString,
    n: usize,
    line: &crate::markdown::RichLine,
    line_h: f32,
    z: f32,
    theme: &Theme,
) -> gpui::Div {
    use crate::markdown::{BlockKind, INDENT_PX};
    let step = INDENT_PX * z;
    let row = div()
        .h(px(line_h))
        .flex()
        .items_center()
        .whitespace_nowrap()
        .overflow_hidden();
    if line.kind == BlockKind::Rule {
        return row.child(div().flex_1().h(px(z.max(0.5))).bg(theme.border));
    }
    // An item's marker sits in its last indent step; continuation lines
    // line up with the text.
    let indent = f32::from(line.indent);
    let row = match &line.marker {
        Some(marker) => row.pl(px((indent - 1.0).max(0.0) * step)).child(
            div()
                .flex_none()
                .w(px(step))
                .text_color(theme.text_muted)
                .child(marker.clone()),
        ),
        None => row.pl(px(indent * step)),
    };
    let row = match line.kind {
        BlockKind::Code => row
            .bg(theme.surface)
            .font_family(TextStyle::Mono.family())
            .text_size(px(TextStyle::Mono.size() * z)),
        BlockKind::Quote => row
            .border_l(px((2. * z).max(1.)))
            .border_color(theme.border)
            .italic()
            .text_color(theme.text_muted),
        BlockKind::Heading { level } => row
            .text_color(theme.text)
            .text_size(px(crate::markdown::heading_size(level) * z)),
        _ => row,
    };
    // A code block's first line carries a copy button for the whole block,
    // shown while the entry is hovered (like the entry's own copy).
    let copy = line.copy.clone().map(|text| {
        div()
            .id(SharedString::from(format!("{key}-{n}-copy")))
            .absolute()
            .top_0()
            .right(px(2. * z))
            .px(px(5. * z))
            .rounded(px(3. * z))
            .bg(theme.background)
            .font_family(TextStyle::Body.family())
            .text_size(px(11. * z))
            .line_height(px(16. * z))
            .text_color(theme.accent)
            .cursor_pointer()
            .opacity(0.)
            .group_hover(group.clone(), |s| s.opacity(1.))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                window.dispatch_action(Box::new(crate::commands::CopyText(text.clone())), cx)
            })
            .tooltip(crate::tooltip::tip("Copy the whole code block"))
            .child("⧉ copy code")
    });
    let row = row.when(copy.is_some(), |d| d.relative());
    row.children(line.runs.iter().enumerate().map(|(r, (text, style))| {
        let run = div().flex_none().child(text.clone());
        let run = if style.bold {
            run.font_weight(gpui::FontWeight::BOLD)
        } else {
            run
        };
        let run = if style.italic { run.italic() } else { run };
        let run = if style.strike {
            run.line_through()
        } else {
            run
        };
        let run = if style.code && line.kind != BlockKind::Code {
            run.font_family(TextStyle::Mono.family())
                .text_size(px(TextStyle::Mono.size() * z))
                .px(px(2. * z))
                .rounded(px(3. * z))
                .bg(theme.surface)
        } else {
            run
        };
        match &style.link {
            // Links open in the browser.
            Some(url) => {
                let url = url.clone();
                run.id(SharedString::from(format!("{key}-{n}-{r}")))
                    .text_color(theme.accent)
                    .underline()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.open_url(&url);
                    })
                    .into_any_element()
            }
            None => run.into_any_element(),
        }
    }))
    // After the text, so it paints on top.
    .children(copy)
}

/// The canvas's dot grid: dots on a world-space lattice, so it moves with
/// the board. The spacing doubles as you zoom out so dots stay 16–32 px
/// apart on screen (never a haze), and they're 1 px at every zoom.
fn paint_grid(bounds: Bounds<Pixels>, cam: &Camera, color: Hsla, window: &mut Window) {
    const BASE: f32 = 24.0;
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let mut step = BASE;
    while step * cam.zoom < 16.0 {
        step *= 2.0;
    }
    let screen = step * cam.zoom;
    // World x/y of the screen's top-left, and the first lattice dot on it.
    let x0 = cam.x - w / (2.0 * cam.zoom);
    let y0 = cam.y - h / (2.0 * cam.zoom);
    let fx = ((x0 / step).ceil() * step - x0) * cam.zoom;
    let fy = ((y0 / step).ceil() * step - y0) * cam.zoom;
    let size = 1.5;
    let mut y = fy;
    while y < h {
        let mut x = fx;
        while x < w {
            window.paint_quad(quad(
                Bounds::new(
                    bounds.origin + point(px(x - size / 2.), px(y - size / 2.)),
                    gpui::size(px(size), px(size)),
                ),
                px(size / 2.0),
                color,
                px(0.),
                gpui::transparent_black(),
                Default::default(),
            ));
            x += screen;
        }
        y += screen;
    }
}

/// An outcome port being dragged onto the step it should lead to.
#[derive(Clone, Debug)]
pub struct PortDrag {
    pub swarm: SwarmId,
    pub step: crate::loops::StepId,
    pub outcome: crate::loops::Outcome,
    pub label: String,
}

impl Render for PortDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme.accent)
            .bg(theme.surface_raised)
            .text_xs()
            .text_color(theme.text)
            .font_family(UI_FONT)
            .child(format!("{} → drop on a step (or Done)", self.label))
    }
}

/// Where a plan step leads when a port is dropped on it.
fn drop_target(kind: crate::loops::StepKind, id: u8) -> Option<crate::loops::Next> {
    use crate::loops::{Next, StepId, StepKind};
    match kind {
        StepKind::Start => None,
        StepKind::Done => Some(Next::Finish),
        _ => Some(Next::Step(StepId(id))),
    }
}

/// How a plan step's card looks while it runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StepActivity {
    Idle,
    Running,
    /// Where a dry run is.
    DryRun,
}

/// A plan's steps in reading order (left to right, then top to bottom),
/// for the zoomed-out summary.
fn plan_chips(plan: &crate::layout::PlanFrame) -> Vec<(u8, SharedString)> {
    let mut steps: Vec<&crate::layout::PlanStepFrame> = plan.steps.iter().collect();
    steps.sort_by(|a, b| {
        a.rect
            .x
            .total_cmp(&b.rect.x)
            .then(a.rect.y.total_cmp(&b.rect.y))
    });
    steps.iter().map(|s| (s.id, s.title.clone())).collect()
}

/// How a swarm's work stands, in a line: its sessions, what needs you,
/// what's running and what it has cost ("3 sessions · 2 need you · $1.42").
fn swarm_work_line(board: &Board, swarm: SwarmId) -> String {
    let mut sessions = 0;
    let (mut need, mut running, mut cost) = (0, 0, 0.0f64);
    for s in board.sessions.iter().filter(|s| s.swarm == Some(swarm)) {
        sessions += 1;
        if let crate::model::SessionBody::Agent(agent) = &s.body {
            agent.root.walk(&mut Vec::new(), &mut |_, n| {
                if n.collapsed {
                    return;
                }
                if n.needs_input() {
                    need += 1;
                } else if n.status == Status::Running {
                    running += 1;
                }
            });
            cost += agent.root.total_cost().unwrap_or(0.0);
        }
    }
    let mut parts = vec![match sessions {
        1 => "1 session".to_string(),
        n => format!("{n} sessions"),
    }];
    if need > 0 {
        parts.push(match need {
            1 => "1 needs you".to_string(),
            n => format!("{n} need you"),
        });
    }
    if running > 0 {
        parts.push(format!("{running} running"));
    }
    if cost > 0.0 && !crate::backend::costs_are_estimates() {
        parts.push(format!("${cost:.2}"));
    }
    parts.join(" · ")
}

/// A plan zoomed out: its steps as a row of title chips ("Goal → Agent →
/// Done ↺"), and under them where the loop and the swarm's work stand.
/// The full diagram at this size was a thumbnail of unreadable text.
#[allow(clippy::too_many_arguments)]
fn render_plan_far(
    r: Rect,
    chips: &[(u8, SharedString)],
    repeats: bool,
    running: &[u8],
    loop_line: &str,
    work_line: &str,
    theme: &Theme,
    widths: &dyn labels::Widths,
) -> AnyElement {
    const SIZE: f32 = 12.;
    const GAP: f32 = 6.;
    // Chips may run a little past a narrow diagram, never off into the
    // next swarm.
    let room = r.w.max(260.);
    let chip_w = |t: &str| widths.width(t, SIZE) + 16.;
    let arrow_w = widths.width("→", SIZE) + 2. * GAP;
    let all: f32 = chips.iter().map(|(_, t)| chip_w(t)).sum::<f32>()
        + arrow_w * chips.len().saturating_sub(1) as f32;
    // Too many to show: the ends and how many between.
    let shown: Vec<(Option<u8>, SharedString)> = if all <= room || chips.len() <= 3 {
        chips.iter().map(|(id, t)| (Some(*id), t.clone())).collect()
    } else {
        let (first, last) = (&chips[0], &chips[chips.len() - 1]);
        vec![
            (Some(first.0), first.1.clone()),
            (None, format!("{} steps", chips.len() - 2).into()),
            (Some(last.0), last.1.clone()),
        ]
    };
    let line = |text: &str, color: Hsla| {
        div()
            .text_size(px(SIZE))
            .text_color(color)
            .whitespace_nowrap()
            .child(labels::cut_words(text, SIZE, room, widths))
    };
    let mut row = div().flex().items_center().gap(px(GAP));
    for (i, (id, title)) in shown.into_iter().enumerate() {
        if i > 0 {
            row = row.child(div().text_color(theme.text_faint).child("→"));
        }
        let live = id.is_some_and(|id| running.contains(&id));
        row = row.child(
            div()
                .px(px(8.))
                .h(px(22.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(if live {
                    theme.status(Status::Running)
                } else {
                    theme.chip_border
                })
                .bg(theme.surface)
                .text_color(if id.is_some() {
                    theme.text
                } else {
                    theme.text_faint
                })
                .child(title),
        );
    }
    if repeats {
        row = row.child(div().text_color(theme.status(Status::Blocked)).child("↺"));
    }
    let cx = r.x + r.w / 2.;
    div()
        .absolute()
        .left(px(cx - room / 2.))
        .top(px(r.y + (r.h - 70.).max(0.) / 2.))
        .w(px(room))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .font_family(UI_FONT)
        .text_size(px(SIZE))
        .child(row)
        .child(line(loop_line, theme.text_muted))
        .child(line(work_line, theme.text_faint))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_plan_step(
    swarm: SwarmId,
    step: &crate::layout::PlanStepFrame,
    a: Animated,
    cam: &Camera,
    theme: &Theme,
    selected: bool,
    activity: StepActivity,
    titles: &HashMap<u8, SharedString>,
) -> AnyElement {
    use crate::layout::{PLAN_PORT_ROW, PLAN_STEP_HEADER, PLAN_STEP_PAD};
    use crate::loops::{LoopChange, StepChange, StepKind};
    let running = activity != StepActivity::Idle;
    let z = cam.zoom;
    let config = LayoutConfig::default();
    let (accent, label) = match step.kind {
        StepKind::Start => (theme.text_muted, "Start"),
        StepKind::Agent => (theme.accent, "Agent"),
        StepKind::Judge => (theme.status(Status::Waiting), "Judge"),
        StepKind::Check => (theme.status(Status::Done), "Check"),
        StepKind::Human => (theme.status(Status::Blocked), "You"),
        StepKind::Merge => (theme.status(Status::Done), "Merge"),
        StepKind::Split => (theme.accent, "Split"),
        StepKind::Join => (theme.accent, "Join"),
        StepKind::Done => (theme.status(Status::Done), "End"),
    };
    // Goal and Done aren't steps you can edit.
    let editable = !matches!(step.kind, StepKind::Start | StepKind::Done);
    let action = SelectPlanStep(swarm, editable.then_some(crate::loops::StepId(step.id)));
    let target = drop_target(step.kind, step.id);
    let failed = theme.status(Status::Failed);
    let mut ports: Vec<Option<gpui::Stateful<gpui::Div>>> = step
        .ports
        .iter()
        .enumerate()
        .map(|(i, port)| {
            let drag = PortDrag {
                swarm,
                step: crate::loops::StepId(step.id),
                outcome: port.outcome.clone(),
                label: port.label.clone(),
            };
            let unwire = crate::commands::UpdateLoop(
                swarm,
                LoopChange::Step(
                    crate::loops::StepId(step.id),
                    StepChange::Unwire(port.outcome.clone()),
                ),
            );
            let text = crate::layout::port_text(port, |id| titles.get(&id).map(|t| t.to_string()));
            let wired = port.to.is_some();
            let color = if wired { theme.text_muted } else { failed };
            div()
                .id(SharedString::from(format!(
                    "plan-port-{swarm}-{}-{i}",
                    step.id
                )))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4. * z))
                .px(px(6. * z))
                .h(px(20. * z))
                .rounded(px(10. * z))
                .border(px(z.max(0.5)))
                .border_color(color.opacity(0.7))
                .bg(theme.surface_raised)
                .text_size(px(10. * z))
                .text_color(color)
                .whitespace_nowrap()
                .cursor_grab()
                .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                .child(text)
                .when(wired, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!(
                                "plan-port-x-{swarm}-{}-{i}",
                                step.id
                            )))
                            .px(px(2. * z))
                            .cursor_pointer()
                            .text_color(theme.text_faint)
                            .hover(|d| d.text_color(failed))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                window.dispatch_action(unwire.boxed_clone(), cx)
                            })
                            .child("×"),
                    )
                })
        })
        .map(Some)
        .collect();
    // In the rows layout packed them into (so none is cut off).
    let port_rows: Vec<gpui::Div> = step
        .port_rows
        .iter()
        .map(|row| {
            div()
                .h(px(PLAN_PORT_ROW * z))
                .px(px(PLAN_STEP_PAD * z))
                .flex()
                .items_center()
                .gap(px(crate::layout::PLAN_PORT_GAP * z))
                .children(
                    row.iter()
                        .filter_map(|i| ports.get_mut(*i).and_then(Option::take)),
                )
        })
        .collect();
    let problems = step.problems.len();
    let remove =
        crate::commands::UpdateLoop(swarm, LoopChange::RemoveStep(crate::loops::StepId(step.id)));
    placed(a, cam)
        .id(SharedString::from(format!("plan-step-{swarm}-{}", step.id)))
        .when(editable, |d| d.cursor_pointer())
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
        .when_some(target, |d, next| {
            let accent = theme.accent;
            d.drag_over::<PortDrag>(move |style, _, _, _| {
                style.border_color(accent).bg(accent.opacity(0.12))
            })
            .on_drop(move |drag: &PortDrag, window, cx| {
                window.dispatch_action(
                    Box::new(crate::commands::UpdateLoop(
                        drag.swarm,
                        LoopChange::Step(drag.step, StepChange::Exit(drag.outcome.clone(), next)),
                    )),
                    cx,
                )
            })
        })
        .rounded(px(8. * z))
        .border(px((if selected || running { 2.5 } else { 1. }) * z.max(0.5)))
        // Only the selected step (or where a run is) gets a colored border;
        // the step's kind is the dot's color. An accent border on every
        // Agent step read as "selected" with nothing selected.
        .border_color(if selected {
            theme.accent
        } else if running {
            theme.status(Status::Running)
        } else {
            theme.border_strong
        })
        .bg(theme.surface)
        .shadow_md()
        .overflow_hidden()
        .font_family(UI_FONT)
        .child(
            div()
                .h(px(PLAN_STEP_HEADER * z))
                .flex()
                .items_center()
                .gap(px(8. * z))
                .px(px(PLAN_STEP_PAD * z))
                .bg(theme.surface_raised)
                .border_b_1()
                .border_color(theme.border)
                .child(div().flex_none().size(px(7. * z)).rounded_full().bg(accent))
                .child(
                    div()
                        .text_size(px(13. * z))
                        .text_color(theme.text)
                        .child(step.title.clone()),
                )
                .child(div().flex_1())
                .when(problems > 0, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .px(px(5. * z))
                            .rounded(px(8. * z))
                            .bg(failed.opacity(0.18))
                            .text_size(px(9. * z))
                            .text_color(failed)
                            .child(if problems == 1 {
                                "1 problem".to_string()
                            } else {
                                format!("{problems} problems")
                            }),
                    )
                })
                .child(
                    div()
                        .text_size(px(9. * z))
                        .when(running, |d| d.text_color(theme.status(Status::Running)))
                        .when(!running, |d| d.text_color(theme.text_faint))
                        // Where the run is now (several steps with branches).
                        // The kind is left out when the title already says
                        // it (an "Agent" step).
                        .child({
                            let kind = (!step.title.eq_ignore_ascii_case(label)).then_some(label);
                            match (activity, kind) {
                                (StepActivity::Running, Some(k)) => format!("running · {k}"),
                                (StepActivity::Running, None) => "running".into(),
                                (StepActivity::DryRun, Some(k)) => format!("dry run · {k}"),
                                (StepActivity::DryRun, None) => "dry run".into(),
                                (StepActivity::Idle, k) => k.unwrap_or_default().to_string(),
                            }
                        }),
                )
                .when(selected && editable, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!(
                                "plan-step-x-{swarm}-{}",
                                step.id
                            )))
                            .px(px(3. * z))
                            .cursor_pointer()
                            .text_size(px(12. * z))
                            .text_color(theme.text_faint)
                            .hover(|d| d.text_color(failed))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                window.dispatch_action(remove.boxed_clone(), cx)
                            })
                            .child("×"),
                    )
                }),
        )
        .child(
            div()
                .p(px(PLAN_STEP_PAD * z))
                .text_size(px(TextStyle::Body.size() * z))
                .line_height(px(config.line_height * z))
                .text_color(theme.text_muted)
                .children(step.lines.iter().map(|line| {
                    div()
                        .h(px(config.line_height * z))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(line.clone())
                })),
        )
        .children(port_rows)
        .into_any_element()
}

/// "Add after: Agent · Judge · …" just under a selected plan step.
fn render_add_toolbar(
    swarm: SwarmId,
    step: crate::loops::StepId,
    card: Rect,
    z: f32,
    theme: &Theme,
) -> AnyElement {
    use crate::loops::{LoopChange, NewStep};
    div()
        .absolute()
        .left(px(card.x))
        .top(px(card.y + card.h + 6.0 * z))
        .flex()
        .items_center()
        .gap(px(4. * z))
        .px(px(6. * z))
        .py(px(3. * z))
        .rounded(px(8. * z))
        .border(px(z.max(0.5)))
        .border_color(theme.border)
        .bg(theme.surface_raised)
        .shadow_md()
        .text_size(px(11. * z))
        .font_family(UI_FONT)
        .child(div().text_color(theme.text_faint).child("Add after:"))
        .children(NewStep::ALL.iter().map(|kind| {
            let action = crate::commands::UpdateLoop(
                swarm,
                LoopChange::AddStep {
                    after: step,
                    kind: *kind,
                },
            );
            let accent = theme.accent;
            div()
                .id(SharedString::from(format!(
                    "plan-add-{swarm}-{}-{}",
                    step.0,
                    kind.label()
                )))
                .px(px(6. * z))
                .rounded(px(6. * z))
                .text_color(theme.text_muted)
                .cursor_pointer()
                .hover(move |d| d.text_color(accent))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    window.dispatch_action(action.boxed_clone(), cx)
                })
                .child(kind.label())
        }))
        .into_any_element()
}

/// A small chip centered at (x, y) in screen coordinates.
/// Whether a plan edge's label says more than its port does ("pass ≤3,
/// then stop", "fail ↺ new round", "fail again"), so it's worth a pill on
/// the line. A bare outcome name ("done") is already on the card.
fn edge_label_adds(label: &str) -> bool {
    label.contains(['≤', '↺', ':']) || label.ends_with(" again")
}

fn render_edge_label(text: &str, x: f32, y: f32, z: f32, theme: &Theme, color: Hsla) -> AnyElement {
    // Centered by a wide, centered flex box around the chip.
    let w = 600.0 * z;
    div()
        .absolute()
        .left(px(x - w / 2.0))
        .top(px(y - 10.0 * z))
        .w(px(w))
        .flex()
        .justify_center()
        .child(
            div()
                .px(px(8. * z))
                .py(px(2. * z))
                .rounded(px(10. * z))
                .border(px(z.max(0.5)))
                .border_color(color.opacity(0.6))
                .bg(theme.surface_raised)
                .text_size(px(11. * z))
                .text_color(color)
                .whitespace_nowrap()
                .font_family(UI_FONT)
                .child(text.to_string()),
        )
        .into_any_element()
}

/// A plan edge to paint: its shape in screen pixels, and its color.
type PlanEdgePaint = (crate::layout::EdgeShape, Hsla);

/// Paint a plan edge (offset by `origin`, the canvas' corner): a curve, or
/// a route with rounded corners. It ends in an arrowhead.
fn paint_plan_edge(
    shape: &crate::layout::EdgeShape,
    origin: (f32, f32),
    color: Hsla,
    zoom: f32,
    window: &mut Window,
) {
    use crate::layout::EdgeShape;
    let at = |(x, y): (f32, f32)| point(px(origin.0 + x), px(origin.1 + y));
    let width = px((1.5 * zoom).max(1.0));
    let mut builder = PathBuilder::stroke(width);
    match shape {
        EdgeShape::Curve([a, b, c, d]) => {
            builder.move_to(at(*a));
            builder.cubic_bezier_to(at(*d), at(*b), at(*c));
        }
        EdgeShape::Route(points) => {
            let Some(first) = points.first() else {
                return;
            };
            builder.move_to(at(*first));
            // Each corner rounds off, by up to 12px (less on short runs).
            for i in 1..points.len() {
                let p = points[i];
                let Some(&next) = points.get(i + 1) else {
                    builder.line_to(at(p));
                    break;
                };
                let prev = points[i - 1];
                let len = |a: (f32, f32), b: (f32, f32)| {
                    ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
                };
                let (l_in, l_out) = (len(prev, p), len(p, next));
                if l_in < 0.01 || l_out < 0.01 {
                    builder.line_to(at(p));
                    continue;
                }
                let r = (12.0 * zoom).min(l_in / 2.0).min(l_out / 2.0);
                let before = (
                    p.0 - (p.0 - prev.0) / l_in * r,
                    p.1 - (p.1 - prev.1) / l_in * r,
                );
                let after = (
                    p.0 + (next.0 - p.0) / l_out * r,
                    p.1 + (next.1 - p.1) / l_out * r,
                );
                builder.line_to(at(before));
                builder.cubic_bezier_to(at(after), at(p), at(p));
            }
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
    let (end_dir_x, end_dir_y) = shape.end_dir();
    let to = at(shape.end());
    // Arrowhead pointing along the end direction.
    let len = 8.0 * zoom;
    let (dx, dy) = (end_dir_x, end_dir_y);
    let norm = (dx * dx + dy * dy).sqrt();
    let (ux, uy) = (dx / norm, dy / norm);
    let tip = to;
    let left = point(
        tip.x - px(len * ux - len * 0.5 * uy),
        tip.y - px(len * uy + len * 0.5 * ux),
    );
    let right = point(
        tip.x - px(len * ux + len * 0.5 * uy),
        tip.y - px(len * uy - len * 0.5 * ux),
    );
    let mut head = PathBuilder::fill();
    head.move_to(tip);
    head.line_to(left);
    head.line_to(right);
    head.close();
    if let Ok(path) = head.build() {
        window.paint_path(path, color);
    }
}

/// Running this long lights a branch's whole connection.
const TRAIL_FULL_SECS: f32 = 300.;

/// How much of a working branch's connection is lit after running for `d`:
/// a fifth at once (so it reads as working), all of it at
/// `TRAIL_FULL_SECS`.
fn trail_fraction(d: std::time::Duration) -> f32 {
    (0.2 + 0.8 * d.as_secs_f32() / TRAIL_FULL_SECS).min(1.0)
}

/// How long ago Unix time `at` was (0 if it's in the future: a clock
/// change).
fn since_unix(at: u64) -> std::time::Duration {
    std::time::Duration::from_secs(crate::model::unix_now().saturating_sub(at))
}

/// "4m", "1h 5m", "3d": how long, at a glance.
fn duration_short(d: std::time::Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=3599 => format!("{}m", (s / 60).max(1)),
        3600..=86_399 if s % 3600 >= 60 => format!("{}h {}m", s / 3600, s % 3600 / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// "just now", "4m", "2h", "3d": how long ago, at a glance.
fn ago(d: std::time::Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", s / 60),
        3600..=86_399 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86_400),
    }
}

/// A cheap fingerprint of what a branch has produced: changes whenever it
/// gains an entry or its last entry grows.
fn output_print(n: &NodeFrame) -> u64 {
    let lines: usize = n.entries.iter().map(|e| e.lines.len()).sum();
    let tail = n
        .entries
        .last()
        .and_then(|e| e.lines.last())
        .map_or(0, |l| l.len());
    (n.entries.len() as u64) << 40 ^ (lines as u64) << 20 ^ tail as u64
}

/// One spark, `t` (0..1) of the way down a connection, on the same line
/// `paint_connectors` draws (a straight line when `straight`, else its
/// curve): a small bright head in a soft glow, with a short tail of where
/// it just was. It eases away from the parent and into the branch, and
/// fades in and out at the ends so it never pops.
fn paint_spark(
    from: Point<Pixels>,
    to: Point<Pixels>,
    t: f32,
    straight: bool,
    color: Hsla,
    window: &mut Window,
) {
    let (x0, y0) = (f32::from(from.x), f32::from(from.y));
    let (x3, y3) = (f32::from(to.x), f32::from(to.y));
    let mid = (y3 - y0) / 2.0;
    let (x1, y1, x2, y2) = (x0, y0 + mid, x3, y3 - mid);
    let at = |s: f32| -> (f32, f32) {
        // Smoothstep: gentle off the parent, gentle into the branch.
        let s = s * s * (3. - 2. * s);
        if straight {
            return (x0 + (x3 - x0) * s, y0 + (y3 - y0) * s);
        }
        let u = 1.0 - s;
        (
            u * u * u * x0 + 3. * u * u * s * x1 + 3. * u * s * s * x2 + s * s * s * x3,
            u * u * u * y0 + 3. * u * u * s * y1 + 3. * u * s * s * y2 + s * s * s * y3,
        )
    };
    let fade = (t / 0.12).min((1.0 - t) / 0.2).clamp(0., 1.);
    if fade <= 0.01 {
        return;
    }
    let dot = |x: f32, y: f32, r: f32, a: f32, window: &mut Window| {
        let mut c = color;
        c.a = a;
        window.paint_quad(quad(
            Bounds::new(
                point(px(x - r), px(y - r)),
                gpui::size(px(r * 2.), px(r * 2.)),
            ),
            px(r),
            c,
            px(0.),
            gpui::transparent_black(),
            Default::default(),
        ));
    };
    // The tail: where it was a moment ago, thinner and fainter. Sampled by
    // time, so it stretches while the spark is quick and shrinks as it
    // slows into the branch.
    const TAIL: usize = 14;
    for i in (1..=TAIL).rev() {
        let back = (t - i as f32 * 0.011).max(0.);
        let (x, y) = at(back);
        let k = 1. - i as f32 / (TAIL as f32 + 1.);
        dot(x, y, 0.6 + 1.2 * k, 0.55 * k * k * fade, window);
    }
    let (x, y) = at(t);
    dot(x, y, 2.2, fade, window);
}

/// Branches that need the human but are off screen: an amber star pinned
/// to the edge in their direction, with the session's name. Click to fly
/// there (the same as ⌘J, but to that one).
fn render_beacons(
    beacons: Vec<(Target, SharedString, f32, f32, Hsla)>,
    obstacles: &[Rect],
    viewport: Bounds<Pixels>,
    theme: &Theme,
    next_keys: Option<&str>,
) -> Vec<AnyElement> {
    let w = f32::from(viewport.size.width);
    let h = f32::from(viewport.size.height);
    if w <= 0. || h <= 0. || beacons.is_empty() {
        return Vec::new();
    }
    // One small tab per edge, flush against it, at the average place its
    // branches lie: an arrow and what's there ("↓ needs you", "↓ 3 need
    // you").
    // Small, so it covers next to nothing of the cards under it (a pill
    // with the title covered whole lines); the name is in its tooltip, and
    // the top bar's "2 need input ⌘J" names them too.
    const EDGE: f32 = 4.;
    const TAB: f32 = 22.;
    let (cx, cy) = (w / 2., h / 2.);
    #[derive(Clone, Copy, PartialEq)]
    enum Side {
        Top,
        Bottom,
        Left,
        Right,
    }
    // A branch that needs you: where it is, and its session's title.
    type Item = (Target, SharedString, f32, f32);
    let mut groups: Vec<(Side, Vec<Item>)> = Vec::new();
    for (target, title, x, y, _) in beacons {
        let (dx, dy) = (x - cx, y - cy);
        // Which edge the direction to it crosses first.
        let side = if dx.abs() * cy > dy.abs() * cx {
            if dx > 0. { Side::Right } else { Side::Left }
        } else if dy > 0. {
            Side::Bottom
        } else {
            Side::Top
        };
        match groups.iter_mut().find(|(s, _)| *s == side) {
            Some((_, v)) => v.push((target, title, x, y)),
            None => groups.push((side, vec![(target, title, x, y)])),
        }
    }
    let color = theme.status(Status::Waiting);
    groups
        .into_iter()
        .map(|(side, items)| {
            let n = items.len();
            // Go to the nearest one (⌘J walks the rest).
            let nearest = items
                .iter()
                .min_by(|a, b| {
                    let d = |i: &(Target, SharedString, f32, f32)| {
                        (i.2 - cx).powi(2) + (i.3 - cy).powi(2)
                    };
                    d(a).total_cmp(&d(b))
                })
                .map(|i| i.0.clone())
                .unwrap();
            let arrow = match side {
                Side::Top => "↑",
                Side::Bottom => "↓",
                Side::Left => "←",
                Side::Right => "→",
            };
            let tip = if n == 1 {
                format!("{} needs you · click to go there", items[0].1)
            } else {
                match next_keys {
                    Some(k) => format!(
                        "{n} branches need you this way · click for the nearest; {k} goes through them all"
                    ),
                    None => format!("{n} branches need you this way · click for the nearest"),
                }
            };
            // Words, not just a dot: "↓ ●" alone didn't say what was there.
            let words: SharedString = if n == 1 {
                "needs you".into()
            } else {
                format!("{n} need you").into()
            };
            let mx = items.iter().map(|i| i.2).sum::<f32>() / n as f32;
            let my = items.iter().map(|i| i.3).sum::<f32>() / n as f32;
            let pill = div()
                .id(SharedString::from(format!("beacon-{}", arrow)))
                .absolute()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .h(px(TAB))
                .min_w(px(TAB))
                .px(px(6.))
                .rounded(px(TAB / 2.))
                .bg(theme.surface_raised)
                .border_1()
                .border_color(color.opacity(0.5))
                .shadow(vec![gpui::BoxShadow {
                    color: gpui::hsla(0., 0., 0., 0.5),
                    offset: point(px(0.), px(2.)),
                    blur_radius: px(10.),
                    spread_radius: px(0.),
                }])
                .text_size(px(12.))
                .text_color(color)
                .font_family(UI_FONT)
                .whitespace_nowrap()
                .cursor_pointer()
                .tooltip(crate::tooltip::tip(tip))
                .on_click(move |_, window, cx| {
                    window.dispatch_action(
                        Box::new(crate::commands::FocusTarget(nearest.clone())),
                        cx,
                    )
                })
                .child(arrow)
                .child(words.clone());
            // Its width (arrow, gap, words, padding), to keep it on screen
            // when centred on (mx, my).
            let est = 12. + 4. + words.chars().count() as f32 * 7. + 12.;
            // Along its edge, the nearest spot that covers no card (a tab
            // over a card hid the end of its text); where it would be if
            // the whole edge is covered.
            match side {
                Side::Top | Side::Bottom => {
                    let y = if side == Side::Top { EDGE } else { h - EDGE - TAB };
                    let x = clear_spot(
                        (mx - est / 2.).clamp(EDGE, w - est - EDGE),
                        (EDGE, w - est - EDGE),
                        |x| Rect::new(x, y, est, TAB),
                        obstacles,
                    );
                    let pill = pill.left(px(x));
                    if side == Side::Top {
                        pill.top(px(EDGE))
                    } else {
                        pill.bottom(px(EDGE))
                    }
                }
                Side::Left | Side::Right => {
                    let x = if side == Side::Left { EDGE } else { w - EDGE - est };
                    let range = (EDGE + TAB + 8., h - 2. * TAB - 8.);
                    let y = clear_spot(
                        (my - TAB / 2.).clamp(range.0, range.1),
                        range,
                        |y| Rect::new(x, y, est, TAB),
                        obstacles,
                    );
                    let pill = pill.top(px(y));
                    if side == Side::Left {
                        pill.left(px(EDGE))
                    } else {
                        pill.right(px(EDGE))
                    }
                }
            }
            .into_any_element()
        })
        .collect()
}

/// The position in `range` nearest `want` where `rect(pos)` (with a little
/// room around it) touches none of `obstacles`; `want` when there's none.
fn clear_spot(want: f32, range: (f32, f32), rect: impl Fn(f32) -> Rect, obstacles: &[Rect]) -> f32 {
    const ROOM: f32 = 4.;
    let clear = |pos: f32| {
        let r = rect(pos);
        let r = Rect::new(r.x - ROOM, r.y - ROOM, r.w + 2. * ROOM, r.h + 2. * ROOM);
        !obstacles.iter().any(|o| o.intersects(&r))
    };
    let (lo, hi) = (range.0.min(range.1), range.1.max(range.0));
    let mut step = 0.;
    while want - step >= lo || want + step <= hi {
        for pos in [want - step, want + step] {
            if (lo..=hi).contains(&pos) && clear(pos) {
                return pos;
            }
        }
        step += 4.;
    }
    want
}

/// The intro's motion for one star (a branch's rect): it unwinds from the
/// black hole at `centre` to where it lives, rotating outward and slowing;
/// nearer stars lead. Returns the moved rect, its progress, and (while it's
/// still on the ring, Lensing only) the lensed arc to draw in its place:
/// screen radius, angle, length.
fn intro_warp(
    a: Animated,
    intro: &IntroFrame,
    centre: (f32, f32),
    reach: f32,
    z: f32,
) -> (Animated, f32, Option<(f32, f32, f32)>) {
    let (cx, cy) = (a.rect.x + a.rect.w / 2., a.rect.y + a.rect.h / 2.);
    let (dx, dy) = (cx - centre.0, cy - centre.1);
    let r = (dx * dx + dy * dy).sqrt();
    let theta = dy.atan2(dx);
    let lead = (r / reach).min(1.) * 0.35;
    // Every star finishes when the stars do (lead < 1), so nothing jumps.
    let raw = ((intro.stars() - lead) / (1. - lead)).clamp(0., 1.);
    let p = 1. - (1. - raw).powi(3);
    let (spin, r0) = match intro.kind {
        IntroKind::Lensing => (std::f32::consts::PI * 0.6, 22. / z),
        IntroKind::Quick => (std::f32::consts::PI * 0.5, 10. / z),
    };
    let rr = r0 + (r - r0) * p;
    let th = theta - spin * (1. - p);
    let scale = 0.15 + 0.85 * p;
    let (w, h) = (a.rect.w * scale, a.rect.h * scale);
    let (nx, ny) = (centre.0 + th.cos() * rr, centre.1 + th.sin() * rr);
    // Lensing: on the ring a star is a smeared arc, then it becomes itself.
    let lensing = intro.kind == IntroKind::Lensing;
    let shown = if lensing {
        ((p - 0.45) / 0.15).clamp(0., 1.)
    } else {
        (p * 1.4).min(1.)
    };
    let arc = (lensing && p > 0. && p < 0.5).then_some((rr * z, th, (0.5 - p) * 1.6));
    (
        Animated {
            rect: Rect::new(nx - w / 2., ny - h / 2., w, h),
            opacity: a.opacity * shown,
        },
        p,
        arc,
    )
}

/// A star smeared along the black hole's ring (gravitational lensing), as
/// a short arc around the view's centre.
#[allow(clippy::too_many_arguments)]
fn paint_lensed_arc(
    origin: Point<Pixels>,
    cx: f32,
    cy: f32,
    r: f32,
    angle: f32,
    len: f32,
    color: Hsla,
    window: &mut Window,
) {
    let steps = 14;
    let mut builder = PathBuilder::stroke(px(2.));
    for k in 0..=steps {
        let a = angle - len / 2. + len * k as f32 / steps as f32;
        let p = origin + point(px(cx + a.cos() * r), px(cy + a.sin() * r));
        if k == 0 {
            builder.move_to(p);
        } else {
            builder.line_to(p);
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color.opacity(0.7));
    }
}

/// The black hole at the middle of the view: a black circle inside a soft,
/// gently breathing ring of light (an Einstein ring).
fn render_black_hole(intro: &IntroFrame, vw: f32, vh: f32) -> AnyElement {
    let alpha = intro.hole();
    if alpha <= 0.01 {
        return div().into_any_element();
    }
    let t = intro.held_ms / 1000.;
    let breathe = 1. + 0.04 * (t / 0.7).sin();
    let size = 18. * (0.25 + 0.75 * alpha) * breathe;
    let ring = gpui::hsla(0.6, 0.6, 0.93, 0.75 * alpha);
    let glow = gpui::hsla(0.55, 0.9, 0.75, 0.35 * alpha);
    div()
        .absolute()
        .left(px(vw / 2. - size))
        .top(px(vh / 2. - size))
        .size(px(size * 2.))
        .rounded_full()
        .bg(gpui::black().opacity(alpha))
        .border_1()
        .border_color(gpui::hsla(0.08, 1., 0.77, 0.35 * alpha))
        .shadow(vec![
            gpui::BoxShadow {
                color: ring,
                offset: point(px(0.), px(0.)),
                blur_radius: px(size * 0.7),
                spread_radius: px(size * 0.2),
            },
            gpui::BoxShadow {
                color: glow,
                offset: point(px(0.), px(0.)),
                blur_radius: px(size * 1.6),
                spread_radius: px(size * 0.4),
            },
        ])
        .into_any_element()
}

/// Where a lineage arc leaves the spawning branch and meets the helper:
/// star to star zoomed out, else the facing sides of the two headers.
fn lineage_ends(from: Rect, to: Rect, lod: bool, zoom: f32) -> (Point<Pixels>, Point<Pixels>) {
    if lod {
        let (fx, fy) = star_point(from);
        let (tx, ty) = star_point(to);
        return (point(px(fx), px(fy)), point(px(tx), px(ty)));
    }
    let header = 14. * zoom;
    if to.x >= from.x + from.w / 2. {
        (
            point(px(from.right()), px(from.y + header)),
            point(px(to.x), px(to.y + header)),
        )
    } else {
        (
            point(px(from.x), px(from.y + header)),
            point(px(to.right()), px(to.y + header)),
        )
    }
}

/// A dashed arc between sessions: who started whom (see `lineage_ends`).
fn paint_lineage(
    from: Point<Pixels>,
    to: Point<Pixels>,
    color: Hsla,
    zoom: f32,
    // Bowed upward, so it reads as a link rather than a rule. Zoomed out
    // it runs straight, star to star: the stars sit between the names
    // above them and the captions below, and a bow would cut the names.
    bowed: bool,
    window: &mut Window,
) {
    let (x0, y0) = (f32::from(from.x), f32::from(from.y));
    let (x3, y3) = (f32::from(to.x), f32::from(to.y));
    let dir = if x3 >= x0 { 1. } else { -1. };
    let pull = ((x3 - x0).abs() * 0.5).max(40. * zoom);
    let bow = if bowed {
        ((x3 - x0).abs() * 0.18).min(90. * zoom.max(0.3))
    } else {
        0.
    };
    let (x1, y1, x2, y2) = (x0 + pull * dir, y0 - bow, x3 - pull * dir, y3 - bow);
    let at = |t: f32| {
        let u = 1. - t;
        let (a, b, c, d) = (u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t);
        point(
            px(a * x0 + b * x1 + c * x2 + d * x3),
            px(a * y0 + b * y1 + c * y2 + d * y3),
        )
    };
    let length = ((x3 - x0).powi(2) + (y3 - y0).powi(2)).sqrt() + pull;
    // At most ~48 pieces: a long arc zoomed out isn't worth 600 dashes.
    let dash = (7. * zoom).max(4.).max(length / 48.);
    let pieces = ((length / dash).ceil() as usize).clamp(2, 48);
    let mut builder = PathBuilder::stroke(px((1.5 * zoom).clamp(1., 2.5)));
    for i in (0..pieces).step_by(2) {
        builder.move_to(at(i as f32 / pieces as f32));
        builder.line_to(at((i + 1) as f32 / pieces as f32));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Parent-to-fork lines: one path per color (thousands of separate paths
/// at zoom-to-fit cost ~1 ms a frame), skipping lines entirely off screen;
/// `straight` when zoomed out (star to star), curves up close.
fn paint_connectors(
    connectors: &[(Point<Pixels>, Point<Pixels>, Hsla)],
    alpha: f32,
    straight: bool,
    bounds: Bounds<Pixels>,
    zoom: f32,
    window: &mut Window,
) {
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let mut paths: HashMap<[u32; 4], (Hsla, PathBuilder)> = HashMap::new();
    for &(from, to, color) in connectors {
        let color = color.opacity(alpha);
        if color.a <= 0.002 {
            continue;
        }
        let (x0, y0, x1, y1) = (
            f32::from(from.x),
            f32::from(from.y),
            f32::from(to.x),
            f32::from(to.y),
        );
        // The curve stays inside its ends' bounding box.
        if x0.max(x1) < -2. || x0.min(x1) > w + 2. || y0.max(y1) < -2. || y0.min(y1) > h + 2. {
            continue;
        }
        let key = [color.h, color.s, color.l, color.a].map(f32::to_bits);
        let builder = &mut paths
            .entry(key)
            .or_insert_with(|| (color, PathBuilder::stroke(px((1.5 * zoom).max(1.0)))))
            .1;
        let (from, to) = (bounds.origin + from, bounds.origin + to);
        builder.move_to(from);
        if straight {
            builder.line_to(to);
        } else {
            let mid = px((y1 - y0) / 2.0);
            builder.cubic_bezier_to(to, point(from.x, from.y + mid), point(to.x, to.y - mid));
        }
    }
    for (color, builder) in paths.into_values() {
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    }
}

/// Images sent with a message, as a row of thumbnails (fixed height, as
/// laid out by `EntryFrame::height`).
fn thumbnails(
    images: &[std::path::PathBuf],
    config: &LayoutConfig,
    z: f32,
    theme: &Theme,
) -> Option<gpui::Div> {
    (!images.is_empty()).then(|| {
        div()
            .mt(px(config.entry_padding * z))
            .h(px(config.thumbnail * z))
            .flex()
            .gap(px(6. * z))
            .overflow_hidden()
            .children(images.iter().map(|path| {
                gpui::img(path.clone())
                    .h(px(config.thumbnail * z))
                    .max_w(px(config.thumbnail * 2. * z))
                    .rounded(px(4. * z))
                    .border_1()
                    .border_color(theme.border)
                    .object_fit(gpui::ObjectFit::Contain)
            }))
    })
}

/// A branch's entries as elements, building only those on screen: each run
/// of off-screen entries becomes one empty spacer of the same height (so a
/// 600-entry branch costs what its visible part does).
fn cull_entries(
    frame: &NodeFrame,
    rect: Rect,
    top: f32,
    visible: Rect,
    config: &LayoutConfig,
    z: f32,
    mut build: impl FnMut(&EntryFrame, bool) -> AnyElement,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    // Only what's both on screen and inside the branch's scroll window.
    let window = rect.y + frame.header + config.node_padding;
    let lo = visible.y.max(window);
    let hi = (visible.y + visible.h).min(window + frame.entries_view);
    let mut y = window - top;
    let mut hidden = 0.0;
    let spacer = |h: f32| div().flex_none().h(px(h * z)).into_any_element();
    for entry in &frame.entries {
        let h = entry.height(config);
        if y + h >= lo && y <= hi {
            if hidden > 0.0 {
                out.push(spacer(hidden - config.entry_gap));
                hidden = 0.0;
            }
            // At the window's top edge: what floats above it would be cut.
            out.push(build(entry, y - window < 12.0));
        } else {
            hidden += h + config.entry_gap;
        }
        y += h + config.entry_gap;
    }
    if hidden > 0.0 {
        out.push(spacer(hidden - config.entry_gap));
    }
    out
}

impl CanvasView {
    /// Back to a branch's latest output, following it again ("↓ new
    /// output").
    pub fn follow_latest(&mut self, target: &Target, cx: &mut Context<Self>) {
        if self.node_scroll.remove(target).is_some() {
            cx.notify();
        }
    }
}

/// Where ⌘1 centres the view (world units; `view_w`/`view_h` the view at
/// 100%) to land on branch `r`: its middle, with a tall branch's header in
/// view; then nudged so its whole session fits across when it can, and its
/// title shows at the top while the branch's header still does.
fn actual_size_spot(r: Rect, session: Option<Rect>, view_w: f32, view_h: f32) -> (f32, f32) {
    const MARGIN: f32 = 40.;
    let mut x = r.x + r.w / 2.;
    let mut y = (r.y + r.h / 2.).min(r.y + view_h / 2. - MARGIN);
    if let Some(s) = session {
        let half_w = view_w / 2. - MARGIN;
        if s.w <= 2. * half_w {
            x = x.min(s.x + half_w).max(s.right() - half_w);
        }
        let half_h = view_h / 2. - MARGIN;
        let title_y = y.min(s.y + half_h);
        // The branch's header (its first ~60 units) must stay in view.
        if r.y + 60. <= title_y + half_h {
            y = title_y;
        }
    }
    (x, y)
}

/// Remember a branch's scroll; at the bottom it follows new output again.
fn set_scroll(map: &mut HashMap<Target, f32>, target: Target, frame: &NodeFrame, top: f32) {
    if top >= frame.scroll_range() - 0.5 {
        map.remove(&target);
    } else {
        map.insert(target, top.max(0.0));
    }
}

/// How far a branch's entries are scrolled: `stored`, or the bottom (its
/// latest output) when it has none.
fn scroll_top(frame: &NodeFrame, stored: Option<f32>) -> f32 {
    let range = frame.scroll_range();
    stored.unwrap_or(range).clamp(0.0, range)
}

/// Where entry `index` of a laid-out branch sits (world coordinates), when
/// its entries are scrolled to `top`.
fn entry_rect(
    config: &LayoutConfig,
    node: &crate::layout::NodeFrame,
    top: f32,
    index: usize,
) -> Option<Rect> {
    let mut y = node.rect.y + node.header + config.node_padding - top;
    for entry in &node.entries {
        let h = entry.height(config);
        if entry.index == index && entry.fold.is_none() {
            return Some(Rect::new(node.rect.x, y, node.rect.w, h));
        }
        y += h + config.entry_gap;
    }
    None
}

/// What a jump to `rect` could frame instead, widest first: its whole
/// swarm, the swarm's top-left down to `rect` (the swarm's name and the
/// siblings before it), or the swarm's top above `rect`. The first that
/// fits the window wins.
/// An entry's rect stretched up to its branch's top, so framing it also
/// shows the branch's header.
fn with_header(entry: Rect, branch: Rect) -> Rect {
    let top = branch.y.min(entry.y);
    Rect::new(entry.x, top, entry.w, entry.y + entry.h - top)
}

/// Where to centre a view `view` wide that must show `lo..hi`, so its
/// edges cut through as few `cards` (left, right) as it can, nearest
/// `default` among the best. A view too narrow for `lo..hi` stays put.
fn clear_center(lo: f32, hi: f32, view: f32, cards: &[(f32, f32)], default: f32) -> f32 {
    const PAD: f32 = 16.0;
    let (min, max) = (hi - view / 2.0, lo + view / 2.0);
    if min > max {
        return default;
    }
    let cuts = |c: f32| {
        let (l, r) = (c - view / 2.0, c + view / 2.0);
        cards
            .iter()
            .filter(|&&(a, b)| (a < l && l < b) || (a < r && r < b))
            .count()
    };
    let mut options = vec![default.clamp(min, max)];
    for &(a, b) in cards {
        options.push((b + PAD + view / 2.0).clamp(min, max));
        options.push((a - PAD - view / 2.0).clamp(min, max));
    }
    options
        .into_iter()
        .min_by(|&p, &q| {
            cuts(p)
                .cmp(&cuts(q))
                .then((p - default).abs().total_cmp(&(q - default).abs()))
        })
        .unwrap_or(default)
}

fn context_candidates(rect: Rect, swarm: Rect) -> [Rect; 3] {
    let (right, bottom) = (rect.x + rect.w, rect.y + rect.h);
    let top = swarm.y.min(rect.y);
    let left = swarm.x.min(rect.x);
    [
        swarm,
        Rect::new(left, top, right - left, bottom - top),
        Rect::new(rect.x, top, rect.w, bottom - top),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_note_mark_says_what_it_is() {
        assert_eq!(
            super::note_tip("\n  Keep the API frozen.\nMore."),
            "Note: Keep the API frozen. · click to open"
        );
        let long = super::note_tip(&"word ".repeat(30));
        assert!(long.ends_with("… · click to open"), "{long}");
        assert!(long.chars().count() < 90, "{long}");
        assert!(long.contains("word…"), "cut between words: {long}");
        assert_eq!(super::note_tip("  "), "Note · click to open");
    }

    #[test]
    fn a_found_entry_is_framed_with_its_branchs_header() {
        let branch = Rect::new(0., 100., 300., 600.);
        let entry = Rect::new(10., 400., 280., 40.);
        let r = super::with_header(entry, branch);
        assert_eq!(
            (r.y, r.y + r.h),
            (100., 440.),
            "from the header to the entry"
        );
        assert_eq!((r.x, r.w), (10., 280.));
    }

    #[test]
    fn a_swarms_work_reads_as_one_line() {
        let board = crate::mock::board();
        let auth = board
            .swarms
            .iter()
            .find(|s| s.name == "auth-rewrite")
            .expect("demo swarm")
            .id;
        let line = super::swarm_work_line(&board, auth);
        assert!(line.starts_with("3 sessions"), "{line}");
        assert!(line.contains("need"), "something waits on you: {line}");
    }

    #[test]
    fn a_jump_slides_so_no_card_is_cut_at_the_edge() {
        // Must show 0..500 in a view 800 wide; a card at 700..1000 would
        // be cut by the default centre's right edge (650).
        let cards = [(0.0, 500.0), (700.0, 1000.0)];
        let c = super::clear_center(0.0, 500.0, 800.0, &cards, 250.0);
        let (l, r) = (c - 400.0, c + 400.0);
        assert!(l <= 0.0 && r >= 500.0, "still shows the target");
        assert!(r <= 700.0, "stops before the next card: {r}");
        // Too narrow to show it all: no change.
        assert_eq!(super::clear_center(0.0, 900.0, 800.0, &cards, 450.0), 450.0);
        // Nothing in the way: the default.
        assert_eq!(super::clear_center(0.0, 500.0, 800.0, &[], 250.0), 250.0);
    }

    #[test]
    fn a_model_name_steps_down_whole_and_never_cut() {
        assert_eq!(super::short_model("claude-opus-5-5"), "opus 5.5");
        assert_eq!(super::short_model("claude-sonnet-4-20250514"), "sonnet 4");
        assert_eq!(super::short_model("qwen3:8b"), "qwen3:8b");
        assert_eq!(
            super::model_forms("claude-opus-5-5 · 2 live branches"),
            [
                "opus 5.5 · 2 live branches",
                "opus 5.5 · 2 live",
                "opus 5.5",
                "",
            ]
        );
        assert_eq!(super::model_forms("qwen3:8b"), ["qwen3:8b", ""]);
    }

    #[test]
    fn swarm_areas_grow_to_hold_their_titles() {
        let spot = |x: f32, need: f32| super::TitleSpot { x, top: 10., need };
        let area = Rect::new(100., 0., 200., 100.);
        // A wide title over a card at the left edge reaches past it.
        assert_eq!(super::area_reach(area, &[spot(120., 60.)]), (46., 0.));
        // One that fits inside, or a title outside the area, adds nothing.
        assert_eq!(
            super::area_reach(area, &[spot(200., 30.), spot(500., 90.)]),
            (0., 0.)
        );
        // Right edge too, and never more than the cap.
        assert_eq!(super::area_reach(area, &[spot(290., 500.)]).1, 160.);
        // Areas lined up on the left grow together; one elsewhere doesn't.
        let areas = [(100., 0.), (100.4, 24.), (300., 50.)];
        assert_eq!(super::aligned_reach(100., &areas), 24.);
        assert_eq!(super::aligned_reach(300., &areas), 50.);
    }

    #[test]
    fn a_jump_takes_in_its_swarms_name_when_it_fits() {
        let swarm = Rect::new(0., 0., 2000., 900.);
        let card = Rect::new(900., 400., 300., 200.);
        let [whole, corner, top] = context_candidates(card, swarm);
        assert_eq!(whole, swarm);
        // Corner: from the swarm's top-left to the card's bottom-right.
        assert_eq!(corner, Rect::new(0., 0., 1200., 600.));
        // Top: the card's column, up to the swarm's name.
        assert_eq!(top, Rect::new(900., 0., 300., 600.));
        // Each still holds the card.
        for r in [whole, corner, top] {
            assert!(r.x <= card.x && r.y <= card.y);
            assert!(r.x + r.w >= card.x + card.w && r.y + r.h >= card.y + card.h);
        }
    }

    #[test]
    fn zoomed_out_labels_never_overlap_and_names_are_never_cut() {
        use crate::grouping::{GroupKey, build_clusters};
        use crate::labels::{Estimate, LabelKey};
        let board = crate::mock::board();
        let config = LayoutConfig::default();
        let scene = crate::layout::layout(
            &board,
            &build_clusters(&board, &[GroupKey::Swarm]),
            &config,
            &mut crate::text::FixedTextMeasure { advance: 6.5 },
        );
        let marks = HashMap::new();
        for zoom in [0.25, 0.35, 0.5, 0.6] {
            let cam = super::Camera {
                x: scene.bounds.x,
                y: scene.bounds.y,
                zoom,
            };
            let stars: Vec<(f32, f32)> = scene
                .sessions
                .iter()
                .flat_map(|s| {
                    s.nodes
                        .iter()
                        .map(|n| super::star_point(cam.to_screen(n.rect)))
                })
                .collect();
            let plan = super::place_labels(&super::PlanInput {
                sessions: &scene.sessions,
                board: &board,
                cam: &cam,
                visible: scene.bounds,
                card_header: config.card_header(),
                selected: None,
                stars: &stars,
                marks: &marks,
                named: &|_| true,
                hover_titles: true,
                widths: &Estimate,
                previous: &HashMap::new(),
            });
            let shown: Vec<_> = plan
                .placed
                .iter()
                .filter(|(_, p)| p.form.is_some())
                .collect();
            assert!(!shown.is_empty(), "{zoom}");
            for (i, (ka, a)) in shown.iter().enumerate() {
                for (kb, b) in &shown[i + 1..] {
                    assert!(!a.rect.intersects(&b.rect), "{zoom}: {ka:?} meets {kb:?}");
                }
                // A name shows whole, or in a shorter whole form, never cut.
                if !matches!(ka, LabelKey::Preview(..)) {
                    let text = &a.form.as_ref().unwrap().text;
                    assert!(!text.ends_with('…'), "{zoom}: {text}");
                }
            }
            // What needs you keeps its name.
            for s in board.sessions.iter().filter(|s| s.status.needs_input()) {
                let p = plan.get(LabelKey::Session(s.id));
                assert!(p.is_some_and(|p| p.form.is_some()), "{zoom}: {}", s.title);
            }
        }
    }

    #[test]
    fn dragged_sessions_land_between_siblings_and_stay_in_their_worktree() {
        use crate::grouping::{GroupKey, build_clusters};
        let board = crate::mock::board();
        let config = LayoutConfig::default();
        let scene = crate::layout::layout(
            &board,
            &build_clusters(&board, &[GroupKey::Swarm, GroupKey::Worktree]),
            &config,
            &mut crate::text::FixedTextMeasure { advance: 6.5 },
        );
        // Two sessions sharing a worktree group, and one in another.
        let group_of = |id: SessionId| {
            let f = scene.sessions.iter().find(|f| f.id == id).unwrap();
            let (x, y) = (f.rect.x + f.rect.w / 2., f.rect.y + f.rect.h / 2.);
            scene
                .clusters
                .iter()
                .filter(|c| c.rect.contains_point(x, y))
                .max_by_key(|c| c.path.len())
                .map(|c| c.path.clone())
        };
        let ids: Vec<SessionId> = board.sessions.iter().map(|s| s.id).collect();
        let (a, b) = ids
            .iter()
            .flat_map(|a| ids.iter().map(move |b| (*a, *b)))
            .find(|(a, b)| {
                a != b
                    && group_of(*a) == group_of(*b)
                    && board.session(*a).unwrap().worktree.is_some()
            })
            .expect("two sessions share a worktree");
        let rect = |id: SessionId| scene.sessions.iter().find(|f| f.id == id).unwrap().rect;
        let (first, second) = if rect(a).x < rect(b).x {
            (a, b)
        } else {
            (b, a)
        };
        // The second, dropped left of the first: lands before it.
        let r = rect(first);
        let slot = super::drop_slot(&scene, &config, &board, second, (r.x + 5., r.y + 20.))
            .expect("in a group");
        assert_eq!(slot.before, Some(first));
        assert_eq!(slot.blocked, None);
        // Dropped in another worktree's group: refused, with why.
        let other = ids
            .iter()
            .copied()
            .find(|id| {
                group_of(*id) != group_of(first)
                    && board.session(*id).unwrap().worktree.is_some()
                    && board.session(*id).unwrap().worktree
                        != board.session(first).unwrap().worktree
            })
            .expect("a session in another worktree");
        let o = rect(other);
        let slot = super::drop_slot(&scene, &config, &board, first, (o.x + 5., o.y + 20.))
            .expect("in a group");
        assert!(slot.blocked.is_some());
        // Outside every group: nowhere to land.
        assert!(super::drop_slot(&scene, &config, &board, first, (-1e6, -1e6)).is_none());
    }

    #[test]
    fn far_captions_use_the_gap_but_never_meet() {
        use crate::layout::Rect;
        // Three stars 107px apart in a row, each in a 60px column.
        let col = |x: f32| Rect::new(x - 30., 100., 60., 80.);
        let stars: Vec<(f32, f32)> = [100., 207., 314.]
            .iter()
            .map(|x| super::star_point(col(*x)))
            .collect();
        let w = super::caption_width(col(207.), &stars);
        assert!(w > 60., "uses the gap: {w}");
        // Centred captions of neighbours (both this wide) don't overlap.
        assert!(w / 2. + w / 2. <= 107., "{w}");
        // Alone on its band: room for a full name.
        assert!(super::caption_width(col(500.), &[super::star_point(col(500.))]) >= 200.);
        // Wider than the caps: their own width, no panic.
        let wide = Rect::new(0., 0., 900., 80.);
        assert_eq!(super::caption_width(wide, &stars), 900.);
    }

    #[test]
    fn far_status_words_step_off_other_stars() {
        let (w, h) = (60., 13.);
        // Nothing near: under the star.
        let below = super::far_word_spot((100., 100.), 3., (w, h), &[(100., 100.)]);
        assert_eq!(below, Some((70., 106.)));
        // Itself a few pixels off (animating): still under it.
        let near = super::far_word_spot((100., 100.), 3., (w, h), &[(102., 101.)]);
        assert_eq!(near, Some((70., 106.)));
        // A star under it: above instead.
        let stars = [(100., 100.), (110., 112.)];
        let (_, y) = super::far_word_spot((100., 100.), 3., (w, h), &stars).unwrap();
        assert!(y < 100., "{y}");
        // Stars on every side: no word (the ring still marks it).
        // (Sorted top to bottom, as the canvas passes them.)
        let boxed = [(110., 88.), (120., 100.), (110., 112.)];
        assert_eq!(super::far_word_spot((100., 100.), 3., (w, h), &boxed), None);
    }

    #[test]
    fn edge_tabs_slide_into_the_nearest_gap() {
        use crate::layout::Rect;
        let tab = |x: f32| Rect::new(x, 680., 40., 22.);
        // A card under where it wants to be (x 100..400): the nearest clear
        // spot is past its nearer edge.
        let cards = [Rect::new(100., 500., 300., 200.)];
        let x = super::clear_spot(150., (4., 1000.), tab, &cards);
        assert!(x + 40. + 4. <= 100. || x - 4. >= 400., "{x}");
        assert!(x < 100., "nearer to the left edge: {x}");
        // Nothing in the way: where it wanted.
        assert_eq!(super::clear_spot(600., (4., 1000.), tab, &cards), 600.);
        // The whole edge covered: where it wanted.
        let wall = [Rect::new(0., 500., 2000., 400.)];
        assert_eq!(super::clear_spot(600., (4., 1000.), tab, &wall), 600.);
    }

    #[test]
    fn edge_pills_only_say_what_the_port_doesnt() {
        assert!(!super::edge_label_adds("done"));
        assert!(!super::edge_label_adds("approved"));
        assert!(super::edge_label_adds("not done ↺ new round"));
        assert!(super::edge_label_adds("pass ≤3, then done"));
        assert!(super::edge_label_adds("fail: stop"));
        assert!(super::edge_label_adds("fail again"));
    }

    use super::*;

    #[test]
    fn arrow_keys_pick_the_nearest_place_that_way() {
        use crate::commands::Direction;
        let t = |n: u64| Target {
            session: SessionId(n),
            node: crate::model::NodeId(0),
        };
        let at = |x: f32, y: f32| Rect::new(x, y, 100., 60.);
        let places = vec![
            (t(0), at(0., 0.)),
            (t(1), at(300., 0.)),   // right
            (t(2), at(300., 400.)), // down-right, far
            (t(3), at(20., 200.)),  // below
            (t(4), at(-300., 10.)), // left
        ];
        let from = at(0., 0.);
        assert_eq!(neighbor(from, &places, Direction::Right), Some(t(1)));
        assert_eq!(neighbor(from, &places, Direction::Down), Some(t(3)));
        assert_eq!(neighbor(from, &places, Direction::Left), Some(t(4)));
        assert_eq!(neighbor(from, &places, Direction::Up), None);
        // Straying sideways costs double: from the right one, down picks
        // the one straight below it, not the nearer one across.
        assert_eq!(neighbor(at(300., 0.), &places, Direction::Down), Some(t(2)));
        // A taller card beside you isn't below you (its centre is lower,
        // but its top isn't past your bottom).
        let side = vec![(t(0), at(0., 0.)), (t(1), Rect::new(-150., 0., 100., 600.))];
        assert_eq!(neighbor(at(0., 0.), &side, Direction::Down), None);
        assert_eq!(neighbor(at(0., 0.), &side, Direction::Left), Some(t(1)));
    }

    #[test]
    fn terminal_previews_drop_prompt_glyphs_and_bare_prompts() {
        assert_eq!(
            readable_line("bengreenier \u{e0b0} ~  \u{f017} 22:04"),
            Some("bengreenier ~ 22:04".into())
        );
        assert_eq!(readable_line("❯ "), None);
        assert_eq!(readable_line("   "), None);
        assert_eq!(
            readable_line("Compiling overhead v0.1.0"),
            Some("Compiling overhead v0.1.0".into())
        );
    }

    #[test]
    fn the_intro_releases_stars_from_the_hole_to_where_they_live() {
        let frame = |hold, kind, ms| IntroFrame {
            hold,
            kind,
            ms,
            held_ms: 1000.,
        };
        let star = Animated {
            rect: Rect::new(390., 290., 20., 20.),
            opacity: 1.,
        };
        let centre = (100., 100.);
        // Holding: on the ring, invisible; the hole shows.
        let hold = frame(true, IntroKind::Lensing, 0.);
        let (a, p, _) = intro_warp(star, &hold, centre, 500., 1.);
        assert_eq!(p, 0.);
        assert_eq!(a.opacity, 0.);
        assert_eq!(hold.hole(), 1.);
        // Early in the release a star is a lensed arc on the ring.
        let (_, p, arc) = intro_warp(
            star,
            &frame(false, IntroKind::Lensing, 300.),
            centre,
            500.,
            1.,
        );
        assert!(p > 0. && p < 0.5, "{p}");
        assert!(arc.is_some(), "smeared on the ring");
        // At the end it's exactly where it lives, fully shown.
        let done = frame(false, IntroKind::Lensing, 1599.);
        let (a, p, arc) = intro_warp(star, &done, centre, 500., 1.);
        assert!((p - 1.).abs() < 1e-4);
        assert!(arc.is_none());
        assert!((a.rect.x - 390.).abs() < 0.01 && (a.rect.y - 290.).abs() < 0.01);
        assert_eq!(a.opacity, 1.);
        // Lines, areas and labels come in after the stars; the hole is gone.
        assert_eq!(done.edges(), 1.);
        assert!(done.labels() > 0.99);
        assert_eq!(done.hole(), 0.);
        assert_eq!(frame(false, IntroKind::Lensing, 900.).edges(), 0.);
        // The quick unwind never shows the hole.
        assert_eq!(frame(false, IntroKind::Quick, 100.).hole(), 0.);
    }

    #[test]
    fn running_time_and_trails() {
        use std::time::Duration;
        assert_eq!(duration_short(Duration::from_secs(30)), "1m");
        assert_eq!(duration_short(Duration::from_secs(4 * 60 + 10)), "4m");
        assert_eq!(duration_short(Duration::from_secs(3600 + 5 * 60)), "1h 5m");
        assert_eq!(duration_short(Duration::from_secs(2 * 3600)), "2h");
        assert_eq!(duration_short(Duration::from_secs(3 * 86_400)), "3d");
        // A fifth lit at once, growing to all of it.
        assert!((trail_fraction(Duration::ZERO) - 0.2).abs() < 1e-6);
        let half = trail_fraction(Duration::from_secs(150));
        assert!(half > 0.2 && half < 1.0, "{half}");
        assert_eq!(trail_fraction(Duration::from_secs(3600)), 1.0);
        // A saved time in the future (clock moved) reads as now.
        assert_eq!(since_unix(crate::model::unix_now() + 100), Duration::ZERO);
    }

    #[test]
    fn ages_read_at_a_glance() {
        use std::time::Duration;
        assert_eq!(ago(Duration::from_secs(5)), "just now");
        assert_eq!(ago(Duration::from_secs(4 * 60 + 10)), "4m ago");
        assert_eq!(ago(Duration::from_secs(2 * 3600)), "2h ago");
        assert_eq!(ago(Duration::from_secs(3 * 86_400)), "3d ago");
    }

    #[test]
    fn grip_drags_resize_by_whole_cells_within_bounds() {
        // 7 × 16 px cells: +70 px wide, +32 px tall → +10 cols, +2 rows.
        assert_eq!(resized_grid((80, 24), 70.0, 32.0, 7.0, 16.0), (90, 26));
        // Small moves round to the nearest cell.
        assert_eq!(resized_grid((80, 24), 3.0, -9.0, 7.0, 16.0), (80, 23));
        // Never smaller than 20 × 4 or larger than 400 × 200.
        assert_eq!(resized_grid((80, 24), -9999.0, -9999.0, 7.0, 16.0), (20, 4));
        assert_eq!(resized_grid((80, 24), 9e6, 9e6, 7.0, 16.0), (400, 200));
    }

    #[test]
    fn cursors_blink_every_half_period() {
        let ms = std::time::Duration::from_millis;
        assert!(cursor_phase_on(ms(0)));
        assert!(!cursor_phase_on(ms(600)));
        assert!(cursor_phase_on(ms(1100)));
    }

    #[test]
    fn pixels_map_to_terminal_cells() {
        // 7 px cells, 16 px lines.
        assert_eq!(cell_at(0.0, 0.0, 7.0, 16.0), (0, 0, false));
        assert_eq!(cell_at(3.0, 15.9, 7.0, 16.0), (0, 0, false));
        assert_eq!(cell_at(4.0, 16.0, 7.0, 16.0), (1, 0, true));
        assert_eq!(cell_at(70.5, 33.0, 7.0, 16.0), (2, 10, false));
    }

    #[test]
    fn camera_rig_keeps_center() {
        let rig = CameraRig::new(500.0, 300.0, 2.0);
        let cam = rig.camera(800.0, 600.0);
        let (wx, wy) = cam.to_world(400.0, 300.0);
        assert!((wx - 500.0).abs() < 1e-3 && (wy - 300.0).abs() < 1e-3);
    }

    #[test]
    fn small_zoom_changes_animate_instead_of_snapping() {
        let mut rig = CameraRig::new(0.0, 0.0, 0.5);
        rig.set_zoom_target(0.7);
        rig.step(1.0 / 60.0, omega_for(0.35));
        let z = rig.zoom();
        assert!(z > 0.5 && z < 0.7, "zoom jumped to {z}");
    }

    #[test]
    fn actual_size_frames_the_whole_session_when_it_fits() {
        // A 1,000-wide view; a session 800 wide whose rightmost branch is
        // near its edge: centring on the branch would cut the session's
        // left side off, so the view moves to fit it.
        let session = Rect::new(0., 0., 800., 600.);
        let branch = Rect::new(560., 200., 220., 120.);
        let (x, _) = super::actual_size_spot(branch, Some(session), 1000., 800.);
        assert!(x - 460. <= 0., "left edge in view: {x}");
        assert!(x + 460. >= 800., "right edge in view: {x}");
        // Wider than the view: centred on the branch, as before.
        let wide = Rect::new(0., 0., 3000., 600.);
        let (x, _) = super::actual_size_spot(branch, Some(wide), 1000., 800.);
        assert_eq!(x, branch.x + branch.w / 2.);
        // The title shows when the branch's header still does...
        let (_, y) = super::actual_size_spot(branch, Some(session), 1000., 800.);
        assert!(y - 360. <= session.y, "title in view: {y}");
        // ...but not at the cost of the branch: deep in a tall session,
        // its header wins.
        let deep = Rect::new(560., 2000., 220., 120.);
        let tall = Rect::new(0., 0., 800., 2400.);
        let (_, y) = super::actual_size_spot(deep, Some(tall), 1000., 800.);
        assert!(
            y - 400. <= deep.y && deep.y + 60. <= y + 400.,
            "header in view: {y}"
        );
    }
}
