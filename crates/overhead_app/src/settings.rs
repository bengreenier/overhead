//! Settings state, the single table of setting definitions, and the settings
//! overlay.
//!
//! - [`Settings`] is a gpui global. It only changes through
//!   [`Settings::apply`], which is invoked by the `UpdateSetting` action.
//! - [`definitions`] describes every user-facing setting once. The overlay
//!   renders it and the command palette generates commands from it.

use gpui::{
    Action, App, Context, DismissEvent, ElementId, EventEmitter, FocusHandle, Focusable, Global,
    IntoElement, ParentElement, Render, SharedString, Styled, Window, actions, div, prelude::*, px,
};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::commands::UpdateSetting;
use crate::grouping::GroupKey;
use crate::layout::Axis;
use crate::theme::Theme;

actions!(settings, [CloseSettings]);

/// Ways to nest sessions on the canvas. The first entry is the default.
pub const GROUPING_PRESETS: &[(&str, &[GroupKey])] = &[
    ("Swarm → Worktree", &[GroupKey::Swarm, GroupKey::Worktree]),
    ("Worktree → Swarm", &[GroupKey::Worktree, GroupKey::Swarm]),
    ("Swarm", &[GroupKey::Swarm]),
    ("Worktree", &[GroupKey::Worktree]),
    ("Kind → Swarm", &[GroupKey::Kind, GroupKey::Swarm]),
    ("Status", &[GroupKey::Status]),
    ("None", &[]),
];

/// How clusters flow on the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClusterFlow {
    /// Top-level clusters stack vertically; their contents run horizontally.
    Rows,
    /// Top-level clusters sit side by side; their contents stack vertically.
    Columns,
    /// Everything runs horizontally.
    Strip,
}

impl ClusterFlow {
    pub const ALL: [ClusterFlow; 3] = [ClusterFlow::Rows, ClusterFlow::Columns, ClusterFlow::Strip];

    pub fn label(self) -> &'static str {
        match self {
            ClusterFlow::Rows => "Rows",
            ClusterFlow::Columns => "Columns",
            ClusterFlow::Strip => "Strip",
        }
    }

    pub fn axes(self) -> Vec<Axis> {
        match self {
            ClusterFlow::Rows => vec![Axis::Vertical, Axis::Horizontal],
            ClusterFlow::Columns => vec![Axis::Horizontal, Axis::Vertical, Axis::Horizontal],
            ClusterFlow::Strip => vec![Axis::Horizontal],
        }
    }
}

/// Light or dark: the app's colours (`Theme::dark` / `Theme::light`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    Dark,
    Light,
    /// Follow macOS's light or dark mode, as it changes.
    System,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::Dark, Appearance::Light, Appearance::System];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::Dark => "Dark",
            Appearance::Light => "Light",
            Appearance::System => "Match system",
        }
    }

    /// Whether to draw light, given whether the system is light now.
    pub fn is_light(self, system_light: bool) -> bool {
        match self {
            Appearance::Dark => false,
            Appearance::Light => true,
            Appearance::System => system_light,
        }
    }
}

/// What agents may do to the board through the app's board tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentTools {
    /// No board tools.
    Off,
    /// Look only: `board`, `read_branch`, `wait`.
    ReadOnly,
    /// Look anywhere in their own swarm; start, fork and steer helpers there.
    OwnSwarm,
    /// Look and act across the whole board.
    Everywhere,
}

impl AgentTools {
    pub const ALL: [AgentTools; 4] = [
        AgentTools::Off,
        AgentTools::ReadOnly,
        AgentTools::OwnSwarm,
        AgentTools::Everywhere,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AgentTools::Off => "Off",
            AgentTools::ReadOnly => "Read only",
            AgentTools::OwnSwarm => "Own swarm",
            AgentTools::Everywhere => "Everywhere",
        }
    }
}

/// How much an agent may do before asking. Maps to ACP session mode ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentMode {
    /// Ask before every change.
    Manual,
    AcceptEdits,
    Plan,
    /// Let the agent decide; asks only for risky actions.
    Auto,
}

impl AgentMode {
    pub const ALL: [AgentMode; 4] = [
        AgentMode::Manual,
        AgentMode::AcceptEdits,
        AgentMode::Plan,
        AgentMode::Auto,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AgentMode::Manual => "Ask first",
            AgentMode::AcceptEdits => "Accept edits",
            AgentMode::Plan => "Plan only",
            AgentMode::Auto => "Auto",
        }
    }

    /// What it means, in a line.
    pub fn what(self) -> &'static str {
        match self {
            AgentMode::Manual => "Agents ask before every edit and command.",
            AgentMode::AcceptEdits => "Agents edit files freely and ask before commands.",
            AgentMode::Plan => "Agents read and propose; they change nothing.",
            AgentMode::Auto => "Agents act on their own and ask only before risky actions.",
        }
    }

    /// The Claude adapter's session mode id.
    pub fn acp_id(self) -> &'static str {
        match self {
            AgentMode::Manual => "default",
            AgentMode::AcceptEdits => "acceptEdits",
            AgentMode::Plan => "plan",
            AgentMode::Auto => "auto",
        }
    }
}

/// Model choices offered by the Claude adapter (`model` config option).
pub const AGENT_MODELS: &[(&str, &str)] = &[
    ("Agent default", "default"),
    ("Sonnet", "sonnet"),
    ("Opus", "opus"),
    ("Fable", "fable"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoolSetting {
    ShowGrid,
    /// The coloured glow behind each swarm.
    SwarmGlow,
    /// Re-pack the board tightly when zoomed out to stars.
    CompactFar,
    SimulateActivity,
    LevelOfDetail,
    CleanupWorktrees,
    MergeWinner,
    Notifications,
    ShowFps,
    HoverTitles,
    /// Ask the human before agents take risky board actions (off: headless).
    AgentToolApprovals,
    /// Listen for agents outside overhead (`overhead mcp`).
    AgentBridge,
    /// Claude Code's own subagent tool (Agent).
    ClaudeSubagents,
    /// The metadata model's jobs.
    MetaNames,
    MetaLabels,
    MetaSummary,
    IntroAnimation,
}

/// A single change to [`Settings`].
#[derive(Clone, Debug, PartialEq)]
pub enum SettingChange {
    /// The one-time "drag a header to arrange" tip has been shown.
    SeenDragHint,
    Appearance(Appearance),
    Toggle(BoolSetting),
    Grouping(usize),
    Flow(ClusterFlow),
    ZoomSensitivity(f32),
    MinZoom(f32),
    MaxZoom(f32),
    /// Seconds for layout animations to settle; 0 disables them.
    AnimationDuration(f32),
    VisibleTurns(usize),
    BranchHeight(f32),
    TerminalFontSize(f32),
    AgentMode(AgentMode),
    AgentModel(&'static str),
    AgentTools(AgentTools),
    MetaProvider(crate::meta::Provider),
    /// Minutes between metadata refreshes (0: turn ends only).
    MetaRefresh(u32),
    LabelPicker(crate::meta::LabelPicker),
    JevProvider(crate::jev::JevProvider),
    /// The ACP agent to run (`None`: find it automatically).
    AgentCommand(Option<String>),
    /// Change one shortcut (by its `keymap::Shortcut::id`).
    Shortcut(&'static str, crate::keymap::KeyChange),
    /// Every shortcut back to its default.
    ResetShortcuts,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Dark, light, or following the system.
    pub appearance: Appearance,
    pub grouping: usize,
    pub flow: ClusterFlow,
    pub show_grid: bool,
    /// Each swarm's coloured glow on the canvas (off, with `show_grid`
    /// off: a plain background).
    pub swarm_glow: bool,
    /// Zoomed out to stars, sessions re-pack into the room a star needs
    /// instead of keeping their full cards' room.
    pub compact_far: bool,
    pub simulate_activity: bool,
    /// Collapse cards to outlines when zoomed far out.
    pub level_of_detail: bool,
    pub zoom_sensitivity: f32,
    pub min_zoom: f32,
    pub max_zoom: f32,
    pub animation_duration: f32,
    /// Applied to every new agent session (never inherited from the agent's
    /// own global default, which may be fully automatic).
    pub agent_mode: AgentMode,
    pub agent_model: String,
    /// Remove a Best-of-N run's candidate worktrees (and losing branches)
    /// when it finishes. Off: clean up from ⌘K when you're ready.
    pub cleanup_worktrees: bool,
    /// Merge a completed Best-of-N run's winning branch into the branch the
    /// run started from.
    pub merge_winner: bool,
    /// The ACP agent binary to run. `None`: `claude-agent-acp` on PATH, then
    /// the bundled copy. `$OVERHEAD_AGENT` still wins over this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_command: Option<String>,
    /// The one-time tip about arranging (dragging headers, pinning) was
    /// shown; not a setting anyone picks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seen_drag_hint: bool,
    /// OS notifications when a branch needs input or a loop finishes, while
    /// the window isn't active.
    pub notifications: bool,
    /// Turns a branch shows before folding older ones (0: all).
    pub visible_turns: usize,
    /// How tall a branch's output grows (world px at 100%) before it
    /// scrolls inside its box.
    pub branch_height: f32,
    /// The FPS meter over the canvas.
    pub show_fps: bool,
    /// Zoomed out, names that don't fit hide and show on hover (instead of
    /// being cut short with "…").
    pub hover_titles: bool,
    /// Opening a board: the galaxy is released from a black hole.
    pub intro_animation: bool,
    /// What agents may do to the board (the app's board tools).
    pub agent_tools: AgentTools,
    /// Ask before risky agent board actions; off runs headless.
    pub agent_tool_approvals: bool,
    /// Agents outside overhead may use the board tools (`overhead mcp`).
    pub agent_bridge: bool,
    /// Claude Code's own subagents (its Agent tool); off leaves helpers to
    /// the board tools.
    pub claude_subagents: bool,
    /// Who keeps names, labels and summaries up to date: the agents, or a
    /// metadata model (`meta.rs`). Model and endpoint: per provider
    /// defaults when empty; the key from `OVERHEAD_META_API_KEY`.
    pub meta_provider: crate::meta::Provider,
    pub meta_model: String,
    pub meta_endpoint: String,
    /// Its jobs.
    pub meta_names: bool,
    pub meta_labels: bool,
    pub meta_summary: bool,
    /// Also redo names, labels and notes whose conversation changed, every
    /// this many minutes, while agents work too (0: only at turn ends).
    pub meta_refresh_minutes: u32,
    /// Who picks status labels.
    pub label_picker: crate::meta::LabelPicker,
    /// The status labels it may apply.
    pub label_vocabulary: Vec<String>,
    /// Jev judges (`jev.rs`): who answers (TypeSafe, Kev on Ollama, or a
    /// custom endpoint), and that provider's endpoint and model (empty: its
    /// default). The key comes from the environment only
    /// (`TYPESAFE_API_KEY`/`JEV_API_KEY`) and only TypeSafe needs one;
    /// `JEV_ENDPOINT` / `JEV_MODEL` override these.
    pub jev_provider: crate::jev::JevProvider,
    pub jev_endpoint: String,
    pub jev_model: String,
    /// Helpers one agent session may start (spawns and forks).
    pub agent_max_spawns: usize,
    /// How deep helpers may nest (a helper's helper is depth 2).
    pub agent_max_depth: usize,
    /// Agent sessions working at once before spawns are refused.
    pub agent_max_live: usize,
    /// Minutes an agent session sits quiet before its process is closed
    /// (resumed on the next message, as after a restart). 0 keeps them all.
    pub agent_sleep_after_min: u32,
    /// Terminal text size (points at 100% zoom).
    pub terminal_font_size: f32,
    /// Shortcuts changed from their defaults: shortcut id → keys (empty:
    /// none). See `keymap.rs`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub keybindings: BTreeMap<String, Vec<String>>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            grouping: 0,
            flow: ClusterFlow::Rows,
            show_grid: true,
            swarm_glow: true,
            compact_far: true,
            simulate_activity: true,
            level_of_detail: true,
            zoom_sensitivity: 1.0,
            // Far enough out that a board of a few hundred sessions fits.
            min_zoom: 0.04,
            max_zoom: 2.0,
            animation_duration: 0.35,
            agent_mode: AgentMode::Auto,
            agent_model: "default".into(),
            cleanup_worktrees: true,
            merge_winner: false,
            agent_command: None,
            appearance: Appearance::Dark,
            seen_drag_hint: false,
            notifications: true,
            visible_turns: 3,
            branch_height: crate::layout::LayoutConfig::default().max_entries_height,
            show_fps: false,
            hover_titles: true,
            intro_animation: false,
            agent_tools: AgentTools::OwnSwarm,
            agent_tool_approvals: true,
            agent_bridge: false,
            claude_subagents: false,
            meta_provider: crate::meta::Provider::Agent,
            meta_model: String::new(),
            meta_endpoint: String::new(),
            meta_names: true,
            meta_labels: true,
            meta_summary: true,
            meta_refresh_minutes: 15,
            label_picker: crate::meta::LabelPicker::Jev,
            label_vocabulary: ["blocked", "needs review", "done", "risky"]
                .map(String::from)
                .to_vec(),
            jev_provider: crate::jev::JevProvider::TypeSafe,
            jev_endpoint: String::new(),
            jev_model: String::new(),
            agent_max_spawns: 4,
            agent_max_depth: 2,
            agent_max_live: 12,
            agent_sleep_after_min: 10,
            terminal_font_size: crate::terminal::FONT_SIZE,
            keybindings: BTreeMap::new(),
        }
    }
}

/// Which agent the app resolved, for Settings → Agents. Display only; set
/// by the workspace.
#[derive(Clone, Debug, Default)]
pub struct AgentInfo {
    /// The binary, when one was found.
    pub path: Option<String>,
    /// Where it came from ("$OVERHEAD_AGENT", "Settings", "PATH", …).
    pub source: String,
    /// Why there's no agent, or why it isn't running.
    pub error: Option<String>,
    /// The backend's status line ("Claude Agent 0.110.0", "starting…").
    pub status: String,
    /// The demo's mock agent: nothing to choose.
    pub demo: bool,
}

impl Global for AgentInfo {}

impl Global for Settings {}

impl Settings {
    pub fn grouping_levels(&self) -> &'static [GroupKey] {
        GROUPING_PRESETS[self.grouping % GROUPING_PRESETS.len()].1
    }

    pub fn grouping_label(&self) -> &'static str {
        GROUPING_PRESETS[self.grouping % GROUPING_PRESETS.len()].0
    }

    pub fn get_bool(&self, field: BoolSetting) -> bool {
        match field {
            BoolSetting::ShowGrid => self.show_grid,
            BoolSetting::SwarmGlow => self.swarm_glow,
            BoolSetting::CompactFar => self.compact_far,
            BoolSetting::SimulateActivity => self.simulate_activity,
            BoolSetting::LevelOfDetail => self.level_of_detail,
            BoolSetting::CleanupWorktrees => self.cleanup_worktrees,
            BoolSetting::MergeWinner => self.merge_winner,
            BoolSetting::Notifications => self.notifications,
            BoolSetting::ShowFps => self.show_fps,
            BoolSetting::HoverTitles => self.hover_titles,
            BoolSetting::IntroAnimation => self.intro_animation,
            BoolSetting::AgentToolApprovals => self.agent_tool_approvals,
            BoolSetting::AgentBridge => self.agent_bridge,
            BoolSetting::ClaudeSubagents => self.claude_subagents,
            BoolSetting::MetaNames => self.meta_names,
            BoolSetting::MetaLabels => self.meta_labels,
            BoolSetting::MetaSummary => self.meta_summary,
        }
    }

    pub fn clamp_zoom(&self, zoom: f32) -> f32 {
        zoom.clamp(self.min_zoom, self.max_zoom)
    }

    /// The one place settings are mutated.
    pub fn apply(&mut self, change: &SettingChange) {
        match change.clone() {
            SettingChange::Toggle(field) => {
                let value = match field {
                    BoolSetting::ShowGrid => &mut self.show_grid,
                    BoolSetting::SwarmGlow => &mut self.swarm_glow,
                    BoolSetting::CompactFar => &mut self.compact_far,
                    BoolSetting::SimulateActivity => &mut self.simulate_activity,
                    BoolSetting::LevelOfDetail => &mut self.level_of_detail,
                    BoolSetting::CleanupWorktrees => &mut self.cleanup_worktrees,
                    BoolSetting::MergeWinner => &mut self.merge_winner,
                    BoolSetting::Notifications => &mut self.notifications,
                    BoolSetting::ShowFps => &mut self.show_fps,
                    BoolSetting::HoverTitles => &mut self.hover_titles,
                    BoolSetting::IntroAnimation => &mut self.intro_animation,
                    BoolSetting::AgentToolApprovals => &mut self.agent_tool_approvals,
                    BoolSetting::AgentBridge => &mut self.agent_bridge,
                    BoolSetting::ClaudeSubagents => &mut self.claude_subagents,
                    BoolSetting::MetaNames => &mut self.meta_names,
                    BoolSetting::MetaLabels => &mut self.meta_labels,
                    BoolSetting::MetaSummary => &mut self.meta_summary,
                };
                *value = !*value;
            }
            SettingChange::Grouping(i) => self.grouping = i % GROUPING_PRESETS.len(),
            SettingChange::Flow(flow) => self.flow = flow,
            SettingChange::ZoomSensitivity(v) => self.zoom_sensitivity = v,
            SettingChange::MinZoom(v) => {
                self.min_zoom = v;
                self.max_zoom = self.max_zoom.max(v);
            }
            SettingChange::MaxZoom(v) => {
                self.max_zoom = v;
                self.min_zoom = self.min_zoom.min(v);
            }
            SettingChange::AnimationDuration(v) => self.animation_duration = v,
            SettingChange::VisibleTurns(n) => self.visible_turns = n,
            SettingChange::BranchHeight(v) => self.branch_height = v,
            SettingChange::TerminalFontSize(v) => self.terminal_font_size = v,
            SettingChange::AgentMode(m) => self.agent_mode = m,
            SettingChange::AgentTools(t) => self.agent_tools = t,
            SettingChange::MetaProvider(p) => self.meta_provider = p,
            SettingChange::MetaRefresh(m) => self.meta_refresh_minutes = m,
            SettingChange::LabelPicker(p) => self.label_picker = p,
            SettingChange::JevProvider(p) => self.jev_provider = p,
            SettingChange::AgentModel(m) => self.agent_model = m.into(),
            SettingChange::AgentCommand(c) => {
                self.agent_command = c.filter(|c| !c.trim().is_empty());
            }
            SettingChange::SeenDragHint => self.seen_drag_hint = true,
            SettingChange::Appearance(a) => self.appearance = a,
            SettingChange::Shortcut(id, change) => {
                crate::keymap::change(&mut self.keybindings, id, &change);
            }
            SettingChange::ResetShortcuts => self.keybindings.clear(),
        }
    }

    /// Whether `change` (a choice option) matches the current value.
    pub fn is_current(&self, change: &SettingChange) -> bool {
        let eq = |a: f32, b: f32| (a - b).abs() < 1e-4;
        match change.clone() {
            SettingChange::Toggle(_) => false,
            SettingChange::Grouping(i) => self.grouping == i,
            SettingChange::Flow(flow) => self.flow == flow,
            SettingChange::ZoomSensitivity(v) => eq(self.zoom_sensitivity, v),
            SettingChange::MinZoom(v) => eq(self.min_zoom, v),
            SettingChange::MaxZoom(v) => eq(self.max_zoom, v),
            SettingChange::AnimationDuration(v) => eq(self.animation_duration, v),
            SettingChange::VisibleTurns(n) => self.visible_turns == n,
            SettingChange::BranchHeight(v) => eq(self.branch_height, v),
            SettingChange::TerminalFontSize(v) => eq(self.terminal_font_size, v),
            SettingChange::AgentMode(m) => self.agent_mode == m,
            SettingChange::AgentTools(t) => self.agent_tools == t,
            SettingChange::MetaProvider(p) => self.meta_provider == p,
            SettingChange::MetaRefresh(m) => self.meta_refresh_minutes == m,
            SettingChange::LabelPicker(p) => self.label_picker == p,
            SettingChange::JevProvider(p) => self.jev_provider == p,
            SettingChange::AgentModel(m) => self.agent_model == m,
            SettingChange::AgentCommand(c) => self.agent_command == c,
            SettingChange::SeenDragHint => self.seen_drag_hint,
            SettingChange::Appearance(a) => self.appearance == a,
            SettingChange::Shortcut(..) | SettingChange::ResetShortcuts => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    General,
    Canvas,
    Agents,
    /// What agents may do to the board (and outside agents).
    BoardTools,
    /// The metadata model: names, labels, summaries.
    Names,
    Loops,
    Terminals,
    Keybindings,
}

impl Section {
    const ALL: [Section; 8] = [
        Section::General,
        Section::Canvas,
        Section::Agents,
        Section::BoardTools,
        Section::Names,
        Section::Loops,
        Section::Terminals,
        Section::Keybindings,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Canvas => "Canvas",
            Section::Agents => "Agents",
            Section::BoardTools => "Board tools",
            Section::Names => "Names & labels",
            Section::Loops => "Loops",
            Section::Terminals => "Terminals",
            Section::Keybindings => "Keybindings",
        }
    }
}

pub enum Control {
    Toggle(BoolSetting),
    /// Options as (label, change). Generated lazily so labels can be built.
    Choice(fn() -> Vec<(SharedString, SettingChange)>),
}

impl SettingDef {
    /// Only means something on the demo board (hidden elsewhere).
    pub fn demo_only(&self) -> bool {
        matches!(self.control, Control::Toggle(BoolSetting::SimulateActivity))
    }
}

pub struct SettingDef {
    pub section: Section,
    pub title: &'static str,
    /// One short line: what it does.
    pub description: &'static str,
    /// How it works, for whoever wants to know (behind "More"); empty when
    /// the line says it all.
    pub details: &'static str,
    pub control: Control,
}

fn percent_options(
    values: &[f32],
    change: fn(f32) -> SettingChange,
) -> Vec<(SharedString, SettingChange)> {
    values
        .iter()
        .map(|&v| (format!("{:.0}%", v * 100.0).into(), change(v)))
        .collect()
}

/// Every user-facing setting, once.
pub fn definitions() -> Vec<SettingDef> {
    vec![
        SettingDef {
            section: Section::General,
            title: "Appearance",
            description: "Dark, light, or whatever macOS is set to.",
            details: "Match system switches with macOS's own light and dark mode. Colour still means only state: blue working, amber needs you, red failed.",
            control: Control::Choice(|| {
                Appearance::ALL
                    .into_iter()
                    .map(|a| (a.label().into(), SettingChange::Appearance(a)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::General,
            title: "Grouping",
            description: "How sessions cluster on the canvas.",
            details: "",
            control: Control::Choice(|| {
                GROUPING_PRESETS
                    .iter()
                    .enumerate()
                    .map(|(i, (label, _))| ((*label).into(), SettingChange::Grouping(i)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::General,
            title: "Cluster flow",
            description: "Which way groups and their contents are laid out.",
            details: "",
            control: Control::Choice(|| {
                ClusterFlow::ALL
                    .into_iter()
                    .map(|f| (f.label().into(), SettingChange::Flow(f)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::General,
            title: "Animate the demo",
            description: "Stream the demo's scripted agents and terminals.",
            details: "Demo board only; real agents always stream.",
            control: Control::Toggle(BoolSetting::SimulateActivity),
        },
        SettingDef {
            section: Section::Agents,
            title: "Notifications",
            description: "Tell you when a branch needs you or a loop finishes.",
            details: "Only while overhead isn't the active window. Click one to land on the branch. The dock badge counts branches needing input either way.",
            control: Control::Toggle(BoolSetting::Notifications),
        },
        SettingDef {
            section: Section::Loops,
            title: "Merge the winner",
            description: "Merge a Best-of-N run's winning branch when it completes.",
            details: "Into the branch the run started from, as a merge commit. Skipped if that checkout has uncommitted changes; conflicts are aborted.",
            control: Control::Toggle(BoolSetting::MergeWinner),
        },
        SettingDef {
            section: Section::Loops,
            title: "Clean up loop worktrees",
            description: "Remove a finished Best-of-N run's losing worktrees.",
            details: "Removes its candidate worktrees and losing branches; the winner's branch stays. Worktrees with uncommitted changes are never removed.",
            control: Control::Toggle(BoolSetting::CleanupWorktrees),
        },
        SettingDef {
            section: Section::Agents,
            title: "Permissions",
            description: "What agents may do without asking you.",
            details: "Applies to running sessions too; a loop with its own setting keeps it.",
            control: Control::Choice(|| {
                AgentMode::ALL
                    .into_iter()
                    .map(|m| (m.label().into(), SettingChange::AgentMode(m)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::Agents,
            title: "Model",
            description: "The model the Claude adapter's sessions use.",
            details: "Applies to running sessions too; a loop with its own setting keeps it. With a local model server (Agent → More), these names all map to your local model. Other ACP agents pick their own model.",
            control: Control::Choice(|| {
                AGENT_MODELS
                    .iter()
                    .map(|(label, id)| ((*label).into(), SettingChange::AgentModel(id)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::BoardTools,
            title: "Agent board tools",
            description: "What agents may do to the board.",
            details: "See it, start helper agents (real sessions you can steer), fork themselves, and message and wait for their helpers. Own swarm keeps them inside the swarm they work in. Caps: 4 helpers per agent, 2 levels deep, 12 agents working at once (agent_max_* in settings.toml).",
            control: Control::Choice(|| {
                AgentTools::ALL
                    .into_iter()
                    .map(|t| (t.label().into(), SettingChange::AgentTools(t)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::BoardTools,
            title: "Ask before risky agent actions",
            description: "Agents ask you before risky board actions.",
            details: "An approval card on their branch, before deleting, merging, removing worktrees or starting loops past budget. Off: they just do it, headless, for when you know what you're doing. Caps still apply.",
            control: Control::Toggle(BoolSetting::AgentToolApprovals),
        },
        SettingDef {
            section: Section::BoardTools,
            title: "Let outside agents use the board",
            description: "Let agents outside overhead use the board tools.",
            details: "Claude Code in a terminal or any MCP client: add it with `claude mcp add overhead -- overhead mcp`. They see and act on the whole board (Read only stays read only); actions that would ask you first are refused unless approvals are off.",
            control: Control::Toggle(BoolSetting::AgentBridge),
        },
        SettingDef {
            section: Section::Names,
            title: "Names and labels by",
            description: "Who keeps names, labels and notes up to date.",
            details: "A metadata model runs at turn ends (and every few minutes, see Refresh), so the agents can be Claude while a local model does the naming; anything you name, label or write yourself is left alone. Model and endpoint: meta_model / meta_endpoint in settings.toml (Ollama: gemma4:latest; Anthropic: claude-haiku-5-5); key: OVERHEAD_META_API_KEY (or ANTHROPIC_API_KEY).",
            control: Control::Choice(|| {
                crate::meta::Provider::ALL
                    .into_iter()
                    .map(|p| (p.label().into(), SettingChange::MetaProvider(p)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::Names,
            title: "Keep names up to date",
            description: "Name sessions, forks and swarms as they go.",
            details: "Session titles after the first reply and as the conversation grows, names for forks, and names for swarms still called swarm-N (or whose goal changed). With Refresh on, names follow what the conversation has become. Needs a metadata model.",
            control: Control::Toggle(BoolSetting::MetaNames),
        },
        SettingDef {
            section: Section::Names,
            title: "Keep status labels up to date",
            description: "Put fitting status labels on at each turn end.",
            details: "Chosen only from label_vocabulary in settings.toml (default: blocked, needs review, done, risky). Shown fainter than yours; yours are never touched.",
            control: Control::Toggle(BoolSetting::MetaLabels),
        },
        SettingDef {
            section: Section::Names,
            title: "Status labels picked by",
            description: "Who decides which status labels fit.",
            details: "The yes/no judge (Settings → Loops) answers yes or no per label with how sure it is, so only confident labels go on. Or the metadata model itself.",
            control: Control::Choice(|| {
                crate::meta::LabelPicker::ALL
                    .into_iter()
                    .map(|p| (p.label().into(), SettingChange::LabelPicker(p)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::Loops,
            title: "Yes/no judge",
            description: "The small model that answers yes or no, with how sure it is.",
            details: "It's called Jev. Loop steps that judge with it ask it whether to go on, and it can pick status labels (Names & labels). TypeSafe's hosted Jev needs TYPESAFE_API_KEY (or JEV_API_KEY) in overhead's environment. Ollama runs an open decision model on this machine with no key: Kev by default (ollama pull kev; Ollama 0.35 or later). Custom: any Jev-compatible endpoint (jev_endpoint in settings.toml; a key is sent if set). jev_endpoint / jev_model in settings.toml change a provider's endpoint or model (e.g. kev:4b).",
            control: Control::Choice(|| {
                crate::jev::JevProvider::ALL
                    .into_iter()
                    .map(|p| (p.label().into(), SettingChange::JevProvider(p)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::Names,
            title: "Keep a summary note",
            description: "A short \"where this stands\" note on each session.",
            details: "Updated at turn ends, only on sessions without a note of yours.",
            control: Control::Toggle(BoolSetting::MetaSummary),
        },
        SettingDef {
            section: Section::Names,
            title: "Refresh names and notes",
            description: "Redo titles, names, labels and notes as work goes on.",
            details: "Every so often, anything whose conversation changed since it was last named, labelled or summarized is done again, including sessions whose agents are still working. Unchanged sessions cost nothing. Turn ends only: names settle (titles again at 2, 4, 8 … turns) and working sessions wait for their turn to end. Needs a metadata model.",
            control: Control::Choice(|| {
                [
                    (0, "Turn ends only"),
                    (5, "Every 5 minutes"),
                    (15, "Every 15 minutes"),
                    (60, "Every hour"),
                ]
                .into_iter()
                .map(|(m, label)| (label.into(), SettingChange::MetaRefresh(m)))
                .collect()
            }),
        },
        SettingDef {
            section: Section::Agents,
            title: "Claude's own subagents",
            description: "Let Claude use its own Agent tool for subagents.",
            details: "Its subagents run inside one conversation and show as branches you can't reply to. Off (default): agents start helpers with the board tools instead (spawn_agent, branch_self), as branches you can see, reply to and fork. Applies to sessions started after the change.",
            control: Control::Toggle(BoolSetting::ClaudeSubagents),
        },
        SettingDef {
            section: Section::General,
            title: "FPS meter",
            description: "A frame counter at the top right of the canvas.",
            details: "It counts frames the canvas draws, so it reads 0 while nothing moves.",
            control: Control::Toggle(BoolSetting::ShowFps),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Turns shown per branch",
            description: "How many turns a branch shows before older ones fold.",
            details: "Older turns fold into one \"▸ N earlier turns\" row (click to show them). A turn is a message you sent and what followed.",
            control: Control::Choice(|| {
                [("2", 2usize), ("3", 3), ("5", 5), ("10", 10), ("All", 0)]
                    .into_iter()
                    .map(|(label, n)| (label.into(), SettingChange::VisibleTurns(n)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Branch height",
            description: "How tall a branch's output grows before it scrolls inside its box.",
            details: "A taller box shows more of a long reply at once; a shorter one fits more branches on screen. Scrolled up on a working branch, \"↓ new output\" takes you back to the latest.",
            control: Control::Choice(|| {
                [
                    ("Short", 280.0f32),
                    ("Medium", 420.0),
                    ("Tall", 640.0),
                    ("Very tall", 960.0),
                ]
                .into_iter()
                .map(|(label, v)| (label.into(), SettingChange::BranchHeight(v)))
                .collect()
            }),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Canvas grid",
            description: "Faint dots behind the canvas.",
            details: "They move with the board and stay evenly spaced at every zoom. Turn this and Swarm areas off for a plain background.",
            control: Control::Toggle(BoolSetting::ShowGrid),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Swarm areas",
            description: "A faint tinted area behind each swarm.",
            details: "So groups read at a glance. Turn this and Canvas grid off for a plain background.",
            control: Control::Toggle(BoolSetting::SwarmGlow),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Level of detail",
            description: "Zoomed out, branches become stars instead of tiny cards.",
            details: "In the middle range each star shows its name, state and latest line.",
            control: Control::Toggle(BoolSetting::LevelOfDetail),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Compact when zoomed out",
            description: "Pack the board tighter once branches are stars.",
            details: "Sessions take the room a star needs instead of their full cards' room, so there are no wide empty bands between swarms. The board re-packs as you cross that zoom, keeping what's under the pointer in place.",
            control: Control::Toggle(BoolSetting::CompactFar),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Titles on hover",
            description: "Zoomed out, names that don't fit show on hover.",
            details: "Off: they're cut short with \"…\".",
            control: Control::Toggle(BoolSetting::HoverTitles),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Zoom sensitivity",
            description: "How fast scrolling zooms.",
            details: "",
            control: Control::Choice(|| {
                [0.5f32, 1.0, 2.0]
                    .into_iter()
                    .map(|v| (format!("{v}×").into(), SettingChange::ZoomSensitivity(v)))
                    .collect()
            }),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Minimum zoom",
            description: "Furthest you can zoom out.",
            details: "",
            control: Control::Choice(|| {
                percent_options(&[0.03, 0.04, 0.1, 0.25, 0.5], SettingChange::MinZoom)
            }),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Maximum zoom",
            description: "Closest you can zoom in.",
            details: "",
            control: Control::Choice(|| {
                percent_options(&[1.0, 1.5, 2.0, 3.0, 4.0], SettingChange::MaxZoom)
            }),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Intro animation",
            description: "An opening animation when a board loads.",
            details: "A black hole holds while the agent starts, then releases your galaxy (a quick quarter-turn when there's no wait). Any key or click skips it.",
            control: Control::Toggle(BoolSetting::IntroAnimation),
        },
        SettingDef {
            section: Section::Canvas,
            title: "Animations",
            description: "Speed of layout, creation and removal animations.",
            details: "",
            control: Control::Choice(|| {
                [
                    ("Off", 0.0f32),
                    ("Fast", 0.2),
                    ("Normal", 0.35),
                    ("Slow", 0.6),
                ]
                .into_iter()
                .map(|(label, v)| (label.into(), SettingChange::AnimationDuration(v)))
                .collect()
            }),
        },
        SettingDef {
            section: Section::Terminals,
            title: "Font size",
            description: "Terminal text size at 100% zoom.",
            details: "Cards keep their columns and rows, so they grow or shrink with the text.",
            control: Control::Choice(|| {
                [11.0f32, 12.0, 13.0, 14.0, 16.0]
                    .into_iter()
                    .map(|v| (format!("{v:.0}").into(), SettingChange::TerminalFontSize(v)))
                    .collect()
            }),
        },
    ]
}

/// Settings → Canvas groups: the setting each one starts with.
fn group_start(title: &str) -> Option<&'static str> {
    match title {
        "Turns shown per branch" => Some("Branches"),
        "Canvas grid" => Some("Look"),
        "Zoom sensitivity" => Some("Zoom"),
        "Intro animation" => Some("Motion"),
        _ => None,
    }
}

pub struct SettingsOverlay {
    focus_handle: FocusHandle,
    section: Section,
    /// The shortcut waiting for its new keys (Settings → Keybindings).
    recording: Option<&'static str>,
    /// What the last shortcut change did ("⌘K moved from Command palette")
    /// or why a key was refused.
    key_notice: Option<SharedString>,
    /// Catches keys before bindings run while `recording`, so pressing a
    /// key that's already a shortcut records it instead of running it.
    _intercept: gpui::Subscription,
    /// Redraws as an agent download moves along, and as the agent's status
    /// changes (Settings is its own window: the board's redraws don't reach
    /// it).
    _download: gpui::Subscription,
    _agent: gpui::Subscription,
    _updates: gpui::Subscription,
    /// The page's scroll, to show when there's more below.
    scroll: gpui::ScrollHandle,
    /// What the last frame showed: more below the fold.
    more_below: bool,
    /// Settings whose "More" is open (by title).
    open_details: std::collections::HashSet<&'static str>,
}

impl EventEmitter<DismissEvent> for SettingsOverlay {}

impl Focusable for SettingsOverlay {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

type ClickHandler = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>;

/// A "More" disclosure under a setting's one line: its details, and
/// whether they're showing.
pub struct More {
    title: &'static str,
    text: &'static str,
    open: bool,
    on_toggle: ClickHandler,
}

const AGENT_TITLE: &str = "Agent";
const AGENT_DETAILS: &str = "Any ACP (Agent Client Protocol) agent works: Choose… its program. overhead looks in this order: $OVERHEAD_AGENT if it's set, your choice here, then claude-agent-acp on your PATH (or in /opt/homebrew/bin, /usr/local/bin or ~/.local/bin).\n\nLocal models: the Claude adapter talks to any Anthropic-compatible server, such as Ollama 0.14 or later. Start overhead with ANTHROPIC_BASE_URL set to it (the repository's scripts/with-ollama.sh does this and maps every model name to your local model). The top bar then says \"via\" that server, and costs, being list-price guesses, are hidden.";

impl SettingsOverlay {
    /// The "More" disclosure for setting `title`.
    fn more(&self, title: &'static str, text: &'static str, cx: &Context<Self>) -> More {
        More {
            title,
            text,
            open: self.open_details.contains(title),
            on_toggle: Box::new(cx.listener(
                move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                    // The row under it toggles the setting itself.
                    cx.stop_propagation();
                    if !this.open_details.remove(title) {
                        this.open_details.insert(title);
                    }
                    cx.notify();
                },
            )),
        }
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        let this = cx.entity().downgrade();
        let intercept = cx.intercept_keystrokes(move |event, window, cx| {
            let keystroke = event.keystroke.clone();
            let took = this
                .update(cx, |this, cx| this.record(keystroke, window, cx))
                .unwrap_or(false);
            if took {
                cx.stop_propagation();
            }
        });
        cx.default_global::<AgentDownload>();
        let download = cx.observe_global::<AgentDownload>(|_, cx| cx.notify());
        cx.default_global::<AgentInfo>();
        let agent = cx.observe_global::<AgentInfo>(|_, cx| cx.notify());
        cx.default_global::<AgentUpdates>();
        let updates = cx.observe_global::<AgentUpdates>(|_, cx| cx.notify());
        check_agent_updates(cx);
        Self {
            _download: download,
            _agent: agent,
            _updates: updates,
            focus_handle: cx.focus_handle(),
            section: Section::General,
            recording: None,
            key_notice: None,
            _intercept: intercept,
            scroll: gpui::ScrollHandle::new(),
            more_below: false,
            open_details: Default::default(),
        }
    }

    /// A key pressed while a shortcut is recording; false when nothing is.
    fn record(
        &mut self,
        keystroke: gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self.recording else {
            return false;
        };
        let m = keystroke.modifiers;
        let plain = !(m.platform || m.control || m.alt || m.shift || m.function);
        if plain && keystroke.key == "escape" {
            self.recording = None;
            self.key_notice = None;
            cx.notify();
            return true;
        }
        let keys = crate::keymap::spell(&keystroke);
        match crate::keymap::check(&keys) {
            Err(why) => self.key_notice = Some(why.into()),
            Ok(_) => {
                let settings = cx.global::<Settings>();
                self.key_notice =
                    crate::keymap::conflict(id, &keys, &settings.keybindings).map(|other| {
                        format!("{} moved from {other}", crate::keymap::display(&keys)).into()
                    });
                self.recording = None;
                window.dispatch_action(
                    Box::new(UpdateSetting(SettingChange::Shortcut(
                        id,
                        crate::keymap::KeyChange::Set(keys),
                    ))),
                    cx,
                );
            }
        }
        cx.notify();
        true
    }

    fn dismiss(&mut self, _: &CloseSettings, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }

    fn render_section(
        &self,
        theme: &Theme,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let demo = cx.try_global::<AgentInfo>().is_some_and(|i| i.demo);
        match self.section {
            Section::Keybindings => self.render_keys(theme, settings, cx),
            section => div()
                .flex()
                .flex_col()
                .gap_5()
                .when(section == Section::Agents, |d| {
                    let more = self.more(AGENT_TITLE, AGENT_DETAILS, cx);
                    d.child(render_agent_choice(settings, theme, more, cx))
                })
                .children(
                    definitions()
                        .into_iter()
                        .filter(|d| d.section == section)
                        .filter(|d| demo || !d.demo_only())
                        .enumerate()
                        .flat_map(|(i, def)| {
                            // A subheading where a group starts (Canvas has
                            // a dozen settings; one list was a wall).
                            let heading = group_start(def.title).map(|name| {
                                div()
                                    .pt(px(if i == 0 { 0. } else { 8. }))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_muted)
                                    .child(name)
                                    .into_any_element()
                            });
                            let more = (!def.details.is_empty())
                                .then(|| self.more(def.title, def.details, cx));
                            heading.into_iter().chain(std::iter::once(
                                render_setting(i, &def, settings, theme, more).into_any_element(),
                            ))
                        }),
                )
                .into_any_element(),
        }
    }
}

impl SettingsOverlay {
    /// Settings → Keybindings: every changeable shortcut. Click one, press
    /// the new keys; a key another shortcut had moves to this one.
    fn render_keys(
        &self,
        theme: &Theme,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use crate::keymap::{self, KeyChange};
        let changed = !settings.keybindings.is_empty();
        let link = |id: ElementId, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .text_xs()
                .text_color(theme.text_muted)
                .cursor_pointer()
                .hover(|d| d.text_color(theme.text))
                .child(label)
        };
        let rows = keymap::shortcuts().into_iter().map(|s| {
            let id = s.id;
            let keys = keymap::effective(&s, &settings.keybindings);
            let recording = self.recording == Some(id);
            let overridden = settings.keybindings.contains_key(id);
            let shown: SharedString = if recording {
                "Press keys…".into()
            } else if keys.is_empty() {
                "None".into()
            } else {
                keys.iter()
                    .map(|k| keymap::display(k))
                    .collect::<Vec<_>>()
                    .join("  ")
                    .into()
            };
            let chip = div()
                .id(SharedString::from(format!("key-{id}")))
                .flex_none()
                .px_2()
                .rounded_sm()
                .border_1()
                .border_color(if recording {
                    theme.accent
                } else {
                    theme.surface_raised
                })
                .bg(theme.surface_raised)
                .text_color(if keys.is_empty() && !recording {
                    theme.text_faint
                } else {
                    theme.text_muted
                })
                .cursor_pointer()
                .hover(|d| d.border_color(theme.accent))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.recording = if this.recording == Some(id) {
                        None
                    } else {
                        Some(id)
                    };
                    this.key_notice = None;
                    cx.notify();
                }))
                .child(shown);
            let label = div()
                .flex_1()
                .min_w_0()
                .flex()
                .gap_2()
                .items_baseline()
                .child(div().text_color(theme.text).child(s.label))
                .when(s.context == Some("Terminal"), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(theme.text_faint)
                            .child("in a terminal"),
                    )
                });
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_sm()
                        .child(label)
                        .when(overridden && !recording, |d| {
                            d.child(
                                link(SharedString::from(format!("reset-{id}")).into(), "Reset")
                                    .on_click(dispatch(UpdateSetting(SettingChange::Shortcut(
                                        id,
                                        KeyChange::Reset,
                                    )))),
                            )
                        })
                        .child(chip),
                )
                .when(recording, |d| {
                    d.child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_3()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child("Press the new shortcut · esc cancels")
                            .when(!keys.is_empty(), |d| {
                                d.child(
                                    link(
                                        SharedString::from(format!("remove-{id}")).into(),
                                        "Remove it",
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.recording = None;
                                            window.dispatch_action(
                                                Box::new(UpdateSetting(SettingChange::Shortcut(
                                                    id,
                                                    KeyChange::Remove,
                                                ))),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            }),
                    )
                })
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_4()
                    .child(div().flex_1().min_w_0().child(heading(
                        "Keybindings",
                        if cfg!(target_os = "macos") {
                            "Click a shortcut, then press the new keys. Shortcuts need ⌘ or ⌃. While you type, text keys like ⌘A, ⌘C and ⌘V edit the text."
                        } else {
                            "Click a shortcut, then press the new keys. Shortcuts need Ctrl or Super. While you type, text keys like Ctrl+A, Ctrl+C and Ctrl+V edit the text."
                        },
                        theme,
                    )))
                    .when(changed, |d| {
                        d.child(
                            link("reset-all-keys".into(), "Reset all").on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.recording = None;
                                    this.key_notice = None;
                                    window.dispatch_action(
                                        Box::new(UpdateSetting(SettingChange::ResetShortcuts)),
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            )
            .when_some(self.key_notice.clone(), |d, notice| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(theme.surface)
                        .text_sm()
                        .text_color(theme.text)
                        .child(notice),
                )
            })
            .children(rows)
            .child({
                // Keys of the composer itself (not changeable here).
                let fixed = |label: &'static str, keys: String| {
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_sm()
                        .child(div().flex_1().text_color(theme.text).child(label))
                        .child(
                            div()
                                .flex_none()
                                .px_2()
                                .rounded_sm()
                                .bg(theme.surface_raised)
                                .text_color(theme.text_faint)
                                .child(keys),
                        )
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child("While typing a reply (fixed)"),
                    )
                    .child(fixed(
                        "Send (queued while the agent works)",
                        keymap::display("enter"),
                    ))
                    .child(fixed(
                        "Steer the running turn",
                        keymap::display(&keymap::text_key("cmd-enter")),
                    ))
                    .child(fixed("New line", keymap::display("shift-enter")))
                    .child(fixed("Back to the canvas", keymap::display("escape")))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_sm()
                    .child(div().text_color(theme.text).child("Zoom at cursor / pan"))
                    .child(div().text_color(theme.text_muted).child("scroll / drag")),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_sm()
                    .child(
                        div()
                            .text_color(theme.text)
                            .child("Move between branches (plan steps, in a plan)"),
                    )
                    .child(div().text_color(theme.text_muted).child("← ↑ → ↓")),
            )
            .into_any_element()
    }
}

/// Settings → Agents → "Download the Claude adapter" (or "Update"), while
/// it runs or after it failed. App-wide, so closing Settings doesn't lose it.
#[derive(Clone, Default)]
pub enum AgentDownload {
    #[default]
    Idle,
    Running {
        done: u64,
        total: Option<u64>,
    },
    Failed(String),
}

impl Global for AgentDownload {}

/// The latest Claude adapter release, as last asked of GitHub (at startup
/// and when Settings opens, at most hourly).
#[derive(Clone, Default)]
pub struct AgentUpdates {
    pub latest: Option<crate::agent_download::Release>,
    checked: Option<std::time::Instant>,
    checking: bool,
    /// The update already announced in the top bar (once per run).
    announced: Option<String>,
}

impl Global for AgentUpdates {}

/// The downloaded adapter version the agent setting points at, if any.
fn chosen_download(settings: &Settings) -> Option<(std::path::PathBuf, String)> {
    let data_dir = crate::persist::data_dir()?;
    let chosen = std::path::PathBuf::from(settings.agent_command.as_deref()?);
    let tag = crate::agent_download::managed_version(&data_dir, &chosen)?;
    Some((chosen, tag))
}

/// A newer release than the downloaded adapter in use: (installed, latest).
fn agent_update(cx: &App) -> Option<(String, String)> {
    let (_, current) = chosen_download(cx.global::<Settings>())?;
    let latest = cx.try_global::<AgentUpdates>()?.latest.as_ref()?;
    crate::agent_download::newer(&latest.tag, &current).then(|| (current, latest.tag.clone()))
}

/// The version the running agent reported, when it's the Claude adapter
/// ("running · Claude Agent 0.113.0" → "0.113.0"; v2 adds " · ACP v2").
pub fn running_claude_version(status: &str) -> Option<String> {
    let name = status.strip_prefix("running · ")?.split(" · ").next()?;
    if !name.starts_with("Claude") {
        return None;
    }
    let version = name.rsplit(' ').next()?;
    crate::agent_download::version(version)?;
    Some(version.to_string())
}

/// A Claude adapter overhead didn't download (found on PATH, chosen in
/// Settings, `$OVERHEAD_AGENT`) older than the latest release:
/// (running, latest). It used to be used without a word while the latest
/// was offered just below it.
fn outside_update(cx: &App) -> Option<(String, String)> {
    if chosen_download(cx.global::<Settings>()).is_some() {
        return None;
    }
    let info = cx.try_global::<AgentInfo>().filter(|i| !i.demo)?;
    let running = running_claude_version(&info.status)?;
    let latest = cx.try_global::<AgentUpdates>()?.latest.as_ref()?;
    crate::agent_download::newer(&latest.tag, &running).then(|| (running, latest.tag.clone()))
}

/// Say once per run in the top bar that a newer Claude adapter is out,
/// for the downloaded one in use or one from elsewhere. Called when the
/// release check finishes and when the agent reports its version.
pub fn announce_agent_update(cx: &mut App) {
    let (current, latest, how) = if let Some((c, l)) = agent_update(cx) {
        (c, l, "Update")
    } else if let Some((c, l)) = outside_update(cx) {
        (c, l, "Download")
    } else {
        return;
    };
    if cx.default_global::<AgentUpdates>().announced.as_deref() == Some(&latest) {
        return;
    }
    // Not a sentence across the top bar (on a fresh install it was the
    // first thing anyone read): the agent's name there gains a quiet
    // "update" link (`available_update`). Just let windows redraw.
    let _ = (current, how);
    cx.global_mut::<AgentUpdates>().announced = Some(latest);
    cx.refresh_windows();
}

/// A newer Claude adapter than the one in use: (current, latest, what the
/// Settings → Agents button does: "Update" or "Download").
pub fn available_update(cx: &App) -> Option<(String, String, &'static str)> {
    agent_update(cx)
        .map(|(c, l)| (c, l, "Update"))
        .or_else(|| outside_update(cx).map(|(c, l)| (c, l, "Download")))
}

/// Open Settings on one section (the window if it's closed, else that
/// section in it).
pub fn open_window_at(cx: &mut App, section: Section) {
    open_window(cx);
    if let Some(handle) = cx.try_global::<SettingsWindow>().map(|w| w.0) {
        let _ = handle.update(cx, |view, _, cx| {
            view.section = section;
            cx.notify();
        });
    }
}

/// At startup (real repos): drop downloaded adapter versions the agent no
/// longer uses, and look for a newer one.
pub fn start_agent_upkeep(cx: &mut App) {
    if let (Some(data_dir), Some((chosen, _))) = (
        crate::persist::data_dir(),
        chosen_download(cx.global::<Settings>()),
    ) {
        crate::agent_download::prune(&data_dir, &chosen);
    }
    check_agent_updates(cx);
}

/// Ask GitHub for the latest release (off the UI thread), unless asked in
/// the last hour; announce an update for the downloaded adapter in use.
pub fn check_agent_updates(cx: &mut App) {
    const EVERY: std::time::Duration = std::time::Duration::from_secs(3600);
    if crate::agent_download::asset_name().is_none() {
        return;
    }
    let updates = cx.default_global::<AgentUpdates>();
    if updates.checking || updates.checked.is_some_and(|t| t.elapsed() < EVERY) {
        return;
    }
    updates.checking = true;
    let result = std::sync::Arc::new(std::sync::Mutex::new(None));
    {
        let result = result.clone();
        std::thread::Builder::new()
            .name("agent-update-check".into())
            .spawn(move || *result.lock().unwrap() = Some(crate::agent_download::latest()))
            .ok();
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let Some(found) = result.lock().unwrap().take() else {
                continue;
            };
            let _ = cx.update(|cx| {
                let mut updates = cx.global::<AgentUpdates>().clone();
                updates.checking = false;
                updates.checked = Some(std::time::Instant::now());
                match found {
                    Ok(release) => updates.latest = Some(release),
                    // Offline or rate-limited: try again next time.
                    Err(e) => eprintln!("overhead: {e}"),
                }
                cx.set_global(updates);
                announce_agent_update(cx);
            });
            break;
        }
    })
    .detach();
}

/// Download the latest Claude adapter into the data folder (off the UI
/// thread), make it the agent (which restarts it), then remove the
/// versions it replaced.
fn start_agent_download(cx: &mut App) {
    if matches!(
        cx.try_global::<AgentDownload>(),
        Some(AgentDownload::Running { .. })
    ) {
        return;
    }
    let Some(data_dir) = crate::persist::data_dir() else {
        cx.set_global(AgentDownload::Failed(
            "overhead has no data folder to put it in".into(),
        ));
        return;
    };
    let known = cx
        .try_global::<AgentUpdates>()
        .and_then(|u| u.latest.clone());
    cx.set_global(AgentDownload::Running {
        done: 0,
        total: known.as_ref().map(|r| r.size).filter(|s| *s > 0),
    });
    let progress = std::sync::Arc::new(std::sync::Mutex::new((0u64, None::<u64>)));
    let result = std::sync::Arc::new(std::sync::Mutex::new(None));
    {
        let (progress, result, data_dir) = (progress.clone(), result.clone(), data_dir.clone());
        std::thread::Builder::new()
            .name("agent-download".into())
            .spawn(move || {
                let report = move |done, total| *progress.lock().unwrap() = (done, total);
                let outcome = known
                    .map_or_else(crate::agent_download::latest, Ok)
                    .and_then(|release| {
                        crate::agent_download::download(&data_dir, &release, &report)
                            .map(|path| (release, path))
                    });
                *result.lock().unwrap() = Some(outcome);
            })
            .ok();
    }
    cx.spawn(async move |cx| {
        // Once it's the agent, the versions it replaced go.
        let mut switched: Option<(std::path::PathBuf, u32)> = None;
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            if let Some((path, ticks)) = switched.as_mut() {
                let chosen = cx
                    .update(|cx| cx.global::<Settings>().agent_command.clone())
                    .ok()
                    .flatten();
                if chosen.as_deref() == Some(&*path.to_string_lossy()) {
                    crate::agent_download::prune(&data_dir, path);
                    break;
                }
                // Refused (agents were working): keep everything.
                *ticks += 1;
                if *ticks > 20 {
                    break;
                }
                continue;
            }
            let finished = result.lock().unwrap().take();
            let (done, total) = *progress.lock().unwrap();
            let next = cx.update(|cx| match finished {
                None => {
                    cx.set_global(AgentDownload::Running { done, total });
                    None
                }
                Some(Ok((release, path))) => {
                    cx.set_global(AgentDownload::Idle);
                    let mut updates = cx.default_global::<AgentUpdates>().clone();
                    updates.latest = Some(release);
                    cx.set_global(updates);
                    cx.dispatch_action(&UpdateSetting(SettingChange::AgentCommand(Some(
                        path.display().to_string(),
                    ))));
                    Some(Some(path))
                }
                Some(Err(e)) => {
                    cx.set_global(AgentDownload::Failed(e));
                    Some(None)
                }
            });
            match next {
                Ok(None) => {}
                Ok(Some(Some(path))) => switched = Some((path, 0)),
                _ => break,
            }
        }
    })
    .detach();
}

/// Settings → Agents: which agent runs, where it came from, its status,
/// and ways to choose, download or update one.
fn render_agent_choice(
    settings: &Settings,
    theme: &Theme,
    more: More,
    cx: &App,
) -> gpui::AnyElement {
    let info = cx.try_global::<AgentInfo>().cloned().unwrap_or_default();
    let button = |id: &'static str, label: SharedString| {
        div()
            .id(id)
            .px_2()
            .py(px(2.))
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .text_sm()
            .text_color(theme.text_muted)
            .cursor_pointer()
            .hover(|d| d.border_color(theme.accent))
            .child(label)
    };
    let mono = |text: String, color| {
        div()
            .text_xs()
            .font_family(crate::text::mono_font())
            .text_color(color)
            .overflow_hidden()
            .child(text)
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .group("setting")
                .flex()
                .flex_col()
                .child(label_block(
                    AGENT_TITLE,
                    "The coding agent overhead runs: the Claude adapter by default, or any ACP agent (Choose…). Switching restarts it; saved branches pick up where they were.",
                    theme,
                ))
                .child(more_block(more, theme)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_md()
                .bg(theme.surface_raised)
                .when_some(info.path.clone(), |d, path| {
                    d.child(mono(crate::repo::tilde(&path), theme.text))
                })
                // Where it came from and how it's doing, as one line.
                .when(!info.source.is_empty() || !info.status.is_empty(), |d| {
                    let source = if info.demo {
                        "Demo agent (simulated)".to_string()
                    } else if info.source.is_empty() {
                        String::new()
                    } else {
                        format!("From {}", info.source)
                    };
                    let status = info
                        .status
                        .trim_end_matches(" · demo")
                        .to_string();
                    let line = match (source.is_empty(), status.is_empty() || info.error.is_some()) {
                        (false, false) => format!("{source} · {status}"),
                        (false, true) => source,
                        (true, false) => status,
                        (true, true) => String::new(),
                    };
                    d.when(!line.is_empty(), |d| {
                        d.child(div().text_xs().text_color(theme.text_muted).child(line))
                    })
                })
                .when_some(info.error.clone(), |d, e| {
                    // The top bar's "choose one in Settings → Agents", said
                    // where you already are.
                    let e = if e.starts_with("No agent yet") {
                        "No agent yet: choose one, or download the Claude adapter".to_string()
                    } else {
                        e
                    };
                    d.child(
                        div()
                            .text_xs()
                            .text_color(theme.status(crate::model::Status::Failed))
                            .child(e),
                    )
                }),
        )
        .when(!info.demo, |d| {
            d.child(
                div()
                    .flex()
                    .gap_2()
                    .child(button("agent-choose", "Choose…".into()).on_click(
                        |_, _, cx| {
                            let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
                                files: true,
                                directories: false,
                                multiple: false,
                                prompt: Some("Use as agent".into()),
                            });
                            cx.spawn(async move |cx| {
                                if let Ok(Ok(Some(paths))) = paths.await
                                    && let Some(path) = paths.into_iter().next()
                                {
                                    let change = SettingChange::AgentCommand(Some(
                                        path.display().to_string(),
                                    ));
                                    let _ = cx.update(|cx| cx.dispatch_action(&UpdateSetting(change)));
                                }
                            })
                            .detach();
                        },
                    ))
                    .when(settings.agent_command.is_some(), |d| {
                        d.child(button("agent-default", "Use default".into()).on_click(
                            dispatch(UpdateSetting(SettingChange::AgentCommand(None))),
                        ))
                    })
                    .children(download_button(settings, &button, cx)),
            )
            .children(download_note(settings, theme, cx))
        })
        // Local models, said where people look for "which model": the
        // Claude adapter works with any Anthropic-compatible server.
        .child(
            div()
                .text_xs()
                .text_color(theme.text_muted)
                .child(match crate::backend::model_server() {
                    Some(host) => format!(
                        "Models come from the server at {host} (ANTHROPIC_BASE_URL), not \
                         Anthropic's; costs are hidden since they'd be guesses."
                    ),
                    None => "Local model? Start overhead with ANTHROPIC_BASE_URL set to an \
                             Anthropic-compatible server, such as Ollama 0.14+ \
                             (scripts/with-ollama.sh in the repository does this)."
                        .to_string(),
                }),
        )
        .into_any_element()
}

/// "Download the Claude adapter" (always the latest), "Update the Claude
/// adapter (old → new)", its progress, or "Use the downloaded…" when one
/// is there but another agent is chosen. None when the downloaded adapter
/// in use is current, or there's no build for this platform.
fn download_button(
    settings: &Settings,
    button: &dyn Fn(&'static str, SharedString) -> gpui::Stateful<gpui::Div>,
    cx: &App,
) -> Option<gpui::AnyElement> {
    crate::agent_download::asset_name()?;
    let data_dir = crate::persist::data_dir()?;
    let state = cx
        .try_global::<AgentDownload>()
        .cloned()
        .unwrap_or_default();
    let latest = cx
        .try_global::<AgentUpdates>()
        .and_then(|u| u.latest.clone());
    if let AgentDownload::Running { done, total } = state {
        let label = match total.filter(|t| *t > 0) {
            Some(t) => format!("Downloading… {}%", done * 100 / t),
            None => format!("Downloading… {:.0} MB", done as f64 / 1_048_576.),
        };
        return Some(
            div()
                .px_2()
                .py(px(2.))
                .text_sm()
                .text_color(cx.global::<Theme>().text_muted)
                .child(label)
                .into_any_element(),
        );
    }
    let download = |label: String| {
        button("agent-download", label.into())
            .on_click(|_, _, cx| start_agent_download(cx))
            .into_any_element()
    };
    if let Some((_, current)) = chosen_download(settings) {
        // In use: offer the update when there's one.
        return agent_update(cx)
            .map(|(_, new)| download(format!("Update the Claude adapter ({current} → {new})")));
    }
    let failed = matches!(state, AgentDownload::Failed(_));
    match crate::agent_download::downloaded(&data_dir)
        .into_iter()
        .next()
    {
        // One is here and nothing newer is known: just use it.
        Some((tag, path))
            if !failed
                && latest
                    .as_ref()
                    .is_none_or(|l| !crate::agent_download::newer(&l.tag, &tag)) =>
        {
            Some(
                button(
                    "agent-use-downloaded",
                    format!("Use the downloaded Claude adapter ({tag})").into(),
                )
                .on_click(dispatch(UpdateSetting(SettingChange::AgentCommand(Some(
                    path.display().to_string(),
                )))))
                .into_any_element(),
            )
        }
        _ if failed => Some(download("Try the download again".into())),
        _ => {
            let size = latest
                .as_ref()
                .map(|l| l.size)
                .filter(|s| *s > 0)
                .map_or("~200 MB".to_string(), |s| format!("{} MB", s / 1_048_576));
            Some(download(match outside_update(cx) {
                Some((_, new)) => format!("Download {new} and use it ({size})"),
                None => format!("Download the Claude adapter ({size})"),
            }))
        }
    }
}

/// Under the buttons: why a download failed, what it gets you, or whether
/// the downloaded adapter in use is current.
fn download_note(settings: &Settings, theme: &Theme, cx: &App) -> Option<gpui::AnyElement> {
    crate::agent_download::asset_name()?;
    let data_dir = crate::persist::data_dir()?;
    let note = |text: String, color| {
        div()
            .text_xs()
            .text_color(color)
            .child(text)
            .into_any_element()
    };
    let latest = cx
        .try_global::<AgentUpdates>()
        .and_then(|u| u.latest.clone());
    let tag = latest
        .as_ref()
        .map_or(String::new(), |l| format!(" {}", l.tag));
    match cx.try_global::<AgentDownload>()? {
        AgentDownload::Failed(e) => Some(note(e.clone(), theme.status(crate::model::Status::Failed))),
        AgentDownload::Running { .. } => Some(note(
            format!("Claude ACP adapter{tag} with the Claude CLI it runs, checked against the checksum GitHub publishes for it."),
            theme.text_muted,
        )),
        AgentDownload::Idle => match chosen_download(settings) {
            Some((_, current)) => Some(note(
                match agent_update(cx) {
                    Some((_, new)) => format!("{new} is out. Updating restarts the agent (not while agents are working)."),
                    None if latest.is_some() => format!("The downloaded Claude adapter, {current}: up to date."),
                    None => format!("The downloaded Claude adapter, {current}."),
                },
                theme.text_muted,
            )),
            None => match outside_update(cx) {
                Some((current, new)) => Some(note(
                    format!("This Claude adapter is {current}; {new} is out. Downloading puts {new} in overhead's data folder and switches to it; the one you have now is left where it is."),
                    // Neutral: amber means an agent is waiting on you.
                    theme.text,
                )),
                None => crate::agent_download::downloaded(&data_dir).is_empty().then(|| {
                    note(
                        format!("The latest Claude ACP adapter{tag} with the Claude CLI it runs, into overhead's data folder. Sign in with Claude once if you haven't."),
                        theme.text_muted,
                    )
                }),
            },
        },
    }
}

fn dispatch(action: impl Action) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx)
}

fn render_setting(
    index: usize,
    def: &SettingDef,
    settings: &Settings,
    theme: &Theme,
    more: Option<More>,
) -> gpui::AnyElement {
    let label = div()
        .group("setting")
        .flex()
        .flex_col()
        .child(label_block(def.title, def.description, theme))
        .children(more.map(|m| more_block(m, theme)));
    match def.control {
        Control::Toggle(field) => {
            let value = settings.get_bool(field);
            let track = if value {
                theme.accent
            } else {
                theme.border_strong
            };
            div()
                .id(("setting", index))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .gap_4()
                .on_click(dispatch(UpdateSetting(SettingChange::Toggle(field))))
                // Long descriptions wrap; the switch keeps its size.
                .child(div().flex_1().min_w_0().child(label))
                .child(
                    div()
                        .flex_none()
                        .w(px(34.))
                        .h(px(20.))
                        .rounded_full()
                        .bg(track)
                        .p(px(2.))
                        .flex()
                        .when(value, |d| d.justify_end())
                        // On, the knob takes the card's ground: it stands
                        // out against the accent track in either theme.
                        .child(div().size(px(16.)).rounded_full().bg(if value {
                            theme.surface
                        } else {
                            theme.text
                        })),
                )
                .into_any_element()
        }
        Control::Choice(options) => {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(label)
                .child(
                    div().flex().flex_wrap().gap_2().children(
                        options()
                            .into_iter()
                            .enumerate()
                            .map(|(j, (label, change))| {
                                let active = settings.is_current(&change);
                                chip(
                                    SharedString::from(format!("setting-{index}-{j}")),
                                    label,
                                    active,
                                    theme,
                                    dispatch(UpdateSetting(change)),
                                )
                            }),
                    ),
                )
                .into_any_element()
        }
    }
}

impl SettingsOverlay {
    /// Whether the page goes on below what shows (as last laid out).
    fn scrolls_further(&self) -> bool {
        let max = f32::from(self.scroll.max_offset().height);
        let at = -f32::from(self.scroll.offset().y);
        max > 1. && at < max - 1.
    }
}

impl Render for SettingsOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let settings = cx.global::<Settings>().clone();

        let nav = div()
            .w(px(180.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.surface)
            // No "Settings" heading: the window's title already says it.
            .children(Section::ALL.into_iter().map(|section| {
                let active = section == self.section;
                div()
                    .id(SharedString::from(section.label()))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_sm()
                    .cursor_pointer()
                    .text_color(if active { theme.text } else { theme.text_muted })
                    .when(active, |d| d.bg(theme.surface_raised))
                    .hover(|d| d.bg(theme.surface_raised))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // Each page opens at its top (the last page's scroll
                        // used to carry over).
                        if this.section != section {
                            this.scroll.set_offset(gpui::point(px(0.), px(0.)));
                        }
                        this.section = section;
                        this.recording = None;
                        this.key_notice = None;
                        cx.notify();
                    }))
                    .child(section.label())
            }));

        // The fade follows the page: after each frame lays out (a new page,
        // a row opening, a scroll), look again and redraw only if the
        // answer changed, so this settles instead of redrawing forever.
        let more_below = self.more_below;
        cx.on_next_frame(window, |this, _, cx| {
            let now = this.scrolls_further();
            if now != this.more_below {
                this.more_below = now;
                cx.notify();
            }
        });
        div()
            .id("settings")
            .key_context("SettingsOverlay")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::dismiss))
            // Keep keys (esc, ⌘W) here after a click on a row or button.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, _| this.focus_handle.focus(window)),
            )
            .size_full()
            .flex()
            .bg(theme.background)
            .text_color(theme.text)
            .child(nav)
            .child(
                div()
                    .id("settings-content")
                    .relative()
                    .flex_1()
                    // Bounded width, so long descriptions wrap.
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().h(px(16.)))
                    .child(
                        div()
                            .id("settings-scroll")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            // Scrolling to the end takes the fade away.
                            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
                            .px_6()
                            .pb_6()
                            .child(self.render_section(&theme, &settings, cx)),
                    )
                    // More below the fold: the page fades out at the bottom
                    // (a cut-off row alone didn't say the page scrolls).
                    .when(more_below, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(40.))
                                .bg(gpui::linear_gradient(
                                    180.,
                                    gpui::linear_color_stop(theme.background.opacity(0.), 0.),
                                    gpui::linear_color_stop(theme.background, 1.),
                                )),
                        )
                    }),
            )
    }
}

/// The open Settings window, if any.
struct SettingsWindow(gpui::WindowHandle<SettingsOverlay>);

impl Global for SettingsWindow {}

/// ⌘, and Settings…: a window of its own (a Mac app's settings are), so the
/// board stays in view and reacts as settings change. Already open: brought
/// to the front.
pub fn open_window(cx: &mut App) {
    if let Some(handle) = cx.try_global::<SettingsWindow>().map(|w| w.0)
        && handle
            .update(cx, |view, window, _| {
                window.activate_window();
                view.focus_handle.focus(window);
            })
            .is_ok()
    {
        return;
    }
    let bounds = gpui::Bounds::centered(None, gpui::size(px(820.), px(600.)), cx);
    let opened = cx.open_window(
        gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Settings".into()),
                ..Default::default()
            }),
            window_min_size: Some(gpui::size(px(640.), px(400.))),
            ..Default::default()
        },
        |window, cx| {
            let view = cx.new(SettingsOverlay::new);
            view.focus_handle(cx).focus(window);
            view
        },
    );
    match opened {
        Ok(handle) => cx.set_global(SettingsWindow(handle)),
        Err(e) => eprintln!("overhead: couldn't open settings: {e}"),
    }
}

/// Whether `window` is the Settings window (closing the board's window
/// quits even while Settings is open).
pub fn is_settings_window(window: gpui::AnyWindowHandle) -> bool {
    window.downcast::<SettingsOverlay>().is_some()
}

fn heading(title: &str, subtitle: &str, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_lg()
                .text_color(theme.text)
                .child(title.to_string()),
        )
        .child(
            div()
                .text_sm()
                .text_color(theme.text_muted)
                .child(subtitle.to_string()),
        )
}

/// "More ▸" under a setting's line; open, its details below it. Closed,
/// it shows only while the pointer is over its setting (a "More" under
/// every line was noise); its room stays, so nothing jumps.
fn more_block(more: More, theme: &Theme) -> gpui::AnyElement {
    let faint = theme.text_faint;
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .id(SharedString::from(format!("more-{}", more.title)))
                .text_xs()
                .text_color(if more.open {
                    faint
                } else {
                    gpui::transparent_black()
                })
                .group_hover("setting", move |s| s.text_color(faint))
                .cursor_pointer()
                .hover(|d| d.text_color(theme.accent))
                .on_click(move |e, window, cx| (more.on_toggle)(e, window, cx))
                .child(if more.open { "Less ▾" } else { "More ▸" }),
        )
        .when(more.open, |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(more.text),
            )
        })
        .into_any_element()
}

fn label_block(title: &str, subtitle: &str, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .text_sm()
                .text_color(theme.text)
                .child(title.to_string()),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.text_muted)
                .child(subtitle.to_string()),
        )
}

pub(crate) fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .text_sm()
        .cursor_pointer()
        .border_color(if active { theme.accent } else { theme.border })
        .text_color(if active { theme.text } else { theme.text_muted })
        .when(active, |d| d.bg(theme.surface_raised))
        .hover(|d| d.border_color(theme.border_strong))
        .on_click(on_click)
        .child(label.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_running_claude_adapter_says_its_version() {
        let v = |s: &str| running_claude_version(s);
        assert_eq!(
            v("running · Claude Agent 0.113.0").as_deref(),
            Some("0.113.0")
        );
        assert_eq!(
            v("running · Claude Agent 0.115.0 · ACP v2").as_deref(),
            Some("0.115.0")
        );
        // Not running, not Claude, or no version: nothing to compare.
        assert_eq!(v("starting…"), None);
        assert_eq!(v("running · Codex 1.2.0"), None);
        assert_eq!(v("running · agent"), None);
    }

    #[test]
    fn titles_on_hover_default_on_and_toggle() {
        // Older settings files have no hover_titles: it defaults on.
        let s: Settings = toml::from_str("show_grid = false").unwrap();
        assert!(s.hover_titles);
        let mut s = Settings::default();
        s.apply(&SettingChange::Toggle(BoolSetting::HoverTitles));
        assert!(!s.hover_titles);
        assert!(!s.get_bool(BoolSetting::HoverTitles));
    }

    #[test]
    fn agent_command_is_optional_and_blank_means_default() {
        // Older settings files have no agent_command.
        let s: Settings = toml::from_str("show_grid = false").unwrap();
        assert_eq!(s.agent_command, None);
        let mut s = Settings::default();
        s.apply(&SettingChange::AgentCommand(Some("/opt/agent".into())));
        assert_eq!(s.agent_command.as_deref(), Some("/opt/agent"));
        assert!(s.is_current(&SettingChange::AgentCommand(Some("/opt/agent".into()))));
        s.apply(&SettingChange::AgentCommand(Some("  ".into())));
        assert_eq!(s.agent_command, None);
        // Not written when unset.
        assert!(!toml::to_string(&s).unwrap().contains("agent_command"));
    }

    #[test]
    fn zoom_limits_stay_ordered() {
        let mut s = Settings::default();
        s.apply(&SettingChange::MinZoom(0.5));
        s.apply(&SettingChange::MaxZoom(0.25));
        assert!(s.min_zoom <= s.max_zoom);
        assert_eq!(s.clamp_zoom(10.0), s.max_zoom);
    }

    #[test]
    fn every_choice_has_a_current_option() {
        let s = Settings::default();
        for def in definitions() {
            if let Control::Choice(options) = def.control {
                assert!(
                    options().iter().any(|(_, c)| s.is_current(c)),
                    "{} has no option matching the default",
                    def.title
                );
            }
        }
    }
}
