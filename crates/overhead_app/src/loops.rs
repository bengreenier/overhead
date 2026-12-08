//! Swarm loops: what differentiates a swarm from a single agent session.
//!
//! Every swarm has a [`LoopPlan`] (template + parameters; see NOTES.md
//! "swarm loops") and at most one [`LoopRun`]. The app drives the loop: the
//! engine here is pure. It reads and changes the [`Board`] through its normal
//! methods and returns the [`AgentCommand`]s to submit, so it's unit-tested
//! against a plain board and the `MockBackend`.
//!
//! Templates (Ralph, Best-of-N, Implement ↔ Review) generate a plan's
//! steps; editing a step in planning mode makes the plan `Custom`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::backend::{AgentCommand, AgentDefaults};
use crate::model::{
    AgentUpdate, Board, EntryKind, Placement, SessionBody, SessionId, Status, SwarmId, Target,
};

/// Default prompt for the Repeat-until-done template. `{{…}}` are filled each
/// round.
pub const DEFAULT_PROMPT: &str = "{{goal}}\n\n\
This is round {{iteration}} of at most {{max_iterations}} in a loop working toward that goal. \
Work done in earlier rounds is in the repository.{{previous}}\n\n\
Make concrete progress now. When the goal is fully achieved and verified, end your reply with {{marker}}.";

/// Default worker prompt for judged templates: the judge decides when the
/// goal is met, so there's no done marker to ask for.
pub const DEFAULT_WORKER_PROMPT: &str = "{{goal}}\n\n\
This is round {{iteration}} of at most {{max_iterations}} in a loop working toward that goal. \
Work done in earlier rounds is in the repository.{{previous}}\n\n\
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
    /// Steps edited by hand in planning mode (no longer generated).
    Custom,
}

impl LoopTemplate {
    pub const ALL: [LoopTemplate; 3] = [
        LoopTemplate::Ralph,
        LoopTemplate::BestOfN,
        LoopTemplate::ImplementReview,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LoopTemplate::Ralph => "Repeat until done",
            LoopTemplate::BestOfN => "Best-of-N",
            LoopTemplate::ImplementReview => "Implement ↔ Review",
            LoopTemplate::Custom => "Custom",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            LoopTemplate::Ralph => "One agent, repeated until it says it's done.",
            LoopTemplate::BestOfN => {
                "Parallel attempts in separate worktrees; a judge picks a winner."
            }
            LoopTemplate::ImplementReview => {
                "An implementer and a reviewer, until the reviewer approves."
            }
            LoopTemplate::Custom => "Your own steps: select one in the diagram to edit it.",
        }
    }

    /// Whether a judge agent decides each iteration (vs the done marker).
    pub fn judged(self) -> bool {
        matches!(self, LoopTemplate::BestOfN | LoopTemplate::ImplementReview)
    }
}

/// The guided loop setup (⌘K → "Set up a loop"): a few plain questions,
/// turned into a template and guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoneWhen {
    /// A shell command passes (tests, build, lint).
    Check,
    /// Another agent reviews the work.
    Review,
    /// The agent says it's done.
    AgentSays,
}

/// How big the job is: sets the round, money and time limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    Small,
    Medium,
    Large,
}

impl Effort {
    pub const ALL: [Effort; 3] = [Effort::Small, Effort::Medium, Effort::Large];

    /// (rounds, dollars per attempt, minutes).
    fn limits(self) -> (u32, f64, u32) {
        match self {
            Effort::Small => (3, 2.0, 30),
            Effort::Medium => (5, 5.0, 60),
            Effort::Large => (10, 15.0, 180),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Effort::Small => "Small: a focused fix",
            Effort::Medium => "Medium: a feature or a few files",
            Effort::Large => "Large: a broad change or migration",
        }
    }
}

/// The answers to the guided setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recipe {
    pub done: DoneWhen,
    /// Parallel attempts per round (1: a single line of work).
    pub attempts: u8,
    pub effort: Effort,
}

impl Recipe {
    pub fn template(&self) -> LoopTemplate {
        match (self.attempts > 1, self.done) {
            (true, _) => LoopTemplate::BestOfN,
            (false, DoneWhen::Review) => LoopTemplate::ImplementReview,
            (false, _) => LoopTemplate::Ralph,
        }
    }

    /// Spending cap: every parallel attempt costs about as much as one.
    pub fn budget(&self) -> f64 {
        self.effort.limits().1 * f64::from(self.attempts.max(1))
    }

    /// The plan edits that set the loop up.
    pub fn changes(&self) -> Vec<LoopChange> {
        let (rounds, _, minutes) = self.effort.limits();
        let mut out = vec![LoopChange::Template(self.template())];
        if self.attempts > 1 {
            out.push(LoopChange::Workers(self.attempts));
        }
        out.extend([
            LoopChange::MaxIterations(rounds),
            LoopChange::Budget(Some(self.budget())),
            LoopChange::TimeLimit(Some(minutes)),
        ]);
        out
    }

    /// One line: what will be created.
    pub fn summary(&self) -> String {
        let (rounds, _, minutes) = self.effort.limits();
        let shape = match self.template() {
            LoopTemplate::BestOfN => format!("Best-of-N, {} attempts a round", self.attempts),
            t => t.label().to_string(),
        };
        format!(
            "{shape} · up to {rounds} rounds · ${:.0} cap · {}",
            self.budget(),
            if minutes >= 60 {
                format!("{}h", minutes / 60)
            } else {
                format!("{minutes}m")
            }
        )
    }

    /// Why this loop fits the answers, and what happens next.
    pub fn advice(&self) -> String {
        let shape = match self.template() {
            LoopTemplate::BestOfN => format!(
                "Best-of-N: {} agents attack each round in separate worktrees and a judge \
                 keeps the best; the next round builds on the winner. Worth it when there's \
                 more than one plausible approach; costs about {}× a single agent.",
                self.attempts, self.attempts
            ),
            LoopTemplate::ImplementReview => "Implement ↔ Review: one agent does the work, a \
                 second reviews the diff and either approves or sends concrete feedback for \
                 the next pass. Good when \"done\" takes judgment."
                .to_string(),
            _ => "Repeat until done: one agent, restarted fresh each round with the repo \
                  as its memory, until it says it's done. The simplest loop and the cheapest."
                .to_string(),
        };
        let done = match self.done {
            DoneWhen::Check => {
                " It stops when your check command passes; you'll type it after the goal."
            }
            DoneWhen::Review if self.attempts > 1 => " The judge decides when the goal is met.",
            DoneWhen::Review => "",
            DoneWhen::AgentSays => {
                " It stops when the agent replies with the done marker. Agents tend to call it \
                 early; a check command is more reliable."
            }
        };
        format!("{shape}{done} Next: type the goal, then press Start on the swarm.")
    }
}

/// Default prompt for the judge / reviewer.
pub const DEFAULT_JUDGE_PROMPT: &str = "You are reviewing round {{iteration}} of work toward this goal:\n\
{{goal}}\n\n\
{{candidates}}\n\n\
Inspect the work itself (files on disk, `git diff`, run the tests as needed), not just the messages. \
Then call the `submit_verdict` tool once with your verdict. Only if you don't have that tool, end your reply with these lines instead:\n\
VERDICT: PASS if the goal is fully achieved, otherwise VERDICT: FAIL\n\
{{winner}}\
FEEDBACK: concrete guidance for the next attempt.";

/// Default question for a Human step.
pub const DEFAULT_HUMAN_PROMPT: &str =
    "Round {{iteration}} is ready for you. Approve it, or send it back with feedback.";

/// Who answers a judge or review step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum JudgeWith {
    /// An agent session with the judge prompt (and `submit_verdict`).
    #[default]
    Agent,
    /// A Jev (or Jev-compatible) decision model (`jev.rs`): one request,
    /// a probability for "achieved" and which candidate is best.
    Jev,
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
            Carry::Fresh => "Fresh session each round",
            Carry::SameBranch => "Same conversation",
            Carry::ForkPrevious => "Fork the previous round",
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
    /// A check command running longer than this is killed and fails.
    pub check_timeout_minutes: Option<u32>,
    /// At most this many agents working at once across parallel branches
    /// (`None`: no cap). A branch waits for room before it starts agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_agents: Option<u32>,
}

impl Default for Guards {
    fn default() -> Self {
        Guards {
            max_iterations: 5,
            budget_usd: Some(5.0),
            max_minutes: Some(60),
            stall_after: 2,
            check_timeout_minutes: Some(10),
            max_agents: None,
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
    /// Who judges: an agent, or Jev.
    pub judge_with: JudgeWith,
    /// Jev judges: pass when the probability it's achieved is at least this.
    pub jev_pass_at: f64,
    /// A shell command checked after the agents work (empty: none).
    pub check: String,
    /// Check commands a human approved to run (exact text).
    pub approved: Vec<String>,
    /// The loop as steps (generated from the template and the fields above).
    pub steps: Vec<Step>,
}

/// A step's identity within its plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StepId(pub u8);

impl std::fmt::Display for StepId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Where an edge goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Next {
    Step(StepId),
    /// End the run (completed on a pass, failed on a fail).
    Finish,
}

/// How a step's work came out. Each outcome a step can have needs an exit.
/// Judges can have named outcomes of their own ("needs tests") besides
/// pass and fail. Saved as a string (`"pass"`, `"fail"` or the name).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Outcome {
    Pass,
    Fail,
    Named(String),
}

impl From<String> for Outcome {
    fn from(s: String) -> Self {
        match s.as_str() {
            "pass" => Outcome::Pass,
            "fail" => Outcome::Fail,
            _ => Outcome::Named(s),
        }
    }
}

impl From<Outcome> for String {
    fn from(o: Outcome) -> Self {
        match o {
            Outcome::Pass => "pass".into(),
            Outcome::Fail => "fail".into(),
            Outcome::Named(name) => name,
        }
    }
}

impl Outcome {
    /// "passes" / "fails" / "says “needs tests”", for messages.
    fn verb(&self) -> String {
        match self {
            Outcome::Pass => "passes".into(),
            Outcome::Fail => "fails".into(),
            Outcome::Named(name) => format!("says “{name}”"),
        }
    }
}

/// `name` trimmed, if it can be a new named outcome: not blank, not pass /
/// fail, not already in `taken`.
fn outcome_name(name: &str, taken: &[String]) -> Option<String> {
    let name = name.trim();
    let reserved = same_name(name, "pass") || same_name(name, "fail");
    (!name.is_empty() && !reserved && !taken.iter().any(|t| same_name(t, name)))
        .then(|| name.to_string())
}

/// A check's exit code that means a named outcome ("2 = flaky").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodeOutcome {
    pub code: i32,
    pub outcome: String,
}

/// Two outcome names mean the same thing: case, spaces, `-` and `_` aside
/// ("needs tests" = "NEEDS_TESTS").
pub fn same_name(a: &str, b: &str) -> bool {
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let a = norm(a);
    !a.is_empty() && a == norm(b)
}

/// A step's name in prompts: its title in lowercase with each run of
/// anything but letters and digits as one `_` ("Write tests" →
/// `write_tests`). Derived, never stored, so renaming a step renames it
/// (and `LoopPlan::apply` rewrites the prompts that use the old name).
pub fn step_name(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_end_matches('_').to_string()
}

/// What a prompt can read from an earlier step as `{{name.field}}`.
pub const RESULT_FIELDS: [&str; 5] = ["reply", "feedback", "output", "outcome", "branch"];

/// The `{{name.field}}` references in `text`: (byte range, name, field).
/// Anything else in braces (`{{goal}}`) isn't one.
fn scan_refs(text: &str) -> Vec<(std::ops::Range<usize>, &str, &str)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find("{{").map(|i| from + i) {
        let Some(close) = text[open + 2..].find("}}").map(|i| open + 2 + i) else {
            break;
        };
        let inner = &text[open + 2..close];
        let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
        match inner.trim().split_once('.') {
            Some((name, field)) if word(name) && word(field) => {
                out.push((open..close + 2, name, field));
                from = close + 2;
            }
            // `{{ {{x.y}}`: try again from the inner braces.
            _ => from = open + 2,
        }
    }
    out
}

/// `text` with each `{{name.field}}` replaced by `value(name, field)`; a
/// `None` leaves the reference as written.
fn replace_refs(text: &str, mut value: impl FnMut(&str, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (range, name, field) in scan_refs(text) {
        if let Some(v) = value(name, field) {
            out.push_str(&text[last..range.start]);
            out.push_str(&v);
            last = range.end;
        }
    }
    out.push_str(&text[last..]);
    out
}

/// What one step produced the last time it ran, for later prompts'
/// `{{name.field}}`. Kept across rounds: a step that runs later in the
/// round reads as its previous round's result (empty in round 1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepResult {
    pub step: StepId,
    pub iteration: u32,
    pub outcome: Outcome,
    /// An agent's final message (several workers: each, numbered); a
    /// judge's reply.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reply: String,
    /// A judge's feedback; why a check failed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub feedback: String,
    /// What a check printed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    /// The branch the work is on (a judge: its winner's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl StepResult {
    fn field(&self, field: &str) -> Option<String> {
        Some(match field {
            "reply" => self.reply.clone(),
            "feedback" => self.feedback.clone(),
            "output" => self.output.clone(),
            "outcome" => match &self.outcome {
                Outcome::Pass => "pass".into(),
                Outcome::Fail => "fail".into(),
                Outcome::Named(n) => n.clone(),
            },
            "branch" => self.branch.clone().unwrap_or_default(),
            _ => return None,
        })
    }
}

/// What a step produced besides its outcome, handed to `follow`, which
/// records it as the step's [`StepResult`].
#[derive(Clone, Debug, Default)]
struct Got {
    reply: String,
    feedback: String,
    output: String,
    branch: Option<String>,
}

/// Where a step goes for one of its outcomes. With `max`, the exit can be
/// taken that many times per round; after that the outcome goes to `then`
/// (Done when unset). That's how an inner retry ("fix it up to 3 times")
/// gets a limit of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Exit {
    pub outcome: Outcome,
    pub to: Next,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<Next>,
}

impl Exit {
    pub fn new(outcome: Outcome, to: Next) -> Self {
        Exit {
            outcome,
            to,
            max: None,
            then: None,
        }
    }

    /// Where it goes once its `max` is used up.
    pub fn fallback(&self) -> Option<Next> {
        self.max.map(|_| self.then.unwrap_or(Next::Finish))
    }
}

/// One step of a loop: what it does and where each outcome leads. Steps
/// form a graph: the first step is the entry, and entering it again starts
/// a new round (iteration). List order is only for display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub id: StepId,
    pub title: String,
    pub work: StepWork,
    #[serde(default)]
    pub exits: Vec<Exit>,
    /// Model for this step's agents (`None`: the loop's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Permission mode for this step's agents (`None`: the loop's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<crate::settings::AgentMode>,
    /// A check step's timeout in minutes (`None`: the loop's; 0: none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u32>,
    /// Plans saved before exits had `on_pass` / `on_fail`; moved into
    /// `exits` by `LoopPlan::normalize`.
    #[serde(default, rename = "on_pass", skip_serializing)]
    legacy_pass: Option<Next>,
    #[serde(default, rename = "on_fail", skip_serializing)]
    legacy_fail: Option<Next>,
}

impl Step {
    pub fn new(
        id: StepId,
        title: impl Into<String>,
        work: StepWork,
        pass: Next,
        fail: Next,
    ) -> Self {
        Step {
            id,
            title: title.into(),
            work,
            exits: vec![
                Exit::new(Outcome::Pass, pass),
                Exit::new(Outcome::Fail, fail),
            ],
            model: None,
            mode: None,
            timeout: None,
            legacy_pass: None,
            legacy_fail: None,
        }
    }

    /// Where `outcome` leads (`None`: nowhere yet).
    pub fn next(&self, outcome: &Outcome) -> Option<Next> {
        self.exit(outcome).map(|e| e.to)
    }

    pub fn exit(&self, outcome: &Outcome) -> Option<&Exit> {
        self.exits.iter().find(|e| &e.outcome == outcome)
    }

    /// Everywhere the outcomes this step can actually have may lead,
    /// fallbacks of capped exits included (a non-deciding agent's leftover
    /// fail exit is never taken).
    pub fn takeable(&self) -> impl Iterator<Item = Next> + '_ {
        self.outcomes()
            .into_iter()
            .filter_map(|o| self.exit(&o))
            .flat_map(|e| std::iter::once(e.to).chain(e.fallback()))
    }

    /// The outcomes this step's work can have. An agent step that doesn't
    /// decide always passes; a judge can also have its named outcomes.
    pub fn outcomes(&self) -> Vec<Outcome> {
        match &self.work {
            StepWork::Agent { decides: false, .. } => vec![Outcome::Pass],
            StepWork::Judge { options, .. } | StepWork::Human { options, .. } => {
                [Outcome::Pass, Outcome::Fail]
                    .into_iter()
                    .chain(options.iter().map(|o| Outcome::Named(o.clone())))
                    .collect()
            }
            StepWork::Split { lanes } => lanes.iter().map(|l| Outcome::Named(l.clone())).collect(),
            StepWork::Check { codes, .. } => {
                let mut out = vec![Outcome::Pass, Outcome::Fail];
                for c in codes {
                    let named = Outcome::Named(c.outcome.clone());
                    if !out.contains(&named) {
                        out.push(named);
                    }
                }
                out
            }
            _ => vec![Outcome::Pass, Outcome::Fail],
        }
    }

    /// A judge's (or human's) named outcome matching `name` loosely (see
    /// [`same_name`]).
    pub fn option_named(&self, name: &str) -> Option<Outcome> {
        match &self.work {
            StepWork::Judge { options, .. } | StepWork::Human { options, .. } => options
                .iter()
                .find(|o| same_name(o, name))
                .map(|o| Outcome::Named(o.clone())),
            _ => None,
        }
    }

    fn exit_mut(&mut self, outcome: Outcome) -> &mut Exit {
        let i = match self.exits.iter().position(|e| e.outcome == outcome) {
            Some(i) => i,
            None => {
                self.exits.push(Exit::new(outcome, Next::Finish));
                self.exits.len() - 1
            }
        };
        &mut self.exits[i]
    }

    fn set_exit(&mut self, outcome: Outcome, to: Next) {
        self.exit_mut(outcome).to = to;
    }

    /// Every exit (and fallback) pointing at `from` points at `to` instead.
    fn redirect(&mut self, from: Next, to: Next) {
        for exit in &mut self.exits {
            if exit.to == from {
                exit.to = to;
            }
            if exit.then == Some(from) {
                exit.then = Some(to);
            }
        }
    }

    /// Move a pre-exits save's `on_pass` / `on_fail` into `exits`.
    fn migrate(&mut self) {
        if let Some(to) = self.legacy_pass.take()
            && self.next(&Outcome::Pass).is_none()
        {
            self.set_exit(Outcome::Pass, to);
        }
        if let Some(to) = self.legacy_fail.take()
            && self.next(&Outcome::Fail).is_none()
        {
            self.set_exit(Outcome::Fail, to);
        }
    }

    fn apply(&mut self, change: &StepChange) {
        match (change, &mut self.work) {
            (StepChange::Title(t), _) => {
                let t = t.trim();
                if !t.is_empty() {
                    self.title = t.to_string();
                }
            }
            (
                StepChange::Prompt(p),
                StepWork::Agent { prompt, .. }
                | StepWork::Judge { prompt, .. }
                | StepWork::Human { prompt, .. },
            ) => *prompt = p.clone(),
            (StepChange::Model(m), _) => self.model = m.clone(),
            (StepChange::Lanes(names), StepWork::Split { lanes }) => {
                let mut kept: Vec<String> = Vec::new();
                for name in names {
                    if let Some(name) = outcome_name(name, &kept) {
                        kept.push(name);
                    }
                }
                if kept.len() >= 2 {
                    // A renamed branch keeps its exit (by position).
                    let old: Vec<String> = lanes.clone();
                    for (i, name) in kept.iter().enumerate() {
                        if let Some(was) = old.get(i)
                            && was != name
                            && let Some(e) = self
                                .exits
                                .iter_mut()
                                .find(|e| e.outcome == Outcome::Named(was.clone()))
                        {
                            e.outcome = Outcome::Named(name.clone());
                        }
                    }
                    if let StepWork::Split { lanes } = &mut self.work {
                        *lanes = kept;
                    }
                    self.sync_named_exits();
                }
            }
            (StepChange::Wait(w), StepWork::Join { wait }) => *wait = *w,
            (StepChange::Mode(m), _) => self.mode = *m,
            (StepChange::Timeout(t), _) => self.timeout = *t,
            (StepChange::Workers(n), StepWork::Agent { workers, .. }) => {
                *workers = (*n).clamp(1, 8)
            }
            (StepChange::Carry(c), StepWork::Agent { carry, .. }) => *carry = *c,
            (StepChange::Decides(d), StepWork::Agent { decides, .. }) => *decides = *d,
            (StepChange::Command(c), StepWork::Check { command, .. }) => {
                *command = c.trim().to_string()
            }
            (StepChange::Exit(outcome, next), _) => self.set_exit(outcome.clone(), *next),
            (StepChange::Unwire(outcome), _) => self.exits.retain(|e| &e.outcome != outcome),
            (StepChange::Max(outcome, max), _) => {
                let exit = self.exit_mut(outcome.clone());
                exit.max = max.map(|n| n.max(1));
                if exit.max.is_none() {
                    exit.then = None;
                }
            }
            (StepChange::Then(outcome, next), _) => {
                self.exit_mut(outcome.clone()).then = Some(*next)
            }
            (
                StepChange::Options(names),
                StepWork::Judge { options, .. } | StepWork::Human { options, .. },
            ) => {
                let mut kept: Vec<String> = Vec::new();
                for name in names {
                    if let Some(name) = outcome_name(name, &kept) {
                        kept.push(name);
                    }
                }
                *options = kept;
                self.sync_named_exits();
            }
            (StepChange::Codes(list), StepWork::Check { codes, .. }) => {
                let mut kept: Vec<CodeOutcome> = Vec::new();
                for (code, name) in list {
                    let name = name.trim();
                    // 0 passes; a code maps to one outcome. Codes may share
                    // a name (the existing spelling wins).
                    if *code == 0 || kept.iter().any(|c| c.code == *code) {
                        continue;
                    }
                    let names: Vec<String> = kept.iter().map(|c| c.outcome.clone()).collect();
                    let name = match names.iter().find(|n| same_name(n, name)) {
                        Some(existing) => existing.clone(),
                        None => match outcome_name(name, &names) {
                            Some(name) => name,
                            None => continue,
                        },
                    };
                    kept.push(CodeOutcome {
                        code: *code,
                        outcome: name,
                    });
                }
                *codes = kept;
                self.sync_named_exits();
            }
            _ => {}
        }
    }

    /// After a step's named outcomes changed: new ones start where a fail
    /// goes, dropped ones lose their exits.
    fn sync_named_exits(&mut self) {
        let outcomes = self.outcomes();
        let fail = self
            .next(&Outcome::Fail)
            .or_else(|| outcomes.first().and_then(|o| self.next(o)))
            .unwrap_or(Next::Finish);
        self.exits.retain(|e| match &e.outcome {
            Outcome::Named(_) => outcomes.contains(&e.outcome),
            _ => true,
        });
        for outcome in outcomes {
            if self.next(&outcome).is_none() && matches!(outcome, Outcome::Named(_)) {
                self.set_exit(outcome, fail);
            }
        }
    }
}

/// When a Join lets the run go on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum JoinWait {
    /// Every branch got there; passes if they all passed.
    #[default]
    All,
    /// Every branch got there; passes if any passed (and merges those).
    Any,
    /// The first branch to get there passing wins: the others stop.
    First,
}

impl JoinWait {
    pub const ALL: [JoinWait; 3] = [JoinWait::All, JoinWait::Any, JoinWait::First];

    pub fn label(self) -> &'static str {
        match self {
            JoinWait::All => "Every branch passes",
            JoinWait::Any => "Any branch passes",
            JoinWait::First => "The first to pass",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StepWork {
    /// Agents work on the goal: one (per `carry`) or `workers` in parallel,
    /// each in its own worktree. With `decides`, the step passes only when a
    /// reply contains the done marker; otherwise it always passes.
    Agent {
        prompt: String,
        workers: u8,
        carry: Carry,
        decides: bool,
    },
    /// An agent reviews the latest work and decides (`VERDICT:` lines):
    /// pass, fail, or one of `options` (named outcomes, each with its own
    /// exit).
    Judge {
        prompt: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<String>,
    },
    /// A shell command; exit 0 passes. With several candidates it runs in
    /// each one's worktree and passes if any does (failing candidates aren't
    /// judged). `codes` name other exit codes' outcomes ("2 = flaky"); any
    /// other failure (or a timeout) is a fail.
    Check {
        command: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        codes: Vec<CodeOutcome>,
    },
    /// The run stops and asks you: `prompt` appears as a question on the
    /// latest work's card. You approve (pass), send it back (fail) or pick
    /// one of `options`, optionally with feedback for later prompts.
    Human {
        prompt: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<String>,
    },
    /// Merge the latest work's branch into the checkout the run started
    /// from. Nothing to merge passes; a conflict or a dirty checkout fails.
    Merge,
    /// Run several branches at once, each from its own exit (one per name in
    /// `lanes`) in its own worktree, until they meet at a Join.
    Split { lanes: Vec<String> },
    /// Where a Split's branches meet: waits per `wait`, then merges the
    /// branches that passed into one worktree the run goes on in.
    Join {
        #[serde(default)]
        wait: JoinWait,
    },
}

/// An edit to one step.
#[derive(Clone, Debug, PartialEq)]
pub enum StepChange {
    Title(String),
    Prompt(String),
    Workers(u8),
    Carry(Carry),
    Decides(bool),
    Command(String),
    /// Where an outcome leads.
    Exit(Outcome, Next),
    /// How many times per round an outcome's exit can be taken (`None`:
    /// no limit of its own).
    Max(Outcome, Option<u32>),
    /// Where an outcome goes once its exit's `max` is used up.
    Then(Outcome, Next),
    /// A judge's named outcomes (replaces the list).
    Options(Vec<String>),
    /// A check's exit codes that mean named outcomes (replaces the list).
    Codes(Vec<(i32, String)>),
    /// The model for this step's agents (`None`: the loop's).
    Model(Option<String>),
    /// The permission mode for this step's agents (`None`: the loop's).
    Mode(Option<crate::settings::AgentMode>),
    /// A check step's timeout in minutes (`None`: the loop's; 0: none).
    Timeout(Option<u32>),
    /// A Split's branch names (replaces the list; at least two).
    Lanes(Vec<String>),
    /// When a Join goes on.
    Wait(JoinWait),
    /// Take an outcome's exit away (it leads nowhere until wired again).
    Unwire(Outcome),
}

/// A kind of step to add.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewStep {
    Agent,
    Judge,
    Check,
    Human,
    Merge,
    /// A Split and its Join, with two branches straight between them.
    Parallel,
}

impl NewStep {
    pub const ALL: [NewStep; 6] = [
        NewStep::Agent,
        NewStep::Judge,
        NewStep::Check,
        NewStep::Human,
        NewStep::Merge,
        NewStep::Parallel,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NewStep::Agent => "Agent",
            NewStep::Judge => "Judge",
            NewStep::Check => "Check",
            NewStep::Human => "Ask me",
            NewStep::Merge => "Merge",
            NewStep::Parallel => "Parallel branches",
        }
    }
}

/// What an agent step produced, for checks and the judge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub target: Target,
    /// Candidate number in a fan-out (0 for a single worker).
    pub n: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub reply: String,
    /// Its check result, once checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<bool>,
}

/// One run of a check step's command.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CheckRun {
    /// Which candidate it checks (index into the run's candidates).
    pub candidate: Option<usize>,
    pub ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    pub output: String,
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
            judge_with: JudgeWith::Agent,
            jev_pass_at: crate::jev::PASS_AT,
            check: String::new(),
            approved: Vec::new(),
            steps: Vec::new(),
        }
        .normalized()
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
    JudgeWith(JudgeWith),
    /// Jev's pass threshold (0.05–0.99).
    JevPassAt(f64),
    /// The check command (empty removes the check step).
    Check(String),
    /// Approve a check command ahead of time.
    Approve(String),
    /// Edit one step (makes the plan Custom).
    Step(StepId, StepChange),
    /// Insert a new step after another, on its pass exit (makes the plan
    /// Custom).
    AddStep {
        after: StepId,
        kind: NewStep,
    },
    /// Insert a new step on one of a step's exits: the exit leads to the new
    /// step, which passes on to where the exit went (makes the plan Custom).
    InsertStep {
        from: StepId,
        outcome: Outcome,
        kind: NewStep,
    },
    /// Remove a step; edges into it follow its pass edge instead.
    RemoveStep(StepId),
    Carry(Carry),
    MaxIterations(u32),
    Budget(Option<f64>),
    TimeLimit(Option<u32>),
    CheckTimeout(Option<u32>),
    StallAfter(u32),
    /// The cap on agents working at once (`None`: no cap).
    MaxAgents(Option<u32>),
    /// Replace the whole loop (a saved loop, or a graph an agent built).
    /// This swarm's own check approvals stay.
    Plan(Box<LoopPlan>),
}

impl LoopPlan {
    pub fn apply(&mut self, change: &LoopChange) {
        match change {
            LoopChange::Goal(_) => return, // lives on the swarm
            LoopChange::Plan(plan) => {
                let (rev, approved) = (self.rev, std::mem::take(&mut self.approved));
                *self = (**plan).clone();
                self.normalize();
                self.approved = approved;
                for command in &plan.approved {
                    if !self.approved.contains(command) {
                        self.approved.push(command.clone());
                    }
                }
                self.rev = rev;
            }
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
            LoopChange::JudgeWith(j) => self.judge_with = *j,
            LoopChange::JevPassAt(p) => self.jev_pass_at = p.clamp(0.05, 0.99),
            LoopChange::Check(c) => self.check = c.trim().to_string(),
            LoopChange::Approve(c) => {
                if !self.approved.contains(c) {
                    self.approved.push(c.clone());
                }
            }
            LoopChange::Mode(m) => self.mode = *m,
            LoopChange::Carry(c) => self.carry = *c,
            LoopChange::MaxIterations(n) => self.guards.max_iterations = (*n).max(1),
            LoopChange::Budget(b) => self.guards.budget_usd = *b,
            LoopChange::TimeLimit(m) => self.guards.max_minutes = *m,
            LoopChange::CheckTimeout(m) => self.guards.check_timeout_minutes = *m,
            LoopChange::StallAfter(n) => self.guards.stall_after = *n,
            LoopChange::MaxAgents(n) => self.guards.max_agents = n.map(|n| n.max(1)),
            LoopChange::Step(id, change) => {
                self.template = LoopTemplate::Custom;
                let before = self.step(*id).map(|s| step_name(&s.title));
                if let Some(step) = self.steps.iter_mut().find(|s| s.id == *id) {
                    step.apply(change);
                }
                // A renamed step keeps the prompts that read its results.
                let after = self.step(*id).map(|s| step_name(&s.title));
                if let (Some(old), Some(new)) = (before, after)
                    && old != new
                    && !old.is_empty()
                    && !new.is_empty()
                {
                    self.rename_refs(&old, &new);
                }
            }
            LoopChange::AddStep { after, kind } => {
                self.template = LoopTemplate::Custom;
                self.add_step(*after, Outcome::Pass, *kind);
            }
            LoopChange::InsertStep {
                from,
                outcome,
                kind,
            } => {
                self.template = LoopTemplate::Custom;
                self.add_step(*from, outcome.clone(), *kind);
            }
            LoopChange::RemoveStep(id) => {
                self.template = LoopTemplate::Custom;
                self.remove_step(*id);
            }
        }
        self.rev += 1;
        self.normalize();
    }

    /// Regenerate the steps from the template and its fields (custom plans
    /// keep theirs, with pre-exits saves migrated).
    pub fn normalize(&mut self) {
        for step in &mut self.steps {
            step.migrate();
        }
        if self.template != LoopTemplate::Custom || self.steps.is_empty() {
            if self.template == LoopTemplate::Custom {
                self.template = LoopTemplate::Ralph;
            }
            self.steps = self.preset_steps();
        }
    }

    /// The step a run starts at; entering it again starts a new round.
    pub fn entry(&self) -> Option<StepId> {
        self.steps.first().map(|s| s.id)
    }

    fn add_step(&mut self, after: StepId, on: Outcome, kind: NewStep) {
        let Some(i) = self.steps.iter().position(|s| s.id == after) else {
            return;
        };
        let id = StepId(
            self.steps
                .iter()
                .map(|s| s.id.0)
                .max()
                .unwrap_or(0)
                .saturating_add(1),
        );
        // Fail edges go back to the nearest agent step at or before it (in
        // a parallel branch, one of that branch's own).
        let branch = self.branch_at(after, &on);
        let back = self.steps[..=i]
            .iter()
            .rev()
            .find(|s| {
                matches!(s.work, StepWork::Agent { .. })
                    && branch.as_ref().is_none_or(|b| b.contains(&s.id))
            })
            .map_or(Next::Step(id), |s| Next::Step(s.id));
        let previous = self.steps[i].next(&on).unwrap_or(Next::Finish);
        if kind == NewStep::Parallel {
            // A Split whose two branches go straight to its Join; steps go
            // on the branches with "+ Agent" on each branch's exit.
            let join = StepId(id.0.saturating_add(1));
            let lanes = vec!["branch 1".to_string(), "branch 2".to_string()];
            let mut split = Step::new(
                id,
                "Split",
                StepWork::Split {
                    lanes: lanes.clone(),
                },
                Next::Finish,
                Next::Finish,
            );
            split.exits = lanes
                .into_iter()
                .map(|l| Exit::new(Outcome::Named(l), Next::Step(join)))
                .collect();
            // A failed branch goes back to the work before the split.
            let on_fail = match back {
                Next::Step(b) if b != id => back,
                _ => Next::Finish,
            };
            let join_step = Step::new(
                join,
                "Join",
                StepWork::Join {
                    wait: JoinWait::All,
                },
                previous,
                on_fail,
            );
            self.steps[i].set_exit(on, Next::Step(id));
            self.steps.insert(i + 1, split);
            self.steps.insert(i + 2, join_step);
            return;
        }
        let (title, work, on_fail) = match kind {
            NewStep::Agent => (
                "Agent",
                StepWork::Agent {
                    prompt: DEFAULT_WORKER_PROMPT.into(),
                    workers: 1,
                    carry: Carry::Fresh,
                    decides: false,
                },
                Next::Step(id),
            ),
            NewStep::Judge => (
                "Judge",
                StepWork::Judge {
                    prompt: DEFAULT_JUDGE_PROMPT.into(),
                    options: Vec::new(),
                },
                back,
            ),
            NewStep::Check => (
                "Check",
                StepWork::Check {
                    command: String::new(),
                    codes: Vec::new(),
                },
                back,
            ),
            NewStep::Human => (
                "Human",
                StepWork::Human {
                    prompt: DEFAULT_HUMAN_PROMPT.into(),
                    options: Vec::new(),
                },
                back,
            ),
            // A merge that fails stops the run: the branch is left as is.
            NewStep::Merge => ("Merge", StepWork::Merge, Next::Finish),
            NewStep::Parallel => unreachable!("handled above"),
        };
        self.steps[i].set_exit(on, Next::Step(id));
        self.steps
            .insert(i + 1, Step::new(id, title, work, previous, on_fail));
    }

    fn remove_step(&mut self, id: StepId) {
        let Some(i) = self.steps.iter().position(|s| s.id == id) else {
            return;
        };
        if self.steps.len() == 1 {
            return; // A loop needs a step.
        }
        let removed = self.steps.remove(i);
        // A Split has no pass exit: edges into it follow its first branch.
        let instead = removed
            .next(&Outcome::Pass)
            .or_else(|| removed.outcomes().first().and_then(|o| removed.next(o)))
            .unwrap_or(Next::Finish);
        for step in &mut self.steps {
            step.redirect(Next::Step(id), instead);
            // The removed step passed into itself: finish instead.
            step.redirect(Next::Step(id), Next::Finish);
        }
    }

    /// Steps reachable from `from` by following any exit (including itself).
    fn reachable(&self, from: StepId) -> std::collections::HashSet<StepId> {
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![from];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            if let Some(step) = self.step(id) {
                stack.extend(step.takeable().filter_map(|next| match next {
                    Next::Step(to) => Some(to),
                    Next::Finish => None,
                }));
            }
        }
        seen
    }

    /// The steps called `name` in prompts (see [`step_name`]).
    fn steps_named(&self, name: &str) -> Vec<&Step> {
        self.steps
            .iter()
            .filter(|s| step_name(&s.title) == name)
            .collect()
    }

    /// Rewrite `{{old.field}}` to `{{new.field}}` in every step's prompt.
    fn rename_refs(&mut self, old: &str, new: &str) {
        for step in &mut self.steps {
            if let StepWork::Agent { prompt, .. }
            | StepWork::Judge { prompt, .. }
            | StepWork::Human { prompt, .. } = &mut step.work
            {
                *prompt = replace_refs(prompt, |name, field| {
                    (name == old).then(|| format!("{{{{{new}.{field}}}}}"))
                });
            }
        }
    }

    /// Whether `to` can run after `from` in the same round: a path of exits
    /// from `from` to `to` that doesn't go back through the entry.
    fn runs_before(&self, from: StepId, to: StepId) -> bool {
        let entry = self.entry();
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![from];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            for next in self.step(id).into_iter().flat_map(|s| s.takeable()) {
                match next {
                    Next::Step(n) if n == to => return true,
                    Next::Step(n) if Some(n) != entry => stack.push(n),
                    _ => {}
                }
            }
        }
        false
    }

    /// The results a step's prompt can use, one group per step:
    /// (title, `{{name.field}}` variables, whether it ran earlier this round
    /// rather than in the last one). Only the fields that step's kind fills.
    pub fn result_variables(&self, at: StepId) -> Vec<(String, Vec<String>, bool)> {
        let entry = self.entry();
        self.steps
            .iter()
            .filter(|s| entry.is_some_and(|e| self.reachable(e).contains(&s.id)))
            .filter_map(|s| {
                let name = step_name(&s.title);
                if name.is_empty() || self.steps_named(&name).len() > 1 {
                    return None;
                }
                let fields: &[&str] = match &s.work {
                    StepWork::Agent { .. } => &["reply", "branch"],
                    StepWork::Judge { .. } => &["feedback", "outcome", "reply", "branch"],
                    StepWork::Check { .. } => &["output", "feedback", "outcome"],
                    StepWork::Human { .. } => &["feedback", "outcome"],
                    StepWork::Merge => &["branch", "output", "feedback", "outcome"],
                    StepWork::Join { .. } => &["branch", "output", "feedback", "outcome"],
                    // A Split produces nothing of its own.
                    StepWork::Split { .. } => return None,
                };
                let vars = fields
                    .iter()
                    .map(|f| format!("{{{{{name}.{f}}}}}"))
                    .collect();
                let earlier = s.id != at && self.runs_before(s.id, at);
                Some((s.title.clone(), vars, earlier))
            })
            .collect()
    }

    /// `text` with each `{{name.field}}` filled from `results` (empty when
    /// that step hasn't run yet). References `problems()` flags are left as
    /// written.
    pub fn fill_results(&self, text: &str, results: &[StepResult]) -> String {
        replace_refs(text, |name, field| {
            if !RESULT_FIELDS.contains(&field) {
                return None;
            }
            let [step] = self.steps_named(name)[..] else {
                return None;
            };
            Some(
                results
                    .iter()
                    .find(|r| r.step == step.id)
                    .and_then(|r| r.field(field))
                    .unwrap_or_default(),
            )
        })
    }

    /// What's wrong with the plan (empty: it can run).
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let Some(entry) = self.entry() else {
            out.push("The loop has no steps.".into());
            return out;
        };
        let exists = |next: Next| match next {
            Next::Finish => true,
            Next::Step(id) => self.step(id).is_some(),
        };
        for step in &self.steps {
            for outcome in step.outcomes() {
                let Some(exit) = step.exit(&outcome) else {
                    out.push(format!(
                        "“{}” has nowhere to go when it {}.",
                        step.title,
                        outcome.verb()
                    ));
                    continue;
                };
                if !exists(exit.to) || exit.fallback().is_some_and(|n| !exists(n)) {
                    out.push(format!("“{}” leads to a missing step.", step.title));
                }
                // Caps count per round, and going back to the entry starts
                // a new one, so a cap there would never be reached.
                if exit.max.is_some() && exit.to == Next::Step(entry) {
                    out.push(format!(
                        "“{}” starts a new round when it {}, so its limit never applies (Max rounds limits rounds).",
                        step.title,
                        outcome.verb()
                    ));
                } else if let Some(max) = exit.max
                    && max >= self.guards.max_iterations
                {
                    // Reaching `then` takes max + 1 visits to this step in
                    // one round, but `within_round_guards` stops the run at
                    // `max_iterations` visits first.
                    out.push(format!(
                        "“{}” can run only {} times a round under Max rounds, so its limit of {} when it {} is never reached: lower the limit or raise Max rounds to {}.",
                        step.title,
                        self.guards.max_iterations,
                        max,
                        outcome.verb(),
                        max + 1
                    ));
                }
            }
            match &step.work {
                StepWork::Agent { prompt, .. } if prompt.trim().is_empty() => {
                    out.push(format!("“{}” has no prompt.", step.title));
                }
                StepWork::Judge { .. }
                    if step.id == entry
                        || !self.steps.iter().any(|s| {
                            matches!(s.work, StepWork::Agent { .. })
                                && s.id != step.id
                                && self.reachable(s.id).contains(&step.id)
                        }) =>
                {
                    out.push(format!(
                        "“{}” has no agent step before it to judge.",
                        step.title
                    ));
                }
                StepWork::Check { command, .. } if command.trim().is_empty() => {
                    out.push(format!("“{}” has no command.", step.title));
                }
                // It asks about the latest work, on that work's card.
                StepWork::Human { .. }
                    if step.id == entry
                        || !self.steps.iter().any(|s| {
                            matches!(s.work, StepWork::Agent { .. })
                                && s.id != step.id
                                && self.reachable(s.id).contains(&step.id)
                        }) =>
                {
                    out.push(format!(
                        "“{}” has no agent step before it to ask you about.",
                        step.title
                    ));
                }
                StepWork::Judge { options, .. }
                    if !options.is_empty() && self.judge_with == JudgeWith::Jev =>
                {
                    out.push(format!(
                        "“{}” has outcomes besides pass and fail, but Jev only passes or fails: judge with an agent.",
                        step.title
                    ));
                }
                _ => {}
            }
        }
        // `{{name.field}}` must name one step that runs, and a field.
        let runs = self.reachable(entry);
        for step in &self.steps {
            let (StepWork::Agent { prompt, .. }
            | StepWork::Judge { prompt, .. }
            | StepWork::Human { prompt, .. }) = &step.work
            else {
                continue;
            };
            for (_, name, field) in scan_refs(prompt) {
                let named = self.steps_named(name);
                let problem = if !RESULT_FIELDS.contains(&field) {
                    format!(
                        "“{}” uses {{{{{name}.{field}}}}}, but a step's results are reply, feedback, output, outcome and branch.",
                        step.title
                    )
                } else if named.is_empty() {
                    format!(
                        "“{}” uses {{{{{name}.{field}}}}}, but no step is called “{name}”.",
                        step.title
                    )
                } else if named.len() > 1 {
                    format!(
                        "“{}” uses {{{{{name}.{field}}}}}, but more than one step is called “{name}”: rename one.",
                        step.title
                    )
                } else if !runs.contains(&named[0].id) {
                    format!(
                        "“{}” uses {{{{{name}.{field}}}}}, but “{}” never runs.",
                        step.title, named[0].title
                    )
                } else {
                    continue;
                };
                if !out.contains(&problem) {
                    out.push(problem);
                }
            }
        }
        self.parallel_problems(&mut out);
        // Following pass edges from the entry must reach Finish (a Split:
        // its first branch).
        let mut seen = std::collections::HashSet::new();
        let mut at = Some(entry);
        let mut finishes = false;
        while let Some(id) = at {
            if !seen.insert(id) {
                break;
            }
            let pass = self.step(id).and_then(|s| {
                s.next(&Outcome::Pass)
                    .or_else(|| s.outcomes().first().and_then(|o| s.next(o)))
            });
            match pass {
                Some(Next::Finish) => {
                    finishes = true;
                    break;
                }
                Some(Next::Step(next)) => at = Some(next),
                None => break,
            }
        }
        if !finishes {
            out.push("Passing every step never reaches Done.".into());
        }
        out
    }

    /// The steps one branch of a Split runs (from `start` up to, not
    /// including, its Join, the entry or Done) and the Joins it reaches. A
    /// Split inside the branch counts with all of its own branches and its
    /// Join, and the branch goes on after that Join.
    fn branch_region(
        &self,
        start: Next,
    ) -> (
        std::collections::BTreeSet<StepId>,
        std::collections::BTreeSet<StepId>,
    ) {
        self.region_from(start, &mut Vec::new())
    }

    /// `branch_region`, with the Splits being walked (so a branch that
    /// leads back to its own Split doesn't recurse forever).
    fn region_from(
        &self,
        start: Next,
        splits: &mut Vec<StepId>,
    ) -> (
        std::collections::BTreeSet<StepId>,
        std::collections::BTreeSet<StepId>,
    ) {
        let mut steps = std::collections::BTreeSet::new();
        let mut joins = std::collections::BTreeSet::new();
        let entry = self.entry();
        let mut stack = vec![start];
        while let Some(next) = stack.pop() {
            let Next::Step(id) = next else { continue };
            let Some(step) = self.step(id) else { continue };
            if matches!(step.work, StepWork::Join { .. }) {
                joins.insert(id);
                continue;
            }
            if Some(id) == entry || !steps.insert(id) {
                continue;
            }
            if let StepWork::Split { lanes } = &step.work
                && !splits.contains(&id)
            {
                splits.push(id);
                let mut inner = std::collections::BTreeSet::new();
                for lane in lanes {
                    let Some(start) = step.next(&Outcome::Named(lane.clone())) else {
                        continue;
                    };
                    let (region, reached) = self.region_from(start, splits);
                    steps.extend(region);
                    inner.extend(reached);
                }
                splits.pop();
                // Its own problems are reported for it; the branch goes on
                // only after one Join.
                if let [join] = inner.iter().copied().collect::<Vec<_>>()[..]
                    && steps.insert(join)
                    && let Some(join) = self.step(join)
                {
                    stack.extend(join.takeable());
                }
                continue;
            }
            stack.extend(step.takeable());
        }
        (steps, joins)
    }

    /// Each problem that's about one step (its message names the step first,
    /// in quotes), with that step: for badges on the diagram.
    pub fn step_problems(&self) -> Vec<(StepId, String)> {
        self.problems()
            .into_iter()
            .filter_map(|p| {
                let start = p.find('“')? + '“'.len_utf8();
                let end = start + p[start..].find('”')?;
                let title = &p[start..end];
                let step = self.steps.iter().find(|s| s.title == title)?;
                Some((step.id, p))
            })
            .collect()
    }

    /// The Join a Split's branches meet at, if they all reach the same one.
    pub fn join_of(&self, split: StepId) -> Option<StepId> {
        let step = self.step(split)?;
        let mut join = None;
        for outcome in step.outcomes() {
            let (_, joins) = self.branch_region(step.next(&outcome)?);
            let [only] = joins.iter().copied().collect::<Vec<_>>()[..] else {
                return None;
            };
            if join.is_some_and(|j| j != only) {
                return None;
            }
            join = Some(only);
        }
        join
    }

    /// The steps of the innermost parallel branch that a step added on
    /// `after`'s `on` exit would be in (`None`: not in a branch).
    fn branch_at(&self, after: StepId, on: &Outcome) -> Option<std::collections::BTreeSet<StepId>> {
        let mut best: Option<std::collections::BTreeSet<StepId>> = None;
        for split in &self.steps {
            let StepWork::Split { lanes } = &split.work else {
                continue;
            };
            for lane in lanes {
                let Some(start) = split.next(&Outcome::Named(lane.clone())) else {
                    continue;
                };
                let (region, _) = self.branch_region(start);
                let inside = region.contains(&after)
                    || (split.id == after && *on == Outcome::Named(lane.clone()));
                if inside && best.as_ref().is_none_or(|b| region.len() < b.len()) {
                    best = Some(region);
                }
            }
        }
        best
    }

    /// What would keep parallel branches from running: each Split's
    /// branches must meet at a Join of its own, run steps of their own, and
    /// be the only way into that Join.
    fn parallel_problems(&self, out: &mut Vec<String>) {
        let mut push = |p: String| {
            if !out.contains(&p) {
                out.push(p);
            }
        };
        // Each Split's Join, and the steps allowed to lead into it.
        let mut joined: Vec<(StepId, StepId, std::collections::BTreeSet<StepId>)> = Vec::new();
        for split in &self.steps {
            let StepWork::Split { lanes } = &split.work else {
                continue;
            };
            if lanes.len() < 2 {
                push(format!("“{}” needs at least two branches.", split.title));
                continue;
            }
            let mut joins = std::collections::BTreeSet::new();
            let mut feeds = std::collections::BTreeSet::from([split.id]);
            let mut seen: Vec<(String, std::collections::BTreeSet<StepId>)> = Vec::new();
            for lane in lanes {
                let Some(start) = split.next(&Outcome::Named(lane.clone())) else {
                    continue;
                };
                let (region, reached) = self.branch_region(start);
                if reached.is_empty() {
                    push(format!(
                        "“{}”'s branch “{lane}” never reaches a Join.",
                        split.title
                    ));
                }
                if region.contains(&split.id) {
                    push(format!(
                        "“{}”'s branch “{lane}” leads back to “{}”: branches go on to their Join.",
                        split.title, split.title
                    ));
                }
                joins.extend(reached.iter().copied());
                for (other, theirs) in &seen {
                    if let Some(shared) = region.intersection(theirs).next() {
                        let title = self.step(*shared).map_or("", |s| s.title.as_str());
                        push(format!(
                            "“{}”'s branches “{other}” and “{lane}” both run “{title}”: give each branch steps of its own.",
                            split.title
                        ));
                    }
                }
                feeds.extend(region.iter().copied());
                seen.push((lane.clone(), region));
            }
            match joins.iter().copied().collect::<Vec<_>>()[..] {
                [join] => {
                    if let Some((other, _, _)) = joined.iter().find(|(_, j, _)| *j == join) {
                        let title = |id: StepId| self.step(id).map_or("", |s| s.title.as_str());
                        push(format!(
                            "“{}” and “{}” both join at “{}”: give each Split a Join of its own.",
                            title(*other),
                            split.title,
                            title(join)
                        ));
                    }
                    joined.push((split.id, join, feeds));
                }
                [] => {}
                _ => push(format!(
                    "“{}”'s branches must all lead to the same Join.",
                    split.title
                )),
            }
        }
        for join in &self.steps {
            if !matches!(join.work, StepWork::Join { .. }) {
                continue;
            }
            let mine = joined.iter().find(|(_, j, _)| *j == join.id);
            for step in self
                .steps
                .iter()
                .filter(|s| s.takeable().any(|n| n == Next::Step(join.id)))
            {
                match mine {
                    Some((_, _, feeds)) if feeds.contains(&step.id) => {}
                    Some((split, _, _)) => push(format!(
                        "“{}” leads to “{}” from outside “{}”'s branches: only its branches go to its Join.",
                        step.title,
                        join.title,
                        self.step(*split).map_or("", |s| s.title.as_str())
                    )),
                    None => push(format!(
                        "“{}” leads to “{}” outside a parallel branch: only a Split's branches go to a Join.",
                        step.title, join.title
                    )),
                }
            }
        }
    }

    fn normalized(mut self) -> Self {
        self.normalize();
        self
    }

    /// The template's steps: an agent step, an optional check, and a judge
    /// for judged templates.
    pub fn preset_steps(&self) -> Vec<Step> {
        const AGENT: StepId = StepId(1);
        const CHECK: StepId = StepId(2);
        const JUDGE: StepId = StepId(3);
        let judged = self.template.judged();
        let check = !self.check.trim().is_empty();
        let after_agent = match (check, judged) {
            (true, _) => Next::Step(CHECK),
            (false, true) => Next::Step(JUDGE),
            (false, false) => Next::Finish,
        };
        let mut steps = vec![Step::new(
            AGENT,
            match self.template {
                LoopTemplate::Ralph | LoopTemplate::Custom => "Agent".to_string(),
                LoopTemplate::BestOfN => format!("{} candidates", self.workers),
                LoopTemplate::ImplementReview => "Implement".into(),
            },
            StepWork::Agent {
                prompt: self.prompt.clone(),
                workers: if self.template == LoopTemplate::BestOfN {
                    self.workers.max(2)
                } else {
                    1
                },
                carry: if self.template == LoopTemplate::BestOfN {
                    Carry::Fresh
                } else {
                    self.carry
                },
                decides: !judged,
            },
            after_agent,
            Next::Step(AGENT),
        )];
        if check {
            steps.push(Step::new(
                CHECK,
                "Check",
                StepWork::Check {
                    command: self.check.clone(),
                    codes: Vec::new(),
                },
                if judged {
                    Next::Step(JUDGE)
                } else {
                    Next::Finish
                },
                Next::Step(AGENT),
            ));
        }
        if judged {
            steps.push(Step::new(
                JUDGE,
                if self.template == LoopTemplate::BestOfN {
                    "Judge"
                } else {
                    "Review"
                },
                StepWork::Judge {
                    prompt: self.judge_prompt.clone(),
                    options: Vec::new(),
                },
                Next::Finish,
                Next::Step(AGENT),
            ));
        }
        steps
    }

    pub fn step(&self, id: StepId) -> Option<&Step> {
        self.steps.iter().find(|s| s.id == id)
    }

    /// Some agent step runs candidates in parallel worktrees.
    pub fn fans_out(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s.work, StepWork::Agent { workers, .. } if workers > 1))
    }

    /// The prompt for one iteration.
    #[cfg(test)]
    pub fn render(&self, goal: &str, iteration: u32, previous: Option<&str>) -> String {
        self.render_with(&self.prompt, goal, iteration, previous)
    }

    /// `prompt` with `{{…}}` filled for one iteration.
    pub fn render_with(
        &self,
        prompt: &str,
        goal: &str,
        iteration: u32,
        previous: Option<&str>,
    ) -> String {
        let previous = previous
            .filter(|p| !p.trim().is_empty())
            .map(|p| format!("\n\nThe previous round ended with:\n> {}", excerpt(p, 400)))
            .unwrap_or_default();
        prompt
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
            FinishReason::MaxIterations => "hit max rounds".into(),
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
    pub history: Vec<IterationRecord>,
    /// Where the run is in its plan: one token per line of work (one today;
    /// parallel branches add more). Empty before it starts.
    #[serde(default)]
    pub tokens: Vec<Token>,
    /// Runs saved before tokens kept one cursor on the run; moved into
    /// `tokens` by `settle_after_load`.
    #[serde(default, flatten, skip_serializing)]
    legacy: Token,
    /// Its candidate worktrees were cleaned up.
    #[serde(default)]
    pub cleaned: bool,
    /// The winning branch it merged, once merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<String>,
    /// The latest failure's feedback: `{{previous}}` next iteration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
    /// The worker whose work carries forward (the winner after a judge).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<Target>,
    /// The latest winner's branch; the next fan-out branches from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_branch: Option<String>,
    /// Paused at an iteration boundary: Resume starts the next one at `step`.
    #[serde(default)]
    pub pending_iteration: bool,
    /// Sessions this iteration used so far.
    #[serde(default)]
    pub iteration_targets: Vec<Target>,
    /// How many times each step other than the entry was entered this round
    /// (capped at `max_iterations` per step, which bounds in-round cycles).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visits: Vec<(StepId, u32)>,
    /// How many times each capped exit (step, outcome) was taken this round.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taken: Vec<(StepId, Outcome, u32)>,
    /// The judge's pick this iteration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner: Option<u8>,
    /// Each step's latest result, for `{{name.field}}` in prompts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<StepResult>,
    /// After a restart: Resume starts the current step again (a question or
    /// merge that was in flight), not a new round.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resume_step: bool,
    /// Splits entered so far (numbers each one's branches and worktrees).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub splits: u32,
    /// Worktrees the run made (branches, candidates, joins), for cleanup.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made: Vec<crate::model::WorktreeId>,
    /// What the human added while it ran ("stop touching the tests"): each
    /// agent step's prompt gets them, without editing the plan or restarting
    /// anyone (see [`LoopRun::notes_for`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<LoopNote>,
}

/// The notes `swarm`'s agents get: its running (or paused) run's, or, with
/// none going, the ones its next run starts with.
pub fn notes_mut(board: &mut crate::model::Board, swarm: SwarmId) -> Option<&mut Vec<LoopNote>> {
    let s = board.swarm_mut(swarm)?;
    let active = s
        .run
        .as_ref()
        .is_some_and(|r| matches!(r.state, RunState::Running | RunState::Paused));
    Some(if active {
        &mut s.run.as_mut()?.notes
    } else {
        &mut s.loop_notes
    })
}

/// [`notes_mut`], read-only.
pub fn notes(swarm: &crate::model::Swarm) -> &[LoopNote] {
    match &swarm.run {
        Some(r) if matches!(r.state, RunState::Running | RunState::Paused) => &r.notes,
        _ => &swarm.loop_notes,
    }
}

/// Add a note for `swarm`'s loop: its running run, or the next one. False
/// when the text is empty or there's no such swarm.
pub fn add_note(
    board: &mut crate::model::Board,
    swarm: SwarmId,
    text: &str,
    every_round: bool,
) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let Some(notes) = notes_mut(board, swarm) else {
        return false;
    };
    notes.push(LoopNote {
        text: text.to_string(),
        every_round,
        used_in: None,
    });
    true
}

/// A note for a running loop's agents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoopNote {
    pub text: String,
    /// Every round from now on; otherwise only the next one.
    #[serde(default)]
    pub every_round: bool,
    /// A one-round note: the round that used it (every agent step started
    /// in that round gets it; later rounds don't).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_in: Option<u32>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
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

impl Default for LoopRun {
    fn default() -> Self {
        LoopRun {
            state: RunState::Running,
            iteration: 0,
            placement: Placement::default(),
            started_at: 0,
            history: Vec::new(),
            tokens: Vec::new(),
            legacy: Token::default(),
            cleaned: false,
            merged: None,
            feedback: None,
            head: None,
            head_branch: None,
            pending_iteration: false,
            iteration_targets: Vec::new(),
            visits: Vec::new(),
            taken: Vec::new(),
            winner: None,
            results: Vec::new(),
            resume_step: false,
            splits: 0,
            made: Vec::new(),
            notes: Vec::new(),
        }
    }
}

/// One line of work through a plan: the step it's at and that step's
/// sessions, results and pending checks. A run has one, or one per
/// parallel branch between a Split and its Join.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Token {
    /// Stable within the run (results and reports name it).
    #[serde(default)]
    pub id: u32,
    /// The step being worked on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<StepId>,
    /// Sessions working on the step (workers, or the judge).
    #[serde(default, deserialize_with = "one_or_many")]
    pub active: Vec<Active>,
    /// What the latest agent step produced.
    #[serde(default)]
    pub candidates: Vec<Candidate>,
    /// The current check step's command runs.
    #[serde(default)]
    pub checks: Vec<CheckRun>,
    /// A check command waiting for a human to approve it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awaiting_approval: Option<String>,
    /// The judge's structured verdict (its `submit_verdict` call), if it
    /// made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    /// A Human step's question is on this branch's card, waiting for you.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asking: Option<Target>,
    /// A Merge (or Join) step's merge is running.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merging: bool,
    /// A parallel branch: its name (one of its Split's branches).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    /// The Split it came from (one number per Split entered in the run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    /// Where its sessions work: its branch's (or a join's) worktree. `None`:
    /// the run's placement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
    /// That worktree's branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// A branch's latest worker (the run's `head` is the main line's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<Target>,
    /// The Split that made this branch (its Join is where it waits).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<StepId>,
    /// The branches this one is inside, outermost first (a Split inside a
    /// branch): restored, innermost first, as each inner Join finishes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outer: Vec<Frame>,
    /// Waiting at its Join: whether it got there passing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrived: Option<bool>,
    /// The Join merge it's doing, once its branches are in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<JoinWork>,
    /// Waiting for room under the run's cap on agents at once (or for
    /// another branch's merge into the same checkout).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queued: bool,
    /// After a restart: Resume starts its step again (its sessions, checks,
    /// question or merge were lost; its worktree wasn't).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resume: bool,
}

/// A branch a token is inside of, set aside while an inner Split's branches
/// run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub lane: String,
    pub group: u32,
    pub split: Option<StepId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<Target>,
}

/// A Join's merge: the branches that count, into a worktree of its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct JoinWork {
    /// The Split group it joins (names its worktree).
    pub group: u32,
    /// Their worktree branches, merged in order.
    pub branches: Vec<String>,
    /// The join's worktree and branch, once made (a restart reuses them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl Token {
    fn is_empty(&self) -> bool {
        *self == Token::default()
    }

    /// This branch, to set aside while an inner Split's branches run.
    fn frame(&self) -> Option<Frame> {
        Some(Frame {
            lane: self.lane.clone()?,
            group: self.group?,
            split: self.split,
            placement: self.placement,
            branch: self.branch.clone(),
            head: self.head.clone(),
        })
    }

    /// Become the branch it was inside of again (`None`: the main line).
    fn restore(&mut self, frame: Option<Frame>) {
        self.lane = frame.as_ref().map(|f| f.lane.clone());
        self.group = frame.as_ref().map(|f| f.group);
        self.split = frame.as_ref().and_then(|f| f.split);
        self.placement = frame.as_ref().and_then(|f| f.placement);
        self.branch = frame.as_ref().and_then(|f| f.branch.clone());
        self.head = frame.and_then(|f| f.head);
        self.arrived = None;
        self.candidates.clear();
    }

    /// Inside the branches of Split group `group` (directly or nested).
    fn within(&self, group: u32) -> bool {
        self.group == Some(group) || self.outer.iter().any(|f| f.group == group)
    }

    /// Stop its sessions, checks, approval and merge (the step stays).
    fn clear_work(&mut self) -> Vec<Active> {
        self.checks.clear();
        self.awaiting_approval = None;
        self.asking = None;
        self.merging = false;
        self.queued = false;
        std::mem::take(&mut self.active)
    }
}

impl LoopRun {
    /// The notes an agent step started in `iteration` gets: every-round
    /// ones, and one-round ones not used by an earlier round.
    pub fn notes_for(&self, iteration: u32) -> Vec<&str> {
        self.notes
            .iter()
            .filter(|n| n.every_round || n.used_in.is_none_or(|i| i == iteration))
            .map(|n| n.text.as_str())
            .collect()
    }

    /// An agent step started in `iteration` with the notes: one-round notes
    /// now belong to it, and ones from earlier rounds go.
    pub fn notes_used(&mut self, iteration: u32) {
        self.notes
            .retain(|n| n.every_round || n.used_in.is_none_or(|i| i >= iteration));
        for note in &mut self.notes {
            if !note.every_round && note.used_in.is_none() {
                note.used_in = Some(iteration);
            }
        }
    }

    /// The main line's token (the only one outside parallel branches).
    pub fn token(&self) -> Option<&Token> {
        self.tokens.first()
    }

    pub fn token_by(&self, id: u32) -> Option<&Token> {
        self.tokens.iter().find(|t| t.id == id)
    }

    fn token_mut(&mut self, id: u32) -> Option<&mut Token> {
        self.tokens.iter_mut().find(|t| t.id == id)
    }

    /// Move token `id` to `step` (keeping its results), starting it if
    /// there's none.
    fn at(&mut self, id: u32, step: StepId) -> &mut Token {
        let i = match self.tokens.iter().position(|t| t.id == id) {
            Some(i) => i,
            None => {
                self.tokens.push(Token {
                    id,
                    ..Token::default()
                });
                self.tokens.len() - 1
            }
        };
        let token = &mut self.tokens[i];
        token.step = Some(step);
        token
    }

    /// A token id not in use yet.
    fn next_token_id(&self) -> u32 {
        self.tokens.iter().map(|t| t.id + 1).max().unwrap_or(0)
    }

    /// The step being worked on (the main line's; with parallel branches,
    /// the first branch's).
    pub fn step(&self) -> Option<StepId> {
        self.token().and_then(|t| t.step)
    }

    /// Every token's step, for the diagram.
    pub fn steps(&self) -> Vec<StepId> {
        self.tokens.iter().filter_map(|t| t.step).collect()
    }

    /// Running parallel branches (0 outside a Split).
    pub fn branches(&self) -> usize {
        self.tokens.iter().filter(|t| t.lane.is_some()).count()
    }

    /// Sessions working right now, on every branch.
    pub fn active(&self) -> Vec<&Active> {
        self.tokens.iter().flat_map(|t| &t.active).collect()
    }

    /// What token `id`'s latest agent step produced.
    pub fn candidates(&self, id: u32) -> &[Candidate] {
        self.token_by(id).map_or(&[], |t| &t.candidates)
    }

    /// Check command runs in flight, on every branch.
    pub fn checks(&self) -> Vec<&CheckRun> {
        self.tokens.iter().flat_map(|t| &t.checks).collect()
    }

    /// A check command waiting for a human to approve it (the first, if
    /// several branches wait).
    pub fn awaiting_approval(&self) -> Option<&str> {
        self.tokens
            .iter()
            .find_map(|t| t.awaiting_approval.as_deref())
    }

    /// Where a Human step's question waits for you (the first).
    pub fn asking(&self) -> Option<&Target> {
        self.tokens.iter().find_map(|t| t.asking.as_ref())
    }

    /// A Merge or Join step is merging.
    pub fn merging(&self) -> bool {
        self.tokens.iter().any(|t| t.merging)
    }

    /// Stop every session, check and approval in flight (steps stay).
    fn clear_work(&mut self) -> Vec<Active> {
        self.tokens.iter_mut().flat_map(Token::clear_work).collect()
    }

    /// A judge, once it's running.
    pub fn judge(&self) -> Option<&Active> {
        self.tokens
            .iter()
            .flat_map(|t| &t.active)
            .find(|a| a.role == Role::Judge)
    }

    /// Record the tool-call verdict of the judge working on `target`.
    /// False when no running judge is there.
    pub fn set_verdict(&mut self, target: &Target, verdict: Verdict) -> bool {
        let Some(token) = self.tokens.iter_mut().find(|t| {
            t.active
                .iter()
                .any(|a| a.role == Role::Judge && a.target == *target)
        }) else {
            return false;
        };
        token.verdict = Some(verdict);
        true
    }

    /// Token `id`'s latest worker: a branch's own, else the run's.
    fn head_of(&self, id: u32) -> Option<Target> {
        match self.token_by(id) {
            Some(t) if t.lane.is_some() => t.head.clone(),
            _ => self.head.clone(),
        }
    }

    fn set_head(&mut self, id: u32, target: Target) {
        match self.token_mut(id) {
            Some(t) if t.lane.is_some() => t.head = Some(target),
            _ => self.head = Some(target),
        }
    }

    /// The branch token `id`'s work is on: a branch's worktree, else the
    /// latest winner's.
    fn head_branch_of(&self, id: u32) -> Option<String> {
        match self.token_by(id) {
            Some(t) if t.lane.is_some() => t.branch.clone(),
            _ => self.head_branch.clone(),
        }
    }

    /// Where token `id`'s sessions work.
    fn placement_of(&self, id: u32) -> Placement {
        self.token_by(id)
            .and_then(|t| t.placement)
            .unwrap_or(self.placement)
    }

    /// Move a pre-tokens save's cursor into `tokens`.
    fn migrate(&mut self) {
        let legacy = std::mem::take(&mut self.legacy);
        if self.tokens.is_empty() && !legacy.is_empty() {
            self.tokens.push(legacy);
        }
    }

    /// Re-point every worktree the run refers to after loading (worktree
    /// ids can shift between launches); `map` gives each saved id's new one.
    pub fn remap_worktrees(
        &mut self,
        map: impl Fn(crate::model::WorktreeId) -> Option<crate::model::WorktreeId>,
    ) {
        let fix = |p: &mut Placement| p.worktree = p.worktree.and_then(&map);
        fix(&mut self.placement);
        for t in &mut self.tokens {
            t.placement.iter_mut().for_each(fix);
            for f in &mut t.outer {
                f.placement.iter_mut().for_each(fix);
            }
            if let Some(j) = &mut t.join {
                j.placement.iter_mut().for_each(fix);
            }
        }
        self.made = self.made.iter().filter_map(|id| map(*id)).collect();
    }
}

/// Start, pause, resume or stop a swarm's loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopControl {
    Start,
    Pause,
    Resume,
    Stop,
    /// Approve the check command the run is waiting on, and run it.
    Approve,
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
    // At a word when one ends near the limit ("…earlier rounds is in…",
    // not "…is in t…").
    let cut: String = text.chars().take(max).collect();
    let cut = match cut.rfind(' ') {
        Some(i) if cut[..i].chars().count() * 10 >= max * 6 => &cut[..i],
        _ => cut.as_str(),
    };
    format!("{}…", cut.trim_end_matches([',', ';', ':', '.', ' ']))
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
        .chain(run.iteration_targets.iter().map(|t| t.session))
        .chain(run.active().iter().map(|a| a.target.session))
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

/// Whether the run has spent its budget. A local model's costs are only
/// list-price estimates, so they never stop a run.
fn over_budget(board: &Board, run: &LoopRun, guards: &Guards, env: &LoopEnv) -> bool {
    !env.defaults.costs_are_estimates
        && guards
            .budget_usd
            .is_some_and(|budget| spent(board, run) >= budget)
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

/// What the engine asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum LoopEffect {
    /// Talk to an agent.
    Agent(AgentCommand),
    /// Run a check step's command in `cwd`; report back with
    /// [`check_done`] and the same `swarm`, `iteration`, `step`, `token`,
    /// `key`.
    RunCheck {
        swarm: SwarmId,
        iteration: u32,
        step: StepId,
        /// Which line of work (parallel branches each have one).
        token: u32,
        key: usize,
        cwd: PathBuf,
        command: String,
        /// Kill it and fail after this long (`None`: no limit).
        timeout: Option<std::time::Duration>,
    },
    /// Ask Jev to judge (`jev.rs`); report back with [`jev_done`] and the
    /// same `swarm`, `iteration`, `step`. `dir`: where each candidate's
    /// changes are (the app reads git there for the evidence).
    Jev {
        swarm: SwarmId,
        iteration: u32,
        step: StepId,
        token: u32,
        goal: String,
        candidates: Vec<(crate::jev::Evidence, PathBuf)>,
        /// Pass when p(achieved) is at least this.
        pass_at: f64,
    },
    /// Merge `branches`, in order, into the checkout at `into` (a Merge
    /// step: one branch; a Join: its branches); report back with
    /// [`merge_done`] and the same `swarm`, `iteration`, `step`, `token`.
    /// The first that doesn't merge stops it.
    Merge {
        swarm: SwarmId,
        iteration: u32,
        step: StepId,
        token: u32,
        into: PathBuf,
        into_branch: String,
        branches: Vec<String>,
        message: String,
    },
}

impl From<AgentCommand> for LoopEffect {
    fn from(c: AgentCommand) -> Self {
        LoopEffect::Agent(c)
    }
}

type Out = Vec<LoopEffect>;

fn run_mut(board: &mut Board, swarm: SwarmId) -> Option<&mut LoopRun> {
    board.swarm_mut(swarm).and_then(|s| s.run.as_mut())
}

/// Start/pause/resume/stop a swarm's loop, or approve the check command it's
/// waiting on.
pub fn control(
    board: &mut Board,
    swarm: SwarmId,
    action: LoopControl,
    env: &LoopEnv,
) -> Result<Vec<LoopEffect>, String> {
    let Some(s) = board.swarm(swarm) else {
        return Err("no such swarm".into());
    };
    let mut out = Vec::new();
    match action {
        LoopControl::Start => {
            if s.goal.trim().is_empty() {
                return Err("set the swarm's goal first".into());
            }
            if s.run.as_ref().is_some_and(|r| {
                !r.active().is_empty() && !matches!(r.state, RunState::Finished(_))
            }) {
                return Err("the loop is still running a round".into());
            }
            if let Some(problem) = s.plan.problems().into_iter().next() {
                return Err(problem);
            }
            let Some(first) = s.plan.steps.first().map(|st| st.id) else {
                return Err("the loop has no steps".into());
            };
            let placement = placement_for(board, swarm);
            withdraw_question(board, swarm);
            let s = board.swarm_mut(swarm).expect("checked");
            s.run = Some(LoopRun {
                placement,
                started_at: env.now,
                notes: std::mem::take(&mut s.loop_notes),
                ..LoopRun::default()
            });
            advance(board, swarm, 0, first, true, env, &mut out);
        }
        LoopControl::Pause => {
            if let Some(run) = run_mut(board, swarm)
                && run.state == RunState::Running
            {
                run.state = RunState::Paused;
            }
        }
        LoopControl::Resume => {
            let Some(run) = run_mut(board, swarm) else {
                return Err("the loop hasn't started".into());
            };
            if run.state != RunState::Paused {
                return Ok(out);
            }
            run.state = RunState::Running;
            let tid = run.token().map_or(0, |t| t.id);
            if run.pending_iteration
                && let Some(step) = run.step()
            {
                run.pending_iteration = false;
                advance(board, swarm, tid, step, true, env, &mut out);
            } else {
                // What a restart interrupted starts again: the main line's
                // step, or each branch's.
                let main = std::mem::take(&mut run.resume_step);
                let mut again = Vec::new();
                for (i, t) in run.tokens.iter_mut().enumerate() {
                    if (t.resume || (main && i == 0))
                        && let Some(step) = t.step
                    {
                        t.resume = false;
                        again.push((t.id, step));
                    }
                }
                for (tid, step) in again {
                    let live = board
                        .swarm(swarm)
                        .and_then(|s| s.run.as_ref())
                        .is_some_and(|r| {
                            !matches!(r.state, RunState::Finished(_)) && r.token_by(tid).is_some()
                        });
                    if live {
                        enter(board, swarm, tid, step, env, &mut out);
                    }
                }
            }
        }
        LoopControl::Stop => {
            if s.run
                .as_ref()
                .is_none_or(|r| matches!(r.state, RunState::Finished(_)))
            {
                return Ok(out);
            }
            withdraw_question(board, swarm);
            let Some(run) = run_mut(board, swarm) else {
                return Ok(out);
            };
            for active in run.clear_work() {
                out.push(
                    AgentCommand::Interrupt {
                        target: active.target,
                    }
                    .into(),
                );
            }
            run.state = RunState::Finished(FinishReason::Stopped);
        }
        LoopControl::Approve => {
            // Every branch waiting on this command goes on.
            let Some(command) = s
                .run
                .as_ref()
                .and_then(|r| r.awaiting_approval().map(str::to_string))
            else {
                return Ok(out);
            };
            let waiting: Vec<(u32, StepId)> = s
                .run
                .as_ref()
                .map(|r| {
                    r.tokens
                        .iter()
                        .filter(|t| t.awaiting_approval.as_deref() == Some(command.as_str()))
                        .filter_map(|t| Some((t.id, t.step?)))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(sw) = board.swarm_mut(swarm) {
                if !sw.plan.approved.contains(&command) {
                    sw.plan.approved.push(command);
                }
                for (tid, _) in &waiting {
                    if let Some(token) = sw.run.as_mut().and_then(|r| r.token_mut(*tid)) {
                        token.awaiting_approval = None;
                    }
                }
            }
            for (tid, step) in waiting {
                enter(board, swarm, tid, step, env, &mut out);
            }
        }
    }
    Ok(out)
}

/// Advance every running loop: notice finished steps, enforce guards, start
/// what comes next. Call after applying agent updates, and periodically
/// (time limits).
pub fn tick(board: &mut Board, env: &LoopEnv) -> Vec<LoopEffect> {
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

fn tick_swarm(board: &mut Board, swarm: SwarmId, env: &LoopEnv, out: &mut Out) {
    let Some(s) = board.swarm(swarm) else {
        return;
    };
    let (Some(run), plan) = (s.run.clone(), s.plan.clone()) else {
        return;
    };

    // The time limit applies mid-iteration too, on every branch.
    if let Some(minutes) = plan.guards.max_minutes
        && env.now.saturating_sub(run.started_at) >= u64::from(minutes) * 60
    {
        for active in run.active() {
            out.push(
                AgentCommand::Interrupt {
                    target: active.target.clone(),
                }
                .into(),
            );
        }
        finish(board, swarm, FinishReason::TimeLimit);
        return;
    }
    for tid in run.tokens.iter().map(|t| t.id).collect::<Vec<_>>() {
        tick_token(board, swarm, tid, &plan, env, out);
        if board
            .swarm(swarm)
            .and_then(|s| s.run.as_ref())
            .is_none_or(|r| matches!(r.state, RunState::Finished(_)))
        {
            return;
        }
    }
    start_queued(board, swarm, env, out);
}

/// One line of work: when every session of its step finished its turn,
/// take the step's outcome.
fn tick_token(
    board: &mut Board,
    swarm: SwarmId,
    tid: u32,
    plan: &LoopPlan,
    env: &LoopEnv,
    out: &mut Out,
) {
    // A token an earlier one's step removed (a join, a cancelled branch).
    let Some(token) = board
        .swarm(swarm)
        .and_then(|s| s.run.as_ref())
        .and_then(|r| r.token_by(tid))
        .cloned()
    else {
        return;
    };
    // Waiting until every session finished its turn (working, or waiting
    // on a human, both count as unfinished).
    if token.active.is_empty() {
        return;
    }
    for active in &token.active {
        let Some(node) = board.node(&active.target) else {
            finish(
                board,
                swarm,
                FinishReason::Error("a branch of the running round was deleted".into()),
            );
            return;
        };
        if matches!(node.status, Status::Running | Status::Blocked) {
            return;
        }
    }
    for active in &token.active {
        mark_done(board, &active.target);
    }
    let Some(step) = token.step.and_then(|id| plan.step(id)).cloned() else {
        return;
    };
    match &step.work {
        StepWork::Agent { decides, .. } => {
            let candidates: Vec<Candidate> = token
                .active
                .iter()
                .map(|a| Candidate {
                    target: a.target.clone(),
                    n: match a.role {
                        Role::Candidate(n) => n,
                        _ => 0,
                    },
                    branch: a.branch.clone(),
                    reply: last_reply(board, &a.target),
                    check: None,
                })
                .collect();
            let failed = candidates.iter().any(|c| {
                board
                    .node(&c.target)
                    .is_some_and(|n| n.status == Status::Failed)
            });
            let passed = if *decides {
                !failed
                    && candidates
                        .iter()
                        .any(|c| c.reply.contains(plan.marker.as_str()))
            } else {
                true
            };
            let feedback = candidates
                .iter()
                .map(|c| c.reply.clone())
                .collect::<Vec<_>>()
                .join("\n\n");
            let head_branch = board
                .swarm(swarm)
                .and_then(|s| s.run.as_ref())
                .and_then(|r| r.head_branch_of(tid));
            let got = Got {
                reply: match &candidates[..] {
                    [one] => one.reply.clone(),
                    many => many
                        .iter()
                        .map(|c| format!("Candidate {}:\n{}", c.n, c.reply))
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                },
                branch: match &candidates[..] {
                    [one] => one.branch.clone().or(head_branch),
                    _ => None,
                },
                ..Got::default()
            };
            if let Some(run) = run_mut(board, swarm) {
                if candidates.len() == 1 {
                    run.set_head(tid, candidates[0].target.clone());
                }
                if let Some(token) = run.token_mut(tid) {
                    token.candidates = candidates;
                    token.active.clear();
                }
            }
            let outcome = if passed { Outcome::Pass } else { Outcome::Fail };
            follow(board, swarm, tid, &step, outcome, feedback, got, env, out);
        }
        StepWork::Judge { .. } => {
            let Some(judge) = token.active.iter().find(|a| a.role == Role::Judge) else {
                return;
            };
            // The tool call if the judge made one; its reply's lines if not.
            let reply = last_reply(board, &judge.target);
            let verdict = token
                .verdict
                .clone()
                .unwrap_or_else(|| parse_verdict(&reply));
            apply_verdict(board, swarm, tid, &step, verdict, reply, env, out);
        }
        // Checks report through `check_done`, answers through
        // `human_done`, merges through `merge_done`; Split and Join have no
        // sessions.
        StepWork::Check { .. }
        | StepWork::Human { .. }
        | StepWork::Merge
        | StepWork::Split { .. }
        | StepWork::Join { .. } => {}
    }
}

/// How many agents `step` starts.
fn agents_needed(step: &Step) -> u32 {
    match step.work {
        StepWork::Agent { workers, .. } => u32::from(workers.max(1)),
        StepWork::Judge { .. } => 1,
        _ => 0,
    }
}

/// Whether the run's cap on agents at once leaves room for `need` more.
/// A step that needs more than the cap still starts once nothing else runs.
fn has_room(board: &Board, swarm: SwarmId, need: u32) -> bool {
    let Some(s) = board.swarm(swarm) else {
        return false;
    };
    let (Some(cap), Some(run)) = (s.plan.guards.max_agents, s.run.as_ref()) else {
        return true;
    };
    let running = run.active().len() as u32;
    need == 0 || running == 0 || running + need <= cap
}

/// Branches that were waiting for room under the agent cap start, in order.
fn start_queued(board: &mut Board, swarm: SwarmId, env: &LoopEnv, out: &mut Out) {
    let queued: Vec<(u32, StepId)> = board
        .swarm(swarm)
        .and_then(|s| s.run.as_ref())
        .map(|r| {
            r.tokens
                .iter()
                .filter(|t| t.queued)
                .filter_map(|t| Some((t.id, t.step?)))
                .collect()
        })
        .unwrap_or_default();
    for (tid, step) in queued {
        let need = board
            .swarm(swarm)
            .and_then(|s| s.plan.step(step))
            .map_or(0, agents_needed);
        if !has_room(board, swarm, need) {
            return;
        }
        if let Some(token) = run_mut(board, swarm).and_then(|r| r.token_mut(tid)) {
            token.queued = false;
        }
        enter(board, swarm, tid, step, env, out);
    }
}

/// Take a judge's verdict: the winner becomes the head, then the step's
/// pass or fail edge.
#[allow(clippy::too_many_arguments)]
fn apply_verdict(
    board: &mut Board,
    swarm: SwarmId,
    tid: u32,
    step: &Step,
    verdict: Verdict,
    reply: String,
    env: &LoopEnv,
    out: &mut Out,
) {
    let Some(run) = board.swarm(swarm).and_then(|s| s.run.as_ref()) else {
        return;
    };
    let candidates = run.candidates(tid);
    let chosen = verdict
        .winner
        .and_then(|n| candidates.iter().find(|c| c.n == n))
        .or_else(|| candidates.iter().find(|c| c.check != Some(false)))
        .or(candidates.first())
        .cloned();
    let lane = run.token_by(tid).is_some_and(|t| t.lane.is_some());
    let chosen_worktree = chosen
        .as_ref()
        .and_then(|c| board.session(c.target.session))
        .and_then(|s| s.worktree);
    if let Some(run) = run_mut(board, swarm) {
        if let Some(chosen) = &chosen {
            run.set_head(tid, chosen.target.clone());
            match (&chosen.branch, lane) {
                // Inside a parallel branch, the branch goes on from the
                // winner's worktree (and its Join merges the winner).
                (Some(branch), true) => {
                    if let Some(token) = run.token_mut(tid) {
                        token.branch = Some(branch.clone());
                        token.placement = Some(Placement {
                            swarm: Some(swarm),
                            worktree: chosen_worktree,
                        });
                    }
                }
                (Some(branch), false) => run.head_branch = Some(branch.clone()),
                (None, _) => {}
            }
            if !lane {
                run.winner = (chosen.n > 0).then_some(chosen.n);
            }
        }
        if let Some(token) = run.token_mut(tid) {
            token.verdict = None;
            token.active.clear();
        }
    }
    // A named outcome the judge has; else pass or fail.
    let outcome = match verdict
        .outcome
        .as_deref()
        .and_then(|o| step.option_named(o))
    {
        Some(named) => named,
        None if verdict.pass => Outcome::Pass,
        None => Outcome::Fail,
    };
    let branch = chosen.and_then(|c| c.branch).or_else(|| {
        board
            .swarm(swarm)
            .and_then(|s| s.run.as_ref())
            .and_then(|r| r.head_branch_of(tid))
    });
    let got = Got {
        reply: if reply.trim().is_empty() {
            verdict.feedback.clone()
        } else {
            reply
        },
        feedback: verdict.feedback.clone(),
        branch,
        ..Got::default()
    };
    follow(
        board,
        swarm,
        tid,
        step,
        outcome,
        verdict.feedback,
        got,
        env,
        out,
    );
}

/// The request for a Jev judge step.
#[allow(clippy::too_many_arguments)]
fn jev_effect(
    board: &Board,
    swarm: SwarmId,
    iteration: u32,
    step: StepId,
    token: u32,
    plan: &LoopPlan,
    goal: &str,
    candidates: &[&Candidate],
    many: bool,
    env: &LoopEnv,
) -> LoopEffect {
    LoopEffect::Jev {
        swarm,
        iteration,
        step,
        token,
        goal: goal.to_string(),
        candidates: candidates
            .iter()
            .map(|c| {
                (
                    crate::jev::Evidence {
                        n: if many { c.n } else { 0 },
                        final_message: c.reply.clone(),
                        check: c.check.map(|ok| (ok, String::new())),
                        changes: String::new(),
                    },
                    (env.cwd_for)(board, c.target.session),
                )
            })
            .collect(),
        pass_at: plan.jev_pass_at,
    }
}

/// Lines of work waiting at a Jev judge step: (swarm, iteration, step,
/// token). Each should have a request in flight; one without (the app quit
/// before Jev answered) is asked again with [`resume_jev`].
pub fn jev_waiting(board: &Board) -> Vec<(SwarmId, u32, StepId, u32)> {
    board
        .swarms
        .iter()
        .filter(|s| s.plan.judge_with == JudgeWith::Jev)
        .filter_map(|s| Some((s, s.run.as_ref()?)))
        .filter(|(_, run)| matches!(run.state, RunState::Running | RunState::Paused))
        .flat_map(|(s, run)| {
            run.tokens.iter().filter_map(move |t| {
                let step = t.step?;
                let judging = matches!(
                    s.plan.step(step).map(|st| &st.work),
                    Some(StepWork::Judge { .. })
                );
                (judging
                    && t.active.is_empty()
                    && t.checks.is_empty()
                    && !t.queued
                    && !t.resume
                    && t.awaiting_approval.is_none())
                .then_some((s.id, run.iteration, step, t.id))
            })
        })
        .collect()
}

/// Ask Jev again for a line of work waiting at its judge step (see
/// [`jev_waiting`]).
pub fn resume_jev(board: &Board, swarm: SwarmId, token: u32, env: &LoopEnv) -> Option<LoopEffect> {
    let s = board.swarm(swarm)?;
    let run = s.run.as_ref()?;
    let step = run.token_by(token)?.step?;
    let candidates = run.candidates(token);
    let eligible: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| c.check != Some(false))
        .collect();
    if eligible.is_empty() {
        return None;
    }
    let many = candidates.len() > 1;
    Some(jev_effect(
        board,
        swarm,
        run.iteration,
        step,
        token,
        &s.plan,
        &s.goal,
        &eligible,
        many,
        env,
    ))
}

/// Jev answered (or couldn't): judge with it, or stop the run with why.
pub fn jev_done(
    board: &mut Board,
    swarm: SwarmId,
    iteration: u32,
    step: StepId,
    token: u32,
    result: Result<Verdict, String>,
    env: &LoopEnv,
) -> Vec<LoopEffect> {
    let mut out = Vec::new();
    let Some(s) = board.swarm(swarm) else {
        return out;
    };
    let Some(run) = s.run.as_ref() else {
        return out;
    };
    // Stale (the run moved on, stopped or restarted).
    if !matches!(run.state, RunState::Running | RunState::Paused)
        || run.iteration != iteration
        || run
            .token_by(token)
            .is_none_or(|t| t.step != Some(step) || !t.active.is_empty())
    {
        return out;
    }
    let Some(step) = s.plan.step(step).cloned() else {
        return out;
    };
    match result {
        Ok(verdict) => apply_verdict(
            board,
            swarm,
            token,
            &step,
            verdict,
            String::new(),
            env,
            &mut out,
        ),
        Err(e) => finish(
            board,
            swarm,
            FinishReason::Error(format!("the Jev judge: {e}")),
        ),
    }
    out
}

/// The result of one check command run.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckReport {
    pub swarm: SwarmId,
    pub iteration: u32,
    pub step: StepId,
    pub token: u32,
    pub key: usize,
    /// Exited 0.
    pub ok: bool,
    /// Its exit code (`None`: killed, timed out, or couldn't run).
    pub code: Option<i32>,
    /// (The tail of) what it printed.
    pub output: String,
}

pub fn check_done(board: &mut Board, report: CheckReport, env: &LoopEnv) -> Vec<LoopEffect> {
    let CheckReport {
        swarm,
        iteration,
        step,
        token: tid,
        key,
        ok,
        code,
        output,
    } = report;
    let mut out = Vec::new();
    let Some(s) = board.swarm(swarm) else {
        return out;
    };
    let plan = s.plan.clone();
    let Some(run) = s.run.as_ref() else {
        return out;
    };
    // A stale report (the run moved on, stopped, or restarted).
    if matches!(run.state, RunState::Finished(_))
        || run.iteration != iteration
        || run.token_by(tid).is_none_or(|t| {
            t.step != Some(step) || t.checks.get(key).is_none_or(|c| c.ok.is_some())
        })
    {
        return out;
    }
    let Some(token) = run_mut(board, swarm).and_then(|r| r.token_mut(tid)) else {
        return out;
    };
    token.checks[key].ok = Some(ok);
    token.checks[key].code = code;
    token.checks[key].output = output;
    if token.checks.iter().any(|c| c.ok.is_none()) {
        return out;
    }
    // Every check is in: mark candidates, pass if any passed.
    let checks = std::mem::take(&mut token.checks);
    for c in &checks {
        if let Some(candidate) = c.candidate.and_then(|i| token.candidates.get_mut(i)) {
            candidate.check = c.ok;
        }
    }
    let numbers: Vec<Option<u8>> = checks
        .iter()
        .map(|c| {
            c.candidate
                .and_then(|i| token.candidates.get(i))
                .map(|c| c.n)
        })
        .collect();
    let passed = checks.iter().any(|c| c.ok == Some(true));
    let feedback = checks
        .iter()
        .filter(|c| c.ok == Some(false))
        .map(|c| format!("The check failed:\n{}", excerpt(&c.output, 1500)))
        .collect::<Vec<_>>()
        .join("\n\n");
    if let Some(step) = plan.step(step).cloned() {
        // Pass if any passed; else the first failure's named exit code, if
        // the step names it; else a fail.
        let named = match &step.work {
            StepWork::Check { codes, .. } => checks
                .iter()
                .filter(|c| c.ok == Some(false))
                .find_map(|c| codes.iter().find(|n| Some(n.code) == c.code))
                .map(|n| Outcome::Named(n.outcome.clone())),
            _ => None,
        };
        let outcome = match (passed, named) {
            (true, _) => Outcome::Pass,
            (false, Some(named)) => named,
            (false, None) => Outcome::Fail,
        };
        let output = match &checks[..] {
            [one] => one.output.clone(),
            many => many
                .iter()
                .zip(&numbers)
                .map(|(c, n)| match n {
                    Some(n) => format!("Candidate {n}:\n{}", c.output),
                    None => c.output.clone(),
                })
                .collect::<Vec<_>>()
                .join("\n\n"),
        };
        let got = Got {
            feedback: feedback.clone(),
            output,
            ..Got::default()
        };
        follow(
            board, swarm, tid, &step, outcome, feedback, got, env, &mut out,
        );
    }
    out
}

/// Take `step`'s exit for how it came out, recording what it produced
/// (`got`) as its result. Going back to the entry (or finishing) ends the
/// iteration; any other exit stays within it.
#[allow(clippy::too_many_arguments)]
fn follow(
    board: &mut Board,
    swarm: SwarmId,
    tid: u32,
    step: &Step,
    outcome: Outcome,
    feedback: String,
    got: Got,
    env: &LoopEnv,
    out: &mut Out,
) {
    let Some(s) = board.swarm(swarm) else {
        return;
    };
    let plan = s.plan.clone();
    if let Some(run) = run_mut(board, swarm) {
        let result = StepResult {
            step: step.id,
            iteration: run.iteration,
            outcome: outcome.clone(),
            reply: got.reply,
            feedback: got.feedback,
            output: got.output,
            branch: got.branch,
        };
        match run.results.iter_mut().find(|r| r.step == step.id) {
            Some(r) => *r = result,
            None => run.results.push(result),
        }
    }
    let passed = outcome == Outcome::Pass;
    let Some(exit) = step.exit(&outcome).cloned() else {
        finish(
            board,
            swarm,
            FinishReason::Error(format!(
                "“{}” has nowhere to go when it {}",
                step.title,
                outcome.verb()
            )),
        );
        return;
    };
    // A capped exit taken `max` times this round goes to its fallback.
    let mut next = exit.to;
    let mut used_up = None;
    if let (Some(max), Some(run)) = (exit.max, run_mut(board, swarm)) {
        let key = (step.id, outcome.clone());
        match run
            .taken
            .iter_mut()
            .find(|(id, o, _)| (*id, o.clone()) == key)
        {
            Some((_, _, n)) if *n >= max => {
                next = exit.fallback().unwrap_or(Next::Finish);
                used_up = Some(max);
            }
            Some((_, _, n)) => *n += 1,
            None => run.taken.push((step.id, outcome.clone(), 1)),
        }
    }
    // Going back to the entry (or finishing) ends the round.
    let ends_round = match next {
        Next::Finish => true,
        Next::Step(id) => plan.entry() == Some(id),
    };
    if !passed
        && !feedback.trim().is_empty()
        && let Some(run) = run_mut(board, swarm)
    {
        run.feedback = Some(feedback.clone());
    }
    let split = board
        .swarm(swarm)
        .and_then(|s| s.run.as_ref())
        .and_then(|r| r.token_by(tid))
        .and_then(|t| t.lane.as_ref().map(|_| t.split));
    let lane = split.is_some();
    if !ends_round {
        let Next::Step(id) = next else {
            return;
        };
        // A branch reaching its Join waits there for the others.
        if let Some(split) = split
            && matches!(plan.step(id).map(|s| &s.work), Some(StepWork::Join { .. }))
        {
            let ours = split.is_none_or(|s| plan.join_of(s) == Some(id));
            if !ours {
                let title = plan.step(id).map_or("", |s| s.title.as_str());
                finish(
                    board,
                    swarm,
                    FinishReason::Error(format!(
                        "a branch of “{}” reached “{title}”, which isn't its Join",
                        split
                            .and_then(|s| plan.step(s))
                            .map_or("", |s| s.title.as_str())
                    )),
                );
                return;
            }
            arrive(board, swarm, tid, id, passed, env, out);
            return;
        }
        if within_round_guards(board, swarm, id, env) {
            enter(board, swarm, tid, id, env, out);
        }
        return;
    }
    // A branch leaving for Done or the entry ends the round for every
    // branch: the others stop, and this one goes on as the main line.
    if lane {
        collapse(board, swarm, tid, None, out);
    }
    // The iteration ends here.
    let Some(run) = run_mut(board, swarm) else {
        return;
    };
    let summary = if passed {
        feedback
    } else {
        run.feedback.clone().unwrap_or(feedback)
    };
    let target = run
        .head
        .clone()
        .or_else(|| run.candidates(tid).first().map(|c| c.target.clone()))
        .or_else(|| run.iteration_targets.first().cloned());
    if let Some(target) = target {
        run.history.push(IterationRecord {
            iteration: run.iteration,
            target,
            rev: run.active().first().map_or(plan.rev, |a| a.rev),
            passed: passed && next == Next::Finish,
            summary,
            targets: std::mem::take(&mut run.iteration_targets),
            winner: run.winner.take(),
            winner_branch: run.head_branch.clone().filter(|_| plan.fans_out()),
        });
    }
    match next {
        Next::Finish if passed => finish(board, swarm, FinishReason::Completed),
        Next::Finish => {
            let why = match (used_up, &outcome) {
                (Some(max), _) => format!(
                    "“{}” still {} after {max} {}",
                    step.title,
                    outcome.verb(),
                    if max == 1 { "retry" } else { "retries" }
                ),
                (None, Outcome::Named(name)) => format!("“{}” said “{name}”", step.title),
                (None, _) => format!("“{}” failed", step.title),
            };
            finish(board, swarm, FinishReason::Error(why))
        }
        Next::Step(id) => {
            if stalled(&run.history, plan.guards.stall_after) {
                finish(board, swarm, FinishReason::Stalled);
                return;
            }
            if run.state == RunState::Paused {
                // Resume starts the next iteration here.
                run.at(tid, id);
                run.pending_iteration = true;
                return;
            }
            advance(board, swarm, tid, id, true, env, out);
        }
    }
}

/// Before entering `step` again within a round: the budget, and a cap of
/// `max_iterations` entries per step per round (so a cycle that never goes
/// back to the entry, like Check ↔ Fix, is bounded like rounds are). Stops
/// the run and returns false when one trips.
fn within_round_guards(board: &mut Board, swarm: SwarmId, step: StepId, env: &LoopEnv) -> bool {
    let Some(s) = board.swarm(swarm) else {
        return false;
    };
    let (Some(run), guards) = (s.run.as_ref(), s.plan.guards.clone()) else {
        return false;
    };
    if over_budget(board, run, &guards, env) {
        finish(board, swarm, FinishReason::Budget);
        return false;
    }
    let visits = run
        .visits
        .iter()
        .find(|(id, _)| *id == step)
        .map_or(0, |(_, n)| *n);
    if visits >= guards.max_iterations {
        finish(board, swarm, FinishReason::MaxIterations);
        return false;
    }
    if let Some(run) = run_mut(board, swarm) {
        match run.visits.iter_mut().find(|(id, _)| *id == step) {
            Some((_, n)) => *n += 1,
            None => run.visits.push((step, 1)),
        }
    }
    true
}

/// Go to `step`; a new iteration first checks the guards.
fn advance(
    board: &mut Board,
    swarm: SwarmId,
    tid: u32,
    step: StepId,
    new_iteration: bool,
    env: &LoopEnv,
    out: &mut Out,
) {
    if new_iteration {
        let Some(s) = board.swarm(swarm) else {
            return;
        };
        let (Some(run), guards) = (s.run.as_ref(), s.plan.guards.clone()) else {
            return;
        };
        if run.iteration >= guards.max_iterations {
            finish(board, swarm, FinishReason::MaxIterations);
            return;
        }
        if over_budget(board, run, &guards, env) {
            finish(board, swarm, FinishReason::Budget);
            return;
        }
        if let Some(run) = run_mut(board, swarm) {
            run.iteration += 1;
            run.iteration_targets.clear();
            run.visits.clear();
            run.taken.clear();
            run.winner = None;
            // A round starts where the run works, not in the last one's
            // join worktree.
            if let Some(token) = run.token_mut(tid) {
                token.placement = None;
                token.branch = None;
            }
        }
    }
    enter(board, swarm, tid, step, env, out);
}

/// End parallel branches: the other branches of Split group `group` (and
/// any branches nested in them) stop, sessions interrupted and questions
/// taken down, and `keep` becomes the branch that Split was in (the main
/// line at the top). `group` `None`: every other token stops and `keep`
/// becomes the main line (the round ends).
fn collapse(board: &mut Board, swarm: SwarmId, keep: u32, group: Option<u32>, out: &mut Out) {
    let others: Vec<u32> = board
        .swarm(swarm)
        .and_then(|s| s.run.as_ref())
        .map(|r| {
            r.tokens
                .iter()
                .filter(|t| t.id != keep && group.is_none_or(|g| t.within(g)))
                .map(|t| t.id)
                .collect()
        })
        .unwrap_or_default();
    for tid in &others {
        withdraw_question_of(board, swarm, *tid);
    }
    let Some(run) = run_mut(board, swarm) else {
        return;
    };
    for tid in others {
        if let Some(i) = run.tokens.iter().position(|t| t.id == tid) {
            let mut token = run.tokens.remove(i);
            for active in token.clear_work() {
                out.push(
                    AgentCommand::Interrupt {
                        target: active.target,
                    }
                    .into(),
                );
            }
        }
    }
    if let Some(token) = run.token_mut(keep) {
        let frame = match group {
            Some(_) => token.outer.pop(),
            None => {
                token.outer.clear();
                None
            }
        };
        token.restore(frame);
    }
}

/// A parallel branch that fanned out with no judge after it: it goes on
/// with its first candidate that didn't fail a check (so what it merges or
/// splits from has the candidates' work).
fn pick_candidate(board: &mut Board, swarm: SwarmId, tid: u32) {
    let Some(token) = board
        .swarm(swarm)
        .and_then(|s| s.run.as_ref())
        .and_then(|r| r.token_by(tid))
    else {
        return;
    };
    if token.lane.is_none()
        || token.candidates.len() < 2
        || token
            .candidates
            .iter()
            .any(|c| c.branch.is_some() && c.branch == token.branch)
    {
        return;
    }
    let Some(chosen) = token
        .candidates
        .iter()
        .find(|c| c.branch.is_some() && c.check != Some(false))
        .or_else(|| token.candidates.iter().find(|c| c.branch.is_some()))
        .cloned()
    else {
        return;
    };
    let worktree = board
        .session(chosen.target.session)
        .and_then(|s| s.worktree);
    if let Some(token) = run_mut(board, swarm).and_then(|r| r.token_mut(tid)) {
        token.branch = chosen.branch;
        token.head = Some(chosen.target);
        token.placement = Some(Placement {
            swarm: Some(swarm),
            worktree,
        });
    }
}

/// Make a worktree for the run, named `name` (or `name-2`, … when that's
/// taken, e.g. by an earlier try of the same step), on a new branch from
/// `base`; the run remembers it for cleanup. Returns its id and branch.
fn new_worktree(
    board: &mut Board,
    swarm: SwarmId,
    name: &str,
    base: Option<&str>,
    env: &LoopEnv,
) -> Result<(crate::model::WorktreeId, String), String> {
    let mut last = format!("every worktree name like {name} is taken");
    for k in 1..=20 {
        let candidate = if k == 1 {
            name.to_string()
        } else {
            format!("{name}-{k}")
        };
        let branch = format!("overhead/{candidate}");
        let suffix = format!("/{candidate}");
        if board
            .worktrees
            .iter()
            .any(|w| w.branch == branch || w.path.ends_with(&suffix))
        {
            continue;
        }
        match (env.make_worktree)(&candidate, base) {
            Ok((path, branch)) => {
                let id = board.add_worktree(path, branch.clone());
                if let Some(run) = run_mut(board, swarm)
                    && !run.made.contains(&id)
                {
                    run.made.push(id);
                }
                return Ok((id, branch));
            }
            // Left over from an earlier run: try the next name.
            Err(e) if e.contains("already exists") => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

/// A branch got to its Join (`passed`: how its last step came out). When
/// the Join's wait is satisfied, the branches become one line again: on a
/// pass the Join merges the branches that count; on a fail it takes its fail
/// exit.
fn arrive(
    board: &mut Board,
    swarm: SwarmId,
    tid: u32,
    join: StepId,
    passed: bool,
    env: &LoopEnv,
    out: &mut Out,
) {
    let Some(s) = board.swarm(swarm) else {
        return;
    };
    let Some(join_step) = s.plan.step(join).cloned() else {
        return;
    };
    let StepWork::Join { wait } = join_step.work else {
        return;
    };
    pick_candidate(board, swarm, tid);
    let Some(run) = run_mut(board, swarm) else {
        return;
    };
    let Some(token) = run.token_mut(tid) else {
        return;
    };
    token.step = Some(join);
    token.arrived = Some(passed);
    let Some(group) = token.group else {
        return;
    };
    // Its Split's branches; one that split again counts once all of its
    // own branches joined back.
    let related: Vec<Token> = run
        .tokens
        .iter()
        .filter(|t| t.within(group))
        .cloned()
        .collect();
    let all_in = related
        .iter()
        .all(|t| t.group == Some(group) && t.arrived.is_some());
    let siblings: Vec<Token> = related
        .into_iter()
        .filter(|t| t.group == Some(group))
        .collect();
    let ok = |t: &&Token| t.arrived == Some(true);
    let branches = |list: Vec<&Token>| -> Vec<String> {
        list.into_iter().filter_map(|t| t.branch.clone()).collect()
    };
    // (passes, the branches it merges)
    let decided = match wait {
        JoinWait::All if all_in => {
            let pass = siblings.iter().all(|t| t.arrived == Some(true));
            Some((pass, branches(siblings.iter().collect())))
        }
        JoinWait::Any if all_in => {
            let good: Vec<&Token> = siblings.iter().filter(ok).collect();
            Some((!good.is_empty(), branches(good)))
        }
        JoinWait::First if passed => {
            let me: Vec<&Token> = siblings.iter().filter(|t| t.id == tid).collect();
            Some((true, branches(me)))
        }
        JoinWait::First if all_in => Some((false, Vec::new())),
        _ => None,
    };
    let Some((pass, merging)) = decided else {
        return;
    };
    // The branches become one line: this token, back in the branch the
    // Split was in (or the main line).
    collapse(board, swarm, tid, Some(group), out);
    let Some(run) = run_mut(board, swarm) else {
        return;
    };
    run.at(tid, join);
    if !pass {
        let feedback = run
            .feedback
            .clone()
            .unwrap_or_else(|| "A branch failed.".into());
        let got = Got {
            feedback: feedback.clone(),
            ..Got::default()
        };
        follow(
            board,
            swarm,
            tid,
            &join_step,
            Outcome::Fail,
            feedback,
            got,
            env,
            out,
        );
        return;
    }
    if let Some(token) = run.token_mut(tid) {
        token.join = Some(JoinWork {
            group,
            branches: merging,
            placement: None,
            branch: None,
        });
    }
    enter(board, swarm, tid, join, env, out);
}

/// Start `step`'s work for line of work `tid` within the current iteration.
fn enter(
    board: &mut Board,
    swarm: SwarmId,
    tid: u32,
    step_id: StepId,
    env: &LoopEnv,
    out: &mut Out,
) {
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
    let Some(step) = plan.step(step_id).cloned() else {
        finish(
            board,
            swarm,
            FinishReason::Error("the plan has no such step".into()),
        );
        return;
    };
    // Under the cap on agents at once: wait for room (`start_queued`).
    let queued = !has_room(board, swarm, agents_needed(&step));
    if let Some(run) = run_mut(board, swarm) {
        run.at(tid, step_id).queued = queued;
    }
    if queued {
        return;
    }
    let (defaults, model_label) = overrides(&plan, Some(&step), env);
    let env = &LoopEnv {
        defaults: &defaults,
        model_label: &model_label,
        now: env.now,
        cwd_for: env.cwd_for,
        make_worktree: env.make_worktree,
    };
    let iteration = run.iteration;
    let token = run.token_by(tid).cloned().unwrap_or_default();
    let head = run.head_of(tid);
    let candidates = run.candidates(tid).to_vec();
    match &step.work {
        StepWork::Agent {
            prompt,
            workers,
            carry,
            ..
        } => {
            // Step results first, so a reply that happens to contain
            // `{{goal}}` isn't filled in again.
            let prompt = plan.fill_results(prompt, &run.results);
            let mut prompt = plan.render_with(&prompt, &goal, iteration, run.feedback.as_deref());
            if let Some(lane) = &token.lane
                && *workers <= 1
            {
                prompt.push_str(&format!(
                    "\n\nYou are working on the “{lane}” branch, in its own worktree, while other \
                     branches work in parallel. Work only in the current directory and commit \
                     your changes so they can be merged."
                ));
            }
            let notes = run.notes_for(iteration);
            if !notes.is_empty() {
                prompt.push_str("\n\nNotes from the human watching this loop:");
                for note in notes {
                    prompt.push_str(&format!("\n- {note}"));
                }
            }
            let started = if *workers > 1 {
                start_candidates(
                    board, swarm, tid, &plan, &name, &goal, &run, *workers, &prompt, env, out,
                )
            } else {
                start_worker(board, swarm, tid, &goal, &run, *carry, &prompt, env, out)
            };
            let Some(started) = started else {
                return;
            };
            if let Some(run) = run_mut(board, swarm) {
                run.iteration_targets
                    .extend(started.iter().map(|a| a.target.clone()));
                run.at(tid, step_id).active = started;
                run.notes_used(iteration);
            }
        }
        StepWork::Judge { prompt, options } => {
            let eligible: Vec<&Candidate> = candidates
                .iter()
                .filter(|c| c.check != Some(false))
                .collect();
            if eligible.is_empty() {
                // Nothing passed the check: no point asking a judge.
                let feedback = run
                    .feedback
                    .clone()
                    .unwrap_or_else(|| "No candidate passed the check.".into());
                let got = Got {
                    feedback: feedback.clone(),
                    ..Got::default()
                };
                follow(
                    board,
                    swarm,
                    tid,
                    &step,
                    Outcome::Fail,
                    feedback,
                    got,
                    env,
                    out,
                );
                return;
            }
            start_judge(
                board, swarm, tid, step.id, &plan, &goal, &run, prompt, options, &eligible, env,
                out,
            );
        }
        StepWork::Check { command, .. } => {
            if !plan.approved.contains(command) {
                // Shell commands run only once a human approved this text.
                if let Some(run) = run_mut(board, swarm) {
                    run.at(tid, step_id).awaiting_approval = Some(command.clone());
                }
                return;
            }
            // The step's own timeout (0: none), else the loop's.
            let timeout = step
                .timeout
                .map_or(plan.guards.check_timeout_minutes, |m| (m > 0).then_some(m))
                .map(|m| std::time::Duration::from_secs(u64::from(m) * 60));
            // One run per candidate (in its worktree), else where the run works.
            let mut checks = Vec::new();
            let targets: Vec<(Option<usize>, SessionId)> = if candidates.is_empty() {
                head.iter().map(|t| (None, t.session)).collect()
            } else {
                candidates
                    .iter()
                    .enumerate()
                    .map(|(i, c)| (Some(i), c.target.session))
                    .collect()
            };
            for (key, (candidate, session)) in targets.into_iter().enumerate() {
                checks.push(CheckRun {
                    candidate,
                    ok: None,
                    code: None,
                    output: String::new(),
                });
                out.push(LoopEffect::RunCheck {
                    swarm,
                    iteration,
                    step: step_id,
                    token: tid,
                    key,
                    cwd: (env.cwd_for)(board, session),
                    command: command.clone(),
                    timeout,
                });
            }
            if checks.is_empty() {
                // Nothing to check yet: run once where this line works.
                let placement = valid_placement(board, swarm, run.placement_of(tid));
                let cwd = crate::acp::cwd_for(
                    placement
                        .worktree
                        .and_then(|w| board.worktree(w))
                        .map(|w| w.path.as_str()),
                );
                checks.push(CheckRun {
                    candidate: None,
                    ok: None,
                    code: None,
                    output: String::new(),
                });
                out.push(LoopEffect::RunCheck {
                    swarm,
                    iteration,
                    step: step_id,
                    token: tid,
                    key: 0,
                    cwd,
                    command: command.clone(),
                    timeout,
                });
            }
            if let Some(run) = run_mut(board, swarm) {
                run.at(tid, step_id).checks = checks;
            }
        }
        StepWork::Human { prompt, .. } => {
            // Asked on the latest work's card, where ⌘J and notifications
            // already find branches that need you.
            let Some(target) = head
                .clone()
                .or_else(|| candidates.first().map(|c| c.target.clone()))
                .filter(|t| board.node(t).is_some())
            else {
                finish(
                    board,
                    swarm,
                    FinishReason::Error(format!("“{}” has no work to ask you about", step.title)),
                );
                return;
            };
            let question = plan.fill_results(prompt, &run.results);
            let question = plan.render_with(&question, &goal, iteration, None);
            board.apply(AgentUpdate::QuestionAsked {
                target: target.clone(),
                form: human_form(&plan, &step, &question),
            });
            if let Some(run) = run_mut(board, swarm) {
                run.at(tid, step_id).asking = Some(target);
            }
        }
        StepWork::Merge => {
            // One merge into the checkout at a time: a branch merging while
            // another does waits its turn (`start_queued`).
            let busy = run
                .tokens
                .iter()
                .any(|t| t.id != tid && t.merging && t.join.is_none());
            if busy {
                if let Some(run) = run_mut(board, swarm) {
                    run.at(tid, step_id).queued = true;
                }
                return;
            }
            pick_candidate(board, swarm, tid);
            let Some(run) = board.swarm(swarm).and_then(|s| s.run.clone()) else {
                return;
            };
            // Into the checkout the run started from, whatever branch the
            // work is on.
            let into = valid_placement(board, swarm, run.placement)
                .worktree
                .and_then(|id| board.worktree(id))
                .map(|w| (w.path.clone(), w.branch.clone()));
            // The judge's winner (or a join's branch), else the branch the
            // latest work is on.
            let branch = run.head_branch_of(tid).or_else(|| {
                let head = head.as_ref()?;
                let wt = board.session(head.session)?.worktree?;
                Some(board.worktree(wt)?.branch.clone())
            });
            match (into, branch) {
                (Some((path, into_branch)), Some(branch)) if branch != into_branch => {
                    out.push(LoopEffect::Merge {
                        swarm,
                        iteration,
                        step: step_id,
                        token: tid,
                        into: PathBuf::from(path),
                        message: format!(
                            "Merge {branch}: {} (overhead loop \"{name}\")",
                            excerpt(&goal, 60)
                        ),
                        into_branch,
                        branches: vec![branch],
                    });
                    if let Some(run) = run_mut(board, swarm) {
                        run.at(tid, step_id).merging = true;
                    }
                }
                (into, _) => {
                    let output = match into {
                        Some((_, b)) => format!("Nothing to merge: the work is already on {b}."),
                        None => "Nothing to merge.".to_string(),
                    };
                    let got = Got {
                        output,
                        ..Got::default()
                    };
                    follow(
                        board,
                        swarm,
                        tid,
                        &step,
                        Outcome::Pass,
                        String::new(),
                        got,
                        env,
                        out,
                    );
                }
            }
        }
        StepWork::Split { lanes } => {
            // Each branch in a worktree of its own, from where the work is
            // (inside a branch: that branch's work).
            pick_candidate(board, swarm, tid);
            let Some(run) = board.swarm(swarm).and_then(|s| s.run.clone()) else {
                return;
            };
            let parent = run.token_by(tid).cloned().unwrap_or_default();
            let base = run.head_branch_of(tid);
            let group = run.splits + 1;
            if let Some(r) = run_mut(board, swarm) {
                r.splits = group;
            }
            let mut made = Vec::new();
            for lane in lanes {
                let wt_name = format!("{}-{iteration}-{group}-{}", slug(&name), slug(lane));
                match new_worktree(board, swarm, &wt_name, base.as_deref(), env) {
                    Ok((worktree, branch)) => {
                        made.push((lane.clone(), worktree, branch));
                    }
                    Err(e) => {
                        finish(
                            board,
                            swarm,
                            FinishReason::Error(format!("couldn't create a worktree: {e}")),
                        );
                        return;
                    }
                }
            }
            let Some(run) = run_mut(board, swarm) else {
                return;
            };
            // This line of work becomes the branches; a branch splitting
            // again is set aside until their Join.
            run.tokens.retain(|t| t.id != tid);
            let mut outer = parent.outer.clone();
            outer.extend(parent.frame());
            let mut lanes_started = Vec::new();
            for (lane, worktree, branch) in made {
                let id = run.next_token_id();
                run.tokens.push(Token {
                    id,
                    step: Some(step_id),
                    lane: Some(lane.clone()),
                    group: Some(group),
                    split: Some(step_id),
                    outer: outer.clone(),
                    placement: Some(Placement {
                        swarm: Some(swarm),
                        worktree: Some(worktree),
                    }),
                    branch: Some(branch),
                    ..Token::default()
                });
                lanes_started.push((id, lane));
            }
            for (id, lane) in lanes_started {
                let still_running =
                    board
                        .swarm(swarm)
                        .and_then(|s| s.run.as_ref())
                        .is_some_and(|r| {
                            !matches!(r.state, RunState::Finished(_)) && r.token_by(id).is_some()
                        });
                if still_running {
                    follow(
                        board,
                        swarm,
                        id,
                        &step,
                        Outcome::Named(lane),
                        String::new(),
                        Got::default(),
                        env,
                        out,
                    );
                }
            }
        }
        StepWork::Join { .. } => {
            // Branches arrive through `arrive`, which sets what to merge;
            // here, merge it into a fresh worktree from the work before
            // the split, which the run goes on in.
            let Some(work) = token.join.clone().filter(|j| !j.branches.is_empty()) else {
                if let Some(run) = run_mut(board, swarm)
                    && let Some(t) = run.token_mut(tid)
                {
                    t.join = None;
                }
                let got = Got {
                    output: "Nothing to join.".into(),
                    ..Got::default()
                };
                follow(
                    board,
                    swarm,
                    tid,
                    &step,
                    Outcome::Pass,
                    String::new(),
                    got,
                    env,
                    out,
                );
                return;
            };
            let made = match (work.placement, work.branch.clone()) {
                // Restarted mid-merge: the join's worktree already exists.
                (Some(p), Some(b)) => Ok((p, b)),
                // From the work before the split (inside a branch: that
                // branch's).
                _ => new_worktree(
                    board,
                    swarm,
                    &format!("{}-{iteration}-{}-join", slug(&name), work.group),
                    run.head_branch_of(tid).as_deref(),
                    env,
                )
                .map(|(worktree, branch)| {
                    (
                        Placement {
                            swarm: Some(swarm),
                            worktree: Some(worktree),
                        },
                        branch,
                    )
                }),
            };
            let (placement, branch) = match made {
                Ok(made) => made,
                Err(e) => {
                    finish(
                        board,
                        swarm,
                        FinishReason::Error(format!("couldn't create a worktree: {e}")),
                    );
                    return;
                }
            };
            let Some(path) = placement
                .worktree
                .and_then(|w| board.worktree(w))
                .map(|w| w.path.clone())
            else {
                return;
            };
            out.push(LoopEffect::Merge {
                swarm,
                iteration,
                step: step_id,
                token: tid,
                into: PathBuf::from(path),
                message: format!(
                    "Join {}: {} (overhead loop \"{name}\")",
                    work.branches.join(", "),
                    excerpt(&goal, 60)
                ),
                into_branch: branch.clone(),
                branches: work.branches.clone(),
            });
            if let Some(run) = run_mut(board, swarm) {
                let t = run.at(tid, step_id);
                t.join = Some(JoinWork {
                    placement: Some(placement),
                    branch: Some(branch),
                    ..work
                });
                t.merging = true;
            }
        }
    }
}

/// Form keys of a Human step's question.
pub(crate) const HUMAN_DECISION: &str = "loop_decision";
const HUMAN_FEEDBACK: &str = "loop_feedback";

/// A Human step's question card: one pick per outcome (saying where it
/// goes), and optional feedback typed before picking.
fn human_form(plan: &LoopPlan, step: &Step, question: &str) -> crate::model::QuestionForm {
    use crate::model::{FieldKind, FormField, FormOption, QuestionForm};
    let goes = |outcome: &Outcome| -> Option<String> {
        let exit = step.exit(outcome)?;
        Some(match exit.to {
            Next::Finish if *outcome == Outcome::Pass => "Finishes the loop".into(),
            Next::Finish => "Stops the loop".into(),
            Next::Step(id) => format!("Goes to {}", plan.step(id)?.title),
        })
    };
    let options = step
        .outcomes()
        .into_iter()
        .map(|outcome| {
            let (value, label) = match &outcome {
                Outcome::Pass => ("pass".to_string(), "Approve".to_string()),
                Outcome::Fail => ("fail".to_string(), "Send back".to_string()),
                Outcome::Named(n) => (n.clone(), n.clone()),
            };
            FormOption {
                value,
                label,
                description: goes(&outcome),
            }
        })
        .collect();
    QuestionForm {
        message: question.trim().to_string(),
        fields: vec![
            FormField {
                key: HUMAN_DECISION.into(),
                title: Some("Your call".into()),
                prompt: None,
                kind: FieldKind::Choice {
                    options,
                    multi: false,
                },
                required: true,
            },
            FormField {
                key: HUMAN_FEEDBACK.into(),
                title: Some("Feedback".into()),
                prompt: Some("Optional: type it before you pick; later prompts get it.".into()),
                kind: FieldKind::Text,
                required: false,
            },
        ],
        answers: Default::default(),
        url: None,
        focus: None,
    }
}

/// Take a run's Human questions off their cards (stopped, finished).
fn withdraw_question(board: &mut Board, swarm: SwarmId) {
    let ids: Vec<u32> = board
        .swarm(swarm)
        .and_then(|s| s.run.as_ref())
        .map(|r| r.tokens.iter().map(|t| t.id).collect())
        .unwrap_or_default();
    for tid in ids {
        withdraw_question_of(board, swarm, tid);
    }
}

/// Take line of work `tid`'s Human question off its card.
fn withdraw_question_of(board: &mut Board, swarm: SwarmId, tid: u32) {
    let Some(token) = run_mut(board, swarm).and_then(|r| r.token_mut(tid)) else {
        return;
    };
    let Some(target) = token.asking.take() else {
        return;
    };
    board.apply(AgentUpdate::QuestionResolved {
        target: target.clone(),
    });
    // The agent's turn there was over before the question went up.
    if board
        .node(&target)
        .is_some_and(|n| n.status == Status::Running && n.permission.is_none())
    {
        board.apply(AgentUpdate::SetStatus {
            target,
            status: Status::Done,
        });
    }
}

/// The swarm whose Human step asked its question on `target`, if any.
/// Answers there go to [`human_done_at`], not to an agent.
pub fn asked_by_loop(board: &Board, target: &Target) -> Option<SwarmId> {
    board
        .swarms
        .iter()
        .find(|s| {
            s.run.as_ref().is_some_and(|r| {
                !matches!(r.state, RunState::Finished(_))
                    && r.tokens.iter().any(|t| t.asking.as_ref() == Some(target))
            })
        })
        .map(|s| s.id)
}

/// Answer the run's (first) waiting Human step; see [`human_done_at`].
#[cfg(test)]
pub fn human_done(
    board: &mut Board,
    swarm: SwarmId,
    response: crate::model::FormResponse,
    env: &LoopEnv,
) -> Result<Vec<LoopEffect>, String> {
    let Some(target) = board
        .swarm(swarm)
        .and_then(|s| s.run.as_ref())
        .and_then(|r| r.asking().cloned())
    else {
        return Ok(Vec::new());
    };
    human_done_at(board, swarm, &target, response, env)
}

/// You answered the Human step asking on `target`: take the exit for your
/// pick, with your feedback as its result. Skip sends the work back; Cancel
/// stops the run. `Err` when there's nothing to decide yet (no pick).
pub fn human_done_at(
    board: &mut Board,
    swarm: SwarmId,
    target: &Target,
    response: crate::model::FormResponse,
    env: &LoopEnv,
) -> Result<Vec<LoopEffect>, String> {
    use crate::model::{FormAnswer, FormResponse};
    let mut out = Vec::new();
    let Some(s) = board.swarm(swarm) else {
        return Ok(out);
    };
    let Some(token) = s
        .run
        .as_ref()
        .and_then(|r| r.tokens.iter().find(|t| t.asking.as_ref() == Some(target)))
    else {
        return Ok(out);
    };
    let tid = token.id;
    let Some(step) = token.step.and_then(|id| s.plan.step(id)).cloned() else {
        return Ok(out);
    };
    let text = |answer: Option<&FormAnswer>| match answer {
        Some(FormAnswer::Text(t)) => t.trim().to_string(),
        Some(FormAnswer::Choices(c)) => c.first().cloned().unwrap_or_default(),
        _ => String::new(),
    };
    let (outcome, feedback) = match response {
        FormResponse::Cancel => return control(board, swarm, LoopControl::Stop, env),
        FormResponse::Decline => (Outcome::Fail, String::new()),
        FormResponse::Accept(answers) => {
            let pick = text(answers.get(HUMAN_DECISION));
            let feedback = text(answers.get(HUMAN_FEEDBACK));
            let outcome = match pick.as_str() {
                "" => return Err("Pick Approve, Send back or another outcome.".into()),
                "pass" => Outcome::Pass,
                "fail" => Outcome::Fail,
                other => step.option_named(other).unwrap_or(Outcome::Fail),
            };
            (outcome, feedback)
        }
    };
    withdraw_question_of(board, swarm, tid);
    let got = Got {
        reply: feedback.clone(),
        feedback: feedback.clone(),
        ..Got::default()
    };
    follow(
        board, swarm, tid, &step, outcome, feedback, got, env, &mut out,
    );
    Ok(out)
}

/// What a Merge or Join step's merge did.
#[derive(Clone, Debug, PartialEq)]
pub struct MergeReport {
    pub swarm: SwarmId,
    pub iteration: u32,
    pub step: StepId,
    pub token: u32,
    /// What it merged, in order.
    pub branches: Vec<String>,
    pub into_branch: String,
    /// `Err`: why it didn't merge (a conflict is aborted; a dirty checkout
    /// isn't touched).
    pub result: Result<(), String>,
}

/// A merge finished. A Merge step passes when it merged and fails with why
/// not. A Join that merged goes on in its worktree (its branch is where
/// the work is now); one that couldn't fails and the run goes on where it
/// was before the split.
pub fn merge_done(board: &mut Board, report: MergeReport, env: &LoopEnv) -> Vec<LoopEffect> {
    let MergeReport {
        swarm,
        iteration,
        step,
        token: tid,
        branches,
        into_branch,
        result,
    } = report;
    let mut out = Vec::new();
    let Some(s) = board.swarm(swarm) else {
        return out;
    };
    let Some(run) = s.run.as_ref() else {
        return out;
    };
    // Stale (the run moved on, stopped or restarted).
    if matches!(run.state, RunState::Finished(_))
        || run.iteration != iteration
        || run
            .token_by(tid)
            .is_none_or(|t| t.step != Some(step) || !t.merging)
    {
        return out;
    }
    let Some(step) = s.plan.step(step).cloned() else {
        return out;
    };
    let joining = matches!(step.work, StepWork::Join { .. });
    let names = branches.join(", ");
    if let Some(run) = run_mut(board, swarm) {
        let (work, lane) = match run.token_mut(tid) {
            Some(token) => {
                token.merging = false;
                (token.join.take(), token.lane.is_some())
            }
            None => (None, false),
        };
        match (&result, joining) {
            // The joined work carries on from the join's worktree: the
            // branch the Split was in, or the main line.
            (Ok(()), true) => {
                let work = work.unwrap_or_default();
                if let Some(token) = run.token_mut(tid) {
                    token.placement = work.placement;
                    if lane {
                        token.branch = work.branch.clone();
                        token.head = None;
                    }
                }
                if !lane {
                    run.head_branch = work.branch;
                    run.head = None;
                }
            }
            (Ok(()), false) => run.merged = branches.last().cloned(),
            (Err(_), _) => {}
        }
    }
    let branch = if joining {
        Some(into_branch.clone())
    } else {
        branches.last().cloned()
    };
    let (outcome, got) = match result {
        Ok(()) => (
            Outcome::Pass,
            Got {
                output: format!("Merged {names} into {into_branch}."),
                branch,
                ..Got::default()
            },
        ),
        Err(e) => {
            let why = format!("Couldn't merge {names} into {into_branch}: {e}");
            (
                Outcome::Fail,
                Got {
                    output: why.clone(),
                    feedback: why,
                    branch,
                    ..Got::default()
                },
            )
        }
    };
    let feedback = got.feedback.clone();
    follow(
        board, swarm, tid, &step, outcome, feedback, got, env, &mut out,
    );
    // A branch waiting for this merge to finish can go now.
    if board
        .swarm(swarm)
        .and_then(|s| s.run.as_ref())
        .is_some_and(|r| !matches!(r.state, RunState::Finished(_)))
    {
        start_queued(board, swarm, env, &mut out);
    }
    out
}

/// One worker, per the carry mode (relative to the last worker).
#[allow(clippy::too_many_arguments)]
fn start_worker(
    board: &mut Board,
    swarm: SwarmId,
    tid: u32,
    goal: &str,
    run: &LoopRun,
    carry: Carry,
    prompt: &str,
    env: &LoopEnv,
    out: &mut Out,
) -> Option<Vec<Active>> {
    let iteration = run.iteration;
    let previous = run.head_of(tid).filter(|t| board.node(t).is_some());
    // A branch's sessions say which branch: "↺ 2.tests · …".
    let tag = match run.token_by(tid).and_then(|t| t.lane.as_deref()) {
        Some(lane) => format!(
            "{iteration}.{}",
            slug(lane).chars().take(8).collect::<String>()
        ),
        None => iteration.to_string(),
    };
    let prompt = prompt.to_string();
    let target = match (carry, previous) {
        (Carry::SameBranch, Some(prev)) => {
            let Some(target) = board.send(&prev, &prompt) else {
                finish(
                    board,
                    swarm,
                    FinishReason::Error("couldn't continue the branch".into()),
                );
                return None;
            };
            if target == prev {
                out.push(
                    AgentCommand::Send {
                        attachments: Vec::new(),
                        target: target.clone(),
                        text: prompt,
                    }
                    .into(),
                );
            } else {
                out.push(fork_command(board, &prev, &target, prompt, env).into());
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
                return None;
            };
            out.push(fork_command(board, &prev, &target, prompt, env).into());
            target
        }
        _ => {
            let placement = valid_placement(board, swarm, run.placement_of(tid));
            let target = board.create_agent_session(placement, &prompt, env.model_label);
            board.retitle(target.session, format!("↺ {tag} · {}", excerpt(goal, 40)));
            out.push(
                AgentCommand::Start {
                    attachments: Vec::new(),
                    target: target.clone(),
                    prompt,
                    cwd: (env.cwd_for)(board, target.session),
                    defaults: env.defaults.clone(),
                }
                .into(),
            );
            target
        }
    };
    board.mark_loop_prompt(&target);
    Some(vec![Active {
        target,
        iteration,
        rev: board.swarm(swarm).map_or(0, |s| s.plan.rev),
        role: Role::Worker,
        branch: None,
    }])
}

/// N candidates, each in a fresh worktree branched from the last winner (or
/// HEAD in the first round; inside a parallel branch, from that branch).
#[allow(clippy::too_many_arguments)]
fn start_candidates(
    board: &mut Board,
    swarm: SwarmId,
    tid: u32,
    plan: &LoopPlan,
    name: &str,
    goal: &str,
    run: &LoopRun,
    workers: u8,
    prompt: &str,
    env: &LoopEnv,
    out: &mut Out,
) -> Option<Vec<Active>> {
    let iteration = run.iteration;
    let base = run.head_branch_of(tid);
    // Inside a branch: "slug-1-2-tests-1", titled "↺ 1.tests.1".
    let (wt_prefix, tag) = match run
        .token_by(tid)
        .and_then(|t| Some((t.lane.as_deref()?, t.group?)))
    {
        Some((lane, group)) => (
            format!("{}-{iteration}-{group}-{}", slug(name), slug(lane)),
            format!(
                "{iteration}.{}",
                slug(lane).chars().take(8).collect::<String>()
            ),
        ),
        None => (format!("{}-{iteration}", slug(name)), iteration.to_string()),
    };
    let mut started: Vec<Active> = Vec::new();
    for n in 1..=workers {
        let wt_name = format!("{wt_prefix}-{n}");
        let (worktree, branch) = match new_worktree(board, swarm, &wt_name, base.as_deref(), env) {
            Ok(made) => made,
            Err(e) => {
                for a in &started {
                    out.push(
                        AgentCommand::Interrupt {
                            target: a.target.clone(),
                        }
                        .into(),
                    );
                }
                finish(
                    board,
                    swarm,
                    FinishReason::Error(format!("couldn't create a worktree: {e}")),
                );
                return None;
            }
        };
        let placement = Placement {
            swarm: Some(swarm),
            worktree: Some(worktree),
        };
        let prompt = format!(
            "{prompt}\n\nYou are candidate {n} of {workers} working in parallel, each in its own worktree; \
             a judge will compare the results. Work only in the current directory and commit your changes."
        );
        let target = board.create_agent_session(placement, &prompt, env.model_label);
        board.mark_loop_prompt(&target);
        board.retitle(
            target.session,
            format!("↺ {tag}.{n} · {}", excerpt(goal, 36)),
        );
        out.push(
            AgentCommand::Start {
                attachments: Vec::new(),
                target: target.clone(),
                prompt,
                cwd: (env.cwd_for)(board, target.session),
                defaults: env.defaults.clone(),
            }
            .into(),
        );
        started.push(Active {
            target,
            iteration,
            rev: plan.rev,
            role: Role::Candidate(n),
            branch: Some(branch),
        });
    }
    Some(started)
}

/// Start the judge / reviewer over the latest candidates.
#[allow(clippy::too_many_arguments)]
fn start_judge(
    board: &mut Board,
    swarm: SwarmId,
    tid: u32,
    step: StepId,
    plan: &LoopPlan,
    goal: &str,
    run: &LoopRun,
    prompt: &str,
    options: &[String],
    candidates: &[&Candidate],
    env: &LoopEnv,
    out: &mut Out,
) {
    let iteration = run.iteration;
    let many = run.candidates(tid).len() > 1;
    if plan.judge_with == JudgeWith::Jev {
        // No session: one request, answered through `jev_done`.
        out.push(jev_effect(
            board, swarm, iteration, step, tid, plan, goal, candidates, many, env,
        ));
        if let Some(token) = run_mut(board, swarm).and_then(|r| r.token_mut(tid)) {
            token.verdict = None;
            token.active.clear();
        }
        return;
    }
    let quote = |c: &Candidate| excerpt(&c.reply, 1200).replace('\n', "\n> ");
    let text = if many {
        candidates
            .iter()
            .map(|c| {
                let path = board
                    .session(c.target.session)
                    .and_then(|s| s.worktree)
                    .and_then(|id| board.worktree(id))
                    .map(|wt| wt.path.clone())
                    .unwrap_or_default();
                format!(
                    "Candidate {}: branch `{}` at `{path}`.\nIts final message:\n> {}",
                    c.n,
                    c.branch.clone().unwrap_or_default(),
                    quote(c)
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    } else {
        format!(
            "The implementer's work is in the current directory. Its final message:\n> {}",
            candidates.first().map(|c| quote(c)).unwrap_or_default()
        )
    };
    let winner = if many {
        "WINNER: the number of the best candidate\n"
    } else {
        ""
    };
    let mut prompt = plan
        .fill_results(prompt, &run.results)
        .replace("{{goal}}", goal.trim())
        .replace("{{iteration}}", &iteration.to_string())
        .replace("{{candidates}}", &text)
        .replace("{{winner}}", winner);
    // Named outcomes are added whatever the prompt says, so edited prompts
    // still offer them.
    if !options.is_empty() {
        let names = options
            .iter()
            .map(|o| format!("“{o}”"))
            .collect::<Vec<_>>()
            .join(", ");
        prompt.push_str(&format!(
            "\n\nBesides pass and fail, your verdict can be one of these outcomes: {names}. \
             Use one when it fits better than fail (as the tool's verdict, or `VERDICT: <outcome>`)."
        ));
    }
    // The human's notes count for the verdict too.
    let notes = run.notes_for(iteration);
    if !notes.is_empty() {
        prompt
            .push_str("\n\nNotes from the human watching this loop (weigh them in your verdict):");
        for note in notes {
            prompt.push_str(&format!("\n- {note}"));
        }
        if let Some(r) = run_mut(board, swarm) {
            r.notes_used(iteration);
        }
    }
    // Many candidates: judge from the main worktree (paths are in the
    // prompt). One: review where it worked.
    let placement = if many {
        valid_placement(board, swarm, run.placement_of(tid))
    } else {
        Placement {
            swarm: Some(swarm),
            worktree: candidates
                .first()
                .and_then(|c| board.session(c.target.session))
                .and_then(|s| s.worktree),
        }
    };
    let target = board.create_agent_session(placement, &prompt, env.model_label);
    board.mark_loop_prompt(&target);
    let title = if many { "judge" } else { "review" };
    board.retitle(
        target.session,
        format!("↺ {iteration}.{title} · {}", excerpt(goal, 32)),
    );
    out.push(
        AgentCommand::Start {
            attachments: Vec::new(),
            target: target.clone(),
            prompt,
            cwd: (env.cwd_for)(board, target.session),
            // Judges get the app's `submit_verdict` tool.
            defaults: AgentDefaults {
                verdict_tool: true,
                verdict_outcomes: options.to_vec(),
                ..env.defaults.clone()
            },
        }
        .into(),
    );
    if let Some(run) = run_mut(board, swarm) {
        run.iteration_targets.push(target.clone());
        let token = run.at(tid, step);
        token.verdict = None;
        token.active = vec![Active {
            target,
            iteration,
            rev: plan.rev,
            role: Role::Judge,
            branch: None,
        }];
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

/// What a judge decided: from its `submit_verdict` tool call
/// (`app_tools`), or else its reply's `VERDICT:` / `WINNER:` / `FEEDBACK:`
/// lines. No verdict at all counts as a fail.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub pass: bool,
    pub winner: Option<u8>,
    pub feedback: String,
    /// A verdict other than pass / fail: one of the judge's named outcomes
    /// (matched loosely by the engine; an unknown name counts as a fail).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

pub fn parse_verdict(reply: &str) -> Verdict {
    let mut pass = false;
    let mut outcome = None;
    let mut winner = None;
    let mut feedback = Vec::new();
    let mut in_feedback = false;
    for line in reply.lines() {
        let trimmed = line.trim().trim_start_matches(['*', '#', '-', ' ']);
        let upper = trimmed.to_ascii_uppercase();
        if let Some(rest) = upper.strip_prefix("VERDICT:") {
            let word = rest.trim().trim_matches('*').trim();
            pass = word.starts_with("PASS");
            // Anything but PASS / FAIL may name an outcome (original case).
            outcome = (!pass && !word.starts_with("FAIL") && !word.is_empty()).then(|| {
                trimmed["VERDICT:".len()..]
                    .trim()
                    .trim_matches(['*', '“', '”', '"', '`', '.'])
                    .trim()
                    .to_string()
            });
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
        outcome,
        feedback: if feedback.is_empty() {
            reply.trim().to_string()
        } else {
            feedback
        },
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

/// `base` with a loop plan's model and mode overrides applied.
fn with_plan(plan: &LoopPlan, base: &AgentDefaults) -> AgentDefaults {
    let mut defaults = base.clone();
    if let Some(model) = &plan.model {
        defaults.model = model.clone();
    }
    if let Some(mode) = plan.mode {
        defaults.mode = mode.acp_id().into();
    }
    defaults
}

/// `base` with the loop's overrides, then `step`'s.
fn with_step(plan: &LoopPlan, step: Option<&Step>, base: &AgentDefaults) -> AgentDefaults {
    let mut defaults = with_plan(plan, base);
    if let Some(model) = step.and_then(|s| s.model.as_ref()) {
        defaults.model = model.clone();
    }
    if let Some(mode) = step.and_then(|s| s.mode) {
        defaults.mode = mode.acp_id().into();
    }
    defaults
}

/// The app's mode or model changed: reconfigure every agent session, except
/// that a running loop's own agents keep the loop's (and their step's)
/// overrides.
pub fn reconfigure(board: &Board, base: &AgentDefaults) -> Vec<AgentCommand> {
    board
        .sessions
        .iter()
        .filter(|s| matches!(s.body, crate::model::SessionBody::Agent(_)))
        .map(|s| {
            let looped = s.swarm.and_then(|id| {
                let swarm = board.swarms.iter().find(|w| w.id == id)?;
                let run = swarm.run.as_ref()?;
                run.active()
                    .iter()
                    .any(|a| a.target.session == s.id)
                    .then(|| (&swarm.plan, run.step().and_then(|st| swarm.plan.step(st))))
            });
            AgentCommand::Reconfigure {
                session: s.id,
                defaults: looped
                    .map_or_else(|| base.clone(), |(plan, step)| with_step(plan, step, base)),
            }
        })
        .collect()
}

/// Agent defaults and card label with this loop's model / permission
/// overrides applied, and then `step`'s own.
fn overrides(plan: &LoopPlan, step: Option<&Step>, env: &LoopEnv) -> (AgentDefaults, String) {
    let defaults = with_step(plan, step, env.defaults);
    let model = step.and_then(|s| s.model.as_ref()).or(plan.model.as_ref());
    let label = match model {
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
    withdraw_question(board, swarm);
    if let Some(run) = board.swarm_mut(swarm).and_then(|s| s.run.as_mut()) {
        run.clear_work();
        run.state = RunState::Finished(reason);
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
        attachments: Vec::new(),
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
/// Which part of the loop inspector a field sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldGroup {
    /// What the loop does: its shape, goal, prompts and check.
    Does,
    /// How it runs: model, permissions, approvals and limits (folded away
    /// until you open it).
    Runs,
}

pub struct LoopField {
    pub title: &'static str,
    pub group: FieldGroup,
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
    Check,
    StepTitle(StepId),
    StepPrompt(StepId),
    StepCommand(StepId),
    /// A judge's named outcomes, comma- or line-separated.
    StepOptions(StepId),
    /// A check's named exit codes ("2 = flaky, 3 = needs setup").
    StepCodes(StepId),
    /// A Split's branch names, comma- or line-separated.
    StepLanes(StepId),
}

/// The text a step is mostly about, which the bottom bar edits while the
/// step is selected on an open plan: an agent's, judge's or question's
/// prompt, a check's command, a Split's branches, else its title. No step:
/// the goal.
pub fn main_text_field(step: Option<&Step>) -> TextField {
    match step {
        None => TextField::Goal,
        Some(step) => match &step.work {
            StepWork::Agent { .. } | StepWork::Judge { .. } | StepWork::Human { .. } => {
                TextField::StepPrompt(step.id)
            }
            StepWork::Check { .. } => TextField::StepCommand(step.id),
            StepWork::Split { .. } => TextField::StepLanes(step.id),
            StepWork::Join { .. } | StepWork::Merge => TextField::StepTitle(step.id),
        },
    }
}

impl TextField {
    /// A prompt (shown and typed with `$` variables).
    fn is_prompt(self) -> bool {
        matches!(
            self,
            TextField::Prompt | TextField::JudgePrompt | TextField::StepPrompt(_)
        )
    }

    /// The text as the bottom bar edits it: prompts with `$round`, not
    /// `{{iteration}}` (`change` stores it back).
    pub fn editable(self, swarm: &crate::model::Swarm) -> String {
        let value = self.value(swarm);
        if self.is_prompt() {
            prompt_display(&value).0
        } else {
            value
        }
    }

    pub fn value(self, swarm: &crate::model::Swarm) -> String {
        match self {
            TextField::Goal => swarm.goal.clone(),
            TextField::Prompt => swarm.plan.prompt.clone(),
            TextField::Marker => swarm.plan.marker.clone(),
            TextField::JudgePrompt => swarm.plan.judge_prompt.clone(),
            TextField::Check => swarm.plan.check.clone(),
            TextField::StepTitle(id) => swarm
                .plan
                .step(id)
                .map(|s| s.title.clone())
                .unwrap_or_default(),
            TextField::StepPrompt(id) => match swarm.plan.step(id).map(|s| &s.work) {
                Some(
                    StepWork::Agent { prompt, .. }
                    | StepWork::Judge { prompt, .. }
                    | StepWork::Human { prompt, .. },
                ) => prompt.clone(),
                _ => String::new(),
            },
            TextField::StepCommand(id) => match swarm.plan.step(id).map(|s| &s.work) {
                Some(StepWork::Check { command, .. }) => command.clone(),
                _ => String::new(),
            },
            TextField::StepOptions(id) => match swarm.plan.step(id).map(|s| &s.work) {
                Some(StepWork::Judge { options, .. } | StepWork::Human { options, .. }) => {
                    options.join(", ")
                }
                _ => String::new(),
            },
            TextField::StepLanes(id) => match swarm.plan.step(id).map(|s| &s.work) {
                Some(StepWork::Split { lanes }) => lanes.join(", "),
                _ => String::new(),
            },
            TextField::StepCodes(id) => match swarm.plan.step(id).map(|s| &s.work) {
                Some(StepWork::Check { codes, .. }) => codes
                    .iter()
                    .map(|c| format!("{} = {}", c.code, c.outcome))
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => String::new(),
            },
        }
    }

    pub fn change(self, text: String) -> LoopChange {
        let text = if self.is_prompt() {
            prompt_storage(&text)
        } else {
            text
        };
        match self {
            TextField::Goal => LoopChange::Goal(text),
            TextField::Prompt => LoopChange::Prompt(text),
            TextField::Marker => LoopChange::Marker(text),
            TextField::JudgePrompt => LoopChange::JudgePrompt(text),
            TextField::Check => LoopChange::Check(text),
            TextField::StepTitle(id) => LoopChange::Step(id, StepChange::Title(text)),
            TextField::StepPrompt(id) => LoopChange::Step(id, StepChange::Prompt(text)),
            TextField::StepCommand(id) => LoopChange::Step(id, StepChange::Command(text)),
            TextField::StepCodes(id) => LoopChange::Step(id, StepChange::Codes(parse_codes(&text))),
            TextField::StepLanes(id) => LoopChange::Step(
                id,
                StepChange::Lanes(
                    text.split([',', '\n'])
                        .map(|o| o.trim().to_string())
                        .collect(),
                ),
            ),
            TextField::StepOptions(id) => LoopChange::Step(
                id,
                StepChange::Options(
                    text.split([',', '\n'])
                        .map(|o| o.trim().to_string())
                        .collect(),
                ),
            ),
        }
    }
}

/// "2 = flaky, 3: needs setup" → [(2, "flaky"), (3, "needs setup")].
/// Entries without a number and a name are skipped.
pub fn parse_codes(text: &str) -> Vec<(i32, String)> {
    text.split([',', '\n'])
        .filter_map(|entry| {
            let (code, name) = entry.split_once(['=', ':'])?;
            let code = code.trim().parse().ok()?;
            let name = name.trim();
            (!name.is_empty()).then(|| (code, name.to_string()))
        })
        .collect()
}

pub fn fields() -> Vec<LoopField> {
    use crate::settings::{AGENT_MODELS, AgentMode};
    vec![
        LoopField {
            title: "Template",
            group: FieldGroup::Does,
            description: "The loop's shape. Picking one replaces the steps you have.",
            control: FieldControl::Choice(|s| {
                let custom = s.plan.template == LoopTemplate::Custom;
                let mut options: Vec<(String, LoopChange, bool)> = LoopTemplate::ALL
                    .iter()
                    .map(|t| {
                        // Picking a template regenerates the steps (the
                        // field's description says so, once).
                        let label = t.label().to_string();
                        (label, LoopChange::Template(*t), s.plan.template == *t)
                    })
                    .collect();
                if custom {
                    options.push((
                        "Custom".into(),
                        LoopChange::Template(LoopTemplate::Custom),
                        true,
                    ));
                }
                options
            }),
            applies: always,
        },
        LoopField {
            title: "Parallel candidates",
            group: FieldGroup::Does,
            description: "Attempts per round, each in its own worktree.",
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
            group: FieldGroup::Does,
            description: "What the swarm works toward. Prompts include it where they say $goal.",
            control: FieldControl::Text(TextField::Goal),
            applies: always,
        },
        LoopField {
            title: "Prompt",
            group: FieldGroup::Does,
            description: "Sent each round. $goal becomes the goal, $round this round's number, $limit the most rounds.",
            control: FieldControl::Text(TextField::Prompt),
            applies: |t| t != LoopTemplate::Custom,
        },
        LoopField {
            title: "Each round",
            group: FieldGroup::Runs,
            description: "What a round starts from.",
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
            applies: |t| t != LoopTemplate::BestOfN && t != LoopTemplate::Custom,
        },
        LoopField {
            title: "Model",
            group: FieldGroup::Runs,
            description: "For this loop's agents. Default follows Settings.",
            control: FieldControl::Choice(|s| {
                std::iter::once((
                    "Default".to_string(),
                    LoopChange::Model(None),
                    s.plan.model.is_none(),
                ))
                // The agent's own "default" is what "Default" (Settings) already means.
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
            group: FieldGroup::Runs,
            description: "What agents may do without asking. Default follows Settings.",
            control: FieldControl::Choice(|s| {
                std::iter::once((
                    "Default".to_string(),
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
            title: "Done marker",
            group: FieldGroup::Does,
            description: "The agent ends its reply with this to say it's done; the prompt tells it to.",
            control: FieldControl::Text(TextField::Marker),
            applies: |t| matches!(t, LoopTemplate::Ralph | LoopTemplate::Custom),
        },
        LoopField {
            title: "Check command",
            group: FieldGroup::Does,
            description: "A shell command run after the agents work, like cargo test. Exit 0 passes; leave it empty for no check.",
            control: FieldControl::Text(TextField::Check),
            applies: |t| t != LoopTemplate::Custom,
        },
        LoopField {
            title: "Check approval",
            group: FieldGroup::Runs,
            description: "Commands run only once you approve their exact text.",
            control: FieldControl::Choice(|s| {
                let command = s.plan.check.trim();
                if command.is_empty() {
                    return Vec::new();
                }
                let approved = s.plan.approved.iter().any(|a| a == command);
                vec![(
                    if approved {
                        format!("Approved: {command}")
                    } else {
                        format!("Approve: {command}")
                    },
                    LoopChange::Approve(command.to_string()),
                    approved,
                )]
            }),
            applies: |t| t != LoopTemplate::Custom,
        },
        LoopField {
            title: "Judge with",
            group: FieldGroup::Does,
            description: "An agent session, or Jev: a decision model that answers in one quick request. Which one answers is set in Settings → Loops → Yes/no judge.",
            control: FieldControl::Choice(|s| {
                [("Agent", JudgeWith::Agent), ("Jev", JudgeWith::Jev)]
                    .map(|(label, j)| {
                        (
                            label.to_string(),
                            LoopChange::JudgeWith(j),
                            s.plan.judge_with == j,
                        )
                    })
                    .into_iter()
                    .collect()
            }),
            applies: LoopTemplate::judged,
        },
        LoopField {
            title: "Jev passes at",
            group: FieldGroup::Runs,
            description: "With Jev judging: pass when its probability that the goal is achieved is at least this.",
            control: FieldControl::Choice(|s| {
                [0.5, 0.6, 0.7, 0.8, 0.9]
                    .map(|p: f64| {
                        (
                            format!("{:.0}%", p * 100.),
                            LoopChange::JevPassAt(p),
                            (s.plan.jev_pass_at - p).abs() < 1e-6,
                        )
                    })
                    .into_iter()
                    .collect()
            }),
            applies: LoopTemplate::judged,
        },
        LoopField {
            title: "Judge prompt",
            group: FieldGroup::Does,
            description: "What the judge is asked. It sees the goal, the round and each candidate's work.",
            control: FieldControl::Text(TextField::JudgePrompt),
            applies: LoopTemplate::judged,
        },
        LoopField {
            title: "Max rounds",
            group: FieldGroup::Runs,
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
            group: FieldGroup::Runs,
            description: "Total spend; checked between rounds.",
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
            group: FieldGroup::Runs,
            description: "Interrupts a running round.",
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
            title: "Check timeout",
            group: FieldGroup::Runs,
            description: "A check command running longer is stopped and fails.",
            control: FieldControl::Choice(|s| {
                [Some(1), Some(5), Some(10), Some(30), None]
                    .map(|m| {
                        let label = m.map_or("No limit".to_string(), |m| format!("{m} min"));
                        (
                            label,
                            LoopChange::CheckTimeout(m),
                            s.plan.guards.check_timeout_minutes == m,
                        )
                    })
                    .into_iter()
                    .collect()
            }),
            applies: always,
        },
        LoopField {
            title: "Agents at once",
            group: FieldGroup::Runs,
            description: "Across parallel branches and candidates; a branch waits for room before it starts.",
            control: FieldControl::Choice(|s| {
                [None, Some(1), Some(2), Some(3), Some(4), Some(6)]
                    .map(|n| {
                        let label = n.map_or("No cap".to_string(), |n| n.to_string());
                        (
                            label,
                            LoopChange::MaxAgents(n),
                            s.plan.guards.max_agents == n,
                        )
                    })
                    .into_iter()
                    .collect()
            }),
            applies: always,
        },
        LoopField {
            title: "Stop when stalled",
            group: FieldGroup::Runs,
            description: "Stop when this many rounds in a row end with the same reply.",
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

/// A field of one step, for the planning inspector.
pub struct StepField {
    pub title: &'static str,
    pub group: FieldGroup,
    pub applies: fn(&StepWork) -> bool,
    pub control: StepControl,
}

/// A step's choices: (label, change, selected).
pub type StepChoices = fn(&LoopPlan, &Step) -> Vec<(String, LoopChange, bool)>;

pub enum StepControl {
    Text(fn(StepId) -> TextField),
    /// (label, change, selected) for the given plan and step.
    Choice(StepChoices),
    /// One row per outcome the step can have.
    Exits(fn(&LoopPlan, &Step) -> Vec<ExitRow>),
    /// Read-only groups: a label and the words under it (what a prompt can
    /// use). Words never break across lines.
    Note(fn(&LoopPlan, &Step) -> Vec<NoteGroup>),
}

/// A label and the words listed under it (`StepControl::Note`).
pub type NoteGroup = (String, Vec<String>);

/// Where one of a step's outcomes leads, for the inspector. Each list is
/// (label, change, selected).
pub struct ExitRow {
    /// "When it passes", "When it says “needs tests”".
    pub title: String,
    pub to: Vec<(String, LoopChange, bool)>,
    /// How many times per round it may go there. Empty when a limit
    /// wouldn't apply (to Done, or back to the entry: a new round).
    pub limit: Vec<(String, LoopChange, bool)>,
    /// Where it goes once the limit is used up (empty: no limit set).
    pub then: Vec<(String, LoopChange, bool)>,
    /// Insert a new step on this path.
    pub insert: Vec<(String, LoopChange, bool)>,
}

/// Every step, then Done, as (label, next).
fn destinations(plan: &LoopPlan) -> Vec<(String, Next)> {
    plan.steps
        .iter()
        .map(|s| (s.title.clone(), Next::Step(s.id)))
        .chain(std::iter::once(("Done".to_string(), Next::Finish)))
        .collect()
}

/// Limits offered for an exit.
const EXIT_LIMITS: [Option<u32>; 5] = [None, Some(1), Some(2), Some(3), Some(5)];

fn exit_rows(plan: &LoopPlan, step: &Step) -> Vec<ExitRow> {
    let change = |c: StepChange| LoopChange::Step(step.id, c);
    step.outcomes()
        .into_iter()
        .map(|outcome| {
            let exit = step.exit(&outcome);
            let to = exit.map(|e| e.to);
            let to_list = destinations(plan)
                .into_iter()
                .map(|(label, next)| {
                    let c = change(StepChange::Exit(outcome.clone(), next));
                    (label, c, to == Some(next))
                })
                .collect();
            let limited = matches!(to, Some(Next::Step(id)) if plan.entry() != Some(id));
            let max = exit.and_then(|e| e.max);
            let limit = if limited {
                EXIT_LIMITS
                    .iter()
                    .map(|n| {
                        let label = n.map_or("Any number".to_string(), |n| format!("{n}×"));
                        (
                            label,
                            change(StepChange::Max(outcome.clone(), *n)),
                            max == *n,
                        )
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let fallback = exit.and_then(Exit::fallback);
            let then = if limited && max.is_some() {
                destinations(plan)
                    .into_iter()
                    .filter(|(_, next)| Some(*next) != to)
                    .map(|(label, next)| {
                        let c = change(StepChange::Then(outcome.clone(), next));
                        (label, c, fallback == Some(next))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let insert = NewStep::ALL
                .iter()
                .map(|kind| {
                    (
                        format!("+ {}", kind.label()),
                        LoopChange::InsertStep {
                            from: step.id,
                            outcome: outcome.clone(),
                            kind: *kind,
                        },
                        false,
                    )
                })
                .collect();
            ExitRow {
                // The words its port and edge use ("Approved", "Changes
                // requested"), so the three places agree.
                title: match (&step.work, &outcome) {
                    (StepWork::Split { .. }, Outcome::Named(lane)) => format!("Branch “{lane}”"),
                    (_, Outcome::Named(_)) => format!("When it {}", outcome.verb()),
                    (work, outcome) => {
                        let (pass, fail) = outcome_words(work, plan.fans_out());
                        match (outcome, pass) {
                            (Outcome::Pass, "") => "Then".to_string(),
                            (Outcome::Pass, pass) => capitalize(pass),
                            _ => capitalize(fail),
                        }
                    }
                },
                to: to_list,
                limit,
                then,
                insert,
            }
        })
        .collect()
}

/// One group per step whose results `step`'s prompt can use.
fn result_lines(plan: &LoopPlan, step: &Step) -> Vec<NoteGroup> {
    let groups = plan
        .result_variables(step.id)
        .into_iter()
        .map(|(title, vars, earlier)| {
            let when = if earlier { "" } else { " (last round's)" };
            let vars = vars.iter().map(|v| prompt_display(v).0).collect();
            (format!("{title}{when}"), vars)
        })
        .collect::<Vec<_>>();
    if groups.is_empty() {
        vec![("None yet: no other step runs.".into(), Vec::new())]
    } else {
        groups
    }
}

/// A model id's label ("opus" → "Opus"), else the id.
fn model_label(id: &str) -> String {
    crate::settings::AGENT_MODELS
        .iter()
        .find(|(_, m)| *m == id)
        .map_or_else(|| id.to_string(), |(label, _)| label.to_string())
}

/// Every editable part of a step, defined once.
pub fn step_fields() -> Vec<StepField> {
    let agent = |w: &StepWork| matches!(w, StepWork::Agent { .. });
    vec![
        StepField {
            title: "Title",
            group: FieldGroup::Does,
            applies: |_| true,
            control: StepControl::Text(TextField::StepTitle),
        },
        StepField {
            title: "Prompt",
            group: FieldGroup::Does,
            applies: |w| matches!(w, StepWork::Agent { .. } | StepWork::Judge { .. }),
            control: StepControl::Text(TextField::StepPrompt),
        },
        StepField {
            title: "Question",
            group: FieldGroup::Does,
            applies: |w| matches!(w, StepWork::Human { .. }),
            control: StepControl::Text(TextField::StepPrompt),
        },
        StepField {
            title: "Results it can use",
            group: FieldGroup::Does,
            applies: |w| {
                matches!(
                    w,
                    StepWork::Agent { .. } | StepWork::Judge { .. } | StepWork::Human { .. }
                )
            },
            control: StepControl::Note(result_lines),
        },
        StepField {
            title: "Command",
            group: FieldGroup::Does,
            applies: |w| matches!(w, StepWork::Check { .. }),
            control: StepControl::Text(TextField::StepCommand),
        },
        StepField {
            title: "Approval",
            group: FieldGroup::Does,
            applies: |w| matches!(w, StepWork::Check { command, .. } if !command.trim().is_empty()),
            control: StepControl::Choice(|plan, step| match &step.work {
                StepWork::Check { command, .. } => {
                    let approved = plan.approved.contains(command);
                    vec![(
                        if approved {
                            "Approved".into()
                        } else {
                            "Approve this command".into()
                        },
                        LoopChange::Approve(command.clone()),
                        approved,
                    )]
                }
                _ => Vec::new(),
            }),
        },
        StepField {
            title: "Agents",
            group: FieldGroup::Does,
            applies: agent,
            control: StepControl::Choice(|_, step| match step.work {
                StepWork::Agent { workers, .. } => [1u8, 2, 3, 4, 5]
                    .map(|n| {
                        let label = if n == 1 {
                            "1".into()
                        } else {
                            format!("{n} in parallel")
                        };
                        (
                            label,
                            LoopChange::Step(step.id, StepChange::Workers(n)),
                            workers == n,
                        )
                    })
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            }),
        },
        StepField {
            title: "Each round",
            group: FieldGroup::Runs,
            applies: |w| matches!(w, StepWork::Agent { workers: 1, .. }),
            control: StepControl::Choice(|_, step| match step.work {
                StepWork::Agent { carry, .. } => Carry::ALL
                    .iter()
                    .map(|c| {
                        (
                            c.label().to_string(),
                            LoopChange::Step(step.id, StepChange::Carry(*c)),
                            carry == *c,
                        )
                    })
                    .collect(),
                _ => Vec::new(),
            }),
        },
        StepField {
            title: "Passes when",
            group: FieldGroup::Does,
            applies: agent,
            control: StepControl::Choice(|_, step| match step.work {
                StepWork::Agent { decides, .. } => vec![
                    (
                        "Always".into(),
                        LoopChange::Step(step.id, StepChange::Decides(false)),
                        !decides,
                    ),
                    (
                        // The marker itself is the loop's "Done marker" field.
                        "When it says it's done".into(),
                        LoopChange::Step(step.id, StepChange::Decides(true)),
                        decides,
                    ),
                ],
                _ => Vec::new(),
            }),
        },
        StepField {
            title: "Other outcomes",
            group: FieldGroup::Does,
            applies: |w| matches!(w, StepWork::Judge { .. } | StepWork::Human { .. }),
            control: StepControl::Text(TextField::StepOptions),
        },
        StepField {
            title: "Model",
            group: FieldGroup::Runs,
            applies: |w| matches!(w, StepWork::Agent { .. } | StepWork::Judge { .. }),
            control: StepControl::Choice(|plan, step| {
                let loops = match &plan.model {
                    Some(m) => format!("Loop setting ({})", model_label(m)),
                    None => "Loop setting".into(),
                };
                std::iter::once((
                    loops,
                    LoopChange::Step(step.id, StepChange::Model(None)),
                    step.model.is_none(),
                ))
                .chain(
                    crate::settings::AGENT_MODELS
                        .iter()
                        .filter(|(_, id)| *id != "default")
                        .map(|(label, id)| {
                            (
                                label.to_string(),
                                LoopChange::Step(step.id, StepChange::Model(Some(id.to_string()))),
                                step.model.as_deref() == Some(*id),
                            )
                        }),
                )
                .collect()
            }),
        },
        StepField {
            title: "Permissions",
            group: FieldGroup::Runs,
            applies: |w| matches!(w, StepWork::Agent { .. } | StepWork::Judge { .. }),
            control: StepControl::Choice(|plan, step| {
                let loops = match plan.mode {
                    Some(m) => format!("Loop setting ({})", m.label()),
                    None => "Loop setting".into(),
                };
                std::iter::once((
                    loops,
                    LoopChange::Step(step.id, StepChange::Mode(None)),
                    step.mode.is_none(),
                ))
                .chain(crate::settings::AgentMode::ALL.iter().map(|m| {
                    (
                        m.label().to_string(),
                        LoopChange::Step(step.id, StepChange::Mode(Some(*m))),
                        step.mode == Some(*m),
                    )
                }))
                .collect()
            }),
        },
        StepField {
            title: "Timeout",
            group: FieldGroup::Runs,
            applies: |w| matches!(w, StepWork::Check { .. }),
            control: StepControl::Choice(|plan, step| {
                let loops = match plan.guards.check_timeout_minutes {
                    Some(m) => format!("Loop setting ({m} min)"),
                    None => "Loop setting (none)".into(),
                };
                std::iter::once((
                    loops,
                    LoopChange::Step(step.id, StepChange::Timeout(None)),
                    step.timeout.is_none(),
                ))
                .chain([1, 5, 10, 30, 0].map(|m| {
                    (
                        if m == 0 {
                            "No limit".to_string()
                        } else {
                            format!("{m} min")
                        },
                        LoopChange::Step(step.id, StepChange::Timeout(Some(m))),
                        step.timeout == Some(m),
                    )
                }))
                .collect()
            }),
        },
        StepField {
            title: "Branches",
            group: FieldGroup::Does,
            applies: |w| matches!(w, StepWork::Split { .. }),
            control: StepControl::Text(TextField::StepLanes),
        },
        StepField {
            title: "Goes on when",
            group: FieldGroup::Does,
            applies: |w| matches!(w, StepWork::Join { .. }),
            control: StepControl::Choice(|_, step| match step.work {
                StepWork::Join { wait } => JoinWait::ALL
                    .iter()
                    .map(|w| {
                        (
                            w.label().to_string(),
                            LoopChange::Step(step.id, StepChange::Wait(*w)),
                            wait == *w,
                        )
                    })
                    .collect(),
                _ => Vec::new(),
            }),
        },
        StepField {
            title: "Exit codes with outcomes",
            group: FieldGroup::Does,
            applies: |w| matches!(w, StepWork::Check { .. }),
            control: StepControl::Text(TextField::StepCodes),
        },
        StepField {
            title: "Where it goes",
            group: FieldGroup::Does,
            applies: |_| true,
            control: StepControl::Exits(exit_rows),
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
    Check,
    Human,
    Merge,
    Split,
    Join,
    Done,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanStep {
    pub id: u8,
    pub kind: StepKind,
    pub title: String,
    /// Short lines under the title (wrapped by layout).
    pub detail: Vec<String>,
    /// One port per outcome, to drag onto the step it should lead to.
    pub ports: Vec<PlanPort>,
    /// What's wrong with this step (badge on its card).
    pub problems: Vec<String>,
}

/// An outcome's port on a plan step's card.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanPort {
    pub outcome: Outcome,
    /// The outcome as its edge names it ("approved", "fails", "then" for
    /// an agent that always goes on), a named outcome or a branch.
    pub label: String,
    /// Where it leads now (`None`: nowhere yet).
    pub to: Option<Next>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanEdge {
    pub from: u8,
    pub to: u8,
    pub label: String,
    /// Loops back (drawn as an arc under or over the rows).
    pub back: bool,
    /// Set by layout: a loop-back routed over the top row, because a step
    /// sits under one of its ends.
    pub over: bool,
    /// Set by layout: its usual curve (or label) would touch a card, so it
    /// runs through the gaps between columns and rows instead.
    pub routed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanGraph {
    pub steps: Vec<PlanStep>,
    pub edges: Vec<PlanEdge>,
}

impl Guards {
    /// The limits in plain words, a short line each (the Goal card shows
    /// them): "Up to 5 rounds · $5 · 60 min", "Stops on 2 identical replies".
    pub fn lines(&self) -> Vec<String> {
        let mut first = vec![format!(
            "Up to {} {}",
            self.max_iterations,
            if self.max_iterations == 1 {
                "round"
            } else {
                "rounds"
            }
        )];
        if let Some(b) = self.budget_usd {
            first.push(format!("${b:.0}"));
        }
        if let Some(m) = self.max_minutes {
            first.push(format!("{m} min"));
        }
        let mut lines = vec![first.join(" · ")];
        if self.stall_after >= 2 {
            lines.push(format!("Stops on {} identical replies", self.stall_after));
        }
        lines
    }
}

impl LoopPlan {
    /// Exits that point back up the graph (to a step still on the walk from
    /// the entry, the entry itself included): drawn as loop-backs. Walks pass
    /// exits first, so the main path reads left to right. An exit into the
    /// entry is always one (it starts a new round), even from a step cut
    /// off mid-edit, so the entry stays first in the diagram.
    fn back_edges(&self) -> std::collections::HashSet<(StepId, Next)> {
        use std::collections::HashSet;
        fn walk(
            plan: &LoopPlan,
            id: StepId,
            on_path: &mut Vec<StepId>,
            done: &mut HashSet<StepId>,
            back: &mut HashSet<(StepId, Next)>,
        ) {
            on_path.push(id);
            if let Some(step) = plan.step(id) {
                for next in step.takeable() {
                    let Next::Step(to) = next else {
                        continue;
                    };
                    if on_path.contains(&to) || plan.entry() == Some(to) {
                        back.insert((id, Next::Step(to)));
                    } else if !done.contains(&to) && plan.step(to).is_some() {
                        walk(plan, to, on_path, done, back);
                    }
                }
            }
            on_path.pop();
            done.insert(id);
        }
        let mut back = HashSet::new();
        let mut done = HashSet::new();
        // The entry first; then steps nothing reaches, in list order.
        for step in &self.steps {
            if !done.contains(&step.id) {
                walk(self, step.id, &mut Vec::new(), &mut done, &mut back);
            }
        }
        back
    }

    /// The plan as a diagram: Goal, its steps, Done.
    pub fn graph(&self, goal: &str) -> PlanGraph {
        const START: u8 = 0;
        const DONE: u8 = u8::MAX;
        // The step's own model and permissions, else the loop's.
        let model_mode = |step: &Step| {
            let model = step
                .model
                .as_deref()
                .or(self.model.as_deref())
                .unwrap_or("default model");
            let mode = step
                .mode
                .or(self.mode)
                .map_or("default permissions", |m| m.label());
            format!("{model} · {mode}")
        };
        let first_line = |prompt: &str| -> String {
            let rendered = self.render_with(prompt, goal, 1, None);
            rendered
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && *l != goal.trim())
                // Two lines of an agent card, quotes and "…" included.
                .map_or(String::new(), |l| excerpt(l, 80))
        };
        let fans_out = self.fans_out();
        let problems = self.step_problems();
        let mut steps = vec![PlanStep {
            id: START,
            kind: StepKind::Start,
            title: "Goal".into(),
            // The goal, and the limits on rounds once (each edge back to
            // the entry used to repeat them).
            detail: vec![if goal.trim().is_empty() {
                "Not set yet".into()
            } else {
                goal.trim().into()
            }]
            .into_iter()
            .chain(self.guards.lines())
            .collect(),
            ports: Vec::new(),
            problems: Vec::new(),
        }];
        // Steps inside a parallel branch (their candidates branch from it).
        let in_branch: std::collections::BTreeSet<StepId> = self
            .steps
            .iter()
            .filter(|s| matches!(s.work, StepWork::Split { .. }))
            .flat_map(|s| s.takeable().collect::<Vec<_>>())
            .flat_map(|start| self.branch_region(start).0)
            .collect();
        let mut done_detail = Vec::new();
        for step in &self.steps {
            let (kind, detail) = match &step.work {
                StepWork::Agent {
                    prompt,
                    workers,
                    carry,
                    decides,
                } => {
                    if *decides {
                        done_detail.push("The agent says it's done".into());
                    }
                    let detail = if *workers > 1 {
                        vec![
                            "In parallel, each in its own worktree".into(),
                            if in_branch.contains(&step.id) {
                                "Each from its branch's work".into()
                            } else {
                                "Round 2+ branch from the winner".into()
                            },
                            model_mode(step),
                        ]
                    } else {
                        vec![
                            carry.label().into(),
                            model_mode(step),
                            format!("“{}”", first_line(prompt)),
                        ]
                    };
                    (StepKind::Agent, detail)
                }
                StepWork::Judge { .. } => (
                    StepKind::Judge,
                    if fans_out {
                        vec![
                            "Compares the candidates' work".into(),
                            "Picks a winner".into(),
                        ]
                    } else {
                        vec![
                            "Reads the diff, runs the tests".into(),
                            "Approves or requests changes".into(),
                        ]
                    }
                    .into_iter()
                    // Only when it differs from the loop's, to keep it short.
                    .chain((step.model.is_some() || step.mode.is_some()).then(|| model_mode(step)))
                    .collect(),
                ),
                StepWork::Human { prompt, .. } => (
                    StepKind::Human,
                    vec![
                        "Waits for you on the latest work".into(),
                        format!("“{}”", first_line(prompt)),
                    ],
                ),
                StepWork::Split { lanes } => (
                    StepKind::Split,
                    vec![
                        format!("{} branches at once", lanes.len()),
                        "Each in its own worktree".into(),
                    ],
                ),
                StepWork::Join { wait } => (
                    StepKind::Join,
                    vec![
                        format!("Goes on when: {}", wait.label().to_lowercase()),
                        "Merges them into one worktree".into(),
                    ],
                ),
                StepWork::Merge => (
                    StepKind::Merge,
                    vec![
                        if fans_out {
                            "Merges the winner's branch".into()
                        } else {
                            "Merges the work's branch".into()
                        },
                        "Into the checkout the run started from".into(),
                    ],
                ),
                StepWork::Check { command, codes } => (
                    StepKind::Check,
                    vec![
                        format!("$ {command}"),
                        if self.approved.contains(command) {
                            "Approved to run".into()
                        } else {
                            "Asks for approval before it first runs".into()
                        },
                    ]
                    .into_iter()
                    .chain((!codes.is_empty()).then(|| {
                        codes
                            .iter()
                            .map(|c| format!("exit {} = {}", c.code, c.outcome))
                            .collect::<Vec<_>>()
                            .join(" · ")
                    }))
                    .collect(),
                ),
            };
            steps.push(PlanStep {
                id: step.id.0,
                kind,
                title: step.title.clone(),
                detail,
                // The same words the edges carry, so a port and the line
                // leaving it say the same thing.
                ports: step
                    .outcomes()
                    .into_iter()
                    .map(|outcome| PlanPort {
                        label: {
                            let (pass, fail) = outcome_words(&step.work, fans_out);
                            match &outcome {
                                Outcome::Pass if pass.is_empty() => "then".into(),
                                Outcome::Pass => pass.into(),
                                Outcome::Fail => fail.into(),
                                Outcome::Named(n) => n.clone(),
                            }
                        },
                        to: step.next(&outcome),
                        outcome,
                    })
                    .collect(),
                problems: problems
                    .iter()
                    .filter(|(id, _)| *id == step.id)
                    .map(|(_, p)| p.clone())
                    .collect(),
            });
        }
        if done_detail.is_empty() {
            done_detail.push(if fans_out {
                "Winner's branch has the result".into()
            } else {
                "Every step passed".into()
            });
        }
        steps.push(PlanStep {
            id: DONE,
            kind: StepKind::Done,
            title: "Done".into(),
            detail: done_detail,
            ports: Vec::new(),
            problems: Vec::new(),
        });

        let target = |next: Next| match next {
            Next::Step(id) => id.0,
            Next::Finish => DONE,
        };
        let back = self.back_edges();
        let mut edges = Vec::new();
        if let Some(first) = self.steps.first() {
            edges.push(PlanEdge {
                from: START,
                to: first.id.0,
                label: String::new(),
                back: false,
                over: false,
                routed: false,
            });
        }
        for step in &self.steps {
            let (pass, fail) = outcome_words(&step.work, fans_out);
            // One edge per destination; outcomes that share one share it.
            let mut drawn: Vec<(Next, Vec<String>)> = Vec::new();
            let mut add =
                |next: Next, label: String| match drawn.iter_mut().find(|(n, _)| *n == next) {
                    Some((_, labels)) => {
                        if !label.is_empty() && !labels.contains(&label) {
                            labels.push(label);
                        }
                    }
                    None => drawn.push((
                        next,
                        vec![label].into_iter().filter(|l| !l.is_empty()).collect(),
                    )),
                };
            // Only outcomes the step can have (a non-deciding agent always
            // passes: no fail edge to draw).
            for outcome in step.outcomes() {
                let Some(exit) = step.exit(&outcome) else {
                    continue;
                };
                let name = match &outcome {
                    Outcome::Pass => pass.to_string(),
                    Outcome::Fail => fail.to_string(),
                    Outcome::Named(name) => name.clone(),
                };
                let failing = outcome != Outcome::Pass;
                // A failure that stops the run says so on the card: an edge
                // to Done from far back would run through every step after.
                if failing && exit.to == Next::Finish && exit.max.is_none() {
                    if let Some(card) = steps.iter_mut().find(|s| s.id == step.id.0) {
                        card.detail
                            .push(format!("{}: stops the run", capitalize(&name)));
                    }
                    continue;
                }
                let label = |next: Next| -> String {
                    // Back to the entry starts a new round, which the guards bound.
                    let new_round = matches!(next, Next::Step(id) if self.entry() == Some(id));
                    match next {
                        Next::Finish if failing => format!("{name}: stop"),
                        _ if new_round && failing => format!("{name} ↺ new round"),
                        _ => name.clone(),
                    }
                };
                // A capped exit: "≤3" on it, and its fallback as an edge of
                // its own (stopping is said in the label, not drawn to Done).
                match (exit.max, exit.fallback()) {
                    (Some(max), Some(Next::Finish)) => {
                        let end = if failing { "stop" } else { "done" };
                        add(exit.to, format!("{} ≤{max}, then {end}", label(exit.to)));
                    }
                    (Some(max), Some(then)) if then != exit.to => {
                        add(exit.to, format!("{} ≤{max}", label(exit.to)));
                        add(then, format!("{name} again"));
                    }
                    _ => add(exit.to, label(exit.to)),
                }
            }
            for (next, labels) in drawn {
                edges.push(PlanEdge {
                    from: step.id.0,
                    to: target(next),
                    label: labels.join(" / "),
                    back: back.contains(&(step.id, next)),
                    over: false,
                    routed: false,
                });
            }
        }
        PlanGraph { steps, edges }
    }
}

/// A prompt as people read it: each `{{variable}}` shown by name
/// ("$goal", "$round"), with the byte ranges of those names for
/// highlighting. Unknown `{{…}}` stay as written.
/// A prompt variable as people see and type it (`$round`) for the name
/// it's stored under (`{{iteration}}`). The one table both ways.
const PROMPT_VARS: &[(&str, &str)] = &[
    ("goal", "goal"),
    ("iteration", "round"),
    ("max_iterations", "limit"),
    ("marker", "marker"),
    ("previous", "feedback"),
    ("candidates", "candidates"),
    ("winner", "winner"),
];

/// `{{name.field}}`'s parts, when it's a step's result reference.
fn result_ref(inner: &str) -> Option<(&str, &str)> {
    let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
    let (name, field) = inner.split_once('.')?;
    (word(name) && word(field) && name.starts_with(|c: char| c.is_alphabetic() || c == '_'))
        .then_some((name, field))
}

/// A prompt as people read and edit it: `{{iteration}}` is `$round`,
/// `{{spec.reply}}` is `$spec.reply` (with where each variable is, to mark
/// them). `prompt_storage` turns it back.
pub fn prompt_display(text: &str) -> (String, Vec<std::ops::Range<usize>>) {
    // One word each, after a `$` (a word character to gpui's wrapper, so
    // "$limit" never breaks across lines; brackets like ‹› would).
    let name = |var: &str| -> Option<String> {
        PROMPT_VARS
            .iter()
            .find(|(stored, _)| *stored == var)
            .map(|(_, shown)| shown.to_string())
            .or_else(|| result_ref(var).map(|(n, f)| format!("{n}.{f}")))
    };
    let mut out = String::new();
    let mut ranges = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        let Some(close) = rest[open..].find("}}").map(|i| open + i) else {
            break;
        };
        out.push_str(&rest[..open]);
        match name(rest[open + 2..close].trim()) {
            Some(label) => {
                let start = out.len();
                // A word right after it ("{{winner}}FEEDBACK") would read as
                // part of the name: `${winner}` then.
                let joined = rest[close + 2..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
                if joined {
                    out.push_str(&format!("${{{label}}}"));
                } else {
                    out.push_str(&format!("${label}"));
                }
                ranges.push(start..out.len());
            }
            None => out.push_str(&rest[open..close + 2]),
        }
        rest = &rest[close + 2..];
    }
    out.push_str(rest);
    (out, ranges)
}

/// A prompt as typed (`$round`, `$spec.reply`) in the form it's stored and
/// sent (`{{iteration}}`, `{{spec.reply}}`). Only known variable names and
/// `$name.field` result references change, so "$HOME" or "$5" stay as
/// written; `{{…}}` typed directly still works.
pub fn prompt_storage(text: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        // `${name}` (a word follows it directly).
        if let Some(inner) = after
            .strip_prefix('{')
            .and_then(|b| b.find('}').map(|end| &b[..end]))
        {
            let stored = PROMPT_VARS
                .iter()
                .find(|(_, shown)| *shown == inner)
                .map(|(stored, _)| stored.to_string())
                .or_else(|| result_ref(inner).map(|_| inner.to_string()));
            if let Some(stored) = stored {
                out.push_str(&format!("{{{{{stored}}}}}"));
                rest = &after[inner.len() + 2..];
                continue;
            }
        }
        let first: String = after.chars().take_while(|c| word(*c)).collect();
        // `$name.field`: a step's result.
        let dotted = after[first.len()..]
            .strip_prefix('.')
            .map(|tail| tail.chars().take_while(|c| word(*c)).collect::<String>())
            .filter(|field| !field.is_empty());
        let reference = dotted
            .as_ref()
            .and_then(|field| result_ref(&format!("{first}.{field}")).map(|_| field.clone()));
        if let Some(field) = reference {
            out.push_str(&format!("{{{{{first}.{field}}}}}"));
            rest = &after[first.len() + 1 + field.len()..];
        } else if let Some((stored, _)) = PROMPT_VARS.iter().find(|(_, shown)| *shown == first) {
            out.push_str(&format!("{{{{{stored}}}}}"));
            rest = &after[first.len()..];
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// What a step's pass and fail are called on its edges and ports
/// ("approved" / "changes requested"); empty where an outcome has no name of
/// its own (an agent that always passes).
pub(crate) fn outcome_words(work: &StepWork, fans_out: bool) -> (&'static str, &'static str) {
    match work {
        StepWork::Agent { decides: true, .. } => ("done", "not done"),
        StepWork::Agent { .. } => ("", ""),
        StepWork::Check { .. } => ("passes", "fails"),
        StepWork::Judge { .. } if fans_out => ("pass", "fail: feedback"),
        StepWork::Judge { .. } => ("approved", "changes requested"),
        StepWork::Human { .. } => ("you approve", "you send it back"),
        StepWork::Merge => ("merged", "didn't merge"),
        StepWork::Join { .. } => ("joined", "a branch failed"),
        StepWork::Split { .. } => ("", ""),
    }
}

/// "fails" → "Fails" (labels as a line of their own).
pub(crate) fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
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
    // A run stopped before any round finished keeps everything.
    if !matches!(run.state, RunState::Finished(_)) || run.cleaned || run.history.is_empty() {
        return None;
    }
    let keep = run
        .history
        .iter()
        .rev()
        .find_map(|r| r.winner_branch.clone());
    let mut seen = std::collections::HashSet::new();
    let made_by_loop = |w: &&crate::model::Worktree| {
        w.path.contains("/.claude/worktrees/") && w.branch.starts_with("overhead/")
    };
    // Where its sessions worked, and every worktree it made (a Join's or a
    // branch's may have had no sessions of their own).
    let ids: Vec<crate::model::WorktreeId> = run
        .history
        .iter()
        .flat_map(|r| r.targets.iter().chain(std::iter::once(&r.target)))
        .filter_map(|t| board.session(t.session)?.worktree)
        .chain(run.made.iter().copied())
        .filter(|id| seen.insert(*id))
        .collect();
    let found: Vec<&crate::model::Worktree> = ids
        .into_iter()
        .filter_map(|id| board.worktree(id))
        .filter(made_by_loop)
        .collect();
    // Branches go only when a judge picked a winner; with none, the latest
    // Join's branch (the joined work) is still the result to point at.
    let worktrees: Vec<(String, String, bool)> = found
        .iter()
        .map(|w| {
            let delete_branch = keep.is_some() && keep.as_deref() != Some(w.branch.as_str());
            (w.path.clone(), w.branch.clone(), delete_branch)
        })
        .collect();
    let keep = keep.or_else(|| {
        let joined = run.head_branch.as_ref()?;
        found
            .iter()
            .any(|w| &w.branch == joined)
            .then(|| joined.clone())
    });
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
        .is_some_and(|r| r.active().iter().any(|a| a.rev < swarm.plan.rev))
}

/// After loading from disk: the agents (and checks) of a running iteration
/// are gone. Pause the run and retry that iteration from its first step on
/// Resume. Plans saved before steps existed get theirs. Returns the sessions
/// whose turns were cut off: the loop starts new ones, so they don't wait
/// for you.
pub fn settle_after_load(plan: &mut LoopPlan, run: Option<&mut LoopRun>) -> Vec<Target> {
    plan.normalize();
    let Some(run) = run else {
        return Vec::new();
    };
    let dropped: Vec<Target> = if matches!(run.state, RunState::Finished(_)) {
        Vec::new()
    } else {
        run.active().into_iter().map(|a| a.target.clone()).collect()
    };
    run.migrate();
    if run.state == RunState::Running {
        run.state = RunState::Paused;
    }
    let finished = matches!(run.state, RunState::Finished(_));
    // Parallel branches keep their worktrees (and what they committed):
    // each branch that was mid-step starts that step again on Resume;
    // branches waiting at their Join or for approval stay as they were.
    if run.tokens.len() > 1 || run.tokens.iter().any(|t| t.lane.is_some()) {
        if !finished {
            for t in &mut run.tokens {
                let busy = !t.active.is_empty()
                    || !t.checks.is_empty()
                    || t.asking.is_some()
                    || t.merging
                    || t.queued;
                if busy {
                    t.clear_work();
                    t.resume = true;
                }
            }
        }
        return dropped;
    }
    // A question or a merge in flight: Resume starts that step again (the
    // card lost its question; a merge that went through merges no more).
    if (run.asking().is_some() || run.merging()) && !finished {
        run.clear_work();
        run.resume_step = true;
        return dropped;
    }
    let mid_iteration =
        !run.active().is_empty() || !run.checks().is_empty() || run.awaiting_approval().is_some();
    if mid_iteration && !matches!(run.state, RunState::Finished(_)) {
        run.clear_work();
        run.iteration = run.iteration.saturating_sub(1);
        let tid = run.token().map_or(0, |t| t.id);
        if let Some(entry) = plan.entry() {
            run.at(tid, entry);
        }
        run.pending_iteration = true;
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_are_edited_with_dollar_names_and_stored_as_before() {
        // Every built-in prompt survives the round trip unchanged.
        for stored in [
            DEFAULT_PROMPT,
            DEFAULT_WORKER_PROMPT,
            DEFAULT_JUDGE_PROMPT,
            DEFAULT_HUMAN_PROMPT,
            "Build this spec:\n{{spec.reply}}\nThe last review said: {{review.feedback}}",
        ] {
            let shown = prompt_display(stored).0;
            assert!(!shown.contains("{{goal}}"), "{shown}");
            assert_eq!(prompt_storage(&shown), stored);
        }
        assert_eq!(
            prompt_display("Round {{iteration}} of {{max_iterations}}: {{spec.reply}}").0,
            "Round $round of $limit: $spec.reply"
        );
        assert_eq!(
            prompt_storage("Round $round of $limit, see $spec.reply. Goal: $goal."),
            "Round {{iteration}} of {{max_iterations}}, see {{spec.reply}}. Goal: {{goal}}."
        );
        // A word straight after a variable: braced so it reads back.
        assert_eq!(prompt_display("{{winner}}FEEDBACK").0, "${winner}FEEDBACK");
        assert_eq!(prompt_storage("${winner}FEEDBACK"), "{{winner}}FEEDBACK");
        // Not variables: left as typed.

        for plain in [
            "echo $HOME",
            "${HOME}",
            "costs $5",
            "$1.50 each",
            "a $ sign",
            "$",
            "{{goal}} still works",
        ] {
            assert_eq!(prompt_storage(plain), plain);
        }
        // The bar edits the shown form and stores the old one.
        let mut board = crate::model::Board::default();
        let id = board.create_swarm("s");
        let swarm = board.swarms.iter_mut().find(|s| s.id == id).unwrap();
        swarm.plan.prompt = "{{goal}} (round {{iteration}})".into();
        assert_eq!(TextField::Prompt.editable(swarm), "$goal (round $round)");
        assert!(matches!(
            TextField::Prompt.change("$goal, round $round".into()),
            LoopChange::Prompt(p) if p == "{{goal}}, round {{iteration}}"
        ));
        // Other fields are left alone.
        assert!(
            matches!(TextField::Goal.change("$round".into()), LoopChange::Goal(g) if g == "$round")
        );
    }
    use crate::backend::{AgentBackend, MockBackend};

    #[test]
    fn excerpts_cut_at_a_word() {
        let text = "This is round 1 of at most 5 in a loop working toward that goal. Work done in earlier rounds is in the repository.";
        let cut = excerpt(text, 100);
        assert!(cut.ends_with("is in…") || cut.ends_with("in the…"), "{cut}");
        assert!(!cut.contains(" t…"), "{cut}");
        // A single long word still gets cut (nowhere else to cut it).
        assert_eq!(excerpt(&"x".repeat(20), 10), format!("{}…", "x".repeat(10)));
    }

    #[test]
    fn prompts_show_their_variables_by_name() {
        let (text, ranges) =
            prompt_display("{{goal}}\n\nRound {{iteration}} of {{max_iterations}}. {{odd}}");
        assert_eq!(text, "$goal\n\nRound $round of $limit. {{odd}}");
        let named: Vec<&str> = ranges.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(named, ["$goal", "$round", "$limit"]);
        // An unclosed one is left alone.
        assert_eq!(prompt_display("a {{goal").0, "a {{goal");
    }

    #[test]
    fn ports_and_edges_name_an_outcome_the_same_way() {
        let mut plan = LoopPlan::default();
        plan.apply(&LoopChange::Template(LoopTemplate::ImplementReview));
        let g = plan.graph("goal");
        for step in g.steps.iter().filter(|s| !s.ports.is_empty()) {
            for port in &step.ports {
                assert!(
                    !["pass", "fail"].contains(&port.label.as_str())
                        || step.kind == StepKind::Judge && plan.fans_out(),
                    "{}: port still says {}",
                    step.title,
                    port.label
                );
                // Its edge (if any) starts with the same words.
                if let Some(Next::Step(to)) = port.to
                    && let Some(edge) = g.edges.iter().find(|e| e.from == step.id && e.to == to.0)
                    && !edge.label.is_empty()
                {
                    assert!(
                        edge.label.starts_with(&port.label),
                        "{} vs {}",
                        port.label,
                        edge.label
                    );
                }
            }
        }
        // The Done card says it plainly; the marker stays in its own field.
        let done = g.steps.iter().find(|s| s.kind == StepKind::Done).unwrap();
        assert!(
            !done.detail.iter().any(|d| d.contains("<promise>")),
            "{:?}",
            done.detail
        );
    }

    /// The agent commands among the engine's effects.
    fn agent_cmds(effects: Vec<LoopEffect>) -> Vec<AgentCommand> {
        effects
            .into_iter()
            .filter_map(|e| match e {
                LoopEffect::Agent(c) => Some(c),
                LoopEffect::RunCheck { .. } | LoopEffect::Jev { .. } | LoopEffect::Merge { .. } => {
                    None
                }
            })
            .collect()
    }

    fn env(now: u64) -> (AgentDefaults, impl Fn(&Board, SessionId) -> PathBuf) {
        let _ = now;
        (
            AgentDefaults {
                mode: "default".into(),
                model: "default".into(),
                verdict_tool: false,
                verdict_outcomes: Vec::new(),
                board_tools: false,
                hide_agent_tool: false,
                costs_are_estimates: false,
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
            .active()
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
    fn a_recipe_sets_up_the_plan_it_describes() {
        let (mut board, swarm) = board_with_swarm();
        let recipe = Recipe {
            done: DoneWhen::Check,
            attempts: 3,
            effort: Effort::Medium,
        };
        for change in recipe.changes() {
            board.update_loop(swarm, &change);
        }
        let plan = &board.swarm(swarm).unwrap().plan;
        assert_eq!(plan.template, LoopTemplate::BestOfN);
        assert_eq!(plan.workers, 3);
        assert_eq!(plan.guards.max_iterations, 5);
        assert_eq!(
            plan.guards.budget_usd,
            Some(15.0),
            "budget scales with attempts"
        );
        assert_eq!(plan.guards.max_minutes, Some(60));
        assert!(recipe.summary().starts_with("Best-of-N, 3 attempts"));
        assert!(recipe.advice().contains("check command"));

        let solo = Recipe {
            done: DoneWhen::AgentSays,
            attempts: 1,
            effort: Effort::Small,
        };
        assert_eq!(solo.template(), LoopTemplate::Ralph);
        assert!(
            !solo
                .changes()
                .iter()
                .any(|c| matches!(c, LoopChange::Workers(_)))
        );
    }

    #[test]
    fn a_settings_change_reconfigures_agents_but_loops_keep_their_overrides() {
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan.mode = Some(crate::settings::AgentMode::Plan);
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let looped = active(&board, swarm).unwrap().session;
        let plain = board
            .create_agent_session(Placement::default(), "hi", "claude")
            .session;

        let auto = AgentDefaults {
            mode: "auto".into(),
            ..defaults.clone()
        };
        let modes: Vec<_> = reconfigure(&board, &auto)
            .into_iter()
            .map(|c| match c {
                AgentCommand::Reconfigure { session, defaults } => (session, defaults.mode),
                other => panic!("expected reconfigure, got {other:?}"),
            })
            .collect();
        assert!(modes.contains(&(plain, "auto".to_string())));
        assert!(modes.contains(&(looped, "plan".to_string())));
    }

    /// A note added while the loop runs reaches the next round's agent
    /// prompt and nothing restarts; a one-round note is gone the round
    /// after, an every-round one stays.
    #[test]
    fn notes_reach_the_next_rounds_prompt_without_a_restart() {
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
        let first = active(&board, swarm).unwrap();
        assert!(add_note(
            &mut board,
            swarm,
            "stop touching the tests",
            false
        ));
        assert!(add_note(&mut board, swarm, "the API is frozen", true));
        assert!(!add_note(&mut board, swarm, "  ", true));
        // Nothing restarts: the running agent keeps going.
        assert!(agent_cmds(tick(&mut board, &e)).is_empty());
        assert_eq!(active(&board, swarm), Some(first.clone()));

        let prompt_of = |cmds: Vec<AgentCommand>| match &cmds[..] {
            [AgentCommand::Start { prompt, .. }] => prompt.clone(),
            other => panic!("expected a start, got {other:?}"),
        };
        reply(&mut board, &first, "Round one done.");
        let second = prompt_of(agent_cmds(tick(&mut board, &e)));
        assert!(second.contains("Notes from the human watching this loop:"));
        assert!(second.contains("- stop touching the tests"));
        assert!(second.contains("- the API is frozen"));

        let next = active(&board, swarm).unwrap();
        reply(&mut board, &next, "Round two done.");
        let third = prompt_of(agent_cmds(tick(&mut board, &e)));
        assert!(!third.contains("stop touching the tests"));
        assert!(third.contains("- the API is frozen"));
        let notes = &board.swarm(swarm).unwrap().run.as_ref().unwrap().notes;
        assert_eq!(notes.len(), 1);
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

        let cmds = agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        assert!(
            matches!(&cmds[..], [AgentCommand::Start { prompt, .. }] if prompt.contains("round 1 of at most 5"))
        );
        let first = active(&board, swarm).unwrap();
        // Nothing happens while the agent works.
        assert!(agent_cmds(tick(&mut board, &e)).is_empty());

        reply(&mut board, &first, "Fixed two of three failures.");
        let cmds = agent_cmds(tick(&mut board, &e));
        let second = active(&board, swarm).unwrap();
        assert_ne!(first.session, second.session, "fresh carry = new session");
        match &cmds[..] {
            [AgentCommand::Start { prompt, .. }] => {
                assert!(prompt.contains("round 2"));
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
        assert!(agent_cmds(tick(&mut board, &e)).is_empty());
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        for i in 0..2 {
            let t = active(&board, swarm).unwrap();
            reply(&mut board, &t, &format!("progress {i}"));
            agent_cmds(tick(&mut board, &e));
        }
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::MaxIterations)
        );

        // Same reply twice in a row = stalled.
        let (mut board, swarm) = board_with_swarm();
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        for _ in 0..2 {
            let t = active(&board, swarm).unwrap();
            reply(&mut board, &t, "I can't reproduce the failure.");
            agent_cmds(tick(&mut board, &e));
        }
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Stalled)
        );

        // Time limit, mid-iteration: interrupts the agent.
        let (mut board, swarm) = board_with_swarm();
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let late = LoopEnv { now: 61 * 60, ..e };
        let cmds = agent_cmds(tick(&mut board, &late));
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let t = active(&board, swarm).unwrap();
        board.apply(AgentUpdate::Usage {
            target: t.clone(),
            usage: crate::model::Usage {
                cost_usd: Some(1.25),
                ..Default::default()
            },
        });
        reply(&mut board, &t, "halfway");
        agent_cmds(tick(&mut board, &e));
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let first = active(&board, swarm).unwrap();
        reply(&mut board, &first, "step one");
        let cmds = agent_cmds(tick(&mut board, &e));
        assert!(matches!(&cmds[..], [AgentCommand::Send { target, .. }] if *target == first));

        let (mut board, swarm) = board_with_swarm();
        board
            .swarm_mut(swarm)
            .unwrap()
            .plan
            .apply(&LoopChange::Carry(Carry::ForkPrevious));
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let first = active(&board, swarm).unwrap();
        reply(&mut board, &first, "step one");
        let cmds = agent_cmds(tick(&mut board, &e));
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        agent_cmds(control(&mut board, swarm, LoopControl::Pause, &e).unwrap());
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "partial");
        assert!(
            agent_cmds(tick(&mut board, &e)).is_empty(),
            "paused: no new iteration"
        );
        assert_eq!(active(&board, swarm), None);
        let cmds = agent_cmds(control(&mut board, swarm, LoopControl::Resume, &e).unwrap());
        assert!(
            matches!(&cmds[..], [AgentCommand::Start { prompt, .. }] if prompt.contains("round 2"))
        );

        let cmds = agent_cmds(control(&mut board, swarm, LoopControl::Stop, &e).unwrap());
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        assert!(!edits_pending(board.swarm(swarm).unwrap()));
        board.update_loop(swarm, &LoopChange::Model(Some("opus".into())));
        assert!(edits_pending(board.swarm(swarm).unwrap()));
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "next");
        let cmds = agent_cmds(tick(&mut board, &e));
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
        assert_eq!(g.steps[0].detail[0], "Ship it");
        // The limits on rounds show once, on the goal, not on every edge
        // back to the entry.
        assert_eq!(g.steps[0].detail[1], "Up to 10 rounds · $5 · 60 min");
        assert_eq!(g.steps[0].detail[2], "Stops on 2 identical replies");
        assert!(g.steps[1].detail[0].contains("Fork"));
        let back = g.edges.iter().find(|e| e.back).unwrap();
        assert_eq!((back.from, back.to), (1, 1));
        assert!(back.label.ends_with("↺ new round"), "{}", back.label);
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        assert_eq!(cleanup_plan(&board, swarm), None, "still running");
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        for a in run.active() {
            reply(&mut board, &a.target, "done");
        }
        agent_cmds(tick(&mut board, &e));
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
        agent_cmds(tick(&mut board, &e));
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        assert_eq!(merge_plan(&board, swarm, false), None, "running");
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        for a in run.active() {
            reply(&mut board, &a.target, "done");
        }
        agent_cmds(tick(&mut board, &e));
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
        agent_cmds(tick(&mut board, &e));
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
    fn a_jev_judge_is_one_request_and_its_verdict_picks_the_winner() {
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::BestOfN));
        board.update_loop(swarm, &LoopChange::JudgeWith(JudgeWith::Jev));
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        for (i, a) in run.active().iter().enumerate() {
            reply(&mut board, &a.target, &format!("attempt {}", i + 1));
        }
        let sessions = board.sessions.len();
        let effects = tick(&mut board, &e);
        // No judge session: one Jev request with every candidate.
        assert_eq!(board.sessions.len(), sessions);
        let (iteration, step, n) = effects
            .iter()
            .find_map(|e| match e {
                LoopEffect::Jev {
                    iteration,
                    step,
                    candidates,
                    goal,
                    ..
                } => {
                    assert!(goal.contains("Make the tests pass"));
                    assert_eq!(candidates[1].0.final_message, "attempt 2");
                    Some((*iteration, *step, candidates.len()))
                }
                _ => None,
            })
            .expect("a Jev request");
        assert_eq!(n, 3);
        // Waiting on Jev; if that request is lost (a quit), it's rebuilt.
        assert_eq!(jev_waiting(&board), vec![(swarm, iteration, step, 0)]);
        match resume_jev(&board, swarm, 0, &e) {
            Some(LoopEffect::Jev {
                iteration: i,
                step: st,
                candidates,
                pass_at,
                ..
            }) => {
                assert_eq!((i, st, candidates.len()), (iteration, step, 3));
                assert_eq!(pass_at, crate::jev::PASS_AT);
            }
            other => panic!("{other:?}"),
        }
        // Stale answers are ignored.
        assert!(
            jev_done(
                &mut board,
                swarm,
                iteration + 1,
                step,
                0,
                Err("x".into()),
                &e
            )
            .is_empty()
        );
        let verdict = Verdict {
            outcome: None,
            pass: true,
            winner: Some(2),
            feedback: "Jev judged it achieved".into(),
        };
        jev_done(&mut board, swarm, iteration, step, 0, Ok(verdict), &e);
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        assert_eq!(run.history[0].winner, Some(2));
        assert!(jev_waiting(&board).is_empty(), "answered");
        assert!(run.history[0].passed);
        assert_eq!(run.state, RunState::Finished(FinishReason::Completed));
    }

    #[test]
    fn a_jev_judge_that_cannot_answer_stops_the_run_with_why() {
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::ImplementReview));
        board.update_loop(swarm, &LoopChange::JudgeWith(JudgeWith::Jev));
        let (defaults, cwd) = env(0);
        let make = |_: &str, _: Option<&str>| Err("no worktrees".to_string());
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &make,
        };
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        reply(&mut board, &run.active()[0].target, "implemented");
        let effects = tick(&mut board, &e);
        let (iteration, step) = effects
            .iter()
            .find_map(|e| match e {
                LoopEffect::Jev {
                    iteration,
                    step,
                    candidates,
                    ..
                } => {
                    assert_eq!(candidates.len(), 1);
                    assert_eq!(candidates[0].0.n, 0);
                    Some((*iteration, *step))
                }
                _ => None,
            })
            .expect("a Jev request");
        jev_done(
            &mut board,
            swarm,
            iteration,
            step,
            0,
            Err("No Jev API key".into()),
            &e,
        );
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        assert!(
            matches!(&run.state, RunState::Finished(FinishReason::Error(m)) if m.contains("No Jev API key")),
            "{:?}",
            run.state
        );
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        for a in run.active() {
            reply(&mut board, &a.target, "same");
        }
        agent_cmds(tick(&mut board, &e));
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
        agent_cmds(tick(&mut board, &e));
        agent_cmds(control(&mut board, swarm, LoopControl::Stop, &e).unwrap());
        // Round 1 had a judged record (winner = first candidate by default).
        let plan = cleanup_plan(&board, swarm).unwrap();
        assert!(plan.keep.is_some());
        // A run stopped before any judgment keeps everything.
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::BestOfN));
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        agent_cmds(control(&mut board, swarm, LoopControl::Stop, &e).unwrap());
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
        // A note added before the run starts goes to its candidates and judge.
        assert!(add_note(&mut board, swarm, "keep the public API", true));

        let cmds = agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        assert_eq!(cmds.len(), 3);
        assert!(cmds.iter().all(
            |c| matches!(c, AgentCommand::Start { prompt, .. } if prompt.contains("candidate") && prompt.contains("- keep the public API"))
        ));
        assert!(board.swarm(swarm).unwrap().loop_notes.is_empty());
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
            .active()
            .iter()
            .map(|a| board.session(a.target.session).unwrap().worktree)
            .collect();
        assert_eq!(worktrees.len(), 3);
        assert!(worktrees.windows(2).all(|w| w[0] != w[1]));

        // Nothing happens until every candidate is done.
        let targets: Vec<Target> = run.active().iter().map(|a| a.target.clone()).collect();
        reply(&mut board, &targets[0], "one");
        reply(&mut board, &targets[1], "two");
        assert!(agent_cmds(tick(&mut board, &e)).is_empty());
        reply(&mut board, &targets[2], "three");
        let cmds = agent_cmds(tick(&mut board, &e));
        let judge_prompt = match &cmds[..] {
            [AgentCommand::Start { prompt, .. }] => prompt.clone(),
            other => panic!("expected the judge, got {other:?}"),
        };
        assert!(judge_prompt.contains("Candidate 2: branch `overhead/loop-1-2`"));
        assert!(judge_prompt.contains("> two"));
        assert!(judge_prompt.contains("WINNER:"));
        assert!(
            judge_prompt.contains("weigh them in your verdict):\n- keep the public API"),
            "{judge_prompt}"
        );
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
        let cmds = agent_cmds(tick(&mut board, &e));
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

        for a in run.active().to_vec() {
            reply(&mut board, &a.target, "done");
        }
        agent_cmds(tick(&mut board, &e));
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
        agent_cmds(tick(&mut board, &e));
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
    fn a_judges_tool_verdict_wins_over_its_text() {
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::ImplementReview));
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let implementer = active(&board, swarm).unwrap();
        reply(&mut board, &implementer, "Implemented.");
        let cmds = agent_cmds(tick(&mut board, &e));
        // Only the judge is offered the tool.
        let review = match &cmds[..] {
            [
                AgentCommand::Start {
                    target, defaults, ..
                },
            ] => {
                assert!(defaults.verdict_tool);
                target.clone()
            }
            other => panic!("expected the reviewer, got {other:?}"),
        };
        // A verdict from someone else's branch is ignored.
        assert!(!board.apply(AgentUpdate::Verdict {
            target: implementer.clone(),
            verdict: Verdict {
                outcome: None,
                pass: false,
                winner: None,
                feedback: "x".into()
            },
        }));
        assert!(board.apply(AgentUpdate::Verdict {
            target: review.clone(),
            verdict: Verdict {
                outcome: None,
                pass: true,
                winner: None,
                feedback: "lgtm".into()
            },
        }));
        // The reply says nothing parseable (it'd be a fail); the tool passed.
        reply(&mut board, &review, "Submitted my verdict.");
        agent_cmds(tick(&mut board, &e));
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
        assert!(
            board
                .swarm(swarm)
                .unwrap()
                .run
                .as_ref()
                .unwrap()
                .token()
                .is_none_or(|t| t.verdict.is_none())
        );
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let implementer = active(&board, swarm).unwrap();
        reply(&mut board, &implementer, "Implemented the parser.");
        let cmds = agent_cmds(tick(&mut board, &e));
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
        let cmds = agent_cmds(tick(&mut board, &e));
        // Same conversation: the feedback goes back to the implementer.
        assert!(
            matches!(&cmds[..], [AgentCommand::Send { target, text, .. }] if *target == implementer && text.contains("handle empty input"))
        );
        reply(&mut board, &implementer, "Handled it.");
        agent_cmds(tick(&mut board, &e));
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
        agent_cmds(tick(&mut board, &e));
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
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
        let mut run: LoopRun = toml::from_str(toml).unwrap();
        run.migrate();
        assert_eq!(run.active().len(), 1);
        assert_eq!(run.active()[0].role, Role::Worker);
    }

    #[test]
    fn runs_saved_before_tokens_move_their_cursor_into_one() {
        let toml = r#"
            state = "Paused"
            iteration = 2
            started_at = 0
            history = []
            step = 2
            awaiting_approval = "make test"
            [placement]
        "#;
        let mut run: LoopRun = toml::from_str(toml).unwrap();
        let mut plan = LoopPlan::default();
        settle_after_load(&mut plan, Some(&mut run));
        assert_eq!(run.tokens.len(), 1);
        // It was waiting on an approval mid-iteration: retried from the entry.
        assert_eq!(run.step(), plan.entry());
        assert_eq!(run.awaiting_approval(), None);
        assert!(run.pending_iteration);
        // Saved again, the old keys are gone.
        let saved = toml::to_string(&run).unwrap();
        assert!(!saved.contains("awaiting_approval"), "{saved}");
        assert!(saved.contains("[[tokens]]"), "{saved}");
    }

    #[test]
    fn plans_saved_with_on_pass_and_on_fail_get_exits() {
        let toml = r#"
            template = "Custom"
            [[steps]]
            id = 1
            title = "Work"
            on_pass = { Step = 2 }
            on_fail = { Step = 1 }
            work = { Agent = { prompt = "{{goal}}", workers = 1, carry = "Fresh", decides = true } }
            [[steps]]
            id = 2
            title = "Check"
            on_pass = "Finish"
            on_fail = { Step = 1 }
            work = { Check = { command = "make test" } }
        "#;
        let mut plan: LoopPlan = toml::from_str(toml).unwrap();
        settle_after_load(&mut plan, None);
        assert_eq!(plan.template, LoopTemplate::Custom);
        assert_eq!(
            plan.steps[0].next(&Outcome::Pass),
            Some(Next::Step(StepId(2)))
        );
        assert_eq!(
            plan.steps[0].next(&Outcome::Fail),
            Some(Next::Step(StepId(1)))
        );
        assert_eq!(plan.steps[1].next(&Outcome::Pass), Some(Next::Finish));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let saved = toml::to_string(&plan).unwrap();
        assert!(!saved.contains("on_pass"), "{saved}");
    }

    fn checks_of(effects: &[LoopEffect]) -> Vec<(u32, StepId, usize, String)> {
        effects
            .iter()
            .filter_map(|e| match e {
                LoopEffect::RunCheck {
                    iteration,
                    step,
                    key,
                    command,
                    ..
                } => Some((*iteration, *step, *key, command.clone())),
                LoopEffect::Agent(_) | LoopEffect::Jev { .. } | LoopEffect::Merge { .. } => None,
            })
            .collect()
    }

    #[test]
    fn check_timeouts_are_configurable_and_default_for_old_plans() {
        // Saved before the setting existed: gets the default.
        let guards: Guards = toml::from_str("max_iterations = 3").unwrap();
        assert_eq!(guards.check_timeout_minutes, Some(10));
        let mut plan = LoopPlan::default();
        plan.apply(&LoopChange::CheckTimeout(None));
        assert_eq!(plan.guards.check_timeout_minutes, None);
        plan.apply(&LoopChange::CheckTimeout(Some(30)));
        assert_eq!(plan.guards.check_timeout_minutes, Some(30));
    }

    #[test]
    fn check_steps_wait_for_approval_then_gate_the_loop() {
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Check("cargo test".into()));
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
        reply(&mut board, &t, "Done. <promise>DONE</promise>");
        // The agent says done; the check hasn't been approved: nothing runs.
        assert!(tick(&mut board, &e).is_empty());
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        assert_eq!(run.awaiting_approval(), Some("cargo test"));
        // Approving runs it.
        let effects = control(&mut board, swarm, LoopControl::Approve, &e).unwrap();
        let checks = checks_of(&effects);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].3, "cargo test");
        // With the plan's timeout (default 10 minutes).
        assert!(effects.iter().any(|e| matches!(
            e,
            LoopEffect::RunCheck { timeout: Some(t), .. } if *t == std::time::Duration::from_secs(600)
        )));
        assert!(
            board
                .swarm(swarm)
                .unwrap()
                .plan
                .approved
                .contains(&"cargo test".to_string())
        );
        // It fails: back to the agent, with the output as feedback.
        let (it, step, key, _) = checks[0].clone();
        let effects = check_done(
            &mut board,
            CheckReport {
                token: 0,
                swarm,
                iteration: it,
                step,
                key,
                ok: false,
                code: None,
                output: "2 tests failed".into(),
            },
            &e,
        );
        match &agent_cmds(effects)[..] {
            [AgentCommand::Start { prompt, .. }] => {
                assert!(prompt.contains("round 2"));
                assert!(prompt.contains("2 tests failed"));
            }
            other => panic!("expected iteration 2, got {other:?}"),
        }
        // Approved commands run straight away next time; passing finishes.
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "Fixed. <promise>DONE</promise>");
        let effects = tick(&mut board, &e);
        let checks = checks_of(&effects);
        assert_eq!(checks.len(), 1, "no second approval for the same text");
        let (it, step, key, _) = checks[0].clone();
        // A stale report (wrong iteration) is ignored.
        assert!(
            check_done(
                &mut board,
                CheckReport {
                    token: 0,
                    swarm,
                    iteration: it - 1,
                    step,
                    key,
                    ok: true,
                    code: None,
                    output: String::new()
                },
                &e
            )
            .is_empty()
        );
        check_done(
            &mut board,
            CheckReport {
                token: 0,
                swarm,
                iteration: it,
                step,
                key,
                ok: true,
                code: None,
                output: "ok".into(),
            },
            &e,
        );
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );

        // Editing the command needs a fresh approval.
        board.update_loop(swarm, &LoopChange::Check("cargo test --all".into()));
        let plan = &board.swarm(swarm).unwrap().plan;
        assert!(!plan.approved.contains(&"cargo test --all".to_string()));
    }

    #[test]
    fn checks_filter_candidates_before_the_judge() {
        let (mut board, swarm) = board_with_swarm();
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::BestOfN));
        board.update_loop(swarm, &LoopChange::Workers(3));
        board.update_loop(swarm, &LoopChange::Check("make test".into()));
        board.update_loop(swarm, &LoopChange::Approve("make test".into()));
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        for (i, a) in run.active().iter().enumerate() {
            reply(&mut board, &a.target, &format!("candidate {} done", i + 1));
        }
        let effects = tick(&mut board, &e);
        let checks = checks_of(&effects);
        assert_eq!(checks.len(), 3, "one check per candidate");
        // Candidate 2 fails its check; the judge only sees 1 and 3.
        let mut judge_prompt = None;
        for (it, step, key, _) in checks {
            let effects = check_done(
                &mut board,
                CheckReport {
                    token: 0,
                    swarm,
                    iteration: it,
                    step,
                    key,
                    ok: key != 1,
                    code: None,
                    output: "out".into(),
                },
                &e,
            );
            if let [AgentCommand::Start { prompt, .. }] = &agent_cmds(effects)[..] {
                judge_prompt = Some(prompt.clone());
            }
        }
        let judge_prompt = judge_prompt.expect("the judge starts once all checks are in");
        assert!(judge_prompt.contains("Candidate 1:") && judge_prompt.contains("Candidate 3:"));
        assert!(!judge_prompt.contains("Candidate 2:"));

        // Next round: every candidate fails the check -> no judge, round 3.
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
            "VERDICT: FAIL\nWINNER: 3\nFEEDBACK: faster",
        );
        tick(&mut board, &e);
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        assert_eq!(run.iteration, 2);
        for a in run.active() {
            reply(&mut board, &a.target, "tried");
        }
        let checks = checks_of(&tick(&mut board, &e));
        let mut next = Vec::new();
        for (it, step, key, _) in checks {
            next = check_done(
                &mut board,
                CheckReport {
                    token: 0,
                    swarm,
                    iteration: it,
                    step,
                    key,
                    ok: false,
                    code: None,
                    output: "broke the build".into(),
                },
                &e,
            );
        }
        let starts = agent_cmds(next);
        assert_eq!(starts.len(), 3, "straight back to the candidates");
        assert!(starts.iter().all(|c| matches!(c, AgentCommand::Start { prompt, .. } if prompt.contains("broke the build"))));
        assert_eq!(
            board.swarm(swarm).unwrap().run.as_ref().unwrap().iteration,
            3
        );
    }

    #[test]
    fn the_diagram_follows_the_steps() {
        let mut plan = LoopPlan::default();
        plan.apply(&LoopChange::Template(LoopTemplate::ImplementReview));
        plan.apply(&LoopChange::Check("cargo test".into()));
        let g = plan.graph("Ship it");
        let kinds: Vec<StepKind> = g.steps.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                StepKind::Start,
                StepKind::Agent,
                StepKind::Check,
                StepKind::Judge,
                StepKind::Done
            ]
        );
        assert!(g.steps[2].detail[0].contains("$ cargo test"));
        // Two ways back to the implementer: the check failing, the review failing.
        let backs: Vec<&PlanEdge> = g.edges.iter().filter(|e| e.back).collect();
        assert_eq!(backs.len(), 2);
        assert!(backs.iter().all(|e| e.to == 1));
    }

    #[test]
    fn plans_saved_before_steps_get_them_on_load() {
        let toml = r#"
            rev = 4
            template = "BestOfN"
            workers = 2
        "#;
        let mut plan: LoopPlan = toml::from_str(toml).unwrap();
        // `serde(default)` fills fields from `Default`, which has Ralph's steps;
        // settling regenerates them from the saved template.
        settle_after_load(&mut plan, None);
        assert_eq!(plan.steps.len(), 2);
        assert!(matches!(
            plan.steps[0].work,
            StepWork::Agent { workers: 2, .. }
        ));
        assert!(matches!(plan.steps[1].work, StepWork::Judge { .. }));
    }

    #[test]
    fn editing_steps_makes_a_custom_plan_that_stays() {
        let mut plan = LoopPlan::default();
        let agent = plan.steps[0].id;
        plan.apply(&LoopChange::AddStep {
            after: agent,
            kind: NewStep::Check,
        });
        assert_eq!(plan.template, LoopTemplate::Custom);
        assert_eq!(plan.steps.len(), 2);
        let check = plan.steps[1].id;
        // Inserted on the pass path; fails go back to the agent.
        assert_eq!(
            plan.steps[0].next(&Outcome::Pass).unwrap(),
            Next::Step(check)
        );
        assert_eq!(plan.steps[1].next(&Outcome::Pass).unwrap(), Next::Finish);
        assert_eq!(
            plan.steps[1].next(&Outcome::Fail).unwrap(),
            Next::Step(agent)
        );
        assert_eq!(plan.problems(), vec!["“Check” has no command.".to_string()]);
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Command("make test".into()),
        ));
        assert!(plan.problems().is_empty());
        // Plan-level edits no longer regenerate a custom plan's steps.
        plan.apply(&LoopChange::MaxIterations(9));
        assert_eq!(plan.steps.len(), 2);

        // Removing the check reconnects the agent to where the check led.
        plan.apply(&LoopChange::RemoveStep(check));
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].next(&Outcome::Pass).unwrap(), Next::Finish);
        // The last step can't be removed.
        plan.apply(&LoopChange::RemoveStep(agent));
        assert_eq!(plan.steps.len(), 1);
        // Picking a template regenerates.
        plan.apply(&LoopChange::Template(LoopTemplate::BestOfN));
        assert_eq!(plan.steps.len(), 2);
    }

    #[test]
    fn problems_block_starting() {
        let mut plan = LoopPlan::default();
        let agent = plan.steps[0].id;
        // A judge first has nothing to judge; a loop that never finishes.
        plan.apply(&LoopChange::AddStep {
            after: agent,
            kind: NewStep::Judge,
        });
        let judge = plan.steps[1].id;
        plan.apply(&LoopChange::Step(
            judge,
            StepChange::Exit(Outcome::Pass, Next::Step(agent)),
        ));
        let problems = plan.problems();
        assert!(
            problems.iter().any(|p| p.contains("never reaches Done")),
            "{problems:?}"
        );

        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let err = control(&mut board, swarm, LoopControl::Start, &e).unwrap_err();
        assert!(err.contains("never reaches Done"));
    }

    #[test]
    fn custom_graphs_run_steps_in_order() {
        // Implement, then a docs agent, in one iteration.
        let mut plan = LoopPlan::default();
        let first = plan.steps[0].id;
        plan.apply(&LoopChange::Step(first, StepChange::Decides(false)));
        plan.apply(&LoopChange::Step(
            first,
            StepChange::Exit(Outcome::Pass, Next::Finish),
        ));
        plan.apply(&LoopChange::AddStep {
            after: first,
            kind: NewStep::Agent,
        });
        let docs = plan.steps[1].id;
        plan.apply(&LoopChange::Step(docs, StepChange::Title("Docs".into())));
        plan.apply(&LoopChange::Step(
            docs,
            StepChange::Prompt("Document {{goal}}".into()),
        ));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());

        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "implemented");
        let cmds = agent_cmds(tick(&mut board, &e));
        assert!(
            matches!(&cmds[..], [AgentCommand::Start { prompt, .. }] if prompt == "Document Make the tests pass")
        );
        assert_eq!(
            board.swarm(swarm).unwrap().run.as_ref().unwrap().iteration,
            1,
            "same iteration"
        );
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "documented");
        tick(&mut board, &e);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
    }

    /// Implement → Check; a failing check goes to a Fix agent that goes back
    /// to the Check. Fix comes after Check in the list, but only going back to
    /// the entry starts a new round.
    fn fix_loop_plan() -> LoopPlan {
        let mut plan = LoopPlan::default();
        let implement = plan.steps[0].id;
        plan.apply(&LoopChange::Step(implement, StepChange::Decides(false)));
        plan.apply(&LoopChange::AddStep {
            after: implement,
            kind: NewStep::Check,
        });
        let check = plan.steps[1].id;
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Command("make test".into()),
        ));
        plan.apply(&LoopChange::Approve("make test".into()));
        plan.apply(&LoopChange::AddStep {
            after: check,
            kind: NewStep::Agent,
        });
        let fix = plan.steps[2].id;
        plan.apply(&LoopChange::Step(fix, StepChange::Title("Fix".into())));
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Exit(Outcome::Pass, Next::Finish),
        ));
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Exit(Outcome::Fail, Next::Step(fix)),
        ));
        plan.apply(&LoopChange::Step(
            fix,
            StepChange::Exit(Outcome::Pass, Next::Step(check)),
        ));
        plan
    }

    #[test]
    fn only_going_back_to_the_entry_starts_a_new_round() {
        let plan = fix_loop_plan();
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let check = plan.steps[1].id;
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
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
        reply(&mut board, &t, "implemented");
        assert_eq!(checks_of(&tick(&mut board, &e)).len(), 1);
        let report = |ok| CheckReport {
            token: 0,
            swarm,
            iteration: 1,
            step: check,
            key: 0,
            ok,
            code: None,
            output: "1 failed".into(),
        };
        // The check fails: the Fix agent starts, still in round 1, with the
        // failure as `{{previous}}`.
        let cmds = agent_cmds(check_done(&mut board, report(false), &e));
        assert!(
            matches!(&cmds[..], [AgentCommand::Start { prompt, .. }] if prompt.contains("1 failed")),
            "{cmds:?}"
        );
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!((run.iteration, run.history.len()), (1, 0));
        // Fix passes back into the check, which now passes: done in one round.
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "fixed");
        assert_eq!(checks_of(&tick(&mut board, &e)).len(), 1);
        check_done(&mut board, report(true), &e);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!((run.iteration, run.history.len()), (1, 1));
    }

    #[test]
    fn graph_problems_name_the_step() {
        // An in-round cycle needs no extra guard: steps are capped per round.
        let mut plan = fix_loop_plan();
        plan.apply(&LoopChange::Budget(None));
        plan.apply(&LoopChange::TimeLimit(None));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        // A step nothing leads to is allowed (it just never runs).
        let (check, fix) = (plan.steps[1].id, plan.steps[2].id);
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Exit(Outcome::Fail, Next::Finish),
        ));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        // An outcome with no exit (a hand-edited file).
        plan.steps[1].exits.retain(|e| e.outcome != Outcome::Fail);
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Exit(Outcome::Pass, Next::Step(fix)),
        ));
        assert!(
            plan.problems()
                .contains(&"“Check” has nowhere to go when it fails.".to_string()),
            "{:?}",
            plan.problems()
        );
        // A judge can't be where the loop starts, even with an agent after.
        let mut plan = LoopPlan::default();
        let agent = plan.steps[0].id;
        plan.apply(&LoopChange::AddStep {
            after: agent,
            kind: NewStep::Judge,
        });
        let judge = plan.steps[1].id;
        plan.steps.swap(0, 1);
        plan.apply(&LoopChange::Step(
            judge,
            StepChange::Exit(Outcome::Pass, Next::Step(agent)),
        ));
        plan.apply(&LoopChange::Step(
            agent,
            StepChange::Exit(Outcome::Pass, Next::Finish),
        ));
        assert!(
            plan.problems()
                .contains(&"“Judge” has no agent step before it to judge.".to_string()),
            "{:?}",
            plan.problems()
        );
    }

    /// The fix loop, started, with the implementer done and the first check
    /// failed: the Fix agent is working.
    fn fix_loop_at_fix(plan: LoopPlan, e: &LoopEnv) -> (Board, SwarmId, StepId) {
        let check = plan.steps[1].id;
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        control(&mut board, swarm, LoopControl::Start, e).unwrap();
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "implemented");
        tick(&mut board, e);
        (board, swarm, check)
    }

    fn failed_check(swarm: SwarmId, check: StepId) -> CheckReport {
        CheckReport {
            token: 0,
            swarm,
            iteration: 1,
            step: check,
            key: 0,
            ok: false,
            code: None,
            output: "1 failed".into(),
        }
    }

    /// Run the fix loop until it stops (or 40 steps), failing every check.
    /// Returns how many times Fix ran.
    fn fail_every_check(board: &mut Board, swarm: SwarmId, e: &LoopEnv) -> u32 {
        let mut fixes = 0;
        for _ in 0..40 {
            let Some(run) = board.swarm(swarm).and_then(|s| s.run.as_ref()) else {
                break;
            };
            let (iteration, step) = (run.iteration, run.step().unwrap());
            if run.checks().is_empty() {
                // An agent is working (Fix, or the implementer in a new round).
                let Some(t) = active(board, swarm) else {
                    break;
                };
                if board.swarm(swarm).unwrap().plan.step(step).unwrap().title == "Fix" {
                    fixes += 1;
                }
                reply(board, &t, "done");
                tick(board, e);
                continue;
            }
            check_done(
                board,
                CheckReport {
                    token: 0,
                    iteration,
                    ..failed_check(swarm, step)
                },
                e,
            );
        }
        fixes
    }

    #[test]
    fn a_capped_retry_stops_when_its_tries_are_used_up() {
        let mut plan = fix_loop_plan();
        let check = plan.steps[1].id;
        plan.apply(&LoopChange::MaxIterations(10));
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Max(Outcome::Fail, Some(2)),
        ));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let (mut board, swarm, _) = fix_loop_at_fix(plan, &e);
        // The first fail already started Fix (1 of 2).
        assert_eq!(fail_every_check(&mut board, swarm, &e), 2);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Error(
                "“Check” still fails after 2 retries".into()
            ))
        );
    }

    #[test]
    fn a_capped_retry_can_go_elsewhere_and_its_count_resets_each_round() {
        let mut plan = fix_loop_plan();
        let (implement, check) = (plan.steps[0].id, plan.steps[1].id);
        // Every round fails the same way; that's not what this tests.
        plan.apply(&LoopChange::StallAfter(0));
        plan.apply(&LoopChange::MaxIterations(3));
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Max(Outcome::Fail, Some(1)),
        ));
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Then(Outcome::Fail, Next::Step(implement)),
        ));
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let (mut board, swarm, _) = fix_loop_at_fix(plan, &e);
        // Each round: one Fix, then the next fail starts over at the
        // implementer. Three rounds, then max iterations.
        assert_eq!(fail_every_check(&mut board, swarm, &e), 3);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::MaxIterations)
        );
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.history.len(), 3);
    }

    /// Agent → Review; the review can pass, fail (back to the agent: a new
    /// round) or say "needs tests", which goes to a Tests agent that hands
    /// back to the review.
    fn three_way_plan() -> (LoopPlan, StepId, StepId) {
        let mut plan = LoopPlan::default();
        let agent = plan.steps[0].id;
        plan.apply(&LoopChange::Step(agent, StepChange::Decides(false)));
        plan.apply(&LoopChange::AddStep {
            after: agent,
            kind: NewStep::Judge,
        });
        let review = plan.steps[1].id;
        plan.apply(&LoopChange::Step(
            review,
            StepChange::Options(vec!["needs tests".into(), " ".into(), "PASS".into()]),
        ));
        let needs_tests = Outcome::Named("needs tests".into());
        plan.apply(&LoopChange::InsertStep {
            from: review,
            outcome: needs_tests.clone(),
            kind: NewStep::Agent,
        });
        let tests = plan.steps[2].id;
        assert_eq!(
            plan.step(review).unwrap().next(&needs_tests),
            Some(Next::Step(tests))
        );
        plan.apply(&LoopChange::Step(tests, StepChange::Title("Tests".into())));
        plan.apply(&LoopChange::Step(
            tests,
            StepChange::Exit(Outcome::Pass, Next::Step(review)),
        ));
        (plan, review, tests)
    }

    #[test]
    fn a_judges_named_outcome_takes_its_own_exit() {
        let (plan, review, tests) = three_way_plan();
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        assert_eq!(
            plan.step(review).unwrap().outcomes(),
            [
                Outcome::Pass,
                Outcome::Fail,
                Outcome::Named("needs tests".into())
            ],
            "blank and reserved names are dropped"
        );
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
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
        reply(&mut board, &t, "Implemented.");
        // The judge is told about its outcomes, and the tool offers them.
        let judge = match &agent_cmds(tick(&mut board, &e))[..] {
            [
                AgentCommand::Start {
                    target,
                    prompt,
                    defaults,
                    ..
                },
            ] => {
                assert!(prompt.contains("“needs tests”"), "{prompt}");
                assert_eq!(defaults.verdict_outcomes, ["needs tests"]);
                target.clone()
            }
            other => panic!("expected the judge, got {other:?}"),
        };
        reply(
            &mut board,
            &judge,
            "No tests.\n\nVERDICT: **Needs Tests**\nFEEDBACK: cover the parser",
        );
        let cmds = agent_cmds(tick(&mut board, &e));
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!((run.step(), run.iteration), (Some(tests), 1), "{cmds:?}");
        assert!(
            matches!(&cmds[..], [AgentCommand::Start { prompt, .. }] if prompt.contains("cover the parser")),
            "the named outcome's feedback is {{{{previous}}}}: {cmds:?}"
        );
        // Tests hands back to the review; a tool verdict passes it.
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "Added tests.");
        let judge = match &agent_cmds(tick(&mut board, &e))[..] {
            [AgentCommand::Start { target, .. }] => target.clone(),
            other => panic!("expected the judge again, got {other:?}"),
        };
        reply(&mut board, &judge, "VERDICT: PASS");
        tick(&mut board, &e);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
    }

    #[test]
    fn a_tool_verdict_can_name_an_outcome_and_unknown_names_fail() {
        let (plan, review, tests) = three_way_plan();
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        for (name, expect) in [("needs_tests", Some(tests)), ("ship it later", None)] {
            let (mut board, swarm) = board_with_swarm();
            board.swarm_mut(swarm).unwrap().plan = plan.clone();
            control(&mut board, swarm, LoopControl::Start, &e).unwrap();
            let t = active(&board, swarm).unwrap();
            reply(&mut board, &t, "Implemented.");
            tick(&mut board, &e);
            let judge = active(&board, swarm).unwrap();
            board.apply(AgentUpdate::Verdict {
                target: judge.clone(),
                verdict: Verdict {
                    pass: false,
                    winner: None,
                    feedback: "x".into(),
                    outcome: Some(name.into()),
                },
            });
            reply(&mut board, &judge, "Submitted.");
            tick(&mut board, &e);
            let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
            match expect {
                Some(step) => assert_eq!(run.step(), Some(step)),
                // Not one of its outcomes: a fail, back to the agent (round 2).
                None => assert_eq!((run.step(), run.iteration), (plan.entry(), 2)),
            }
            let _ = review;
        }
    }

    #[test]
    fn a_checks_exit_codes_can_name_outcomes() {
        let mut plan = fix_loop_plan();
        let (check, fix) = (plan.steps[1].id, plan.steps[2].id);
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Codes(parse_codes(
                "2 = flaky, 3: FLAKY, 0 = ok, 4 = pass, nope, 2 = twice",
            )),
        ));
        let step = plan.step(check).unwrap();
        assert_eq!(
            step.outcomes(),
            [Outcome::Pass, Outcome::Fail, Outcome::Named("flaky".into())],
            "0, pass/fail and repeated codes are dropped; names are shared"
        );
        assert_eq!(
            step.next(&Outcome::Named("flaky".into())),
            Some(Next::Step(fix)),
            "starts where a fail goes"
        );
        // Flaky: run the check again once, then stop.
        let flaky = Outcome::Named("flaky".into());
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Exit(flaky.clone(), Next::Step(check)),
        ));
        plan.apply(&LoopChange::Step(check, StepChange::Max(flaky, Some(1))));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        assert!(
            plan.graph("g").steps.iter().any(|s| s
                .detail
                .iter()
                .any(|d| d == "exit 2 = flaky · exit 3 = flaky")),
            "the diagram lists the codes"
        );
        let text = toml::to_string(&plan).unwrap();
        assert_eq!(toml::from_str::<LoopPlan>(&text).unwrap(), plan);

        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let report = |code: i32| CheckReport {
            token: 0,
            code: Some(code),
            ..failed_check(SwarmId(0), check)
        };
        // A plain failure (exit 1) still goes to Fix.
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan.clone();
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "implemented");
        tick(&mut board, &e);
        check_done(&mut board, CheckReport { swarm, ..report(1) }, &e);
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.step(), Some(fix));
        // Exit 2 re-runs the check; exit 3 (also flaky) has no retries left.
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "implemented");
        tick(&mut board, &e);
        let again = check_done(&mut board, CheckReport { swarm, ..report(2) }, &e);
        assert_eq!(checks_of(&again).len(), 1, "the check runs again");
        check_done(&mut board, CheckReport { swarm, ..report(3) }, &e);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Error(
                "“Check” still says “flaky” after 1 retry".into()
            ))
        );
    }

    #[test]
    fn verdict_lines_can_name_an_outcome() {
        let v = parse_verdict("Hmm.\nVERDICT: needs tests.\nFEEDBACK: add some");
        assert_eq!((v.pass, v.outcome.as_deref()), (false, Some("needs tests")));
        let v = parse_verdict("VERDICT: **FAIL**");
        assert_eq!((v.pass, v.outcome), (false, None));
        let v = parse_verdict("VERDICT: PASS");
        assert_eq!((v.pass, v.outcome), (true, None));
    }

    #[test]
    fn editing_outcomes_keeps_their_exits_in_step() {
        let (mut plan, review, tests) = three_way_plan();
        let fail = plan.step(review).unwrap().next(&Outcome::Fail);
        plan.apply(&LoopChange::Step(
            review,
            StepChange::Options(vec!["needs tests".into(), "Wrong approach".into()]),
        ));
        let step = plan.step(review).unwrap();
        assert_eq!(
            step.next(&Outcome::Named("needs tests".into())),
            Some(Next::Step(tests))
        );
        assert_eq!(
            step.next(&Outcome::Named("Wrong approach".into())),
            fail,
            "starts where a fail goes"
        );
        plan.apply(&LoopChange::Step(review, StepChange::Options(Vec::new())));
        assert_eq!(
            plan.step(review).unwrap().exits.len(),
            2,
            "dropped outcomes lose their exits"
        );
        // Tests is now unreachable but still valid.
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
    }

    #[test]
    fn a_limit_the_per_round_guard_would_cut_short_is_a_problem() {
        // Check fails → Fix → Check: the 3rd fail would reach `then`, but
        // Check can only run twice a round with Max iterations at 2.
        let mut plan = fix_loop_plan();
        let check = plan.steps[1].id;
        plan.apply(&LoopChange::MaxIterations(2));
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Max(Outcome::Fail, Some(2)),
        ));
        assert_eq!(
            plan.problems(),
            vec![
                "“Check” can run only 2 times a round under Max rounds, so its limit of 2 when it fails is never reached: lower the limit or raise Max rounds to 3."
                    .to_string()
            ]
        );
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Max(Outcome::Fail, Some(1)),
        ));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Max(Outcome::Fail, Some(2)),
        ));
        plan.apply(&LoopChange::MaxIterations(3));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
    }

    #[test]
    fn limits_on_a_new_round_are_a_problem_and_named_outcomes_need_exits() {
        let mut plan = fix_loop_plan();
        let (implement, check) = (plan.steps[0].id, plan.steps[1].id);
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Exit(Outcome::Fail, Next::Step(implement)),
        ));
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Max(Outcome::Fail, Some(2)),
        ));
        assert!(
            plan.problems()
                .iter()
                .any(|p| p.contains("its limit never applies")),
            "{:?}",
            plan.problems()
        );
        let (mut plan, review, _) = three_way_plan();
        plan.apply(&LoopChange::JudgeWith(JudgeWith::Jev));
        assert!(
            plan.problems()
                .iter()
                .any(|p| p.contains("Jev only passes or fails")),
            "{:?}",
            plan.problems()
        );
        plan.apply(&LoopChange::JudgeWith(JudgeWith::Agent));
        plan.steps[1]
            .exits
            .retain(|e| !matches!(e.outcome, Outcome::Named(_)));
        assert!(
            plan.problems()
                .contains(&"“Judge” has nowhere to go when it says “needs tests”.".to_string()),
            "{:?}",
            plan.problems()
        );
        let _ = review;
    }

    #[test]
    fn plans_with_named_outcomes_and_limits_round_trip() {
        let (mut plan, review, tests) = three_way_plan();
        let named = Outcome::Named("needs tests".into());
        plan.apply(&LoopChange::Step(
            review,
            StepChange::Max(named.clone(), Some(3)),
        ));
        plan.apply(&LoopChange::Step(
            review,
            StepChange::Then(named.clone(), Next::Finish),
        ));
        let text = toml::to_string(&plan).unwrap();
        assert!(text.contains("outcome = \"needs tests\""), "{text}");
        assert!(
            !text.contains("max = ") || text.contains("max = 3"),
            "{text}"
        );
        let back: LoopPlan = toml::from_str(&text).unwrap();
        assert_eq!(back, plan);
        let exit = back.step(review).unwrap().exit(&named).unwrap();
        assert_eq!(
            (exit.to, exit.max, exit.fallback()),
            (Next::Step(tests), Some(3), Some(Next::Finish))
        );
    }

    #[test]
    fn the_diagram_shows_named_outcomes_and_limits() {
        let mut plan = fix_loop_plan();
        let (implement, check) = (plan.steps[0].id, plan.steps[1].id);
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Max(Outcome::Fail, Some(3)),
        ));
        let labels = |plan: &LoopPlan| -> Vec<(u8, u8, String)> {
            plan.graph("goal")
                .edges
                .into_iter()
                .map(|e| (e.from, e.to, e.label))
                .collect()
        };
        let fix = plan.steps[2].id;
        assert!(
            labels(&plan).contains(&(check.0, fix.0, "fails ≤3, then stop".into())),
            "{:?}",
            labels(&plan)
        );
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Then(Outcome::Fail, Next::Step(implement)),
        ));
        let l = labels(&plan);
        assert!(l.contains(&(check.0, fix.0, "fails ≤3".into())), "{l:?}");
        assert!(
            l.iter()
                .any(|(f, t, label)| (*f, *t) == (check.0, implement.0)
                    && label.starts_with("fails again")),
            "{l:?}"
        );
        let (plan, review, tests) = three_way_plan();
        assert!(
            labels(&plan).contains(&(review.0, tests.0, "needs tests".into())),
            "{:?}",
            labels(&plan)
        );
    }

    #[test]
    fn a_cycle_inside_a_round_stops_after_max_iterations_visits() {
        let mut plan = fix_loop_plan();
        plan.apply(&LoopChange::MaxIterations(3));
        plan.apply(&LoopChange::Budget(None));
        plan.apply(&LoopChange::TimeLimit(None));
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let (mut board, swarm, check) = fix_loop_at_fix(plan, &e);
        let mut fixes = 0;
        for _ in 0..10 {
            check_done(&mut board, failed_check(swarm, check), &e);
            let Some(t) = active(&board, swarm) else {
                break;
            };
            fixes += 1;
            reply(&mut board, &t, "fixed");
            tick(&mut board, &e);
        }
        assert_eq!(fixes, 3, "Fix ran max_iterations times");
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::MaxIterations)
        );
    }

    #[test]
    fn the_budget_stops_a_cycle_inside_a_round() {
        let (board, swarm) = over_budget_in_a_round(false);
        assert_eq!(active(&board, swarm), None, "no Fix past the budget");
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Budget)
        );
    }

    #[test]
    fn a_local_models_estimated_costs_dont_count_against_the_budget() {
        let (board, swarm) = over_budget_in_a_round(true);
        assert!(active(&board, swarm).is_some(), "Fix runs");
        assert_eq!(state(&board, swarm), RunState::Running);
    }

    /// A fix loop with a $1 budget whose implementer reported $2, after its
    /// check failed.
    fn over_budget_in_a_round(costs_are_estimates: bool) -> (Board, SwarmId) {
        let mut plan = fix_loop_plan();
        plan.apply(&LoopChange::MaxIterations(50));
        plan.apply(&LoopChange::Budget(Some(1.0)));
        plan.apply(&LoopChange::TimeLimit(None));
        let (mut defaults, cwd) = env(0);
        defaults.costs_are_estimates = costs_are_estimates;
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let (mut board, swarm, check) = fix_loop_at_fix(plan, &e);
        // The implementer (already finished, earlier in the round) spent it.
        let implementer = board
            .swarm(swarm)
            .unwrap()
            .run
            .as_ref()
            .unwrap()
            .iteration_targets[0]
            .clone();
        board.apply(AgentUpdate::Usage {
            target: implementer,
            usage: crate::model::Usage {
                cost_usd: Some(2.0),
                ..Default::default()
            },
        });
        check_done(&mut board, failed_check(swarm, check), &e);
        (board, swarm)
    }

    #[test]
    fn a_non_deciding_agents_old_fail_exit_is_ignored() {
        // Agent iteration → Agent → Done; the added agent never fails, so its
        // fail exit (back to itself) is no cycle and no loop-back.
        let mut plan = LoopPlan::default();
        let first = plan.steps[0].id;
        plan.apply(&LoopChange::Budget(None));
        plan.apply(&LoopChange::TimeLimit(None));
        plan.apply(&LoopChange::AddStep {
            after: first,
            kind: NewStep::Agent,
        });
        let added = plan.steps[1].id;
        assert_eq!(plan.steps[1].next(&Outcome::Fail), Some(Next::Step(added)));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        assert!(!plan.back_edges().contains(&(added, Next::Step(added))));
    }

    #[test]
    fn runs_saved_before_tokens_keep_every_field() {
        #[derive(Deserialize)]
        struct Swarms {
            runs: Vec<LoopRun>,
        }
        let toml = r#"
            [[runs]]
            state = "Paused"
            iteration = 2
            started_at = 1700000000
            history = []
            step = 3
            [runs.placement]
            [runs.verdict]
            pass = true
            winner = 2
            feedback = "ok"
            [[runs.active]]
            iteration = 2
            rev = 4
            [runs.active.target]
            session = 3
            node = 4
            [[runs.active]]
            iteration = 2
            rev = 4
            [runs.active.target]
            session = 5
            node = 6
            [[runs.candidates]]
            n = 1
            reply = "a"
            check = true
            [runs.candidates.target]
            session = 3
            node = 4
            [[runs.checks]]
            candidate = 0
            output = "x"
        "#;
        let mut swarms: Swarms = toml::from_str(toml).unwrap();
        let run = &mut swarms.runs[0];
        run.migrate();
        assert_eq!(run.started_at, 1700000000);
        assert_eq!(run.step(), Some(StepId(3)));
        assert_eq!(run.active().len(), 2);
        assert_eq!(run.candidates(0)[0].check, Some(true));
        assert_eq!(run.checks().len(), 1);
        assert_eq!(
            run.token().unwrap().verdict.as_ref().unwrap().winner,
            Some(2)
        );
        let saved = toml::to_string(&*run).unwrap();
        let mut back: LoopRun = toml::from_str(&saved).unwrap();
        back.migrate();
        assert_eq!(back.tokens, run.tokens, "{saved}");
    }

    #[test]
    fn loop_backs_are_found_by_walking_the_graph() {
        let plan = fix_loop_plan();
        let graph = plan.graph("goal");
        let (implement, check, fix) = (plan.steps[0].id.0, plan.steps[1].id.0, plan.steps[2].id.0);
        let edge = |from: u8, to: u8| {
            graph
                .edges
                .iter()
                .find(|e| e.from == from && e.to == to)
                .unwrap_or_else(|| panic!("no edge {from} → {to}: {:?}", graph.edges))
        };
        assert!(!edge(implement, check).back);
        assert!(
            !edge(check, fix).back,
            "down the graph, though later in the list"
        );
        assert!(edge(fix, check).back);
        // Fix → Check stays within the round: no guard chip.
        assert_eq!(edge(fix, check).label, "");
    }

    #[test]
    fn nothing_spent_is_positive_zero() {
        let (board, _) = board_with_swarm();
        let run = LoopRun::default();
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
        agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        let mut plan = board.swarm(swarm).unwrap().plan.clone();
        let mut run = board.swarm(swarm).unwrap().run.clone().unwrap();
        settle_after_load(&mut plan, Some(&mut run));
        assert_eq!(run.state, RunState::Paused);
        assert_eq!((run.iteration, run.active().len()), (0, 0));
        // Resume retries the iteration from the first step.
        assert!(run.pending_iteration);
        assert_eq!(run.step(), plan.steps.first().map(|s| s.id));
        board.swarm_mut(swarm).unwrap().run = Some(run);
        let cmds = agent_cmds(control(&mut board, swarm, LoopControl::Resume, &e).unwrap());
        assert!(
            matches!(&cmds[..], [AgentCommand::Start { prompt, .. }] if prompt.contains("round 1 of"))
        );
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
            for c in agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap()) {
                backend.submit(c);
            }
            for _ in 0..5000 {
                for u in backend.poll() {
                    board.apply(u);
                }
                for c in agent_cmds(tick(&mut board, &e)) {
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

    /// The demo's custom loop runs on the mock backend: the review first
    /// says "flaky numbers" (the check runs again), says it again (its one
    /// retry is used up: back to Measure, round 2), then approves.
    #[test]
    fn mock_backend_completes_the_demo_custom_loop() {
        let (mut board, swarm) = board_with_swarm();
        let mut plan = crate::mock::perf_plan();
        let command = "scripts/startup-ms.sh --under 300";
        plan.apply(&LoopChange::Approve(command.into()));
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let mut backend = MockBackend::default();
        let (mut checks, mut asked) = (0, 0);
        let mut pending = control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        for _ in 0..5000 {
            for effect in std::mem::take(&mut pending) {
                match effect {
                    LoopEffect::Agent(c) => backend.submit(c),
                    LoopEffect::RunCheck {
                        swarm,
                        iteration,
                        step,
                        key,
                        ..
                    } => {
                        checks += 1;
                        let report = CheckReport {
                            token: 0,
                            swarm,
                            iteration,
                            step,
                            key,
                            ok: true,
                            code: None,
                            output: "ok".into(),
                        };
                        pending.extend(check_done(&mut board, report, &e));
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            for u in backend.poll() {
                board.apply(u);
            }
            pending.extend(tick(&mut board, &e));
            // "Ship it?" asks you: approve (the merge has nothing to merge).
            if board
                .swarm(swarm)
                .unwrap()
                .run
                .as_ref()
                .unwrap()
                .asking()
                .is_some()
            {
                asked += 1;
                pending.extend(human_done(&mut board, swarm, accept("pass", ""), &e).unwrap());
            }
            if matches!(state(&board, swarm), RunState::Finished(_)) {
                break;
            }
        }
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
        assert_eq!(asked, 1);
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        assert_eq!(run.history.len(), 2, "flaky twice ends round 1");
        assert_eq!(checks, 3, "round 1 checks twice, round 2 once");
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
        for c in agent_cmds(control(&mut board, swarm, LoopControl::Start, &e).unwrap()) {
            backend.submit(c);
        }
        for _ in 0..2000 {
            for u in backend.poll() {
                board.apply(u);
            }
            for c in agent_cmds(tick(&mut board, &e)) {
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

    #[test]
    fn step_names_come_from_titles_and_references_are_found() {
        assert_eq!(step_name("Write tests"), "write_tests");
        assert_eq!(step_name("  Spec!! v2 "), "spec_v2");
        assert_eq!(step_name("Überprüfen"), "überprüfen");
        assert_eq!(step_name("!!"), "");
        let refs: Vec<_> = scan_refs("{{goal}} {{spec.reply}} {{ {{a.b}} {{x.y.z}} {{c. d}}")
            .into_iter()
            .map(|(_, n, f)| (n, f))
            .collect();
        assert_eq!(refs, [("spec", "reply"), ("a", "b")]);
    }

    /// Spec → Implement → Review; a failed review goes back to Implement
    /// (same round). Implement and Review both read the spec.
    fn spec_plan() -> (LoopPlan, StepId, StepId, StepId) {
        let mut plan = LoopPlan::default();
        let spec = plan.steps[0].id;
        plan.apply(&LoopChange::Step(spec, StepChange::Title("Spec".into())));
        plan.apply(&LoopChange::Step(spec, StepChange::Decides(false)));
        plan.apply(&LoopChange::Step(
            spec,
            StepChange::Prompt("Write a short spec for {{goal}}.".into()),
        ));
        plan.apply(&LoopChange::AddStep {
            after: spec,
            kind: NewStep::Agent,
        });
        let implement = plan.steps[1].id;
        plan.apply(&LoopChange::Step(
            implement,
            StepChange::Title("Implement".into()),
        ));
        plan.apply(&LoopChange::Step(implement, StepChange::Decides(false)));
        plan.apply(&LoopChange::Step(
            implement,
            StepChange::Prompt(
                "Build this spec:\n{{spec.reply}}\nThe last review said: {{review.feedback}}"
                    .into(),
            ),
        ));
        plan.apply(&LoopChange::AddStep {
            after: implement,
            kind: NewStep::Judge,
        });
        let review = plan.steps[2].id;
        plan.apply(&LoopChange::Step(
            review,
            StepChange::Title("Review".into()),
        ));
        plan.apply(&LoopChange::Step(
            review,
            StepChange::Prompt(format!(
                "{DEFAULT_JUDGE_PROMPT}\n\nThe spec it should meet:\n{{{{spec.reply}}}}"
            )),
        ));
        plan.apply(&LoopChange::Step(
            review,
            StepChange::Exit(Outcome::Fail, Next::Step(implement)),
        ));
        (plan, spec, implement, review)
    }

    fn started_prompt(effects: Vec<LoopEffect>) -> (Target, String) {
        match &agent_cmds(effects)[..] {
            [AgentCommand::Start { target, prompt, .. }] => (target.clone(), prompt.clone()),
            other => panic!("expected one start, got {other:?}"),
        }
    }

    #[test]
    fn later_steps_read_the_spec_and_the_reviews_feedback() {
        let (plan, spec, implement, review) = spec_plan();
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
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
        reply(&mut board, &t, "SPEC: add a --json flag.");
        let (t, prompt) = started_prompt(tick(&mut board, &e));
        assert!(
            prompt.contains("Build this spec:\nSPEC: add a --json flag."),
            "{prompt}"
        );
        // The review hasn't run yet: empty, not left as written.
        assert!(prompt.ends_with("The last review said: "), "{prompt}");
        reply(&mut board, &t, "Added the flag.");
        let (judge, prompt) = started_prompt(tick(&mut board, &e));
        assert!(
            prompt.contains("The spec it should meet:\nSPEC: add a --json flag."),
            "{prompt}"
        );
        reply(
            &mut board,
            &judge,
            "VERDICT: FAIL\nFEEDBACK: the flag has no docs",
        );
        let (t, prompt) = started_prompt(tick(&mut board, &e));
        assert!(prompt.contains("SPEC: add a --json flag."), "{prompt}");
        assert!(
            prompt.ends_with("The last review said: the flag has no docs"),
            "{prompt}"
        );
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!((run.step(), run.iteration), (Some(implement), 1));
        let result = |id| run.results.iter().find(|r| r.step == id).unwrap();
        assert_eq!(result(spec).reply, "SPEC: add a --json flag.");
        assert_eq!(result(review).outcome, Outcome::Fail);
        assert_eq!(result(review).feedback, "the flag has no docs");
        // Results survive a save.
        let saved = toml::to_string(run).unwrap();
        let back: LoopRun = toml::from_str(&saved).unwrap();
        assert_eq!(back.results, run.results);
        reply(&mut board, &t, "Documented it.");
        let (judge, _) = started_prompt(tick(&mut board, &e));
        reply(&mut board, &judge, "VERDICT: PASS\nFEEDBACK: good");
        tick(&mut board, &e);
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.state, RunState::Finished(FinishReason::Completed));
    }

    #[test]
    fn a_checks_output_reaches_the_fix_step() {
        let mut plan = LoopPlan::default();
        let agent = plan.steps[0].id;
        plan.apply(&LoopChange::Step(agent, StepChange::Decides(false)));
        plan.apply(&LoopChange::AddStep {
            after: agent,
            kind: NewStep::Check,
        });
        let check = plan.steps[1].id;
        plan.apply(&LoopChange::Step(check, StepChange::Command("make".into())));
        plan.apply(&LoopChange::Approve("make".into()));
        plan.apply(&LoopChange::InsertStep {
            from: check,
            outcome: Outcome::Fail,
            kind: NewStep::Agent,
        });
        let fix = plan.steps[2].id;
        plan.apply(&LoopChange::Step(fix, StepChange::Title("Fix".into())));
        plan.apply(&LoopChange::Step(
            fix,
            StepChange::Prompt("It printed:\n{{check.output}} ({{check.outcome}})".into()),
        ));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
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
        reply(&mut board, &t, "Done.");
        tick(&mut board, &e);
        let effects = check_done(
            &mut board,
            CheckReport {
                token: 0,
                swarm,
                iteration: 1,
                step: check,
                key: 0,
                ok: false,
                code: Some(2),
                output: "error: missing semicolon".into(),
            },
            &e,
        );
        let (_, prompt) = started_prompt(effects);
        assert_eq!(prompt, "It printed:\nerror: missing semicolon (fail)");
    }

    #[test]
    fn step_references_are_checked_and_follow_renames() {
        let (mut plan, spec, implement, review) = spec_plan();
        // Earlier this round, or last round's.
        let vars = plan.result_variables(implement);
        let spec_vars = vars.iter().find(|v| v.0 == "Spec").unwrap();
        assert!(spec_vars.2 && spec_vars.1.contains(&"{{spec.reply}}".to_string()));
        // A failed review comes back to Implement within the round.
        assert!(vars.iter().find(|v| v.0 == "Review").unwrap().2);
        let spec_sees = plan.result_variables(spec);
        assert!(
            !spec_sees.iter().find(|v| v.0 == "Review").unwrap().2,
            "the entry only sees last round's review"
        );
        assert!(
            vars.iter().any(|v| v.0 == "Implement" && !v.2),
            "its own last result"
        );
        // Renaming the spec rewrites the prompts that read it.
        plan.apply(&LoopChange::Step(
            spec,
            StepChange::Title("Design doc".into()),
        ));
        let prompt = |plan: &LoopPlan, id| match &plan.step(id).unwrap().work {
            StepWork::Agent { prompt, .. } | StepWork::Judge { prompt, .. } => prompt.clone(),
            _ => unreachable!(),
        };
        assert!(prompt(&plan, implement).contains("{{design_doc.reply}}"));
        assert!(prompt(&plan, review).contains("{{design_doc.reply}}"));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        // What can go wrong.
        plan.apply(&LoopChange::Step(
            implement,
            StepChange::Prompt(
                "{{nope.reply}} {{design_doc.colour}} {{review.feedback}} {{orphan.reply}}".into(),
            ),
        ));
        plan.apply(&LoopChange::Step(
            review,
            StepChange::Title("Design doc".into()),
        ));
        plan.steps.push(Step::new(
            StepId(99),
            "Orphan",
            StepWork::Check {
                command: "true".into(),
                codes: Vec::new(),
            },
            Next::Finish,
            Next::Finish,
        ));
        let problems = plan.problems().join("\n");
        for expect in [
            "no step is called “nope”",
            "a step's results are reply, feedback, output, outcome and branch",
            "more than one step is called “design_doc”",
            "“Orphan” never runs",
        ] {
            assert!(problems.contains(expect), "{expect} in:\n{problems}");
        }
        // Unknown references are left as written; known ones are filled.
        let results = [StepResult {
            step: implement,
            iteration: 1,
            outcome: Outcome::Pass,
            reply: "built".into(),
            feedback: String::new(),
            output: String::new(),
            branch: None,
        }];
        assert_eq!(
            plan.fill_results("{{implement.reply}} {{nope.reply}} {{goal}}", &results),
            "built {{nope.reply}} {{goal}}"
        );
    }

    /// Implement → Human: approve finishes, send back retries Implement
    /// (which reads your feedback), "rethink" goes back to the entry too.
    fn ask_plan() -> (LoopPlan, StepId, StepId) {
        let mut plan = LoopPlan::default();
        let implement = plan.steps[0].id;
        plan.apply(&LoopChange::Step(
            implement,
            StepChange::Title("Implement".into()),
        ));
        plan.apply(&LoopChange::Step(implement, StepChange::Decides(false)));
        plan.apply(&LoopChange::Step(
            implement,
            StepChange::Prompt("Do it. You said: {{human.feedback}}".into()),
        ));
        plan.apply(&LoopChange::AddStep {
            after: implement,
            kind: NewStep::Human,
        });
        let human = plan.steps[1].id;
        plan.apply(&LoopChange::Step(
            human,
            StepChange::Prompt("Ship round {{iteration}}? It said: {{implement.reply}}".into()),
        ));
        plan.apply(&LoopChange::Step(
            human,
            StepChange::Options(vec!["rethink".into()]),
        ));
        (plan, implement, human)
    }

    fn accept(pick: &str, feedback: &str) -> crate::model::FormResponse {
        use crate::model::FormAnswer;
        let mut answers = std::collections::BTreeMap::new();
        if !pick.is_empty() {
            answers.insert(HUMAN_DECISION.to_string(), FormAnswer::Text(pick.into()));
        }
        if !feedback.is_empty() {
            answers.insert(
                HUMAN_FEEDBACK.to_string(),
                FormAnswer::Text(feedback.into()),
            );
        }
        crate::model::FormResponse::Accept(answers)
    }

    #[test]
    fn a_human_step_waits_on_the_works_card_and_goes_where_you_pick() {
        let (plan, implement, human) = ask_plan();
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let (t, prompt) =
            started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        assert_eq!(prompt, "Do it. You said: ");
        reply(&mut board, &t, "Built v1.");
        assert!(tick(&mut board, &e).is_empty(), "nothing to start: it asks");
        // The question is on the work's card: ⌘J and notifications find it.
        let node = board.node(&t).unwrap();
        let form = node.question.as_ref().unwrap();
        assert_eq!(form.message, "Ship round 1? It said: Built v1.");
        let crate::model::FieldKind::Choice { options, .. } = &form.fields[0].kind else {
            panic!("expected a choice");
        };
        let picks: Vec<_> = options
            .iter()
            .map(|o| (o.label.as_str(), o.description.as_deref().unwrap()))
            .collect();
        assert_eq!(
            picks,
            vec![
                ("Approve", "Finishes the loop"),
                ("Send back", "Goes to Implement"),
                ("rethink", "Goes to Implement"),
            ]
        );
        assert_eq!(node.status, Status::Blocked);
        assert!(board.waiting_targets().contains(&t));
        assert_eq!(asked_by_loop(&board, &t), Some(swarm));
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!((run.step(), run.asking()), (Some(human), Some(&t)));
        // Ticks while it waits change nothing.
        assert!(tick(&mut board, &e).is_empty());
        // No pick yet: nothing happens.
        assert!(human_done(&mut board, swarm, accept("", "hm"), &e).is_err());
        // Send back with feedback: a new round, and Implement reads it.
        let effects = human_done(&mut board, swarm, accept("fail", "add tests"), &e).unwrap();
        let (t2, prompt) = started_prompt(effects);
        assert_eq!(prompt, "Do it. You said: add tests");
        let node = board.node(&t).unwrap();
        assert!(node.question.is_none());
        assert_eq!(node.status, Status::Done);
        assert_eq!(asked_by_loop(&board, &t), None);
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!((run.step(), run.iteration), (Some(implement), 2));
        let result = run.results.iter().find(|r| r.step == human).unwrap();
        assert_eq!(
            (&result.outcome, result.feedback.as_str()),
            (&Outcome::Fail, "add tests")
        );
        // Approve: done.
        reply(&mut board, &t2, "Built v2 with tests.");
        tick(&mut board, &e);
        human_done(&mut board, swarm, accept("pass", ""), &e).unwrap();
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
        assert!(board.node(&t2).unwrap().question.is_none());
    }

    #[test]
    fn skipping_a_human_step_sends_it_back_and_cancelling_stops_the_loop() {
        let (plan, implement, _) = ask_plan();
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "v1");
        tick(&mut board, &e);
        let effects =
            human_done(&mut board, swarm, crate::model::FormResponse::Decline, &e).unwrap();
        let (t, _) = started_prompt(effects);
        assert_eq!(
            board.swarm(swarm).unwrap().run.as_ref().unwrap().step(),
            Some(implement)
        );
        reply(&mut board, &t, "v2");
        tick(&mut board, &e);
        // A named outcome works too; then Cancel stops the run.
        let (t, _) =
            started_prompt(human_done(&mut board, swarm, accept("Rethink", ""), &e).unwrap());
        reply(&mut board, &t, "v3");
        tick(&mut board, &e);
        human_done(&mut board, swarm, crate::model::FormResponse::Cancel, &e).unwrap();
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Stopped)
        );
        assert!(board.node(&t).unwrap().question.is_none());
        assert_eq!(board.node(&t).unwrap().status, Status::Done);
    }

    #[test]
    fn stopping_or_restarting_while_a_human_step_waits() {
        let (plan, human_entry, _) = ask_plan();
        let _ = human_entry;
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "v1");
        tick(&mut board, &e);
        // A restart: the card's question is gone; Resume asks again.
        let s = board.swarm_mut(swarm).unwrap();
        let mut run = s.run.clone().unwrap();
        let saved: LoopRun = toml::from_str(&toml::to_string(&run).unwrap()).unwrap();
        assert_eq!(saved.asking(), Some(&t));
        run = saved;
        settle_after_load(&mut s.plan, Some(&mut run));
        assert_eq!(run.state, RunState::Paused);
        assert!(run.resume_step && run.asking().is_none() && !run.pending_iteration);
        s.run = Some(run);
        board.apply(AgentUpdate::QuestionResolved { target: t.clone() });
        control(&mut board, swarm, LoopControl::Resume, &e).unwrap();
        assert!(board.node(&t).unwrap().question.is_some(), "asked again");
        assert_eq!(asked_by_loop(&board, &t), Some(swarm));
        // Stop takes the question down.
        control(&mut board, swarm, LoopControl::Stop, &e).unwrap();
        assert!(board.node(&t).unwrap().question.is_none());
        assert_eq!(asked_by_loop(&board, &t), None);
    }

    #[test]
    fn a_human_step_needs_work_before_it() {
        let mut plan = LoopPlan::default();
        let first = plan.steps[0].id;
        plan.apply(&LoopChange::Step(first, StepChange::Decides(false)));
        plan.apply(&LoopChange::AddStep {
            after: first,
            kind: NewStep::Human,
        });
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        plan.apply(&LoopChange::RemoveStep(first));
        assert!(
            plan.problems()
                .iter()
                .any(|p| p.contains("has no agent step before it to ask you about")),
            "{:?}",
            plan.problems()
        );
    }

    /// Best-of-2 → Judge → Merge, with a main checkout to merge into.
    fn merge_board() -> (Board, SwarmId, StepId) {
        let (mut board, swarm) = board_with_swarm();
        board.add_worktree("/repo".into(), "main".into());
        board.update_loop(swarm, &LoopChange::Template(LoopTemplate::BestOfN));
        board.update_loop(swarm, &LoopChange::Workers(2));
        let judge = board.swarm(swarm).unwrap().plan.steps[1].id;
        board.update_loop(
            swarm,
            &LoopChange::AddStep {
                after: judge,
                kind: NewStep::Merge,
            },
        );
        let plan = &board.swarm(swarm).unwrap().plan;
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let merge = plan.steps[2].id;
        (board, swarm, merge)
    }

    /// Run `merge_board`'s round up to its Merge step; returns the effect.
    fn up_to_the_merge(board: &mut Board, swarm: SwarmId, e: &LoopEnv) -> LoopEffect {
        control(board, swarm, LoopControl::Start, e).unwrap();
        let run = board.swarm(swarm).unwrap().run.clone().unwrap();
        for a in run.active() {
            reply(board, &a.target, "done");
        }
        tick(board, e);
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
        reply(board, &judge, "VERDICT: PASS\nWINNER: 2");
        let mut effects = tick(board, e);
        assert_eq!(effects.len(), 1, "{effects:?}");
        effects.remove(0)
    }

    #[test]
    fn a_merge_step_merges_the_winner_and_a_failed_merge_fails_it() {
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let (mut board, swarm, merge) = merge_board();
        let effect = up_to_the_merge(&mut board, swarm, &e);
        let LoopEffect::Merge {
            iteration,
            step,
            into,
            into_branch,
            branches,
            ..
        } = effect
        else {
            panic!("expected a merge, got {effect:?}");
        };
        assert_eq!(
            (into, into_branch.as_str(), &branches[..], step),
            (
                PathBuf::from("/repo"),
                "main",
                &["overhead/loop-1-2".to_string()][..],
                merge
            )
        );
        assert!(board.swarm(swarm).unwrap().run.as_ref().unwrap().merging());
        let report = |result| MergeReport {
            swarm,
            iteration,
            step,
            token: 0,
            branches: branches.clone(),
            into_branch: into_branch.clone(),
            result,
        };
        merge_done(&mut board, report(Ok(())), &e);
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.state, RunState::Finished(FinishReason::Completed));
        assert_eq!(run.merged.as_deref(), Some("overhead/loop-1-2"));
        let result = run.results.iter().find(|r| r.step == merge).unwrap();
        assert_eq!(result.output, "Merged overhead/loop-1-2 into main.");
        assert_eq!(merge_plan(&board, swarm, false), None, "already merged");
        // A late report changes nothing.
        merge_done(&mut board, report(Err("late".into())), &e);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );

        let (mut board, swarm, _) = merge_board();
        up_to_the_merge(&mut board, swarm, &e);
        merge_done(&mut board, report(Err("merge conflict".into())), &e);
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(
            run.state,
            RunState::Finished(FinishReason::Error("“Merge” failed".into()))
        );
        assert_eq!(run.merged, None);
        assert_eq!(
            run.results.last().unwrap().feedback,
            "Couldn't merge overhead/loop-1-2 into main: merge conflict"
        );
    }

    #[test]
    fn a_merge_with_nothing_to_merge_passes() {
        // One agent in the main checkout: its work is already there.
        let mut plan = LoopPlan::default();
        let agent = plan.steps[0].id;
        plan.apply(&LoopChange::Step(agent, StepChange::Decides(false)));
        plan.apply(&LoopChange::AddStep {
            after: agent,
            kind: NewStep::Merge,
        });
        let (mut board, swarm) = board_with_swarm();
        board.add_worktree("/repo".into(), "main".into());
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "done");
        assert!(tick(&mut board, &e).is_empty());
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.state, RunState::Finished(FinishReason::Completed));
        assert_eq!(
            run.results.last().unwrap().output,
            "Nothing to merge: the work is already on main."
        );
    }

    #[test]
    fn steps_have_their_own_model_permissions_and_timeout() {
        use crate::settings::AgentMode;
        let (mut plan, _, implement, review) = spec_plan();
        plan.apply(&LoopChange::Model(Some("sonnet".into())));
        plan.apply(&LoopChange::Step(
            review,
            StepChange::Model(Some("opus".into())),
        ));
        plan.apply(&LoopChange::Step(
            review,
            StepChange::Mode(Some(AgentMode::Plan)),
        ));
        let g = plan.graph("g");
        let card = |id: StepId| {
            g.steps
                .iter()
                .find(|s| s.id == id.0)
                .unwrap()
                .detail
                .join(" | ")
        };
        assert!(
            card(implement).contains("sonnet · default permissions"),
            "{}",
            card(implement)
        );
        assert!(
            card(review).contains("opus · Plan only"),
            "{}",
            card(review)
        );
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan.clone();
        let (defaults, cwd) = env(0);
        let e = LoopEnv {
            defaults: &defaults,
            model_label: "claude",
            now: 0,
            cwd_for: &cwd,
            make_worktree: &fake_worktree,
        };
        let model_of = |effects: Vec<LoopEffect>| match &agent_cmds(effects)[..] {
            [AgentCommand::Start { defaults, .. }] => {
                (defaults.model.clone(), defaults.mode.clone())
            }
            other => panic!("expected one start, got {other:?}"),
        };
        let first = control(&mut board, swarm, LoopControl::Start, &e).unwrap();
        assert_eq!(model_of(first), ("sonnet".into(), "default".into()));
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "spec");
        let second = tick(&mut board, &e);
        assert_eq!(model_of(second).0, "sonnet");
        let t = active(&board, swarm).unwrap();
        reply(&mut board, &t, "built");
        let judged = tick(&mut board, &e);
        assert_eq!(
            model_of(judged),
            ("opus".into(), AgentMode::Plan.acp_id().to_string())
        );
        // The judge keeps its own settings when the app's change.
        let commands = reconfigure(&board, &defaults);
        let judge = active(&board, swarm).unwrap();
        let mine = commands.iter().find_map(|c| match c {
            AgentCommand::Reconfigure { session, defaults } if *session == judge.session => {
                Some(defaults.model.clone())
            }
            _ => None,
        });
        assert_eq!(mine.as_deref(), Some("opus"));

        // A check's own timeout (0: none) beats the loop's.
        let mut plan = fix_loop_plan();
        let check = plan.steps[1].id;
        let timeout = |plan: &LoopPlan| {
            let (mut board, swarm) = board_with_swarm();
            board.swarm_mut(swarm).unwrap().plan = plan.clone();
            control(&mut board, swarm, LoopControl::Start, &e).unwrap();
            let t = active(&board, swarm).unwrap();
            reply(&mut board, &t, "done");
            tick(&mut board, &e)
                .into_iter()
                .find_map(|e| match e {
                    LoopEffect::RunCheck { timeout, .. } => Some(timeout),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(timeout(&plan), Some(std::time::Duration::from_secs(600)));
        plan.apply(&LoopChange::Step(check, StepChange::Timeout(Some(1))));
        assert_eq!(timeout(&plan), Some(std::time::Duration::from_secs(60)));
        plan.apply(&LoopChange::Step(check, StepChange::Timeout(Some(0))));
        assert_eq!(timeout(&plan), None);
        // Saved and loaded.
        let back: LoopPlan = toml::from_str(&toml::to_string(&plan).unwrap()).unwrap();
        assert_eq!(back.step(check).unwrap().timeout, Some(0));
    }

    /// Spec → Split ‖ (Implement, Write tests) → Join → Check → Done.
    fn parallel_plan(wait: JoinWait) -> (LoopPlan, [StepId; 6]) {
        let mut plan = LoopPlan::default();
        let spec = plan.steps[0].id;
        plan.apply(&LoopChange::Step(spec, StepChange::Title("Spec".into())));
        plan.apply(&LoopChange::Step(spec, StepChange::Decides(false)));
        plan.apply(&LoopChange::InsertStep {
            from: spec,
            outcome: Outcome::Pass,
            kind: NewStep::Parallel,
        });
        let (split, join) = (plan.steps[1].id, plan.steps[2].id);
        plan.apply(&LoopChange::Step(
            split,
            StepChange::Lanes(vec!["code".into(), "tests".into()]),
        ));
        plan.apply(&LoopChange::Step(join, StepChange::Wait(wait)));
        let mut lane = |name: &str, title: &str| {
            plan.apply(&LoopChange::InsertStep {
                from: split,
                outcome: Outcome::Named(name.into()),
                kind: NewStep::Agent,
            });
            let id = plan.steps.iter().find(|s| s.title == "Agent").unwrap().id;
            plan.apply(&LoopChange::Step(id, StepChange::Title(title.into())));
            plan.apply(&LoopChange::Step(
                id,
                StepChange::Prompt(format!("{title} per {{{{spec.reply}}}}")),
            ));
            id
        };
        let implement = lane("code", "Implement");
        let tests = lane("tests", "Write tests");
        plan.apply(&LoopChange::InsertStep {
            from: join,
            outcome: Outcome::Pass,
            kind: NewStep::Check,
        });
        let check = plan
            .steps
            .iter()
            .find(|s| matches!(s.work, StepWork::Check { .. }))
            .unwrap()
            .id;
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Command("make test".into()),
        ));
        plan.apply(&LoopChange::Approve("make test".into()));
        (plan, [spec, split, implement, tests, join, check])
    }

    fn penv<'a>(
        defaults: &'a AgentDefaults,
        cwd: &'a dyn Fn(&Board, SessionId) -> PathBuf,
    ) -> LoopEnv<'a> {
        LoopEnv {
            defaults,
            model_label: "claude",
            now: 0,
            cwd_for: cwd,
            make_worktree: &fake_worktree,
        }
    }

    /// The sessions working now, by branch name ("" for the main line).
    fn working(board: &Board, swarm: SwarmId) -> Vec<(String, Target)> {
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        run.tokens
            .iter()
            .flat_map(|t| {
                t.active
                    .iter()
                    .map(|a| (t.lane.clone().unwrap_or_default(), a.target.clone()))
            })
            .collect()
    }

    fn worktree_of(board: &Board, t: &Target) -> String {
        let wt = board.session(t.session).unwrap().worktree.unwrap();
        board.worktree(wt).unwrap().path.clone()
    }

    #[test]
    fn branches_run_at_once_in_their_own_worktrees_and_join_into_one() {
        let (plan, [spec, _, implement, tests, join, check]) = parallel_plan(JoinWait::All);
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        assert_eq!(plan.join_of(plan.steps[1].id), Some(join));
        let (mut board, swarm) = board_with_swarm();
        board.add_worktree("/repo".into(), "main".into());
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        let starts = agent_cmds(tick(&mut board, &e));
        assert_eq!(starts.len(), 2, "both branches start at once");
        for c in &starts {
            let AgentCommand::Start { prompt, .. } = c else {
                panic!("{c:?}")
            };
            assert!(prompt.contains("per SPEC") && prompt.contains("commit your changes"));
        }
        let now = working(&board, swarm);
        let lane = |name: &str| now.iter().find(|(l, _)| l == name).unwrap().1.clone();
        let (code, test) = (lane("code"), lane("tests"));
        assert_eq!(worktree_of(&board, &code), "/tmp/wt/loop-1-1-code");
        assert_eq!(worktree_of(&board, &test), "/tmp/wt/loop-1-1-tests");
        assert!(
            board
                .session(code.session)
                .unwrap()
                .title
                .starts_with("↺ 1.code · "),
            "{}",
            board.session(code.session).unwrap().title
        );
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.branches(), 2);
        let mut steps = run.steps();
        steps.sort();
        let mut expect = vec![implement, tests];
        expect.sort();
        assert_eq!(steps, expect);
        // One branch done: it waits at the Join for the other.
        reply(&mut board, &code, "coded");
        assert!(tick(&mut board, &e).is_empty());
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.branches(), 2);
        assert!(run.steps().contains(&join));
        // Both: the Join merges them into a new worktree.
        reply(&mut board, &test, "tested");
        let effects = tick(&mut board, &e);
        let [
            LoopEffect::Merge {
                token,
                into,
                into_branch,
                branches,
                iteration,
                ..
            },
        ] = &effects[..]
        else {
            panic!("expected one merge, got {effects:?}");
        };
        assert_eq!(into, &PathBuf::from("/tmp/wt/loop-1-1-join"));
        assert_eq!(
            branches,
            &vec![
                "overhead/loop-1-1-code".to_string(),
                "overhead/loop-1-1-tests".to_string()
            ]
        );
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!((run.branches(), run.tokens.len()), (0, 1), "one line again");
        let checks = merge_done(
            &mut board,
            MergeReport {
                swarm,
                iteration: *iteration,
                step: join,
                token: *token,
                branches: branches.clone(),
                into_branch: into_branch.clone(),
                result: Ok(()),
            },
            &e,
        );
        // The check runs on the joined work.
        let [LoopEffect::RunCheck { step, token, .. }] = &checks[..] else {
            panic!("expected the check, got {checks:?}");
        };
        assert_eq!(*step, check);
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        let wt = run.placement_of(*token).worktree.unwrap();
        assert_eq!(board.worktree(wt).unwrap().path, "/tmp/wt/loop-1-1-join");
        assert_eq!(run.head_branch.as_deref(), Some("overhead/loop-1-1-join"));
        check_done(
            &mut board,
            CheckReport {
                swarm,
                iteration: 1,
                step: check,
                token: *token,
                key: 0,
                ok: true,
                code: Some(0),
                output: "ok".into(),
            },
            &e,
        );
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.state, RunState::Finished(FinishReason::Completed));
        let result = |id| run.results.iter().find(|r| r.step == id).unwrap();
        assert_eq!(result(implement).reply, "coded");
        assert_eq!(result(tests).reply, "tested");
        assert_eq!(result(spec).reply, "SPEC");
        // The merged branch is what a Merge step (or the setting) merges.
        assert_eq!(
            run.history.last().unwrap().iteration,
            1,
            "{:?}",
            run.history
        );
    }

    #[test]
    fn a_failed_branch_fails_the_join_and_the_round_starts_over() {
        let (mut plan, [spec, _, implement, _, _, _]) = parallel_plan(JoinWait::All);
        // Implement decides: no marker, a fail.
        plan.apply(&LoopChange::Step(implement, StepChange::Decides(true)));
        plan.apply(&LoopChange::Step(
            implement,
            StepChange::Exit(Outcome::Fail, Next::Step(plan.steps[2].id)),
        ));
        // (Its fail goes to the Join too, as a failed branch.)
        let join = plan
            .steps
            .iter()
            .find(|s| matches!(s.work, StepWork::Join { .. }))
            .unwrap()
            .id;
        plan.apply(&LoopChange::Step(
            implement,
            StepChange::Exit(Outcome::Fail, Next::Step(join)),
        ));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        tick(&mut board, &e);
        for (_, t) in working(&board, swarm) {
            reply(&mut board, &t, "not there yet");
        }
        // Both in, one failed: the Join's fail exit (back to Spec, round 2).
        let (_, prompt) = started_prompt(tick(&mut board, &e));
        assert!(prompt.contains("Make the tests pass"), "{prompt}");
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(
            (run.step(), run.iteration, run.tokens.len()),
            (Some(spec), 2, 1)
        );
        assert_eq!(run.head_branch, None, "nothing merged");
    }

    #[test]
    fn the_first_branch_to_pass_wins_and_the_others_stop() {
        let (plan, _) = parallel_plan(JoinWait::First);
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        tick(&mut board, &e);
        let now = working(&board, swarm);
        let tests = now.iter().find(|(l, _)| l == "tests").unwrap().1.clone();
        let code = now.iter().find(|(l, _)| l == "code").unwrap().1.clone();
        reply(&mut board, &tests, "tests done first");
        let effects = tick(&mut board, &e);
        assert!(
            effects.iter().any(|e| matches!(e, LoopEffect::Agent(AgentCommand::Interrupt { target }) if *target == code)),
            "the slower branch stops: {effects:?}"
        );
        let merged = effects.iter().find_map(|e| match e {
            LoopEffect::Merge { branches, .. } => Some(branches.clone()),
            _ => None,
        });
        assert_eq!(merged, Some(vec!["overhead/loop-1-1-tests".to_string()]));
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.tokens.len(), 1);
        assert!(run.active().is_empty());
    }

    #[test]
    fn the_agent_cap_queues_a_branch_until_theres_room() {
        let (mut plan, _) = parallel_plan(JoinWait::All);
        plan.apply(&LoopChange::MaxAgents(Some(1)));
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        assert_eq!(agent_cmds(tick(&mut board, &e)).len(), 1, "one at a time");
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.tokens.iter().filter(|t| t.queued).count(), 1);
        let (_, first) = working(&board, swarm).remove(0);
        reply(&mut board, &first, "done");
        // The first waits at the Join; the queued one starts.
        assert_eq!(agent_cmds(tick(&mut board, &e)).len(), 1);
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert!(run.tokens.iter().all(|t| !t.queued));
        assert_eq!(run.active().len(), 1);
    }

    #[test]
    fn stop_and_the_time_limit_reach_every_branch() {
        let (plan, _) = parallel_plan(JoinWait::All);
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan.clone();
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        tick(&mut board, &e);
        let both: Vec<Target> = working(&board, swarm).into_iter().map(|(_, t)| t).collect();
        let interrupted = |effects: &[LoopEffect]| -> Vec<Target> {
            effects
                .iter()
                .filter_map(|e| match e {
                    LoopEffect::Agent(AgentCommand::Interrupt { target }) => Some(target.clone()),
                    _ => None,
                })
                .collect()
        };
        let stopped = control(&mut board, swarm, LoopControl::Stop, &e).unwrap();
        assert_eq!(interrupted(&stopped).len(), 2);
        assert!(both.iter().all(|t| interrupted(&stopped).contains(t)));

        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        tick(&mut board, &e);
        let late = LoopEnv {
            now: 61 * 60,
            ..penv(&defaults, &cwd)
        };
        let effects = tick(&mut board, &late);
        assert_eq!(interrupted(&effects).len(), 2);
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::TimeLimit)
        );
    }

    #[test]
    fn a_restart_during_branches_keeps_them() {
        let (plan, [_, _, implement, tests, join, _]) = parallel_plan(JoinWait::All);
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        tick(&mut board, &e);
        let now = working(&board, swarm);
        let code = now.iter().find(|(l, _)| l == "code").unwrap().1.clone();
        // "code" got to the Join; "tests" is mid-step when the app quits.
        reply(&mut board, &code, "coded");
        tick(&mut board, &e);
        let worktrees = board.worktrees.len();
        let s = board.swarm_mut(swarm).unwrap();
        let mut run: LoopRun =
            toml::from_str(&toml::to_string(s.run.as_ref().unwrap()).unwrap()).unwrap();
        assert_eq!(run.branches(), 2, "branches are saved");
        let cut_off: Vec<Target> = run.active().into_iter().map(|a| a.target.clone()).collect();
        assert_eq!(cut_off.len(), 1);
        assert_eq!(
            settle_after_load(&mut s.plan, Some(&mut run)),
            cut_off,
            "its cut-off session is handed back (to stop waiting for you)"
        );
        assert_eq!(run.state, RunState::Paused);
        assert!(!run.pending_iteration, "the round isn't retried");
        let by_lane = |run: &LoopRun, lane: &str| {
            run.tokens
                .iter()
                .find(|t| t.lane.as_deref() == Some(lane))
                .cloned()
                .unwrap()
        };
        let waiting = by_lane(&run, "code");
        assert_eq!(
            (waiting.step, waiting.arrived, waiting.resume),
            (Some(join), Some(true), false)
        );
        let busy = by_lane(&run, "tests");
        assert!(busy.resume && busy.active.is_empty());
        assert_eq!(busy.step, Some(tests));
        s.run = Some(run);
        // Resume: only "tests" starts again, in its own worktree.
        let starts = agent_cmds(control(&mut board, swarm, LoopControl::Resume, &e).unwrap());
        let [AgentCommand::Start { target, prompt, .. }] = &starts[..] else {
            panic!("{starts:?}")
        };
        assert!(prompt.contains("Write tests"));
        assert_eq!(worktree_of(&board, target), "/tmp/wt/loop-1-1-tests");
        assert_eq!(board.worktrees.len(), worktrees, "no new worktrees");
        // It finishes: the Join merges both.
        reply(&mut board, target, "tested");
        let effects = tick(&mut board, &e);
        let [LoopEffect::Merge { branches, .. }] = &effects[..] else {
            panic!("{effects:?}")
        };
        assert_eq!(branches.len(), 2);
        let _ = implement;
    }

    #[test]
    fn a_restart_mid_join_reuses_its_worktree() {
        let (plan, [..]) = parallel_plan(JoinWait::All);
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        tick(&mut board, &e);
        for (_, t) in working(&board, swarm) {
            reply(&mut board, &t, "done");
        }
        let first = tick(&mut board, &e);
        let [LoopEffect::Merge { into, .. }] = &first[..] else {
            panic!("{first:?}")
        };
        let s = board.swarm_mut(swarm).unwrap();
        let mut run: LoopRun =
            toml::from_str(&toml::to_string(s.run.as_ref().unwrap()).unwrap()).unwrap();
        settle_after_load(&mut s.plan, Some(&mut run));
        assert!(run.resume_step && !run.merging());
        s.run = Some(run);
        let again = control(&mut board, swarm, LoopControl::Resume, &e).unwrap();
        let [LoopEffect::Merge { into: again, .. }] = &again[..] else {
            panic!("{again:?}")
        };
        assert_eq!(again, into, "the same join worktree");
    }

    /// A step's id by title.
    fn titled(plan: &LoopPlan, title: &str) -> StepId {
        plan.steps.iter().find(|s| s.title == title).unwrap().id
    }

    /// The one merge among `effects`: (token, step, into, branches).
    fn one_merge(effects: &[LoopEffect]) -> (u32, StepId, PathBuf, String, Vec<String>) {
        let merges: Vec<_> = effects
            .iter()
            .filter_map(|e| match e {
                LoopEffect::Merge {
                    token,
                    step,
                    into,
                    into_branch,
                    branches,
                    ..
                } => Some((
                    *token,
                    *step,
                    into.clone(),
                    into_branch.clone(),
                    branches.clone(),
                )),
                _ => None,
            })
            .collect();
        let [one] = &merges[..] else {
            panic!("expected one merge, got {effects:?}")
        };
        one.clone()
    }

    fn merged(
        board: &mut Board,
        swarm: SwarmId,
        m: (u32, StepId, PathBuf, String, Vec<String>),
        e: &LoopEnv,
    ) -> Vec<LoopEffect> {
        merge_done(
            board,
            MergeReport {
                swarm,
                iteration: 1,
                step: m.1,
                token: m.0,
                branches: m.4,
                into_branch: m.3,
                result: Ok(()),
            },
            e,
        )
    }

    #[test]
    fn a_branch_can_run_several_agents_and_judge_them() {
        let (mut plan, [_, _, implement, _, join, _]) = parallel_plan(JoinWait::All);
        plan.apply(&LoopChange::Step(implement, StepChange::Workers(2)));
        plan.apply(&LoopChange::InsertStep {
            from: implement,
            outcome: Outcome::Pass,
            kind: NewStep::Judge,
        });
        let judge = titled(&plan, "Judge");
        // The judge's fail goes back to the branch's own agent step.
        assert_eq!(
            plan.step(judge).unwrap().next(&Outcome::Fail),
            Some(Next::Step(implement))
        );
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        let starts = agent_cmds(tick(&mut board, &e));
        assert_eq!(starts.len(), 3, "two candidates and the tests branch");
        let now = working(&board, swarm);
        let mut code: Vec<String> = now
            .iter()
            .filter(|(l, _)| l == "code")
            .map(|(_, t)| worktree_of(&board, t))
            .collect();
        code.sort();
        assert_eq!(
            code,
            vec!["/tmp/wt/loop-1-1-code-1", "/tmp/wt/loop-1-1-code-2"],
            "candidates branch from the branch, in worktrees of their own"
        );
        let first = now.iter().find(|(l, _)| l == "code").unwrap().1.clone();
        assert!(
            board
                .session(first.session)
                .unwrap()
                .title
                .starts_with("↺ 1.code."),
            "{}",
            board.session(first.session).unwrap().title
        );
        for (_, t) in &now {
            reply(&mut board, t, "done");
        }
        let (judge_target, prompt) = started_prompt(tick(&mut board, &e));
        assert!(prompt.contains("loop-1-1-code-2"), "{prompt}");
        reply(&mut board, &judge_target, "WINNER: 2\nVERDICT: pass");
        let effects = tick(&mut board, &e);
        let (_, step, _, _, branches) = one_merge(&effects);
        assert_eq!(step, join);
        assert!(
            branches.contains(&"overhead/loop-1-1-code-2".to_string()),
            "the Join merges the winner: {branches:?}"
        );
        assert!(branches.contains(&"overhead/loop-1-1-tests".to_string()));
    }

    #[test]
    fn a_split_inside_a_branch_joins_back_into_it() {
        let (mut plan, [_, _, implement, _, join, check]) = parallel_plan(JoinWait::All);
        plan.apply(&LoopChange::InsertStep {
            from: implement,
            outcome: Outcome::Pass,
            kind: NewStep::Parallel,
        });
        let inner_split = plan
            .steps
            .iter()
            .filter(|s| matches!(s.work, StepWork::Split { .. }))
            .nth(1)
            .unwrap()
            .id;
        let inner_join = plan.join_of(inner_split).unwrap();
        assert_ne!(inner_join, join);
        // The inner Join's fail goes back to the branch's agent step.
        assert_eq!(
            plan.step(inner_join).unwrap().next(&Outcome::Fail),
            Some(Next::Step(implement))
        );
        for (lane, title) in [("branch 1", "Docs"), ("branch 2", "Bench")] {
            plan.apply(&LoopChange::InsertStep {
                from: inner_split,
                outcome: Outcome::Named(lane.into()),
                kind: NewStep::Agent,
            });
            let id = titled(&plan, "Agent");
            plan.apply(&LoopChange::Step(id, StepChange::Title(title.into())));
        }
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        assert_eq!(plan.join_of(plan.steps[1].id), Some(join));
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let made = std::cell::RefCell::new(Vec::new());
        let make = |name: &str, base: Option<&str>| {
            made.borrow_mut()
                .push((name.to_string(), base.map(str::to_string)));
            fake_worktree(name, base)
        };
        let e = LoopEnv {
            make_worktree: &make,
            ..penv(&defaults, &cwd)
        };
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        tick(&mut board, &e);
        let now = working(&board, swarm);
        let lane = |name: &str| now.iter().find(|(l, _)| l == name).unwrap().1.clone();
        let (code, tests) = (lane("code"), lane("tests"));
        // "code" splits again, from its own work.
        reply(&mut board, &code, "coded");
        let starts = agent_cmds(tick(&mut board, &e));
        assert_eq!(starts.len(), 2);
        let base_of = |name: &str| {
            made.borrow()
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, b)| b.clone())
                .unwrap_or_else(|| panic!("no worktree {name}: {:?}", made.borrow()))
        };
        assert_eq!(
            base_of("loop-1-2-branch-1"),
            Some("overhead/loop-1-1-code".into())
        );
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.branches(), 3);
        // "tests" at the outer Join waits for "code"'s inner branches.
        reply(&mut board, &tests, "tested");
        assert!(tick(&mut board, &e).is_empty());
        for (_, t) in working(&board, swarm) {
            reply(&mut board, &t, "side work");
        }
        // The inner Join merges into a worktree from "code"'s branch...
        let inner = one_merge(&tick(&mut board, &e));
        assert_eq!(inner.1, inner_join);
        assert_eq!(inner.2, PathBuf::from("/tmp/wt/loop-1-2-join"));
        assert_eq!(
            base_of("loop-1-2-join"),
            Some("overhead/loop-1-1-code".into())
        );
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.branches(), 2, "code is one branch again");
        // ...and "code" goes on from there to the outer Join, which merges
        // the inner join's branch with "tests".
        let outer = one_merge(&merged(&mut board, swarm, inner, &e));
        assert_eq!(outer.1, join);
        let mut branches = outer.4.clone();
        branches.sort();
        assert_eq!(
            branches,
            vec!["overhead/loop-1-1-tests", "overhead/loop-1-2-join"]
        );
        assert_eq!(base_of("loop-1-1-join"), None, "from the run's own work");
        let checks = merged(&mut board, swarm, outer, &e);
        assert!(
            matches!(&checks[..], [LoopEffect::RunCheck { step, .. }] if *step == check),
            "{checks:?}"
        );
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!((run.tokens.len(), run.branches()), (1, 0));
        assert_eq!(run.head_branch.as_deref(), Some("overhead/loop-1-1-join"));
        assert!(run.tokens[0].outer.is_empty());
    }

    #[test]
    fn branches_merging_into_the_checkout_take_turns() {
        let (mut plan, [_, _, implement, tests, join, _]) = parallel_plan(JoinWait::All);
        for from in [implement, tests] {
            plan.apply(&LoopChange::InsertStep {
                from,
                outcome: Outcome::Pass,
                kind: NewStep::Merge,
            });
        }
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let (mut board, swarm) = board_with_swarm();
        board.add_worktree("/repo".into(), "main".into());
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        tick(&mut board, &e);
        for (_, t) in working(&board, swarm) {
            reply(&mut board, &t, "done");
        }
        // Both reach their Merge: one merges, the other waits.
        let first = one_merge(&tick(&mut board, &e));
        assert_eq!(first.2, PathBuf::from("/repo"));
        assert_eq!(first.4.len(), 1);
        assert!(
            tick(&mut board, &e)
                .iter()
                .all(|e| !matches!(e, LoopEffect::Merge { .. }))
        );
        // Its merge done: the other's starts.
        let second = one_merge(&merged(&mut board, swarm, first.clone(), &e));
        assert_eq!(second.2, PathBuf::from("/repo"));
        assert_ne!(second.4, first.4);
        // Then both are at the Join, which joins them.
        let joined = one_merge(&merged(&mut board, swarm, second, &e));
        assert_eq!(joined.1, join);
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert!(run.merged.is_some());
    }

    #[test]
    fn nested_branches_must_join_where_they_split() {
        let (mut plan, [_, _, implement, _, join, _]) = parallel_plan(JoinWait::All);
        plan.apply(&LoopChange::InsertStep {
            from: implement,
            outcome: Outcome::Pass,
            kind: NewStep::Parallel,
        });
        let inner_split = plan
            .steps
            .iter()
            .filter(|s| matches!(s.work, StepWork::Split { .. }))
            .nth(1)
            .unwrap()
            .id;
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        // An inner branch skipping its own Join for the outer one.
        let mut p = plan.clone();
        p.apply(&LoopChange::Step(
            inner_split,
            StepChange::Exit(Outcome::Named("branch 1".into()), Next::Step(join)),
        ));
        assert!(
            p.problems()
                .iter()
                .any(|x| x.contains("must all lead to the same Join")),
            "{:?}",
            p.problems()
        );
        // Every inner branch going to the outer Join: two Splits, one Join.
        p.apply(&LoopChange::Step(
            inner_split,
            StepChange::Exit(Outcome::Named("branch 2".into()), Next::Step(join)),
        ));
        assert!(
            p.problems().iter().any(|x| x.contains("both join at")),
            "{:?}",
            p.problems()
        );
        // A branch leading back to its own Split.
        let mut p = plan.clone();
        p.apply(&LoopChange::Step(implement, StepChange::Decides(true)));
        p.apply(&LoopChange::Step(
            implement,
            StepChange::Exit(Outcome::Fail, Next::Step(plan.steps[1].id)),
        ));
        assert!(
            p.problems().iter().any(|x| x.contains("leads back to")),
            "{:?}",
            p.problems()
        );
    }

    #[test]
    fn loaded_runs_follow_their_worktrees_new_ids() {
        use crate::model::WorktreeId;
        let mut run = LoopRun {
            placement: Placement {
                swarm: None,
                worktree: Some(WorktreeId(1)),
            },
            made: vec![WorktreeId(2), WorktreeId(9)],
            tokens: vec![Token {
                placement: Some(Placement {
                    swarm: None,
                    worktree: Some(WorktreeId(2)),
                }),
                outer: vec![Frame {
                    placement: Some(Placement {
                        swarm: None,
                        worktree: Some(WorktreeId(1)),
                    }),
                    ..Frame::default()
                }],
                ..Token::default()
            }],
            ..LoopRun::default()
        };
        run.remap_worktrees(|w| match w.0 {
            1 => Some(WorktreeId(5)),
            2 => Some(WorktreeId(6)),
            _ => None,
        });
        assert_eq!(run.placement.worktree, Some(WorktreeId(5)));
        assert_eq!(
            run.tokens[0].placement.unwrap().worktree,
            Some(WorktreeId(6))
        );
        assert_eq!(
            run.tokens[0].outer[0].placement.unwrap().worktree,
            Some(WorktreeId(5))
        );
        assert_eq!(run.made, vec![WorktreeId(6)]);
    }

    #[test]
    fn unwired_outcomes_show_as_ports_and_badges() {
        let (mut plan, [_, _, _, _, join, check]) = parallel_plan(JoinWait::All);
        plan.apply(&LoopChange::Step(check, StepChange::Unwire(Outcome::Fail)));
        assert_eq!(plan.step(check).unwrap().next(&Outcome::Fail), None);
        let graph = plan.graph("goal");
        let card = graph.steps.iter().find(|s| s.id == check.0).unwrap();
        let fail = card
            .ports
            .iter()
            .find(|p| p.outcome == Outcome::Fail)
            .unwrap();
        assert_eq!(fail.to, None, "an unwired port");
        assert_eq!(card.problems.len(), 1, "{:?}", card.problems);
        assert!(card.problems[0].contains("nowhere to go"));
        let join_card = graph.steps.iter().find(|s| s.id == join.0).unwrap();
        assert!(join_card.problems.is_empty());
        assert_eq!(
            join_card
                .ports
                .iter()
                .map(|p| p.label.as_str())
                .collect::<Vec<_>>(),
            vec!["joined", "a branch failed"]
        );
        // Wiring it again (as a drop does) clears the badge.
        plan.apply(&LoopChange::Step(
            check,
            StepChange::Exit(Outcome::Fail, Next::Finish),
        ));
        assert!(
            plan.step_problems().is_empty(),
            "{:?}",
            plan.step_problems()
        );
    }

    #[test]
    fn a_branch_that_leaves_for_done_stops_the_others() {
        let (mut plan, [_, _, implement, _, join, _]) = parallel_plan(JoinWait::All);
        // Done when its reply has the marker; else on to the Join.
        plan.apply(&LoopChange::Step(implement, StepChange::Decides(true)));
        plan.apply(&LoopChange::Step(
            implement,
            StepChange::Exit(Outcome::Pass, Next::Finish),
        ));
        plan.apply(&LoopChange::Step(
            implement,
            StepChange::Exit(Outcome::Fail, Next::Step(join)),
        ));
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        tick(&mut board, &e);
        let now = working(&board, swarm);
        let code = now.iter().find(|(l, _)| l == "code").unwrap().1.clone();
        let tests = now.iter().find(|(l, _)| l == "tests").unwrap().1.clone();
        reply(&mut board, &code, DEFAULT_MARKER);
        let effects = tick(&mut board, &e);
        assert!(effects.iter().any(|e| matches!(e, LoopEffect::Agent(AgentCommand::Interrupt { target }) if *target == tests)));
        let run = board.swarm(swarm).unwrap().run.as_ref().unwrap();
        assert_eq!(run.state, RunState::Finished(FinishReason::Completed));
        assert_eq!(run.tokens.len(), 1);
    }

    #[test]
    fn parallel_branches_need_a_join_and_steps_of_their_own() {
        let (plan, [_, split, implement, tests, join, check]) = parallel_plan(JoinWait::All);
        let problems = |f: &dyn Fn(&mut LoopPlan)| {
            let mut p = plan.clone();
            f(&mut p);
            p.problems()
        };
        let has = |ps: Vec<String>, what: &str| {
            assert!(ps.iter().any(|p| p.contains(what)), "{what}: {ps:?}");
        };
        // Both branches run Implement.
        has(
            problems(&|p| {
                p.apply(&LoopChange::Step(
                    split,
                    StepChange::Exit(Outcome::Named("tests".into()), Next::Step(implement)),
                ))
            }),
            "both run “Implement”",
        );
        // A branch that never reaches the Join.
        has(
            problems(&|p| {
                p.apply(&LoopChange::Step(
                    tests,
                    StepChange::Exit(Outcome::Pass, Next::Finish),
                ))
            }),
            "branch “tests” never reaches a Join",
        );
        // Several agents, a merge, or another Split inside a branch are fine.
        for kind in [NewStep::Judge, NewStep::Merge, NewStep::Parallel] {
            let mut p = plan.clone();
            p.apply(&LoopChange::Step(implement, StepChange::Workers(3)));
            p.apply(&LoopChange::InsertStep {
                from: implement,
                outcome: Outcome::Pass,
                kind,
            });
            assert!(p.problems().is_empty(), "{kind:?}: {:?}", p.problems());
        }
        // Something else leading into the Join.
        has(
            problems(&|p| {
                p.apply(&LoopChange::Step(
                    check,
                    StepChange::Exit(Outcome::Fail, Next::Step(join)),
                ))
            }),
            "from outside “Split”'s branches",
        );
        // Branch names: renames keep their exits; one name isn't enough.
        let mut p = plan.clone();
        p.apply(&LoopChange::Step(
            split,
            StepChange::Lanes(vec!["impl".into(), "tests".into()]),
        ));
        assert_eq!(
            p.step(split).unwrap().next(&Outcome::Named("impl".into())),
            Some(Next::Step(implement))
        );
        assert!(p.problems().is_empty(), "{:?}", p.problems());
        p.apply(&LoopChange::Step(
            split,
            StepChange::Lanes(vec!["only".into()]),
        ));
        assert_eq!(p.step(split).unwrap().outcomes().len(), 2, "kept two");
        // Saved and loaded.
        let back: LoopPlan = toml::from_str(&toml::to_string(&plan).unwrap()).unwrap();
        assert_eq!(back, plan);
    }

    /// A tiny deterministic random source for the fuzz test.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
    }

    /// A random plan: random steps (sometimes a Split ‖ Join), every
    /// outcome wired somewhere random.
    fn random_plan(rng: &mut Rng) -> LoopPlan {
        let mut plan = LoopPlan::default();
        plan.apply(&LoopChange::MaxIterations(1 + rng.below(4) as u32));
        plan.apply(&LoopChange::Budget(None));
        plan.apply(&LoopChange::TimeLimit(None));
        if rng.below(2) == 0 {
            plan.apply(&LoopChange::MaxAgents(Some(1 + rng.below(2) as u32)));
        }
        let first = plan.steps[0].id;
        plan.apply(&LoopChange::Step(
            first,
            StepChange::Decides(rng.below(2) == 0),
        ));
        for _ in 0..(1 + rng.below(7)) {
            let from = plan.steps[rng.below(plan.steps.len())].clone();
            let outcomes = from.outcomes();
            let outcome = outcomes[rng.below(outcomes.len())].clone();
            let kind = NewStep::ALL[rng.below(NewStep::ALL.len())];
            plan.apply(&LoopChange::InsertStep {
                from: from.id,
                outcome,
                kind,
            });
        }
        // Often a Split inside a branch, or another step there.
        for _ in 0..rng.below(3) {
            let splits: Vec<Step> = plan
                .steps
                .iter()
                .filter(|s| matches!(s.work, StepWork::Split { .. }))
                .cloned()
                .collect();
            if splits.is_empty() {
                break;
            }
            let split = &splits[rng.below(splits.len())];
            let lanes = split.outcomes();
            let kind = [
                NewStep::Parallel,
                NewStep::Merge,
                NewStep::Judge,
                NewStep::Agent,
            ][rng.below(4)];
            plan.apply(&LoopChange::InsertStep {
                from: split.id,
                outcome: lanes[rng.below(lanes.len())].clone(),
                kind,
            });
        }
        let ids: Vec<StepId> = plan.steps.iter().map(|s| s.id).collect();
        // Rewiring breaks most plans with branches; do less of it there.
        let rewire = if plan.fans_out() || ids.len() > 6 {
            6
        } else {
            3
        };
        for step in plan.steps.clone() {
            if let StepWork::Check { command, .. } = &step.work {
                let command = if command.is_empty() { "true" } else { command };
                plan.apply(&LoopChange::Step(
                    step.id,
                    StepChange::Command(command.into()),
                ));
                plan.apply(&LoopChange::Approve(command.into()));
            }
            if matches!(step.work, StepWork::Agent { .. }) && rng.below(4) == 0 {
                plan.apply(&LoopChange::Step(step.id, StepChange::Workers(2)));
            }
            if matches!(step.work, StepWork::Judge { .. } | StepWork::Human { .. })
                && rng.below(2) == 0
            {
                plan.apply(&LoopChange::Step(
                    step.id,
                    StepChange::Options(vec!["other".into()]),
                ));
            }
            // Rewire some exits anywhere.
            for outcome in plan.step(step.id).unwrap().outcomes() {
                if rng.below(rewire) == 0 {
                    let to = if rng.below(4) == 0 {
                        Next::Finish
                    } else {
                        Next::Step(ids[rng.below(ids.len())])
                    };
                    plan.apply(&LoopChange::Step(
                        step.id,
                        StepChange::Exit(outcome.clone(), to),
                    ));
                }
                if rng.below(4) == 0 {
                    plan.apply(&LoopChange::Step(
                        step.id,
                        StepChange::Max(outcome, Some(1 + rng.below(2) as u32)),
                    ));
                }
            }
        }
        plan
    }

    /// Random plans with random outcomes (and restarts): every run the plan
    /// check accepts ends (never hangs with nothing to wait for), within its
    /// guards, and never panics.
    #[test]
    fn random_plans_always_end_within_their_guards() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let (defaults, cwd) = env(0);
        let e = penv(&defaults, &cwd);
        let (mut ran, mut parallel, mut nested, mut restarts) = (0, 0, 0, 0);
        for case in 0..6000 {
            let plan = random_plan(&mut rng);
            if !plan.problems().is_empty() {
                continue;
            }
            ran += 1;
            let splits = plan
                .steps
                .iter()
                .filter(|s| matches!(s.work, StepWork::Split { .. }))
                .count();
            if splits > 0 {
                parallel += 1;
            }
            let inside = plan.steps.iter().any(|outer| {
                outer.outcomes().iter().any(|lane| {
                    matches!(outer.work, StepWork::Split { .. })
                        && outer.next(lane).is_some_and(|start| {
                            plan.branch_region(start).0.iter().any(|id| {
                                matches!(
                                    plan.step(*id).map(|s| &s.work),
                                    Some(StepWork::Split { .. })
                                )
                            })
                        })
                })
            });
            if splits > 1 && inside {
                nested += 1;
            }
            let max_iterations = plan.guards.max_iterations;
            let (mut board, swarm) = board_with_swarm();
            board.add_worktree("/repo".into(), "main".into());
            board.swarm_mut(swarm).unwrap().plan = plan.clone();
            let mut pending = control(&mut board, swarm, LoopControl::Start, &e).unwrap();
            let mut steps = 0;
            loop {
                steps += 1;
                assert!(steps < 5000, "case {case} doesn't end: {plan:#?}");
                let run = board.swarm(swarm).unwrap().run.clone().unwrap();
                if matches!(run.state, RunState::Finished(_)) {
                    assert!(run.iteration <= max_iterations, "case {case}");
                    assert!(
                        run.visits.iter().all(|(_, n)| *n <= max_iterations),
                        "case {case}"
                    );
                    assert!(
                        run.active().is_empty() && run.asking().is_none(),
                        "case {case}"
                    );
                    break;
                }
                // Answer whatever the run waits on, at random.
                let mut progressed = false;
                for effect in std::mem::take(&mut pending) {
                    progressed = true;
                    match effect {
                        LoopEffect::RunCheck {
                            swarm,
                            iteration,
                            step,
                            token,
                            key,
                            ..
                        } => {
                            let ok = rng.below(2) == 0;
                            pending.extend(check_done(
                                &mut board,
                                CheckReport {
                                    swarm,
                                    iteration,
                                    step,
                                    token,
                                    key,
                                    ok,
                                    code: Some(if ok { 0 } else { 1 }),
                                    output: String::new(),
                                },
                                &e,
                            ));
                        }
                        LoopEffect::Merge {
                            swarm,
                            iteration,
                            step,
                            token,
                            branches,
                            into_branch,
                            ..
                        } => {
                            let result = if rng.below(4) == 0 {
                                Err("conflict".into())
                            } else {
                                Ok(())
                            };
                            pending.extend(merge_done(
                                &mut board,
                                MergeReport {
                                    swarm,
                                    iteration,
                                    step,
                                    token,
                                    branches,
                                    into_branch,
                                    result,
                                },
                                &e,
                            ));
                        }
                        LoopEffect::Jev { .. } | LoopEffect::Agent(_) => {}
                    }
                }
                let run = board.swarm(swarm).unwrap().run.clone().unwrap();
                for active in run.active() {
                    let text = match (active.role, rng.below(4)) {
                        (Role::Judge, 0) => "VERDICT: PASS",
                        (Role::Judge, 1) => "VERDICT: other",
                        (Role::Judge, _) => "VERDICT: FAIL\nFEEDBACK: no",
                        (_, 0) => DEFAULT_MARKER,
                        _ => "worked",
                    };
                    reply(&mut board, &active.target, text);
                    progressed = true;
                }
                if run.awaiting_approval().is_some() {
                    pending.extend(control(&mut board, swarm, LoopControl::Approve, &e).unwrap());
                    progressed = true;
                }
                if run.asking().is_some() {
                    let pick = ["pass", "fail", "other"][rng.below(3)];
                    pending.extend(
                        human_done(&mut board, swarm, accept(pick, ""), &e).unwrap_or_default(),
                    );
                    progressed = true;
                }
                pending.extend(tick(&mut board, &e));
                // Now and then the app quits (what was in flight is lost) and
                // comes back: save, load, Resume.
                let live = board.swarm(swarm).unwrap().run.clone().unwrap();
                if !matches!(live.state, RunState::Finished(_)) && rng.below(25) == 0 {
                    restarts += 1;
                    pending.clear();
                    let s = board.swarm_mut(swarm).unwrap();
                    let mut saved: LoopRun =
                        toml::from_str(&toml::to_string(&live).unwrap()).unwrap();
                    settle_after_load(&mut s.plan, Some(&mut saved));
                    s.run = Some(saved);
                    pending.extend(control(&mut board, swarm, LoopControl::Resume, &e).unwrap());
                    progressed = true;
                }
                let still = board.swarm(swarm).unwrap().run.clone().unwrap();
                assert!(
                    progressed || !pending.is_empty() || still != run,
                    "case {case} is stuck waiting on nothing: {still:#?}\n{plan:#?}"
                );
            }
        }
        assert!(ran > 300, "only {ran} plans were valid");
        assert!(parallel > 50, "only {parallel} had parallel branches");
        assert!(nested > 10, "only {nested} had a split inside a branch");
        assert!(restarts > 50, "only {restarts} restarts");
    }

    #[test]
    fn cleanup_removes_branch_and_join_worktrees_and_keeps_the_joined_branch() {
        let (plan, [_, _, _, _, join, check]) = parallel_plan(JoinWait::All);
        let (mut board, swarm) = board_with_swarm();
        board.swarm_mut(swarm).unwrap().plan = plan;
        let (defaults, cwd) = env(0);
        let make = |name: &str, _: Option<&str>| {
            Ok((
                format!("/r/.claude/worktrees/{name}"),
                format!("overhead/{name}"),
            ))
        };
        let e = LoopEnv {
            make_worktree: &make,
            ..penv(&defaults, &cwd)
        };
        let (t, _) = started_prompt(control(&mut board, swarm, LoopControl::Start, &e).unwrap());
        reply(&mut board, &t, "SPEC");
        tick(&mut board, &e);
        for (_, t) in working(&board, swarm) {
            reply(&mut board, &t, "done");
        }
        let effects = tick(&mut board, &e);
        let Some(LoopEffect::Merge {
            token,
            branches,
            into_branch,
            ..
        }) = effects.into_iter().next()
        else {
            panic!("expected the join's merge");
        };
        merge_done(
            &mut board,
            MergeReport {
                swarm,
                iteration: 1,
                step: join,
                token,
                branches,
                into_branch,
                result: Ok(()),
            },
            &e,
        );
        check_done(
            &mut board,
            CheckReport {
                swarm,
                iteration: 1,
                step: check,
                token,
                key: 0,
                ok: true,
                code: Some(0),
                output: String::new(),
            },
            &e,
        );
        assert_eq!(
            state(&board, swarm),
            RunState::Finished(FinishReason::Completed)
        );
        let plan = cleanup_plan(&board, swarm).unwrap();
        assert_eq!(plan.keep.as_deref(), Some("overhead/loop-1-1-join"));
        let mut paths: Vec<_> = plan
            .worktrees
            .iter()
            .map(|(p, _, del)| (p.as_str(), *del))
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                ("/r/.claude/worktrees/loop-1-1-code", false),
                ("/r/.claude/worktrees/loop-1-1-join", false),
                ("/r/.claude/worktrees/loop-1-1-tests", false),
            ]
        );
    }

    #[test]
    fn the_bar_edits_what_a_step_is_about() {
        let plan = crate::loop_library::from_json(
            &serde_json::json!({"steps": [
                {"id": "work", "kind": "agent", "prompt": "x"},
                {"id": "split", "kind": "split", "lanes": ["a", "b"],
                 "exits": {"a": "join", "b": "join"}},
                {"id": "join", "kind": "join", "exits": {"pass": "test"}},
                {"id": "test", "kind": "check", "command": "make test"}
            ]}),
            &LoopPlan::default(),
        )
        .unwrap();
        let field = |i: usize| main_text_field(plan.steps.get(i));
        let id = |i: usize| plan.steps[i].id;
        assert_eq!(main_text_field(None), TextField::Goal);
        assert_eq!(field(0), TextField::StepPrompt(id(0)));
        assert_eq!(field(1), TextField::StepLanes(id(1)));
        assert_eq!(field(2), TextField::StepTitle(id(2)));
        assert_eq!(field(3), TextField::StepCommand(id(3)));
    }
}
