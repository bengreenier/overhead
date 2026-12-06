//! The metadata model: a second, small model that keeps the board's words
//! up to date (session titles, branch and swarm names, status labels, a
//! summary note) while the agents do the work. Claude Code names sessions
//! with its own small model through the same endpoint as everything else,
//! so "Claude works, a local model names" can't be set up inside it: the
//! app makes these calls itself.
//!
//! One protocol: Anthropic's Messages API (`POST <base>/v1/messages`),
//! which Anthropic, Ollama (≥ 0.14) and most gateways serve. Pure except
//! [`ask`]; the workspace decides when to run what (`meta_jobs`).

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{
    Board, EntryKind, ReasoningNode, SessionBody, SessionId, Subject, SwarmId, Target,
};

/// Who keeps names and labels up to date (Settings → Agents).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    /// The agents (Claude Code's own titles); no metadata model.
    #[default]
    Agent,
    /// Ollama on this machine.
    Local,
    /// Anthropic's API (e.g. Haiku).
    Anthropic,
    /// Any endpoint serving the Messages API (`meta_endpoint`).
    Custom,
}

impl Provider {
    pub const ALL: [Provider; 4] = [
        Provider::Agent,
        Provider::Local,
        Provider::Anthropic,
        Provider::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Provider::Agent => "The agents",
            Provider::Local => "Local model (Ollama)",
            Provider::Anthropic => "Anthropic",
            Provider::Custom => "Custom endpoint",
        }
    }

    fn default_endpoint(self) -> &'static str {
        match self {
            Provider::Local => "http://localhost:11434",
            Provider::Anthropic => "https://api.anthropic.com",
            Provider::Agent | Provider::Custom => "",
        }
    }

    fn default_model(self) -> &'static str {
        match self {
            Provider::Local => "gemma4:latest",
            Provider::Anthropic => "claude-haiku-5-5",
            Provider::Agent | Provider::Custom => "",
        }
    }
}

/// Who picks status labels from the vocabulary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LabelPicker {
    /// Jev's typed answers (probabilities; only confident labels).
    #[default]
    Jev,
    /// The metadata model, with a constrained prompt.
    MetadataModel,
}

impl LabelPicker {
    pub const ALL: [LabelPicker; 2] = [LabelPicker::Jev, LabelPicker::MetadataModel];

    pub fn label(self) -> &'static str {
        match self {
            LabelPicker::Jev => "The yes/no judge (Jev)",
            LabelPicker::MetadataModel => "The metadata model",
        }
    }
}

/// Where and how to reach the metadata model.
#[derive(Clone, Debug, PartialEq)]
pub struct MetaConfig {
    pub endpoint: String,
    pub model: String,
    pub api_key: Option<String>,
}

impl MetaConfig {
    /// `None` when it's off or has nowhere to go. The key comes from the
    /// environment only: `OVERHEAD_META_API_KEY`, else (Anthropic)
    /// `ANTHROPIC_API_KEY`.
    pub fn resolve(provider: Provider, endpoint: &str, model: &str) -> Option<Self> {
        if provider == Provider::Agent {
            return None;
        }
        let pick = |set: &str, default: &str| {
            let v = set.trim();
            if v.is_empty() {
                default.to_string()
            } else {
                v.to_string()
            }
        };
        let endpoint = pick(endpoint, provider.default_endpoint());
        let model = pick(model, provider.default_model());
        if endpoint.is_empty() || model.is_empty() {
            return None;
        }
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let api_key = env("OVERHEAD_META_API_KEY").or_else(|| {
            (provider == Provider::Anthropic)
                .then(|| env("ANTHROPIC_API_KEY"))
                .flatten()
        });
        Some(MetaConfig {
            endpoint: endpoint.trim_end_matches('/').to_string(),
            model,
            api_key,
        })
    }
}

/// One request: `system` + `user`, a short text answer back. Blocking (run
/// it off the UI thread).
pub fn ask(
    config: &MetaConfig,
    system: &str,
    user: &str,
    max_tokens: u32,
) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(90)))
        .http_status_as_error(false)
        .build()
        .into();
    let url = format!("{}/v1/messages", config.endpoint);
    let mut request = agent
        .post(&url)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json");
    if let Some(key) = &config.api_key {
        request = request.header("x-api-key", key);
    }
    let body = json!({
        "model": config.model,
        "max_tokens": max_tokens,
        "system": system,
        "messages": [{"role": "user", "content": user}],
        // Short answers: no reasoning first. A thinking model (gemma4,
        // qwen3) otherwise spends the small budget thinking and never
        // answers. Anthropic and Ollama both honor this.
        "thinking": {"type": "disabled"},
    });
    let mut response = request
        .send_json(&body)
        .map_err(|e| format!("Couldn't reach the metadata model at {url}: {e}"))?;
    let status = response.status();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Couldn't read the metadata model's answer: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "The metadata model answered {status}: {}",
            clip(&text, 300)
        ));
    }
    let value: Value = serde_json::from_str(&text)
        .map_err(|e| format!("The metadata model's answer isn't JSON: {e}"))?;
    answer_text(&value).ok_or_else(|| {
        format!(
            "No text in the metadata model's answer: {}",
            clip(&text, 200)
        )
    })
}

/// The text of a Messages API answer (skipping thinking blocks).
fn answer_text(value: &Value) -> Option<String> {
    value["content"]
        .as_array()?
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .map(str::trim)
        .find(|t| !t.is_empty())
        .map(String::from)
}

// --- what to ask ------------------------------------------------------------

/// A conversation as compact text for a prompt: the newest turns that fit
/// in `max` characters, oldest first.
/// A whole conversation as text (user, replies, tool calls; no thinking),
/// newest kept past `max` characters. A fresh aside session reads this
/// instead of a mid-run copy of the agent's session.
pub fn conversation_text(entries: &[&crate::model::Entry], max: usize) -> String {
    let lines: Vec<String> = entries
        .iter()
        .filter_map(|e| {
            let text = e.text.trim();
            if text.is_empty() {
                return None;
            }
            Some(match e.kind {
                EntryKind::User => format!("User: {}", clip(text, 2000)),
                EntryKind::Message => format!("Agent: {}", clip(text, 2000)),
                EntryKind::Tool => format!("Tool: {}", text.lines().next().unwrap_or("")),
                EntryKind::Thought | EntryKind::Notice => return None,
            })
        })
        .collect();
    keep_newest(lines, max)
}

/// The newest `lines` that fit in `max` characters, oldest first.
fn keep_newest(lines: Vec<String>, max: usize) -> String {
    let mut total = 0;
    let mut keep = Vec::new();
    for line in lines.into_iter().rev() {
        if total + line.len() > max && !keep.is_empty() {
            break;
        }
        total += line.len() + 1;
        keep.push(line);
    }
    keep.reverse();
    keep.join("\n")
}

/// Everything a branch shows of its current turn, from the message that
/// started it: replies, thinking, tool calls with how they went, and
/// messages still queued. An aside's copy gets this, since the session it
/// forks from may not have saved the running turn yet; the board has every
/// chunk the agent sent. Past `max` characters the oldest lines go.
pub fn turn_so_far(node: &ReasoningNode, max: usize) -> String {
    use crate::model::ToolStatus;
    let start = node
        .entries
        .iter()
        .rposition(|e| e.kind == EntryKind::User)
        .unwrap_or(0);
    let mut lines: Vec<String> = Vec::new();
    for e in &node.entries[start..] {
        let text = e.text.trim();
        if text.is_empty() {
            continue;
        }
        lines.push(match e.kind {
            EntryKind::User => format!("User: {}", clip(text, 2000)),
            EntryKind::Message => format!("You said: {}", clip(text, 2000)),
            EntryKind::Thought => format!("You thought: {}", clip(text, 1200)),
            EntryKind::Notice => format!("Note: {}", clip(text, 400)),
            EntryKind::Tool => {
                let how = match e.tool {
                    Some(ToolStatus::Pending) => "waiting",
                    Some(ToolStatus::Running) => "running",
                    Some(ToolStatus::Done) => "done",
                    Some(ToolStatus::Failed) => "failed",
                    None => "ran",
                };
                format!("Tool ({how}): {}", text.lines().next().unwrap_or(""))
            }
        });
    }
    // What it's waiting on the human for, right now.
    if let Some(p) = &node.permission {
        lines.push(format!(
            "Waiting for the human to approve: {}",
            clip(p.title.trim(), 400)
        ));
    }
    if let Some(q) = &node.question {
        lines.push(format!(
            "Waiting for the human to answer: {}",
            clip(q.message.trim(), 400)
        ));
    }
    for q in &node.queued {
        lines.push(format!(
            "Queued for your next step: {}",
            clip(q.trim(), 1000)
        ));
    }
    keep_newest(lines, max)
}

pub fn transcript(nodes: &[&ReasoningNode], max: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    for node in nodes {
        for e in &node.entries {
            let who = match e.kind {
                EntryKind::User => "User",
                EntryKind::Message => "Agent",
                EntryKind::Tool => "Tool",
                EntryKind::Thought | EntryKind::Notice => continue,
            };
            let text = e.text.trim();
            if text.is_empty() {
                continue;
            }
            let text = if e.kind == EntryKind::Tool {
                text.lines().next().unwrap_or("").to_string()
            } else {
                clip(text, 1200)
            };
            lines.push(format!("{who}: {text}"));
        }
    }
    let mut total = 0;
    let mut keep = Vec::new();
    for line in lines.into_iter().rev() {
        if total + line.len() > max && !keep.is_empty() {
            break;
        }
        total += line.len() + 1;
        keep.push(line);
    }
    keep.reverse();
    keep.join("\n")
}

pub const TITLE_SYSTEM: &str = "You name coding-agent conversations for a dashboard. \
Reply with only a title: 3 to 6 plain words saying what the work is about, in sentence case. \
No quotes, no punctuation at the end, no tool or function names, no underscores.";

pub const BRANCH_SYSTEM: &str = "You name branches of a coding-agent conversation. A branch \
continues the same work in a different direction. Reply with only a name: 2 to 5 plain words \
saying what this branch does differently, in sentence case. No quotes, no punctuation at the end.";

pub const SWARM_SYSTEM: &str = "You name groups of coding agents working toward one goal. \
Reply with only a short name: 1 to 3 lowercase words joined by hyphens, like auth-rewrite.";

pub const SUMMARY_SYSTEM: &str = "You keep a short status note for a coding-agent conversation. \
Reply with 2 to 4 short plain sentences: what has been done, where it stands now, and what is \
next or blocking. No headings, no lists, no preamble.";

/// The labels prompt: pick from `vocabulary` only.
pub fn labels_system(vocabulary: &[String]) -> String {
    format!(
        "You tag coding-agent conversations with status labels for a dashboard. The only labels \
         you may use are: {}. Reply with the labels that clearly apply now, comma-separated, or \
         with the word none. Nothing else.",
        vocabulary.join(", ")
    )
}

/// A one-line name from a model's answer: first line, quotes and markdown
/// and trailing punctuation gone, `_` as spaces, at most `max_words`.
pub fn clean_name(answer: &str, max_words: usize) -> Option<String> {
    let line = answer
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())?
        .trim_start_matches(['#', '*', '-', ' '])
        .trim_start_matches("Title:")
        .trim_start_matches("Name:")
        .trim();
    let line = line
        .replace('_', " ")
        .replace(['"', '“', '”', '`', '*'], "");
    let words: Vec<&str> = line.split_whitespace().take(max_words).collect();
    let name = words.join(" ");
    let name = name
        .trim_end_matches(['.', ',', ';', ':', '!', '?', '\''])
        .trim();
    (!name.is_empty() && name.chars().count() <= 60).then(|| {
        let mut c = name.chars();
        match c.next() {
            Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
            None => String::new(),
        }
    })
}

/// A swarm name: lowercase words joined by hyphens.
pub fn clean_swarm_name(answer: &str) -> Option<String> {
    let line = answer.lines().map(str::trim).find(|l| !l.is_empty())?;
    let words: Vec<String> = line
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(3)
        .map(String::from)
        .collect();
    (!words.is_empty()).then(|| words.join("-"))
}

/// The labels in an answer that are in `vocabulary` (its spelling).
pub fn parse_labels(answer: &str, vocabulary: &[String]) -> Vec<String> {
    let answer = answer.to_lowercase();
    vocabulary
        .iter()
        .filter(|label| {
            answer.split([',', '\n', ';']).any(|part| {
                part.trim().trim_matches(['.', '"', '\'', '*', '-', ' ']) == label.to_lowercase()
            })
        })
        .cloned()
        .collect()
}

/// A summary note from an answer (trimmed, capped).
pub fn clean_summary(answer: &str) -> Option<String> {
    let text = answer.trim();
    (!text.is_empty()).then(|| clip(text, 600))
}

/// Jev's request for status labels: one yes/no question per label.
pub fn jev_labels_request(transcript: &str, vocabulary: &[String], model: &str) -> Value {
    let questions: serde_json::Map<String, Value> = vocabulary
        .iter()
        .enumerate()
        .map(|(i, label)| {
            (
                format!("l{i}"),
                json!({
                    "type": "noul",
                    "instructions": format!("Does the status label \"{label}\" clearly apply to this coding-agent conversation right now?"),
                    "criteria": {
                        "true": format!("\"{label}\" describes where the work stands now."),
                        "false": format!("\"{label}\" doesn't describe it, or it's unclear."),
                    }
                }),
            )
        })
        .collect();
    json!({ "state": transcript, "model": model, "questions": questions })
}

/// The labels Jev is confident about (p ≥ `at`).
pub fn jev_labels(response: &Value, vocabulary: &[String], at: f64) -> Result<Vec<String>, String> {
    let answers = response
        .get("answers")
        .ok_or_else(|| format!("No answers from Jev: {}", clip(&response.to_string(), 200)))?;
    Ok(vocabulary
        .iter()
        .enumerate()
        .filter(|(i, _)| {
            answers[format!("l{i}")]["noul"]
                .as_f64()
                .is_some_and(|p| p >= at)
        })
        .map(|(_, l)| l.clone())
        .collect())
}

// --- what to run ------------------------------------------------------------

/// What the metadata model has done, so it neither repeats itself nor
/// overrides people. Saved with the board.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MetaState {
    /// Named by a person (Rename…): never renamed by the model.
    #[serde(default)]
    pub human_named: Vec<Subject>,
    /// Sessions titled, and how many user turns they had then.
    #[serde(default)]
    pub titled: Vec<(SessionId, usize)>,
    /// Branches named.
    #[serde(default)]
    pub named_branches: Vec<Target>,
    /// Swarms named.
    #[serde(default)]
    pub named_swarms: Vec<SwarmId>,
    /// Sessions whose note the model keeps (a person's note isn't touched).
    #[serde(default)]
    pub summarized: Vec<SessionId>,
    /// Per session: the output fingerprint labels, and the summary, last
    /// ran on (apart: one finishing mustn't skip the other).
    #[serde(default)]
    pub labeled_at: Vec<(SessionId, u64)>,
    #[serde(default)]
    pub summarized_at: Vec<(SessionId, u64)>,
    /// For periodic refresh: when each job last ran and on what, by
    /// [`Job::key`].
    #[serde(default)]
    pub refreshed: Vec<Refreshed>,
}

/// When a job last ran (unix seconds) and the fingerprint it ran on.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Refreshed {
    pub kind: u8,
    pub subject: u64,
    pub at: u64,
    pub print: u64,
}

impl MetaState {
    pub fn is_empty(&self) -> bool {
        *self == MetaState::default()
    }

    /// Remember that the job with `key` ran at `at` on `print`.
    pub fn ran(&mut self, key: (u8, u64), at: u64, print: u64) {
        let (kind, subject) = key;
        match self
            .refreshed
            .iter_mut()
            .find(|r| (r.kind, r.subject) == key)
        {
            Some(r) => {
                r.at = at;
                r.print = print;
            }
            None => self.refreshed.push(Refreshed {
                kind,
                subject,
                at,
                print,
            }),
        }
    }
}

/// One thing to ask for.
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    /// Title session (it has `turns` user turns now).
    Title {
        session: SessionId,
        turns: usize,
        print: u64,
        transcript: String,
    },
    BranchName {
        branch: Target,
        print: u64,
        transcript: String,
    },
    SwarmName {
        swarm: SwarmId,
        print: u64,
        goal: String,
    },
    Labels {
        session: SessionId,
        print: u64,
        transcript: String,
    },
    Summary {
        session: SessionId,
        print: u64,
        transcript: String,
    },
}

impl Job {
    /// What it's about (one job per subject at a time).
    pub fn key(&self) -> (u8, u64) {
        match self {
            Job::Title { session, .. } => (0, session.0),
            Job::BranchName { branch, .. } => branch_key(branch),
            Job::SwarmName { swarm, .. } => (2, swarm.0),
            Job::Labels { session, .. } => (3, session.0),
            Job::Summary { session, .. } => (4, session.0),
        }
    }
}

impl Job {
    /// The fingerprint of what it ran on.
    pub fn print(&self) -> u64 {
        match self {
            Job::Title { print, .. }
            | Job::BranchName { print, .. }
            | Job::SwarmName { print, .. }
            | Job::Labels { print, .. }
            | Job::Summary { print, .. } => *print,
        }
    }
}

fn branch_key(branch: &Target) -> (u8, u64) {
    (1, branch.session.0 << 20 | branch.node.0)
}

/// Which jobs are on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Jobs {
    pub names: bool,
    pub labels: bool,
    pub summary: bool,
    /// Periodic refresh, if on.
    pub refresh: Option<Refresh>,
}

/// Periodic refresh: anything whose conversation (or swarm goal) changed
/// since its job last ran is redone once `every` seconds have passed, also
/// while agents are working. Without it, jobs run only at turn ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Refresh {
    /// Unix seconds.
    pub now: u64,
    pub every: u64,
}

/// What's worth asking now (every job; the app takes a few at a time with
/// [`next_jobs`]). Only sessions whose agents are all at rest (a turn ended)
/// are looked at, so it runs at turn ends, not mid-stream.
#[cfg(test)]
pub fn meta_jobs(board: &Board, state: &MetaState, jobs: Jobs) -> Vec<Job> {
    next_jobs(board, state, jobs, usize::MAX, &|_| false)
}

/// Up to `limit` jobs to start now, skipping subjects `busy` says are in
/// flight. Cheap enough for the UI thread on any board: finding work only
/// counts and hashes; transcripts are built for the jobs returned.
pub fn next_jobs(
    board: &Board,
    state: &MetaState,
    jobs: Jobs,
    limit: usize,
    busy: &dyn Fn((u8, u64)) -> bool,
) -> Vec<Job> {
    let mut out = find_jobs(board, state, jobs, limit, busy);
    for job in &mut out {
        fill_transcript(board, job);
    }
    out
}

/// "Update this note now" for `session`: its summary (and labels, with
/// `labels`) jobs, ready to send, whatever the interval says. Why not, when
/// there's nothing to do.
pub fn jobs_now(
    board: &Board,
    state: &MetaState,
    session: SessionId,
    labels: bool,
) -> Result<Vec<Job>, &'static str> {
    let Some(SessionBody::Agent(agent)) = board.session(session).map(|s| &s.body) else {
        return Err("Only agent sessions have notes.");
    };
    let path = active_path(&agent.root);
    let replied = path
        .iter()
        .flat_map(|n| &n.entries)
        .any(|e| e.kind == EntryKind::Message && !e.text.trim().is_empty());
    if !replied {
        return Err("Nothing to sum up yet: the agent hasn't replied.");
    }
    // A note a person wrote stays theirs (the model only replaces its own).
    let written = board
        .annotations
        .iter()
        .any(|a| a.subject == Subject::Session(session) && !a.note.is_empty());
    if written && !state.summarized.contains(&session) {
        return Err("You wrote this note, so the metadata model leaves it. Remove it to get one.");
    }
    let print = output_print(&path);
    let mut jobs = vec![Job::Summary {
        session,
        print,
        transcript: String::new(),
    }];
    if labels {
        jobs.push(Job::Labels {
            session,
            print,
            transcript: String::new(),
        });
    }
    for job in &mut jobs {
        fill_transcript(board, job);
    }
    Ok(jobs)
}

/// The transcript a job sends (left empty while finding work).
fn fill_transcript(board: &Board, job: &mut Job) {
    let root = |session: SessionId| match &board.session(session)?.body {
        SessionBody::Agent(agent) => Some(&agent.root),
        SessionBody::Terminal(_) => None,
    };
    match job {
        Job::Title {
            session,
            transcript,
            ..
        } => {
            if let Some(root) = root(*session) {
                *transcript = self::transcript(&active_path(root), 6000);
            }
        }
        Job::BranchName {
            branch, transcript, ..
        } => {
            if let Some(node) = root(branch.session).and_then(|r| r.find(branch.node)) {
                *transcript = self::transcript(&[node], 3000);
            }
        }
        Job::Labels {
            session,
            transcript,
            ..
        } => {
            if let Some(root) = root(*session) {
                *transcript = self::transcript(&active_path(root), 6000);
            }
        }
        Job::Summary {
            session,
            transcript,
            ..
        } => {
            if let Some(root) = root(*session) {
                *transcript = self::transcript(&active_path(root), 8000);
            }
        }
        Job::SwarmName { .. } => {}
    }
}

fn find_jobs(
    board: &Board,
    state: &MetaState,
    jobs: Jobs,
    limit: usize,
    busy: &dyn Fn((u8, u64)) -> bool,
) -> Vec<Job> {
    use std::collections::{HashMap, HashSet};
    // Look-ups by id (the state's lists grow with the board).
    let human_named: HashSet<&Subject> = state.human_named.iter().collect();
    let titled: HashMap<SessionId, usize> = state.titled.iter().copied().collect();
    let named_branches: HashSet<&Target> = state.named_branches.iter().collect();
    let summarized: HashSet<SessionId> = state.summarized.iter().copied().collect();
    let labeled_at: HashMap<SessionId, u64> = state.labeled_at.iter().copied().collect();
    let summarized_at: HashMap<SessionId, u64> = state.summarized_at.iter().copied().collect();
    let refreshed: HashMap<(u8, u64), (u64, u64)> = state
        .refreshed
        .iter()
        .map(|r| ((r.kind, r.subject), (r.at, r.print)))
        .collect();
    // Due for a periodic refresh: ran before, on something else, long enough ago.
    let due = |key: (u8, u64), print: u64| match (jobs.refresh, refreshed.get(&key)) {
        (Some(r), Some(&(at, last))) => last != print && r.now >= at.saturating_add(r.every),
        _ => false,
    };
    let refreshing = jobs.refresh.is_some();
    let noted: HashSet<Subject> = board
        .annotations
        .iter()
        .filter(|a| !a.note.is_empty())
        .map(|a| a.subject)
        .collect();
    let mut out = Vec::new();
    let push = |out: &mut Vec<Job>, job: Job| {
        if out.len() < limit && !busy(job.key()) {
            out.push(job);
        }
    };
    for session in &board.sessions {
        if out.len() >= limit {
            return out;
        }
        let SessionBody::Agent(agent) = &session.body else {
            continue;
        };
        // Working agents are looked at only by periodic refresh.
        let live = any_live(&agent.root);
        if live && !refreshing {
            continue;
        }
        let path = active_path(&agent.root);
        let turns = path
            .iter()
            .flat_map(|n| &n.entries)
            .filter(|e| e.kind == EntryKind::User)
            .count();
        let replied = path
            .iter()
            .flat_map(|n| &n.entries)
            .any(|e| e.kind == EntryKind::Message && !e.text.trim().is_empty());
        if !replied {
            continue;
        }
        let subject = Subject::Session(session.id);
        let print = output_print(&path);
        if jobs.names && !human_named.contains(&subject) {
            let last = titled.get(&session.id).copied();
            // At rest: the first reply, then again as the conversation grows
            // (2, 4, 8 … turns). Working: a first title, then refreshes.
            let regular = if live {
                last.is_none()
            } else {
                last.is_none_or(|t| turns >= (t * 2).max(t + 1))
            };
            if regular || due((0, session.id.0), print) {
                push(
                    &mut out,
                    Job::Title {
                        session: session.id,
                        turns,
                        print,
                        transcript: String::new(),
                    },
                );
            }
        }
        if jobs.names {
            // Forks with a made-up name ("Reply", "Proposal A", their prompt).
            agent.root.walk(&mut Vec::new(), &mut |_, node| {
                let t = Target {
                    session: session.id,
                    node: node.id,
                };
                if node.id == agent.root.id
                    || human_named.contains(&Subject::branch(&t))
                    || !node.entries.iter().any(|e| e.kind == EntryKind::Message)
                {
                    return;
                }
                let print = output_print(&[node]);
                // Named once, then again only when refresh finds it changed.
                if named_branches.contains(&t) && !due(branch_key(&t), print) {
                    return;
                }
                push(
                    &mut out,
                    Job::BranchName {
                        branch: t,
                        print,
                        transcript: String::new(),
                    },
                );
            });
        }
        // At rest: whenever the conversation changed. Working: once, then
        // refreshes.
        let changed = |at: &HashMap<SessionId, u64>| {
            if live {
                !at.contains_key(&session.id)
            } else {
                at.get(&session.id) != Some(&print)
            }
        };
        if jobs.labels && (changed(&labeled_at) || due((3, session.id.0), print)) {
            push(
                &mut out,
                Job::Labels {
                    session: session.id,
                    print,
                    transcript: String::new(),
                },
            );
        }
        if jobs.summary
            && (changed(&summarized_at) || due((4, session.id.0), print))
            && (!noted.contains(&subject) || summarized.contains(&session.id))
        {
            push(
                &mut out,
                Job::Summary {
                    session: session.id,
                    print,
                    transcript: String::new(),
                },
            );
        }
    }
    if jobs.names {
        for swarm in &board.swarms {
            if human_named.contains(&Subject::Swarm(swarm.id)) || swarm.goal.trim().is_empty() {
                continue;
            }
            let print = goal_print(&swarm.goal);
            // Placeholder names get one; a model's name follows a new goal.
            let wanted = if state.named_swarms.contains(&swarm.id) {
                due((2, swarm.id.0), print)
            } else {
                is_default_swarm_name(&swarm.name)
            };
            if wanted {
                push(
                    &mut out,
                    Job::SwarmName {
                        swarm: swarm.id,
                        print,
                        goal: swarm.goal.clone(),
                    },
                );
            }
        }
    }
    out
}

fn goal_print(goal: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    goal.trim().hash(&mut h);
    h.finish()
}

/// Start tracking, for periodic refresh, what was named, labelled or
/// summarized before it was on (or before this version): as of `now`, on
/// what's there now, so turning refresh on redoes only what changes from
/// here instead of everything at once. Returns whether anything was added.
pub fn track_existing(board: &Board, state: &mut MetaState, now: u64) -> bool {
    use std::collections::HashSet;
    let known: HashSet<(u8, u64)> = state
        .refreshed
        .iter()
        .map(|r| (r.kind, r.subject))
        .collect();
    let mut add: Vec<((u8, u64), u64)> = Vec::new();
    let path_print = |session: SessionId| match &board.session(session)?.body {
        SessionBody::Agent(agent) => Some(output_print(&active_path(&agent.root))),
        SessionBody::Terminal(_) => None,
    };
    for &(session, _) in &state.titled {
        let key = (0, session.0);
        if !known.contains(&key)
            && let Some(p) = path_print(session)
        {
            add.push((key, p));
        }
    }
    for branch in &state.named_branches {
        let key = branch_key(branch);
        if known.contains(&key) {
            continue;
        }
        let node = match board.session(branch.session).map(|s| &s.body) {
            Some(SessionBody::Agent(agent)) => agent.root.find(branch.node),
            _ => None,
        };
        if let Some(node) = node {
            add.push((key, output_print(&[node])));
        }
    }
    for swarm in &state.named_swarms {
        let key = (2, swarm.0);
        if !known.contains(&key)
            && let Some(s) = board.swarms.iter().find(|s| s.id == *swarm)
        {
            add.push((key, goal_print(&s.goal)));
        }
    }
    // Labels and summaries know what they last ran on.
    for (kind, list) in [(3u8, &state.labeled_at), (4, &state.summarized_at)] {
        for &(session, print) in list {
            if !known.contains(&(kind, session.0)) {
                add.push(((kind, session.0), print));
            }
        }
    }
    let changed = !add.is_empty();
    for (key, print) in add {
        state.ran(key, now, print);
    }
    changed
}

/// "swarm-3": the app's placeholder name.
pub fn is_default_swarm_name(name: &str) -> bool {
    name.strip_prefix("swarm-")
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn any_live(node: &ReasoningNode) -> bool {
    node.status.is_live() || !node.background.is_empty() || node.forks.iter().any(any_live)
}

/// The root and the newest fork at each level: the conversation as it
/// stands.
fn active_path(root: &ReasoningNode) -> Vec<&ReasoningNode> {
    let mut path = vec![root];
    let mut at = root;
    while let Some(next) = at.forks.iter().rev().find(|f| !f.collapsed) {
        path.push(next);
        at = next;
    }
    path
}

/// Changes whenever the conversation's text does.
fn output_print(path: &[&ReasoningNode]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for n in path {
        n.entries.len().hash(&mut h);
        if let Some(last) = n.entries.last() {
            last.text.len().hash(&mut h);
        }
    }
    h.finish()
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{cut}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentUpdate, Entry, Placement, Status};

    /// "Update this note now": a summary job (and labels) with the
    /// transcript, unless there's no reply yet or a person wrote the note.
    #[test]
    fn a_note_can_be_redone_on_demand_unless_a_person_wrote_it() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "fix the bug", "m");
        let state = MetaState::default();
        assert!(jobs_now(&board, &state, t.session, false).is_err());
        board.apply(AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Message,
            id: None,
            text: "Found it in the parser.".into(),
        });
        let jobs = jobs_now(&board, &state, t.session, true).unwrap();
        assert!(matches!(
            &jobs[..],
            [Job::Summary { transcript, .. }, Job::Labels { .. }] if transcript.contains("Found it")
        ));
        board.set_note(Subject::Session(t.session), "mine");
        assert!(jobs_now(&board, &state, t.session, false).is_err());
    }

    /// An aside's copy gets the whole current turn as the board has it.
    #[test]
    fn the_turn_so_far_has_thinking_tools_and_queued_messages() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "earlier ask", "m");
        board.apply(AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Message,
            id: None,
            text: "earlier answer".into(),
        });
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
        board.send(&t, "fix the parser");
        board.apply(AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Thought,
            id: None,
            text: "It's the tokenizer.".into(),
        });
        board.apply(AgentUpdate::ToolCall {
            target: t.clone(),
            id: "t1".into(),
            title: Some("cargo test\nmore".into()),
            status: Some(crate::model::ToolStatus::Running),
            detail: None,
        });
        board.send(&t, "and add a test");
        board.apply(AgentUpdate::PermissionRequested {
            target: t.clone(),
            request: crate::model::PermissionRequest {
                title: "cargo test".into(),
                options: Vec::new(),
            },
        });
        let text = turn_so_far(board.node(&t).unwrap(), 10_000);
        assert_eq!(
            text,
            "User: fix the parser\nYou thought: It's the tokenizer.\nTool (running): cargo test\n\
             Waiting for the human to approve: cargo test\nQueued for your next step: and add a test"
        );
        // Over the limit, the newest lines stay.
        assert!(turn_so_far(board.node(&t).unwrap(), 50).starts_with("Queued"));
    }

    #[test]
    fn names_come_out_clean() {
        assert_eq!(
            clean_name("\"Mcp__overhead__spawn_agent and wait.\"\n", 6).as_deref(),
            Some("Mcp overhead spawn agent and wait")
        );
        assert_eq!(
            clean_name("Title: refresh token rotation.", 6).as_deref(),
            Some("Refresh token rotation")
        );
        assert_eq!(clean_name("  \n", 6), None);
        assert_eq!(
            clean_swarm_name("Auth Rewrite!").as_deref(),
            Some("auth-rewrite")
        );
        assert!(is_default_swarm_name("swarm-12") && !is_default_swarm_name("auth-rewrite"));
    }

    #[test]
    fn labels_only_from_the_vocabulary() {
        let vocab: Vec<String> = ["blocked", "needs review", "done"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            parse_labels("Needs review, shipped", &vocab),
            ["needs review"]
        );
        assert!(parse_labels("none", &vocab).is_empty());
        let response =
            json!({"answers": {"l0": {"noul": 0.9}, "l1": {"noul": 0.4}, "l2": {"noul": 0.75}}});
        assert_eq!(
            jev_labels(&response, &vocab, 0.7).unwrap(),
            ["blocked", "done"]
        );
        let req = jev_labels_request("User: hi", &vocab, "jev-latest");
        assert_eq!(req["questions"]["l1"]["type"], "noul");
    }

    #[test]
    fn answers_skip_thinking_blocks() {
        let v = json!({"content": [{"type": "thinking", "thinking": "hmm"}, {"type": "text", "text": " Token refresh "}]});
        assert_eq!(answer_text(&v).as_deref(), Some("Token refresh"));
    }

    #[test]
    fn jobs_run_at_turn_ends_and_respect_people() {
        let mut board = Board::default();
        let t =
            board.create_agent_session(Placement::default(), "Make the refresh single-flight", "m");
        let jobs = Jobs {
            names: true,
            labels: true,
            summary: true,
            refresh: None,
        };
        // Still working: nothing.
        assert!(meta_jobs(&board, &MetaState::default(), jobs).is_empty());
        board.apply(AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Message,
            id: Some("m".into()),
            text: "Done: one shared future per token.".into(),
        });
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
        let all = meta_jobs(&board, &MetaState::default(), jobs);
        assert!(all.iter().any(|j| matches!(j, Job::Title { turns: 1, .. })));
        // The app takes what it has room for, skipping what's in flight,
        // with the same transcripts.
        let next = next_jobs(&board, &MetaState::default(), jobs, 1, &|k| {
            k == all[0].key()
        });
        assert_eq!(next, vec![all[1].clone()]);
        assert!(
            matches!(&next[0], Job::Labels { transcript, .. } | Job::Summary { transcript, .. } | Job::Title { transcript, .. } if !transcript.is_empty())
        );
        assert!(all.iter().any(|j| matches!(j, Job::Labels { .. })));
        assert!(all.iter().any(|j| matches!(j, Job::Summary { .. })));
        // Titled at 1 turn: not again until 2.
        let mut state = MetaState {
            titled: vec![(t.session, 1)],
            ..Default::default()
        };
        if let Some(Job::Labels { print, .. }) =
            all.iter().find(|j| matches!(j, Job::Labels { .. }))
        {
            state.labeled_at.push((t.session, *print));
            // Labels done; the summary still runs.
            assert!(
                meta_jobs(&board, &state, jobs)
                    .iter()
                    .any(|j| matches!(j, Job::Summary { .. }))
            );
            state.summarized_at.push((t.session, *print));
        }
        assert!(meta_jobs(&board, &state, jobs).is_empty(), "nothing new");
        // A person's name and note stay theirs.
        let mut state = MetaState {
            human_named: vec![Subject::Session(t.session)],
            ..Default::default()
        };
        board.set_note(Subject::Session(t.session), "mine");
        let left = meta_jobs(&board, &state, jobs);
        assert!(
            !left
                .iter()
                .any(|j| matches!(j, Job::Title { .. } | Job::Summary { .. })),
            "{left:?}"
        );
        // Unless the model wrote that note.
        state.summarized.push(t.session);
        assert!(
            meta_jobs(&board, &state, jobs)
                .iter()
                .any(|j| matches!(j, Job::Summary { .. }))
        );
        // A fork with a reply gets a name once.
        let fork = board.fork_with_prompt(&t, "try a mutex instead").unwrap();
        board.apply(AgentUpdate::Chunk {
            target: fork.clone(),
            kind: EntryKind::Message,
            id: Some("f".into()),
            text: "Mutex version works.".into(),
        });
        board.apply(AgentUpdate::SetStatus {
            target: fork.clone(),
            status: Status::Waiting,
        });
        let j = meta_jobs(&board, &MetaState::default(), jobs);
        assert!(
            j.iter()
                .any(|j| matches!(j, Job::BranchName { branch, .. } if *branch == fork))
        );
        // Swarms with a placeholder name and a goal.
        let s = board.create_swarm("swarm-1");
        board.update_loop(s, &crate::loops::LoopChange::Goal("Cut cold start".into()));
        assert!(
            meta_jobs(&board, &MetaState::default(), jobs)
                .iter()
                .any(|j| matches!(j, Job::SwarmName { .. }))
        );
        let _ = Entry::new(EntryKind::User, "");
    }

    #[test]
    fn refresh_redoes_what_changed_once_the_interval_passes() {
        let say = |board: &mut Board, t: &Target, id: &str, text: &str, status| {
            board.apply(AgentUpdate::Chunk {
                target: t.clone(),
                kind: EntryKind::Message,
                id: Some(id.into()),
                text: text.into(),
            });
            board.apply(AgentUpdate::SetStatus {
                target: t.clone(),
                status,
            });
        };
        let jobs = |refresh: Option<Refresh>| Jobs {
            names: true,
            labels: true,
            summary: true,
            refresh,
        };
        let every = |now| Some(Refresh { now, every: 900 });
        let kinds = |js: &[Job]| -> Vec<u8> { js.iter().map(|j| j.key().0).collect() };

        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "Speed up cold start", "m");
        // Working, never named: refresh names it and notes it right away;
        // turn ends only waits.
        say(&mut board, &t, "a", "Profiling startup.", Status::Running);
        let state = MetaState::default();
        assert!(meta_jobs(&board, &state, jobs(None)).is_empty());
        let first = meta_jobs(&board, &state, jobs(every(1_000)));
        assert_eq!(kinds(&first), [0, 3, 4], "{first:?}");

        // Done once at t=1000 on what was there.
        let mut state = MetaState {
            titled: vec![(t.session, 1)],
            labeled_at: vec![(t.session, first[1].print())],
            summarized_at: vec![(t.session, first[2].print())],
            ..Default::default()
        };
        for j in &first {
            state.ran(j.key(), 1_000, j.print());
        }
        assert!(
            meta_jobs(&board, &state, jobs(every(5_000))).is_empty(),
            "unchanged"
        );
        // It changes while working: nothing before the interval, all three after.
        say(
            &mut board,
            &t,
            "b",
            "Lazy-loading the plugin registry.",
            Status::Running,
        );
        assert!(meta_jobs(&board, &state, jobs(every(1_899))).is_empty());
        assert_eq!(
            kinds(&meta_jobs(&board, &state, jobs(every(1_900)))),
            [0, 3, 4]
        );
        // Turn ends only: a working session is left alone.
        assert!(meta_jobs(&board, &state, jobs(None)).is_empty());

        // A model-named swarm follows a new goal; a person's name never moves.
        let s = board.create_swarm("swarm-1");
        board.update_loop(s, &crate::loops::LoopChange::Goal("Cut cold start".into()));
        let named = meta_jobs(&board, &MetaState::default(), jobs(None));
        let swarm_job = named.iter().find(|j| j.key().0 == 2).unwrap().clone();
        board.rename_swarm(s, "cold-start");
        let mut state = MetaState {
            named_swarms: vec![s],
            ..Default::default()
        };
        state.ran(swarm_job.key(), 1_000, swarm_job.print());
        let swarm_jobs = |b: &Board, st: &MetaState, now| {
            meta_jobs(b, st, jobs(every(now)))
                .into_iter()
                .filter(|j| j.key().0 == 2)
                .count()
        };
        assert_eq!(swarm_jobs(&board, &state, 9_000), 0, "same goal");
        board.update_loop(s, &crate::loops::LoopChange::Goal("Cut memory use".into()));
        assert_eq!(swarm_jobs(&board, &state, 1_100), 0, "too soon");
        assert_eq!(swarm_jobs(&board, &state, 9_000), 1);
        state.human_named.push(Subject::Swarm(s));
        assert_eq!(swarm_jobs(&board, &state, 9_000), 0, "a person's name");
    }

    #[test]
    fn refresh_starts_from_what_is_there_when_turned_on() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "Fix the flaky test", "m");
        board.apply(AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Message,
            id: Some("a".into()),
            text: "Fixed the race.".into(),
        });
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
        let jobs = Jobs {
            names: true,
            labels: false,
            summary: false,
            refresh: Some(Refresh {
                now: 50_000,
                every: 60,
            }),
        };
        // Titled by an older version: no record of when.
        let mut state = MetaState {
            titled: vec![(t.session, 1)],
            ..Default::default()
        };
        assert!(track_existing(&board, &mut state, 50_000));
        assert!(!track_existing(&board, &mut state, 50_100), "once");
        assert!(
            meta_jobs(&board, &state, jobs).is_empty(),
            "nothing changed"
        );
        board.apply(AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Message,
            id: Some("b".into()),
            text: "Also the timeout.".into(),
        });
        let later = Jobs {
            refresh: Some(Refresh {
                now: 50_060,
                every: 60,
            }),
            ..jobs
        };
        assert!(
            meta_jobs(&board, &state, later)
                .iter()
                .any(|j| matches!(j, Job::Title { .. }))
        );
    }
}
