//! Root view: status bar, infinite canvas and docked composer, with overlays
//! (settings, command palette) on top.
//!
//! This is where canvas, board and agent actions are handled — once. Menus,
//! keybindings, the palette, the composer and buttons all reach these handlers
//! by dispatching actions. Board edits that start agent work are mirrored to
//! the [`AgentBackend`]; its output is polled and applied on a timer.

use std::time::Duration;

use gpui::{
    Action, App, Context, DismissEvent, Entity, FocusHandle, Focusable, Render, SharedString,
    Subscription, Task, Window, div, prelude::*, px,
};

use crate::backend::{AgentBackend, AgentCommand, AgentDefaults, Attachment, BackendStatus};
use crate::canvas::CanvasView;
use crate::commands::{
    self, ActualSize, AllowSelected, AnswerWithText, BlurTerminal, BranchAt, ChooseSelectedBranch,
    CleanUpWorktrees, CommandContext, ComposeBranchAt, ComposeFork, ComposeLoopText,
    ComposeNewSession, ComposeNewSessionIn, ComposeReply, ControlLoop, DeleteSelectedSession,
    ExploreAlternatives, FocusSession, FocusTarget, FocusTerminal, ForkWithPrompt, FormDecision,
    InterruptSelected, MergeWinner, MoveSelectedToNewSwarm, MoveSelectedToSwarm, NewSwarm,
    NewTerminalSession, NextNeedsInput, PickAnswer, RejectSelected, ResizeTerminal,
    ResolvePermission, RespondToForm, RestartSelectedTerminal, SelectPlanStep, SendMessage,
    SetUpLoop, SetUpLoopGuided, StartSession, TerminalPaste, ToggleCommandPalette, TogglePlanning,
    TogglePlanningSelected, UpdateLoop, ZoomIn, ZoomOut, ZoomToFit,
};
use crate::composer::{Composer, ComposerEvent, ComposerMode};
use crate::model::{
    Board, BoardEvent, FormResponse, NodeId, Placement, SessionBody, SessionId, SwarmId, Target,
};
use crate::palette::{CommandPalette, PaletteEvent};
use crate::settings::Settings;
use crate::terminal::{GridSize, KeyMode, TerminalEvent, Terminals};
use crate::theme::Theme;

const BACKEND_POLL: Duration = Duration::from_millis(90);
/// Frame interval for the "needs input" ring animation.
const PULSE_INTERVAL: Duration = Duration::from_millis(50);
/// How long rings breathe after a branch starts waiting, before settling
/// (an always-on pulse costs a redraw every frame).
const PULSE_DURATION: Duration = Duration::from_secs(5);
const ZOOM_STEP: f32 = 1.25;

/// An open overlay. The subscription lives as long as the overlay.
enum Overlay {
    Palette(Entity<CommandPalette>, #[allow(dead_code)] Subscription),
    Help(
        Entity<crate::help::HelpOverlay>,
        #[allow(dead_code)] Subscription,
    ),
}

/// A swarm's plan before each edit (undo) and after each undo (redo).
#[derive(Default)]
struct PlanHistory {
    undo: Vec<crate::loops::LoopPlan>,
    redo: Vec<crate::loops::LoopPlan>,
}

/// Plan edits kept to undo, per swarm.
const PLAN_UNDO_DEPTH: usize = 100;

/// A repository's name as people say it: its folder's name.
fn repo_name(path: &std::path::Path) -> Option<String> {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
}

/// Where this workspace's board is saved.
pub struct Persistence {
    pub path: std::path::PathBuf,
    pub repo: std::path::PathBuf,
    /// This window's hold on the board; `None` when another overhead has it
    /// (see `read_only`).
    pub _lock: Option<crate::persist::BoardLock>,
    /// Another overhead (this pid, if known) holds the board: show it, never
    /// save it.
    pub read_only: Option<Option<u32>>,
}

/// Save at most this often while the board changes (streaming changes it a lot).
/// Lines of each terminal's history kept across restarts.
const SCROLLBACK_KEPT: usize = 5_000;
/// How often terminal histories are checked for saving.
const SCROLLBACK_EVERY: Duration = Duration::from_secs(5);
const SAVE_INTERVAL: Duration = Duration::from_secs(1);
/// A worktree name usable in paths and branch names.
fn worktree_name(text: &str) -> String {
    let mut out = String::new();
    for c in text.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// How often the worktree list is re-read from git.
const WORKTREE_RESCAN: Duration = Duration::from_secs(3);
/// How long a status-bar message stays.
const FLASH_FOR: Duration = Duration::from_secs(5);

/// What a metadata model job produced.
enum MetaOut {
    Text(String),
    Labels(Vec<String>),
}

/// How long a deleted session can be brought back with ⌘Z.
const UNDO_FOR: Duration = Duration::from_secs(10);

/// A deleted session kept for undo, and where it was on the board.
struct Deleted {
    session: crate::model::Session,
    index: usize,
    at: std::time::Instant,
}

/// Approval card option ids for board actions.
const BOARD_ALLOW: &str = "overhead-board-allow";
const BOARD_DENY: &str = "overhead-board-deny";

/// A board tool action that asks the human first (with approvals on).
#[derive(Clone, Debug)]
enum BoardAction {
    StartLoop(SwarmId),
    ApproveCheck(SwarmId, String),
    Merge(SwarmId),
    RemoveWorktree(crate::model::WorktreeId),
    DeleteSession(SessionId),
    /// Save a swarm's loop as (name, description) to yours or the repo's.
    SaveLoop(SwarmId, crate::loop_library::Source, String, String),
}

impl BoardAction {
    /// The approval card's title (shown after "Wants to:").
    fn describe(&self, board: &Board) -> String {
        let swarm = |id: &SwarmId| {
            board
                .swarm(*id)
                .map(|s| format!("\"{}\"", s.name))
                .unwrap_or_else(|| format!("swarm {}", id.0))
        };
        match self {
            BoardAction::StartLoop(s) => {
                format!("start {}'s loop with no budget or time limit", swarm(s))
            }
            BoardAction::ApproveCheck(s, check) => {
                format!("approve {}'s check command: {check}", swarm(s))
            }
            BoardAction::Merge(s) => format!("merge {}'s winning branch", swarm(s)),
            BoardAction::RemoveWorktree(w) => format!(
                "remove worktree {}",
                board
                    .worktree(*w)
                    .map(|w| w.branch.clone())
                    .unwrap_or_default()
            ),
            BoardAction::DeleteSession(id) => format!(
                "delete session \"{}\"",
                board
                    .session(*id)
                    .map(|s| s.title.clone())
                    .unwrap_or_default()
            ),
            BoardAction::SaveLoop(s, source, name, _) => format!(
                "save {}'s loop as \"{name}\" {}",
                swarm(s),
                match source {
                    crate::loop_library::Source::Repo => "in the repo (.overhead/loops/)",
                    _ => "to your saved loops, replacing the one with that name",
                }
            ),
        }
    }
}

/// An agent's `wait` on branches, answered when they settle or time out.
struct BoardWait {
    id: u64,
    targets: Vec<crate::model::Target>,
    deadline: std::time::Instant,
}

/// Idle agent sessions (see `Workspace::sleep_idle_agents`).
struct IdleAgents {
    checked: std::time::Instant,
    /// Each session's revision and when it last changed.
    seen: std::collections::HashMap<crate::model::SessionId, ((u64, u64), std::time::Instant)>,
    /// Sessions put to sleep, at the revision they slept at (any change, such
    /// as a message, resumes them and makes them eligible again).
    asleep: std::collections::HashMap<crate::model::SessionId, (u64, u64)>,
}

impl Default for IdleAgents {
    fn default() -> Self {
        Self {
            checked: std::time::Instant::now(),
            seen: Default::default(),
            asleep: Default::default(),
        }
    }
}

/// Problems found outside any window (a board that couldn't be read,
/// settings that couldn't be saved). They used to go to stderr only, which
/// nobody running the app sees; a window takes them and says them in its
/// status bar.
#[derive(Default)]
pub struct AppWarnings(pub Vec<String>);

impl gpui::Global for AppWarnings {}

impl AppWarnings {
    /// Add one and let open windows know.
    pub fn push(message: String, cx: &mut App) {
        eprintln!("overhead: {message}");
        cx.default_global::<AppWarnings>().0.push(message);
    }
}

/// `name` in at most `max` characters, cut between words with "…".
fn short_name(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_string();
    }
    let mut out = String::new();
    for word in name.split_whitespace() {
        let next = if out.is_empty() {
            word.to_string()
        } else {
            format!("{out} {word}")
        };
        if next.chars().count() + 1 > max {
            break;
        }
        out = next;
    }
    if out.is_empty() {
        out = name.chars().take(max.saturating_sub(1)).collect();
    }
    format!("{}…", out.trim_end_matches([' ', '·', ',', ':']))
}

/// What the board's agent sessions have cost in all: the total and each
/// swarm's share (most first). `None` when nothing has cost anything yet or
/// costs are list-price guesses for a local model.
type SwarmSpend = Vec<(Option<crate::model::SwarmId>, f64)>;

fn board_spend(board: &Board) -> Option<(f64, SwarmSpend)> {
    if crate::backend::costs_are_estimates() {
        return None;
    }
    let mut by: SwarmSpend = Vec::new();
    for s in &board.sessions {
        let SessionBody::Agent(agent) = &s.body else {
            continue;
        };
        let Some(cost) = agent.root.total_cost() else {
            continue;
        };
        match by.iter_mut().find(|(k, _)| *k == s.swarm) {
            Some((_, c)) => *c += cost,
            None => by.push((s.swarm, cost)),
        }
    }
    let total: f64 = by.iter().map(|(_, c)| c).sum();
    by.sort_by(|a, b| b.1.total_cmp(&a.1));
    (total > 0.0).then_some((total, by))
}

/// A question asked on the side of a branch: a copy of its agent answers
/// (`AgentCommand::AskAside`) and the branch carries on undisturbed.
struct Aside {
    id: u64,
    target: Target,
    question: String,
    /// The copy's agent session, once there is one.
    session: Option<String>,
    /// `None` while the copy is thinking.
    answer: Option<Result<String, String>>,
    /// From a saved board: its copy isn't running in this agent process
    /// (keeping it resumes the session like any branch's; nothing to close).
    restored: bool,
}

/// Per file in `review`, the diff line where its section starts
/// (`diff --git a/<path> …`); `None` past the cap.
fn file_starts(review: &crate::repo::Review) -> Vec<Option<usize>> {
    review
        .files
        .iter()
        .map(|f| {
            let head = format!("diff --git a/{} ", f.path);
            review.lines.iter().position(|l| l.text.starts_with(&head))
        })
        .collect()
}

/// Per diff line in `review`: the language of the file whose section it's in
/// (from each `diff --git a/<path> b/<path>` line).
fn line_langs(review: &crate::repo::Review) -> Vec<Option<crate::syntax::Lang>> {
    let mut lang = None;
    review
        .lines
        .iter()
        .map(|l| {
            if let Some(rest) = l.text.strip_prefix("diff --git a/") {
                let path = rest.split(" b/").next().unwrap_or(rest);
                lang = crate::syntax::lang_for(path);
            }
            lang
        })
        .collect()
}

/// A session's changes under review (`ReviewChanges`): a diff of its
/// worktree since it branched, over the canvas.
struct ReviewPanel {
    session: crate::model::SessionId,
    title: String,
    /// Its worktree and that worktree's branch, when it has its own.
    worktree: Option<(crate::model::WorktreeId, String)>,
    /// The branch it branched from (the repository's checkout).
    base: Option<String>,
    /// `None` while git works.
    result: Option<Result<std::sync::Arc<crate::repo::Review>, String>>,
    /// Per file in `result`: the diff line where its section starts.
    starts: Vec<Option<usize>>,
    /// Per diff line: the language of the file it belongs to (code colours).
    langs: std::sync::Arc<Vec<Option<crate::syntax::Lang>>>,
    /// The diff's scroll position (clicking a file jumps there).
    scroll: gpui::UniformListScrollHandle,
    /// The longest diff line (sizes the diff's width; it scrolls sideways).
    widest: Option<usize>,
    /// Checkouts it can merge into (branch, path), and the chosen one.
    targets: Vec<(String, std::path::PathBuf)>,
    into: usize,
}

/// How long a warning stays (longer than a flash: it explains a surprise).
const WARN_FOR: Duration = Duration::from_secs(15);

pub struct Workspace {
    focus_handle: FocusHandle,
    /// A short message in the status bar (e.g. why a loop couldn't start),
    /// when it was shown, and for how long.
    flash: Option<(SharedString, std::time::Instant, Duration)>,
    /// Questions asked on the side (`AskAside`), newest last, shown over the
    /// canvas until dismissed or kept.
    asides: Vec<Aside>,
    next_aside: u64,
    review: Option<ReviewPanel>,
    /// Check approvals already announced (once each).
    announced_approvals: std::collections::HashSet<(SwarmId, String)>,
    /// Held while keystrokes go to a terminal (`active_terminal`).
    terminal_focus: FocusHandle,
    /// The review panel takes the keyboard while open (⎋ closes it).
    review_focus: FocusHandle,
    active_terminal: Option<SessionId>,
    /// Text the input method is composing for the active terminal (dead
    /// key, IME), drawn at its cursor until committed.
    terminal_preedit: Option<String>,
    /// Hash of each terminal history last written (only changes are saved).
    scrollback_written: std::collections::HashMap<SessionId, u64>,
    /// When histories were last checked (the save timer does it every 5 s).
    scrollback_checked: std::time::Instant,
    terminals: Entity<Terminals>,
    board: Entity<Board>,
    canvas: Entity<CanvasView>,
    composer: Entity<Composer>,
    backend: Box<dyn AgentBackend>,
    /// The Settings agent choice the running backend was started with.
    agent_command: Option<String>,
    /// The mode and model running agents were last configured with.
    agent_defaults: AgentDefaults,
    overlay: Option<Overlay>,
    persistence: Option<Persistence>,
    /// The board changed since it was last saved.
    board_dirty: bool,
    /// What the saves so far wrote, so unchanged sessions aren't rewritten.
    written: std::sync::Arc<std::sync::Mutex<crate::persist::Written>>,
    /// Each session's revision at the last save (only changed ones are
    /// serialized and written).
    saved_revisions: crate::persist::SavedRevisions,
    /// Which agent sessions have been quiet, and which were put to sleep.
    idle: IdleAgents,
    started: std::time::Instant,
    /// Rings breathe until this instant; set when a new branch starts waiting.
    pulse_until: std::time::Instant,
    /// Branches that were waiting at the last board change.
    known_waiting: Vec<crate::model::Target>,
    fps: Entity<crate::fps::FpsMeter>,
    /// The find bar (⌘F), its matches (branch, entry) and the current one.
    find: Option<(Entity<crate::find::FindBar>, Subscription)>,
    find_hits: Vec<(crate::model::Target, Option<usize>)>,
    find_at: usize,
    /// Listening for outside agents (Settings → "Let outside agents use the
    /// board"); see `bridge.rs`.
    bridge: Option<crate::bridge::Bridge>,
    /// Metadata model jobs in flight (`meta::Job::key`), when it last looked
    /// for work, and until when it rests after an error.
    meta_in_flight: std::collections::HashSet<(u8, u64)>,
    meta_checked: std::time::Instant,
    meta_resting: Option<std::time::Instant>,
    /// The last deleted session, until ⌘Z brings it back or time runs out.
    recently_deleted: Option<Deleted>,
    /// Risky board actions waiting on an approval card, by the asking branch.
    board_approvals: std::collections::HashMap<crate::model::Target, (u64, BoardAction)>,
    /// Jev judge requests not yet answered: (swarm, iteration, step).
    jev_in_flight: std::collections::HashSet<(SwarmId, u32, crate::loops::StepId, u32)>,
    /// Saved loops for the planning inspector (re-read when planning opens
    /// and after a save or import).
    saved_loops: Vec<crate::loop_library::Entry>,
    /// Each swarm's plan edits to undo and redo (planning mode, ⌘Z / ⇧⌘Z).
    plan_history: std::collections::HashMap<SwarmId, PlanHistory>,
    /// The planning inspector's "How it runs" fields are showing.
    how_it_runs: bool,
    /// A dry run of the planned swarm's loop (planning mode).
    dry_run: Option<crate::dry_run::DryRun>,
    /// Board tool `wait` calls not yet answered.
    board_waits: Vec<BoardWait>,
    /// OS notifications and the dock badge.
    notifier: Box<dyn crate::notify::Notifier>,
    notices: crate::notify::Rules,
    /// Sends the pending notice once it's due.
    notice_timer: Option<Task<()>>,
    window_active: bool,
    /// The count on the dock badge.
    badge: usize,
    _poll: Task<()>,
    _rescan: Task<()>,
    _pulse: Task<()>,
    _save: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(
        board: Board,
        mut backend: Box<dyn AgentBackend>,
        persistence: Option<Persistence>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Branches saved by a previous run get their agent sessions back,
        // lazily, the first time they're used.
        if persistence.is_some() {
            let defaults = Self::agent_defaults(cx);
            for (target, agent_session) in board.agent_sessions() {
                let cwd = cwd_for(&board, target.session);
                backend.submit(AgentCommand::Attach {
                    target,
                    agent_session,
                    cwd,
                    defaults: defaults.clone(),
                });
            }
        }
        let board = cx.new(|_| board);
        let palette = cx.global::<Theme>().terminal_palette();
        let terminals = cx.new(|_| {
            let mut terminals = Terminals::new();
            terminals.set_palette(palette);
            terminals
        });
        // "Match system": follow macOS switching between light and dark.
        window
            .observe_window_appearance(|_, cx| crate::apply_theme(cx))
            .detach();
        let canvas = cx.new(|cx| CanvasView::new(board.clone(), terminals.clone(), cx));
        let frame_log = crate::fps::SharedFrameLog::default();
        canvas.update(cx, |c, _| c.set_frame_log(frame_log.clone()));
        let fps = cx.new(|cx| crate::fps::FpsMeter::new(frame_log, cx));
        let terminal_focus = cx.focus_handle();
        let composer = cx.new(|cx| Composer::new(board.clone(), canvas.clone(), window, cx));

        let subscriptions = vec![
            cx.observe_global::<AppWarnings>(|this, cx| this.take_warnings(cx)),
            // Light or dark: terminals take the matching palette, and the
            // canvas (a cached view) redraws in the new colours.
            cx.observe_global::<Theme>(|this, cx| {
                let palette = cx.global::<Theme>().terminal_palette();
                this.terminals.update(cx, |t, cx| {
                    t.set_palette(palette);
                    cx.notify();
                });
                this.canvas.update(cx, |_, cx| cx.notify());
                this.composer.update(cx, |_, cx| cx.notify());
                cx.notify();
            }),
            // Choosing another agent in Settings restarts the backend.
            cx.observe_global::<Settings>(|this, cx| {
                let wanted = cx.global::<Settings>().agent_command.clone();
                if wanted != this.agent_command {
                    this.switch_agent(wanted, cx);
                }
                // A new permission mode or model applies to running agents
                // too, not just to sessions started from now on.
                let defaults = Self::agent_defaults(cx);
                if defaults != this.agent_defaults {
                    this.agent_defaults = defaults.clone();
                    for command in crate::loops::reconfigure(this.board.read(cx), &defaults) {
                        this.backend.submit(command);
                    }
                }
                // e.g. the FPS meter turned on or off.
                cx.notify();
            }),
            cx.observe(&board, |this, board, cx| {
                this.board_dirty = true;
                // Once a real board has two sessions, say once (ever) that
                // they can be arranged: the handle is otherwise only a
                // cursor change.
                if this.persistence.is_some()
                    && board.read(cx).sessions.len() >= 2
                    && !cx.global::<Settings>().seen_drag_hint
                {
                    this.flash_for(
                        "Tip: drag a session by its header to arrange the canvas; ⌘K → Pin session keeps one first",
                        WARN_FOR,
                        cx,
                    );
                    cx.dispatch_action(&crate::commands::UpdateSetting(
                        crate::settings::SettingChange::SeenDragHint,
                    ));
                }
                // A branch that newly needs input starts the pulse (and may
                // send a notification).
                let waiting = board.read(cx).waiting_targets();
                let newly: Vec<crate::notify::Event> = waiting
                    .iter()
                    .filter(|t| !this.known_waiting.contains(t))
                    .map(|t| crate::notify::Event::NeedsInput(t.clone()))
                    .collect();
                if !newly.is_empty() {
                    this.pulse_until = std::time::Instant::now() + PULSE_DURATION;
                    this.queue_notice(newly, cx);
                }
                this.set_badge(waiting.len());
                this.known_waiting = waiting;
                cx.notify()
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.window_active = window.is_window_active();
                if this.window_active {
                    // Whatever was about to be announced has been seen.
                    this.notices.activated();
                    this.notice_timer = None;
                }
                cx.notify()
            }),
            cx.observe_in(&canvas, window, |this, canvas, window, cx| {
                // Selecting something else takes the keyboard out of a terminal.
                if let Some(id) = this.active_terminal
                    && canvas.read(cx).selected_session() != Some(id)
                {
                    this.leave_terminal(window, cx);
                }
                cx.notify()
            }),
            cx.subscribe(
                &canvas,
                |_, _, event: &crate::canvas::CanvasEvent, cx| match event {
                    crate::canvas::CanvasEvent::RingsMoved => cx.notify(),
                },
            ),
            cx.on_focus_out(&terminal_focus, window, |this, _, _, cx| {
                this.active_terminal = None;
                this.with_canvas(cx, |c, cx| c.set_focused_terminal(None, cx));
            }),
            cx.subscribe(
                &terminals,
                |this, _, event: &TerminalEvent, cx| match event {
                    TerminalEvent::Exited(id, code) => {
                        let (id, code) = (*id, *code);
                        this.board.update(cx, |board, cx| {
                            if board.terminal_exited(id, code) {
                                cx.notify();
                            }
                        });
                    }
                },
            ),
            // Don't lose the last second of changes on quit.
            cx.on_app_quit(|this: &mut Self, cx| {
                this.save_now(cx);
                async {}
            }),
            cx.observe_global::<Settings>(|_, cx| cx.notify()),
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event: &ComposerEvent, window, _| match event {
                    ComposerEvent::Blur => this.focus_handle.focus(window),
                },
            ),
        ];

        // Pick up worktrees made or removed while we run (by you in a shell,
        // or by an agent), on a background thread every few seconds.
        let repo = persistence.as_ref().map(|p| p.repo.clone());
        // Which repository this window is: in the title (the Window menu,
        // ⌘`, Mission Control) as well as the top bar.
        if let Some(name) = repo.as_deref().and_then(repo_name) {
            window.set_window_title(&format!("{name} — overhead"));
        }
        let rescan = cx.spawn(async move |this, cx| {
            let Some(repo) = repo else { return };
            loop {
                cx.background_executor().timer(WORKTREE_RESCAN).await;
                let dir = repo.clone();
                let current = cx
                    .background_executor()
                    .spawn(async move { crate::repo::worktrees(&dir) })
                    .await;
                let alive = this.update(cx, |this, cx| {
                    this.board.update(cx, |board, cx| {
                        if board.sync_worktrees(&current) {
                            cx.notify();
                        }
                    });
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        // Drain backend output into the board.
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BACKEND_POLL).await;
                let alive = this.update(cx, |this, cx| {
                    let _timed = crate::perf::Timed::start(crate::perf::Work::Poll);
                    this.publish_agent_status(cx);
                    // The board is up and the agent answered (or gave up):
                    // the opening black hole lets the galaxy go.
                    if !matches!(this.backend.status(), BackendStatus::Starting) {
                        let quick = this.backend.simulated();
                        this.canvas.update(cx, |c, cx| c.intro_ready(quick, cx));
                    }
                    // Pausing the demo never pauses real agents.
                    if this.backend.simulated() && !cx.global::<Settings>().simulate_activity {
                        return;
                    }
                    // With a metadata model naming things, the agents'
                    // own titles are dropped.
                    let own_titles = {
                        let s = cx.global::<Settings>();
                        s.meta_provider == crate::meta::Provider::Agent || !s.meta_names
                    };
                    let (requests, updates): (Vec<_>, Vec<_>) = this
                        .backend
                        .poll()
                        .into_iter()
                        .filter(|u| {
                            own_titles || !matches!(u, crate::model::AgentUpdate::Title { .. })
                        })
                        .partition(|u| {
                            matches!(
                                u,
                                crate::model::AgentUpdate::BoardRequest { .. }
                                    | crate::model::AgentUpdate::AsideAnswered { .. }
                            )
                        });
                    if !updates.is_empty() {
                        let binds = this.board.update(cx, |board, cx| {
                            let mut changed = false;
                            for update in updates {
                                changed |= board.apply(update);
                            }
                            if changed {
                                cx.notify();
                            }
                            board.take_subagent_binds()
                        });
                        // New subagent branches: route their traffic there.
                        for (target, child) in binds {
                            this.backend
                                .submit(AgentCommand::BindSubagent { target, child });
                        }
                    }
                    for request in requests {
                        match request {
                            crate::model::AgentUpdate::BoardRequest {
                                id,
                                caller,
                                tool,
                                args,
                            } => this.board_request(id, &caller, &tool, &args, cx),
                            crate::model::AgentUpdate::AsideAnswered {
                                ask,
                                session,
                                answer,
                                ..
                            } => this.aside_answered(ask, session, answer, cx),
                            _ => {}
                        }
                    }
                    // Finished helpers report to their agent (also ones loaded
                    // from a saved board).
                    this.board.update(cx, |board, cx| {
                        if board.settle_helpers() {
                            cx.notify();
                        }
                    });
                    this.sync_bridge(cx);
                    let outside = this.bridge.as_ref().map(|b| b.poll()).unwrap_or_default();
                    for call in outside {
                        this.board_request(
                            call.id,
                            &crate::bridge::OUTSIDE,
                            &call.tool,
                            &call.args,
                            cx,
                        );
                    }
                    this.check_board_waits(cx);
                    this.run_meta(cx);
                    this.run_loops(cx);
                    this.sleep_idle_agents(cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        // Animate the pulse rings by re-rendering only the workspace (cheap);
        // the canvas is a cached view and stays untouched.
        let rings = canvas.read(cx).pulse_rings();
        let pulse = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PULSE_INTERVAL).await;
                let any = !rings.borrow().is_empty();
                let alive = this.update(cx, |this, cx| {
                    if any && std::time::Instant::now() < this.pulse_until {
                        cx.notify()
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let known_waiting = board.read(cx).waiting_targets();
        let save = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SAVE_INTERVAL).await;
                if this
                    .update(cx, |this, cx| {
                        this.save_if_dirty(cx);
                        this.save_scrollbacks(false, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window);

        // A clicked notification lands on its branch, like ⌘J.
        if let Some(mut clicks) = crate::notify::clicks() {
            cx.spawn_in(window, async move |this, cx| {
                use futures::StreamExt;
                while let Some(target) = clicks.next().await {
                    let landed = this.update_in(cx, |this, window, cx| {
                        cx.activate(true);
                        window.activate_window();
                        if this.board.read(cx).node(&target).is_some() {
                            this.with_canvas(cx, |c, cx| c.focus(target, cx));
                            this.compose(ComposerMode::Reply, window, cx);
                        }
                    });
                    if landed.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }

        let mut this = Self {
            focus_handle,
            flash: None,
            // Answered asides saved with the board come back.
            asides: board
                .read(cx)
                .asides
                .iter()
                .enumerate()
                .map(|(i, a)| Aside {
                    id: i as u64 + 1,
                    target: a.target.clone(),
                    question: a.question.clone(),
                    session: a.session.clone(),
                    answer: Some(Ok(a.answer.clone())),
                    restored: true,
                })
                .collect(),
            next_aside: board.read(cx).asides.len() as u64,
            review: None,
            announced_approvals: Default::default(),
            terminal_focus,
            review_focus: cx.focus_handle(),
            terminal_preedit: None,
            scrollback_written: Default::default(),
            scrollback_checked: std::time::Instant::now(),
            active_terminal: None,
            terminals,
            board,
            canvas,
            composer,
            backend,
            agent_command: cx.global::<Settings>().agent_command.clone(),
            agent_defaults: Self::agent_defaults(cx),
            overlay: None,
            persistence,
            board_dirty: false,
            written: Default::default(),
            saved_revisions: Default::default(),
            idle: IdleAgents::default(),
            started: std::time::Instant::now(),
            pulse_until: std::time::Instant::now() + PULSE_DURATION,
            known_waiting,
            fps,
            find: None,
            find_hits: Vec::new(),
            find_at: 0,
            board_approvals: Default::default(),
            recently_deleted: None,
            meta_in_flight: Default::default(),
            meta_checked: std::time::Instant::now(),
            meta_resting: None,
            bridge: None,
            board_waits: Vec::new(),
            jev_in_flight: Default::default(),
            saved_loops: Vec::new(),
            plan_history: std::collections::HashMap::new(),
            how_it_runs: false,
            dry_run: None,
            notifier: crate::notify::system(),
            notices: Default::default(),
            notice_timer: None,
            window_active: window.is_window_active(),
            badge: 0,
            _poll: poll,
            _rescan: rescan,
            _pulse: pulse,
            _save: save,
            _subscriptions: subscriptions,
        };
        // Anything that went wrong while loading this board.
        this.take_warnings(cx);
        // Terminals on the board (restored or demo) get a fresh shell.
        let ids: Vec<SessionId> = this
            .board
            .read(cx)
            .sessions
            .iter()
            .filter(|s| matches!(s.body, SessionBody::Terminal(_)))
            .map(|s| s.id)
            .collect();
        for id in ids {
            this.start_terminal(id, cx);
        }
        this
    }

    // --- loops -------------------------------------------------------------

    fn model_label(defaults: &AgentDefaults) -> String {
        match defaults.model.as_str() {
            // Say which model it really is when the environment picks one.
            "default" => crate::backend::env_model().unwrap_or_else(|| "claude".to_string()),
            m => format!("claude · {m}"),
        }
    }

    fn now_unix() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    /// Creates worktrees for Best-of-N candidates: real ones in the repo, or
    /// stand-ins in the demo (which has no repo).
    /// Saved loops to start from: built-ins, yours (data dir) and this
    /// repo's (`.overhead/loops/`); plus files that didn't parse.
    fn loop_library(&self) -> (Vec<crate::loop_library::Entry>, Vec<String>) {
        let data = crate::persist::data_dir();
        let repo = self.persistence.as_ref().map(|p| p.repo.clone());
        crate::loop_library::list(data.as_deref(), repo.as_deref())
    }

    fn worktree_maker(
        &self,
    ) -> impl Fn(&str, Option<&str>) -> Result<(String, String), String> + use<> {
        let repo = self.persistence.as_ref().map(|p| p.repo.clone());
        move |name: &str, base: Option<&str>| match &repo {
            Some(repo) => crate::repo::add_worktree(repo, name, base),
            None => Ok((
                format!("~/src/overhead/.claude/worktrees/{name}"),
                format!("overhead/{name}"),
            )),
        }
    }

    /// Advance running loops (finished iterations, guards, next iteration).
    /// Close the agent processes of sessions quiet for
    /// `agent_sleep_after_min` (each Claude process holds ~100–300 MB). The
    /// backend keeps them resumable; the next message or fork resumes them.
    /// Checked every 30 s.
    fn sleep_idle_agents(&mut self, cx: &mut Context<Self>) {
        const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(30);
        let now = std::time::Instant::now();
        if self.read_only() || now.duration_since(self.idle.checked) < CHECK_EVERY {
            return;
        }
        self.idle.checked = now;
        let after = cx.global::<Settings>().agent_sleep_after_min;
        let board = self.board.read(cx);
        let quiet_for = std::time::Duration::from_secs(after as u64 * 60);
        let mut sleep = Vec::new();
        for s in &board.sessions {
            let rev = board.revision(s.id);
            let seen = self.idle.seen.entry(s.id).or_insert((rev, now));
            if seen.0 != rev {
                *seen = (rev, now);
            }
            if after == 0
                || self.idle.asleep.get(&s.id) == Some(&rev)
                || now.duration_since(seen.1) < quiet_for
                || !board.can_sleep(s.id)
            {
                continue;
            }
            self.idle.asleep.insert(s.id, rev);
            sleep.push(s.id);
        }
        self.idle.seen.retain(|id, _| board.session(*id).is_some());
        self.idle
            .asleep
            .retain(|id, _| board.session(*id).is_some());
        let defaults = Self::agent_defaults(cx);
        for session in sleep {
            let cwd = self.cwd_for(session, cx);
            self.backend.submit(AgentCommand::Sleep {
                session,
                cwd,
                defaults: defaults.clone(),
            });
        }
    }

    fn run_loops(&mut self, cx: &mut Context<Self>) {
        let any = self.board.read(cx).swarms.iter().any(|s| {
            s.run
                .as_ref()
                .is_some_and(|r| !matches!(r.state, crate::loops::RunState::Finished(_)))
        });
        if !any {
            return;
        }
        let defaults = Self::agent_defaults(cx);
        let label = Self::model_label(&defaults);
        let make_worktree = self.worktree_maker();
        let env = crate::loops::LoopEnv {
            defaults: &defaults,
            model_label: &label,
            now: Self::now_unix(),
            cwd_for: &cwd_for,
            make_worktree: &make_worktree,
        };
        let before = Self::unfinished_swarms(self.board.read(cx));
        let commands = self.board.update(cx, |board, cx| {
            let before: Vec<_> = board.swarms.iter().map(|s| s.run.clone()).collect();
            let commands = crate::loops::tick(board, &env);
            let after: Vec<_> = board.swarms.iter().map(|s| s.run.clone()).collect();
            if before != after {
                cx.notify();
            }
            commands
        });
        self.apply_loop_effects(commands, cx);
        // A Jev judge step with no request in flight (the app quit before
        // Jev answered): ask again.
        let lost: Vec<_> = crate::loops::jev_waiting(self.board.read(cx))
            .into_iter()
            .filter(|w| !self.jev_in_flight.contains(w))
            .collect();
        let resumed: Vec<_> = lost
            .into_iter()
            .filter_map(|(swarm, _, _, token)| {
                crate::loops::resume_jev(self.board.read(cx), swarm, token, &env)
            })
            .collect();
        self.apply_loop_effects(resumed, cx);
        self.after_runs_finish(before, cx);
        self.announce_approvals(cx);
    }

    /// Tell the human when a loop starts waiting for a check approval.
    fn announce_approvals(&mut self, cx: &mut Context<Self>) {
        let waiting: Vec<(SwarmId, String, String)> = self
            .board
            .read(cx)
            .swarms
            .iter()
            .filter_map(|s| {
                let command = s.run.as_ref()?.awaiting_approval()?.to_string();
                Some((s.id, s.name.clone(), command))
            })
            .collect();
        for (swarm, name, command) in waiting {
            if self.announced_approvals.insert((swarm, command.clone())) {
                let palette = crate::keymap::keys(cx, &ToggleCommandPalette)
                    .map(|k| format!(" ({k})"))
                    .unwrap_or_default();
                self.flash(
                    format!(
                        "{name} wants to run `{command}`: approve it on the swarm or in the command palette{palette}"
                    ),
                    cx,
                );
            }
        }
    }

    /// Carry out what the loop engine asked for: agent commands go to the
    /// backend; check commands run off the main thread and report back.
    fn apply_loop_effects(
        &mut self,
        effects: Vec<crate::loops::LoopEffect>,
        cx: &mut Context<Self>,
    ) {
        use crate::loops::LoopEffect;
        for effect in effects {
            match effect {
                LoopEffect::Agent(command) => self.backend.submit(command),
                LoopEffect::Jev {
                    swarm,
                    iteration,
                    step,
                    token,
                    goal,
                    candidates,
                    pass_at,
                } => {
                    self.jev_in_flight.insert((swarm, iteration, step, token));
                    let settings = cx.global::<Settings>();
                    let config = crate::jev::JevConfig::resolve(
                        settings.jev_provider,
                        &settings.jev_endpoint,
                        &settings.jev_model,
                    );
                    let demo = self.persistence.is_none();
                    let job = cx.background_executor().spawn(async move {
                        let many = candidates.len() > 1;
                        if demo {
                            // The demo has no repo or key: pretend, quickly.
                            std::thread::sleep(Duration::from_millis(800));
                            let pass = candidates
                                .iter()
                                .all(|(c, _)| !c.final_message.contains("fail"));
                            return Ok(crate::loops::Verdict {
                                pass,
                                winner: many.then_some(1),
                                feedback: "(demo) Jev judged it.".into(),
                                outcome: None,
                            });
                        }
                        let evidence: Vec<_> = candidates
                            .into_iter()
                            .map(|(mut c, dir)| {
                                c.changes = crate::repo::changes(&dir);
                                c
                            })
                            .collect();
                        let body = crate::jev::request(&goal, &config.model, &evidence);
                        let response = crate::jev::ask(&config, &body)?;
                        crate::jev::verdict(&response, many, pass_at)
                    });
                    cx.spawn(async move |this, cx| {
                        let result = job.await;
                        let _ = this.update(cx, |this, cx| {
                            this.on_jev_done(swarm, iteration, step, token, result, cx)
                        });
                    })
                    .detach();
                }
                LoopEffect::Merge {
                    swarm,
                    iteration,
                    step,
                    token,
                    into,
                    into_branch,
                    branches,
                    message,
                } => {
                    let demo = self.persistence.is_none();
                    let merging = branches.clone();
                    let job = cx.background_executor().spawn(async move {
                        if demo {
                            // The demo has no repo: pretend, quickly.
                            std::thread::sleep(Duration::from_millis(800));
                            return Ok(());
                        }
                        // In order; the first that doesn't merge stops it.
                        for branch in &merging {
                            crate::repo::merge_branch(&into, branch, &message)
                                .map_err(|e| format!("{branch}: {e}"))?;
                        }
                        Ok(())
                    });
                    cx.spawn(async move |this, cx| {
                        let result = job.await;
                        let _ = this.update(cx, |this, cx| {
                            this.on_merge_done(
                                crate::loops::MergeReport {
                                    swarm,
                                    iteration,
                                    step,
                                    token,
                                    branches,
                                    into_branch,
                                    result,
                                },
                                cx,
                            )
                        });
                    })
                    .detach();
                }
                LoopEffect::RunCheck {
                    swarm,
                    iteration,
                    step,
                    token,
                    key,
                    cwd,
                    command,
                    timeout,
                } => {
                    let demo = self.persistence.is_none();
                    let job = cx.background_executor().spawn(async move {
                        if demo {
                            // The demo has no repo: pretend, quickly.
                            std::thread::sleep(Duration::from_millis(800));
                            let ok = !command.contains("fail");
                            return (
                                Some(if ok { 0 } else { 1 }),
                                format!(
                                    "(demo) $ {command}\n{}",
                                    if ok { "ok" } else { "1 failed" }
                                ),
                            );
                        }
                        crate::repo::run_check(&cwd, &command, timeout)
                    });
                    cx.spawn(async move |this, cx| {
                        let (code, output) = job.await;
                        let _ = this.update(cx, |this, cx| {
                            this.on_check_done(swarm, iteration, step, token, key, code, output, cx)
                        });
                    })
                    .detach();
                }
            }
        }
    }

    fn on_jev_done(
        &mut self,
        swarm: SwarmId,
        iteration: u32,
        step: crate::loops::StepId,
        token: u32,
        result: Result<crate::loops::Verdict, String>,
        cx: &mut Context<Self>,
    ) {
        self.jev_in_flight.remove(&(swarm, iteration, step, token));
        if let Err(e) = &result {
            eprintln!("overhead: Jev judge: {e}");
        }
        let defaults = Self::agent_defaults(cx);
        let label = Self::model_label(&defaults);
        let make_worktree = self.worktree_maker();
        let env = crate::loops::LoopEnv {
            defaults: &defaults,
            model_label: &label,
            now: Self::now_unix(),
            cwd_for: &cwd_for,
            make_worktree: &make_worktree,
        };
        let before = Self::unfinished_swarms(self.board.read(cx));
        let effects = self.board.update(cx, |board, cx| {
            let effects =
                crate::loops::jev_done(board, swarm, iteration, step, token, result, &env);
            cx.notify();
            effects
        });
        self.apply_loop_effects(effects, cx);
        self.after_runs_finish(before, cx);
    }

    fn on_merge_done(&mut self, report: crate::loops::MergeReport, cx: &mut Context<Self>) {
        let message = match &report.result {
            Ok(()) => format!(
                "Merged {} into {}",
                report.branches.join(", "),
                report.into_branch
            ),
            Err(e) => format!("Didn't merge into {}: {e}", report.into_branch),
        };
        let defaults = Self::agent_defaults(cx);
        let label = Self::model_label(&defaults);
        let make_worktree = self.worktree_maker();
        let env = crate::loops::LoopEnv {
            defaults: &defaults,
            model_label: &label,
            now: Self::now_unix(),
            cwd_for: &cwd_for,
            make_worktree: &make_worktree,
        };
        let before = Self::unfinished_swarms(self.board.read(cx));
        let effects = self.board.update(cx, |board, cx| {
            let effects = crate::loops::merge_done(board, report, &env);
            cx.notify();
            effects
        });
        self.flash(message, cx);
        self.apply_loop_effects(effects, cx);
        self.after_runs_finish(before, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn on_check_done(
        &mut self,
        swarm: SwarmId,
        iteration: u32,
        step: crate::loops::StepId,
        token: u32,
        key: usize,
        code: Option<i32>,
        output: String,
        cx: &mut Context<Self>,
    ) {
        let defaults = Self::agent_defaults(cx);
        let label = Self::model_label(&defaults);
        let make_worktree = self.worktree_maker();
        let env = crate::loops::LoopEnv {
            defaults: &defaults,
            model_label: &label,
            now: Self::now_unix(),
            cwd_for: &cwd_for,
            make_worktree: &make_worktree,
        };
        let before = Self::unfinished_swarms(self.board.read(cx));
        let effects = self.board.update(cx, |board, cx| {
            let effects = crate::loops::check_done(
                board,
                crate::loops::CheckReport {
                    swarm,
                    iteration,
                    step,
                    token,
                    key,
                    ok: code == Some(0),
                    code,
                    output,
                },
                &env,
            );
            cx.notify();
            effects
        });
        self.apply_loop_effects(effects, cx);
        self.after_runs_finish(before, cx);
    }

    /// Swarms whose run hasn't finished.
    fn unfinished_swarms(board: &Board) -> Vec<SwarmId> {
        board
            .swarms
            .iter()
            .filter(|s| {
                s.run
                    .as_ref()
                    .is_some_and(|r| !matches!(r.state, crate::loops::RunState::Finished(_)))
            })
            .map(|s| s.id)
            .collect()
    }

    /// Runs that just finished get their worktrees cleaned up, if the setting
    /// says so.
    fn after_runs_finish(&mut self, before: Vec<SwarmId>, cx: &mut Context<Self>) {
        let settings = cx.global::<Settings>();
        let (merge, cleanup) = (settings.merge_winner, settings.cleanup_worktrees);
        let still = Self::unfinished_swarms(self.board.read(cx));
        let finished: Vec<SwarmId> = before.into_iter().filter(|s| !still.contains(s)).collect();
        self.queue_notice(
            finished
                .iter()
                .map(|s| crate::notify::Event::LoopFinished(*s))
                .collect(),
            cx,
        );
        for swarm in finished {
            // Merge first: cleanup keeps the winner's branch either way.
            if merge && crate::loops::merge_plan(self.board.read(cx), swarm, true).is_some() {
                self.merge_winner(swarm, true, cx);
            }
            if cleanup && crate::loops::cleanup_plan(self.board.read(cx), swarm).is_some() {
                self.clean_up_worktrees(swarm, cx);
            }
        }
    }

    /// Merge a finished run's winning branch into the checkout it started
    /// from. Never touches a dirty checkout; conflicts are aborted.
    fn merge_winner(&mut self, swarm: SwarmId, completed_only: bool, cx: &mut Context<Self>) {
        let message = match self.try_merge_winner(swarm, completed_only, cx) {
            Ok(m) | Err(m) => m,
        };
        self.flash(message, cx);
    }

    /// Merge a run's winner; the outcome as a sentence either way.
    fn try_merge_winner(
        &mut self,
        swarm: SwarmId,
        completed_only: bool,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let Some(merge) = crate::loops::merge_plan(self.board.read(cx), swarm, completed_only)
        else {
            return Err("No winner to merge".into());
        };
        // The demo has no repo: record the merge without touching git.
        let result = match &self.persistence {
            Some(_) => crate::repo::merge_branch(
                std::path::Path::new(&merge.into_path),
                &merge.branch,
                &merge.message,
            ),
            None => Ok(()),
        };
        match result {
            Ok(()) => {
                self.board.update(cx, |board, cx| {
                    if board.mark_loop_merged(swarm, merge.branch.clone()) {
                        cx.notify();
                    }
                });
                Ok(format!(
                    "Merged {} into {}",
                    merge.branch, merge.into_branch
                ))
            }
            Err(e) => Err(format!("Didn't merge {}: {e}", merge.branch)),
        }
    }

    /// Remove a finished run's candidate worktrees (never forced) and the
    /// losing candidates' branches.
    fn clean_up_worktrees(&mut self, swarm: SwarmId, cx: &mut Context<Self>) {
        let Some(plan) = crate::loops::cleanup_plan(self.board.read(cx), swarm) else {
            self.flash("No loop worktrees to clean up", cx);
            return;
        };
        let repo = self.persistence.as_ref().map(|p| p.repo.clone());
        let mut removed = 0;
        let mut kept_dirty = Vec::new();
        for (path, branch, delete_branch) in &plan.worktrees {
            // The demo has no repo: nothing on disk to remove.
            let Some(repo) = &repo else {
                removed += 1;
                continue;
            };
            match crate::repo::remove_worktree(repo, path) {
                Ok(()) => {
                    removed += 1;
                    if *delete_branch && let Err(e) = crate::repo::delete_branch(repo, branch) {
                        eprintln!("overhead: couldn't delete {branch}: {e}");
                    }
                }
                Err(_) => kept_dirty.push(branch.clone()),
            }
        }
        self.board.update(cx, |board, cx| {
            if board.mark_loop_cleaned(swarm) {
                cx.notify();
            }
        });
        let mut message = format!("Cleaned up {removed} loop worktrees");
        if let Some(keep) = &plan.keep {
            message.push_str(&format!(" · result on {keep}"));
        }
        if !kept_dirty.is_empty() {
            message.push_str(&format!(
                " · kept {} with uncommitted changes",
                kept_dirty.len()
            ));
        }
        self.flash(message, cx);
    }

    fn control_loop(&mut self, a: &ControlLoop, _: &mut Window, cx: &mut Context<Self>) {
        if let Err(message) = self.try_control_loop(a.0, a.1, true, cx) {
            self.flash(message, cx);
        }
    }

    /// Start / pause / resume / stop / approve a loop; `focus` follows the
    /// iteration that starts (not when an agent asked).
    fn try_control_loop(
        &mut self,
        swarm: SwarmId,
        control: crate::loops::LoopControl,
        focus: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let defaults = Self::agent_defaults(cx);
        let label = Self::model_label(&defaults);
        let make_worktree = self.worktree_maker();
        let env = crate::loops::LoopEnv {
            defaults: &defaults,
            model_label: &label,
            now: Self::now_unix(),
            cwd_for: &cwd_for,
            make_worktree: &make_worktree,
        };
        let before = Self::unfinished_swarms(self.board.read(cx));
        let result = self.board.update(cx, |board, cx| {
            let result = crate::loops::control(board, swarm, control, &env);
            cx.notify();
            result
        });
        let outcome = match result {
            Ok(commands) => {
                self.apply_loop_effects(commands, cx);
                // Show the iteration that just started.
                let active = self
                    .board
                    .read(cx)
                    .swarm(swarm)
                    .and_then(|s| s.run.as_ref())
                    .and_then(|r| r.active().first().map(|a| a.target.clone()));
                if let Some(target) = active.filter(|_| focus) {
                    self.with_canvas(cx, |c, cx| c.focus(target, cx));
                }
                Ok(())
            }
            Err(message) => Err(message),
        };
        self.after_runs_finish(before, cx);
        outcome
    }

    fn update_loop(&mut self, a: &UpdateLoop, window: &mut Window, cx: &mut Context<Self>) {
        // A template regenerates the steps: hand-edited ones get asked about.
        if matches!(&a.1, crate::loops::LoopChange::Template(t) if *t != crate::loops::LoopTemplate::Custom)
        {
            let a = a.clone();
            return self.confirm_replace(a.0, window, cx, move |this, cx| {
                this.apply_loop_update(&a, cx)
            });
        }
        self.apply_loop_update(a, cx);
    }

    /// Before something replaces a loop's steps: if they were edited by
    /// hand (a Custom loop), ask first (a native alert; ⌘Z in the plan
    /// still brings them back after). Otherwise go ahead.
    fn confirm_replace(
        &mut self,
        swarm: SwarmId,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let custom = self
            .board
            .read(cx)
            .swarm(swarm)
            .is_some_and(|s| s.plan.template == crate::loops::LoopTemplate::Custom);
        if !custom {
            return apply(self, cx);
        }
        let detail = match crate::keymap::keys(cx, &crate::commands::UndoDelete) {
            Some(k) => format!(
                "This loop has steps you edited; they'll be replaced. {k} in the plan brings them back."
            ),
            None => "This loop has steps you edited; they'll be replaced. Undo in the plan brings them back.".to_string(),
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "Replace your steps?",
            Some(&detail),
            &["Replace", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| apply(this, cx));
            }
        })
        .detach();
    }

    fn apply_loop_update(&mut self, a: &UpdateLoop, cx: &mut Context<Self>) {
        self.change_plan(a.0, &a.1, cx);
        // Follow structural edits in planning mode: select what was added,
        // clear what was removed.
        let select = match &a.1 {
            crate::loops::LoopChange::AddStep { .. } => Some(
                self.board
                    .read(cx)
                    .swarm(a.0)
                    .and_then(|s| s.plan.steps.iter().map(|st| st.id).max_by_key(|id| id.0)),
            ),
            crate::loops::LoopChange::RemoveStep(_) => Some(None),
            _ => None,
        };
        if let Some(step) = select {
            self.with_canvas(cx, |c, cx| c.select_plan_step(step, cx));
        }
    }

    /// Apply a change to a swarm's loop, remembering the plan before it so
    /// ⌘Z in planning mode can take it back (goals and approvals aside).
    fn change_plan(
        &mut self,
        swarm: SwarmId,
        change: &crate::loops::LoopChange,
        cx: &mut Context<Self>,
    ) {
        use crate::loops::LoopChange;
        let before = self.board.read(cx).swarm(swarm).map(|s| s.plan.clone());
        self.board.update(cx, |board, cx| {
            if board.update_loop(swarm, change) {
                cx.notify();
            }
        });
        let after = self.board.read(cx).swarm(swarm).map(|s| s.plan.clone());
        let undoable = !matches!(change, LoopChange::Goal(_) | LoopChange::Approve(_));
        if let (Some(before), Some(after), true) = (before, after, undoable) {
            // `rev` counts edits; it alone changing isn't one.
            let same = crate::loops::LoopPlan {
                rev: 0,
                ..before.clone()
            } == crate::loops::LoopPlan { rev: 0, ..after };
            if !same {
                let h = self.plan_history.entry(swarm).or_default();
                h.undo.push(before);
                if h.undo.len() > PLAN_UNDO_DEPTH {
                    h.undo.remove(0);
                }
                h.redo.clear();
            }
        }
        self.refresh_dry_run(cx);
    }

    /// Start a dry run of `swarm`'s loop (replacing any other).
    fn start_dry_run(&mut self, swarm: SwarmId, cx: &mut Context<Self>) {
        match crate::dry_run::DryRun::start(self.board.read(cx), swarm) {
            Ok(mut run) => {
                // Its own swarm id is the copy's; the diagram is this one's.
                run.swarm_shown = swarm;
                self.dry_run = Some(run);
            }
            Err(e) => {
                self.dry_run = None;
                self.flash(format!("Can't dry-run yet: {e}"), cx);
            }
        }
        self.show_dry_run(cx);
    }

    /// Highlight the dry run's steps on the diagram.
    fn show_dry_run(&mut self, cx: &mut Context<Self>) {
        let dry = self.dry_run.as_ref().map(|r| (r.swarm_shown, r.steps()));
        self.with_canvas(cx, |c, cx| c.set_dry_run(dry, cx));
        cx.notify();
    }

    /// The plan changed under a dry run (or planning ended): start it over
    /// on the new plan, or end it.
    fn refresh_dry_run(&mut self, cx: &mut Context<Self>) {
        let Some(run) = &self.dry_run else {
            return;
        };
        let swarm = run.swarm_shown;
        if self.canvas.read(cx).planning() != Some(swarm) {
            self.dry_run = None;
            return self.show_dry_run(cx);
        }
        let rev = self.board.read(cx).swarm(swarm).map(|s| s.plan.rev);
        if rev != Some(run.rev) {
            self.start_dry_run(swarm, cx);
            if let Some(run) = &mut self.dry_run {
                run.log.insert(0, "The plan changed: started over.".into());
            }
        }
    }

    /// Undo (`redo`: redo) the planned swarm's last plan edit. False when
    /// there's nothing to take back (or it's running).
    fn step_plan_history(&mut self, redo: bool, cx: &mut Context<Self>) -> bool {
        let Some(swarm) = self.canvas.read(cx).planning() else {
            return false;
        };
        let running = self
            .board
            .read(cx)
            .swarm(swarm)
            .and_then(|s| s.run.as_ref())
            .is_some_and(|r| !matches!(r.state, crate::loops::RunState::Finished(_)));
        let h = self.plan_history.entry(swarm).or_default();
        let next = if redo { h.redo.pop() } else { h.undo.pop() };
        let Some(mut plan) = next else {
            return false;
        };
        if running {
            // Put it back: plans don't change under a running loop this way.
            if redo {
                h.redo.push(plan)
            } else {
                h.undo.push(plan)
            }
            self.flash("Stop the loop to undo plan edits.", cx);
            return true;
        }
        let current = self.board.read(cx).swarm(swarm).map(|s| s.plan.clone());
        if let Some(current) = current {
            plan.rev = current.rev + 1;
            // Approvals given since stay given.
            plan.approved = current.approved.clone();
            let h = self.plan_history.entry(swarm).or_default();
            if redo {
                h.undo.push(current);
            } else {
                h.redo.push(current);
            }
        }
        let steps: Vec<crate::loops::StepId> = plan.steps.iter().map(|s| s.id).collect();
        self.board.update(cx, |board, cx| {
            if let Some(s) = board.swarm_mut(swarm) {
                s.plan = plan;
            }
            cx.notify();
        });
        // A selected step that's gone isn't selected any more.
        let selected = self.canvas.read(cx).plan_step();
        if selected.is_some_and(|id| !steps.contains(&id)) {
            self.with_canvas(cx, |c, cx| c.select_plan_step(None, cx));
        }
        self.flash(if redo { "Redone" } else { "Undone" }, cx);
        self.refresh_dry_run(cx);
        true
    }

    fn toggle_planning_selected(
        &mut self,
        _: &TogglePlanningSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let canvas = self.canvas.read(cx);
        let board = self.board.read(cx);
        let swarm = canvas.planning().or_else(|| {
            canvas
                .selected_session()
                .and_then(|id| board.session(id))
                .and_then(|s| s.swarm)
        });
        match swarm {
            Some(id) => {
                self.refresh_saved_loops(cx);
                self.with_canvas(cx, |c, cx| c.toggle_planning(id, cx))
            }
            None => self.flash("Select a session in a swarm to plan its loop", cx),
        }
    }

    /// The inspector's saved-loop row: yours and the repo's loops (switching
    /// to one replaces this loop; not while it runs), then save / import /
    /// export.
    fn render_saved_loops<E: IntoElement>(
        &self,
        swarm: SwarmId,
        s: &crate::model::Swarm,
        chip: &dyn Fn(String, String, bool, Box<dyn Action>) -> E,
        faint: gpui::Hsla,
    ) -> gpui::AnyElement {
        use crate::loop_library::Source;
        let idle = s
            .run
            .as_ref()
            .is_none_or(|r| matches!(r.state, crate::loops::RunState::Finished(_)));
        let saved: Vec<&crate::loop_library::Entry> = self
            .saved_loops
            .iter()
            .filter(|e| e.source != Source::BuiltIn)
            .collect();
        let mut chips: Vec<gpui::AnyElement> = Vec::new();
        if idle {
            for (j, e) in saved.iter().enumerate() {
                chips.push(
                    chip(
                        format!("saved-loop-{j}"),
                        format!(
                            "{}{}",
                            e.name,
                            if e.source == Source::Repo {
                                " · repo"
                            } else {
                                ""
                            }
                        ),
                        false,
                        Box::new(crate::commands::UseLoop(swarm, e.source, e.name.clone())),
                    )
                    .into_any_element(),
                );
            }
        }
        let actions: [(&str, Box<dyn Action>); 4] = [
            (
                "Save as…",
                Box::new(crate::commands::ComposeSaveLoop(swarm, Source::Mine)),
            ),
            (
                "Save to repo…",
                Box::new(crate::commands::ComposeSaveLoop(swarm, Source::Repo)),
            ),
            (
                "Import file…",
                Box::new(crate::commands::ImportLoopFile(swarm)),
            ),
            (
                "Export file…",
                Box::new(crate::commands::ExportLoopFile(swarm)),
            ),
        ];
        let tools = actions
            .into_iter()
            .filter(|(label, _)| idle || !label.starts_with("Import"))
            .enumerate()
            .map(|(j, (label, action))| {
                chip(format!("loop-file-{j}"), label.into(), false, action).into_any_element()
            });
        let caption = |text: &'static str| div().pt_1().text_color(faint).child(text);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .when(!chips.is_empty(), |d| {
                d.child(caption("Your saved loops (replace these steps):"))
                    .child(div().flex().flex_wrap().gap_1().children(chips))
            })
            .child(caption("This loop:"))
            .child(div().flex().flex_wrap().gap_1().children(tools))
            .into_any_element()
    }

    /// The dry run's panel: where it waits, with a button per outcome, and
    /// what happened so far.
    fn render_dry_run<E: IntoElement>(
        &self,
        swarm: SwarmId,
        run: &crate::dry_run::DryRun,
        chip: &dyn Fn(String, String, bool, Box<dyn Action>) -> E,
        theme: &Theme,
    ) -> gpui::AnyElement {
        let waiting = run.waiting();
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        for (i, w) in waiting.iter().enumerate() {
            let place = match &w.lane {
                Some(lane) => format!("{} · {lane}", w.title),
                None => w.title.clone(),
            };
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_color(theme.text).child(place))
                    .when_some(w.note.clone(), |d, note| {
                        d.child(div().text_color(theme.text_faint).child(note))
                    })
                    .child(div().flex().flex_wrap().gap_1().children(
                        w.choices.iter().enumerate().map(|(j, (label, outcome))| {
                            chip(
                                format!("dry-{i}-{j}"),
                                label.clone(),
                                false,
                                Box::new(crate::commands::DryRunPick(w.token, outcome.clone())),
                            )
                        }),
                    ))
                    .into_any_element(),
            );
        }
        let log: Vec<String> = run.log.iter().rev().take(8).rev().cloned().collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.status(crate::model::Status::Running))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(theme.text)
                            .child(format!("Dry run · round {}", run.round())),
                    )
                    .child(chip(
                        "dry-restart".into(),
                        "Restart".into(),
                        false,
                        Box::new(crate::commands::StartDryRun(swarm)),
                    ))
                    .child(chip(
                        "dry-end".into(),
                        "End".into(),
                        false,
                        Box::new(crate::commands::EndDryRun),
                    )),
            )
            .child(
                div()
                    .text_color(theme.text_faint)
                    .child("Pick how each step comes out; no agents, checks or merges run."),
            )
            .when_some(run.finished(), |d, how| {
                d.child(
                    div()
                        .text_color(theme.status(crate::model::Status::Done))
                        .child(format!("Finished: {how}.")),
                )
            })
            .children(rows)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .text_color(theme.text_faint)
                    .children(log.into_iter().map(|l| div().child(l))),
            )
            .into_any_element()
    }

    /// The planning inspector: every loop field, from `loops::fields()`.
    fn render_inspector(&self, swarm: SwarmId, cx: &App) -> Option<impl IntoElement> {
        use crate::loops::FieldControl;
        let theme = cx.global::<Theme>().clone();
        let board = self.board.read(cx);
        let s = board.swarm(swarm)?;
        let pending = crate::loops::edits_pending(s);
        let problems = s.plan.problems();
        let dry = self.dry_run.as_ref().filter(|r| r.swarm_shown == swarm);
        let selected = self
            .canvas
            .read(cx)
            .plan_step()
            .and_then(|id| s.plan.step(id).cloned());
        let chip = |id: String, label: String, on: bool, action: Box<dyn Action>| {
            div()
                .id(SharedString::from(id))
                .px_2()
                .py(px(2.))
                .rounded_md()
                .border_1()
                .border_color(if on { theme.accent } else { theme.border })
                .bg(if on {
                    theme.accent.opacity(0.15)
                } else {
                    theme.surface
                })
                .text_color(if on { theme.text } else { theme.text_muted })
                .cursor_pointer()
                .hover(|d| d.border_color(theme.accent))
                .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
                .child(label)
        };
        let fields = crate::loops::fields()
            .into_iter()
            .filter(|f| (f.applies)(s.plan.template))
            // The goal is on the Goal card and the bottom bar edits it
            // (with no step selected): a third copy here said nothing new.
            .filter(|f| f.title != "Goal")
            // A choice with nothing to choose (Check approval with no check
            // command) says nothing: leave it out.
            .filter(|f| match f.control {
                FieldControl::Choice(options) => !options(s).is_empty(),
                _ => true,
            })
            .enumerate()
            .map(|(i, field)| {
                let group = field.group;
                let body = match field.control {
                    FieldControl::Choice(options) => div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(options(s).into_iter().enumerate().map(
                            |(j, (label, change, on))| {
                                chip(
                                    format!("field-{i}-{j}"),
                                    label,
                                    on,
                                    Box::new(UpdateLoop(swarm, change)),
                                )
                            },
                        ))
                        .into_any_element(),
                    FieldControl::Text(text) => {
                        let value = text.value(s);
                        let preview: String = value.lines().take(4).collect::<Vec<_>>().join("\n");
                        // Click the text to edit it in the bar below (an
                        // "Edit…" button beside it did the same).
                        let action = ComposeLoopText(swarm, text);
                        let accent = theme.accent;
                        div()
                            .id(SharedString::from(format!("edit-{i}")))
                            .p_2()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.background)
                            .bg(theme.background)
                            .cursor_pointer()
                            .hover(move |d| d.border_color(accent))
                            .tooltip(crate::tooltip::tip("Edit in the bar below"))
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(action.boxed_clone(), cx)
                            })
                            .text_color(if value.trim().is_empty() {
                                theme.text_faint
                            } else {
                                theme.text
                            })
                            .font_family(crate::text::mono_font())
                            .text_xs()
                            .max_h(px(96.))
                            .overflow_hidden()
                            .child(if value.trim().is_empty() {
                                "Not set · click to write it".into_any_element()
                            } else {
                                prompt_preview(&preview, theme.accent)
                            })
                            .into_any_element()
                    }
                };
                // Under Template: saved loops to switch to, and saving,
                // importing and exporting this one.
                let saved = (field.title == "Template")
                    .then(|| self.render_saved_loops(swarm, s, &chip, theme.text_faint));
                let element = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().text_color(theme.text).child(field.title))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_faint)
                            .child(field.description),
                    )
                    .child(body)
                    .children(saved);
                (group, element)
            })
            .collect::<Vec<_>>();
        // What the loop does, then how it runs (folded: model, permissions
        // and limits rarely change, and a long scroll of equal headings
        // said nothing about what to set first).
        let runs_summary = {
            let model = s
                .plan
                .model
                .clone()
                .unwrap_or_else(|| "default model".into());
            let mode = s.plan.mode.map_or("default permissions", |m| m.label());
            let limits = s.plan.guards.lines().join(" · ");
            format!("{model} · {mode} · {limits}")
        };
        let (does, runs): (Vec<_>, Vec<_>) = fields
            .into_iter()
            .partition(|(g, _)| *g == crate::loops::FieldGroup::Does);
        let fields = does
            .into_iter()
            .map(|(_, e)| e.into_any_element())
            .chain(std::iter::once(
                how_it_runs_row("loop-runs", self.how_it_runs, runs_summary, &theme)
                    .into_any_element(),
            ))
            .chain(
                runs.into_iter()
                    .filter(|_| self.how_it_runs)
                    .map(|(_, e)| e.into_any_element()),
            )
            .collect::<Vec<_>>();
        let can_start = dry.is_none()
            && problems.is_empty()
            && !s.goal.trim().is_empty()
            && s.run
                .as_ref()
                .is_none_or(|r| matches!(r.state, crate::loops::RunState::Finished(_)));
        Some(
            div()
                .id("inspector")
                .w(px(360.))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .gap_4()
                .p_4()
                .bg(theme.surface)
                .border_l_1()
                .border_color(theme.border)
                .overflow_y_scroll()
                .text_xs()
                // The title with Done (the way out) beside it; what you can
                // run from here on a row of its own, so nothing crowds the
                // panel's edge.
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.text)
                                .text_base()
                                .child(format!("Plan · {}", s.name)),
                        )
                        .child(chip(
                            "plan-done".into(),
                            "Done".into(),
                            true,
                            Box::new(TogglePlanning(swarm)),
                        )),
                )
                .when(dry.is_none(), |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            // Start from here too: the swarm's own ▶ Start is
                            // tiny while the canvas is zoomed out to fit the
                            // plan.
                            .when(can_start, |d| {
                                d.child(chip(
                                    "plan-start".into(),
                                    "▶ Start".into(),
                                    false,
                                    Box::new(crate::commands::ControlLoop(
                                        swarm,
                                        crate::loops::LoopControl::Start,
                                    )),
                                ))
                            })
                            .child(chip(
                                "plan-dry-run".into(),
                                "▶ Dry run".into(),
                                false,
                                Box::new(crate::commands::StartDryRun(swarm)),
                            )),
                    )
                })
                .children(dry.map(|run| self.render_dry_run(swarm, run, &chip, &theme)))
                // The loop's name and state ("Repeat until done · not
                // started"); loop_status leads with the name already.
                .child(
                    div()
                        .text_color(theme.text_muted)
                        .child(commands::loop_status(board, s)),
                )
                .child(
                    div()
                        .text_color(theme.text_faint)
                        .child(s.plan.template.description()),
                )
                .when(pending, |d| {
                    d.child(
                        div()
                            .p_2()
                            .rounded_md()
                            // A fact, not a request: neutral.
                            .bg(theme.surface_raised)
                            .text_color(theme.text_muted)
                            .child("Edits apply from the next round."),
                    )
                })
                .when(!problems.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_2()
                            .rounded_md()
                            .bg(theme.status(crate::model::Status::Failed).opacity(0.12))
                            .text_color(theme.status(crate::model::Status::Failed))
                            .children(problems.iter().map(|p| div().child(p.clone()))),
                    )
                })
                .child(match selected {
                    Some(step) => self.render_step_editor(swarm, s, &step, &chip_style(&theme), cx).into_any_element(),
                    None => div()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .text_color(theme.text_muted)
                        .child("Select a step in the diagram to edit it, add steps after it, or change where it leads. With nothing selected, the bar below edits the goal.")
                        .into_any_element(),
                })
                .children(fields),
        )
    }

    /// The selected step's fields (`loops::step_fields`), plus add / delete.
    fn render_step_editor(
        &self,
        swarm: SwarmId,
        s: &crate::model::Swarm,
        step: &crate::loops::Step,
        style: &ChipStyle,
        cx: &App,
    ) -> impl IntoElement {
        use crate::loops::{LoopChange, StepControl};
        let theme = cx.global::<Theme>();
        let fields = crate::loops::step_fields()
            .into_iter()
            .filter(|f| (f.applies)(&step.work))
            // As for the loop's fields: no options, no field.
            .filter(|f| match f.control {
                StepControl::Choice(options) => !options(&s.plan, step).is_empty(),
                _ => true,
            })
            .enumerate()
            .map(|(i, field)| {
                let group = field.group;
                let body = match field.control {
                    StepControl::Text(make) => {
                        let text = make(step.id);
                        let value = text.value(s);
                        let preview: String = value.lines().take(4).collect::<Vec<_>>().join("\n");
                        // Click the text to edit it in the bar below.
                        let action = ComposeLoopText(swarm, text);
                        let accent = style.accent;
                        div()
                            .id(SharedString::from(format!("step-edit-{i}")))
                            .p_2()
                            .rounded_md()
                            .border_1()
                            .border_color(style.background)
                            .bg(style.background)
                            .cursor_pointer()
                            .hover(move |d| d.border_color(accent))
                            .tooltip(crate::tooltip::tip("Edit in the bar below"))
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(action.boxed_clone(), cx)
                            })
                            .text_color(if value.trim().is_empty() {
                                style.faint
                            } else {
                                style.text
                            })
                            .font_family(crate::text::mono_font())
                            .text_xs()
                            .max_h(px(96.))
                            .overflow_hidden()
                            .child(if value.trim().is_empty() {
                                "Not set · click to write it".into_any_element()
                            } else {
                                prompt_preview(&preview, style.accent)
                            })
                            .into_any_element()
                    }
                    StepControl::Choice(options) => div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(options(&s.plan, step).into_iter().enumerate().map(
                            |(j, (label, change, on))| {
                                style.chip(
                                    format!("step-field-{i}-{j}"),
                                    label,
                                    on,
                                    Box::new(UpdateLoop(swarm, change)),
                                )
                            },
                        ))
                        .into_any_element(),
                    StepControl::Note(groups) => div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_xs()
                        .children(groups(&s.plan, step).into_iter().map(|(label, words)| {
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_x_2()
                                .child(div().text_color(style.text).child(label))
                                .children(words.into_iter().map(|w| {
                                    div()
                                        .whitespace_nowrap()
                                        .font_family(crate::text::mono_font())
                                        .text_color(style.faint)
                                        .child(w)
                                }))
                        }))
                        .into_any_element(),
                    StepControl::Exits(rows) => {
                        // One block per outcome: where it goes, an optional
                        // per-round limit and where it goes after, and
                        // steps to insert on that path.
                        let chips =
                            |key: String,
                             label: &'static str,
                             list: Vec<(String, LoopChange, bool)>| {
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .w(px(52.))
                                            .text_xs()
                                            .text_color(style.faint)
                                            .child(label),
                                    )
                                    .children(list.into_iter().enumerate().map(
                                        |(j, (label, change, on))| {
                                            style.chip(
                                                format!("{key}-{j}"),
                                                label,
                                                on,
                                                Box::new(UpdateLoop(swarm, change)),
                                            )
                                        },
                                    ))
                            };
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .children(rows(&s.plan, step).into_iter().enumerate().map(
                                |(r, row)| {
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .pl_2()
                                        .border_l_2()
                                        .border_color(style.faint.opacity(0.4))
                                        .child(
                                            div().text_xs().text_color(style.text).child(row.title),
                                        )
                                        .child(chips(format!("exit-{i}-{r}-to"), "Go to", row.to))
                                        .when(!row.limit.is_empty(), |d| {
                                            d.child(chips(
                                                format!("exit-{i}-{r}-max"),
                                                "Up to",
                                                row.limit,
                                            ))
                                        })
                                        .when(!row.then.is_empty(), |d| {
                                            d.child(chips(
                                                format!("exit-{i}-{r}-then"),
                                                "Then",
                                                row.then,
                                            ))
                                        })
                                        .child(chips(
                                            format!("exit-{i}-{r}-add"),
                                            "Insert",
                                            row.insert,
                                        ))
                                },
                            ))
                            .into_any_element()
                    }
                };
                let element = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().text_color(style.text).child(field.title))
                    .child(body);
                (group, element)
            })
            .collect::<Vec<_>>();
        // What the step does first; how it runs (model, permissions, its
        // timeout) folded, as for the loop.
        let (does, runs): (Vec<_>, Vec<_>) = fields
            .into_iter()
            .partition(|(g, _)| *g == crate::loops::FieldGroup::Does);
        let runs_row = (!runs.is_empty()).then(|| {
            let model = step
                .model
                .clone()
                .unwrap_or_else(|| "the loop's model".into());
            let mode = step.mode.map_or("the loop's permissions".to_string(), |m| {
                m.label().to_string()
            });
            how_it_runs_row(
                "step-runs",
                self.how_it_runs,
                format!("{model} · {mode}"),
                theme,
            )
        });
        let fields = does
            .into_iter()
            .map(|(_, e)| e.into_any_element())
            .chain(runs_row.map(|r| r.into_any_element()))
            .chain(
                runs.into_iter()
                    .filter(|_| self.how_it_runs)
                    .map(|(_, e)| e.into_any_element()),
            )
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(style.accent)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_base()
                            .text_color(style.text)
                            .child(format!("Step · {}", step.title)),
                    )
                    // "Close", not ✕: the card's × deletes the step.
                    .child(style.chip(
                        "step-close".into(),
                        "Close".into(),
                        false,
                        Box::new(SelectPlanStep(swarm, None)),
                    )),
            )
            .children(fields)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    // Adding steps is on the canvas, under the card.
                    .child(div().flex_1())
                    .when(s.plan.steps.len() > 1, |d| {
                        d.child(style.chip(
                            "step-delete".into(),
                            "Delete step".into(),
                            false,
                            Box::new(UpdateLoop(swarm, LoopChange::RemoveStep(step.id))),
                        ))
                    }),
            )
    }

    /// Show `message` in the status bar for a few seconds.
    /// Restart the agent backend with a different binary (Settings →
    /// Agents). Saved branches are re-attached and resume lazily, as after a
    /// restart. Refused (and the setting reverted) while agents are running.
    fn switch_agent(&mut self, wanted: Option<String>, cx: &mut Context<Self>) {
        if cx
            .try_global::<crate::settings::AgentInfo>()
            .is_none_or(|i| i.demo)
        {
            self.agent_command = wanted;
            return;
        }
        let running = self.board.read(cx).sessions.iter().any(|s| match &s.body {
            crate::model::SessionBody::Agent(agent) => agent.root.count_live() > 0,
            _ => false,
        });
        if running {
            let previous = self.agent_command.clone();
            self.flash("Stop running agents before switching to another agent.", cx);
            cx.defer(move |cx| {
                cx.dispatch_action(&crate::commands::UpdateSetting(
                    crate::settings::SettingChange::AgentCommand(previous),
                ));
            });
            return;
        }
        let (mut backend, info) = crate::acp::spawn_agent(wanted.as_deref());
        if self.persistence.is_some() {
            let board = self.board.read(cx);
            let defaults = Self::agent_defaults(cx);
            for (target, agent_session) in board.agent_sessions() {
                let cwd = cwd_for(board, target.session);
                backend.submit(AgentCommand::Attach {
                    target,
                    agent_session,
                    cwd,
                    defaults: defaults.clone(),
                });
            }
        }
        let message = match (&info.path, &info.error) {
            (_, Some(e)) => e.clone(),
            (Some(path), None) => format!("Switched agent to {path}"),
            _ => "Switched agent".into(),
        };
        self.backend = Box::new(backend);
        self.agent_command = wanted;
        cx.set_global(info);
        self.flash(message, cx);
    }

    /// Keep Settings → Agents' status line current.
    fn publish_agent_status(&self, cx: &mut Context<Self>) {
        let status = match self.backend.status() {
            BackendStatus::Starting => "starting…".to_string(),
            BackendStatus::Ready { name } => format!("running · {name}"),
            BackendStatus::Failed(e) => format!("failed · {e}"),
        };
        if cx
            .try_global::<crate::settings::AgentInfo>()
            .is_some_and(|i| i.status != status)
        {
            cx.update_global::<crate::settings::AgentInfo, _>(|i, _| i.status = status);
            // Now its version is known: is it behind the latest release?
            crate::settings::announce_agent_update(cx);
        }
        // Known once the agent has started (its initialize answer).
        let can_steer = self.backend.can_steer();
        if self.composer.read(cx).can_steer != can_steer {
            self.composer.update(cx, |c, cx| {
                c.can_steer = can_steer;
                cx.notify();
            });
        }
    }

    /// A subagent's branch takes no replies or forks: its agent runs it (the
    /// adapter refuses `session/fork` on it). Says so and returns true.
    fn refuse_subagent(&mut self, target: &Target, cx: &mut Context<Self>) -> bool {
        if !self.board.read(cx).is_subagent(target) {
            return false;
        }
        let stop = crate::keymap::keys(cx, &crate::commands::InterruptSelected)
            .map(|k| format!(" You can stop one with {k}."))
            .unwrap_or_default();
        self.flash(
            format!("Subagents are run by their agent: reply on the parent branch.{stop}"),
            cx,
        );
        true
    }

    /// The selected text of the focused (else selected) terminal.
    fn terminal_selection(&self, cx: &App) -> Option<String> {
        let id = self
            .active_terminal
            .or_else(|| self.selected_terminal(cx))?;
        self.terminals.read(cx).get(id)?.selection_text()
    }

    /// Put text on the clipboard and say how much.
    fn copy(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        match text.filter(|t| !t.trim().is_empty()) {
            Some(text) => {
                let lines = text.lines().count();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                self.flash(
                    format!("Copied {lines} line{}", if lines == 1 { "" } else { "s" }),
                    cx,
                );
            }
            None => self.flash("Nothing to copy there yet.", cx),
        }
    }

    fn copy_from(
        &mut self,
        target: &crate::model::Target,
        what: crate::commands::CopyWhat,
        cx: &mut Context<Self>,
    ) {
        use crate::commands::CopyWhat;
        let board = self.board.read(cx);
        let text = match what {
            CopyWhat::LatestReply => board.latest_reply(target),
            CopyWhat::LatestOutput => board.latest_output(target),
            CopyWhat::Transcript => Some(board.branch_transcript(target)),
        };
        self.copy(text, cx);
    }

    /// "New worktree…": `git worktree add` at `.claude/worktrees/<name>` on
    /// branch `overhead/<name>` (from the repo's HEAD), then start an agent
    /// there.
    fn create_worktree(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.persistence.as_ref().map(|p| p.repo.clone()) else {
            return;
        };
        let name = worktree_name(name);
        if name.is_empty() {
            self.flash("Name the worktree (letters, digits, - and _).", cx);
            return;
        }
        match crate::repo::add_worktree(&repo, &name, None) {
            Ok((path, branch)) => {
                let id = self.board.update(cx, |board, cx| {
                    let id = board.add_worktree(path, branch.clone());
                    cx.notify();
                    id
                });
                self.flash(
                    format!("Created {branch}: what should an agent do there?"),
                    cx,
                );
                self.compose(
                    ComposerMode::NewSession(crate::model::Placement {
                        swarm: None,
                        worktree: Some(id),
                    }),
                    window,
                    cx,
                );
            }
            Err(e) => self.flash(format!("Couldn't create the worktree: {e}"), cx),
        }
    }

    /// "Remove worktree…": `git worktree remove` (never forced, so one with
    /// uncommitted changes is refused). Sessions that were there stay on the
    /// board, under the worktree marked gone.
    fn remove_worktree(&mut self, id: crate::model::WorktreeId, cx: &mut Context<Self>) {
        if self.persistence.is_none() {
            return;
        }
        let message = match self.try_remove_worktree(id, cx) {
            Ok(m) | Err(m) => m,
        };
        self.flash(message, cx);
    }

    fn try_remove_worktree(
        &mut self,
        id: crate::model::WorktreeId,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let Some(wt) = self.board.read(cx).worktree(id).cloned() else {
            return Err("No such worktree".into());
        };
        // The demo has no repo: only the board changes.
        let removed = match self.persistence.as_ref().map(|p| p.repo.clone()) {
            Some(repo) => crate::repo::remove_worktree(&repo, &wt.path),
            None => Ok(()),
        };
        match removed {
            Ok(()) => {
                self.board.update(cx, |board, cx| {
                    let used = board.sessions.iter().any(|s| s.worktree == Some(id));
                    if !used {
                        board.forget_worktree(id);
                    }
                    cx.notify();
                });
                Ok(format!("Removed worktree {} (its branch stays)", wt.branch))
            }
            Err(e) => Err(format!("Couldn't remove {}: {e}", wt.branch)),
        }
    }

    /// Say what went wrong outside the window (one line, all of them).
    fn take_warnings(&mut self, cx: &mut Context<Self>) {
        // Look before taking: taking changes the global, which tells its
        // observers (this one included) again, and an empty look ends that.
        if cx
            .try_global::<AppWarnings>()
            .is_none_or(|w| w.0.is_empty())
        {
            return;
        }
        let warnings = std::mem::take(&mut cx.global_mut::<AppWarnings>().0);
        self.flash_for(warnings.join(" · "), WARN_FOR, cx);
    }

    fn flash(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.flash_for(message, FLASH_FOR, cx);
    }

    fn flash_for(
        &mut self,
        message: impl Into<SharedString>,
        long: Duration,
        cx: &mut Context<Self>,
    ) {
        self.flash = Some((message.into(), std::time::Instant::now(), long));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(long).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    // --- terminals ---------------------------------------------------------

    /// Start (or restart) the shell behind terminal session `id`.
    fn start_terminal(&mut self, id: SessionId, cx: &mut Context<Self>) {
        let Some((cwd, size, title)) =
            self.board.read(cx).session(id).and_then(|s| match &s.body {
                SessionBody::Terminal(t) => Some((
                    t.cwd.clone(),
                    GridSize {
                        cols: t.cols,
                        rows: t.rows,
                    },
                    s.title.clone(),
                )),
                SessionBody::Agent(_) => None,
            })
        else {
            return;
        };
        // The demo never starts your shell: a scripted stand-in plays its
        // part (a real login shell showed your user@host, in your home).
        let demo = cx
            .try_global::<crate::settings::AgentInfo>()
            .is_some_and(|i| i.demo);
        let program = demo
            .then(|| std::env::current_exe().ok())
            .flatten()
            .map(|exe| {
                (
                    exe.to_string_lossy().into_owned(),
                    vec!["demo-shell".to_string(), title.to_string(), cwd.clone()],
                )
            });
        // A restart keeps what the old shell showed; a relaunch what was
        // saved last time.
        let history = self
            .terminals
            .read(cx)
            .get(id)
            .map(|t| t.history_text(SCROLLBACK_KEPT))
            .filter(|t| !t.is_empty())
            .or_else(|| {
                self.persistence
                    .as_ref()
                    .and_then(|p| crate::persist::load_scrollback(&p.path, id.0))
            });
        let started = self.terminals.update(cx, |t, cx| {
            t.open(id, program.as_ref(), &cwd, size, history.as_deref(), cx)
        });
        self.board.update(cx, |board, cx| {
            let changed = match started {
                Ok(()) => board.terminal_started(id),
                Err(e) => {
                    eprintln!("overhead: couldn't start a shell in {cwd}: {e}");
                    board.terminal_exited(id, None)
                }
            };
            if changed {
                cx.notify();
            }
        });
    }

    fn selected_terminal(&self, cx: &App) -> Option<SessionId> {
        let id = self.canvas.read(cx).selected_session()?;
        matches!(
            self.board.read(cx).session(id)?.body,
            SessionBody::Terminal(_)
        )
        .then_some(id)
    }

    /// Select terminal `id` and send the keyboard to it.
    fn focus_terminal(&mut self, id: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        self.with_canvas(cx, |c, cx| {
            c.select_target(
                Target {
                    session: id,
                    node: NodeId(0),
                },
                cx,
            );
            c.set_focused_terminal(Some(id), cx);
        });
        self.active_terminal = Some(id);
        self.terminal_focus.focus(window);
        cx.notify();
    }

    /// Take the keyboard back from the terminal to the canvas.
    fn leave_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_terminal = None;
        self.with_canvas(cx, |c, cx| c.set_focused_terminal(None, cx));
        self.focus_handle.focus(window);
        cx.notify();
    }

    fn terminal_key(&mut self, event: &gpui::KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_terminal else {
            return;
        };
        let terminals = self.terminals.read(cx);
        let Some(term) = terminals.get(id) else {
            return;
        };
        // Text keys go through the input method (`EntityInputHandler`
        // below), so dead keys and IME composition work.
        if crate::terminal::types_text(&event.keystroke) {
            return;
        }
        let mode = KeyMode {
            app_cursor: term
                .mode()
                .contains(alacritty_terminal::term::TermMode::APP_CURSOR),
        };
        if let Some(bytes) = crate::terminal::key_bytes(&event.keystroke, mode) {
            term.write(bytes);
            cx.stop_propagation();
            self.with_canvas(cx, |c, cx| c.reset_blink(cx));
        }
    }

    /// While a terminal has the keyboard: the input-method handler (an
    /// invisible layer over the canvas) and any text being composed, drawn
    /// at the terminal's cursor.
    fn terminal_input_layer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let Some(id) = self.active_terminal else {
            return Vec::new();
        };
        if !self.terminal_focus.is_focused(window) {
            return Vec::new();
        }
        let theme = cx.global::<Theme>().clone();
        let focus = self.terminal_focus.clone();
        let entity = cx.entity();
        let mut out = vec![
            gpui::canvas(
                |_, _, _| {},
                move |bounds, _, window, cx| {
                    window.handle_input(&focus, gpui::ElementInputHandler::new(bounds, entity), cx)
                },
            )
            .absolute()
            .size_full()
            .into_any_element(),
        ];
        if let Some(text) = &self.terminal_preedit
            && let Some(at) = self.canvas.read(cx).terminal_cursor_bounds(id, cx)
        {
            out.push(
                gpui::deferred(
                    gpui::anchored().position(at.origin).child(
                        div()
                            .h(at.size.height)
                            .px(px(1.))
                            .bg(theme.surface_raised)
                            .text_color(theme.text)
                            .font(crate::terminal::font())
                            .text_size(at.size.height * 0.8)
                            .underline()
                            .child(text.clone()),
                    ),
                )
                .into_any_element(),
            );
        }
        out
    }

    fn terminal_paste(&mut self, _: &TerminalPaste, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(id), Some(text)) = (
            self.active_terminal,
            cx.read_from_clipboard().and_then(|c| c.text()),
        ) else {
            return;
        };
        let terminals = self.terminals.read(cx);
        if let Some(term) = terminals.get(id) {
            let bracketed = term
                .mode()
                .contains(alacritty_terminal::term::TermMode::BRACKETED_PASTE);
            term.write(crate::terminal::paste_bytes(&text, bracketed));
        }
    }

    fn resize_terminal(&mut self, a: &ResizeTerminal, _: &mut Window, cx: &mut Context<Self>) {
        let ResizeTerminal(id, cols, rows) = *a;
        let resized = self.board.update(cx, |board, cx| {
            let resized = board.resize_terminal(id, cols, rows);
            if resized {
                cx.notify();
            }
            resized
        });
        if resized {
            self.terminals
                .update(cx, |t, cx| t.resize(id, GridSize { cols, rows }, cx));
        }
    }

    // --- overlays ----------------------------------------------------------

    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        self.focus_handle.focus(window);
        cx.notify();
    }

    fn toggle_help(
        &mut self,
        _: &crate::commands::ToggleHelp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.overlay, Some(Overlay::Help(..))) {
            return self.close_overlay(window, cx);
        }
        let overlay = cx.new(crate::help::HelpOverlay::new);
        let sub = cx.subscribe_in(&overlay, window, |this, _, _: &DismissEvent, window, cx| {
            this.close_overlay(window, cx);
        });
        overlay.focus_handle(cx).focus(window);
        self.overlay = Some(Overlay::Help(overlay, sub));
        cx.notify();
    }

    fn toggle_palette(
        &mut self,
        _: &ToggleCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.overlay, Some(Overlay::Palette(..))) {
            return self.close_overlay(window, cx);
        }
        self.open_palette(window, cx);
    }

    /// The palette, open on the guided loop setup (the empty board's
    /// "Set up a loop" button).
    fn set_up_loop_guided(
        &mut self,
        _: &SetUpLoopGuided,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() {
            self.close_overlay(window, cx);
        }
        let palette = self.open_palette(window, cx);
        palette.update(cx, |p, cx| p.enter(commands::LOOP_WIZARD_TITLE, cx));
    }

    fn open_palette(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<CommandPalette> {
        let (loops, _) = self.loop_library();
        let items = commands::palette_items(&CommandContext {
            board: self.board.read(cx),
            settings: cx.global::<Settings>(),
            selected: self.canvas.read(cx).selected(),
            label_filter: self.canvas.read(cx).label_filter(),
            loops: &loops,
            demo: cx
                .try_global::<crate::settings::AgentInfo>()
                .is_some_and(|i| i.demo),
            set_aside: &self
                .persistence
                .as_ref()
                .map(|p| crate::persist::set_aside_files(&p.path))
                .unwrap_or_default(),
            plan_step: {
                let canvas = self.canvas.read(cx);
                canvas.planning().map(|swarm| (swarm, canvas.plan_step()))
            },
        });
        let palette = cx.new(|cx| CommandPalette::new(items, cx));
        let sub = cx.subscribe_in(
            &palette,
            window,
            |this, _, event: &PaletteEvent, window, cx| {
                let action = match event {
                    PaletteEvent::Dismiss => None,
                    PaletteEvent::Run(action) => Some(action.boxed_clone()),
                    // No command matched: look for the words on the board.
                    PaletteEvent::SearchBoard(query) => {
                        let query = query.clone();
                        this.close_overlay(window, cx);
                        this.open_find(window, cx);
                        if let Some((bar, _)) = &this.find {
                            bar.update(cx, |bar, cx| bar.set_query(query, cx));
                        }
                        return;
                    }
                };
                this.close_overlay(window, cx);
                if let Some(action) = action {
                    // Same path as a keybinding or menu item.
                    window.dispatch_action(action, cx);
                }
            },
        );
        palette.focus_handle(cx).focus(window);
        self.overlay = Some(Overlay::Palette(palette.clone(), sub));
        cx.notify();
        palette
    }

    // --- helpers -----------------------------------------------------------

    fn with_canvas(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut CanvasView, &mut Context<CanvasView>),
    ) {
        self.canvas.update(cx, f);
    }

    /// Where new sessions go by default: alongside the selected session.
    fn default_placement(&self, cx: &App) -> Placement {
        let board = self.board.read(cx);
        match self
            .canvas
            .read(cx)
            .selected_session()
            .and_then(|id| board.session(id))
        {
            Some(s) => Placement {
                swarm: s.swarm,
                worktree: s.worktree,
            },
            None => Placement {
                swarm: board.swarms.first().map(|s| s.id),
                worktree: board.worktrees.first().map(|w| w.id),
            },
        }
    }

    fn compose(&mut self, mode: ComposerMode, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |c, cx| c.set_mode(mode, window, cx));
    }

    // --- agent actions -----------------------------------------------------

    /// Permission mode and model for new agent sessions, from settings.
    fn agent_defaults(cx: &App) -> AgentDefaults {
        let settings = cx.global::<Settings>();
        AgentDefaults {
            mode: settings.agent_mode.acp_id().into(),
            model: settings.agent_model.clone(),
            verdict_tool: false,
            verdict_outcomes: Vec::new(),
            board_tools: settings.agent_tools != crate::settings::AgentTools::Off,
            hide_agent_tool: !settings.claude_subagents,
            costs_are_estimates: crate::backend::costs_are_estimates(),
        }
    }

    /// The directory a session's agent works in: its worktree.
    fn cwd_for(&self, session: crate::model::SessionId, cx: &App) -> std::path::PathBuf {
        cwd_for(self.board.read(cx), session)
    }

    // --- persistence -------------------------------------------------------

    /// What changed since the last save (cheap: no serializing on the UI
    /// thread; `persist::save_changes` does that in the background).
    fn board_changes(
        &mut self,
        cx: &App,
    ) -> Option<(std::path::PathBuf, crate::persist::BoardChanges)> {
        let _timed = crate::perf::Timed::start(crate::perf::Work::Save);
        let Some(p) = self.persistence.as_ref() else {
            // Perf runs on the demo board: take the changes as a save
            // would, so its cost shows in the log.
            if crate::perf::enabled() {
                let _ = crate::persist::changes_since(
                    self.board.read(cx),
                    std::path::Path::new("/demo"),
                    &mut self.saved_revisions,
                );
            }
            return None;
        };
        let (path, repo) = (p.path.clone(), p.repo.clone());
        let changes =
            crate::persist::changes_since(self.board.read(cx), &repo, &mut self.saved_revisions);
        Some((path, changes))
    }

    /// Serialize now (cheap) and write on a background thread; only changed
    /// sessions' files are rewritten.
    fn save_if_dirty(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.board_dirty) || self.read_only() {
            return;
        }
        if let Some((path, changes)) = self.board_changes(cx) {
            let written = self.written.clone();
            cx.background_executor()
                .spawn(async move {
                    let mut written = written.lock().unwrap();
                    if let Err(e) = crate::persist::save_changes(&path, &changes, &mut written) {
                        eprintln!("overhead: couldn't save {}: {e}", path.display());
                    }
                })
                .detach();
        }
    }

    // --- attachments -----------------------------------------------------

    /// Save sent images under the data dir (`images/<hash>.<ext>`) so the
    /// card can show them, and they survive a restart.
    fn store_images(attachments: &[Attachment]) -> Vec<std::path::PathBuf> {
        let dir = crate::persist::data_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("images");
        store_images_in(&dir, attachments)
    }

    /// Put sent images on the user message just added to `target`.
    fn attach_images(
        &mut self,
        target: &Target,
        attachments: &[Attachment],
        cx: &mut Context<Self>,
    ) {
        let images = Self::store_images(attachments);
        if !images.is_empty() {
            self.board.update(cx, |board, cx| {
                if board.attach_images(target, images) {
                    cx.notify();
                }
            });
        }
    }

    // --- find --------------------------------------------------------------

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((bar, _)) = &self.find {
            bar.update(cx, |bar, cx| bar.focus(window, cx));
            return;
        }
        let bar = cx.new(crate::find::FindBar::new);
        let sub = cx.subscribe_in(
            &bar,
            window,
            |this, _, event: &crate::find::FindEvent, window, cx| match event {
                crate::find::FindEvent::Query(q) => {
                    let query = q.clone();
                    this.with_canvas(cx, |c, cx| c.set_find_query(Some(query), cx));
                    this.find_hits = this.board.read(cx).search(q);
                    this.find_at = 0;
                    this.show_hit(cx);
                }
                crate::find::FindEvent::Next => this.step_find(1, cx),
                crate::find::FindEvent::Close => this.close_find(window, cx),
            },
        );
        bar.update(cx, |bar, cx| bar.focus(window, cx));
        self.find = Some((bar, sub));
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.find_hits.clear();
        self.with_canvas(cx, |c, cx| {
            c.clear_highlight(cx);
            c.set_find_query(None, cx);
        });
        self.focus_handle.focus(window);
        cx.notify();
    }

    fn step_find(&mut self, step: isize, cx: &mut Context<Self>) {
        let n = self.find_hits.len() as isize;
        if n == 0 {
            return;
        }
        self.find_at = (self.find_at as isize + step).rem_euclid(n) as usize;
        self.show_hit(cx);
    }

    /// Fly to the current match (unfolding its turn) and say where we are.
    fn show_hit(&mut self, cx: &mut Context<Self>) {
        let has_hits = !self.find_hits.is_empty();
        let status = match self.find_hits.get(self.find_at).cloned() {
            Some((target, entry)) => {
                let keep = cx.global::<Settings>().visible_turns;
                if let Some(entry) = entry {
                    self.board.update(cx, |board, cx| {
                        if board.reveal(&target, entry, keep) {
                            cx.notify();
                        }
                    });
                }
                // Which card, since the match is also selected (the bar
                // below now replies to it).
                let card = commands::target_label(self.board.read(cx), &target);
                self.with_canvas(cx, |c, cx| match entry {
                    Some(entry) => c.focus_entry(target, entry, cx),
                    // Its name matched: the branch itself.
                    None => {
                        c.clear_highlight(cx);
                        c.focus(target, cx);
                    }
                });
                format!(
                    "{} of {} · {}",
                    self.find_at + 1,
                    self.find_hits.len(),
                    // The branch's own name (the path didn't fit the bar),
                    // cut at a word.
                    short_name(card.rsplit(" › ").next().unwrap_or(&card), 26)
                )
            }
            None => {
                self.with_canvas(cx, |c, cx| c.clear_highlight(cx));
                "No matches".into()
            }
        };
        if let Some((bar, _)) = &self.find {
            bar.update(cx, |bar, cx| bar.set_status(status, has_hits, cx));
        }
    }

    // --- notifications -------------------------------------------------------

    /// Hold events for a notification (sent once the burst settles), unless
    /// they're off, the window is active, or this isn't the board's writer.
    fn queue_notice(&mut self, events: Vec<crate::notify::Event>, cx: &mut Context<Self>) {
        let demo = cx
            .try_global::<crate::settings::AgentInfo>()
            .is_some_and(|i| i.demo);
        if events.is_empty()
            || !cx.global::<Settings>().notifications
            || demo
            || self.persistence.is_none()
            || self.read_only()
        {
            return;
        }
        self.notices
            .push(events, self.window_active, std::time::Instant::now());
        self.schedule_notice(cx);
    }

    fn schedule_notice(&mut self, cx: &mut Context<Self>) {
        let Some(due) = self.notices.due_at() else {
            return;
        };
        if self.notice_timer.is_some() {
            return;
        }
        let wait = due.saturating_duration_since(std::time::Instant::now());
        self.notice_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.notice_timer = None;
                if let Some(events) = this.notices.take_due(std::time::Instant::now())
                    && let Some(notice) = crate::notify::notice_for(this.board.read(cx), &events)
                {
                    if std::env::var_os("OVERHEAD_DEBUG_NOTIFY").is_some() {
                        eprintln!("[notify] {notice:?}");
                    }
                    this.notifier.notify(&notice);
                }
                this.schedule_notice(cx);
            });
        }));
    }

    fn set_badge(&mut self, count: usize) {
        if count != self.badge {
            if std::env::var_os("OVERHEAD_DEBUG_NOTIFY").is_some() {
                eprintln!("[notify] badge {count}");
            }
            self.badge = count;
            self.notifier.badge(count);
        }
    }

    /// Another overhead holds this board: nothing here is saved.
    fn read_only(&self) -> bool {
        self.persistence
            .as_ref()
            .is_some_and(|p| p.read_only.is_some())
    }

    /// Write synchronously (on quit).
    /// Write each terminal's history when it changed (on the save timer and
    /// on quit), so a relaunch shows it again.
    fn save_scrollbacks(&mut self, sync: bool, cx: &mut Context<Self>) {
        if !sync && self.scrollback_checked.elapsed() < SCROLLBACK_EVERY {
            return;
        }
        self.scrollback_checked = std::time::Instant::now();
        let Some(path) = self
            .persistence
            .as_ref()
            .filter(|p| p.read_only.is_none())
            .map(|p| p.path.clone())
        else {
            return;
        };
        let mut writes = Vec::new();
        for id in self.terminals.read(cx).ids() {
            let Some(text) = self
                .terminals
                .read(cx)
                .get(id)
                .map(|t| t.history_text(SCROLLBACK_KEPT))
            else {
                continue;
            };
            let hash = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                text.hash(&mut h);
                h.finish()
            };
            if self.scrollback_written.insert(id, hash) != Some(hash) {
                writes.push((id.0, text));
            }
        }
        if writes.is_empty() {
            return;
        }
        let write = move || {
            for (id, text) in writes {
                if let Err(e) = crate::persist::save_scrollback(&path, id, &text) {
                    eprintln!("overhead: couldn't save terminal {id}'s history: {e}");
                }
            }
        };
        if sync {
            write();
        } else {
            cx.background_executor()
                .spawn(async move { write() })
                .detach();
        }
    }

    fn save_now(&mut self, cx: &mut Context<Self>) {
        self.board_dirty = false;
        if self.read_only() {
            return;
        }
        self.save_scrollbacks(true, cx);
        if let Some((path, changes)) = self.board_changes(cx) {
            let mut written = self.written.lock().unwrap();
            if let Err(e) = crate::persist::save_changes(&path, &changes, &mut written) {
                eprintln!("overhead: couldn't save {}: {e}", path.display());
            }
        }
    }

    fn send_message(&mut self, action: &SendMessage, _: &mut Window, cx: &mut Context<Self>) {
        let SendMessage(target, text, attachments) = action;
        if self.refuse_subagent(target, cx) {
            return;
        }
        self.send_text(target, text, attachments, cx);
    }

    // --- reviewing a session's changes ----------------------------------------

    fn review_changes(
        &mut self,
        action: &crate::commands::ReviewChanges,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = action.0;
        let Some(repo) = self.persistence.as_ref().map(|p| p.repo.clone()) else {
            return self.flash("The demo has no repository to review.", cx);
        };
        let board = self.board.read(cx);
        let Some(s) = board.session(session) else {
            return;
        };
        let title = s.title.clone();
        let worktree = s
            .worktree
            .and_then(|id| board.worktree(id).map(|w| (id, w.branch.clone())));
        let dir = self.cwd_for(session, cx);
        // Its own worktree: everything since it branched from the main
        // checkout's branch. Otherwise: what isn't committed.
        let own = worktree.is_some() && dir != repo;
        let base = own.then(|| crate::repo::current_branch(&repo)).flatten();
        // Every other checkout it could merge into; the main one first.
        let mut targets: Vec<(String, std::path::PathBuf)> = Vec::new();
        if own {
            if let Some(b) = &base {
                targets.push((b.clone(), repo.clone()));
            }
            for wt in crate::repo::worktrees(&repo) {
                let path = std::path::PathBuf::from(&wt.path);
                if path != repo && path != dir && wt.branch != "(detached)" {
                    targets.push((wt.branch, path));
                }
            }
        }
        self.review = Some(ReviewPanel {
            session,
            title,
            worktree: worktree.filter(|_| own),
            base: base.clone(),
            result: None,
            starts: Vec::new(),
            langs: Default::default(),
            scroll: gpui::UniformListScrollHandle::new(),
            widest: None,
            targets,
            into: 0,
        });
        self.review_focus.focus(window);
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { crate::repo::review(&dir, base.as_deref()) });
        cx.spawn(async move |this, cx| {
            let result = task.await.map(std::sync::Arc::new);
            let _ = this.update(cx, |this, cx| {
                if let Some(panel) = this.review.as_mut().filter(|p| p.session == session) {
                    panel.starts = match &result {
                        Ok(review) => file_starts(review),
                        Err(_) => Vec::new(),
                    };
                    panel.widest = result.as_ref().ok().and_then(|r| {
                        r.lines
                            .iter()
                            .enumerate()
                            .max_by_key(|(_, l)| l.text.chars().count())
                            .map(|(i, _)| i)
                    });
                    panel.langs = std::sync::Arc::new(match &result {
                        Ok(review) => line_langs(review),
                        Err(_) => Vec::new(),
                    });
                    panel.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn merge_reviewed(
        &mut self,
        _: &crate::commands::MergeReviewed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(panel), Some(repo)) = (
            self.review.as_ref(),
            self.persistence.as_ref().map(|p| p.repo.clone()),
        ) else {
            return;
        };
        let Some((_, branch)) = panel.worktree.clone() else {
            return;
        };
        let Some((into, path)) = panel.targets.get(panel.into).cloned() else {
            return;
        };
        let _ = repo;
        let session = panel.session;
        match crate::repo::merge_branch(&path, &branch, &format!("Merge {branch}")) {
            Ok(()) => {
                self.flash(format!("Merged {branch} into {into}"), cx);
                // Show what's left (nothing, if it was all committed).
                self.review_changes(&crate::commands::ReviewChanges(session), window, cx);
            }
            Err(e) => self.flash(format!("Didn't merge {branch}: {e}"), cx),
        }
    }

    fn remove_reviewed_worktree(
        &mut self,
        action: &crate::commands::RemoveReviewedWorktree,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id, branch)) = self.review.as_ref().and_then(|p| p.worktree.clone()) else {
            return;
        };
        let mut message = match self.try_remove_worktree(id, cx) {
            Ok(m) => m,
            Err(e) => return self.flash(e, cx),
        };
        if action.0
            && let Some(repo) = self.persistence.as_ref().map(|p| p.repo.clone())
        {
            message = match crate::repo::delete_merged_branch(&repo, &branch) {
                Ok(()) => format!("Removed worktree and branch {branch}"),
                Err(_) => format!(
                    "Removed the worktree; kept {branch}: it isn't merged (git branch -D deletes it)"
                ),
            };
        }
        self.flash(message, cx);
        self.review = None;
        self.focus_handle.focus(window);
        cx.notify();
    }

    /// The review panel, over the canvas.
    fn render_review(&self, cx: &App) -> Option<gpui::AnyElement> {
        let panel = self.review.as_ref()?;
        let theme = cx.global::<Theme>().clone();
        let close = |id: &'static str| {
            div()
                .id(id)
                .px_2()
                .rounded_sm()
                .cursor_pointer()
                .text_color(theme.text_faint)
                .hover(|d| d.text_color(theme.text))
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(crate::commands::CloseReview), cx)
                })
                .child("×")
        };
        let what = match (&panel.worktree, &panel.base) {
            (Some((_, branch)), Some(base)) => format!("{branch} · since it branched from {base}"),
            _ => "uncommitted changes".to_string(),
        };
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("Changes · {} · {what}", panel.title)),
            )
            .child(close("review-close"));
        let body: gpui::AnyElement = match &panel.result {
            None => div()
                .p_4()
                .text_color(theme.text_muted)
                .child("Reading the changes…")
                .into_any_element(),
            Some(Err(e)) => div()
                .p_4()
                .text_color(theme.status(crate::model::Status::Failed))
                .child(format!("Couldn't read the changes: {e}"))
                .into_any_element(),
            Some(Ok(review)) if review.files.is_empty() && review.untracked.is_empty() => div()
                .p_4()
                .text_color(theme.text_muted)
                .child("No changes.")
                .into_any_element(),
            Some(Ok(review)) => {
                let added: u32 = review.files.iter().filter_map(|f| f.added).sum();
                let removed: u32 = review.files.iter().filter_map(|f| f.removed).sum();
                let files = div()
                    .id("review-files")
                    .w(px(260.))
                    .flex_none()
                    .overflow_y_scroll()
                    .border_r_1()
                    .border_color(theme.border)
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_sm()
                    .child(div().text_color(theme.text_muted).child(format!(
                        "{} {} · +{added} −{removed}",
                        review.files.len(),
                        if review.files.len() == 1 {
                            "file"
                        } else {
                            "files"
                        }
                    )))
                    .children(review.files.iter().enumerate().map(|(i, f)| {
                        let counts = match (f.added, f.removed) {
                            (Some(a), Some(r)) => format!("+{a} −{r}"),
                            _ => "binary".into(),
                        };
                        let start = panel.starts.get(i).copied().flatten();
                        let scroll = panel.scroll.clone();
                        div()
                            .id(("review-file", i))
                            .flex()
                            .gap_2()
                            .px_1()
                            .rounded_sm()
                            .when_some(start, |d, line| {
                                d.cursor_pointer().hover(|d| d.bg(theme.surface)).on_click(
                                    move |_, _, _| {
                                        scroll.scroll_to_item(line, gpui::ScrollStrategy::Top)
                                    },
                                )
                            })
                            .child(div().flex_1().min_w_0().truncate().child(f.path.clone()))
                            .child(div().flex_none().text_color(theme.text_faint).child(counts))
                    }))
                    .when(!review.untracked.is_empty(), |d| {
                        d.child(
                            div()
                                .pt_2()
                                .text_color(theme.text_muted)
                                .child("New, not added to git"),
                        )
                        .children(review.untracked.iter().map(|p| {
                            div()
                                .truncate()
                                .text_color(theme.text_faint)
                                .child(p.clone())
                        }))
                    });
                let lines = review.clone();
                let tones = theme.clone();
                let count = lines.lines.len() + usize::from(lines.cut > 0);
                let langs = panel.langs.clone();
                let diff = gpui::uniform_list("review-diff", count, move |range, _, _| {
                    use crate::repo::DiffKind;
                    range
                        .map(|i| {
                            let row = div()
                                .h(px(18.))
                                .px_2()
                                .whitespace_nowrap()
                                .overflow_hidden();
                            let Some(line) = lines.lines.get(i) else {
                                return row
                                    .text_color(tones.text_faint)
                                    .child(format!("… {} more lines", lines.cut))
                                    .into_any_element();
                            };
                            let text: SharedString = if line.text.is_empty() {
                                " ".into()
                            } else {
                                line.text.clone().into()
                            };
                            let red = tones.status(crate::model::Status::Failed);
                            let lang = langs.get(i).copied().flatten();
                            // Added/removed lines: a tint, so code colours show
                            // on top; without a language, coloured text.
                            let (base, tint) = match (line.kind, lang.is_some()) {
                                (DiffKind::Added, true) => (tones.text, Some(tones.diff_added())),
                                (DiffKind::Removed, true) => (tones.text, Some(red)),
                                (DiffKind::Added, false) => {
                                    (tones.diff_added(), Some(tones.diff_added()))
                                }
                                (DiffKind::Removed, false) => (red, Some(red)),
                                (DiffKind::Hunk, _) => (tones.accent, None),
                                (DiffKind::File, _) => (tones.text, None),
                                (DiffKind::Context, _) => (tones.text_muted, None),
                            };
                            let code = matches!(
                                line.kind,
                                DiffKind::Added | DiffKind::Removed | DiffKind::Context
                            );
                            let mut highlights = Vec::new();
                            if let (Some(lang), true) = (lang, code && text.len() > 1) {
                                // Past the +/−/space marker.
                                for (r, token) in crate::syntax::spans(&text[1..], &lang) {
                                    highlights.push((
                                        r.start + 1..r.end + 1,
                                        gpui::HighlightStyle {
                                            color: Some(tones.syntax(token)),
                                            ..Default::default()
                                        },
                                    ));
                                }
                            }
                            if let Some(tint) = tint {
                                highlights.insert(
                                    0,
                                    (
                                        0..1,
                                        gpui::HighlightStyle {
                                            color: Some(tint),
                                            ..Default::default()
                                        },
                                    ),
                                );
                            }
                            row.text_color(base)
                                .when_some(tint, |d, t| d.bg(t.opacity(0.08)))
                                .child(gpui::StyledText::new(text).with_highlights(highlights))
                                .into_any_element()
                        })
                        .collect()
                })
                .track_scroll(panel.scroll.clone())
                // Long lines scroll sideways instead of being cut off.
                .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
                .with_width_from_item(panel.widest)
                .flex_1()
                .h_full()
                .font_family(crate::text::mono_font())
                .text_size(px(12.))
                .line_height(px(18.));
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(files)
                    .child(div().flex_1().min_w_0().h_full().py_1().child(diff))
                    .into_any_element()
            }
        };
        let uncommitted = match &panel.result {
            Some(Ok(r)) if r.uncommitted > 0 && panel.worktree.is_some() => Some(r.uncommitted),
            _ => None,
        };
        let target = panel.targets.get(panel.into).map(|(b, _)| b.clone());
        let more_targets = panel.targets.len() > 1;
        let footer = panel.worktree.as_ref().zip(target).map(|((_, branch), into)| {
            let button = |id: &'static str, label: String, tip: &'static str, action: Box<dyn Action>| {
                crate::settings::chip(id, label, false, &theme, move |_, window, cx| {
                    window.dispatch_action(action.boxed_clone(), cx)
                })
                .tooltip(crate::tooltip::tip(tip))
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(if uncommitted.is_some() {
                            theme.status(crate::model::Status::Blocked)
                        } else {
                            theme.text_faint
                        })
                        .child(match uncommitted {
                            Some(n) => format!(
                                "{n} changed {} not committed: merging takes {branch}'s commits only.",
                                if n == 1 { "file is" } else { "files are" }
                            ),
                            None => format!("Merge makes a merge commit on {into}."),
                        }),
                )
                .when(more_targets, |d| {
                    d.child(button(
                        "review-target",
                        format!("into {into} ⇄"),
                        "Merge into another checkout's branch (click to cycle)",
                        Box::new(crate::commands::CycleMergeTarget),
                    ))
                })
                .child(button(
                    "review-merge",
                    format!("Merge into {into}"),
                    "Merge this branch's commits with a merge commit (aborted on conflicts)",
                    Box::new(crate::commands::MergeReviewed),
                ))
                .child(button(
                    "review-remove",
                    "Remove worktree".into(),
                    "Remove the worktree folder (refused while it has uncommitted changes); the branch stays",
                    Box::new(crate::commands::RemoveReviewedWorktree(false)),
                ))
                .child(button(
                    "review-remove-branch",
                    "…and branch".into(),
                    "Remove the worktree and its branch, if the branch is merged (unmerged work is kept)",
                    Box::new(crate::commands::RemoveReviewedWorktree(true)),
                ))
        });
        Some(
            div()
                .absolute()
                .top(px(16.))
                .left(px(16.))
                .right(px(16.))
                .bottom(px(16.))
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface_raised)
                .shadow_lg()
                .flex()
                .flex_col()
                .gap_2()
                .text_color(theme.text)
                .occlude()
                .track_focus(&self.review_focus)
                .key_context("ReviewOverlay")
                .child(header)
                .child(body)
                .children(footer)
                .into_any_element(),
        )
    }

    // --- asides (a copy of a branch's agent answers a side question) -------

    fn ask_aside(
        &mut self,
        action: &crate::commands::AskAside,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let crate::commands::AskAside(target, question) = action;
        let question = match question.trim() {
            "" => crate::composer::DEFAULT_ASIDE.to_string(),
            q => q.to_string(),
        };
        self.next_aside += 1;
        let id = self.next_aside;
        self.asides.push(Aside {
            id,
            target: target.clone(),
            question: question.clone(),
            session: None,
            answer: None,
            restored: false,
        });
        // The branch's current turn and whole conversation as they show
        // here; mid-turn, where the turn started (to fork before it).
        let board = self.board.read(cx);
        let node = board.node(target);
        let recent = node
            .map(|n| crate::meta::turn_so_far(n, 12_000))
            .unwrap_or_default();
        let history = crate::meta::conversation_text(&board.branch_entries(target), 30_000);
        let fork_at = node
            .filter(|n| n.status.is_live() || n.status == crate::model::Status::Blocked)
            .and_then(|n| {
                n.entries
                    .iter()
                    .rev()
                    .find(|e| e.kind == crate::model::EntryKind::User)
            })
            .and_then(|e| e.cursor.clone());
        self.backend.submit(AgentCommand::AskAside {
            target: target.clone(),
            ask: id,
            question,
            recent,
            history,
            fork_at,
            cwd: self.cwd_for(target.session, cx),
            defaults: Self::agent_defaults(cx),
        });
        self.compose(ComposerMode::Reply, window, cx);
        cx.notify();
    }

    fn aside_answered(
        &mut self,
        ask: u64,
        session: Option<String>,
        answer: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        match self.asides.iter_mut().find(|a| a.id == ask) {
            Some(aside) => {
                aside.session = session;
                aside.answer = Some(answer);
                // Kept across restarts until dismissed or kept.
                if let Some(Ok(text)) = &aside.answer {
                    let saved = crate::model::SavedAside {
                        target: aside.target.clone(),
                        question: aside.question.clone(),
                        answer: text.clone(),
                        session: aside.session.clone(),
                    };
                    self.board.update(cx, |board, cx| {
                        board.asides.push(saved);
                        cx.notify();
                    });
                }
            }
            // Dismissed while it was thinking: nothing wants the copy.
            None => {
                if let Some(session) = session {
                    self.backend.submit(AgentCommand::EndAside {
                        session,
                        keep: None,
                    });
                }
            }
        }
        cx.notify();
    }

    /// Take `aside` off the saved board too.
    fn forget_aside(&mut self, aside: &Aside, cx: &mut Context<Self>) {
        self.board.update(cx, |board, cx| {
            let before = board.asides.len();
            board.asides.retain(|a| {
                !(a.target == aside.target
                    && a.question == aside.question
                    && a.session == aside.session)
            });
            if board.asides.len() != before {
                cx.notify();
            }
        });
    }

    fn dismiss_aside(
        &mut self,
        action: &crate::commands::DismissAside,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.asides.iter().position(|a| a.id == action.0) else {
            return;
        };
        let aside = self.asides.remove(at);
        self.forget_aside(&aside, cx);
        if let Some(session) = aside.session.filter(|_| !aside.restored) {
            self.backend.submit(AgentCommand::EndAside {
                session,
                keep: None,
            });
        }
        cx.notify();
    }

    fn keep_aside(
        &mut self,
        action: &crate::commands::KeepAside,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.asides.iter().position(|a| a.id == action.0) else {
            return;
        };
        let Some(Ok(answer)) = self.asides[at].answer.clone() else {
            return;
        };
        let aside = self.asides.remove(at);
        self.forget_aside(&aside, cx);
        let kept = self.board.update(cx, |board, cx| {
            let kept = board.adopt_aside(&aside.target, &aside.question, &answer);
            cx.notify();
            kept
        });
        // The copy had no tools, so the branch doesn't continue it (its first
        // reply forks the parent instead): close it.
        if let Some(session) = aside.session.filter(|_| !aside.restored) {
            self.backend.submit(AgentCommand::EndAside {
                session,
                keep: None,
            });
        }
        if let Some(branch) = kept {
            self.with_canvas(cx, |c, cx| c.focus(branch, cx));
        }
        cx.notify();
    }

    /// Side questions and their answers, over the canvas's bottom right.
    fn render_asides(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        if self.asides.is_empty() {
            return None;
        }
        let theme = cx.global::<Theme>();
        let board = self.board.read(cx);
        Some(
            div()
                .absolute()
                .bottom(px(12.))
                .right(px(12.))
                .w(px(400.))
                .max_w(gpui::relative(0.9))
                .flex()
                .flex_col()
                .gap_2()
                .children(self.asides.iter().map(|aside| {
                    let id = aside.id;
                    let name = crate::commands::target_label(board, &aside.target);
                    let (body, faint) = match &aside.answer {
                        None => ("Asking a copy of this agent…".to_string(), true),
                        // Plain text here: emphasis markers would show raw.
                        Some(Ok(text)) => (text.replace("**", "").replace("__", ""), false),
                        Some(Err(why)) => (why.clone(), true),
                    };
                    let keepable = matches!(aside.answer, Some(Ok(_))) && aside.session.is_some();
                    div()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface_raised)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .text_color(theme.text_muted)
                                        .child(format!("Aside · {name}")),
                                )
                                .child(
                                    div()
                                        .id(("aside-close", id as usize))
                                        .px_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_color(theme.text_faint)
                                        .hover(|d| d.text_color(theme.text))
                                        .on_click(move |_, window, cx| {
                                            window.dispatch_action(
                                                Box::new(crate::commands::DismissAside(id)),
                                                cx,
                                            )
                                        })
                                        .tooltip(crate::tooltip::tip("Dismiss (⎋ on the canvas)"))
                                        .child("×"),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.text_faint)
                                .child(aside.question.clone()),
                        )
                        .child(
                            div()
                                .id(("aside-body", id as usize))
                                .max_h(px(220.))
                                .overflow_y_scroll()
                                .text_sm()
                                .text_color(if faint { theme.text_muted } else { theme.text })
                                .when(faint, |d| d.italic())
                                .child(body),
                        )
                        .when(keepable, |d| {
                            d.child(
                                div()
                                    .pt_1()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        crate::settings::chip(
                                            ("aside-keep", id as usize),
                                            "Keep as branch",
                                            false,
                                            theme,
                                            move |_, window, cx| {
                                                window.dispatch_action(
                                                    Box::new(crate::commands::KeepAside(id)),
                                                    cx,
                                                )
                                            },
                                        )
                                        .tooltip(crate::tooltip::tip(
                                            "A branch under the one you asked, with this exchange; your first reply there continues from the agent (with its tools)",
                                        )),
                                    )
                                    .child(crate::settings::chip(
                                        ("aside-dismiss", id as usize),
                                        "Dismiss",
                                        false,
                                        theme,
                                        move |_, window, cx| {
                                            window.dispatch_action(
                                                Box::new(crate::commands::DismissAside(id)),
                                                cx,
                                            )
                                        },
                                    )),
                            )
                        })
                })),
        )
    }

    /// Put a message into a branch's running turn (⌘↩ in the composer).
    fn steer_message(
        &mut self,
        action: &crate::commands::SteerMessage,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let crate::commands::SteerMessage(target, text, attachments) = action;
        if self.refuse_subagent(target, cx) {
            return;
        }
        let running = self
            .board
            .read(cx)
            .node(target)
            .is_some_and(|n| n.status.is_live() && n.forks.is_empty());
        if !running || !self.backend.can_steer() {
            return self.send_text(target, text, attachments, cx);
        }
        let shown = Attachment::annotate(text, attachments);
        self.board.update(cx, |board, cx| {
            board.steer(target, &shown);
            cx.notify();
        });
        self.attach_images(target, attachments, cx);
        self.backend.submit(AgentCommand::Steer {
            target: target.clone(),
            text: text.to_string(),
            attachments: attachments.to_vec(),
        });
    }

    /// Send a message on a branch (forking if it already has forks).
    fn send_text(
        &mut self,
        target: &crate::model::Target,
        text: &str,
        attachments: &[Attachment],
        cx: &mut Context<Self>,
    ) {
        let shown = Attachment::annotate(text, attachments);
        // A kept aside's first reply: fork the parent's session (with its
        // tools) and say the aside's exchange before the message.
        let seeded = self.board.update(cx, |board, cx| {
            let seed = board
                .node(target)
                .filter(|n| n.agent_session.is_none())
                .and_then(|_| board.parent_target(target))
                .and_then(|parent| board.take_seed(target).map(|seed| (parent, seed)));
            if seed.is_some() {
                board.send(target, &shown);
                cx.notify();
            }
            seed
        });
        if let Some((parent, seed)) = seeded {
            self.attach_images(target, attachments, cx);
            self.backend.submit(AgentCommand::Fork {
                source: self.board.read(cx).fork_source(&parent),
                parent: parent.clone(),
                target: target.clone(),
                prompt: Some(format!("{seed}\n\n{text}")),
                attachments: attachments.to_vec(),
                cwd: self.cwd_for(target.session, cx),
                defaults: Self::agent_defaults(cx),
            });
            return;
        }
        let Some(reply_on) = self.board.update(cx, |board, cx| {
            let t = board.send(target, &shown);
            cx.notify();
            t
        }) else {
            return;
        };
        self.attach_images(&reply_on, attachments, cx);
        if &reply_on == target {
            self.backend.submit(AgentCommand::Send {
                target: reply_on,
                text: text.to_string(),
                attachments: attachments.to_vec(),
            });
        } else {
            // Replying to a branch that already forked starts a new fork; follow it.
            self.backend.submit(AgentCommand::Fork {
                source: self.board.read(cx).fork_source(target),
                parent: target.clone(),
                target: reply_on.clone(),
                prompt: Some(text.to_string()),
                attachments: attachments.to_vec(),
                cwd: self.cwd_for(target.session, cx),
                defaults: Self::agent_defaults(cx),
            });
            self.with_canvas(cx, |c, cx| c.focus(reply_on, cx));
        }
    }

    // --- board tools (agents acting on the board) ---------------------------

    // --- the metadata model (names, labels, summaries; `meta.rs`) -----------

    /// Start what the metadata model should do now (at most two at once).
    fn run_meta(&mut self, cx: &mut Context<Self>) {
        use crate::meta;
        let settings = cx.global::<Settings>().clone();
        let Some(config) = meta::MetaConfig::resolve(
            settings.meta_provider,
            &settings.meta_endpoint,
            &settings.meta_model,
        ) else {
            return;
        };
        let now = std::time::Instant::now();
        if self.meta_resting.is_some_and(|until| now < until)
            || now.duration_since(self.meta_checked) < Duration::from_secs(2)
        {
            return;
        }
        self.meta_checked = now;
        let unix_now = crate::persist::unix_now();
        let refresh = (settings.meta_refresh_minutes > 0).then(|| meta::Refresh {
            now: unix_now,
            every: u64::from(settings.meta_refresh_minutes) * 60,
        });
        let jobs = meta::Jobs {
            names: settings.meta_names,
            labels: settings.meta_labels && !settings.label_vocabulary.is_empty(),
            summary: settings.meta_summary,
            refresh,
        };
        // Refresh tracks what was done before it was on from now, so
        // turning it on doesn't redo everything at once.
        if refresh.is_some() {
            self.board.update(cx, |board, cx| {
                let mut state = std::mem::take(&mut board.meta);
                let added = meta::track_existing(board, &mut state, unix_now);
                board.meta = state;
                if added {
                    cx.notify();
                }
            });
        }
        const AT_ONCE: usize = 2;
        let room = AT_ONCE.saturating_sub(self.meta_in_flight.len());
        if room == 0 {
            return;
        }
        let board = self.board.read(cx);
        let todo = {
            let _timed = crate::perf::Timed::start(crate::perf::Work::Meta);
            let in_flight = &self.meta_in_flight;
            meta::next_jobs(board, &board.meta, jobs, room, &|key| {
                in_flight.contains(&key)
            })
        };
        for job in todo {
            if self.meta_in_flight.len() >= AT_ONCE {
                break;
            }
            if !self.meta_in_flight.insert(job.key()) {
                continue;
            }
            self.start_meta_job(job, &config, &settings, cx);
        }
    }

    /// Ask the metadata model for one job (already marked in flight).
    fn start_meta_job(
        &mut self,
        job: crate::meta::Job,
        config: &crate::meta::MetaConfig,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) {
        use crate::meta;
        let config = config.clone();
        let picker = settings.label_picker;
        let vocabulary = settings.label_vocabulary.clone();
        let jev = crate::jev::JevConfig::resolve(
            settings.jev_provider,
            &settings.jev_endpoint,
            &settings.jev_model,
        );
        let ask_job = job.clone();
        let task = cx.background_executor().spawn(async move {
            use meta::Job;
            let named = |a: String, words: usize| {
                meta::clean_name(&a, words).ok_or_else(|| "no usable name".to_string())
            };
            match ask_job {
                Job::Title { transcript, .. } => {
                    meta::ask(&config, meta::TITLE_SYSTEM, &transcript, 60)
                        .and_then(|a| named(a, 6))
                        .map(MetaOut::Text)
                }
                Job::BranchName { transcript, .. } => {
                    meta::ask(&config, meta::BRANCH_SYSTEM, &transcript, 40)
                        .and_then(|a| named(a, 5))
                        .map(MetaOut::Text)
                }
                Job::SwarmName { goal, .. } => {
                    meta::ask(&config, meta::SWARM_SYSTEM, &goal, 30)
                        .and_then(|a| {
                            meta::clean_swarm_name(&a)
                                .ok_or_else(|| "no usable name".to_string())
                        })
                        .map(MetaOut::Text)
                }
                Job::Labels { transcript, .. } => match picker {
                    meta::LabelPicker::Jev => {
                        if let Some(why) = jev.missing() {
                            return Err(format!(
                                "status labels by the yes/no judge (Jev): {why} Or pick the metadata \
                                 model in Settings → Names & labels."
                            ));
                        }
                        let body =
                            meta::jev_labels_request(&transcript, &vocabulary, &jev.model);
                        let response = crate::jev::ask(&jev, &body)?;
                        meta::jev_labels(&response, &vocabulary, 0.7).map(MetaOut::Labels)
                    }
                    meta::LabelPicker::MetadataModel => {
                        meta::ask(&config, &meta::labels_system(&vocabulary), &transcript, 40)
                            .map(|a| MetaOut::Labels(meta::parse_labels(&a, &vocabulary)))
                    }
                },
                Job::Summary { transcript, .. } => {
                    meta::ask(&config, meta::SUMMARY_SYSTEM, &transcript, 220)
                        .and_then(|a| {
                            meta::clean_summary(&a).ok_or_else(|| "empty summary".to_string())
                        })
                        .map(MetaOut::Text)
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| this.on_meta_done(job, result, cx));
        })
        .detach();
    }

    fn toggle_pin(
        &mut self,
        action: &crate::commands::TogglePin,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pinned = self.board.update(cx, |board, cx| {
            board.remember_arrangement();
            let pinned = board.toggle_pin(action.0);
            match pinned {
                Some(_) => cx.notify(),
                None => board.forget_arrangement(),
            }
            pinned
        });
        match pinned {
            Some(true) => self.flash("Pinned first in its group", cx),
            Some(false) => self.flash("Unpinned", cx),
            None => {}
        }
    }

    /// "Update this note now": summarize (and label) one session right away,
    /// whatever the refresh interval says.
    fn refresh_note(
        &mut self,
        action: &crate::commands::RefreshNote,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::meta;
        let settings = cx.global::<Settings>().clone();
        let Some(config) = meta::MetaConfig::resolve(
            settings.meta_provider,
            &settings.meta_endpoint,
            &settings.meta_model,
        ) else {
            let aside = crate::keymap::keys(cx, &crate::commands::ToggleCommandPalette)
                .map(|k| format!(" ({k}, “Ask aside”)"))
                .unwrap_or_default();
            self.flash(
                format!(
                    "Notes come from the metadata model, which is off (Settings → Names & labels). \
                     To ask the agent itself, ask aside{aside}."
                ),
                cx,
            );
            return;
        };
        let labels = settings.meta_labels && !settings.label_vocabulary.is_empty();
        let board = self.board.read(cx);
        let jobs = match meta::jobs_now(board, &board.meta, action.0, labels) {
            Ok(jobs) => jobs,
            Err(why) => return self.flash(why, cx),
        };
        // Asked for: don't wait out an earlier failure's rest.
        self.meta_resting = None;
        let mut started = false;
        for job in jobs {
            if self.meta_in_flight.insert(job.key()) {
                self.start_meta_job(job, &config, &settings, cx);
                started = true;
            }
        }
        self.flash(
            if started {
                "Updating the note…"
            } else {
                "The note is already being updated."
            },
            cx,
        );
    }

    /// Apply what the metadata model said, unless a person got there first.
    fn on_meta_done(
        &mut self,
        job: crate::meta::Job,
        result: Result<MetaOut, String>,
        cx: &mut Context<Self>,
    ) {
        use crate::meta::Job;
        use crate::model::Subject;
        self.meta_in_flight.remove(&job.key());
        let out = match result {
            Ok(out) => out,
            Err(e) => {
                eprintln!("overhead: metadata model: {e}");
                self.meta_resting = Some(std::time::Instant::now() + Duration::from_secs(60));
                self.flash(format!("Metadata model: {e}"), cx);
                return;
            }
        };
        let ran = (job.key(), job.print());
        self.board.update(cx, |board, cx| {
            board.meta.ran(ran.0, crate::persist::unix_now(), ran.1);
            fn upsert(v: &mut Vec<(SessionId, u64)>, s: SessionId, p: u64) {
                match v.iter_mut().find(|(x, _)| *x == s) {
                    Some(e) => e.1 = p,
                    None => v.push((s, p)),
                }
            }
            match (job, out) {
                (Job::Title { session, turns, .. }, MetaOut::Text(title)) => {
                    if !board.meta.human_named.contains(&Subject::Session(session))
                        && let Some(root) = board.root_target(session)
                    {
                        board.apply(crate::model::AgentUpdate::Title {
                            target: root,
                            title,
                        });
                    }
                    match board.meta.titled.iter_mut().find(|(s, _)| *s == session) {
                        Some(e) => e.1 = turns,
                        None => board.meta.titled.push((session, turns)),
                    }
                }
                (Job::BranchName { branch, .. }, MetaOut::Text(name)) => {
                    if !board.meta.human_named.contains(&Subject::branch(&branch)) {
                        board.rename_branch(&branch, &name);
                    }
                    board.meta.named_branches.push(branch);
                }
                (Job::SwarmName { swarm, .. }, MetaOut::Text(name)) => {
                    if !board.meta.human_named.contains(&Subject::Swarm(swarm)) {
                        board.rename_swarm(swarm, &name);
                    }
                    board.meta.named_swarms.push(swarm);
                }
                (Job::Labels { session, print, .. }, MetaOut::Labels(labels)) => {
                    board.set_auto_labels(Subject::Session(session), &labels);
                    upsert(&mut board.meta.labeled_at, session, print);
                }
                (Job::Summary { session, print, .. }, MetaOut::Text(text)) => {
                    let subject = Subject::Session(session);
                    // A note a person wrote meanwhile stays theirs.
                    if board.note(subject).is_empty() || board.meta.summarized.contains(&session) {
                        board.set_note(subject, &text);
                        if !board.meta.summarized.contains(&session) {
                            board.meta.summarized.push(session);
                        }
                    }
                    upsert(&mut board.meta.summarized_at, session, print);
                }
                _ => {}
            }
            cx.notify();
        });
    }

    /// Listen for outside agents while the setting is on (real repos only).
    fn sync_bridge(&mut self, cx: &mut Context<Self>) {
        let want = cx.global::<Settings>().agent_bridge && self.persistence.is_some();
        match (&self.bridge, want) {
            (None, true) => {
                let Some(dir) = crate::persist::data_dir() else {
                    return;
                };
                match crate::bridge::Bridge::start(crate::bridge::socket_path(&dir)) {
                    Ok(bridge) => {
                        eprintln!(
                            "overhead: outside agents can connect (overhead mcp) at {}",
                            bridge.path().display()
                        );
                        self.bridge = Some(bridge);
                    }
                    Err(e) => {
                        eprintln!("overhead: not listening for outside agents: {e}");
                        // Don't retry every tick.
                        cx.update_global::<Settings, _>(|s, _| s.agent_bridge = false);
                        self.flash(format!("Outside agents can't connect: {e}"), cx);
                    }
                }
            }
            (Some(_), false) => self.bridge = None,
            _ => {}
        }
    }

    fn board_reply(&mut self, id: u64, text: impl Into<String>, is_error: bool) {
        if id >= crate::bridge::FIRST_ID {
            if let Some(bridge) = &self.bridge {
                bridge.answer(id, &text.into(), is_error);
            }
            return;
        }
        self.backend.submit(AgentCommand::BoardReply {
            id,
            text: text.into(),
            is_error,
        });
    }

    /// Answer an agent's board tool call (see `board_tools.rs`).
    fn board_request(
        &mut self,
        id: u64,
        caller: &crate::model::Target,
        tool: &str,
        args: &serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        match self.board_call(id, caller, tool, args, cx) {
            Ok(Some(text)) => self.board_reply(id, text, false),
            // Answered later (`wait`, or an approval card).
            Ok(None) => {}
            Err(e) => self.board_reply(id, e, true),
        }
    }

    /// One board tool call: `Ok(None)` when the answer comes later.
    fn board_call(
        &mut self,
        id: u64,
        caller: &crate::model::Target,
        tool: &str,
        args: &serde_json::Value,
        cx: &mut Context<Self>,
    ) -> Result<Option<String>, String> {
        use crate::board_tools as bt;
        let settings = cx.global::<Settings>().clone();
        let outside = *caller == crate::bridge::OUTSIDE;
        let scope = match settings.agent_tools {
            // Outside agents have no swarm of their own: the whole board.
            crate::settings::AgentTools::OwnSwarm if outside => {
                crate::settings::AgentTools::Everywhere
            }
            scope => scope,
        };
        if scope == crate::settings::AgentTools::Off {
            return Err("Board tools are off (Settings → Board tools).".into());
        }
        let str_arg = |k: &str| {
            args.get(k)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        // A branch argument the caller may see.
        let branch = |this: &Self, raw: &str, cx: &App| -> Result<crate::model::Target, String> {
            let board = this.board.read(cx);
            let t = bt::parse_branch(board, raw)
                .ok_or_else(|| format!("No branch \"{raw}\". Use board to list branch ids."))?;
            if !bt::can_see(board, caller, &t, scope) {
                return Err(format!("Branch {raw} is outside your swarm."));
            }
            Ok(t)
        };
        // A swarm argument the caller owns.
        let own_swarm = |this: &Self, cx: &App| -> Result<SwarmId, String> {
            let board = this.board.read(cx);
            let swarm = bt::parse_swarm(board, args.get("swarm"))?;
            if !bt::owns_swarm(board, caller, Some(swarm), scope) {
                return Err("That swarm isn't yours (your swarm, or ones you created).".into());
            }
            Ok(swarm)
        };
        match tool {
            "board" => Ok(Some(bt::summary(self.board.read(cx), caller, scope))),
            "read_branch" => {
                let t = branch(self, &str_arg("branch"), cx)?;
                let max = args
                    .get("max_chars")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(4000)
                    .clamp(200, 50_000) as usize;
                Ok(bt::read_branch(self.board.read(cx), &t, max))
            }
            "wait" => {
                let raw: Vec<String> = match args.get("branches") {
                    Some(serde_json::Value::Array(a)) => a
                        .iter()
                        .map(|v| {
                            v.as_str()
                                .map(String::from)
                                .unwrap_or_else(|| v.to_string())
                        })
                        .collect(),
                    Some(serde_json::Value::String(one)) => vec![one.clone()],
                    _ => Vec::new(),
                };
                if raw.is_empty() {
                    return Err("`branches` must list branch ids.".into());
                }
                let mut targets = Vec::new();
                for r in &raw {
                    let t = branch(self, r, cx)?;
                    if t == *caller {
                        return Err("You can't wait on yourself.".into());
                    }
                    targets.push(t);
                }
                let deadline = std::time::Instant::now()
                    + std::time::Duration::from_secs(bt::wait_timeout(args));
                self.board_waits.push(BoardWait {
                    id,
                    targets,
                    deadline,
                });
                // Already settled: answered on this same tick.
                self.check_board_waits(cx);
                Ok(None)
            }
            "list_loop_templates" => {
                let (library, errors) = self.loop_library();
                if args.get("swarm").is_some_and(|v| !v.is_null()) {
                    let board = self.board.read(cx);
                    let swarm = bt::parse_swarm(board, args.get("swarm"))?;
                    let s = board.swarm(swarm).ok_or("No such swarm.")?;
                    return Ok(Some(bt::loop_graph_report(
                        &format!("swarm {} \"{}\"'s loop", s.id.0, s.name),
                        &s.plan,
                    )));
                }
                let name = str_arg("name");
                if name.is_empty() {
                    return Ok(Some(bt::loop_templates_report(&library, &errors)));
                }
                let entry = crate::loop_library::find(&library, &name, None).ok_or(format!(
                    "No loop called \"{name}\"; list_loop_templates lists them."
                ))?;
                Ok(Some(bt::loop_graph_report(
                    &format!("\"{}\" ({})", entry.name, entry.source.key()),
                    &entry.plan,
                )))
            }
            "dry_run_loop" => {
                let board = self.board.read(cx);
                let swarm = bt::parse_swarm(board, args.get("swarm"))?;
                let picks: Vec<(String, String)> = args
                    .get("outcomes")
                    .and_then(serde_json::Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|o| {
                                Some((
                                    o.get("step")?.as_str()?.to_string(),
                                    o.get("outcome")?.as_str()?.to_string(),
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                bt::dry_run_report(board, swarm, &picks).map(Some)
            }
            // Everything below changes the board.
            _ if scope == crate::settings::AgentTools::ReadOnly => {
                Err("Board tools are read-only (Settings → Board tools).".into())
            }
            "spawn_agent" => {
                let prompt = str_arg("prompt");
                if prompt.is_empty() {
                    return Err("`prompt` is required.".into());
                }
                bt::check_spawn(self.board.read(cx), caller, &settings)?;
                let mut defaults = Self::agent_defaults(cx);
                defaults.model = bt::helper_model(&str_arg("model"), &settings.agent_model)?;
                defaults.mode = bt::helper_mode(&str_arg("mode"), settings.agent_mode)?
                    .acp_id()
                    .into();
                // By default a helper is a branch under the caller's, like a
                // subagent (with its own fresh conversation). Naming a swarm
                // or worktree, or calling from outside, makes it a session.
                if !outside && args.get("swarm").is_none() && args.get("worktree").is_none() {
                    let helper = self
                        .board
                        .update(cx, |board, cx| {
                            let t = board.add_child_branch(caller, &prompt)?;
                            board.record_spawn(caller, &t, true);
                            cx.notify();
                            Some(t)
                        })
                        .ok_or("Your branch is gone.")?;
                    self.backend.submit(AgentCommand::Start {
                        target: helper.clone(),
                        prompt,
                        attachments: Vec::new(),
                        cwd: self.cwd_for(helper.session, cx),
                        defaults,
                    });
                    return Ok(Some(format!(
                        "Started a helper on branch {} (under yours, a fresh conversation). Call \
                         wait with it to get the result.",
                        bt::branch_id(&helper)
                    )));
                }
                let board = self.board.read(cx);
                let mine = board.session(caller.session);
                let swarm = match args.get("swarm") {
                    Some(_) => Some(own_swarm(self, cx)?),
                    None => mine.and_then(|s| s.swarm),
                };
                let worktree = match args.get("worktree") {
                    Some(arg) => Some(bt::parse_worktree(board, Some(arg))?),
                    // Outside agents have no worktree: the main one.
                    None if outside => board.worktrees.first().map(|w| w.id),
                    None => mine.and_then(|s| s.worktree),
                };
                let model = Self::model_label(&defaults);
                let helper = self.board.update(cx, |board, cx| {
                    let t =
                        board.create_agent_session(Placement { swarm, worktree }, &prompt, &model);
                    board.record_spawn(caller, &t, false);
                    cx.notify();
                    t
                });
                self.backend.submit(AgentCommand::Start {
                    target: helper.clone(),
                    prompt,
                    attachments: Vec::new(),
                    cwd: self.cwd_for(helper.session, cx),
                    defaults,
                });
                Ok(Some(format!(
                    "Started helper on branch {}. Call wait with it to get the result.",
                    bt::branch_id(&helper)
                )))
            }
            "message" => {
                let t = branch(self, &str_arg("branch"), cx)?;
                let text = str_arg("text");
                if text.is_empty() {
                    return Err("`text` is required.".into());
                }
                if t == *caller {
                    return Err("That's your own branch.".into());
                }
                let board = self.board.read(cx);
                if !bt::may_steer(board, caller, &t, scope) {
                    return Err("You can only message helpers you started (Settings → Board tools → Everywhere allows any branch).".into());
                }
                if board.is_subagent(&t) {
                    return Err("That's a subagent; message its parent branch.".into());
                }
                self.send_text(&t, &text, &[], cx);
                Ok(Some(format!("Sent to {}.", bt::branch_id(&t))))
            }
            "branch_self" => {
                let prompt = str_arg("prompt");
                if prompt.is_empty() {
                    return Err("`prompt` is required.".into());
                }
                if outside {
                    return Err("Only agents inside overhead can branch themselves.".into());
                }
                if self.board.read(cx).is_subagent(caller) {
                    return Err("Subagent branches can't fork.".into());
                }
                bt::check_spawn(self.board.read(cx), caller, &settings)?;
                let Some(source) = self.board.read(cx).fork_source(caller) else {
                    return Err("Your branch has no agent session to fork yet.".into());
                };
                // Forked now, with the conversation so far, as a branch under
                // the caller's; the call answers with its result (like a
                // forked subagent).
                let fork = self
                    .board
                    .update(cx, |board, cx| {
                        let t = board.add_child_branch(caller, &prompt)?;
                        board.record_spawn(caller, &t, true);
                        cx.notify();
                        Some(t)
                    })
                    .ok_or("Your branch is gone.")?;
                // The copy's history ends inside the caller's branch_self
                // call: tell it it's the branch, not the caller.
                let framed = format!(
                    "You are a branch forked from the conversation above at its \
                     mcp__overhead__branch_self call. That call was your parent's: don't repeat \
                     it or wait for it. Your task:\n\n{prompt}\n\nDo it and end with your \
                     result; your parent receives your final reply."
                );
                self.backend.submit(AgentCommand::Fork {
                    source: Some(source),
                    parent: caller.clone(),
                    target: fork.clone(),
                    prompt: Some(framed),
                    attachments: Vec::new(),
                    cwd: self.cwd_for(caller.session, cx),
                    defaults: Self::agent_defaults(cx),
                });
                self.board_waits.push(BoardWait {
                    id,
                    targets: vec![fork],
                    deadline: std::time::Instant::now() + std::time::Duration::from_secs(1800),
                });
                Ok(None)
            }
            "annotate" => {
                use crate::model::Subject;
                let subject = match (args.get("session"), args.get("swarm")) {
                    (None, None) if args.get("branch").is_some() => {
                        Subject::branch(&branch(self, &str_arg("branch"), cx)?)
                    }
                    (Some(raw), None) => {
                        let raw = match raw {
                            serde_json::Value::Number(n) => n.to_string(),
                            serde_json::Value::String(s) => s.clone(),
                            _ => return Err("`session` must be an id.".into()),
                        };
                        Subject::Session(branch(self, &raw, cx)?.session)
                    }
                    (None, Some(_)) => {
                        let board = self.board.read(cx);
                        let swarm = bt::parse_swarm(board, args.get("swarm"))?;
                        if !bt::owns_swarm(board, caller, Some(swarm), scope) {
                            return Err("That swarm is outside yours.".into());
                        }
                        Subject::Swarm(swarm)
                    }
                    _ => {
                        return Err("Pass one of `branch`, `session` or `swarm`.".into());
                    }
                };
                let list = |k: &str| -> Vec<String> {
                    args.get(k)
                        .and_then(serde_json::Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default()
                };
                let (add, remove) = (list("add_labels"), list("remove_labels"));
                let note = args.get("note").and_then(serde_json::Value::as_str);
                if !add.is_empty() || !remove.is_empty() || note.is_some() {
                    bt::can_act(scope)?;
                    self.board.update(cx, |board, cx| {
                        board.add_labels(subject, &add.join(","));
                        for label in &remove {
                            board.remove_label(subject, label);
                        }
                        if let Some(note) = note {
                            board.set_note(subject, note);
                        }
                        cx.notify();
                    });
                }
                Ok(Some(bt::annotation_report(self.board.read(cx), subject)))
            }
            "answer" => {
                let t = branch(self, &str_arg("branch"), cx)?;
                let board = self.board.read(cx);
                if !bt::may_steer(board, caller, &t, scope) {
                    return Err("You can only answer helpers you started.".into());
                }
                let node = board.node(&t).ok_or("That branch is gone.")?;
                let Some(form) = node.question.clone() else {
                    return Err(if node.permission.is_some() {
                        "That branch waits on the human's approval, not a question; only they can give it."
                    } else {
                        "That branch isn't asking anything."
                    }
                    .into());
                };
                if crate::loops::asked_by_loop(board, &t).is_some() {
                    return Err("That's the loop's question for the human.".into());
                }
                let skip = args
                    .get("skip")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let response = if skip {
                    FormResponse::Decline
                } else {
                    FormResponse::Accept(bt::form_answers(&form, args)?)
                };
                self.backend.submit(AgentCommand::Answer {
                    target: t.clone(),
                    response,
                });
                Ok(Some(format!(
                    "{} {}. Call wait with it for what it does next.",
                    if skip {
                        "Skipped the question on"
                    } else {
                        "Answered"
                    },
                    bt::branch_id(&t)
                )))
            }
            "interrupt" => {
                let t = branch(self, &str_arg("branch"), cx)?;
                if t == *caller {
                    return Err("That's your own branch; just end your turn.".into());
                }
                if !bt::may_steer(self.board.read(cx), caller, &t, scope) {
                    return Err("You can only interrupt helpers you started.".into());
                }
                if self.board_approvals.contains_key(&t) {
                    self.resolve(t.clone(), BOARD_DENY.into(), cx);
                }
                self.backend
                    .submit(AgentCommand::Interrupt { target: t.clone() });
                Ok(Some(format!(
                    "Interrupted {}. It keeps its conversation; message it to go on.",
                    bt::branch_id(&t)
                )))
            }
            "fork_branch" => {
                let t = branch(self, &str_arg("branch"), cx)?;
                let prompt = str_arg("prompt");
                if prompt.is_empty() {
                    return Err("`prompt` is required.".into());
                }
                if t == *caller {
                    return Err("To fork yourself, use branch_self.".into());
                }
                let board = self.board.read(cx);
                if !bt::may_steer(board, caller, &t, scope) {
                    return Err("You can only fork helpers you started.".into());
                }
                if board.is_subagent(&t) {
                    return Err("That's a subagent; fork its parent branch.".into());
                }
                if board.fork_source(&t).is_none() {
                    return Err("That branch has no agent conversation to fork yet.".into());
                }
                bt::check_spawn(board, caller, &settings)?;
                let fork = self
                    .fork_text(&t, &prompt, &[], cx)
                    .ok_or("Couldn't fork that branch.")?;
                self.board
                    .update(cx, |board, _| board.record_spawn(caller, &fork, true));
                Ok(Some(format!(
                    "Forked {} as branch {}. Call wait with it to get the result.",
                    bt::branch_id(&t),
                    bt::branch_id(&fork)
                )))
            }
            "choose_branch" => {
                let t = branch(self, &str_arg("branch"), cx)?;
                bt::check_choose(self.board.read(cx), caller, &t, scope)?;
                let stopped = self.board.update(cx, |board, cx| {
                    let stopped = board.choose_branch(&t);
                    cx.notify();
                    stopped
                });
                for target in &stopped {
                    self.backend.submit(AgentCommand::Cancel {
                        target: target.clone(),
                    });
                }
                Ok(Some(format!(
                    "Kept {}; folded its alternatives{}.",
                    bt::branch_id(&t),
                    if stopped.is_empty() {
                        String::new()
                    } else {
                        format!(" and stopped {}", stopped.len())
                    }
                )))
            }
            "rename" => {
                use crate::model::Subject;
                let name = str_arg("name");
                if name.is_empty() {
                    return Err("`name` is required.".into());
                }
                let id_arg = |k: &str| -> Option<String> {
                    match args.get(k)? {
                        serde_json::Value::Number(n) => Some(n.to_string()),
                        serde_json::Value::String(s) => Some(s.clone()),
                        _ => None,
                    }
                };
                let subject = if args.get("swarm").is_some() {
                    Subject::Swarm(own_swarm(self, cx)?)
                } else if let Some(raw) = id_arg("session") {
                    let t = branch(self, &raw, cx)?;
                    if !bt::may_steer(self.board.read(cx), caller, &t, scope) {
                        return Err("You can only rename your own session or helpers.".into());
                    }
                    Subject::Session(t.session)
                } else if let Some(raw) = id_arg("branch") {
                    let t = branch(self, &raw, cx)?;
                    if !bt::may_steer(self.board.read(cx), caller, &t, scope) {
                        return Err("You can only rename your own branches or helpers.".into());
                    }
                    Subject::branch(&t)
                } else {
                    return Err("Pass one of `branch`, `session` or `swarm`.".into());
                };
                self.board.update(cx, |board, cx| {
                    board.rename(subject, &name);
                    cx.notify();
                });
                Ok(Some(format!("Renamed to \"{name}\".")))
            }
            "move_session" => {
                let raw = match args.get("session") {
                    Some(serde_json::Value::Number(n)) => n.to_string(),
                    Some(serde_json::Value::String(s)) => s.clone(),
                    _ => return Err("`session` is required.".into()),
                };
                let t = branch(self, &raw, cx)?;
                let board = self.board.read(cx);
                let started = board
                    .session_spawned_by(t.session)
                    .is_some_and(|by| by.session == caller.session);
                if scope != crate::settings::AgentTools::Everywhere && !started {
                    return Err("You can only move helper sessions you started.".into());
                }
                let swarm = match args.get("swarm") {
                    None => None,
                    Some(serde_json::Value::Null) => Some(None),
                    Some(_) => Some(Some(own_swarm(self, cx)?)),
                };
                let worktree = match args.get("worktree") {
                    None => None,
                    Some(arg) => Some(bt::parse_worktree(self.board.read(cx), Some(arg))?),
                };
                if swarm.is_none() && worktree.is_none() {
                    return Err("Pass `swarm` and/or `worktree`.".into());
                }
                self.board.update(cx, |board, cx| {
                    if let Some(swarm) = swarm {
                        board.reswarm(t.session, swarm);
                    }
                    if let Some(wt) = worktree {
                        board.move_session_to_worktree(t.session, wt);
                    }
                    cx.notify();
                });
                Ok(Some(format!("Moved session {}.", t.session.0)))
            }
            "create_worktree" => {
                let name = worktree_name(&str_arg("name"));
                if name.is_empty() {
                    return Err("`name` must have letters, digits, - or _.".into());
                }
                let (path, branch) = (self.worktree_maker())(&name, None)
                    .map_err(|e| format!("Couldn't create the worktree: {e}"))?;
                let wt = self.board.update(cx, |board, cx| {
                    let id = board.add_worktree(path.clone(), branch.clone());
                    cx.notify();
                    id
                });
                Ok(Some(format!(
                    "Created worktree {} on branch {branch} at {path}.",
                    wt.0
                )))
            }
            "create_swarm" => {
                let name = str_arg("name");
                if name.is_empty() {
                    return Err("`name` is required.".into());
                }
                let goal = str_arg("goal");
                let swarm = self.board.update(cx, |board, cx| {
                    let id = board.create_swarm(name.clone());
                    if !goal.is_empty() {
                        board.update_loop(id, &crate::loops::LoopChange::Goal(goal.clone()));
                    }
                    board.record_swarm(caller.session, id);
                    cx.notify();
                    id
                });
                Ok(Some(format!(
                    "Created swarm {} \"{name}\". Configure its loop with configure_loop, or spawn_agent into it.",
                    swarm.0
                )))
            }
            "configure_loop" => {
                let swarm = own_swarm(self, cx)?;
                let current = self
                    .board
                    .read(cx)
                    .swarm(swarm)
                    .map(|s| s.plan.clone())
                    .unwrap_or_default();
                let (library, _) = self.loop_library();
                let changes = bt::loop_changes(args, &library, &current)?;
                self.board.update(cx, |board, cx| {
                    for change in &changes {
                        board.update_loop(swarm, change);
                    }
                    cx.notify();
                });
                let text = bt::summary(self.board.read(cx), caller, scope);
                let line = text
                    .lines()
                    .skip_while(|l| !l.starts_with(&format!("swarm {} ", swarm.0)))
                    .take(2)
                    .collect::<Vec<_>>()
                    .join("\n");
                let problems = self
                    .board
                    .read(cx)
                    .swarm(swarm)
                    .map(|s| s.plan.problems())
                    .unwrap_or_default();
                Ok(Some(if problems.is_empty() {
                    format!("Updated.\n{line}")
                } else {
                    format!(
                        "Updated, but it can't start until these are fixed: {}\n{line}",
                        problems.join(" ")
                    )
                }))
            }
            "loop" => {
                use crate::loops::LoopControl;
                let swarm = own_swarm(self, cx)?;
                let control = match str_arg("action").as_str() {
                    "start" => LoopControl::Start,
                    "pause" => LoopControl::Pause,
                    "resume" => LoopControl::Resume,
                    "stop" => LoopControl::Stop,
                    _ => return Err("`action` is start, pause, resume or stop.".into()),
                };
                if matches!(control, LoopControl::Start | LoopControl::Resume) {
                    let workers = self
                        .board
                        .read(cx)
                        .swarm(swarm)
                        .map_or(1, |s| s.plan.workers as usize);
                    bt::check_live(self.board.read(cx), &settings, workers)?;
                }
                if control == LoopControl::Start
                    && bt::loop_start_is_risky(self.board.read(cx), swarm)
                {
                    return self.ask_or_run(id, caller, BoardAction::StartLoop(swarm), cx);
                }
                self.try_control_loop(swarm, control, false, cx)?;
                Ok(Some(
                    match control {
                        LoopControl::Start => "Loop started.",
                        LoopControl::Pause => "Loop paused.",
                        LoopControl::Resume => "Loop resumed.",
                        _ => "Loop stopped.",
                    }
                    .into(),
                ))
            }
            "save_loop" => {
                use crate::loop_library::Source;
                let swarm = own_swarm(self, cx)?;
                let name = str_arg("name");
                if crate::loop_library::slug(&name).is_empty() {
                    return Err("`name` needs letters or digits.".into());
                }
                let source = match str_arg("to").to_ascii_lowercase().as_str() {
                    "" | "mine" | "yours" => Source::Mine,
                    "repo" => Source::Repo,
                    _ => return Err("`to` is mine or repo.".into()),
                };
                let dir = self.loop_dir(source)?;
                let replacing = dir
                    .join(format!("{}.toml", crate::loop_library::slug(&name)))
                    .exists();
                let action = BoardAction::SaveLoop(swarm, source, name, str_arg("description"));
                // Writing into the repo, or over a saved loop, asks first.
                if source == Source::Repo || replacing {
                    self.ask_or_run(id, caller, action, cx)
                } else {
                    self.run_board_action(&action, cx).map(Some)
                }
            }
            "approve_check" => {
                let swarm = own_swarm(self, cx)?;
                let requested = args.get("command").and_then(serde_json::Value::as_str);
                let check = bt::check_to_approve(
                    self.board.read(cx).swarm(swarm).ok_or("No such swarm.")?,
                    requested,
                )?;
                self.ask_or_run(id, caller, BoardAction::ApproveCheck(swarm, check), cx)
            }
            "merge_loop" => {
                let swarm = own_swarm(self, cx)?;
                if crate::loops::merge_plan(self.board.read(cx), swarm, true).is_none() {
                    return Err("No finished winner to merge.".into());
                }
                self.ask_or_run(id, caller, BoardAction::Merge(swarm), cx)
            }
            "remove_worktree" => {
                let board = self.board.read(cx);
                let wt = bt::parse_worktree(board, args.get("worktree"))?;
                let foreign = board.sessions.iter().any(|s| {
                    s.worktree == Some(wt) && !bt::owns_swarm(board, caller, s.swarm, scope)
                });
                if foreign {
                    return Err("Sessions outside your swarm work in that worktree.".into());
                }
                if board
                    .sessions
                    .iter()
                    .any(|s| s.id == caller.session && s.worktree == Some(wt))
                {
                    return Err("You're working in that worktree.".into());
                }
                self.ask_or_run(id, caller, BoardAction::RemoveWorktree(wt), cx)
            }
            "delete_session" => {
                let raw = match args.get("session") {
                    Some(serde_json::Value::Number(n)) => n.to_string(),
                    Some(serde_json::Value::String(s)) => s.clone(),
                    _ => return Err("`session` is required.".into()),
                };
                let t = branch(self, &raw, cx)?;
                if t.session == caller.session {
                    return Err("That's your own session.".into());
                }
                let started = self
                    .board
                    .read(cx)
                    .session_spawned_by(t.session)
                    .is_some_and(|by| by.session == caller.session);
                if scope != crate::settings::AgentTools::Everywhere && !started {
                    return Err("You can only delete helpers you started.".into());
                }
                self.ask_or_run(id, caller, BoardAction::DeleteSession(t.session), cx)
            }
            other => Err(format!("Unknown board tool: {other}")),
        }
    }

    /// A risky action: with approvals on, an approval card on the caller's
    /// branch (answered in `resolve`); headless, just do it.
    fn ask_or_run(
        &mut self,
        id: u64,
        caller: &crate::model::Target,
        action: BoardAction,
        cx: &mut Context<Self>,
    ) -> Result<Option<String>, String> {
        if !cx.global::<Settings>().agent_tool_approvals {
            return self.run_board_action(&action, cx).map(Some);
        }
        if *caller == crate::bridge::OUTSIDE {
            return Err(format!(
                "This needs the human's approval ({}), and outside agents have no branch to ask on. \
                 Ask them to do it in overhead, or to turn off \"Ask before risky agent actions\".",
                action.describe(self.board.read(cx))
            ));
        }
        if self.board_approvals.contains_key(caller) {
            return Err("You already have an action waiting for the human's approval.".into());
        }
        let title = action.describe(self.board.read(cx));
        let choice = |id: &str, label: &str, allows| crate::model::PermissionChoice {
            id: id.into(),
            label: label.into(),
            allows,
            always: false,
        };
        self.board.update(cx, |board, cx| {
            board.apply(crate::model::AgentUpdate::PermissionRequested {
                target: caller.clone(),
                request: crate::model::PermissionRequest {
                    title,
                    options: vec![
                        choice(BOARD_ALLOW, "Allow", true),
                        choice(BOARD_DENY, "Deny", false),
                    ],
                },
            });
            cx.notify();
        });
        self.board_approvals.insert(caller.clone(), (id, action));
        Ok(None)
    }

    fn run_board_action(
        &mut self,
        action: &BoardAction,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        use crate::loops::{LoopChange, LoopControl};
        match action {
            BoardAction::StartLoop(swarm) => {
                self.try_control_loop(*swarm, LoopControl::Start, false, cx)?;
                Ok("Loop started.".into())
            }
            BoardAction::ApproveCheck(swarm, check) => {
                self.board.update(cx, |board, cx| {
                    board.update_loop(*swarm, &LoopChange::Approve(check.clone()));
                    cx.notify();
                });
                // Run it now if the loop is waiting on this command (not
                // another one the human didn't approve).
                let waiting = self
                    .board
                    .read(cx)
                    .swarm(*swarm)
                    .and_then(|s| s.run.as_ref())
                    .and_then(|r| r.awaiting_approval().map(str::to_string));
                if waiting.as_deref() == Some(check.as_str()) {
                    let _ = self.try_control_loop(*swarm, LoopControl::Approve, false, cx);
                }
                Ok(format!("Approved check `{check}`."))
            }
            BoardAction::Merge(swarm) => self.try_merge_winner(*swarm, true, cx),
            BoardAction::RemoveWorktree(wt) => self.try_remove_worktree(*wt, cx),
            BoardAction::DeleteSession(session) => {
                self.delete_session(*session, cx);
                Ok(format!("Deleted session {}.", session.0))
            }
            BoardAction::SaveLoop(swarm, source, name, description) => {
                let path = self.write_saved_loop(*swarm, *source, name, description, cx)?;
                Ok(format!(
                    "Saved \"{name}\" to {}. It's listed by list_loop_templates and in the human's command palette.",
                    path.display()
                ))
            }
        }
    }

    /// Answer a permission card: the app's own (a board action) or the
    /// agent's.
    fn resolve(&mut self, target: crate::model::Target, option: String, cx: &mut Context<Self>) {
        let Some((id, action)) = self.board_approvals.remove(&target) else {
            self.backend.submit(AgentCommand::Resolve {
                target,
                option: Some(option),
            });
            return;
        };
        self.board.update(cx, |board, cx| {
            board.apply(crate::model::AgentUpdate::PermissionResolved { target });
            cx.notify();
        });
        if option == BOARD_ALLOW {
            match self.run_board_action(&action, cx) {
                Ok(text) => self.board_reply(id, text, false),
                Err(e) => self.board_reply(id, e, true),
            }
        } else {
            self.board_reply(id, "The human declined this action.", true);
        }
    }

    /// Answer `wait`s whose branches settled or whose time ran out.
    fn check_board_waits(&mut self, cx: &mut Context<Self>) {
        if self.board_waits.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        let waits = std::mem::take(&mut self.board_waits);
        for w in waits {
            let board = self.board.read(cx);
            let settled = crate::board_tools::settled(board, &w.targets);
            if settled || now >= w.deadline {
                let text = crate::board_tools::wait_report(board, &w.targets, !settled);
                self.board_reply(w.id, text, false);
            } else {
                self.board_waits.push(w);
            }
        }
    }

    fn fork_with_prompt(
        &mut self,
        action: &ForkWithPrompt,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ForkWithPrompt(target, text, attachments) = action;
        if self.refuse_subagent(target, cx) {
            return;
        }
        if let Some(fork) = self.fork_text(target, text, attachments, cx) {
            self.with_canvas(cx, |c, cx| c.focus(fork, cx));
        }
    }

    /// Fork `target` into a new branch that continues with `text`.
    fn fork_text(
        &mut self,
        target: &crate::model::Target,
        text: &str,
        attachments: &[Attachment],
        cx: &mut Context<Self>,
    ) -> Option<crate::model::Target> {
        let shown = Attachment::annotate(text, attachments);
        let fork = self.board.update(cx, |board, cx| {
            let t = board.fork_with_prompt(target, &shown);
            cx.notify();
            t
        })?;
        self.attach_images(&fork, attachments, cx);
        self.backend.submit(AgentCommand::Fork {
            source: self.board.read(cx).fork_source(target),
            parent: target.clone(),
            target: fork.clone(),
            prompt: Some(text.to_string()),
            attachments: attachments.to_vec(),
            cwd: self.cwd_for(target.session, cx),
            defaults: Self::agent_defaults(cx),
        });
        Some(fork)
    }

    fn start_session(&mut self, action: &StartSession, _: &mut Window, cx: &mut Context<Self>) {
        let StartSession(placement, prompt, attachments) = action;
        let defaults = Self::agent_defaults(cx);
        let model = Self::model_label(&defaults);
        let shown = Attachment::annotate(prompt, attachments);
        let trunk = self.board.update(cx, |board, cx| {
            let t = board.create_agent_session(*placement, &shown, &model);
            cx.notify();
            t
        });
        self.attach_images(&trunk, attachments, cx);
        self.backend.submit(AgentCommand::Start {
            target: trunk.clone(),
            prompt: prompt.clone(),
            attachments: attachments.clone(),
            cwd: self.cwd_for(trunk.session, cx),
            defaults,
        });
        self.with_canvas(cx, |c, cx| c.focus(trunk, cx));
    }

    fn explore_alternatives(
        &mut self,
        _: &ExploreAlternatives,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.canvas.read(cx).selected_session() else {
            return;
        };
        if let Some(active) = self.board.read(cx).active_target(id)
            && self.refuse_subagent(&active, cx)
        {
            return;
        }
        let Some((parent, forks)) = self.board.update(cx, |board, cx| {
            let forks = board.fork_alternatives(id, 2);
            cx.notify();
            forks
        }) else {
            return;
        };
        let cwd = self.cwd_for(id, cx);
        let source = self.board.read(cx).fork_source(&parent);
        for target in forks {
            self.backend.submit(AgentCommand::Fork {
                source: source.clone(),
                parent: parent.clone(),
                target,
                prompt: None,
                attachments: Vec::new(),
                cwd: cwd.clone(),
                defaults: Self::agent_defaults(cx),
            });
        }
    }

    /// Branch from just before a user message: split the node on the board,
    /// then fork the agent session at the message's cursor. The original
    /// branch keeps its id through the split, so nothing else needs to know.
    fn branch_at(&mut self, action: &BranchAt, _: &mut Window, cx: &mut Context<Self>) {
        let BranchAt(target, entry, text, attachments) = action;
        if self.refuse_subagent(target, cx) {
            return;
        }
        let shown = Attachment::annotate(text, attachments);
        let Some(split) = self.board.update(cx, |board, cx| {
            let split = board.fork_at(target, *entry, &shown);
            cx.notify();
            split
        }) else {
            return;
        };
        self.attach_images(&split.fork, attachments, cx);
        self.backend.submit(AgentCommand::Fork {
            parent: split.prefix.clone(),
            target: split.fork.clone(),
            source: split
                .source
                .clone()
                .map(|s| (s, Some(split.cursor.clone()))),
            prompt: Some(text.clone()),
            attachments: attachments.clone(),
            cwd: self.cwd_for(target.session, cx),
            defaults: Self::agent_defaults(cx),
        });
        let fork = split.fork;
        self.with_canvas(cx, |c, cx| c.focus(fork, cx));
    }

    /// Answer the selected branch's request with the first option matching
    /// `allow`, preferring one-time over "always".
    /// Finish `target`'s pending form: send the collected answers, skip, or
    /// cancel. A link (URL-mode) form is opened in the browser on submit.
    fn respond_to_form(&mut self, target: &Target, decision: FormDecision, cx: &mut Context<Self>) {
        let Some(form) = self
            .board
            .read(cx)
            .node(target)
            .and_then(|n| n.question.clone())
        else {
            return;
        };
        let response = match decision {
            FormDecision::Submit => {
                if let Some(url) = &form.url {
                    cx.open_url(url);
                }
                FormResponse::Accept(form.answers)
            }
            FormDecision::Skip => FormResponse::Decline,
            FormDecision::Cancel => FormResponse::Cancel,
        };
        // A loop's Human step asked this, not the agent.
        if let Some(swarm) = crate::loops::asked_by_loop(self.board.read(cx), target) {
            self.answer_loop(swarm, target, response, cx);
            return;
        }
        self.backend.submit(AgentCommand::Answer {
            target: target.clone(),
            response,
        });
    }

    /// Your answer to a loop's Human step moves the run on.
    fn answer_loop(
        &mut self,
        swarm: SwarmId,
        target: &Target,
        response: FormResponse,
        cx: &mut Context<Self>,
    ) {
        let defaults = Self::agent_defaults(cx);
        let label = Self::model_label(&defaults);
        let make_worktree = self.worktree_maker();
        let env = crate::loops::LoopEnv {
            defaults: &defaults,
            model_label: &label,
            now: Self::now_unix(),
            cwd_for: &cwd_for,
            make_worktree: &make_worktree,
        };
        let before = Self::unfinished_swarms(self.board.read(cx));
        let result = self.board.update(cx, |board, cx| {
            let result = crate::loops::human_done_at(board, swarm, target, response, &env);
            cx.notify();
            result
        });
        match result {
            Ok(effects) => self.apply_loop_effects(effects, cx),
            Err(e) => self.flash(e, cx),
        }
        self.after_runs_finish(before, cx);
    }

    fn pick_answer(&mut self, action: &PickAnswer, _: &mut Window, cx: &mut Context<Self>) {
        let PickAnswer(target, key, value) = action;
        let complete = self.board.update(cx, |board, cx| {
            let complete = board.pick_answer(target, key, value);
            cx.notify();
            complete
        });
        if complete {
            self.respond_to_form(target, FormDecision::Submit, cx);
        }
    }

    fn answer_with_text(
        &mut self,
        action: &AnswerWithText,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let AnswerWithText(target, text) = action;
        let typed = self.board.update(cx, |board, cx| {
            let typed = board.type_answer(target, text);
            cx.notify();
            typed
        });
        match typed {
            Ok(crate::model::Typed::Ready) => {
                self.respond_to_form(target, FormDecision::Submit, cx)
            }
            Ok(crate::model::Typed::Next { label }) => {
                self.flash(format!("Got it. Next: {label}"), cx)
            }
            Err(e) => self.flash(e, cx),
        }
    }

    fn answer_selected(&mut self, allow: bool, cx: &mut Context<Self>) {
        let Some(target) = self.canvas.read(cx).selected().cloned() else {
            return;
        };
        // ⌘Y / ⌘⇧Y on a question submits / skips it.
        if self
            .board
            .read(cx)
            .node(&target)
            .is_some_and(|n| n.question.is_some())
        {
            let decision = if allow {
                FormDecision::Submit
            } else {
                FormDecision::Skip
            };
            self.respond_to_form(&target, decision, cx);
            return;
        }
        let option = self.board.read(cx).node(&target).and_then(|n| {
            let request = n.permission.as_ref()?;
            request
                .options
                .iter()
                .filter(|o| o.allows == allow)
                .min_by_key(|o| o.always)
                .map(|o| o.id.clone())
        });
        if let Some(option) = option {
            self.resolve(target, option, cx);
        }
    }

    /// Read the set-aside files again: sessions that read now (fixed by
    /// hand) come back on the board; say what happened.
    fn retry_set_aside(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.persistence.as_ref().map(|p| p.path.clone()) else {
            return;
        };
        let (sessions, still) = crate::persist::reread_set_aside(&path);
        let restored = self
            .board
            .update(cx, |board, cx| {
                let ids = board.restore_sessions(sessions);
                if !ids.is_empty() {
                    cx.notify();
                }
                ids
            })
            .len();
        // Their set-aside files are gone already: on disk again now, not at
        // the next timed save.
        if restored > 0 {
            self.board_dirty = true;
            self.save_if_dirty(cx);
        }
        let message = match (restored, still) {
            (0, 0) => "Nothing left to read".to_string(),
            (0, n) => format!("Still can't read {}", crate::model::plural(n, "file")),
            (r, 0) => format!("Restored {}", crate::model::plural(r, "session")),
            (r, n) => format!(
                "Restored {}; still can't read {}",
                crate::model::plural(r, "session"),
                crate::model::plural(n, "file")
            ),
        };
        self.flash(message, cx);
    }

    /// Allow every waiting permission request (the palette asks first).
    /// Questions are left for the human: they need answers, not a yes.
    fn allow_all_requests(&mut self, cx: &mut Context<Self>) {
        let board = self.board.read(cx);
        let allow: Vec<(Target, String)> = board
            .waiting_targets()
            .into_iter()
            .filter_map(|t| {
                let node = board.node(&t)?;
                if node.question.is_some() {
                    return None;
                }
                let option = node
                    .permission
                    .as_ref()?
                    .options
                    .iter()
                    .filter(|o| o.allows)
                    .min_by_key(|o| o.always)?
                    .id
                    .clone();
                Some((t, option))
            })
            .collect();
        let n = allow.len();
        for (target, option) in allow {
            self.resolve(target, option, cx);
        }
        if n > 0 {
            self.flash(
                format!("Allowed {}", crate::model::plural(n, "request")),
                cx,
            );
        }
    }

    fn interrupt_selected(
        &mut self,
        _: &InterruptSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = self.canvas.read(cx).selected().cloned() {
            // A board action waiting on its card goes with the turn.
            if self.board_approvals.contains_key(&target) {
                self.resolve(target.clone(), BOARD_DENY.into(), cx);
            }
            // So do messages queued for it (the agent drops them on cancel).
            self.board.update(cx, |board, cx| {
                if board.drop_queued(&target) > 0 {
                    cx.notify();
                }
            });
            self.backend.submit(AgentCommand::Interrupt { target });
        }
    }

    fn choose_selected(
        &mut self,
        _: &ChooseSelectedBranch,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.canvas.read(cx).selected().cloned() else {
            return;
        };
        let stopped = self.board.update(cx, |board, cx| {
            let stopped = board.choose_branch(&target);
            cx.notify();
            stopped
        });
        for target in stopped {
            self.backend.submit(AgentCommand::Cancel { target });
        }
    }

    fn next_needs_input(
        &mut self,
        _: &NextNeedsInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let waiting = self.board.read(cx).waiting_targets();
        if waiting.is_empty() {
            return;
        }
        // Cycle: the one after the current selection, wrapping around.
        let current = self.canvas.read(cx).selected();
        let next = current
            .and_then(|t| waiting.iter().position(|w| w == t))
            .map_or(0, |i| (i + 1) % waiting.len());
        let target = waiting[next].clone();
        self.with_canvas(cx, |c, cx| c.focus(target, cx));
        self.compose(ComposerMode::Reply, window, cx);
    }

    /// The next waiting branch in one swarm (the top bar's per-swarm counts).
    fn next_needs_input_in(
        &mut self,
        action: &crate::commands::NextNeedsInputIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let board = self.board.read(cx);
        let waiting: Vec<Target> = board
            .waiting_targets()
            .into_iter()
            .filter(|t| board.session(t.session).and_then(|s| s.swarm) == action.0)
            .collect();
        if waiting.is_empty() {
            return;
        }
        let current = self.canvas.read(cx).selected();
        let next = current
            .and_then(|t| waiting.iter().position(|w| w == t))
            .map_or(0, |i| (i + 1) % waiting.len());
        let target = waiting[next].clone();
        self.with_canvas(cx, |c, cx| c.focus(target, cx));
        self.compose(ComposerMode::Reply, window, cx);
    }

    // --- session actions ---------------------------------------------------

    fn new_terminal(
        &mut self,
        _: &NewTerminalSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placement = self.default_placement(cx);
        let id = self.board.update(cx, |board, cx| {
            let id = board.create_terminal_session(placement, crate::terminal::shell_name());
            cx.notify();
            id
        });
        self.start_terminal(id, cx);
        self.with_canvas(cx, |c, cx| c.focus_session(id, cx));
        self.focus_terminal(id, window, cx);
    }

    fn delete_selected(
        &mut self,
        _: &DeleteSelectedSession,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.canvas.read(cx).selected_session() else {
            return;
        };
        self.delete_session(id, cx);
    }

    /// Delete a session, undoably: it leaves the board now, but its agent
    /// (or shell) is only stopped once [`UNDO_FOR`] passes without ⌘Z.
    fn delete_session(&mut self, id: SessionId, cx: &mut Context<Self>) {
        // One undo at a time: an earlier delete becomes final.
        if let Some(earlier) = self.recently_deleted.take() {
            self.finish_delete(earlier.session.id, cx);
        }
        let index = self.board.read(cx).sessions.iter().position(|s| s.id == id);
        let removed = self.board.update(cx, |board, cx| {
            let session = board.remove_session(id)?;
            cx.emit(BoardEvent::SessionRemoved(Box::new(session.clone())));
            cx.notify();
            Some(session)
        });
        let (Some(session), Some(index)) = (removed, index) else {
            return;
        };
        let at = std::time::Instant::now();
        self.recently_deleted = Some(Deleted { session, index, at });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_FOR).await;
            let _ = this.update(cx, |this, cx| {
                // Still the same delete, not undone: make it final.
                if this.recently_deleted.as_ref().is_some_and(|d| d.at == at) {
                    let d = this.recently_deleted.take().unwrap();
                    this.finish_delete(d.session.id, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Stop a deleted session's agent or shell for good.
    fn finish_delete(&mut self, id: SessionId, cx: &mut Context<Self>) {
        self.backend.submit(AgentCommand::Close { session: id });
        self.terminals.update(cx, |t, cx| t.close(id, cx));
    }

    /// ⌘Z: bring the last deleted session back, while it can be.
    fn undo_delete(&mut self, cx: &mut Context<Self>) {
        // Planning: ⌘Z takes back plan edits.
        if self.step_plan_history(false, cx) {
            return;
        }
        // The newer of the last delete and the last move or pin.
        let moved_at = self.board.read(cx).last_arrangement_at();
        let deleted_at = self.recently_deleted.as_ref().map(|d| d.at);
        if moved_at.is_some() && (deleted_at.is_none() || moved_at > deleted_at) {
            self.board.update(cx, |board, cx| {
                board.undo_arrangement();
                cx.notify();
            });
            self.flash("Undid the last move", cx);
            return;
        }
        let Some(d) = self.recently_deleted.take() else {
            self.flash("Nothing to undo", cx);
            return;
        };
        let (id, title) = (d.session.id, d.session.title.clone());
        self.board.update(cx, |board, cx| {
            board.restore_session(d.index, d.session);
            cx.notify();
        });
        self.with_canvas(cx, |c, cx| {
            c.restored(id, cx);
            c.focus_session(id, cx);
        });
        self.flash(format!("Restored “{title}”"), cx);
    }

    fn move_to_swarm(
        &mut self,
        action: &MoveSelectedToSwarm,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.canvas.read(cx).selected_session() else {
            return;
        };
        self.board.update(cx, |board, cx| {
            board.remember_arrangement();
            if board.reswarm(id, action.0) {
                cx.notify();
            } else {
                board.forget_arrangement();
            }
        });
    }

    fn move_session_by_key(&mut self, later: bool, cx: &mut Context<Self>) {
        let moved = self
            .canvas
            .update(cx, |c, cx| c.move_selected_session(later, cx));
        if !moved {
            self.flash(
                if later {
                    "Already last in its group"
                } else {
                    "Already first in its group"
                },
                cx,
            );
        }
    }

    fn move_to_new_swarm(
        &mut self,
        _: &MoveSelectedToNewSwarm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.canvas.read(cx).selected_session().is_none() {
            return;
        }
        let swarm = self.board.update(cx, |board, _| {
            let n = board.swarms.len() + 1;
            board.create_swarm(format!("swarm-{n}"))
        });
        self.move_to_swarm(&MoveSelectedToSwarm(Some(swarm)), window, cx);
    }

    fn new_swarm(&mut self, _: &NewSwarm, window: &mut Window, cx: &mut Context<Self>) {
        let swarm = self.board.update(cx, |board, cx| {
            let n = board.swarms.len() + 1;
            let id = board.create_swarm(format!("swarm-{n}"));
            cx.notify();
            id
        });
        self.with_canvas(cx, |c, cx| c.focus_swarm(swarm, cx));
        self.compose(
            ComposerMode::LoopText(swarm, crate::loops::TextField::Goal),
            window,
            cx,
        );
    }

    /// The guided setup's answers: a swarm with that loop, then its goal
    /// (and the check command, when that's how it knows it's done).
    /// Where saved loops from `source` go (`Err`: nowhere, e.g. the repo in
    /// the demo).
    fn loop_dir(&self, source: crate::loop_library::Source) -> Result<std::path::PathBuf, String> {
        use crate::loop_library::{Source, mine_dir, repo_dir};
        match source {
            Source::Mine => crate::persist::data_dir()
                .map(|d| mine_dir(&d))
                .ok_or("No data folder to save loops in.".into()),
            Source::Repo => self
                .persistence
                .as_ref()
                .map(|p| repo_dir(&p.repo))
                .ok_or("The demo board has no repo to save loops in.".into()),
            Source::BuiltIn => Err("Built-in loops can't be changed.".into()),
        }
    }

    /// Save `swarm`'s loop to `source` and refresh the inspector's list.
    fn write_saved_loop(
        &mut self,
        swarm: SwarmId,
        source: crate::loop_library::Source,
        name: &str,
        description: &str,
        cx: &mut Context<Self>,
    ) -> Result<std::path::PathBuf, String> {
        let plan = self
            .board
            .read(cx)
            .swarm(swarm)
            .map(|s| s.plan.clone())
            .ok_or("No such swarm.")?;
        let path = crate::loop_library::save(&self.loop_dir(source)?, name, description, &plan)?;
        self.refresh_saved_loops(cx);
        Ok(path)
    }

    /// Re-read the saved loops the planning inspector lists.
    fn refresh_saved_loops(&mut self, cx: &mut Context<Self>) {
        self.saved_loops = self.loop_library().0;
        cx.notify();
    }

    /// Where file dialogs for loops start: the repo, else home.
    fn loop_file_dir(&self) -> std::path::PathBuf {
        self.persistence
            .as_ref()
            .map(|p| p.repo.clone())
            .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
            .unwrap_or_else(std::env::temp_dir)
    }

    /// Write a swarm's loop to a TOML file the person picks.
    fn export_loop_file(&mut self, swarm: SwarmId, cx: &mut Context<Self>) {
        let Some(s) = self.board.read(cx).swarm(swarm) else {
            return;
        };
        let text = match crate::loop_library::to_toml(&s.name, "", &s.plan) {
            Ok(text) => text,
            Err(e) => return self.flash(e, cx),
        };
        let file = format!("{}.toml", crate::loop_library::slug(&s.name));
        let picked = cx.prompt_for_new_path(&self.loop_file_dir(), Some(&file));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let message = match std::fs::write(&path, text) {
                Ok(()) => format!("Exported the loop to {}", path.display()),
                Err(e) => format!("Couldn't write {}: {e}", path.display()),
            };
            let _ = this.update(cx, |this, cx| this.flash(message, cx));
        })
        .detach();
    }

    /// Replace a swarm's loop with a TOML file the person picks.
    fn import_loop_file(&mut self, swarm: SwarmId, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use this loop".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let loaded = std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|text| crate::loop_library::from_toml(&text, &stem));
            let _ = this.update_in(cx, |this, window, cx| match loaded {
                Ok(saved) => this.replace_loop(
                    swarm,
                    &saved.name,
                    crate::loops::LoopChange::Plan(Box::new(saved.plan)),
                    window,
                    cx,
                ),
                Err(e) => this.flash(format!("{} isn't a loop: {e}", path.display()), cx),
            });
        })
        .detach();
    }

    fn save_loop(&mut self, a: &crate::commands::SaveLoop, cx: &mut Context<Self>) {
        let crate::commands::SaveLoop(swarm, source, name) = a;
        let name = name.trim();
        if name.is_empty() {
            self.flash("Give the loop a name to save it.", cx);
            return;
        }
        let result = self.write_saved_loop(*swarm, *source, name, "", cx);
        match result {
            Ok(path) => self.flash(
                format!(
                    "Saved loop “{name}” {} ({})",
                    match source {
                        crate::loop_library::Source::Repo => "to .overhead/loops/",
                        _ => "to your saved loops",
                    },
                    path.file_name().unwrap_or_default().to_string_lossy()
                ),
                cx,
            ),
            Err(e) => self.flash(format!("Couldn't save the loop: {e}"), cx),
        }
    }

    /// The saved loop `name` from `source` as a change to a swarm's loop:
    /// built-ins keep the swarm's prompts and settings, saved loops replace
    /// the whole loop.
    fn saved_loop_change(
        &self,
        source: crate::loop_library::Source,
        name: &str,
    ) -> Result<(String, crate::loops::LoopChange), String> {
        let (library, _) = self.loop_library();
        let entry = crate::loop_library::find(&library, name, Some(source))
            .ok_or(format!("The saved loop “{name}” is gone."))?;
        let change = match entry.source {
            crate::loop_library::Source::BuiltIn => {
                crate::loops::LoopChange::Template(entry.plan.template)
            }
            _ => crate::loops::LoopChange::Plan(Box::new(entry.plan.clone())),
        };
        Ok((entry.name.clone(), change))
    }

    fn new_swarm_from_loop(
        &mut self,
        a: &crate::commands::NewSwarmFromLoop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, change) = match self.saved_loop_change(a.0, &a.1) {
            Ok(found) => found,
            Err(e) => return self.flash(e, cx),
        };
        let swarm = self.board.update(cx, |board, cx| {
            let taken = |n: &str| board.swarms.iter().any(|s| s.name == n);
            let mut swarm_name = name.clone();
            let mut k = 2;
            while taken(&swarm_name) {
                swarm_name = format!("{name} {k}");
                k += 1;
            }
            let id = board.create_swarm(swarm_name);
            board.update_loop(id, &change);
            cx.notify();
            id
        });
        self.with_canvas(cx, |c, cx| c.focus_swarm(swarm, cx));
        self.composer.update(cx, |c, cx| {
            c.set_mode(
                ComposerMode::LoopText(swarm, crate::loops::TextField::Goal),
                window,
                cx,
            );
        });
    }

    /// Replace a swarm's loop (not while it runs) and say how it went.
    fn replace_loop(
        &mut self,
        swarm: SwarmId,
        name: &str,
        change: crate::loops::LoopChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let running = self
            .board
            .read(cx)
            .swarm(swarm)
            .and_then(|s| s.run.as_ref())
            .is_some_and(|r| !matches!(r.state, crate::loops::RunState::Finished(_)));
        if running {
            return self.flash("Stop the loop before replacing it.", cx);
        }
        let name = name.to_string();
        self.confirm_replace(swarm, window, cx, move |this, cx| {
            this.install_loop(swarm, &name, change, cx)
        });
    }

    /// Put `change` (a whole plan) in place, and say how it went.
    fn install_loop(
        &mut self,
        swarm: SwarmId,
        name: &str,
        change: crate::loops::LoopChange,
        cx: &mut Context<Self>,
    ) {
        self.change_plan(swarm, &change, cx);
        let problems = self
            .board
            .read(cx)
            .swarm(swarm)
            .map(|s| s.plan.problems())
            .unwrap_or_default();
        self.flash(
            match problems.first() {
                None => format!("Now running “{name}”."),
                Some(p) => format!("Now running “{name}”, but it can't start yet: {p}"),
            },
            cx,
        );
    }

    fn use_loop(
        &mut self,
        a: &crate::commands::UseLoop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.saved_loop_change(a.1, &a.2) {
            Ok((name, change)) => self.replace_loop(a.0, &name, change, window, cx),
            Err(e) => self.flash(e, cx),
        }
    }

    fn copy_loop(&mut self, a: &crate::commands::CopyLoop, cx: &mut Context<Self>) {
        let Some(s) = self.board.read(cx).swarm(a.0) else {
            return;
        };
        match crate::loop_library::to_toml(&s.name, "", &s.plan) {
            Ok(text) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                self.flash("Copied the loop as TOML.", cx);
            }
            Err(e) => self.flash(e, cx),
        }
    }

    fn paste_loop(
        &mut self,
        a: &crate::commands::PasteLoop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else {
            return self.flash("The clipboard has no text.", cx);
        };
        match crate::loop_library::from_toml(&text, "pasted loop") {
            Ok(saved) => self.replace_loop(
                a.0,
                &saved.name,
                crate::loops::LoopChange::Plan(Box::new(saved.plan)),
                window,
                cx,
            ),
            Err(e) => self.flash(format!("The clipboard isn't a loop: {e}"), cx),
        }
    }

    fn set_up_loop(&mut self, a: &SetUpLoop, window: &mut Window, cx: &mut Context<Self>) {
        let recipe = a.0;
        let swarm = self.board.update(cx, |board, cx| {
            let n = board.swarms.len() + 1;
            let id = board.create_swarm(format!("swarm-{n}"));
            for change in recipe.changes() {
                board.update_loop(id, &change);
            }
            cx.notify();
            id
        });
        self.with_canvas(cx, |c, cx| c.focus_swarm(swarm, cx));
        let then = (recipe.done == crate::loops::DoneWhen::Check).then_some(
            ComposerMode::LoopText(swarm, crate::loops::TextField::Check),
        );
        self.composer.update(cx, |c, cx| {
            c.set_mode(
                ComposerMode::LoopText(swarm, crate::loops::TextField::Goal),
                window,
                cx,
            );
            c.then(then);
        });
    }

    // --- rendering ---------------------------------------------------------

    /// Breathing rings over branches that need input, painted above the
    /// (cached) canvas.
    fn render_pulse_rings(&self, cx: &App) -> impl IntoElement {
        let rings = self.canvas.read(cx).pulse_rings();
        // Breathe while pulsing, then rest as a steady ring.
        let phase = if std::time::Instant::now() < self.pulse_until {
            0.5 + 0.5 * (self.started.elapsed().as_secs_f32() * 4.0).sin()
        } else {
            0.6
        };
        gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                // Rings around boxes taller than the view must not paint over
                // the status bar and composer.
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    for ring in rings.borrow().iter() {
                        let grow = 2.0 + 3.0 * phase;
                        let r = ring.rect;
                        window.paint_quad(gpui::quad(
                            gpui::Bounds::new(
                                bounds.origin + gpui::point(px(r.x - grow), px(r.y - grow)),
                                gpui::size(px(r.w + 2.0 * grow), px(r.h + 2.0 * grow)),
                            ),
                            px(ring.radius + grow),
                            gpui::transparent_black(),
                            px(2.),
                            ring.color.opacity(0.15 + 0.6 * (1.0 - phase)),
                            Default::default(),
                        ));
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// An empty board: three ways to start, each saying what will appear.
    fn render_first_run(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let board = self.board.read(cx);
        if !board.sessions.is_empty() || !board.swarms.is_empty() {
            return None;
        }
        let theme = cx.global::<Theme>().clone();
        let composing = self.composer.read(cx).is_new_session();
        let option = |id: &'static str,
                      title: &'static str,
                      what: &'static str,
                      action: Box<dyn gpui::Action>| {
            let keys = crate::tooltip::shortcut(window, action.as_ref());
            div()
                .id(id)
                .flex()
                .items_start()
                .gap_3()
                .px_3()
                .py_2()
                .rounded_lg()
                .cursor_pointer()
                .hover(|d| d.bg(theme.surface_raised))
                .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().text_sm().text_color(theme.text).child(title))
                        .child(div().text_xs().text_color(theme.text_muted).child(what)),
                )
                .children(keys.map(|k| {
                    div()
                        .flex_none()
                        .pt(px(1.))
                        .text_xs()
                        .text_color(theme.text_faint)
                        .child(k)
                }))
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(460.))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_4()
                        .rounded_xl()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface)
                        .font_family(crate::text::UI_FONT)
                        .child(
                            div()
                                .px_3()
                                .text_base()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child("Nothing on the canvas yet"),
                        )
                        .child(
                            div()
                                .px_3()
                                .pb_2()
                                .text_sm()
                                .text_color(theme.text_muted)
                                .child(
                                    "Each agent conversation becomes a tree of branches \
                                     you can fork, compare, and pick a winner from.",
                                ),
                        )
                        // ⌘N (or "Ask an agent"): the bar below is where to
                        // type now, so say that instead of offering it again.
                        .when(composing, |d| {
                            d.child(
                                div()
                                    .mx_3()
                                    .px_3()
                                    .py_2()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(theme.accent.opacity(0.5))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(theme.text)
                                            .child("↓ Type what you want in the bar below, then ↵"),
                                    )
                                    .child(div().text_xs().text_color(theme.text_muted).child(
                                        "The conversation appears here as a box.",
                                    )),
                            )
                        })
                        .when(!composing, |d| {
                            d.child(option(
                                "first-agent",
                                "Ask an agent",
                                "Type what you want; the conversation appears as a box here.",
                                Box::new(ComposeNewSession),
                            ))
                            .child(option(
                                "first-loop",
                                "Set up a loop (guided)",
                                "Three questions pick a loop that works toward a goal, with limits.",
                                Box::new(SetUpLoopGuided),
                            ))
                            .child(option(
                                "first-terminal",
                                "Open a terminal",
                                "A real shell in this repository, on the canvas.",
                                Box::new(NewTerminalSession),
                            ))
                        })
                        .child(self.first_run_permissions(cx)),
                )
                .into_any_element(),
        )
    }

    /// The first-run panel's permissions row: what agents may do without
    /// asking is a choice to make before the first one runs, not a setting
    /// to discover later.
    fn first_run_permissions(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        use crate::settings::{AgentMode, SettingChange, chip};
        let theme = cx.global::<Theme>().clone();
        let current = cx.global::<Settings>().agent_mode;
        div()
            .mt_2()
            .mx_3()
            .pt_3()
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.text)
                    .child("Before an agent acts"),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(AgentMode::ALL.into_iter().map(|mode| {
                        chip(
                            SharedString::from(format!("first-mode-{}", mode.acp_id())),
                            mode.label(),
                            mode == current,
                            &theme,
                            move |_, window, cx| {
                                window.dispatch_action(
                                    Box::new(crate::commands::UpdateSetting(
                                        SettingChange::AgentMode(mode),
                                    )),
                                    cx,
                                )
                            },
                        )
                    })),
            )
            .child(div().text_xs().text_color(theme.text_muted).child(format!(
                "{} Change it any time in Settings \u{2192} Agents.",
                current.what()
            )))
            .into_any_element()
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let settings = cx.global::<Settings>();
        let board = self.board.read(cx);
        let live: usize = board
            .sessions
            .iter()
            .map(|s| match &s.body {
                SessionBody::Agent(a) => a.root.count_live(),
                SessionBody::Terminal(_) => usize::from(s.status.is_live()),
            })
            .sum();
        let waiting = board.waiting_targets().len();
        // "585 need input" isn't actionable: on a big board, say where.
        let by_swarm = if waiting >= 20 {
            board.waiting_by_swarm()
        } else {
            Vec::new()
        };
        let by_swarm = if by_swarm.len() > 1 {
            by_swarm
        } else {
            Vec::new()
        };
        let zoom = self.canvas.read(cx).zoom();
        // Unbound in Settings: no keys shown (gpui would show the action's
        // name).
        let palette_keys = crate::keymap::keys(cx, &ToggleCommandPalette)
            .map(|k| format!("{k}  "))
            .unwrap_or_default();
        let next_keys = crate::keymap::keys(cx, &NextNeedsInput)
            .map(|k| format!("  {k}"))
            .unwrap_or_default();
        let undo_keys = crate::keymap::keys(cx, &crate::commands::UndoDelete);

        let pill = |id: &'static str, label: String, tip: &'static str, action: Box<dyn Action>| {
            div()
                .id(id)
                .px_2()
                .py(px(2.))
                .rounded_md()
                // A hairline at rest: these are controls, unlike the counts
                // and labels beside them ("Grouped by …" read as plain text).
                .border_1()
                .border_color(theme.border)
                .text_color(theme.text_muted)
                .cursor_pointer()
                .hover(|d| {
                    d.bg(theme.surface_raised)
                        .border_color(theme.border_strong)
                        .text_color(theme.text)
                })
                .tooltip(crate::tooltip::tip_with_keys(tip, action.boxed_clone()))
                .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
                .child(label)
        };

        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(32.))
            .px_3()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .text_xs()
            .child(match self.persistence.as_ref() {
                // The repository's name (its folder), the full path on hover.
                Some(p) => div()
                    .id("repo-name")
                    .text_color(theme.text)
                    .tooltip(crate::tooltip::tip(p.repo.display().to_string()))
                    .child(repo_name(&p.repo).unwrap_or_else(|| "overhead".into()))
                    .into_any_element(),
                None => div()
                    .text_color(theme.text)
                    .child("overhead")
                    .into_any_element(),
            })
            .child(div().text_color(theme.text_faint).child(format!(
                "{} · {live} live",
                crate::model::plural(board.sessions.len(), "session")
            )))
            // What the board's agents have cost (everything on it, saved
            // with it), by swarm on hover. Not when it's a list-price guess
            // for a local model.
            .children(board_spend(board).map(|(total, by_swarm)| {
                let lines: Vec<String> = by_swarm
                    .iter()
                    .map(|(swarm, cost)| {
                        let name = swarm
                            .and_then(|id| board.swarm(id))
                            .map_or(crate::grouping::OUTSIDE_SWARMS.to_string(), |s| {
                                s.name.clone()
                            });
                        format!("{name}: ${cost:.2}")
                    })
                    .collect();
                div()
                    .id("spend")
                    .text_color(theme.text_faint)
                    .tooltip(crate::tooltip::tip(format!(
                        "Spent by this board's agents\n{}",
                        lines.join("\n")
                    )))
                    .child(format!("${total:.2}"))
            }))
            .when(waiting > 0, |d| {
                let color = theme.status(crate::model::Status::Waiting);
                d.child(
                    pill(
                        "needs-input",
                        format!("● {waiting} need input{next_keys}"),
                        "Jump to the next branch waiting on you",
                        Box::new(NextNeedsInput),
                    )
                    .text_color(color),
                )
            })
            // A big board: which swarms they're in (the busiest three; each
            // jumps to its next one).
            .children(by_swarm.iter().take(3).enumerate().map(|(i, (swarm, n))| {
                let name = swarm
                    .and_then(|id| board.swarm(id))
                    .map_or(crate::grouping::OUTSIDE_SWARMS.to_string(), |s| {
                        s.name.clone()
                    });
                let short: String = if name.chars().count() > 18 {
                    format!("{}…", name.chars().take(17).collect::<String>())
                } else {
                    name.clone()
                };
                pill(
                    ["needs-in-0", "needs-in-1", "needs-in-2"][i],
                    format!("{short} {n}"),
                    "Jump to the next branch waiting on you in this swarm",
                    Box::new(crate::commands::NextNeedsInputIn(*swarm)),
                )
                .text_color(theme.status(crate::model::Status::Waiting).opacity(0.8))
            }))
            .when(by_swarm.len() > 3, |d| {
                d.child(
                    div()
                        .text_color(theme.text_faint)
                        .child(format!("+{} more swarms", by_swarm.len() - 3)),
                )
            })
            // The label filter, and a way out of it.
            .children(self.canvas.read(cx).label_filter().map(|label| {
                pill(
                    "label-filter",
                    format!("Showing “{label}” ✕"),
                    "Show everything again",
                    Box::new(crate::commands::FilterByLabel(None)),
                )
                .text_color(theme.text)
            }))
            // A delete that can still be undone.
            .children(self.recently_deleted.as_ref().map(|d| {
                pill(
                    "undo-delete",
                    match &undo_keys {
                        Some(k) => format!("Deleted “{}” · Undo {k}", d.session.title),
                        None => format!("Deleted “{}” · Undo", d.session.title),
                    },
                    "Bring it back (its agent keeps running until this goes)",
                    Box::new(crate::commands::UndoDelete),
                )
                .text_color(theme.text)
            }))
            .child(div().flex_1())
            .children(
                self.flash
                    .as_ref()
                    .filter(|(_, at, long)| at.elapsed() < *long)
                    .map(|(message, _, _)| {
                        // Long ones (a file name) cut short in a narrow
                        // window; the whole line is on hover.
                        div()
                            .id("flash")
                            .min_w_0()
                            .flex_shrink()
                            .truncate()
                            // Neutral: amber is for agents waiting on you.
                            .text_color(theme.text_muted)
                            .tooltip(crate::tooltip::tip(message.to_string()))
                            .child(message.clone())
                    }),
            )
            .children(
                self.persistence
                    .as_ref()
                    .and_then(|p| p.read_only)
                    .map(|pid| {
                        let who = pid.map_or("another overhead".to_string(), |pid| {
                            format!("another overhead (pid {pid})")
                        });
                        div()
                            .text_color(theme.status(crate::model::Status::Blocked))
                            .child(format!(
                                "Read-only: this board is open in {who}; changes won't be saved"
                            ))
                    }),
            )
            .child(match self.backend.status() {
                BackendStatus::Starting => div()
                    .text_color(theme.text_faint)
                    .child("agent starting…")
                    .into_any_element(),
                // The demo says what it is: scripted, and not saved.
                BackendStatus::Ready { .. } if self.persistence.is_none() => div()
                    .id("agent")
                    .tooltip(crate::tooltip::tip(
                        "A scripted demo board: no real agents run and nothing is saved. \
                         Open a repository to work for real.",
                    ))
                    .text_color(theme.text_faint)
                    .child("Demo · not saved")
                    .into_any_element(),
                BackendStatus::Ready { name } => match crate::settings::available_update(cx) {
                    // A newer adapter: a quiet link beside the name, not a
                    // sentence across the bar.
                    Some((current, latest, how)) => div()
                        .id("agent")
                        .flex()
                        .gap(px(6.))
                        .cursor_pointer()
                        .tooltip(crate::tooltip::tip(format!(
                            "Claude adapter {latest} is out (you have {current}). \
                             Click for Settings → Agents → {how}."
                        )))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(crate::commands::OpenAgentSettings), cx)
                        })
                        .child(div().text_color(theme.text_faint).child(
                            match crate::backend::model_server() {
                                Some(host) => format!("Agent: {name} via {host}"),
                                None => format!("Agent: {name}"),
                            },
                        ))
                        .child(div().text_color(theme.accent).child("update"))
                        .into_any_element(),
                    // Which agent, and the model server when it isn't
                    // Anthropic's (Ollama, say): click to change either.
                    None => {
                        let server = crate::backend::model_server();
                        let tip = match &server {
                            Some(host) => format!(
                                "The agent new sessions run, using the model server at {host} \
                                 (ANTHROPIC_BASE_URL). Click to change the agent or model."
                            ),
                            None => "The agent new sessions run: the Claude adapter or any ACP \
                                     agent. Click to change the agent or model."
                                .to_string(),
                        };
                        div()
                            .id("agent")
                            .cursor_pointer()
                            .tooltip(crate::tooltip::tip(tip))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(
                                    Box::new(crate::commands::OpenAgentSettings),
                                    cx,
                                )
                            })
                            .text_color(theme.text_faint)
                            .child(match server {
                                Some(host) => format!("Agent: {name} via {host}"),
                                None => format!("Agent: {name}"),
                            })
                            .into_any_element()
                    }
                },
                BackendStatus::Failed(e) => div()
                    .max_w(px(420.))
                    .truncate()
                    .text_color(theme.status(crate::model::Status::Failed))
                    .child(e)
                    .into_any_element(),
            })
            // Click for the next grouping (as ⌘K → "Next grouping").
            .child(pill(
                "grouping",
                format!(
                    "Grouped by {}",
                    settings
                        .grouping_label()
                        .to_lowercase()
                        .replace(" → ", " › ")
                ),
                "How sessions are grouped on the canvas. Click for the next grouping \
                 (Settings → General)",
                Box::new(crate::commands::UpdateSetting(
                    crate::settings::SettingChange::Grouping(settings.grouping + 1),
                )),
            ))
            .child(pill(
                "zoom",
                format!("{:.0}%", zoom * 100.0),
                "Zoom to fit everything",
                Box::new(ZoomToFit),
            ))
            .child(pill(
                "palette",
                format!("{palette_keys}Commands"),
                "Run a command, find a branch or change a setting",
                Box::new(ToggleCommandPalette),
            ))
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let overlay = match &self.overlay {
            Some(Overlay::Palette(view, _)) => Some(view.clone().into_any_element()),
            Some(Overlay::Help(view, _)) => Some(view.clone().into_any_element()),
            None => None,
        };

        div()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::toggle_help))
            // Any key skips the opening animation.
            .capture_key_down(cx.listener(|this, _: &gpui::KeyDownEvent, _, cx| {
                this.canvas.update(cx, |c, cx| c.skip_intro(cx));
            }))
            .on_action(cx.listener(Self::toggle_palette))
            .on_action(cx.listener(Self::set_up_loop_guided))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                this.with_canvas(cx, |c, cx| c.zoom_by(ZOOM_STEP, cx))
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                this.with_canvas(cx, |c, cx| c.zoom_by(1.0 / ZOOM_STEP, cx))
            }))
            .on_action(
                cx.listener(|this, _: &ZoomToFit, _, cx| this.with_canvas(cx, |c, cx| c.fit(cx))),
            )
            .on_action(cx.listener(|this, _: &ActualSize, _, cx| {
                this.with_canvas(cx, |c, cx| c.actual_size(cx))
            }))
            .on_action(cx.listener(|this, a: &FocusSession, _, cx| {
                let id = a.0;
                this.with_canvas(cx, |c, cx| c.focus_session(id, cx))
            }))
            .on_action(
                cx.listener(|this, a: &crate::commands::ToggleToolOutput, _, cx| {
                    this.board.update(cx, |board, cx| {
                        if board.toggle_tool_output(&a.0, a.1) {
                            cx.notify();
                        }
                    });
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::commands::Find, window, cx| {
                    this.open_find(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::commands::FindNext, _, cx| this.step_find(1, cx)),
            )
            .on_action(
                cx.listener(|this, _: &crate::commands::FindPrevious, _, cx| {
                    this.step_find(-1, cx)
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::ToggleLoopPrompt, _, cx| {
                    this.board.update(cx, |board, cx| {
                        if board.toggle_loop_prompt(&a.0) {
                            cx.notify();
                        }
                    });
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::ToggleHistory, _, cx| {
                    this.board.update(cx, |board, cx| {
                        if board.toggle_history(&a.0) {
                            cx.notify();
                        }
                    });
                }),
            )
            .on_action(cx.listener(|this, a: &FocusTarget, _, cx| {
                let target = a.0.clone();
                this.with_canvas(cx, |c, cx| c.focus(target, cx))
            }))
            .on_action(cx.listener(|this, _: &ComposeReply, window, cx| {
                // On a terminal, "reply" means typing into it.
                match this.selected_terminal(cx) {
                    Some(id) => this.focus_terminal(id, window, cx),
                    None => this.compose(ComposerMode::Reply, window, cx),
                }
            }))
            .on_action(cx.listener(|this, a: &FocusTerminal, window, cx| {
                this.focus_terminal(a.0, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &BlurTerminal, window, cx| this.leave_terminal(window, cx)),
            )
            .on_action(cx.listener(Self::terminal_paste))
            .on_action(cx.listener(Self::control_loop))
            .on_action(cx.listener(Self::update_loop))
            .on_action(
                cx.listener(|this, a: &crate::commands::ComposeLabels, window, cx| {
                    this.compose(ComposerMode::Labels(a.0), window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::ComposeNote, window, cx| {
                    this.compose(ComposerMode::Note(a.0), window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::ComposeRename, window, cx| {
                    this.compose(ComposerMode::Rename(a.0), window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::RenameSubject, _, cx| {
                    this.board.update(cx, |board, cx| {
                        if board.rename(a.0, &a.1) {
                            cx.notify();
                        }
                    });
                }),
            )
            .on_action(cx.listener(|this, a: &crate::commands::AddLabels, _, cx| {
                this.board.update(cx, |board, cx| {
                    if board.add_labels(a.0, &a.1) {
                        cx.notify();
                    }
                });
            }))
            .on_action(
                cx.listener(|this, a: &crate::commands::RemoveLabel, _, cx| {
                    this.board.update(cx, |board, cx| {
                        if board.remove_label(a.0, &a.1) {
                            cx.notify();
                        }
                    });
                }),
            )
            .on_action(cx.listener(|this, a: &crate::commands::SetNote, _, cx| {
                this.board.update(cx, |board, cx| {
                    if board.set_note(a.0, &a.1) {
                        cx.notify();
                    }
                });
                // Show what was written.
                if !a.1.trim().is_empty() {
                    let subject = a.0;
                    this.with_canvas(cx, |c, cx| c.show_note(subject, cx));
                }
            }))
            .on_action(
                cx.listener(|this, a: &crate::commands::FilterByLabel, _, cx| {
                    let label = a.0.clone();
                    this.with_canvas(cx, |c, cx| c.set_label_filter(label, cx));
                }),
            )
            .on_action(cx.listener(|this, a: &crate::commands::ToggleNote, _, cx| {
                let subject = a.0;
                this.with_canvas(cx, |c, cx| c.toggle_note(subject, cx));
            }))
            .on_action(cx.listener(|this, a: &ComposeLoopText, window, cx| {
                this.compose(ComposerMode::LoopText(a.0, a.1), window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::commands::ToggleHowItRuns, _, cx| {
                    this.how_it_runs = !this.how_it_runs;
                    cx.notify();
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::SelectNeighbor, _, cx| {
                    let dir = a.0;
                    this.with_canvas(cx, |c, cx| c.select_neighbor(dir, cx));
                }),
            )
            .on_action(cx.listener(|this, a: &TogglePlanning, _, cx| {
                let id = a.0;
                this.refresh_saved_loops(cx);
                this.with_canvas(cx, |c, cx| c.toggle_planning(id, cx));
                this.refresh_dry_run(cx);
            }))
            .on_action(
                cx.listener(|this, a: &crate::commands::ExportLoopFile, _, cx| {
                    this.export_loop_file(a.0, cx)
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::ImportLoopFile, window, cx| {
                    this.import_loop_file(a.0, window, cx)
                }),
            )
            .on_action(cx.listener(Self::toggle_planning_selected))
            .on_action(cx.listener(|this, a: &SelectPlanStep, _, cx| {
                let step = a.1;
                this.with_canvas(cx, |c, cx| c.select_plan_step(step, cx));
            }))
            .on_action(
                cx.listener(|this, a: &CleanUpWorktrees, _, cx| this.clean_up_worktrees(a.0, cx)),
            )
            .on_action(
                cx.listener(|this, a: &MergeWinner, _, cx| this.merge_winner(a.0, false, cx)),
            )
            .on_action(cx.listener(Self::resize_terminal))
            .on_action(
                cx.listener(|this, _: &RestartSelectedTerminal, window, cx| {
                    if let Some(id) = this.selected_terminal(cx) {
                        this.start_terminal(id, cx);
                        this.focus_terminal(id, window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &ComposeFork, window, cx| {
                this.compose(ComposerMode::Fork, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ComposeNewSession, window, cx| {
                let placement = this.default_placement(cx);
                this.compose(ComposerMode::NewSession(placement), window, cx)
            }))
            .on_action(cx.listener(|this, a: &ComposeNewSessionIn, window, cx| {
                this.compose(ComposerMode::NewSession(a.0), window, cx)
            }))
            .on_action(cx.listener(Self::send_message))
            .on_action(cx.listener(Self::steer_message))
            .on_action(cx.listener(Self::ask_aside))
            .on_action(cx.listener(Self::refresh_note))
            .on_action(cx.listener(Self::toggle_pin))
            .on_action(
                cx.listener(|this, _: &crate::commands::MoveSessionEarlier, _, cx| {
                    this.move_session_by_key(false, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::commands::MoveSessionLater, _, cx| {
                    this.move_session_by_key(true, cx)
                }),
            )
            .on_action(cx.listener(Self::review_changes))
            .on_action(cx.listener(Self::merge_reviewed))
            .on_action(cx.listener(Self::remove_reviewed_worktree))
            .on_action(
                cx.listener(|this, _: &crate::commands::CycleMergeTarget, _, cx| {
                    if let Some(p) = this.review.as_mut().filter(|p| !p.targets.is_empty()) {
                        p.into = (p.into + 1) % p.targets.len();
                        cx.notify();
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::commands::CloseReview, _, cx| {
                    this.review = None;
                    cx.notify();
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::ComposeLoopNote, window, cx| {
                    this.compose(ComposerMode::LoopNote(a.0, a.1), window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::AddLoopNote, window, cx| {
                    let crate::commands::AddLoopNote(swarm, text, every) = a;
                    let added = this.board.update(cx, |board, cx| {
                        let added = crate::loops::add_note(board, *swarm, text, *every);
                        cx.notify();
                        added
                    });
                    if added {
                        this.flash(
                            if *every {
                                "Noted: its agents and judges read it every round."
                            } else {
                                "Noted: its agents and judges read it next round."
                            },
                            cx,
                        );
                    }
                    this.compose(ComposerMode::Reply, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::RemoveLoopNote, _, cx| {
                    this.board.update(cx, |board, cx| {
                        if let Some(notes) = crate::loops::notes_mut(board, a.0)
                            && a.1 < notes.len()
                        {
                            notes.remove(a.1);
                            cx.notify();
                        }
                    });
                }),
            )
            .on_action(cx.listener(Self::keep_aside))
            .on_action(cx.listener(Self::dismiss_aside))
            .on_action(cx.listener(
                |this, _: &crate::commands::DismissLatestAside, window, cx| {
                    match this.asides.last().map(|a| a.id) {
                        Some(id) => {
                            this.dismiss_aside(&crate::commands::DismissAside(id), window, cx)
                        }
                        None => cx.propagate(),
                    }
                },
            ))
            .on_action(
                cx.listener(|this, a: &crate::commands::ComposeAside, window, cx| {
                    this.compose(ComposerMode::Aside(a.0.clone()), window, cx)
                }),
            )
            .on_action(cx.listener(Self::fork_with_prompt))
            .on_action(cx.listener(Self::start_session))
            .on_action(cx.listener(Self::explore_alternatives))
            .on_action(cx.listener(Self::interrupt_selected))
            .on_action(cx.listener(Self::choose_selected))
            .on_action(cx.listener(Self::branch_at))
            .on_action(cx.listener(|this, a: &ComposeBranchAt, window, cx| {
                let mode = ComposerMode::BranchAt(a.0.clone(), a.1);
                this.with_canvas(cx, |c, cx| c.select_target(a.0.clone(), cx));
                this.compose(mode, window, cx)
            }))
            .on_action(cx.listener(|this, _: &AllowSelected, _, cx| this.answer_selected(true, cx)))
            .on_action(
                cx.listener(|this, _: &crate::commands::AllowAllRequests, _, cx| {
                    this.allow_all_requests(cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::commands::RetrySetAside, _, cx| {
                    this.retry_set_aside(cx)
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::FollowLatest, _, cx| {
                    let target = a.0.clone();
                    this.with_canvas(cx, |c, cx| c.follow_latest(&target, cx));
                }),
            )
            .on_action(cx.listener(|_, a: &crate::commands::RevealFile, _, _| reveal_file(&a.0)))
            .on_action(
                cx.listener(|this, _: &RejectSelected, _, cx| this.answer_selected(false, cx)),
            )
            .on_action(cx.listener(|this, a: &ResolvePermission, _, cx| {
                this.resolve(a.0.clone(), a.1.clone(), cx);
            }))
            .on_action(cx.listener(Self::pick_answer))
            .on_action(cx.listener(|this, a: &crate::commands::CopyText, _, cx| {
                this.copy(Some(a.0.to_string()), cx);
            }))
            .on_action(cx.listener(|this, a: &crate::commands::CopyEntry, _, cx| {
                let text = this
                    .board
                    .read(cx)
                    .node(&a.0)
                    .and_then(|n| n.entries.get(a.1))
                    .map(crate::model::Entry::copy_text);
                this.copy(text, cx);
            }))
            .on_action(
                cx.listener(|this, a: &crate::commands::CopyFromBranch, _, cx| {
                    this.copy_from(&a.0, a.1, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::commands::CopySelected, _, cx| {
                    // A selected terminal with text selected copies that.
                    if let Some(text) = this.terminal_selection(cx) {
                        this.copy(Some(text), cx);
                    } else if let Some(target) = this.canvas.read(cx).selected().cloned() {
                        this.copy_from(&target, crate::commands::CopyWhat::LatestReply, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::commands::TerminalCopy, _, cx| {
                    match this.terminal_selection(cx) {
                        Some(text) => this.copy(Some(text), cx),
                        None => cx.propagate(),
                    }
                }),
            )
            .on_action(cx.listener(
                |this, _: &crate::commands::ComposeNewWorktree, window, cx| {
                    if this.persistence.is_none() {
                        this.flash("Worktrees need a real repository (not the demo).", cx);
                        return;
                    }
                    this.compose(ComposerMode::NewWorktree, window, cx);
                },
            ))
            .on_action(
                cx.listener(|this, a: &crate::commands::CreateWorktree, window, cx| {
                    this.create_worktree(&a.0, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::RemoveWorktree, _, cx| {
                    this.remove_worktree(a.0, cx);
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::MoveSessionToWorktree, _, cx| {
                    let crate::commands::MoveSessionToWorktree(session, worktree) = *a;
                    let moved = this.board.update(cx, |board, cx| {
                        let moved = board.move_session_to_worktree(session, worktree);
                        if moved {
                            cx.notify();
                        }
                        moved
                    });
                    if moved {
                        let name = this
                            .board
                            .read(cx)
                            .worktree(worktree)
                            .map(|w| w.branch.clone())
                            .unwrap_or_default();
                        this.flash(format!("Grouped under {name}"), cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::FocusFormField, window, cx| {
                    let crate::commands::FocusFormField(target, key) = a;
                    this.board.update(cx, |board, cx| {
                        if board.focus_form_field(target, key) {
                            cx.notify();
                        }
                    });
                    let target = target.clone();
                    this.with_canvas(cx, |c, cx| c.select_target(target, cx));
                    this.compose(ComposerMode::Reply, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::StepFormNumber, _, cx| {
                    let crate::commands::StepFormNumber(target, key, delta) = a;
                    this.board.update(cx, |board, cx| {
                        if board.step_form_number(target, key, f64::from(*delta)) {
                            cx.notify();
                        }
                    });
                }),
            )
            .on_action(cx.listener(Self::answer_with_text))
            .on_action(
                cx.listener(|this, a: &RespondToForm, _, cx| this.respond_to_form(&a.0, a.1, cx)),
            )
            .on_action(cx.listener(Self::next_needs_input))
            .on_action(cx.listener(Self::next_needs_input_in))
            .on_action(cx.listener(Self::new_terminal))
            .on_action(cx.listener(Self::delete_selected))
            .on_action(
                cx.listener(|this, _: &crate::commands::UndoDelete, _, cx| this.undo_delete(cx)),
            )
            .on_action(cx.listener(Self::move_to_swarm))
            .on_action(cx.listener(Self::move_to_new_swarm))
            .on_action(cx.listener(Self::new_swarm))
            .on_action(cx.listener(Self::set_up_loop))
            .on_action(
                cx.listener(|this, a: &crate::commands::StartDryRun, _, cx| {
                    this.start_dry_run(a.0, cx)
                }),
            )
            .on_action(cx.listener(|this, a: &crate::commands::DryRunPick, _, cx| {
                if let Some(run) = &mut this.dry_run {
                    run.pick(a.0, &a.1);
                }
                this.show_dry_run(cx);
            }))
            .on_action(cx.listener(|this, _: &crate::commands::EndDryRun, _, cx| {
                this.dry_run = None;
                this.show_dry_run(cx);
            }))
            .on_action(cx.listener(|this, _: &crate::commands::RedoPlan, _, cx| {
                if this.step_plan_history(true, cx) {
                    return;
                }
                let redone = this.board.update(cx, |board, cx| {
                    let redone = board.redo_arrangement();
                    if redone {
                        cx.notify();
                    }
                    redone
                });
                this.flash(
                    if redone {
                        "Redid the move"
                    } else {
                        "Nothing to redo"
                    },
                    cx,
                );
            }))
            .on_action(
                cx.listener(|this, _: &crate::commands::DeletePlanStep, _, cx| {
                    let canvas = this.canvas.read(cx);
                    match (canvas.planning(), canvas.plan_step()) {
                        (Some(swarm), Some(step)) => {
                            this.change_plan(
                                swarm,
                                &crate::loops::LoopChange::RemoveStep(step),
                                cx,
                            );
                            this.with_canvas(cx, |c, cx| c.select_plan_step(None, cx));
                        }
                        _ => cx.propagate(),
                    }
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::SaveLoop, _, cx| this.save_loop(a, cx)),
            )
            .on_action(cx.listener(Self::new_swarm_from_loop))
            .on_action(
                cx.listener(|this, a: &crate::commands::UseLoop, window, cx| {
                    this.use_loop(a, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::CopyLoop, _, cx| this.copy_loop(a, cx)),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::PasteLoop, window, cx| {
                    this.paste_loop(a, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, a: &crate::commands::ComposeSaveLoop, window, cx| {
                    let mode = ComposerMode::SaveLoop(a.0, a.1);
                    this.composer
                        .update(cx, |c, cx| c.set_mode(mode, window, cx));
                }),
            )
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.text)
            .child(self.render_status_bar(cx))
            // Cached: typing in the composer or opening overlays doesn't
            // re-render the canvas; it re-renders when it notifies itself.
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .relative()
                            // Keystrokes reach the active terminal from here; ⌘
                            // shortcuts still resolve as bindings first.
                            .key_context("Terminal")
                            .track_focus(&self.terminal_focus)
                            .on_key_down(cx.listener(Self::terminal_key))
                            .child(
                                gpui::AnyView::from(self.canvas.clone())
                                    .cached(gpui::StyleRefinement::default().size_full()),
                            )
                            .child(self.render_pulse_rings(cx))
                            // A short fade under the top bar: a card or
                            // button scrolled almost out of view left a
                            // sliver that read as a glitch.
                            .child({
                                let bg = cx.global::<Theme>().background;
                                div().absolute().top_0().left_0().right_0().h(px(16.)).bg(
                                    gpui::linear_gradient(
                                        180.,
                                        // Solid for the top 8px, then fading.
                                        gpui::linear_color_stop(bg, 0.5),
                                        gpui::linear_color_stop(bg.opacity(0.), 1.),
                                    ),
                                )
                            })
                            .children(self.render_first_run(window, cx))
                            .children(self.render_asides(cx))
                            .children(self.render_review(cx))
                            .children(self.terminal_input_layer(window, cx))
                            .children(self.find.as_ref().map(|(bar, _)| bar.clone()))
                            .when(cx.global::<Settings>().show_fps, |d| {
                                d.child(self.fps.clone())
                            }),
                    )
                    .children(
                        self.canvas
                            .read(cx)
                            .planning()
                            .and_then(|id| self.render_inspector(id, cx)),
                    ),
            )
            .child(self.composer.clone())
            .children(overlay)
    }
}

/// The active terminal as a text-input target: the input method commits
/// text into it (written to the shell) and composes text drawn at its cursor.
impl gpui::EntityInputHandler for Workspace {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        actual: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.terminal_preedit.clone().unwrap_or_default();
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let range = range.start.min(utf16.len())..range.end.min(utf16.len());
        actual.replace(range.clone());
        Some(String::from_utf16_lossy(&utf16[range]))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<gpui::UTF16Selection> {
        let len = self
            .terminal_preedit
            .as_ref()
            .map_or(0, |t| t.encode_utf16().count());
        Some(gpui::UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.terminal_preedit
            .as_ref()
            .map(|t| 0..t.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_preedit.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_preedit = None;
        if let Some(id) = self.active_terminal
            && let Some(term) = self.terminals.read(cx).get(id)
            && !text.is_empty()
        {
            term.write(text.as_bytes().to_vec());
        }
        // Typing keeps the cursor showing.
        self.with_canvas(cx, |c, cx| c.reset_blink(cx));
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_preedit = (!text.is_empty()).then(|| text.to_string());
        self.with_canvas(cx, |c, cx| c.reset_blink(cx));
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        _: gpui::Bounds<gpui::Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        let id = self.active_terminal?;
        self.canvas.read(cx).terminal_cursor_bounds(id, cx)
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<gpui::Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// The directory a session's agent works in: its worktree, else the cwd.
pub(crate) fn cwd_for(board: &Board, session: crate::model::SessionId) -> std::path::PathBuf {
    let path = board
        .session(session)
        .and_then(|s| s.worktree)
        .and_then(|w| board.worktree(w))
        .map(|w| w.path.as_str());
    crate::acp::cwd_for(path)
}

/// "How it runs ▸ default model · default permissions · Up to 5 rounds · …": the
/// folded part of the planning inspector, and what's in it at a glance.
fn how_it_runs_row(
    id: &'static str,
    open: bool,
    summary: String,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap_1()
        .pt_2()
        .border_t_1()
        .border_color(theme.border)
        .cursor_pointer()
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(crate::commands::ToggleHowItRuns), cx)
        })
        .child(
            div()
                .text_sm()
                .text_color(theme.text)
                .hover(|d| d.text_color(theme.accent))
                .child(if open {
                    "How it runs ▾"
                } else {
                    "How it runs ▸"
                }),
        )
        .when(!open, |d| {
            d.child(div().text_xs().text_color(theme.text_faint).child(summary))
        })
}

/// A loop text field's first lines as people read them: `{{goal}}` shown
/// as "$goal" in the accent colour (editing still shows the raw text).
fn prompt_preview(text: &str, accent: gpui::Hsla) -> gpui::AnyElement {
    let (shown, ranges) = crate::loops::prompt_display(text);
    gpui::StyledText::new(shown)
        .with_highlights(ranges.into_iter().map(|r| {
            (
                r,
                gpui::HighlightStyle {
                    color: Some(accent),
                    ..Default::default()
                },
            )
        }))
        .into_any_element()
}

/// Colors for inspector chips, so helpers outside `render_inspector` can
/// draw the same chips.
struct ChipStyle {
    accent: gpui::Hsla,
    border: gpui::Hsla,
    surface: gpui::Hsla,
    text: gpui::Hsla,
    muted: gpui::Hsla,
    faint: gpui::Hsla,
    background: gpui::Hsla,
}

fn chip_style(theme: &Theme) -> ChipStyle {
    ChipStyle {
        accent: theme.accent,
        border: theme.border,
        surface: theme.surface,
        text: theme.text,
        muted: theme.text_muted,
        faint: theme.text_faint,
        background: theme.background,
    }
}

impl ChipStyle {
    fn chip(
        &self,
        id: String,
        label: String,
        on: bool,
        action: Box<dyn Action>,
    ) -> gpui::Stateful<gpui::Div> {
        let accent = self.accent;
        div()
            .id(SharedString::from(id))
            .px_2()
            .py(px(2.))
            .rounded_md()
            .border_1()
            .border_color(if on { accent } else { self.border })
            .bg(if on {
                accent.opacity(0.15)
            } else {
                self.surface
            })
            .text_color(if on { self.text } else { self.muted })
            .cursor_pointer()
            .hover(move |d| d.border_color(accent))
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
            .child(label)
    }
}

/// Write each image (once: named by a hash of its bytes) into `dir`.
fn store_images_in(dir: &std::path::Path, attachments: &[Attachment]) -> Vec<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut out = Vec::new();
    for a in attachments {
        let Attachment::Image { mime, data, .. } = a else {
            continue;
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        data.hash(&mut hasher);
        let ext = match mime.as_str() {
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "png",
        };
        let path = dir.join(format!("{:016x}.{ext}", hasher.finish()));
        if !path.exists()
            && (std::fs::create_dir_all(dir).is_err() || std::fs::write(&path, data).is_err())
        {
            continue;
        }
        out.push(path);
    }
    out
}

/// Show `path` in Finder (selected), or open its folder elsewhere.
fn reveal_file(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .spawn();
    #[cfg(not(target_os = "macos"))]
    let result = std::process::Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .spawn();
    if let Err(e) = result {
        eprintln!("overhead: couldn't show {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn find_names_its_match_in_whole_words() {
        assert_eq!(
            super::short_name("Proposal C · sliding sessions", 26),
            "Proposal C · sliding…"
        );
        assert_eq!(
            super::short_name("Design token refresh", 26),
            "Design token refresh"
        );
    }

    #[test]
    fn board_spend_adds_up_by_swarm() {
        // The demo reports spend; start from none.
        fn clear(n: &mut crate::model::ReasoningNode) {
            n.usage = None;
            n.forks.iter_mut().for_each(clear);
        }
        let mut board = crate::mock::board();
        for s in &mut board.sessions {
            if let crate::model::SessionBody::Agent(agent) = &mut s.body {
                clear(&mut agent.root);
            }
        }
        assert!(super::board_spend(&board).is_none(), "nothing spent yet");
        let mut spent = Vec::new();
        for (i, s) in board.sessions.iter_mut().enumerate() {
            if let crate::model::SessionBody::Agent(agent) = &mut s.body {
                let cost = 0.5 * (i + 1) as f64;
                agent.root.usage = Some(crate::model::Usage {
                    cost_usd: Some(cost),
                    ..Default::default()
                });
                spent.push((s.swarm, cost));
            }
        }
        let (total, by) = super::board_spend(&board).unwrap();
        let want: f64 = spent.iter().map(|(_, c)| c).sum();
        assert!((total - want).abs() < 1e-9);
        assert!((by.iter().map(|(_, c)| c).sum::<f64>() - total).abs() < 1e-9);
        assert!(by.windows(2).all(|w| w[0].1 >= w[1].1), "most first");
    }

    /// Clicking a file in the review jumps to its section of the diff.
    #[test]
    fn each_reviewed_file_knows_where_its_diff_starts() {
        use crate::repo::{FileStat, Review, parse_diff};
        let (lines, _) = parse_diff(
            "diff --git a/a.rs b/a.rs\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/b.rs b/b.rs\n@@ -1 +1 @@\n+z\n",
            100,
        );
        let file = |path: &str| FileStat {
            path: path.into(),
            added: Some(1),
            removed: Some(0),
        };
        let review = Review {
            files: vec![file("a.rs"), file("b.rs"), file("cut.rs")],
            lines,
            ..Review::default()
        };
        assert_eq!(super::file_starts(&review), [Some(0), Some(4), None]);
    }

    #[test]
    fn a_repository_goes_by_its_folder_name() {
        use std::path::Path;
        assert_eq!(
            super::repo_name(Path::new("/Users/me/src/overhead")).as_deref(),
            Some("overhead")
        );
        assert_eq!(super::repo_name(Path::new("/")), None);
    }

    #[test]
    fn sent_images_are_stored_once_by_content() {
        let dir = std::env::temp_dir().join(format!("overhead-images-{}", std::process::id()));
        let image = |data: &[u8]| Attachment::Image {
            name: "pasted-1.png".into(),
            mime: "image/png".into(),
            data: data.to_vec().into(),
        };
        let file = Attachment::File {
            path: "/r/a.rs".into(),
        };
        let first = store_images_in(&dir, &[image(b"one"), file, image(b"two")]);
        assert_eq!(first.len(), 2, "files aren't images");
        assert_eq!(std::fs::read(&first[0]).unwrap(), b"one");
        // The same bytes land on the same file.
        assert_eq!(
            store_images_in(&dir, &[image(b"one")]),
            vec![first[0].clone()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn worktree_names_are_path_and_branch_safe() {
        assert_eq!(worktree_name("  Fix Login Bug "), "fix-login-bug");
        assert_eq!(worktree_name("feat/copy++"), "feat-copy");
        assert_eq!(worktree_name("ok_name-2"), "ok_name-2");
        assert_eq!(worktree_name(" // "), "");
    }
}
