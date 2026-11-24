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

/// Default worker prompt for judged templates: the judge decides when the
/// goal is met, so there's no done marker to ask for.
pub const DEFAULT_WORKER_PROMPT: &str = "{{goal}}\n\n\
This is iteration {{iteration}} of at most {{max_iterations}} in a loop working toward that goal. \
Work done in earlier iterations is in the repository.{{previous}}\n\n\
Make concrete progress now, verify it, and summarize what you did; a reviewer will check the work.";

pub const DEFAULT_MARKER: &str = "<promise>DONE</promise>";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoopTemplate {
    /// One agent, repeated until it says it's done.
    #[default]
    Ralph,
    /// N agents in parallel, each in its own worktree; a judge picks the
    /// best and decides whether the goal is met. The next round builds on
    /// the winner's branch.
    BestOfN,
    /// An implementer and a reviewer: the reviewer's feedback drives the
    /// implementer's next pass until it approves.
    ImplementReview,
}

impl LoopTemplate {
    pub const ALL: [LoopTemplate; 3] = [
        LoopTemplate::Ralph,
        LoopTemplate::BestOfN,
        LoopTemplate::ImplementReview,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LoopTemplate::Ralph => "Ralph",
            LoopTemplate::BestOfN => "Best-of-N",
            LoopTemplate::ImplementReview => "Implement ↔ Review",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            LoopTemplate::Ralph => "One agent, repeated until its reply says it's done.",
            LoopTemplate::BestOfN => {
                "Parallel attempts in separate worktrees; a judge picks a winner."
            }
            LoopTemplate::ImplementReview => {
                "An implementer and a reviewer, until the reviewer approves."
            }
        }
    }

    /// Whether a judge agent decides each iteration (vs the done marker).
    pub fn judged(self) -> bool {
        !matches!(self, LoopTemplate::Ralph)
    }
}

/// Default prompt for the judge / reviewer.
pub const DEFAULT_JUDGE_PROMPT: &str = "You are reviewing round {{iteration}} of work toward this goal:\n\
{{goal}}\n\n\
{{candidates}}\n\n\
Inspect the work itself (files on disk, `git diff`, run the tests as needed), not just the messages. \
Then end your reply with these lines:\n\
VERDICT: PASS if the goal is fully achieved, otherwise VERDICT: FAIL\n\
{{winner}}\
FEEDBACK: concrete guidance for the next attempt.";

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
    /// Best-of-N: parallel attempts per round.
    pub workers: u8,
    /// What the judge / reviewer is asked (judged templates).
    pub judge_prompt: String,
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
            workers: 3,
            judge_prompt: DEFAULT_JUDGE_PROMPT.into(),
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
    Template(LoopTemplate),
    Workers(u8),
    JudgePrompt(String),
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
            LoopChange::Template(t) => {
                self.template = *t;
                // Swap the default prompt for the template's; keep edited ones.
                if t.judged() && self.prompt == DEFAULT_PROMPT {
                    self.prompt = DEFAULT_WORKER_PROMPT.into();
                } else if !t.judged() && self.prompt == DEFAULT_WORKER_PROMPT {
                    self.prompt = DEFAULT_PROMPT.into();
                }
                // Review loops read best as one ongoing conversation.
                if *t == LoopTemplate::ImplementReview && self.carry == Carry::Fresh {
                    self.carry = Carry::SameBranch;
                }
            }
            LoopChange::Workers(n) => self.workers = (*n).clamp(2, 8),
            LoopChange::JudgePrompt(p) => self.judge_prompt = p.clone(),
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

/// What a session does within an iteration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    /// Does the work; candidate `n` (1-based) in Best-of-N.
    #[default]
    Worker,
    Candidate(u8),
    /// Reviews the workers and decides.
    Judge,
}

/// A session working on the iteration in flight.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Active {
    pub target: Target,
    pub iteration: u32,
    /// Plan revision this iteration started with (edits apply from the next).
    #[serde(default)]
    pub rev: u32,
    #[serde(default)]
    pub role: Role,
    /// Best-of-N: the candidate's worktree branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// One finished iteration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IterationRecord {
    pub iteration: u32,
    /// The worker whose work carries forward (the winner in Best-of-N).
    pub target: Target,
    pub rev: u32,
    pub passed: bool,
    /// The deciding reply (the worker's, or the judge's feedback), for stall
    /// detection and the next iteration's `{{previous}}`.
    pub summary: String,
    /// Every session this iteration used (workers and judge).
    #[serde(default)]
    pub targets: Vec<Target>,
    /// Best-of-N: the winning candidate and its branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner_branch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoopRun {
    pub state: RunState,
    /// Iterations started so far.
    pub iteration: u32,
    pub placement: Placement,
    pub started_at: u64,
    /// Sessions working on the current iteration (workers, then the judge).
    #[serde(default, deserialize_with = "one_or_many")]
    pub active: Vec<Active>,
    pub history: Vec<IterationRecord>,
    /// Its candidate worktrees were cleaned up.
    #[serde(default)]
    pub cleaned: bool,
    /// The winning branch it merged, once merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<String>,
}

/// Runs saved before parallel workers stored one `active` table.
fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Active>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(Active),
        Many(Vec<Active>),
    }
    Ok(match Option::<OneOrMany>::deserialize(d)? {
        None => Vec::new(),
        Some(OneOrMany::One(a)) => vec![a],
        Some(OneOrMany::Many(v)) => v,
    })
}

impl LoopRun {
    /// The judge, once it's running.
    pub fn judge(&self) -> Option<&Active> {
        self.active.iter().find(|a| a.role == Role::Judge)
    }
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
    /// Create a git worktree named `name` on a new branch from `base` (or the
    /// current HEAD); returns its (path, branch).
    pub make_worktree: &'a MakeWorktree<'a>,
}

/// Creates a worktree `name` on a new branch from a base (or HEAD); returns
/// its (path, branch).
pub type MakeWorktree<'a> = dyn Fn(&str, Option<&str>) -> Result<(String, String), String> + 'a;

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
        .chain(
            run.history
                .iter()
                .flat_map(|r| r.targets.iter().map(|t| t.session)),
        )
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
            if s.run.as_ref().is_some_and(|r| !r.active.is_empty()) {
                return Err("the loop is still running an iteration".into());
            }
            let placement = placement_for(board, swarm);
            board.swarm_mut(swarm).expect("checked").run = Some(LoopRun {
                state: RunState::Running,
                iteration: 0,
                placement,
                started_at: env.now,
                active: Vec::new(),
                history: Vec::new(),
                cleaned: false,
                merged: None,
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
            if run.active.is_empty() {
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
            for active in std::mem::take(&mut run.active) {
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
    let (Some(run), plan, goal) = (s.run.clone(), s.plan.clone(), s.goal.clone()) else {
        return;
    };

    // The time limit applies mid-iteration too.
    if let Some(minutes) = plan.guards.max_minutes
        && env.now.saturating_sub(run.started_at) >= u64::from(minutes) * 60
    {
        for active in &run.active {
            out.push(AgentCommand::Interrupt {
                target: active.target.clone(),
            });
        }
        finish(board, swarm, FinishReason::TimeLimit);
        return;
    }

    if run.active.is_empty() {
        if run.is_running() {
            begin_iteration(board, swarm, env, out);
        }
        return;
    }
    // Wait until every session of the iteration has finished its turn (or is
    // gone). Working or waiting on a human (approval / question) both count
    // as unfinished.
    for active in &run.active {
        let Some(node) = board.node(&active.target) else {
            finish(
                board,
                swarm,
                FinishReason::Error("a branch of the running iteration was deleted".into()),
            );
            return;
        };
        if matches!(node.status, Status::Running | Status::Blocked) {
            return;
        }
    }
    // The loop consumes these replies: they aren't waiting on a human.
    for active in &run.active {
        mark_done(board, &active.target);
    }

    let iteration = run.active[0].iteration;
    let record = match (plan.template.judged(), run.judge().cloned()) {
        // Ralph: the worker's own reply decides.
        (false, _) => {
            let worker = &run.active[0];
            let summary = last_reply(board, &worker.target);
            IterationRecord {
                iteration,
                target: worker.target.clone(),
                rev: worker.rev,
                passed: board
                    .node(&worker.target)
                    .is_some_and(|n| n.status != Status::Failed)
                    && summary.contains(plan.marker.as_str()),
                summary,
                targets: vec![worker.target.clone()],
                winner: None,
                winner_branch: None,
            }
        }
        // Workers finished: hand their work to the judge.
        (true, None) => {
            start_judge(board, swarm, &plan, &goal, &run, env, out);
            return;
        }
        // The judge decided.
        (true, Some(judge)) => {
            let verdict = parse_verdict(&last_reply(board, &judge.target));
            let workers: Vec<&Active> = run
                .active
                .iter()
                .filter(|a| a.role != Role::Judge)
                .collect();
            let chosen = verdict
                .winner
                .and_then(|n| workers.iter().find(|a| a.role == Role::Candidate(n)))
                .or(workers.first())
                .copied();
            let Some(chosen) = chosen else {
                finish(
                    board,
                    swarm,
                    FinishReason::Error("no worker to judge".into()),
                );
                return;
            };
            IterationRecord {
                iteration,
                target: chosen.target.clone(),
                rev: judge.rev,
                passed: verdict.pass,
                summary: verdict.feedback,
                targets: run.active.iter().map(|a| a.target.clone()).collect(),
                winner: match chosen.role {
                    Role::Candidate(n) => Some(n),
                    _ => None,
                },
                winner_branch: chosen.branch.clone(),
            }
        }
    };

    let passed = record.passed;
    let Some(run) = board.swarm_mut(swarm).and_then(|s| s.run.as_mut()) else {
        return;
    };
    run.active.clear();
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

fn last_reply(board: &Board, target: &Target) -> String {
    board
        .node(target)
        .and_then(|n| {
            n.entries
                .iter()
                .rev()
                .find(|e| e.kind == EntryKind::Message)
        })
        .map(|e| e.text.trim().to_string())
        .unwrap_or_default()
}

fn mark_done(board: &mut Board, target: &Target) {
    if board
        .node(target)
        .is_some_and(|n| n.status == Status::Waiting)
    {
        board.apply(AgentUpdate::SetStatus {
            target: target.clone(),
            status: Status::Done,
        });
    }
}

/// What a judge decided, from its reply's `VERDICT:` / `WINNER:` /
/// `FEEDBACK:` lines. No verdict line counts as a fail.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub pass: bool,
    pub winner: Option<u8>,
    pub feedback: String,
}

pub fn parse_verdict(reply: &str) -> Verdict {
    let mut pass = false;
    let mut winner = None;
    let mut feedback = Vec::new();
    let mut in_feedback = false;
    for line in reply.lines() {
        let trimmed = line.trim().trim_start_matches(['*', '#', '-', ' ']);
        let upper = trimmed.to_ascii_uppercase();
        if let Some(rest) = upper.strip_prefix("VERDICT:") {
            pass = rest.trim().trim_matches('*').starts_with("PASS");
            in_feedback = false;
        } else if let Some(rest) = upper.strip_prefix("WINNER:") {
            winner = rest
                .trim()
                .trim_start_matches(|c: char| !c.is_ascii_digit())
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .and_then(|d| d.parse().ok());
            in_feedback = false;
        } else if upper.starts_with("FEEDBACK:") {
            feedback.push(trimmed["FEEDBACK:".len()..].trim().to_string());
            in_feedback = true;
        } else if in_feedback {
            feedback.push(line.trim().to_string());
        }
    }
    let feedback = feedback.join("\n").trim().to_string();
    Verdict {
        pass,
        winner,
        feedback: if feedback.is_empty() {
            reply.trim().to_string()
        } else {
            feedback
        },
    }
}

/// Start the judge / reviewer for the iteration whose workers just finished.
fn start_judge(
    board: &mut Board,
    swarm: SwarmId,
    plan: &LoopPlan,
    goal: &str,
    run: &LoopRun,
    env: &LoopEnv,
    out: &mut Vec<AgentCommand>,
) {
    let (defaults, model_label) = overrides(plan, env);
    let iteration = run.active[0].iteration;
    let workers: Vec<&Active> = run
        .active
        .iter()
        .filter(|a| a.role != Role::Judge)
        .collect();
    let candidates = match plan.template {
        LoopTemplate::BestOfN => workers
            .iter()
            .map(|w| {
                let n = match w.role {
                    Role::Candidate(n) => n,
                    _ => 0,
                };
                let path = board
                    .session(w.target.session)
                    .and_then(|s| s.worktree)
                    .and_then(|id| board.worktree(id))
                    .map(|wt| wt.path.clone())
                    .unwrap_or_default();
                format!(
                    "Candidate {n}: branch `{}` at `{path}`.\nIts final message:\n> {}",
                    w.branch.clone().unwrap_or_default(),
                    excerpt(&last_reply(board, &w.target), 1200).replace('\n', "\n> ")
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => format!(
            "The implementer's work is in the current directory. Its final message:\n> {}",
            workers
                .first()
                .map(|w| excerpt(&last_reply(board, &w.target), 1200).replace('\n', "\n> "))
                .unwrap_or_default()
        ),
    };
    let winner = if plan.template == LoopTemplate::BestOfN {
        "WINNER: the number of the best candidate\n"
    } else {
        ""
    };
    let prompt = plan
        .judge_prompt
        .replace("{{goal}}", goal.trim())
        .replace("{{iteration}}", &iteration.to_string())
        .replace("{{candidates}}", &candidates)
        .replace("{{winner}}", winner);
    // Best-of-N judges from the main worktree (every candidate's path is in
    // the prompt); a reviewer works where the implementer did.
    let placement = match plan.template {
        LoopTemplate::BestOfN => valid_placement(board, swarm, run.placement),
        _ => Placement {
            swarm: Some(swarm),
            worktree: workers
                .first()
                .and_then(|w| board.session(w.target.session))
                .and_then(|s| s.worktree),
        },
    };
    let target = board.create_agent_session(placement, &prompt, &model_label);
    let title = if plan.template == LoopTemplate::BestOfN {
        "judge"
    } else {
        "review"
    };
    board.retitle(
        target.session,
        format!("↺ {iteration}.{title} · {}", excerpt(goal, 32)),
    );
    out.push(AgentCommand::Start {
        target: target.clone(),
        prompt,
        cwd: (env.cwd_for)(board, target.session),
        defaults,
    });
    if let Some(run) = board.swarm_mut(swarm).and_then(|s| s.run.as_mut()) {
        run.active.push(Active {
            target,
            iteration,
            rev: plan.rev,
            role: Role::Judge,
            branch: None,
        });
    }
}

/// The run's placement, unless its worktree is gone (ids are re-matched on
/// load), then the swarm's default.
fn valid_placement(board: &Board, swarm: SwarmId, placement: Placement) -> Placement {
    match placement.worktree {
        Some(w) if board.worktree(w).is_none() => placement_for(board, swarm),
        _ => placement,
    }
}

/// Agent defaults and card label with this loop's model / permission
/// overrides applied.
fn overrides(plan: &LoopPlan, env: &LoopEnv) -> (AgentDefaults, String) {
    let mut defaults = env.defaults.clone();
    if let Some(model) = &plan.model {
        defaults.model = model.clone();
    }
    if let Some(mode) = plan.mode {
        defaults.mode = mode.acp_id().into();
    }
    let label = match &plan.model {
        Some(m) if m != "default" => format!("claude · {m}"),
        Some(_) => "claude".to_string(),
        None => env.model_label.to_string(),
    };
    (defaults, label)
}

/// A name usable in paths and branch names.
fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').chars().take(40).collect()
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
        run.active.clear();
        run.state = RunState::Finished(reason);
    }
}

/// Check guards, then start iteration `run.iteration + 1`.
fn begin_iteration(board: &mut Board, swarm: SwarmId, env: &LoopEnv, out: &mut Vec<AgentCommand>) {
    let Some(s) = board.swarm(swarm) else {
        return;
    };
    let (Some(run), plan, goal, name) = (
        s.run.clone(),
        s.plan.clone(),
        s.goal.clone(),
        s.name.clone(),
    ) else {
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
    let (defaults, model_label) = overrides(&plan, env);
    let env = &LoopEnv {
        defaults: &defaults,
        model_label: &model_label,
        now: env.now,
        cwd_for: env.cwd_for,
        make_worktree: env.make_worktree,
    };
    let last = run.history.last();
    let prompt = plan.render(&goal, iteration, last.map(|r| r.summary.as_str()));

    let started: Vec<Active> = if plan.template == LoopTemplate::BestOfN {
        // N candidates, each in a fresh worktree branched from the last
        // winner (or the current HEAD for the first round).
        let base = last.and_then(|r| r.winner_branch.clone());
        let mut started = Vec::new();
        for n in 1..=plan.workers.max(2) {
            let wt_name = format!("{}-{iteration}-{n}", slug(&name));
            let (path, branch) = match (env.make_worktree)(&wt_name, base.as_deref()) {
                Ok(made) => made,
                Err(e) => {
                    for a in &started {
                        let a: &Active = a;
                        out.push(AgentCommand::Interrupt {
                            target: a.target.clone(),
                        });
                    }
                    finish(
                        board,
                        swarm,
                        FinishReason::Error(format!("couldn't create a worktree: {e}")),
                    );
                    return;
                }
            };
            let worktree = board.add_worktree(path, branch.clone());
            let placement = Placement {
                swarm: Some(swarm),
                worktree: Some(worktree),
            };
            let prompt = format!(
                "{prompt}\n\nYou are candidate {n} of {} working in parallel, each in its own worktree; \
                 a judge will compare the results. Work only in the current directory and commit your changes.",
                plan.workers.max(2)
            );
            let target = board.create_agent_session(placement, &prompt, env.model_label);
            board.retitle(
                target.session,
                format!("↺ {iteration}.{n} · {}", excerpt(&goal, 36)),
            );
            out.push(AgentCommand::Start {
                target: target.clone(),
                prompt,
                cwd: (env.cwd_for)(board, target.session),
                defaults: env.defaults.clone(),
            });
            started.push(Active {
                target,
                iteration,
                rev: plan.rev,
                role: Role::Candidate(n),
                branch: Some(branch),
            });
        }
        started
    } else {
        // One worker (Ralph's agent, or the implementer), per the carry mode.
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
                let placement = valid_placement(board, swarm, run.placement);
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
        vec![Active {
            target,
            iteration,
            rev: plan.rev,
            role: Role::Worker,
            branch: None,
        }]
    };
    if let Some(run) = board.swarm_mut(swarm).and_then(|s| s.run.as_mut()) {
        run.iteration = iteration;
        run.active = started;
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
    /// Whether the field means anything for a template (hidden otherwise).
    pub applies: fn(LoopTemplate) -> bool,
}

fn always(_: LoopTemplate) -> bool {
    true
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
    JudgePrompt,
}

impl TextField {
    pub fn value(self, swarm: &crate::model::Swarm) -> String {
        match self {
            TextField::Goal => swarm.goal.clone(),
            TextField::Prompt => swarm.plan.prompt.clone(),
            TextField::Marker => swarm.plan.marker.clone(),
            TextField::JudgePrompt => swarm.plan.judge_prompt.clone(),
        }
    }

    pub fn change(self, text: String) -> LoopChange {
        match self {
            TextField::Goal => LoopChange::Goal(text),
            TextField::Prompt => LoopChange::Prompt(text),
            TextField::Marker => LoopChange::Marker(text),
            TextField::JudgePrompt => LoopChange::JudgePrompt(text),
        }
    }
}

pub fn fields() -> Vec<LoopField> {
    use crate::settings::{AGENT_MODELS, AgentMode};
    vec![
        LoopField {
            title: "Template",
            description: "The loop's shape.",
            control: FieldControl::Choice(|s| {
                LoopTemplate::ALL
                    .iter()
                    .map(|t| {
                        (
                            t.label().to_string(),
                            LoopChange::Template(*t),
                            s.plan.template == *t,
                        )
                    })
                    .collect()
            }),
            applies: always,
        },
        LoopField {
            title: "Parallel candidates",
            description: "Best-of-N: attempts per round, each in its own worktree.",
            control: FieldControl::Choice(|s| {
                [2u8, 3, 4, 5]
                    .map(|n| (n.to_string(), LoopChange::Workers(n), s.plan.workers == n))
                    .into_iter()
                    .collect()
            }),
            applies: |t| t == LoopTemplate::BestOfN,
        },
        LoopField {
            title: "Goal",
            description: "What the swarm works toward; {{goal}} in the prompt.",
            control: FieldControl::Text(TextField::Goal),
            applies: always,
        },
        LoopField {
            title: "Prompt",
            description: "Sent each iteration.",
            control: FieldControl::Text(TextField::Prompt),
            applies: always,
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
            applies: |t| t != LoopTemplate::BestOfN,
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
            applies: always,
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
            applies: always,
        },
        LoopField {
            title: "Done when the reply contains",
            description: "Ralph: {{marker}} in the prompt.",
            control: FieldControl::Text(TextField::Marker),
            applies: |t| t == LoopTemplate::Ralph,
        },
        LoopField {
            title: "Judge prompt",
            description: "Judged templates: {{goal}} {{iteration}} {{candidates}} {{winner}}.",
            control: FieldControl::Text(TextField::JudgePrompt),
            applies: LoopTemplate::judged,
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
            applies: always,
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
            applies: always,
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
            applies: always,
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
            applies: always,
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
    Judge,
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
        let start = PlanStep {
            id: 0,
            kind: StepKind::Start,
            title: "Goal".into(),
            detail: vec![if goal.trim().is_empty() {
                "Not set yet".into()
            } else {
                goal.trim().into()
            }],
        };
        let edge = |from: u8, to: u8, label: &str, back: bool| PlanEdge {
            from,
            to,
            label: label.into(),
            back,
        };
        let guards = self.guards.summary();
        match self.template {
            LoopTemplate::Ralph => PlanGraph {
                steps: vec![
                    start,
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
                    edge(0, 1, "", false),
                    edge(1, 2, "pass", false),
                    edge(1, 1, &format!("not done ↺ {guards}"), true),
                ],
            },
            LoopTemplate::BestOfN => PlanGraph {
                steps: vec![
                    start,
                    PlanStep {
                        id: 1,
                        kind: StepKind::Agent,
                        title: format!("{} candidates", self.workers),
                        detail: vec![
                            "In parallel, each in its own worktree".into(),
                            "Round 2+ branch from the winner".into(),
                            format!("{model} · {mode}"),
                        ],
                    },
                    PlanStep {
                        id: 2,
                        kind: StepKind::Judge,
                        title: "Judge".into(),
                        detail: vec![
                            "Compares the candidates' work".into(),
                            "Picks a winner".into(),
                        ],
                    },
                    PlanStep {
                        id: 3,
                        kind: StepKind::Done,
                        title: "Done".into(),
                        detail: vec!["Winner's branch has the result".into()],
                    },
                ],
                edges: vec![
                    edge(0, 1, "", false),
                    edge(1, 2, "", false),
                    edge(2, 3, "pass", false),
                    edge(2, 1, &format!("fail: feedback ↺ {guards}"), true),
                ],
            },
            LoopTemplate::ImplementReview => PlanGraph {
                steps: vec![
                    start,
                    PlanStep {
                        id: 1,
                        kind: StepKind::Agent,
                        title: "Implement".into(),
                        detail: vec![
                            self.carry.label().into(),
                            format!("{model} · {mode}"),
                            format!("“{prompt}”"),
                        ],
                    },
                    PlanStep {
                        id: 2,
                        kind: StepKind::Judge,
                        title: "Review".into(),
                        detail: vec![
                            "Reads the diff, runs the tests".into(),
                            "Approves or requests changes".into(),
                        ],
                    },
                    PlanStep {
                        id: 3,
                        kind: StepKind::Done,
                        title: "Done".into(),
                        detail: vec!["Reviewer approved".into()],
                    },
                ],
                edges: vec![
                    edge(0, 1, "", false),
                    edge(1, 2, "", false),
                    edge(2, 3, "approved", false),
                    edge(2, 1, &format!("changes requested ↺ {guards}"), true),
                ],
            },
        }
    }
}

/// What cleaning up a finished run removes: its candidate worktrees, and
/// the branches of every candidate except the final winner.
#[derive(Clone, Debug, PartialEq)]
pub struct Cleanup {
    /// (path, branch, delete the branch too)
    pub worktrees: Vec<(String, String, bool)>,
    /// The branch that keeps the result, if there was a winner.
    pub keep: Option<String>,
}

/// The cleanup for a finished run with app-made candidate worktrees (`None`
/// if there's nothing to clean or the run is still going). Only worktrees the
/// app created (`.claude/worktrees/`, `overhead/` branches) are touched; with
/// no winner every branch is kept.
pub fn cleanup_plan(board: &Board, swarm: SwarmId) -> Option<Cleanup> {
    let run = board.swarm(swarm)?.run.as_ref()?;
    if !matches!(run.state, RunState::Finished(_)) || run.cleaned {
        return None;
    }
    let keep = run
        .history
        .iter()
        .rev()
        .find_map(|r| r.winner_branch.clone());
    let mut seen = std::collections::HashSet::new();
    let worktrees: Vec<(String, String, bool)> = run
        .history
        .iter()
        .flat_map(|r| r.targets.iter().chain(std::iter::once(&r.target)))
        .filter_map(|t| board.session(t.session)?.worktree)
        .filter(|id| seen.insert(*id))
        .filter_map(|id| board.worktree(id))
        .filter(|w| w.path.contains("/.claude/worktrees/") && w.branch.starts_with("overhead/"))
        .map(|w| {
            let delete_branch = keep.is_some() && keep.as_deref() != Some(w.branch.as_str());
            (w.path.clone(), w.branch.clone(), delete_branch)
        })
        .collect();
    (!worktrees.is_empty()).then_some(Cleanup { worktrees, keep })
}

/// Merging a Best-of-N winner back where the run started.
#[derive(Clone, Debug, PartialEq)]
pub struct Merge {
    pub branch: String,
    /// The worktree (checkout) to merge into, and its branch.
    pub into_path: String,
    pub into_branch: String,
    pub message: String,
}

/// The merge for a finished run's latest winner, if any (and not merged
/// yet). `completed_only` restricts it to runs whose judge passed.
pub fn merge_plan(board: &Board, swarm: SwarmId, completed_only: bool) -> Option<Merge> {
    let s = board.swarm(swarm)?;
    let run = s.run.as_ref()?;
    let RunState::Finished(reason) = &run.state else {
        return None;
    };
    if run.merged.is_some() || (completed_only && *reason != FinishReason::Completed) {
        return None;
    }
    let branch = run
        .history
        .iter()
        .rev()
        .find_map(|r| r.winner_branch.clone())?;
    let into = valid_placement(board, swarm, run.placement)
        .worktree
        .and_then(|id| board.worktree(id))?;
    if into.branch == branch {
        return None;
    }
    Some(Merge {
        message: format!(
            "Merge {branch}: {} (overhead loop \"{}\")",
            excerpt(&s.goal, 60),
            s.name
        ),
        branch,
        into_path: into.path.clone(),
        into_branch: into.branch.clone(),
    })
}

/// The plan was edited after the running iteration started: the edits apply
/// from the next iteration.
pub fn edits_pending(swarm: &crate::model::Swarm) -> bool {
    swarm
        .run
        .as_ref()
        .and_then(|r| r.active.first())
        .is_some_and(|a| a.rev < swarm.plan.rev)
}

/// After loading from disk: the agents that ran a loop's iteration are gone.
/// Pause the run and forget the half-done iteration so Resume retries it.
pub fn settle_after_load(run: &mut LoopRun) {
    if run.state == RunState::Running {
        run.state = RunState::Paused;
    }
    if !run.active.is_empty() {
        run.active.clear();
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

    fn fake_worktree(name: &str, _base: Option<&str>) -> Result<(String, String), String> {
        Ok((format!("/tmp/wt/{name}"), format!("overhead/{name}")))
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
            .first()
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
            make_worktree: &fake_worktree,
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
            make_worktree: &fake_worktree,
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
            make_worktree: &fake_worktree,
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
            make_worktree: &fake_worktree,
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
            make_worktree: &fake_worktree,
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
            make_worktree: &fake_worktree,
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
    fn judged_templates_use_a_prompt_without_the_done_marker() {
        let mut plan = LoopPlan::default();
        plan.apply(&LoopChange::Template(LoopTemplate::BestOfN));
        assert!(!plan.render("g", 1, None).contains(DEFAULT_MARKER));
        plan.apply(&LoopChange::Template(LoopTemplate::Ralph));
        assert!(plan.render("g", 1, None).contains(DEFAULT_MARKER));
        // An edited prompt survives template changes.
        plan.apply(&LoopChange::Prompt("custom {{goal}}".into()));
        plan.apply(&LoopChange::Template(LoopTemplate::ImplementReview));
        assert_eq!(plan.prompt, "custom {{goal}}");
    }

    #[test]
    fn cleanup_removes_candidates_and_keeps_the_winners_branch() {
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::BestOfN));
        board.update_loop(swarm, &LoopChange::Workers(2));
        let (defaults, cwd) = env(0);
        let make = |name: &str, _: Option<&str>| {
            Ok((
                format!("/r/.claude/worktrees/{name}"),
                format!("overhead/{name}"),
            ))
        };
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &make,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        assert_eq!(cleanup_plan(&board, swarm), None, "still running");
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        for a in &run.active {
            reply(&mut board, &a.target, "done");
        }
        tick(&mut board, &e);
        let judge = board
            .swarm(swarm)
            .unwrap()
            .run
            .as_ref()
            .unwrap()
            .judge()
            .unwrap()
            .target
            .clone();
        reply(&mut board, &judge, "VERDICT: PASS\nWINNER: 2");
        tick(&mut board, &e);
        let plan = cleanup_plan(&board, swarm).unwrap();
        assert_eq!(plan.keep.as_deref(), Some("overhead/loop-1-2"));
        assert_eq!(
            plan.worktrees,
            vec![
                (
                    "/r/.claude/worktrees/loop-1-1".into(),
                    "overhead/loop-1-1".into(),
                    true
                ),
                (
                    "/r/.claude/worktrees/loop-1-2".into(),
                    "overhead/loop-1-2".into(),
                    false
                ),
            ]
        );
        // The judge's (main) worktree isn't the app's: never touched.
        board
            .swarm_mut(swarm)
            .unwrap()
            .run
            .as_mut()
            .unwrap()
            .cleaned = true;
        assert_eq!(cleanup_plan(&board, swarm), None, "once");
    }

    #[test]
    fn merge_targets_the_checkout_the_run_started_from() {
        let (mut board, swarm) = board_with_swarm();
        let main = board.add_worktree("/r".into(), "main".into());
        let _ = main;
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::BestOfN));
        board.update_loop(swarm, &LoopChange::Workers(2));
        let (defaults, cwd) = env(0);
        let make = |name: &str, _: Option<&str>| {
            Ok((
                format!("/r/.claude/worktrees/{name}"),
                format!("overhead/{name}"),
            ))
        };
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &make,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        assert_eq!(merge_plan(&board, swarm, false), None, "running");
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        for a in &run.active {
            reply(&mut board, &a.target, "done");
        }
        tick(&mut board, &e);
        let judge = board
            .swarm(swarm)
            .unwrap()
            .run
            .as_ref()
            .unwrap()
            .judge()
            .unwrap()
            .target
            .clone();
        reply(&mut board, &judge, "VERDICT: PASS\nWINNER: 2");
        tick(&mut board, &e);
        let merge = merge_plan(&board, swarm, true).unwrap();
        assert_eq!(merge.branch, "overhead/loop-1-2");
        assert_eq!(
            (merge.into_path.as_str(), merge.into_branch.as_str()),
            ("/r", "main")
        );
        assert!(merge.message.contains("Make the tests pass"));
        board.swarm_mut(swarm).unwrap().run.as_mut().unwrap().merged = Some(merge.branch);
        assert_eq!(merge_plan(&board, swarm, false), None, "once");
    }

    #[test]
    fn stopped_runs_without_a_winner_keep_every_branch() {
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::BestOfN));
        let (defaults, cwd) = env(0);
        let make = |name: &str, _: Option<&str>| {
            Ok((
                format!("/r/.claude/worktrees/{name}"),
                format!("overhead/{name}"),
            ))
        };
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &make,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        for a in &run.active {
            reply(&mut board, &a.target, "same");
        }
        tick(&mut board, &e);
        let judge = board
            .swarm(swarm)
            .unwrap()
            .run
            .as_ref()
            .unwrap()
            .judge()
            .unwrap()
            .target
            .clone();
        reply(&mut board, &judge, "no verdict at all");
        tick(&mut board, &e);
        control(&mut board, swarm, LoopControl::Stop, &e).unwrap();
        // Round 1 had a judged record (winner = first candidate by default).
        let plan = cleanup_plan(&board, swarm).unwrap();
        assert!(plan.keep.is_some());
        // A run stopped before any judgment keeps everything.
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::BestOfN));
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        control(&mut board, swarm, LoopControl::Stop, &e).unwrap();
        assert_eq!(
            cleanup_plan(&board, swarm),
            None,
            "no finished iterations recorded"
        );
    }

    #[test]
    fn verdicts_parse_from_the_judges_reply() {
        let v = parse_verdict(
            "Looked at all three.\n\n**VERDICT: FAIL**\nWINNER: candidate 2\nFEEDBACK: Keep 2's cache,\nbut add eviction.",
        );
        assert!(!v.pass);
        assert_eq!(v.winner, Some(2));
        assert_eq!(v.feedback, "Keep 2's cache,\nbut add eviction.");
        let v = parse_verdict("verdict: pass\nFeedback: ship it");
        assert!(v.pass);
        assert_eq!(v.winner, None);
        // No verdict: a fail, and the whole reply is the feedback.
        let v = parse_verdict("I ran out of time.");
        assert!(!v.pass);
        assert_eq!(v.feedback, "I ran out of time.");
    }

    #[test]
    fn best_of_n_fans_out_judges_and_builds_on_the_winner() {
        use std::cell::RefCell;
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::BestOfN));
        board.update_loop(swarm, &LoopChange::Workers(3));
        let (defaults, cwd) = env(0);
        let made: RefCell<Vec<(String, Option<String>)>> = RefCell::default();
        let make = |name: &str, base: Option<&str>| {
            made.borrow_mut()
                .push((name.to_string(), base.map(str::to_string)));
            fake_worktree(name, base)
        };
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &make,
        };

        let cmds = control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        assert_eq!(cmds.len(), 3);
        assert!(cmds.iter().all(
            |c| matches!(c, AgentCommand::Start { prompt, .. } if prompt.contains("candidate"))
        ));
        assert_eq!(
            made.borrow()
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>(),
            ["loop-1-1", "loop-1-2", "loop-1-3"]
        );
        assert!(made.borrow().iter().all(|(_, base)| base.is_none()));
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        // Each candidate works in its own worktree.
        let worktrees: Vec<_> = run
            .active
            .iter()
            .map(|a| board.session(a.target.session).unwrap().worktree)
            .collect();
        assert_eq!(worktrees.len(), 3);
        assert!(worktrees.windows(2).all(|w| w[0] != w[1]));

        // Nothing happens until every candidate is done.
        let targets: Vec<Target> = run.active.iter().map(|a| a.target.clone()).collect();
        reply(&mut board, &targets[0], "one");
        reply(&mut board, &targets[1], "two");
        assert!(tick(&mut board, &e).is_empty());
        reply(&mut board, &targets[2], "three");
        let cmds = tick(&mut board, &e);
        let judge_prompt = match &cmds[..] {
            [AgentCommand::Start { prompt, .. }] => prompt.clone(),
            other => panic!("expected the judge, got {other:?}"),
        };
        assert!(judge_prompt.contains("Candidate 2: branch `overhead/loop-1-2`"));
        assert!(judge_prompt.contains("> two"));
        assert!(judge_prompt.contains("WINNER:"));
        assert_eq!(commands_status(&board, swarm), "judging");

        // Judge: not yet, candidate 2 is best.
        let judge = board
            .swarm(swarm)
            .unwrap()
            .run
            .as_ref()
            .unwrap()
            .judge()
            .unwrap()
            .target
            .clone();
        reply(
            &mut board,
            &judge,
            "VERDICT: FAIL\nWINNER: 2\nFEEDBACK: add eviction",
        );
        let cmds = tick(&mut board, &e);
        assert_eq!(cmds.len(), 3, "round 2 fans out again");
        assert!(cmds.iter().all(
            |c| matches!(c, AgentCommand::Start { prompt, .. } if prompt.contains("add eviction"))
        ));
        assert!(
            made.borrow()[3..]
                .iter()
                .all(|(_, base)| base.as_deref() == Some("overhead/loop-1-2"))
        );
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        assert_eq!(run.history[0].winner, Some(2));
        assert_eq!(run.history[0].targets.len(), 4, "3 candidates + judge");

        for a in run.active.clone() {
            reply(&mut board, &a.target, "done");
        }
        tick(&mut board, &e);
        let judge = board
            .swarm(swarm)
            .unwrap()
            .run
            .as_ref()
            .unwrap()
            .judge()
            .unwrap()
            .target
            .clone();
        reply(
            &mut board,
            &judge,
            "VERDICT: PASS\nWINNER: 3\nFEEDBACK: good",
        );
        tick(&mut board, &e);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
        let last = board
            .swarm(swarm)
            .unwrap()
            .run
            .as_ref()
            .unwrap()
            .history
            .last()
            .cloned()
            .unwrap();
        assert_eq!(last.winner_branch.as_deref(), Some("overhead/loop-2-3"));
    }

    fn commands_status(board: &Board, swarm: SwarmId) -> String {
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        if run.judge().is_some() {
            "judging".into()
        } else {
            "working".into()
        }
    }

    #[test]
    fn implement_review_loops_on_reviewer_feedback() {
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::ImplementReview));
        assert_eq!(board.swarm(swarm).unwrap().plan.carry, Carry::SameBranch);
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let implementer = active(&board, swarm).unwrap();
        reply(&mut board, &implementer, "Implemented the parser.");
        let cmds = tick(&mut board, &e);
        let review = match &cmds[..] {
            [AgentCommand::Start { target, prompt, .. }] => {
                assert!(prompt.contains("Implemented the parser."));
                assert!(
                    !prompt.contains("WINNER"),
                    "one implementer, no winner to pick"
                );
                target.clone()
            }
            other => panic!("expected the reviewer, got {other:?}"),
        };
        // The reviewer works where the implementer did.
        assert_eq!(
            board.session(review.session).unwrap().worktree,
            board.session(implementer.session).unwrap().worktree
        );
        reply(
            &mut board,
            &review,
            "VERDICT: FAIL\nFEEDBACK: handle empty input",
        );
        let cmds = tick(&mut board, &e);
        // Same conversation: the feedback goes back to the implementer.
        assert!(
            matches!(&cmds[..], [AgentCommand::Send { target, text }] if *target == implementer && text.contains("handle empty input"))
        );
        reply(&mut board, &implementer, "Handled it.");
        tick(&mut board, &e);
        let review = board
            .swarm(swarm)
            .unwrap()
            .run
            .as_ref()
            .unwrap()
            .judge()
            .unwrap()
            .target
            .clone();
        reply(&mut board, &review, "VERDICT: PASS\nFEEDBACK: lgtm");
        tick(&mut board, &e);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
    }

    #[test]
    fn worktree_failures_stop_the_run_with_the_reason() {
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::BestOfN));
        let (defaults, cwd) = env(0);
        let fail = |_: &str, _: Option<&str>| Err("not a git repository".to_string());
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fail,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Error(
                "couldn't create a worktree: not a git repository".into()
            ))
        );
    }

    #[test]
    fn runs_saved_with_a_single_active_table_still_load() {
        let toml = r#"
            state = "Running"
            iteration = 1
            started_at = 0
            history = []
            [placement]
            [active]
            iteration = 1
            [active.target]
            session = 3
            node = 4
        "#;
        let run: LoopRun = toml::from_str(toml).unwrap();
        assert_eq!(run.active.len(), 1);
        assert_eq!(run.active[0].role, Role::Worker);
    }

    #[test]
    fn nothing_spent_is_positive_zero() {
        let (board, _) = board_with_swarm();
        let run = LoopRun {
            state: RunState::Running,
            iteration: 0,
            placement: Placement::default(),
            started_at: 0,
            active: Vec::new(),
            history: Vec::new(),
            cleaned: false,
            merged: None,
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
            make_worktree: &fake_worktree,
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
            make_worktree: &fake_worktree,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let mut run = board.swarm(swarm).unwrap().run.clone().unwrap();
        settle_after_load(&mut run);
        assert_eq!(run.state, RunState::Paused);
        assert_eq!((run.iteration, run.active.len()), (0, 0));
    }

    /// The demo agents run judged templates on their own: the judge
    /// approves in round 2.
    #[test]
    fn mock_backend_completes_judged_loops() {
        for template in [LoopTemplate::BestOfN, LoopTemplate::ImplementReview] {
            let (mut board, swarm) = board_with_swarm();
            board.update_loop(swarm, &LoopChange::Template(template));
            let (defaults, cwd) = env(0);
            let e = LoopEnv {
                defaults: &defaults,
                model_label: "claude",
                now: 0,
                cwd_for: &cwd,
                make_worktree: &fake_worktree,
            };
            let mut backend = MockBackend::default();
            for c in control(&mut board, swarm, LoopControl::Start, &e).unwrap() {
                backend.submit(c);
            }
            for _ in 0..5000 {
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
                RunState::Finished(FinishReason::Completed),
                "{template:?}"
            );
            let run = board.swarm(swarm).unwrap().run.clone().unwrap();
            assert_eq!(run.history.len(), 2, "{template:?}");
            if template == LoopTemplate::BestOfN {
                assert_eq!(run.history[1].winner, Some(2));
            }
        }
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
            make_worktree: &fake_worktree,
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
