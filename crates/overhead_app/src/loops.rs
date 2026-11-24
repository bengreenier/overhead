//! Swarm loops: what differentiates a swarm from a single agent session.
//!
//! Every swarm has a [`LoopPlan`] (template + parameters; see NOTES.md
//! "swarm loops") and at most one [`LoopRun`]. The app drives the loop: the
//! engine here is pure. It reads and changes the [`Board`] through its normal
//! methods and returns the [`AgentCommand`]s to submit, so it's unit-tested
//! against a plain board and the `MockBackend`.
//!
//! Phase 1 implements the Ralph template: one agent step, repeated until the
//! agent's reply contains the completion marker or a guard trips.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::backend::{AgentCommand, AgentDefaults};
use crate::model::{
    AgentUpdate, Board, EntryKind, Placement, SessionBody, SessionId, Status, SwarmId, Target,
};

/// Default prompt for the Ralph template. `{{…}}` are filled per iteration.
pub const DEFAULT_PROMPT: &str = "{{goal}}\n\n\
This is iteration {{iteration}} of at most {{max_iterations}} in a loop working toward that goal. \
Work done in earlier iterations is in the repository.{{previous}}\n\n\
Make concrete progress now. When the goal is fully achieved and verified, end your reply with {{marker}}.";

pub const DEFAULT_MARKER: &str = "<promise>DONE</promise>";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoopTemplate {
    /// One agent, repeated until it says it's done.
    #[default]
    Ralph,
}

impl LoopTemplate {
    pub fn label(self) -> &'static str {
        match self {
            LoopTemplate::Ralph => "Ralph",
        }
    }
}

/// What each iteration starts from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Carry {
    /// A new session each iteration: clean context, state lives in the repo.
    #[default]
    Fresh,
    /// Keep talking in the same conversation.
    SameBranch,
    /// Fork the previous iteration's branch (the tree grows downward).
    ForkPrevious,
}

impl Carry {
    pub const ALL: [Carry; 3] = [Carry::Fresh, Carry::SameBranch, Carry::ForkPrevious];

    pub fn label(self) -> &'static str {
        match self {
            Carry::Fresh => "Fresh session each iteration",
            Carry::SameBranch => "Same conversation",
            Carry::ForkPrevious => "Fork the previous iteration",
        }
    }
}

/// When a run must stop even if the agent never says it's done.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Guards {
    pub max_iterations: u32,
    /// Total agent spend for the run.
    pub budget_usd: Option<f64>,
    pub max_minutes: Option<u32>,
    /// Stop after this many iterations in a row end with the same reply.
    pub stall_after: u32,
}

impl Default for Guards {
    fn default() -> Self {
        Guards {
            max_iterations: 5,
            budget_usd: Some(5.0),
            max_minutes: Some(60),
            stall_after: 2,
        }
    }
}

/// A swarm's loop: template + parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoopPlan {
    /// Bumped on every edit; a run records the revision each iteration used.
    pub rev: u32,
    pub template: LoopTemplate,
    pub prompt: String,
    pub carry: Carry,
    pub marker: String,
    pub guards: Guards,
    /// Model for this loop's agents (`None`: the app setting).
    pub model: Option<String>,
    /// Permission mode for this loop's agents (`None`: the app setting).
    pub mode: Option<crate::settings::AgentMode>,
}

impl Default for LoopPlan {
    fn default() -> Self {
        LoopPlan {
            rev: 1,
            template: LoopTemplate::Ralph,
            prompt: DEFAULT_PROMPT.into(),
            carry: Carry::Fresh,
            marker: DEFAULT_MARKER.into(),
            guards: Guards::default(),
            model: None,
            mode: None,
        }
    }
}

/// An edit to a swarm's loop (one action, shared by ⌘K and later the
/// planning-mode inspector).
#[derive(Clone, Debug, PartialEq)]
pub enum LoopChange {
    Goal(String),
    Prompt(String),
    Marker(String),
    Model(Option<String>),
    Mode(Option<crate::settings::AgentMode>),
    Carry(Carry),
    MaxIterations(u32),
    Budget(Option<f64>),
    TimeLimit(Option<u32>),
    StallAfter(u32),
}

impl LoopPlan {
    pub fn apply(&mut self, change: &LoopChange) {
        match change {
            LoopChange::Goal(_) => return, // lives on the swarm
            LoopChange::Prompt(p) => self.prompt = p.clone(),
            LoopChange::Marker(m) => {
                let m = m.trim();
                self.marker = if m.is_empty() {
                    DEFAULT_MARKER.into()
                } else {
                    m.into()
                };
            }
            LoopChange::Model(m) => self.model = m.clone(),
            LoopChange::Mode(m) => self.mode = *m,
            LoopChange::Carry(c) => self.carry = *c,
            LoopChange::MaxIterations(n) => self.guards.max_iterations = (*n).max(1),
            LoopChange::Budget(b) => self.guards.budget_usd = *b,
            LoopChange::TimeLimit(m) => self.guards.max_minutes = *m,
            LoopChange::StallAfter(n) => self.guards.stall_after = *n,
        }
        self.rev += 1;
    }

    /// The prompt for one iteration.
    pub fn render(&self, goal: &str, iteration: u32, previous: Option<&str>) -> String {
        let previous = previous
            .filter(|p| !p.trim().is_empty())
            .map(|p| {
                format!(
                    "\n\nThe previous iteration ended with:\n> {}",
                    excerpt(p, 400)
                )
            })
            .unwrap_or_default();
        self.prompt
            .replace("{{goal}}", goal.trim())
            .replace("{{iteration}}", &iteration.to_string())
            .replace(
                "{{max_iterations}}",
                &self.guards.max_iterations.to_string(),
            )
            .replace("{{marker}}", &self.marker)
            .replace("{{previous}}", &previous)
    }
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FinishReason {
    Completed,
    MaxIterations,
    Budget,
    TimeLimit,
    Stalled,
    Stopped,
    Error(String),
}

impl FinishReason {
    pub fn label(&self) -> String {
        match self {
            FinishReason::Completed => "done".into(),
            FinishReason::MaxIterations => "hit max iterations".into(),
            FinishReason::Budget => "hit budget".into(),
            FinishReason::TimeLimit => "hit time limit".into(),
            FinishReason::Stalled => "stalled".into(),
            FinishReason::Stopped => "stopped".into(),
            FinishReason::Error(e) => format!("error: {e}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum RunState {
    Running,
    /// No new iteration starts; the current one may still be finishing.
    Paused,
    Finished(FinishReason),
}

/// The iteration in flight.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Active {
    pub target: Target,
    pub iteration: u32,
    /// Plan revision this iteration started with (edits apply from the next).
    #[serde(default)]
    pub rev: u32,
}

/// One finished iteration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IterationRecord {
    pub iteration: u32,
    pub target: Target,
    pub rev: u32,
    pub passed: bool,
    /// The agent's last message (trimmed), for stall detection and context.
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoopRun {
    pub state: RunState,
    /// Iterations started so far.
    pub iteration: u32,
    pub placement: Placement,
    pub started_at: u64,
    pub active: Option<Active>,
    pub history: Vec<IterationRecord>,
}

impl LoopRun {
    pub fn is_running(&self) -> bool {
        self.state == RunState::Running
    }
}

/// Start, pause, resume or stop a swarm's loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopControl {
    Start,
    Pause,
    Resume,
    Stop,
}

/// What the engine needs from the app.
pub struct LoopEnv<'a> {
    pub defaults: &'a AgentDefaults,
    /// Model label for new sessions' cards.
    pub model_label: &'a str,
    /// Seconds since the Unix epoch.
    pub now: u64,
    pub cwd_for: &'a dyn Fn(&Board, SessionId) -> PathBuf,
}

fn excerpt(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut}…")
}

/// Total spend of every session the run touched.
pub fn spent(board: &Board, run: &LoopRun) -> f64 {
    let mut sessions: Vec<SessionId> = run
        .history
        .iter()
        .map(|r| r.target.session)
        .chain(run.active.iter().map(|a| a.target.session))
        .collect();
    sessions.sort_by_key(|s| s.0);
    sessions.dedup();
    sessions
        .into_iter()
        .filter_map(|id| match &board.session(id)?.body {
            SessionBody::Agent(agent) => agent.root.total_cost(),
            SessionBody::Terminal(_) => None,
        })
        // Not `sum()`: an empty f64 sum is -0.0, which prints as "$-0.00".
        .fold(0.0, |a, b| a + b)
}

/// Where a new run's sessions go: the swarm's existing worktree, else the
/// board's first (main) worktree.
fn placement_for(board: &Board, swarm: SwarmId) -> Placement {
    let worktree = board
        .sessions
        .iter()
        .find(|s| s.swarm == Some(swarm))
        .and_then(|s| s.worktree)
        .or_else(|| board.worktrees.first().map(|w| w.id));
    Placement {
        swarm: Some(swarm),
        worktree,
    }
}

/// Start/pause/resume/stop a swarm's loop.
pub fn control(
    board: &mut Board,
    swarm: SwarmId,
    action: LoopControl,
    env: &LoopEnv,
) -> Result<Vec<AgentCommand>, String> {
    let Some(s) = board.swarm(swarm) else {
        return Err("no such swarm".into());
    };
    let mut out = Vec::new();
    match action {
        LoopControl::Start => {
            if s.goal.trim().is_empty() {
                return Err("set the swarm's goal first".into());
            }
            if s.run.as_ref().is_some_and(|r| r.active.is_some()) {
                return Err("the loop is still running an iteration".into());
            }
            let placement = placement_for(board, swarm);
            board.swarm_mut(swarm).expect("checked").run = Some(LoopRun {
                state: RunState::Running,
                iteration: 0,
                placement,
                started_at: env.now,
                active: None,
                history: Vec::new(),
            });
            begin_iteration(board, swarm, env, &mut out);
        }
        LoopControl::Pause => {
            if let Some(run) = board.swarm_mut(swarm).and_then(|s| s.run.as_mut())
                && run.state == RunState::Running
            {
                run.state = RunState::Paused;
            }
        }
        LoopControl::Resume => {
            let Some(run) = board.swarm_mut(swarm).and_then(|s| s.run.as_mut()) else {
                return Err("the loop hasn't started".into());
            };
            if run.state != RunState::Paused {
                return Ok(out);
            }
            run.state = RunState::Running;
            if run.active.is_none() {
                begin_iteration(board, swarm, env, &mut out);
            }
        }
        LoopControl::Stop => {
            let Some(run) = board.swarm_mut(swarm).and_then(|s| s.run.as_mut()) else {
                return Ok(out);
            };
            if matches!(run.state, RunState::Finished(_)) {
                return Ok(out);
            }
            if let Some(active) = run.active.take() {
                out.push(AgentCommand::Interrupt {
                    target: active.target,
                });
            }
            run.state = RunState::Finished(FinishReason::Stopped);
        }
    }
    Ok(out)
}

/// Advance every running loop: notice finished iterations, enforce guards,
/// start the next iteration. Call after applying agent updates, and
/// periodically (time limits).
pub fn tick(board: &mut Board, env: &LoopEnv) -> Vec<AgentCommand> {
    let mut out = Vec::new();
    let swarms: Vec<SwarmId> = board
        .swarms
        .iter()
        .filter(|s| {
            s.run
                .as_ref()
                .is_some_and(|r| !matches!(r.state, RunState::Finished(_)))
        })
        .map(|s| s.id)
        .collect();
    for swarm in swarms {
        tick_swarm(board, swarm, env, &mut out);
    }
    out
}

fn tick_swarm(board: &mut Board, swarm: SwarmId, env: &LoopEnv, out: &mut Vec<AgentCommand>) {
    let Some(s) = board.swarm(swarm) else {
        return;
    };
    let (Some(run), plan) = (s.run.clone(), s.plan.clone()) else {
        return;
    };

    // The time limit applies mid-iteration too.
    if let Some(minutes) = plan.guards.max_minutes
        && env.now.saturating_sub(run.started_at) >= u64::from(minutes) * 60
    {
        if let Some(active) = &run.active {
            out.push(AgentCommand::Interrupt {
                target: active.target.clone(),
            });
        }
        finish(board, swarm, FinishReason::TimeLimit);
        return;
    }

    let Some(active) = run.active.clone() else {
        if run.is_running() {
            begin_iteration(board, swarm, env, out);
        }
        return;
    };
    let Some(node) = board.node(&active.target) else {
        finish(
            board,
            swarm,
            FinishReason::Error("the iteration's branch was deleted".into()),
        );
        return;
    };
    // Still working, or waiting on a human (approval / question).
    if matches!(node.status, Status::Running | Status::Blocked) {
        return;
    }
    let summary = node
        .entries
        .iter()
        .rev()
        .find(|e| e.kind == EntryKind::Message)
        .map(|e| e.text.trim().to_string())
        .unwrap_or_default();
    let passed = node.status != Status::Failed && summary.contains(plan.marker.as_str());
    let record = IterationRecord {
        iteration: active.iteration,
        target: active.target.clone(),
        rev: plan.rev,
        passed,
        summary,
    };
    // The loop consumed this reply: the branch isn't waiting on a human.
    if board
        .node(&active.target)
        .is_some_and(|n| n.status == Status::Waiting)
    {
        board.apply(AgentUpdate::SetStatus {
            target: active.target.clone(),
            status: Status::Done,
        });
    }
    let Some(run) = board.swarm_mut(swarm).and_then(|s| s.run.as_mut()) else {
        return;
    };
    run.active = None;
    run.history.push(record);

    if passed {
        finish(board, swarm, FinishReason::Completed);
        return;
    }
    if stalled(&run.history, plan.guards.stall_after) {
        finish(board, swarm, FinishReason::Stalled);
        return;
    }
    if run.is_running() {
        begin_iteration(board, swarm, env, out);
    }
}

/// The last `n` iterations (n ≥ 2) all ended with the same non-empty reply.
fn stalled(history: &[IterationRecord], n: u32) -> bool {
    let n = n as usize;
    if n < 2 || history.len() < n {
        return false;
    }
    let tail = &history[history.len() - n..];
    !tail[0].summary.is_empty() && tail.iter().all(|r| r.summary == tail[0].summary)
}

fn finish(board: &mut Board, swarm: SwarmId, reason: FinishReason) {
    if let Some(run) = board.swarm_mut(swarm).and_then(|s| s.run.as_mut()) {
        run.active = None;
        run.state = RunState::Finished(reason);
    }
}

/// Check guards, then start iteration `run.iteration + 1`.
fn begin_iteration(board: &mut Board, swarm: SwarmId, env: &LoopEnv, out: &mut Vec<AgentCommand>) {
    let Some(s) = board.swarm(swarm) else {
        return;
    };
    let (Some(run), plan, goal) = (s.run.clone(), s.plan.clone(), s.goal.clone()) else {
        return;
    };
    if run.iteration >= plan.guards.max_iterations {
        finish(board, swarm, FinishReason::MaxIterations);
        return;
    }
    if let Some(budget) = plan.guards.budget_usd
        && spent(board, &run) >= budget
    {
        finish(board, swarm, FinishReason::Budget);
        return;
    }
    let iteration = run.iteration + 1;
    // This loop's own model / permission choices win over the app settings.
    let mut defaults = env.defaults.clone();
    if let Some(model) = &plan.model {
        defaults.model = model.clone();
    }
    if let Some(mode) = plan.mode {
        defaults.mode = mode.acp_id().into();
    }
    let model_label = match &plan.model {
        Some(m) if m != "default" => format!("claude · {m}"),
        Some(_) => "claude".to_string(),
        None => env.model_label.to_string(),
    };
    let env = &LoopEnv {
        defaults: &defaults,
        model_label: &model_label,
        now: env.now,
        cwd_for: env.cwd_for,
    };
    let last = run.history.last();
    let prompt = plan.render(&goal, iteration, last.map(|r| r.summary.as_str()));
    let previous = last
        .map(|r| r.target.clone())
        .filter(|t| board.node(t).is_some());

    let target = match (plan.carry, previous) {
        (Carry::SameBranch, Some(prev)) => {
            let Some(target) = board.send(&prev, &prompt) else {
                finish(
                    board,
                    swarm,
                    FinishReason::Error("couldn't continue the branch".into()),
                );
                return;
            };
            if target == prev {
                out.push(AgentCommand::Send {
                    target: target.clone(),
                    text: prompt,
                });
            } else {
                out.push(fork_command(board, &prev, &target, prompt, env));
            }
            target
        }
        (Carry::ForkPrevious, Some(prev)) => {
            let Some(target) = board.fork_with_prompt(&prev, &prompt) else {
                finish(
                    board,
                    swarm,
                    FinishReason::Error("couldn't fork the branch".into()),
                );
                return;
            };
            out.push(fork_command(board, &prev, &target, prompt, env));
            target
        }
        _ => {
            // Worktree ids are re-matched on load; fall back if it's gone.
            let placement = match run.placement.worktree {
                Some(w) if board.worktree(w).is_none() => placement_for(board, swarm),
                _ => run.placement,
            };
            let target = board.create_agent_session(placement, &prompt, env.model_label);
            board.retitle(
                target.session,
                format!("↺ {iteration} · {}", excerpt(&goal, 40)),
            );
            out.push(AgentCommand::Start {
                target: target.clone(),
                prompt,
                cwd: (env.cwd_for)(board, target.session),
                defaults: env.defaults.clone(),
            });
            target
        }
    };
    if let Some(run) = board.swarm_mut(swarm).and_then(|s| s.run.as_mut()) {
        run.iteration = iteration;
        run.active = Some(Active {
            target,
            iteration,
            rev: plan.rev,
        });
    }
}

fn fork_command(
    board: &Board,
    parent: &Target,
    target: &Target,
    prompt: String,
    env: &LoopEnv,
) -> AgentCommand {
    AgentCommand::Fork {
        source: board.fork_source(parent),
        parent: parent.clone(),
        target: target.clone(),
        prompt: Some(prompt),
        cwd: (env.cwd_for)(board, target.session),
        defaults: env.defaults.clone(),
    }
}

// ---------------------------------------------------------------------------
// Fields: every editable part of a loop, defined once. ⌘K and the planning
// inspector both render from this table.

/// A loop parameter and how it's edited.
pub struct LoopField {
    pub title: &'static str,
    pub description: &'static str,
    pub control: FieldControl,
}

pub enum FieldControl {
    /// Pick one: (label, change, currently selected).
    Choice(fn(&crate::model::Swarm) -> Vec<(String, LoopChange, bool)>),
    /// Free text, edited in the composer.
    Text(TextField),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextField {
    Goal,
    Prompt,
    Marker,
}

impl TextField {
    pub fn value(self, swarm: &crate::model::Swarm) -> String {
        match self {
            TextField::Goal => swarm.goal.clone(),
            TextField::Prompt => swarm.plan.prompt.clone(),
            TextField::Marker => swarm.plan.marker.clone(),
        }
    }

    pub fn change(self, text: String) -> LoopChange {
        match self {
            TextField::Goal => LoopChange::Goal(text),
            TextField::Prompt => LoopChange::Prompt(text),
            TextField::Marker => LoopChange::Marker(text),
        }
    }
}

pub fn fields() -> Vec<LoopField> {
    use crate::settings::{AGENT_MODELS, AgentMode};
    vec![
        LoopField {
            title: "Goal",
            description: "What the swarm works toward; {{goal}} in the prompt.",
            control: FieldControl::Text(TextField::Goal),
        },
        LoopField {
            title: "Prompt",
            description: "Sent each iteration.",
            control: FieldControl::Text(TextField::Prompt),
        },
        LoopField {
            title: "Each iteration",
            description: "What an iteration starts from.",
            control: FieldControl::Choice(|s| {
                Carry::ALL
                    .iter()
                    .map(|c| {
                        (
                            c.label().to_string(),
                            LoopChange::Carry(*c),
                            s.plan.carry == *c,
                        )
                    })
                    .collect()
            }),
        },
        LoopField {
            title: "Model",
            description: "For this loop's agents.",
            control: FieldControl::Choice(|s| {
                std::iter::once((
                    "App setting".to_string(),
                    LoopChange::Model(None),
                    s.plan.model.is_none(),
                ))
                // "default" is the agent's own pick; "App setting" covers it.
                .chain(
                    AGENT_MODELS
                        .iter()
                        .filter(|(_, id)| *id != "default")
                        .map(|(label, id)| {
                            (
                                label.to_string(),
                                LoopChange::Model(Some(id.to_string())),
                                s.plan.model.as_deref() == Some(*id),
                            )
                        }),
                )
                .collect()
            }),
        },
        LoopField {
            title: "Permissions",
            description: "What agents may do without asking.",
            control: FieldControl::Choice(|s| {
                std::iter::once((
                    "App setting".to_string(),
                    LoopChange::Mode(None),
                    s.plan.mode.is_none(),
                ))
                .chain(AgentMode::ALL.iter().map(|m| {
                    (
                        m.label().to_string(),
                        LoopChange::Mode(Some(*m)),
                        s.plan.mode == Some(*m),
                    )
                }))
                .collect()
            }),
        },
        LoopField {
            title: "Done when the reply contains",
            description: "{{marker}} in the prompt.",
            control: FieldControl::Text(TextField::Marker),
        },
        LoopField {
            title: "Max iterations",
            description: "Stop after this many.",
            control: FieldControl::Choice(|s| {
                [3, 5, 10, 20, 50]
                    .map(|n| {
                        (
                            n.to_string(),
                            LoopChange::MaxIterations(n),
                            s.plan.guards.max_iterations == n,
                        )
                    })
                    .into_iter()
                    .collect()
            }),
        },
        LoopField {
            title: "Budget",
            description: "Total spend; checked between iterations.",
            control: FieldControl::Choice(|s| {
                [
                    Some(1.0),
                    Some(2.0),
                    Some(5.0),
                    Some(10.0),
                    Some(25.0),
                    None,
                ]
                .map(|b| {
                    let label = b.map_or("None".to_string(), |b| format!("${b:.0}"));
                    (label, LoopChange::Budget(b), s.plan.guards.budget_usd == b)
                })
                .into_iter()
                .collect()
            }),
        },
        LoopField {
            title: "Time limit",
            description: "Interrupts a running iteration.",
            control: FieldControl::Choice(|s| {
                [Some(15), Some(30), Some(60), Some(120), None]
                    .map(|m| {
                        let label = m.map_or("None".to_string(), |m| format!("{m} min"));
                        (
                            label,
                            LoopChange::TimeLimit(m),
                            s.plan.guards.max_minutes == m,
                        )
                    })
                    .into_iter()
                    .collect()
            }),
        },
        LoopField {
            title: "Stop when stalled",
            description: "Identical replies in a row.",
            control: FieldControl::Choice(|s| {
                [0, 2, 3, 5]
                    .map(|n| {
                        let label = if n == 0 {
                            "Never".to_string()
                        } else {
                            format!("{n} in a row")
                        };
                        (
                            label,
                            LoopChange::StallAfter(n),
                            s.plan.guards.stall_after == n,
                        )
                    })
                    .into_iter()
                    .collect()
            }),
        },
    ]
}

// ---------------------------------------------------------------------------
// The plan as a graph, for planning mode. Templates describe their steps and
// edges; layout positions them.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepKind {
    Start,
    Agent,
    Done,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanStep {
    pub id: u8,
    pub kind: StepKind,
    pub title: String,
    /// Short lines under the title (wrapped by layout).
    pub detail: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanEdge {
    pub from: u8,
    pub to: u8,
    pub label: String,
    /// Loops back (drawn under the row).
    pub back: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanGraph {
    pub steps: Vec<PlanStep>,
    pub edges: Vec<PlanEdge>,
}

impl Guards {
    pub fn summary(&self) -> String {
        let mut parts = vec![format!("≤ {}", self.max_iterations)];
        if let Some(b) = self.budget_usd {
            parts.push(format!("${b:.0}"));
        }
        if let Some(m) = self.max_minutes {
            parts.push(format!("{m} min"));
        }
        if self.stall_after >= 2 {
            parts.push(format!("stall {}", self.stall_after));
        }
        parts.join(" · ")
    }
}

impl LoopPlan {
    pub fn graph(&self, goal: &str) -> PlanGraph {
        match self.template {
            LoopTemplate::Ralph => {
                let model = self.model.as_deref().unwrap_or("app model");
                let mode = self.mode.map_or("app permissions", |m| m.label());
                // The first line of the rendered prompt that isn't the goal.
                let rendered = self.render(goal, 1, None);
                let prompt: String = rendered
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && *l != goal.trim())
                    .unwrap_or("")
                    .chars()
                    .take(100)
                    .collect();
                PlanGraph {
                    steps: vec![
                        PlanStep {
                            id: 0,
                            kind: StepKind::Start,
                            title: "Goal".into(),
                            detail: vec![if goal.trim().is_empty() {
                                "Not set yet".into()
                            } else {
                                goal.trim().into()
                            }],
                        },
                        PlanStep {
                            id: 1,
                            kind: StepKind::Agent,
                            title: "Agent iteration".into(),
                            detail: vec![
                                self.carry.label().into(),
                                format!("{model} · {mode}"),
                                format!("“{prompt}”"),
                            ],
                        },
                        PlanStep {
                            id: 2,
                            kind: StepKind::Done,
                            title: "Done".into(),
                            detail: vec![format!("Reply contains {}", self.marker)],
                        },
                    ],
                    edges: vec![
                        PlanEdge {
                            from: 0,
                            to: 1,
                            label: String::new(),
                            back: false,
                        },
                        PlanEdge {
                            from: 1,
                            to: 2,
                            label: "pass".into(),
                            back: false,
                        },
                        PlanEdge {
                            from: 1,
                            to: 1,
                            label: format!("not done ↺ {}", self.guards.summary()),
                            back: true,
                        },
                    ],
                }
            }
        }
    }
}

/// The plan was edited after the running iteration started: the edits apply
/// from the next iteration.
pub fn edits_pending(swarm: &crate::model::Swarm) -> bool {
    swarm
        .run
        .as_ref()
        .and_then(|r| r.active.as_ref())
        .is_some_and(|a| a.rev < swarm.plan.rev)
}

/// After loading from disk: the agents that ran a loop's iteration are gone.
/// Pause the run and forget the half-done iteration so Resume retries it.
pub fn settle_after_load(run: &mut LoopRun) {
    if run.state == RunState::Running {
        run.state = RunState::Paused;
    }
    if run.active.take().is_some() {
        run.iteration = run.iteration.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{AgentBackend, MockBackend};

    fn env(now: u64) -> (AgentDefaults, impl Fn(&Board, SessionId) -> PathBuf) {
        let _ = now;
        (
            AgentDefaults {
                mode: "default".into(),
                model: "default".into(),
            },
            |_: &Board, _: SessionId| PathBuf::from("/tmp"),
        )
    }

    fn board_with_swarm() -> (Board, SwarmId) {
        let mut board = Board::default();
        let swarm = board.create_swarm("loop");
        board.swarm_mut(swarm).unwrap().goal = "Make the tests pass".into();
        (board, swarm)
    }

    /// Finish the active iteration with a reply.
    fn reply(board: &mut Board, target: &Target, text: &str) {
        board.apply(AgentUpdate::BeginEntry {
            target: target.clone(),
            kind: EntryKind::Message,
        });
        board.apply(AgentUpdate::AppendText {
            target: target.clone(),
            text: text.into(),
        });
        board.apply(AgentUpdate::SetStatus {
            target: target.clone(),
            status: Status::Waiting,
        });
    }

    fn active(board: &Board, swarm: SwarmId) -> Option<Target> {
        board
            .swarm(swarm)?
            .run
            .as_ref()?
            .active
            .as_ref()
            .map(|a| a.target.clone())
    }

    fn state(board: &Board, swarm: SwarmId) -> RunState {
        board
            .swarm(swarm)
            .unwrap()
            .run
            .as_ref()
            .unwrap()
            .state
            .clone()
    }

    #[test]
    fn ralph_repeats_fresh_sessions_until_the_marker() {
        let (mut board, swarm) = board_with_swarm();
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
        };

        let cmds = control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        assert!(
            matches!(&cmds[..], [AgentCommand::Start { prompt, .. }] if prompt.contains("iteration 1 of at most 5"))
        );
        let first = active(&board, swarm).unwrap();
        // Nothing happens while the agent works.
        assert!(tick(&mut board, &e).is_empty());

        reply(&mut board, &first, "Fixed two of three failures.");
        let cmds = tick(&mut board, &e);
        let second = active(&board, swarm).unwrap();
        assert_ne!(first.session, second.session, "fresh carry = new session");
        match &cmds[..] {
            [AgentCommand::Start { prompt, .. }] => {
                assert!(prompt.contains("iteration 2"));
                assert!(
                    prompt.contains("Fixed two of three failures."),
                    "previous summary carried"
                );
            }
            other => panic!("expected a start, got {other:?}"),
        }
        assert!(
            board
                .session(second.session)
                .unwrap()
                .title
                .starts_with("↺ 2")
        );
        // Consumed iterations don't sit in the needs-input queue.
        assert_eq!(board.node(&first).unwrap().status, Status::Done);
        assert_eq!(board.waiting_targets(), Vec::<Target>::new());

        reply(&mut board, &second, "All green. <promise>DONE</promise>");
        assert!(tick(&mut board, &e).is_empty());
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        assert_eq!(run.history.len(), 2);
        assert!(run.history[1].passed);
    }

    #[test]
    fn guards_stop_runaway_loops() {
        let (mut board, swarm) = board_with_swarm();
        board
            .swarm_mut(swarm)
            .unwrap()
            .plan
            .apply(&LoopChange::MaxIterations(2));
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        for i in 0..2 {
            let t = active(&board, swarm).unwrap();
            reply(&mut board, &t, &format!("progress {i}"));
            tick(&mut board, &e);
        }
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::MaxIterations)
        );

        // Same reply twice in a row = stalled.
        let (mut board, swarm) = board_with_swarm();
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        for _ in 0..2 {
            let t = active(&board, swarm).unwrap();
            reply(&mut board, &t, "I can't reproduce the failure.");
            tick(&mut board, &e);
        }
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Stalled)
        );

        // Time limit, mid-iteration: interrupts the agent.
        let (mut board, swarm) = board_with_swarm();
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let late = LoopEnv { now: 61 * 60, ..e };
        let cmds = tick(&mut board, &late);
        assert!(matches!(&cmds[..], [AgentCommand::Interrupt { .. }]));
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::TimeLimit)
        );
    }

    #[test]
    fn budget_is_checked_between_iterations() {
        let (mut board, swarm) = board_with_swarm();
        board
            .swarm_mut(swarm)
            .unwrap()
            .plan
            .apply(&LoopChange::Budget(Some(1.0)));
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let t = active(&board, swarm).unwrap();
        board.apply(AgentUpdate::Usage {
            target: t.clone(),
            usage: crate::model::Usage {
                cost_usd: Some(1.25),
                ..Default::default()
            },
        });
        reply(&mut board, &t, "halfway");
        tick(&mut board, &e);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Budget)
        );
    }

    #[test]
    fn same_branch_and_fork_carry() {
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
        };

        let (mut board, swarm) = board_with_swarm();
        board
            .swarm_mut(swarm)
            .unwrap()
            .plan
            .apply(&LoopChange::Carry(Carry::SameBranch));
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let first = active(&board, swarm).unwrap();
        reply(&mut board, &first, "step one");
        let cmds = tick(&mut board, &e);
        assert!(matches!(&cmds[..], [AgentCommand::Send { target, .. }] if *target == first));

        let (mut board, swarm) = board_with_swarm();
        board
            .swarm_mut(swarm)
            .unwrap()
            .plan
            .apply(&LoopChange::Carry(Carry::ForkPrevious));
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let first = active(&board, swarm).unwrap();
        reply(&mut board, &first, "step one");
        let cmds = tick(&mut board, &e);
        let second = active(&board, swarm).unwrap();
        assert_eq!(second.session, first.session);
        assert_ne!(second.node, first.node);
        assert!(matches!(&cmds[..], [AgentCommand::Fork { parent, .. }] if *parent == first));
    }

    #[test]
    fn pause_lets_the_iteration_finish_and_resume_continues() {
        let (mut board, swarm) = board_with_swarm();
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        control(&mut board, swarm, LoopControl::Pause, &e).unwrap();
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "partial");
        assert!(tick(&mut board, &e).is_empty(), "paused: no new iteration");
        assert_eq!(active(&board, swarm), None);
        let cmds = control(&mut board, swarm, LoopControl::Resume, &e).unwrap();
        assert!(
            matches!(&cmds[..], [AgentCommand::Start { prompt, .. }] if prompt.contains("iteration 2"))
        );

        let cmds = control(&mut board, swarm, LoopControl::Stop, &e).unwrap();
        assert!(matches!(&cmds[..], [AgentCommand::Interrupt { .. }]));
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Stopped)
        );
    }

    #[test]
    fn edits_mid_iteration_apply_to_the_next_one() {
        let (mut board, swarm) = board_with_swarm();
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        assert!(!edits_pending(board.swarm(swarm).unwrap()));
        board.update_loop(swarm, &LoopChange::Model(Some("opus".into())));
        assert!(edits_pending(board.swarm(swarm).unwrap()));
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "next");
        let cmds = tick(&mut board, &e);
        assert!(!edits_pending(board.swarm(swarm).unwrap()));
        // The next iteration runs with the edited plan.
        match &cmds[..] {
            [AgentCommand::Start { defaults, .. }] => assert_eq!(defaults.model, "opus"),
            other => panic!("expected a start, got {other:?}"),
        }
    }

    #[test]
    fn plan_graph_reflects_parameters() {
        let mut plan = LoopPlan::default();
        plan.apply(&LoopChange::Carry(Carry::ForkPrevious));
        plan.apply(&LoopChange::MaxIterations(10));
        let g = plan.graph("Ship it");
        assert_eq!(g.steps.len(), 3);
        assert_eq!(g.steps[0].detail, vec!["Ship it".to_string()]);
        assert!(g.steps[1].detail[0].contains("Fork"));
        let back = g.edges.iter().find(|e| e.back).unwrap();
        assert_eq!((back.from, back.to), (1, 1));
        assert!(back.label.contains("≤ 10"));
    }

    #[test]
    fn nothing_spent_is_positive_zero() {
        let (board, _) = board_with_swarm();
        let run = LoopRun {
            state: RunState::Running,
            iteration: 0,
            placement: Placement::default(),
            started_at: 0,
            active: None,
            history: Vec::new(),
        };
        assert_eq!(format!("{:.2}", spent(&board, &run)), "0.00");
    }

    #[test]
    fn a_goal_is_required() {
        let mut board = Board::default();
        let swarm = board.create_swarm("empty");
        board.swarm_mut(swarm).unwrap().goal.clear();
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
        };
        assert!(control(&mut board, swarm, LoopControl::Start, &e).is_err());
    }

    #[test]
    fn restored_runs_pause_and_retry_the_unfinished_iteration() {
        let (mut board, swarm) = board_with_swarm();
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let mut run = board.swarm(swarm).unwrap().run.clone().unwrap();
        settle_after_load(&mut run);
        assert_eq!(run.state, RunState::Paused);
        assert_eq!((run.iteration, run.active), (0, None));
    }

    /// The demo agent loops on its own: done on iteration 3.
    #[test]
    fn mock_backend_completes_a_demo_loop() {
        let (mut board, swarm) = board_with_swarm();
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
        };
        let mut backend = MockBackend::default();
        for c in control(&mut board, swarm, LoopControl::Start, &e).unwrap() {
            backend.submit(c);
        }
        for _ in 0..2000 {
            for u in backend.poll() {
                board.apply(u);
            }
            for c in tick(&mut board, &e) {
                backend.submit(c);
            }
            if matches!(state(&board, swarm), RunState::Finished(_)) {
                break;
            }
        }
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
        assert_eq!(
            board
                .swarm(swarm)
                .unwrap()
                .run
                .as_ref()
                .unwrap()
                .history
                .len(),
            3
        );
    }
}
