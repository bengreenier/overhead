//! Domain model for the canvas: sessions (agent or terminal), the swarms and
//! worktrees they belong to, and the forkable reasoning tree an agent session
//! grows.
//!
//! The board only changes through its methods. User-initiated edits (send,
//! fork, choose) are methods called by workspace action handlers; output from
//! agents arrives as [`AgentUpdate`]s applied with [`Board::apply`].

use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! id_type {
    ($name:ident, $prefix:literal) => {
        #[derive(
            Clone,
            Copy,
            Debug,
            Default,
            PartialEq,
            Eq,
            Hash,
            PartialOrd,
            Ord,
            Serialize,
            Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "{}"), self.0)
            }
        }
    };
}

id_type!(SessionId, "session-");
id_type!(SwarmId, "swarm-");
id_type!(WorktreeId, "worktree-");
// Stable identity of a branch (reasoning node) for its whole life, unique
// across the board. Moving a branch (e.g. splitting one) never changes it.
// `NodeId(0)` means "not assigned yet".
id_type!(NodeId, "node-");

/// A coordinated group of agents working toward one goal.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Swarm {
    pub id: SwarmId,
    pub name: String,
    pub goal: String,
    /// How the swarm loops toward its goal (every swarm has one).
    #[serde(default)]
    pub plan: crate::loops::LoopPlan,
    /// The current or last run of the loop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<crate::loops::LoopRun>,
    /// Notes added while no run is going: the next run starts with them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loop_notes: Vec<crate::loops::LoopNote>,
}

/// A git worktree a session operates in.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Worktree {
    pub id: WorktreeId,
    pub branch: String,
    pub path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Status {
    Idle,
    Running,
    /// The turn ended; the agent is waiting for the human's next message.
    Waiting,
    /// Mid-turn, blocked on a permission decision from the human.
    Blocked,
    Done,
    Failed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Idle => "idle",
            Status::Running => "running",
            // The canvas, the top bar ("2 need input") and the reply bar
            // all say it the same way.
            Status::Waiting => "needs input",
            Status::Blocked => "needs approval",
            Status::Done => "done",
            Status::Failed => "failed",
        }
    }

    pub fn is_live(self) -> bool {
        matches!(self, Status::Running)
    }

    /// Waiting on the human: either for a reply or for an approval.
    pub fn needs_input(self) -> bool {
        matches!(self, Status::Waiting | Status::Blocked)
    }
}

/// [`ReasoningNode::needs_input`] from a status and background-task count.
pub fn waits_on_human(status: Status, background: usize) -> bool {
    match status {
        Status::Waiting => background == 0,
        _ => status.needs_input(),
    }
}

/// Something that lives on the canvas. Agents and terminals share placement
/// (swarm / worktree) and status so they cluster together; only the body
/// differs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub title: String,
    pub status: Status,
    pub swarm: Option<SwarmId>,
    pub worktree: Option<WorktreeId>,
    pub body: SessionBody,
    /// Kept first in its group, wherever the rest are moved (⌘K "Pin").
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

impl Session {
    pub fn kind(&self) -> SessionKind {
        match self.body {
            SessionBody::Agent(_) => SessionKind::Agent,
            SessionBody::Terminal(_) => SessionKind::Terminal,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SessionKind {
    Agent,
    Terminal,
}

impl SessionKind {
    pub fn label(self) -> &'static str {
        match self {
            SessionKind::Agent => "Agents",
            SessionKind::Terminal => "Terminals",
        }
    }
}

// Few, long-lived sessions: boxing the agent body isn't worth the churn.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SessionBody {
    Agent(AgentBody),
    Terminal(TerminalBody),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentBody {
    pub model: String,
    /// The trunk of the conversation. Forks hang off the end of any node.
    pub root: ReasoningNode,
}

/// One strand of reasoning. A node is a linear run of entries; when the agent
/// explores alternatives (proposal A / B / C) the node gains `forks`, each of
/// which is itself a node that can stream and fork independently.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReasoningNode {
    /// Assigned by the board (see [`Board::alloc_node`]); 0 until then.
    #[serde(default)]
    pub id: NodeId,
    pub label: String,
    pub status: Status,
    pub entries: Vec<Entry>,
    pub forks: Vec<ReasoningNode>,
    /// A sibling was chosen over this branch; it renders folded.
    #[serde(default)]
    pub collapsed: bool,
    /// Set while the agent waits for an approval (status is `Blocked`). Not
    /// persisted: the agent process that asked doesn't survive a restart.
    #[serde(skip)]
    pub permission: Option<PermissionRequest>,
    /// Set while the agent waits for answers to a form (AskUserQuestion, MCP
    /// elicitation). Not persisted, like `permission`.
    #[serde(skip)]
    pub question: Option<Box<QuestionForm>>,
    #[serde(default)]
    pub usage: Option<Usage>,
    /// The agent's own session id for this branch (e.g. an ACP session), so
    /// the branch can be resumed after a restart.
    #[serde(default)]
    pub agent_session: Option<String>,
    /// When set, this branch's conversation is `agent_session` truncated at
    /// this cursor — a prefix left behind when a branch was split mid-way.
    /// Forks from this branch fork the session at the cursor.
    #[serde(default)]
    pub agent_cursor: Option<String>,
    /// A subagent the parent branch's agent launched (its kind, e.g.
    /// "general-purpose"). It takes instructions only from that agent: no
    /// replies, but it can be stopped or forked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
    /// Background tasks the agent started on this branch and hasn't been
    /// woken for yet (task ids, oldest first). Not persisted: they die with
    /// the agent process.
    #[serde(skip)]
    pub background: Vec<String>,
    /// Said ahead of the first message the human sends here: a kept aside's
    /// exchange ("earlier you were asked … and answered …"). Its first
    /// reply forks the parent's session, with the agent's tools, and sends
    /// this before the message; then it's cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<String>,
    /// Messages the human sent while a turn was running, oldest first: the
    /// agent reads them at its next step, so they stay out of `entries`
    /// until it does (`AgentUpdate::QueuedTaken`, or a v2 message echo).
    /// Otherwise the rest of the running reply would land after them and
    /// read as an answer. Runtime: they die with the agent process.
    #[serde(skip)]
    pub queued: Vec<String>,
    /// Showing all its turns, not just the latest few (runtime).
    #[serde(skip)]
    pub history_open: bool,
    /// A loop round's prompt shown whole, not folded to a line (runtime).
    #[serde(skip)]
    pub prompt_open: bool,
    /// Tool entries whose output the human opened or closed by hand (flips
    /// the default: open in the latest turn, folded before it). Runtime.
    #[serde(skip)]
    pub tools_toggled: std::collections::HashSet<usize>,
    /// When the agent last produced output here (Unix seconds), so "4m ago"
    /// survives a restart. Older boards have none until the next output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_at: Option<u64>,
}

impl ReasoningNode {
    pub fn new(label: impl Into<String>, status: Status) -> Self {
        Self {
            id: NodeId(0),
            label: label.into(),
            status,
            entries: Vec::new(),
            forks: Vec::new(),
            collapsed: false,
            permission: None,
            question: None,
            usage: None,
            agent_session: None,
            agent_cursor: None,
            subagent: None,
            background: Vec::new(),
            seed: None,
            queued: Vec::new(),
            history_open: false,
            prompt_open: false,
            tools_toggled: Default::default(),
            output_at: None,
        }
    }

    /// Forget the messages queued mid-turn (the turn was stopped or failed,
    /// and the agent drops them too), saying so on the branch.
    pub fn drop_queued(&mut self) -> usize {
        let n = self.queued.len();
        if n > 0 {
            self.queued.clear();
            let what = if n == 1 {
                "The message queued for this turn wasn't sent.".to_string()
            } else {
                format!("The {n} messages queued for this turn weren't sent.")
            };
            self.entries.push(Entry::new(EntryKind::Notice, what));
        }
        n
    }

    /// Waiting on the human, unless the turn only ended while background
    /// tasks are still out: the agent will wake itself for those, so the
    /// branch is "in background", not asking for anything. (An approval or a
    /// question still counts.)
    pub fn needs_input(&self) -> bool {
        waits_on_human(self.status, self.background.len())
    }

    /// Whether tool entry `index`'s output shows: in the latest turn yes,
    /// before it no (its turn is done), unless toggled by hand.
    pub fn tool_output_open(&self, index: usize) -> bool {
        let latest = self
            .entries
            .iter()
            .rposition(|e| e.kind == EntryKind::User)
            .unwrap_or(0);
        (index >= latest) != self.tools_toggled.contains(&index)
    }

    /// Where the last `keep` turns start (a turn begins at a user message),
    /// and how many turns come before that. `(0, 0)` when there's nothing
    /// to fold; `keep == 0` never folds.
    pub fn fold_point(&self, keep: usize) -> (usize, usize) {
        if keep == 0 {
            return (0, 0);
        }
        let starts: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == EntryKind::User)
            .map(|(i, _)| i)
            .collect();
        if starts.len() <= keep {
            return (0, 0);
        }
        let first_kept = starts.len() - keep;
        (starts[first_kept], first_kept)
    }

    /// Total reported spend for this branch and everything forked from it.
    pub fn total_cost(&self) -> Option<f64> {
        let own = self.usage.and_then(|u| u.cost_usd);
        self.forks
            .iter()
            .filter_map(Self::total_cost)
            .chain(own)
            .reduce(|a, b| a + b)
    }

    pub fn with_entries(mut self, entries: impl IntoIterator<Item = Entry>) -> Self {
        self.entries.extend(entries);
        self
    }

    pub fn with_forks(mut self, forks: impl IntoIterator<Item = ReasoningNode>) -> Self {
        self.forks.extend(forks);
        self
    }

    pub fn at(&self, path: &[usize]) -> Option<&ReasoningNode> {
        path.iter().try_fold(self, |node, &i| node.forks.get(i))
    }

    /// The node with `id` in this subtree.
    pub fn find(&self, id: NodeId) -> Option<&ReasoningNode> {
        if self.id == id {
            return Some(self);
        }
        self.forks.iter().find_map(|f| f.find(id))
    }

    pub fn find_mut(&mut self, id: NodeId) -> Option<&mut ReasoningNode> {
        if self.id == id {
            return Some(self);
        }
        self.forks.iter_mut().find_map(|f| f.find_mut(id))
    }

    /// The parent of `id` in this subtree.
    pub fn parent_of(&self, id: NodeId) -> Option<&ReasoningNode> {
        if self.forks.iter().any(|f| f.id == id) {
            return Some(self);
        }
        self.forks.iter().find_map(|f| f.parent_of(id))
    }

    /// The parent of `id` and `id`'s index among its siblings.
    fn parent_of_mut(&mut self, id: NodeId) -> Option<(&mut ReasoningNode, usize)> {
        if let Some(i) = self.forks.iter().position(|f| f.id == id) {
            return Some((self, i));
        }
        self.forks.iter_mut().find_map(|f| f.parent_of_mut(id))
    }

    /// Give every unassigned node in this subtree a fresh id.
    fn assign_ids(&mut self, next: &mut u64) {
        if self.id.0 == 0 {
            self.id = NodeId(*next);
            *next += 1;
        }
        for fork in &mut self.forks {
            fork.assign_ids(next);
        }
    }

    fn max_id(&self) -> u64 {
        self.forks
            .iter()
            .map(Self::max_id)
            .fold(self.id.0, u64::max)
    }

    /// Visit every node depth-first with its path.
    pub fn walk(&self, path: &mut Vec<usize>, f: &mut impl FnMut(&[usize], &ReasoningNode)) {
        f(path, self);
        for (i, fork) in self.forks.iter().enumerate() {
            path.push(i);
            fork.walk(path, f);
            path.pop();
        }
    }

    /// The branch new work continues on: the first live leaf, else the first
    /// waiting leaf, else the last non-collapsed leaf.
    pub fn active_node(&self) -> NodeId {
        let mut leaves: Vec<(NodeId, Status)> = Vec::new();
        self.walk(&mut Vec::new(), &mut |_, node| {
            if node.forks.is_empty() && !node.collapsed {
                leaves.push((node.id, node.status));
            }
        });
        leaves
            .iter()
            .find(|(_, s)| s.is_live())
            .or_else(|| leaves.iter().find(|(_, s)| s.needs_input()))
            .or(leaves.last())
            .map_or(self.id, |(id, _)| *id)
    }

    pub fn count_live(&self) -> usize {
        let own = usize::from(self.status.is_live() && !self.collapsed);
        own + self.forks.iter().map(Self::count_live).sum::<usize>()
    }

    fn any_waiting(&self) -> bool {
        (self.status.needs_input() && !self.collapsed) || self.forks.iter().any(Self::any_waiting)
    }

    /// Fold this branch and everything under it.
    fn collapse(&mut self) {
        self.collapsed = true;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryKind {
    User,
    Thought,
    Tool,
    Message,
    /// Something the agent's harness reports outside the conversation, e.g.
    /// hook output ("Stop hook: …") or warnings.
    Notice,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub kind: EntryKind,
    pub text: String,
    /// Backend id (message id or tool call id) used to append/update in place.
    #[serde(default)]
    pub id: Option<String>,
    /// For tool calls from a real agent: where the call is in its lifecycle.
    #[serde(default)]
    pub tool: Option<ToolStatus>,
    /// For user messages: the agent's fork point just before this message,
    /// if it announced one. "Branch from here" forks the agent session there.
    #[serde(default)]
    pub cursor: Option<String>,
    /// For tool calls: what it produced (output tail or diff), capped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<crate::tool_detail::ToolDetail>,
    /// For user messages: images sent with it (files in the data dir),
    /// drawn as thumbnails.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<std::path::PathBuf>,
    /// A user message put into a running turn (steered), not one that
    /// started a turn: tagged where it went in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steered: bool,
    /// The prompt a loop sent to start this round: folded to one line on
    /// the card (every round repeats the template; the result matters).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loop_prompt: bool,
}

impl Entry {
    /// What "copy" puts on the clipboard: the text as written (Markdown for
    /// replies); a tool call's command plus the output or diff it showed.
    pub fn copy_text(&self) -> String {
        match (self.kind, &self.detail) {
            (EntryKind::Tool, Some(detail)) => {
                let mut out = format!("$ {}", self.text);
                for line in &detail.lines {
                    out.push('\n');
                    out.push_str(&line.text);
                }
                if detail.more > 0 {
                    out.push_str(&format!("\n… {} more lines", detail.more));
                }
                out
            }
            (EntryKind::Tool, None) => format!("$ {}", self.text),
            _ => self.text.clone(),
        }
    }

    pub fn new(kind: EntryKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            id: None,
            tool: None,
            cursor: None,
            detail: None,
            images: Vec::new(),
            steered: false,
            loop_prompt: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolStatus {
    Pending,
    Running,
    Done,
    Failed,
}

impl ToolStatus {
    pub fn glyph(self) -> &'static str {
        match self {
            ToolStatus::Pending => "◌",
            ToolStatus::Running => "●",
            ToolStatus::Done => "✓",
            ToolStatus::Failed => "✗",
        }
    }
}

/// An agent asking the human before it acts.
#[derive(Clone, Debug, PartialEq)]
pub struct PermissionRequest {
    /// What the agent wants to do, e.g. a command line or a file edit.
    pub title: String,
    pub options: Vec<PermissionChoice>,
}

/// How a typed reply answers a pending permission request.
#[derive(Clone, Debug, PartialEq)]
pub struct TypedApproval {
    /// The option the reply picks.
    pub option: String,
    /// The reply said more than yes/no ("no, use cargo check"): send it on
    /// to the agent as a message too.
    pub message: bool,
}

impl PermissionRequest {
    /// Read a reply typed while this request waits: "yes", "ok", "go ahead"
    /// allow once; "always" / "yes always" pick the always option when there
    /// is one; "no", "deny", "stop" reject. Anything else isn't an answer.
    pub fn option_for_reply(&self, text: &str) -> Option<TypedApproval> {
        const ALLOW: &[&str] = &[
            "yes", "y", "yep", "yeah", "yup", "ok", "okay", "sure", "allow", "approve", "approved",
            "proceed", "lgtm", "go", "do",
        ];
        const DENY: &[&str] = &[
            "no", "n", "nope", "nah", "deny", "reject", "don't", "dont", "stop", "cancel",
        ];
        const FILLER: &[&str] = &["ahead", "it", "that", "please", "thanks"];
        let lower = text.trim().to_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| c.is_whitespace() || ",.!;:".contains(c))
            .filter(|w| !w.is_empty())
            .collect();
        let first = *words.first()?;
        let (allow, mut used) = if first == "always" || ALLOW.contains(&first) {
            (true, 1)
        } else if DENY.contains(&first) {
            (false, 1)
        } else {
            return None;
        };
        // "go"/"do" only count as "go ahead"/"do it".
        if matches!(first, "go" | "do") && !words.get(1).is_some_and(|w| FILLER.contains(w)) {
            return None;
        }
        let always = allow && words.iter().take(3).any(|w| *w == "always");
        while words.get(used).is_some_and(|w| {
            FILLER.contains(w) || (always && (*w == "always" || ALLOW.contains(w)))
        }) {
            used += 1;
        }
        let option = self
            .options
            .iter()
            .filter(|o| o.allows == allow)
            .min_by_key(|o| o.always != always)?;
        Some(TypedApproval {
            option: option.id.clone(),
            message: used < words.len(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PermissionChoice {
    pub id: String,
    pub label: String,
    pub allows: bool,
    /// "Always" options persist beyond this request.
    pub always: bool,
}

impl ReasoningNode {
    /// Status for display: a blocked branch is either waiting on an approval
    /// or on answers.
    pub fn status_label(&self) -> &'static str {
        match self.status {
            Status::Blocked if self.question.is_some() && self.permission.is_none() => {
                "needs answer"
            }
            // Its turn ended, but tasks it started still run: not yours yet.
            Status::Waiting if !self.background.is_empty() => "in background",
            status => status.label(),
        }
    }
}

/// The `"↺ 3 · "` prefix loop iterations put on their session titles.
fn loop_prefix(title: &str) -> Option<&str> {
    // "↺ 3 · ", "↺ 2.1 · ", "↺ 4.judge · ": a short, space-free tag.
    let rest = title.strip_prefix("↺ ")?;
    let tag = rest.find(" · ")?;
    (tag > 0 && tag <= 12 && !rest[..tag].contains(' '))
        .then(|| &title[.."↺ ".len() + tag + " · ".len()])
}

/// An agent asking the human to fill in a form: Claude's AskUserQuestion
/// tool, or an MCP server's elicitation. Picks are collected on the form until
/// the human submits or skips it.
#[derive(Clone, Debug, PartialEq)]
pub struct QuestionForm {
    /// The overall question / instructions.
    pub message: String,
    pub fields: Vec<FormField>,
    /// Answers so far, by field key.
    pub answers: std::collections::BTreeMap<String, FormAnswer>,
    /// URL-mode elicitation: the human should open this link instead.
    pub url: Option<String>,
    /// The text/number field composer text goes into (clicked on the card);
    /// `None`: the first one still unanswered.
    pub focus: Option<String>,
}

/// What typing an answer did.
#[derive(Clone, Debug, PartialEq)]
pub enum Typed {
    /// Every required field has an answer: ready to submit.
    Ready,
    /// More to answer; the composer now types into this field.
    Next { label: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormField {
    /// Key the answer is sent back under.
    pub key: String,
    pub title: Option<String>,
    /// The field's own question text (multi-question forms).
    pub prompt: Option<String>,
    pub kind: FieldKind,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Choice {
        options: Vec<FormOption>,
        multi: bool,
    },
    Text,
    Number {
        integer: bool,
    },
    Boolean,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormOption {
    /// Sent back as the answer.
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FormAnswer {
    Text(String),
    Choices(Vec<String>),
    Number(f64),
    Bool(bool),
}

/// How the human responded to a form.
#[derive(Clone, Debug, PartialEq)]
pub enum FormResponse {
    Accept(std::collections::BTreeMap<String, FormAnswer>),
    /// "Skip": the agent continues without answers.
    Decline,
    /// Abort the request (the agent's tool call fails).
    Cancel,
}

impl QuestionForm {
    /// A single single-choice question with nothing else required: picking an
    /// option is the whole answer, so it can be submitted right away.
    pub fn answers_on_pick(&self) -> bool {
        let choices: Vec<&FormField> = self
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FieldKind::Choice { .. }))
            .collect();
        choices.len() == 1
            && matches!(choices[0].kind, FieldKind::Choice { multi: false, .. })
            && self
                .fields
                .iter()
                .all(|f| std::ptr::eq(f, choices[0]) || !f.required)
    }

    /// Toggle (multi) or set (single) an option.
    pub fn pick(&mut self, key: &str, value: &str) {
        let Some(field) = self.fields.iter().find(|f| f.key == key) else {
            return;
        };
        let answer = match &field.kind {
            FieldKind::Choice { multi: true, .. } => {
                let mut picks = match self.answers.get(key) {
                    Some(FormAnswer::Choices(p)) => p.clone(),
                    _ => Vec::new(),
                };
                if let Some(i) = picks.iter().position(|p| p == value) {
                    picks.remove(i);
                } else {
                    picks.push(value.to_string());
                }
                FormAnswer::Choices(picks)
            }
            FieldKind::Choice { .. } => FormAnswer::Choices(vec![value.to_string()]),
            FieldKind::Boolean => FormAnswer::Bool(value == "true"),
            FieldKind::Number { .. } => match value.trim().parse() {
                Ok(n) => FormAnswer::Number(n),
                Err(_) => return,
            },
            FieldKind::Text => FormAnswer::Text(value.to_string()),
        };
        self.answers.insert(key.to_string(), answer);
    }

    pub fn is_picked(&self, key: &str, value: &str) -> bool {
        match self.answers.get(key) {
            Some(FormAnswer::Choices(p)) => p.iter().any(|v| v == value),
            Some(FormAnswer::Bool(b)) => (value == "true") == *b,
            _ => false,
        }
    }

    /// Fields answered by typing: text and numbers.
    fn typeable(&self) -> impl Iterator<Item = &FormField> {
        self.fields
            .iter()
            .filter(|f| matches!(f.kind, FieldKind::Text | FieldKind::Number { .. }))
    }

    /// The field composer text goes into: the focused one, else the first
    /// typeable field without an answer (e.g. AskUserQuestion's "Other"),
    /// else the first typeable field.
    pub fn typing_field(&self) -> Option<&FormField> {
        self.focus
            .as_ref()
            .and_then(|k| self.typeable().find(|f| &f.key == k))
            .or_else(|| self.typeable().find(|f| !self.answers.contains_key(&f.key)))
            .or_else(|| self.typeable().next())
    }

    /// A field's display name.
    pub fn label_of(field: &FormField) -> String {
        field
            .title
            .clone()
            .or_else(|| field.prompt.clone())
            .unwrap_or_else(|| field.key.clone())
    }

    /// Whether every required field is answered. A choice question counts
    /// as answered by its "Other" text (`<key>_custom`).
    pub fn ready(&self) -> bool {
        self.fields.iter().filter(|f| f.required).all(|f| {
            self.answers.contains_key(&f.key)
                || self.answers.contains_key(&format!("{}_custom", f.key))
        })
    }

    /// Put typed text into the form ([`Self::typing_field`]). Numbers are
    /// checked (whole numbers for integer fields). Then moves the focus to
    /// the next unanswered field, if any.
    pub fn type_text(&mut self, text: &str) -> Result<Typed, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("Type an answer first.".into());
        }
        let field = self
            .typing_field()
            .ok_or("This question has no text field; pick an option.")?;
        let answer = match field.kind {
            FieldKind::Number { integer } => {
                let n: f64 = text
                    .parse()
                    .map_err(|_| format!("“{}” needs a number.", Self::label_of(field)))?;
                if integer && n.fract() != 0.0 {
                    return Err(format!("“{}” needs a whole number.", Self::label_of(field)));
                }
                FormAnswer::Number(n)
            }
            _ => FormAnswer::Text(text.to_string()),
        };
        let key = field.key.clone();
        self.answers.insert(key, answer);
        Ok(self.advance())
    }

    /// After an answer: focus the next unanswered typeable field.
    fn advance(&mut self) -> Typed {
        if self.ready() {
            self.focus = None;
            return Typed::Ready;
        }
        let next = self
            .fields
            .iter()
            .filter(|f| f.required)
            .find(|f| {
                !self.answers.contains_key(&f.key)
                    && !self.answers.contains_key(&format!("{}_custom", f.key))
            })
            .map(|f| {
                (
                    f.key.clone(),
                    Self::label_of(f),
                    matches!(f.kind, FieldKind::Text | FieldKind::Number { .. }),
                )
            });
        match next {
            Some((key, label, typeable)) => {
                self.focus = typeable.then_some(key);
                Typed::Next { label }
            }
            None => {
                self.focus = None;
                Typed::Ready
            }
        }
    }

    /// −/+ on a number field (integers step by 1, others by 1 too, from 0).
    pub fn step_number(&mut self, key: &str, delta: f64) {
        let Some(field) = self.fields.iter().find(|f| f.key == key) else {
            return;
        };
        if !matches!(field.kind, FieldKind::Number { .. }) {
            return;
        }
        let current = match self.answers.get(key) {
            Some(FormAnswer::Number(n)) => *n,
            _ => 0.0,
        };
        self.answers
            .insert(key.to_string(), FormAnswer::Number(current + delta));
    }
}

/// Context window and spend reported by the agent for one branch.
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Usage {
    pub context_used: u64,
    pub context_size: u64,
    /// Total spend on this branch, across agent restarts/resumes.
    pub cost_usd: Option<f64>,
    /// The agent's last raw cost figure. Agents report a running total per
    /// process, which restarts at zero when a session is resumed.
    #[serde(default)]
    pub reported_cost: Option<f64>,
}

impl Usage {
    /// How full the context window is (0–1), if the agent said its size.
    pub fn context_fraction(&self) -> Option<f32> {
        (self.context_size > 0)
            .then(|| (self.context_used as f64 / self.context_size as f64).min(1.0) as f32)
    }
}

/// How worried to look about a context window this full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextLevel {
    Normal,
    /// Past 80%: compaction is coming.
    High,
    /// Past 95%.
    Critical,
}

pub fn context_level(fraction: f32) -> ContextLevel {
    if fraction >= 0.95 {
        ContextLevel::Critical
    } else if fraction >= 0.8 {
        ContextLevel::High
    } else {
        ContextLevel::Normal
    }
}

/// "26k", "1.2M": a token count at a glance.
pub fn tokens_label(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}k", (n as f64 / 1_000.0).round() as u64),
        _ => {
            let m = n as f64 / 1_000_000.0;
            if (m - m.round()).abs() < 0.05 {
                format!("{}M", m.round() as u64)
            } else {
                format!("{m:.1}M")
            }
        }
    }
}

/// Context that falls by more than half (from a meaningful size) was
/// compacted: `/compact`, or the agent's own auto-compaction.
const COMPACTION_FLOOR: u64 = 10_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TerminalBody {
    /// Display name of the shell (`zsh`); the user's login shell runs.
    pub shell: String,
    pub cwd: String,
    #[serde(default = "default_terminal_cols")]
    pub cols: u16,
    #[serde(default = "default_terminal_rows")]
    pub rows: u16,
    /// Set once the shell exited: its exit code (`None` if killed by a
    /// signal). Not persisted: a restored terminal starts a fresh shell.
    #[serde(skip)]
    pub exit: Option<Option<i32>>,
}

fn default_terminal_cols() -> u16 {
    crate::terminal::GridSize::DEFAULT.cols
}

fn default_terminal_rows() -> u16 {
    crate::terminal::GridSize::DEFAULT.rows
}

/// Where input goes: one branch of one session. Terminal sessions have no
/// branches and use `NodeId(0)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Target {
    pub session: SessionId,
    pub node: NodeId,
}

/// Where a new session goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Placement {
    pub swarm: Option<SwarmId>,
    pub worktree: Option<WorktreeId>,
}

/// Output from an agent or terminal backend.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentUpdate {
    /// The agent's id for the user message we just sent on a branch. Attached
    /// to the newest user entry that doesn't have one yet.
    UserMessageId {
        target: Target,
        id: String,
    },
    /// The answer to an aside (`AgentCommand::AskAside`): the copy's reply,
    /// or why there isn't one. `session` is the copy's agent session (kept
    /// until `AgentCommand::EndAside`).
    AsideAnswered {
        target: Target,
        ask: u64,
        session: Option<String>,
        answer: Result<String, String>,
    },
    /// The agent took in the oldest message queued on `target` (v1: the
    /// prompt before it ended early, see `acp::Shared::prompting`). It goes
    /// into the conversation here, after what the agent wrote so far.
    QueuedTaken {
        target: Target,
    },
    /// A fork point just before the user message `message_id`.
    Cursor {
        target: Target,
        message_id: String,
        cursor: String,
    },
    /// A full snapshot of a message, replacing what was streamed so far.
    #[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]
    Replace {
        target: Target,
        kind: EntryKind,
        id: String,
        text: String,
    },
    /// The backend created (or resumed) its own session for a branch.
    Bound {
        target: Target,
        agent_session: String,
    },
    /// Streamed text. Appends to the branch's last entry when it has the same
    /// kind and id; otherwise starts a new entry.
    Chunk {
        target: Target,
        kind: EntryKind,
        id: Option<String>,
        text: String,
    },
    /// Create or update a tool call entry, matched by `id`.
    ToolCall {
        target: Target,
        id: String,
        title: Option<String>,
        status: Option<ToolStatus>,
        /// What it produced so far, when the agent says.
        detail: Option<crate::tool_detail::ToolDetail>,
    },
    PermissionRequested {
        target: Target,
        request: PermissionRequest,
    },
    /// The pending request was answered (or withdrawn).
    PermissionResolved {
        target: Target,
    },
    /// The agent asked the human to fill in a form.
    QuestionAsked {
        target: Target,
        form: QuestionForm,
    },
    /// The form was answered, skipped or withdrawn.
    QuestionResolved {
        target: Target,
    },
    /// A harness notice (hook output, warnings), shown inline on the branch.
    Notice {
        target: Target,
        text: String,
    },
    Usage {
        target: Target,
        usage: Usage,
    },
    /// The output/diff of the branch's latest tool call (the mock streams
    /// tool entries as text, then attaches this).
    EntryDetail {
        target: Target,
        detail: crate::tool_detail::ToolDetail,
    },
    /// Drop a tool-style entry (e.g. a plan the agent withdrew; v2 only).
    #[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]
    RemoveEntry {
        target: Target,
        id: String,
    },
    /// The agent on `parent` launched a subagent (agent session `child`).
    SubagentStarted {
        parent: Target,
        child: String,
        title: String,
        /// Its kind, e.g. "general-purpose".
        description: Option<String>,
    },
    /// The commands the agent on `target`'s session offers.
    Commands {
        target: Target,
        commands: Vec<SlashCommand>,
    },
    /// The agent sent command `id` to the background; it will wake itself
    /// (a turn we didn't prompt) when the command finishes.
    BackgroundStarted {
        target: Target,
        id: String,
    },
    /// The agent's full list of background work on a branch (ACP v2 state
    /// updates): replaces whatever was counted.
    #[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]
    BackgroundSnapshot {
        target: Target,
        items: Vec<String>,
    },
    /// A turn the agent started for a finished background task ended. `idle`:
    /// no prompt of ours is in flight, so the branch waits again.
    BackgroundTurnEnded {
        target: Target,
        idle: bool,
    },
    /// The agent moved itself into a worktree (Claude Code's EnterWorktree):
    /// regroup its session there.
    EnteredWorktree {
        target: Target,
        path: String,
        branch: String,
    },
    /// The agent left its worktree (Claude Code's ExitWorktree) for `path`:
    /// regroup its session under the worktree holding that directory.
    ExitedWorktree {
        target: Target,
        path: String,
    },
    /// An agent called a board tool (`board`, `spawn_agent`, …); the
    /// workspace answers with `AgentCommand::BoardReply { id, .. }`.
    BoardRequest {
        id: u64,
        caller: Target,
        tool: String,
        args: serde_json::Value,
    },
    /// A loop judge submitted its verdict with the app's tool.
    Verdict {
        target: Target,
        verdict: crate::loops::Verdict,
    },
    /// The agent named the conversation.
    Title {
        target: Target,
        title: String,
    },
    /// Something went wrong on a branch; shown inline.
    Error {
        target: Target,
        message: String,
    },
    /// Start a new (empty) entry on a branch.
    BeginEntry {
        target: Target,
        kind: EntryKind,
    },
    /// Append to the branch's last entry.
    AppendText {
        target: Target,
        text: String,
    },
    SetStatus {
        target: Target,
        status: Status,
    },
}

impl AgentUpdate {
    /// The branch this update gives new output to (text, tool calls, a
    /// request for the human), for its "4m ago".
    fn output_target(&self) -> Option<&Target> {
        match self {
            AgentUpdate::BeginEntry { target, .. }
            | AgentUpdate::AppendText { target, .. }
            | AgentUpdate::Replace { target, .. }
            | AgentUpdate::Chunk { target, .. }
            | AgentUpdate::ToolCall { target, .. }
            | AgentUpdate::Notice { target, .. }
            | AgentUpdate::EntryDetail { target, .. }
            | AgentUpdate::PermissionRequested { target, .. }
            | AgentUpdate::QuestionAsked { target, .. }
            | AgentUpdate::Error { target, .. } => Some(target),
            _ => None,
        }
    }
}

/// Seconds since the epoch (0 if the clock is before it).
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The order sessions are in and where each sits (swarm, pinned), taken
/// before a move so it can be undone.
#[derive(Clone, Debug)]
struct Arrangement {
    order: Vec<SessionId>,
    places: Vec<(SessionId, Option<SwarmId>, bool)>,
    at: std::time::Instant,
}

/// Everything on the canvas.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Board {
    pub swarms: Vec<Swarm>,
    pub worktrees: Vec<Worktree>,
    pub sessions: Vec<Session>,
    /// How sessions were arranged before each recent move or pin, newest
    /// last (⌘Z takes them back). Not saved.
    #[serde(skip)]
    arrangements: Vec<Arrangement>,
    /// Arrangements ⌘Z took back, newest last (⇧⌘Z puts them back again).
    /// A new move clears them. Not saved.
    #[serde(skip)]
    undone_arrangements: Vec<Arrangement>,
    /// Next node id to hand out; derived from the tree, not stored.
    #[serde(skip)]
    next_node: u64,
    /// Subagent branches just created: (branch, agent session id). The
    /// workspace tells the backend so the child's traffic lands there.
    #[serde(skip)]
    subagent_binds: Vec<(Target, String)>,
    /// Worktrees git no longer lists (removed outside the app). Kept so
    /// their sessions stay grouped; shown as gone.
    #[serde(skip)]
    missing_worktrees: std::collections::HashSet<WorktreeId>,
    /// Slash commands each session's agent offers (runtime), and the latest
    /// list any agent sent (for sessions that haven't been told yet).
    #[serde(skip)]
    commands: std::collections::HashMap<SessionId, Vec<SlashCommand>>,
    #[serde(skip)]
    latest_commands: Vec<SlashCommand>,
    /// Which board this is (unique per instance, also after loading), and
    /// each session's revision: bumped whenever the session may change, so
    /// layout can reuse an unchanged session's frame (see `revision`).
    #[serde(skip)]
    epoch: Epoch,
    #[serde(skip)]
    revs: std::collections::HashMap<SessionId, u64>,
    /// Who started which helper sessions and created which swarms with the
    /// board tools (saved with the board).
    #[serde(default)]
    pub lineage: Lineage,
    /// Labels and notes on sessions and swarms (saved with the board).
    #[serde(default)]
    pub annotations: Vec<Annotation>,
    /// What the metadata model has named and labeled (saved with the board).
    #[serde(default)]
    pub meta: crate::meta::MetaState,
    /// Answered side questions still on screen (saved with the board).
    #[serde(default)]
    pub asides: Vec<SavedAside>,
}

/// An answered aside (`AgentCommand::AskAside`), kept across restarts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedAside {
    pub target: Target,
    pub question: String,
    pub answer: String,
    /// The copy's agent session, so it can still be kept as a branch (the
    /// app resumes it like any branch's session).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// What a label or note is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Subject {
    Session(SessionId),
    Swarm(SwarmId),
    /// One branch of a session.
    Branch(SessionId, NodeId),
}

impl Subject {
    pub fn branch(t: &Target) -> Self {
        Subject::Branch(t.session, t.node)
    }
}

/// A subject's labels (short tags, shown as chips) and note (long-form
/// text a dev keeps alongside the work).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub subject: Subject,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Labels the metadata model applied (shown apart from a person's, and
    /// replaced each time it looks again).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_labels: Vec<String>,
}

/// "1 session", "3 sessions".
pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// A branch's name as people see it: the first branch is the "main line"
/// (stored as "trunk").
pub fn shown_label(label: &str) -> &str {
    if label == "trunk" { "main line" } else { label }
}

/// Longest label, in characters.
pub const MAX_LABEL: usize = 32;

/// A label as typed, cleaned up: trimmed, inner whitespace collapsed, a
/// leading `#` dropped, cut to [`MAX_LABEL`]. Empty: not a label.
pub fn clean_label(raw: &str) -> String {
    let words: Vec<&str> = raw
        .trim()
        .trim_start_matches('#')
        .split_whitespace()
        .collect();
    words.join(" ").chars().take(MAX_LABEL).collect()
}

/// What agents made with the board tools.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lineage {
    #[serde(default)]
    pub helpers: Vec<Spawned>,
    #[serde(default)]
    pub swarms: Vec<OwnedSwarm>,
}

impl Lineage {
    pub fn is_empty(&self) -> bool {
        self.helpers.is_empty() && self.swarms.is_empty()
    }
}

/// A helper and the branch whose agent started it. The helper is a
/// branch under that agent's (`node`: spawn_agent's default, branch_self)
/// or a session of its own (`node` none).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spawned {
    pub session: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeId>,
    pub by: Target,
}

/// A swarm an agent session created.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OwnedSwarm {
    pub swarm: SwarmId,
    pub by: SessionId,
}

/// Revisions come from one counter so they never repeat across boards.
static NEXT_REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_revision() -> u64 {
    NEXT_REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A board instance's identity for layout caching (fresh on every new or
/// loaded board).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Epoch(u64);

impl Default for Epoch {
    fn default() -> Self {
        Epoch(next_revision())
    }
}

/// A command the agent accepts as `/name …` (ACP `available_commands_update`).
#[derive(Clone, Debug, PartialEq)]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    /// What to type after it, if it takes input.
    pub hint: Option<String>,
}

/// A session as loading leaves it: nothing is running or asking any more
/// (its agent process is gone), so live branches wait for the human.
fn settle_session(session: &mut Session) {
    match &mut session.body {
        SessionBody::Agent(agent) => {
            fn settle(node: &mut ReasoningNode) {
                node.permission = None;
                node.question = None;
                if matches!(node.status, Status::Running | Status::Blocked) {
                    node.status = Status::Waiting;
                }
                node.forks.iter_mut().for_each(settle);
            }
            settle(&mut agent.root);
        }
        SessionBody::Terminal(_) => {
            if session.status.is_live() {
                session.status = Status::Idle;
            }
        }
    }
}

impl Board {
    pub fn new(swarms: Vec<Swarm>, worktrees: Vec<Worktree>, sessions: Vec<Session>) -> Self {
        let mut board = Self {
            swarms,
            worktrees,
            sessions,
            arrangements: Vec::new(),
            undone_arrangements: Vec::new(),
            next_node: 0,
            subagent_binds: Vec::new(),
            missing_worktrees: Default::default(),
            commands: Default::default(),
            latest_commands: Vec::new(),
            epoch: Epoch::default(),
            revs: Default::default(),
            lineage: Lineage::default(),
            annotations: Vec::new(),
            meta: Default::default(),
            asides: Vec::new(),
        };
        board.assign_ids();
        board
    }

    // --- labels and notes ---------------------------------------------------

    pub fn annotation(&self, subject: Subject) -> Option<&Annotation> {
        self.annotations.iter().find(|a| a.subject == subject)
    }

    pub fn labels(&self, subject: Subject) -> &[String] {
        self.annotation(subject).map_or(&[], |a| &a.labels)
    }

    pub fn note(&self, subject: Subject) -> &str {
        self.annotation(subject).map_or("", |a| &a.note)
    }

    /// Whether `subject` is on the board.
    pub fn has_subject(&self, subject: Subject) -> bool {
        match subject {
            Subject::Session(id) => self.session(id).is_some(),
            Subject::Swarm(id) => self.swarm(id).is_some(),
            Subject::Branch(session, node) => self.node(&Target { session, node }).is_some(),
        }
    }

    /// Change a subject's annotation (made on first use, dropped once
    /// empty). Bumps the session's revision so cached layout redraws it.
    fn annotate(&mut self, subject: Subject, f: impl FnOnce(&mut Annotation) -> bool) -> bool {
        if !self.has_subject(subject) {
            return false;
        }
        let ix = match self.annotations.iter().position(|a| a.subject == subject) {
            Some(ix) => ix,
            None => {
                self.annotations.push(Annotation {
                    subject,
                    labels: Vec::new(),
                    note: String::new(),
                    auto_labels: Vec::new(),
                });
                self.annotations.len() - 1
            }
        };
        let changed = f(&mut self.annotations[ix]);
        let a = &self.annotations[ix];
        if a.labels.is_empty() && a.note.is_empty() && a.auto_labels.is_empty() {
            self.annotations.remove(ix);
        }
        if changed {
            match subject {
                Subject::Session(id) | Subject::Branch(id, _) => {
                    self.session_mut(id);
                }
                Subject::Swarm(id) => {
                    let ids: Vec<SessionId> = self
                        .sessions
                        .iter()
                        .filter(|s| s.swarm == Some(id))
                        .map(|s| s.id)
                        .collect();
                    for id in ids {
                        self.session_mut(id);
                    }
                }
            }
        }
        changed
    }

    /// Add labels (comma-separated text is split); ones already there
    /// (any case) are skipped. Returns whether any was added.
    pub fn add_labels(&mut self, subject: Subject, text: &str) -> bool {
        let new: Vec<String> = text
            .split(',')
            .map(clean_label)
            .filter(|l| !l.is_empty())
            .collect();
        self.annotate(subject, |a| {
            let mut changed = false;
            for label in new {
                // A person's label: no longer the model's.
                a.auto_labels.retain(|l| !l.eq_ignore_ascii_case(&label));
                if !a.labels.iter().any(|l| l.eq_ignore_ascii_case(&label)) {
                    a.labels.push(label);
                    changed = true;
                }
            }
            changed
        })
    }

    pub fn remove_label(&mut self, subject: Subject, label: &str) -> bool {
        let label = clean_label(label);
        self.annotate(subject, |a| {
            let before = a.labels.len() + a.auto_labels.len();
            a.labels.retain(|l| !l.eq_ignore_ascii_case(&label));
            a.auto_labels.retain(|l| !l.eq_ignore_ascii_case(&label));
            a.labels.len() + a.auto_labels.len() != before
        })
    }

    /// The metadata model's labels for `subject` (replacing its last ones;
    /// a person's labels are left alone and not duplicated).
    pub fn set_auto_labels(&mut self, subject: Subject, labels: &[String]) -> bool {
        let labels: Vec<String> = labels
            .iter()
            .map(|l| clean_label(l))
            .filter(|l| !l.is_empty())
            .collect();
        self.annotate(subject, |a| {
            let next: Vec<String> = labels
                .iter()
                .filter(|l| !a.labels.iter().any(|m| m.eq_ignore_ascii_case(l)))
                .cloned()
                .collect();
            let changed = a.auto_labels != next;
            a.auto_labels = next;
            changed
        })
    }

    /// Rename a session, branch or swarm (a person's name; the metadata
    /// model won't change it again).
    pub fn rename(&mut self, subject: Subject, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let changed = match subject {
            Subject::Session(id) => self.retitle(id, name.to_string()),
            Subject::Branch(session, node) => self.rename_branch(&Target { session, node }, name),
            Subject::Swarm(id) => self.rename_swarm(id, name),
        };
        if !self.meta.human_named.contains(&subject) {
            self.meta.human_named.push(subject);
        }
        changed
    }

    pub fn rename_branch(&mut self, target: &Target, name: &str) -> bool {
        match self.node_mut(target) {
            Some(n) if n.label != name => {
                n.label = name.to_string();
                true
            }
            _ => false,
        }
    }

    pub fn rename_swarm(&mut self, id: SwarmId, name: &str) -> bool {
        let changed = match self.swarm_mut(id) {
            Some(s) if s.name != name => {
                s.name = name.to_string();
                true
            }
            _ => false,
        };
        if changed {
            let ids: Vec<SessionId> = self
                .sessions
                .iter()
                .filter(|s| s.swarm == Some(id))
                .map(|s| s.id)
                .collect();
            for id in ids {
                self.session_mut(id);
            }
        }
        changed
    }

    /// Replace the note (trimmed; empty removes it).
    pub fn set_note(&mut self, subject: Subject, text: &str) -> bool {
        let text = text.trim().to_string();
        self.annotate(subject, |a| {
            let changed = a.note != text;
            a.note = text;
            changed
        })
    }

    /// Does session `id` carry `label` (on itself, its swarm or any of its
    /// branches)? For the label filter.
    pub fn session_has_label(&self, id: SessionId, label: &str) -> bool {
        let swarm = self.session(id).and_then(|s| s.swarm);
        self.annotations.iter().any(|a| {
            let mine = match a.subject {
                Subject::Session(s) | Subject::Branch(s, _) => s == id,
                Subject::Swarm(s) => Some(s) == swarm,
            };
            mine && a
                .labels
                .iter()
                .chain(&a.auto_labels)
                .any(|l| l.eq_ignore_ascii_case(label))
        })
    }

    /// Every label on the board, for suggestions (most used first).
    pub fn all_labels(&self) -> Vec<String> {
        let mut counts: Vec<(String, usize)> = Vec::new();
        for label in self
            .annotations
            .iter()
            .flat_map(|a| a.labels.iter().chain(&a.auto_labels))
        {
            match counts
                .iter_mut()
                .find(|(l, _)| l.eq_ignore_ascii_case(label))
            {
                Some((_, n)) => *n += 1,
                None => counts.push((label.clone(), 1)),
            }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        counts.into_iter().map(|(l, _)| l).collect()
    }

    // --- lineage (board tools) ---------------------------------------------

    /// The branch whose agent started `t`: as a helper branch itself, else
    /// as (part of) a helper session.
    pub fn spawned_by(&self, t: &Target) -> Option<&Target> {
        let helpers = &self.lineage.helpers;
        helpers
            .iter()
            .find(|h| h.session == t.session && h.node == Some(t.node))
            .or_else(|| {
                helpers
                    .iter()
                    .find(|h| h.session == t.session && h.node.is_none())
            })
            .map(|h| &h.by)
    }

    /// Who started session `session` as a whole (a helper session).
    pub fn session_spawned_by(&self, session: SessionId) -> Option<&Target> {
        self.lineage
            .helpers
            .iter()
            .find(|h| h.session == session && h.node.is_none())
            .map(|h| &h.by)
    }

    /// Helpers `session`'s agent started that are still on the board.
    pub fn helpers_of(&self, session: SessionId) -> usize {
        self.lineage
            .helpers
            .iter()
            .filter(|h| h.by.session == session)
            .filter(|h| match h.node {
                Some(node) => self
                    .node(&Target {
                        session: h.session,
                        node,
                    })
                    .is_some(),
                None => self.session(h.session).is_some(),
            })
            .count()
    }

    /// 0 for a branch a person started, 1 for a helper, 2 for its helpers…
    pub fn spawn_depth(&self, t: &Target) -> usize {
        let mut depth = 0;
        let mut at = t.clone();
        while let Some(by) = self.spawned_by(&at) {
            depth += 1;
            at = by.clone();
            if depth > 64 {
                break;
            }
        }
        depth
    }

    /// `by`'s agent started `helper`: a branch under it (`branch`), or a
    /// session of its own.
    pub fn record_spawn(&mut self, by: &Target, helper: &Target, branch: bool) {
        self.lineage.helpers.push(Spawned {
            session: helper.session,
            node: branch.then_some(helper.node),
            by: by.clone(),
        });
    }

    /// Helpers an agent started report to it, not the human: when one
    /// finishes its turn it's done, not waiting on anyone (like Claude's own
    /// subagents). One that asks for an approval still needs the human.
    /// Returns whether anything changed.
    pub fn settle_helpers(&mut self) -> bool {
        let targets: Vec<Target> = self
            .lineage
            .helpers
            .iter()
            .filter_map(|h| {
                let node = match h.node {
                    Some(node) => node,
                    None => match &self.session(h.session)?.body {
                        SessionBody::Agent(agent) => agent.root.id,
                        SessionBody::Terminal(_) => return None,
                    },
                };
                Some(Target {
                    session: h.session,
                    node,
                })
            })
            .collect();
        let mut changed = false;
        for t in targets {
            // Look before taking it mutably: that bumps the session's
            // revision (a relayout, a save, never idle).
            if !self.node(&t).is_some_and(|n| {
                n.status == Status::Waiting && n.background.is_empty() && n.question.is_none()
            }) {
                continue;
            }
            let Some(node) = self.node_mut(&t) else {
                continue;
            };
            if node.status == Status::Waiting
                && node.background.is_empty()
                && node.question.is_none()
            {
                node.status = Status::Done;
                changed = true;
                self.refresh_status(t.session);
            }
        }
        changed
    }

    /// A new branch under `target` that starts with `prompt`, leaving
    /// `target` as it is (an agent's helper or self-branch while it works;
    /// unlike [`Board::fork_with_prompt`], the parent isn't paused).
    pub fn add_child_branch(&mut self, target: &Target, prompt: &str) -> Option<Target> {
        self.node(target)?;
        let id = self.alloc_node();
        let mut child = ReasoningNode::new(title_from(prompt), Status::Running)
            .with_entries([Entry::new(EntryKind::User, prompt)]);
        child.id = id;
        self.node_mut(target)?.forks.push(child);
        self.refresh_status(target.session);
        Some(Target {
            session: target.session,
            node: id,
        })
    }

    pub fn record_swarm(&mut self, by: SessionId, swarm: SwarmId) {
        self.lineage.swarms.push(OwnedSwarm { swarm, by });
    }

    /// Did `by`'s agent create swarm `swarm`?
    pub fn created_swarm(&self, by: SessionId, swarm: SwarmId) -> bool {
        self.lineage
            .swarms
            .iter()
            .any(|o| o.by == by && o.swarm == swarm)
    }

    /// An empty board for a repository: one entry per git worktree.
    pub fn for_worktrees(worktrees: Vec<Worktree>) -> Self {
        Self::new(Vec::new(), worktrees, Vec::new())
    }

    /// Give every node without an id one (built boards, older saved files).
    pub fn assign_ids(&mut self) {
        let max = self
            .sessions
            .iter()
            .filter_map(|s| match &s.body {
                SessionBody::Agent(agent) => Some(agent.root.max_id()),
                SessionBody::Terminal(_) => None,
            })
            .max()
            .unwrap_or(0);
        let mut next = max.max(self.next_node.saturating_sub(1)) + 1;
        for session in &mut self.sessions {
            self.revs.insert(session.id, next_revision());
            if let SessionBody::Agent(agent) = &mut session.body {
                agent.root.assign_ids(&mut next);
            }
        }
        self.next_node = next;
    }

    /// Subagent branches created since the last call, to bind in the
    /// backend: (branch, agent session id).
    pub fn take_subagent_binds(&mut self) -> Vec<(Target, String)> {
        std::mem::take(&mut self.subagent_binds)
    }

    /// The branch in `session` bound to agent session `id`.
    fn target_of_agent_session(&self, session: SessionId, id: &str) -> Option<Target> {
        fn find(node: &ReasoningNode, id: &str) -> Option<NodeId> {
            if node.agent_session.as_deref() == Some(id) {
                return Some(node.id);
            }
            node.forks.iter().find_map(|f| find(f, id))
        }
        match &self.session(session)?.body {
            SessionBody::Agent(agent) => find(&agent.root, id).map(|node| Target { session, node }),
            SessionBody::Terminal(_) => None,
        }
    }

    /// Whether `target` is a subagent's branch (no replies to it).
    pub fn is_subagent(&self, target: &Target) -> bool {
        self.node(target).is_some_and(|n| n.subagent.is_some())
    }

    /// A fresh node id.
    pub fn alloc_node(&mut self) -> NodeId {
        if self.next_node == 0 {
            self.assign_ids();
        }
        let id = NodeId(self.next_node);
        self.next_node += 1;
        id
    }

    /// The target for the node at `path` (fork indices) in a session.
    pub fn target_at(&self, session: SessionId, path: &[usize]) -> Option<Target> {
        match &self.session(session)?.body {
            SessionBody::Agent(agent) => Some(Target {
                session,
                node: agent.root.at(path)?.id,
            }),
            SessionBody::Terminal(_) => None,
        }
    }

    /// The trunk of an agent session.
    pub fn root_target(&self, session: SessionId) -> Option<Target> {
        self.target_at(session, &[])
    }

    /// After loading from disk: nothing can still be running or awaiting an
    /// approval, since the agent processes didn't survive.
    pub fn settle_after_load(&mut self) {
        let mut dropped = Vec::new();
        for swarm in &mut self.swarms {
            dropped.extend(crate::loops::settle_after_load(
                &mut swarm.plan,
                swarm.run.as_mut(),
            ));
        }
        for session in &mut self.sessions {
            self.revs.insert(session.id, next_revision());
            settle_session(session);
        }
        // A loop's cut-off turns: it starts new sessions on Resume.
        for target in dropped {
            if let Some(node) = self.node_mut(&target)
                && node.status == Status::Waiting
            {
                node.status = Status::Idle;
            }
        }
        let ids: Vec<SessionId> = self.sessions.iter().map(|s| s.id).collect();
        for id in ids {
            self.refresh_status(id);
        }
    }

    /// Every branch that has an agent session to resume, with its id.
    pub fn agent_sessions(&self) -> Vec<(Target, String)> {
        let mut out = Vec::new();
        for session in &self.sessions {
            let SessionBody::Agent(agent) = &session.body else {
                continue;
            };
            agent.root.walk(&mut Vec::new(), &mut |_, node| {
                if let Some(id) = &node.agent_session {
                    out.push((
                        Target {
                            session: session.id,
                            node: node.id,
                        },
                        id.clone(),
                    ));
                }
            });
        }
        out
    }

    /// Edit a swarm's loop plan or goal.
    pub fn update_loop(&mut self, id: SwarmId, change: &crate::loops::LoopChange) -> bool {
        let Some(swarm) = self.swarm_mut(id) else {
            return false;
        };
        match change {
            crate::loops::LoopChange::Goal(goal) => swarm.goal = goal.trim().to_string(),
            other => swarm.plan.apply(other),
        }
        true
    }

    /// Record that a swarm's finished run merged its winner.
    pub fn mark_loop_merged(&mut self, id: SwarmId, branch: String) -> bool {
        match self.swarm_mut(id).and_then(|s| s.run.as_mut()) {
            Some(run) if run.merged.is_none() => {
                run.merged = Some(branch);
                true
            }
            _ => false,
        }
    }

    /// Record that a swarm's finished run had its worktrees cleaned up.
    pub fn mark_loop_cleaned(&mut self, id: SwarmId) -> bool {
        match self.swarm_mut(id).and_then(|s| s.run.as_mut()) {
            Some(run) if !run.cleaned => {
                run.cleaned = true;
                true
            }
            _ => false,
        }
    }

    pub fn swarm_mut(&mut self, id: SwarmId) -> Option<&mut Swarm> {
        self.swarms.iter_mut().find(|s| s.id == id)
    }

    /// Mark `target`'s newest message as the prompt a loop sent (folded to
    /// a line on the card).
    pub fn mark_loop_prompt(&mut self, target: &Target) {
        if let Some(entry) = self.node_mut(target).and_then(|n| {
            n.entries
                .iter_mut()
                .rev()
                .find(|e| e.kind == EntryKind::User)
        }) {
            entry.loop_prompt = true;
        }
    }

    /// Show or fold a loop round's prompt on its card.
    pub fn toggle_loop_prompt(&mut self, target: &Target) -> bool {
        match self.node_mut(target) {
            Some(n) => {
                n.prompt_open = !n.prompt_open;
                true
            }
            None => false,
        }
    }

    pub fn retitle(&mut self, id: SessionId, title: String) -> bool {
        match self.session_mut(id) {
            Some(s) if s.title != title => {
                s.title = title;
                true
            }
            _ => false,
        }
    }

    pub fn swarm(&self, id: SwarmId) -> Option<&Swarm> {
        self.swarms.iter().find(|s| s.id == id)
    }

    /// Track a worktree created by the app (e.g. a Best-of-N candidate's).
    pub fn add_worktree(&mut self, path: String, branch: String) -> WorktreeId {
        if let Some(existing) = self.worktrees.iter().find(|w| w.path == path) {
            return existing.id;
        }
        let id = WorktreeId(self.worktrees.iter().map(|w| w.id.0).max().unwrap_or(0) + 1);
        self.worktrees.push(Worktree { id, branch, path });
        id
    }

    /// Bring the board's worktrees up to date with what git lists now
    /// (matched by path, so ids stay stable): add new ones, follow branch
    /// changes, and mark ones git no longer lists as missing (their sessions
    /// stay grouped). Returns whether anything changed.
    pub fn sync_worktrees(&mut self, current: &[Worktree]) -> bool {
        let mut changed = false;
        for wt in &mut self.worktrees {
            match current.iter().find(|c| c.path == wt.path) {
                Some(now) => {
                    if wt.branch != now.branch {
                        wt.branch = now.branch.clone();
                        changed = true;
                    }
                    changed |= self.missing_worktrees.remove(&wt.id);
                }
                None => changed |= self.missing_worktrees.insert(wt.id),
            }
        }
        for now in current {
            if !self.worktrees.iter().any(|w| w.path == now.path) {
                self.add_worktree(now.path.clone(), now.branch.clone());
                changed = true;
            }
        }
        changed
    }

    /// Whether git no longer lists this worktree.
    pub fn worktree_missing(&self, id: WorktreeId) -> bool {
        self.missing_worktrees.contains(&id)
    }

    /// Drop a worktree from the board (after removing it from git). Its
    /// sessions, if any, keep running ungrouped.
    pub fn forget_worktree(&mut self, id: WorktreeId) -> bool {
        let before = self.worktrees.len();
        self.worktrees.retain(|w| w.id != id);
        self.missing_worktrees.remove(&id);
        for session in &mut self.sessions {
            if session.worktree == Some(id) {
                session.worktree = None;
            }
        }
        self.worktrees.len() != before
    }

    /// Move a session under another worktree (the agent moved there).
    pub fn move_session_to_worktree(&mut self, session: SessionId, worktree: WorktreeId) -> bool {
        if self.worktree(worktree).is_none() {
            return false;
        }
        match self.session_mut(session) {
            Some(s) if s.worktree != Some(worktree) => {
                s.worktree = Some(worktree);
                true
            }
            _ => false,
        }
    }

    /// The worktree whose directory holds `path` (the deepest, since linked
    /// worktrees can live inside the main checkout).
    pub fn worktree_containing(&self, path: &str) -> Option<WorktreeId> {
        let path = std::path::Path::new(path);
        self.worktrees
            .iter()
            .filter(|w| path.starts_with(&w.path))
            .max_by_key(|w| w.path.len())
            .map(|w| w.id)
    }

    pub fn worktree(&self, id: WorktreeId) -> Option<&Worktree> {
        self.worktrees.iter().find(|w| w.id == id)
    }

    /// Whether session `id`'s agent may be put to sleep (its process closed,
    /// resumed on the next message): an agent session where nothing is
    /// running or waiting on an answer, with no background tasks or
    /// subagents (they live in its process), outside any running loop.
    pub fn can_sleep(&self, id: SessionId) -> bool {
        let Some(session) = self.session(id) else {
            return false;
        };
        let SessionBody::Agent(agent) = &session.body else {
            return false;
        };
        let in_running_loop = session
            .swarm
            .and_then(|s| self.swarms.iter().find(|w| w.id == s))
            .and_then(|w| w.run.as_ref())
            .is_some_and(|r| !matches!(r.state, crate::loops::RunState::Finished(_)));
        if in_running_loop {
            return false;
        }
        let mut busy = false;
        agent.root.walk(&mut Vec::new(), &mut |_, n| {
            busy |= matches!(n.status, Status::Running | Status::Blocked)
                || n.permission.is_some()
                || n.question.is_some()
                || !n.background.is_empty()
                || n.subagent.is_some();
        });
        !busy
    }

    pub fn session(&self, id: SessionId) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn session_mut(&mut self, id: SessionId) -> Option<&mut Session> {
        // Any mutable access may change it: a new revision.
        self.revs.insert(id, next_revision());
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    /// A key that changes whenever session `id` may have changed (and
    /// differs between board instances): layout reuses a session's frame
    /// while its key is the same.
    pub fn revision(&self, id: SessionId) -> (u64, u64) {
        (self.epoch.0, self.revs.get(&id).copied().unwrap_or(0))
    }

    pub fn node(&self, target: &Target) -> Option<&ReasoningNode> {
        match &self.session(target.session)?.body {
            SessionBody::Agent(agent) => agent.root.find(target.node),
            SessionBody::Terminal(_) => None,
        }
    }

    fn node_mut(&mut self, target: &Target) -> Option<&mut ReasoningNode> {
        match &mut self.session_mut(target.session)?.body {
            SessionBody::Agent(agent) => agent.root.find_mut(target.node),
            SessionBody::Terminal(_) => None,
        }
    }

    /// Every entry a branch has seen, oldest first: its ancestors' entries,
    /// then its own.
    pub fn branch_entries(&self, target: &Target) -> Vec<&Entry> {
        let mut chain = vec![target.clone()];
        while let Some(parent) = chain.last().and_then(|t| self.parent_target(t)) {
            chain.push(parent);
        }
        chain
            .iter()
            .rev()
            .filter_map(|t| self.node(t))
            .flat_map(|n| n.entries.iter())
            .collect()
    }

    /// The branch's latest agent reply, as written.
    pub fn latest_reply(&self, target: &Target) -> Option<String> {
        self.branch_entries(target)
            .into_iter()
            .rev()
            .find(|e| e.kind == EntryKind::Message)
            .map(|e| e.text.clone())
    }

    /// The branch's latest tool call, with its output.
    pub fn latest_output(&self, target: &Target) -> Option<String> {
        self.branch_entries(target)
            .into_iter()
            .rev()
            .find(|e| e.kind == EntryKind::Tool)
            .map(Entry::copy_text)
    }

    /// The whole branch as Markdown: who said what, tool calls fenced.
    pub fn branch_transcript(&self, target: &Target) -> String {
        let mut out = Vec::new();
        for entry in self.branch_entries(target) {
            out.push(match entry.kind {
                EntryKind::User => format!("**You:** {}", entry.text),
                EntryKind::Message => entry.text.clone(),
                EntryKind::Thought => format!("_{}_", entry.text.trim()),
                EntryKind::Tool => format!("```\n{}\n```", entry.copy_text()),
                EntryKind::Notice => format!("> {}", entry.text),
            });
        }
        out.join("\n\n")
    }

    /// The branch `target` forked from.
    pub fn parent_target(&self, target: &Target) -> Option<Target> {
        let SessionBody::Agent(agent) = &self.session(target.session)?.body else {
            return None;
        };
        let mut parent = None;
        agent.root.walk(&mut Vec::new(), &mut |_, node| {
            if node.forks.iter().any(|f| f.id == target.node) {
                parent = Some(node.id);
            }
        });
        Some(Target {
            session: target.session,
            node: parent?,
        })
    }

    fn is_root(&self, target: &Target) -> bool {
        self.root_target(target.session).as_ref() == Some(target)
    }

    /// The branch a session-level action (click on a card, "go to session")
    /// should target.
    pub fn active_target(&self, session: SessionId) -> Option<Target> {
        let node = match &self.session(session)?.body {
            SessionBody::Agent(agent) => agent.root.active_node(),
            SessionBody::Terminal(_) => NodeId(0),
        };
        Some(Target { session, node })
    }

    /// Every branch waiting on a human, in board order.
    /// Branches waiting on the human, counted per swarm (`None`: outside
    /// any), most first; ties by swarm order.
    pub fn waiting_by_swarm(&self) -> Vec<(Option<SwarmId>, usize)> {
        let mut counts: Vec<(Option<SwarmId>, usize)> = Vec::new();
        for t in self.waiting_targets() {
            let swarm = self.session(t.session).and_then(|s| s.swarm);
            match counts.iter_mut().find(|(s, _)| *s == swarm) {
                Some((_, n)) => *n += 1,
                None => counts.push((swarm, 1)),
            }
        }
        counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        counts
    }

    pub fn waiting_targets(&self) -> Vec<Target> {
        let mut out = Vec::new();
        for session in &self.sessions {
            let SessionBody::Agent(agent) = &session.body else {
                continue;
            };
            agent.root.walk(&mut Vec::new(), &mut |_, node| {
                if node.needs_input() && !node.collapsed {
                    out.push(Target {
                        session: session.id,
                        node: node.id,
                    });
                }
            });
        }
        out
    }

    /// Human-readable "Session › branch" for a target.
    pub fn describe(&self, target: &Target) -> Option<(String, Option<String>)> {
        let session = self.session(target.session)?;
        let branch = (!self.is_root(target))
            .then(|| self.node(target).map(|n| n.label.clone()))
            .flatten();
        Some((session.title.clone(), branch))
    }

    /// Sessions read back from files that couldn't be read when the board
    /// loaded (fixed since): added as they were saved, with a fresh id where
    /// theirs is taken, every branch renumbered (branch ids are board-wide),
    /// out of any swarm or worktree this board doesn't have, and settled as
    /// a load settles them. Returns their ids.
    pub fn restore_sessions(&mut self, sessions: Vec<Session>) -> Vec<SessionId> {
        fn renumber(node: &mut ReasoningNode, next: &mut u64) {
            node.id = NodeId(*next);
            *next += 1;
            for fork in &mut node.forks {
                renumber(fork, next);
            }
        }
        if self.next_node == 0 {
            self.assign_ids();
        }
        let mut ids = Vec::new();
        for mut session in sessions {
            if self.session(session.id).is_some() {
                session.id = self.next_session_id();
            }
            if session.swarm.is_some_and(|id| self.swarm(id).is_none()) {
                session.swarm = None;
            }
            if session
                .worktree
                .is_some_and(|id| self.worktree(id).is_none())
            {
                session.worktree = None;
            }
            if let SessionBody::Agent(agent) = &mut session.body {
                let mut next = self.next_node;
                renumber(&mut agent.root, &mut next);
                self.next_node = next;
            }
            settle_session(&mut session);
            self.revs.insert(session.id, next_revision());
            ids.push(session.id);
            self.sessions.push(session);
        }
        ids
    }

    fn next_session_id(&self) -> SessionId {
        SessionId(self.sessions.iter().map(|s| s.id.0).max().unwrap_or(0) + 1)
    }

    /// Create an agent session whose trunk starts with `prompt`. Returns the
    /// trunk's target; the caller hands it to the backend.
    pub fn create_agent_session(
        &mut self,
        placement: Placement,
        prompt: &str,
        model: &str,
    ) -> Target {
        let id = self.next_session_id();
        let node = self.alloc_node();
        let mut root = ReasoningNode::new("trunk", Status::Running)
            .with_entries([Entry::new(EntryKind::User, prompt)]);
        root.id = node;
        self.sessions.push(Session {
            pinned: false,
            id,
            title: title_from(prompt),
            status: Status::Running,
            swarm: placement.swarm,
            worktree: placement.worktree,
            body: SessionBody::Agent(AgentBody {
                model: model.into(),
                root,
            }),
        });
        Target { session: id, node }
    }

    pub fn create_terminal_session(&mut self, placement: Placement, shell: String) -> SessionId {
        let id = self.next_session_id();
        let cwd = placement
            .worktree
            .and_then(|w| self.worktree(w))
            .map_or_else(|| "~".into(), |w| w.path.clone());
        self.sessions.push(Session {
            pinned: false,
            id,
            title: format!("shell {}", id.0),
            status: Status::Running,
            swarm: placement.swarm,
            worktree: placement.worktree,
            body: SessionBody::Terminal(TerminalBody {
                shell,
                cwd,
                cols: default_terminal_cols(),
                rows: default_terminal_rows(),
                exit: None,
            }),
        });
        id
    }

    fn terminal_mut(&mut self, id: SessionId) -> Option<(&mut Status, &mut TerminalBody)> {
        match self.session_mut(id)? {
            Session {
                status,
                body: SessionBody::Terminal(term),
                ..
            } => Some((status, term)),
            _ => None,
        }
    }

    /// The terminal's shell is (re)started.
    pub fn terminal_started(&mut self, id: SessionId) -> bool {
        let Some((status, term)) = self.terminal_mut(id) else {
            return false;
        };
        *status = Status::Running;
        term.exit = None;
        true
    }

    /// The terminal's shell exited (or couldn't start: `None`).
    pub fn terminal_exited(&mut self, id: SessionId, code: Option<i32>) -> bool {
        let Some((status, term)) = self.terminal_mut(id) else {
            return false;
        };
        *status = if code == Some(0) {
            Status::Done
        } else {
            Status::Failed
        };
        term.exit = Some(code);
        true
    }

    pub fn resize_terminal(&mut self, id: SessionId, cols: u16, rows: u16) -> bool {
        match self.terminal_mut(id) {
            Some((_, term)) if (term.cols, term.rows) != (cols, rows) => {
                term.cols = cols;
                term.rows = rows;
                true
            }
            _ => false,
        }
    }

    /// Put a removed session back where it was (undoing a delete).
    pub fn restore_session(&mut self, index: usize, session: Session) {
        let id = session.id;
        let index = index.min(self.sessions.len());
        self.sessions.insert(index, session);
        self.revs.insert(id, next_revision());
    }

    pub fn remove_session(&mut self, id: SessionId) -> Option<Session> {
        let ix = self.sessions.iter().position(|s| s.id == id)?;
        Some(self.sessions.remove(ix))
    }

    /// Move a session to another swarm (or out of any swarm).
    pub fn reswarm(&mut self, id: SessionId, swarm: Option<SwarmId>) -> bool {
        match self.session_mut(id) {
            Some(s) if s.swarm != swarm => {
                s.swarm = swarm;
                true
            }
            _ => false,
        }
    }

    /// How sessions are arranged right now.
    fn arrangement(&self) -> Arrangement {
        Arrangement {
            order: self.sessions.iter().map(|s| s.id).collect(),
            places: self
                .sessions
                .iter()
                .map(|s| (s.id, s.swarm, s.pinned))
                .collect(),
            at: std::time::Instant::now(),
        }
    }

    /// Put sessions as `a` had them: order, swarm and pin. Sessions made
    /// since keep their places after the rest.
    fn apply_arrangement(&mut self, a: Arrangement) {
        let rank = |id: SessionId| a.order.iter().position(|o| *o == id).unwrap_or(usize::MAX);
        self.sessions.sort_by_key(|s| rank(s.id));
        for (id, swarm, pinned) in a.places {
            if let Some(s) = self.session_mut(id) {
                s.swarm = swarm;
                s.pinned = pinned;
            }
        }
    }

    /// Remember how sessions are arranged now, before moving or pinning
    /// one (the last 30 are kept). A new move ends the redo trail.
    pub fn remember_arrangement(&mut self) {
        let now = self.arrangement();
        self.arrangements.push(now);
        if self.arrangements.len() > 30 {
            self.arrangements.remove(0);
        }
        self.undone_arrangements.clear();
    }

    /// Drop the arrangement just remembered (the move it was for didn't
    /// change anything).
    pub fn forget_arrangement(&mut self) {
        self.arrangements.pop();
    }

    /// When the newest undoable arrangement was taken.
    pub fn last_arrangement_at(&self) -> Option<std::time::Instant> {
        self.arrangements.last().map(|a| a.at)
    }

    /// Put sessions back as the newest remembered arrangement had them,
    /// keeping how they are now for redo. Returns whether there was one.
    pub fn undo_arrangement(&mut self) -> bool {
        let Some(a) = self.arrangements.pop() else {
            return false;
        };
        let now = self.arrangement();
        self.undone_arrangements.push(now);
        self.apply_arrangement(a);
        true
    }

    /// Put back the arrangement the last undo took away. Returns whether
    /// there was one.
    pub fn redo_arrangement(&mut self) -> bool {
        let Some(a) = self.undone_arrangements.pop() else {
            return false;
        };
        let now = self.arrangement();
        self.arrangements.push(now);
        self.apply_arrangement(a);
        true
    }

    /// Pin a session first in its group, or unpin it. Returns its new state
    /// (`None`: no such session).
    pub fn toggle_pin(&mut self, id: SessionId) -> Option<bool> {
        let s = self.session_mut(id)?;
        s.pinned = !s.pinned;
        Some(s.pinned)
    }

    /// Reorder `id` among `group` (the sessions of its group, `id`
    /// included): just before `before`, else just after `after`. Only the
    /// places in the board's order those sessions already hold change
    /// hands, so no other session moves, and neither do the groups (they're
    /// laid out in order of their first session). Returns whether it moved.
    pub fn reorder_within(
        &mut self,
        group: &[SessionId],
        id: SessionId,
        before: Option<SessionId>,
        after: Option<SessionId>,
    ) -> bool {
        if before == Some(id) || after == Some(id) {
            return false;
        }
        let slots: Vec<usize> = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| group.contains(&s.id))
            .map(|(i, _)| i)
            .collect();
        let mut order: Vec<SessionId> = slots.iter().map(|&i| self.sessions[i].id).collect();
        let Some(from) = order.iter().position(|s| *s == id) else {
            return false;
        };
        let old = order.clone();
        order.remove(from);
        let at =
            |a: Option<SessionId>, o: &[SessionId]| a.and_then(|a| o.iter().position(|s| *s == a));
        let index = match (at(before, &order), at(after, &order)) {
            (Some(i), _) => i,
            (None, Some(i)) => i + 1,
            (None, None) => order.len(),
        };
        order.insert(index, id);
        if order == old {
            return false;
        }
        let mut taken: Vec<Option<Session>> = slots
            .iter()
            .map(|&i| Some(self.sessions[i].clone()))
            .collect();
        for (slot, want) in slots.iter().zip(&order) {
            let k = old.iter().position(|o| o == want).expect("same members");
            if let Some(s) = taken[k].take() {
                self.sessions[*slot] = s;
            }
        }
        true
    }

    /// Move a session in the board's order, which is the order sessions
    /// (and the groups they open) are laid out in: just before `before`, or
    /// else just after `after`, or else to the end. Returns whether it moved.
    pub fn move_session(
        &mut self,
        id: SessionId,
        before: Option<SessionId>,
        after: Option<SessionId>,
    ) -> bool {
        if before == Some(id) || after == Some(id) {
            return false;
        }
        let Some(from) = self.sessions.iter().position(|s| s.id == id) else {
            return false;
        };
        let old: Vec<SessionId> = self.sessions.iter().map(|s| s.id).collect();
        let session = self.sessions.remove(from);
        let at = |anchor: Option<SessionId>, sessions: &[Session]| {
            anchor.and_then(|a| sessions.iter().position(|s| s.id == a))
        };
        let index = match (at(before, &self.sessions), at(after, &self.sessions)) {
            (Some(i), _) => i,
            (None, Some(i)) => i + 1,
            (None, None) => self.sessions.len(),
        };
        self.sessions.insert(index, session);
        self.sessions.iter().map(|s| s.id).ne(old)
    }

    pub fn create_swarm(&mut self, name: impl Into<String>) -> SwarmId {
        let id = SwarmId(self.swarms.iter().map(|s| s.id.0).max().unwrap_or(0) + 1);
        self.swarms.push(Swarm {
            id,
            name: name.into(),
            goal: String::new(),
            plan: Default::default(),
            run: None,
            loop_notes: Vec::new(),
        });
        id
    }

    /// Add a user message to a branch. A leaf continues in place; a branch
    /// that has already forked gets a new "Reply" fork so its children stay
    /// intact. Returns the branch that will receive the agent's response.
    pub fn send(&mut self, target: &Target, text: &str) -> Option<Target> {
        let node = self.node_mut(target)?;
        // Mid-turn (working, or waiting on an approval inside its turn):
        // queued until the agent takes it in (see `queued`).
        if node.forks.is_empty() && (node.status.is_live() || node.status == Status::Blocked) {
            node.queued.push(text.to_string());
            return Some(target.clone());
        }
        let target = if node.forks.is_empty() {
            node.entries.push(Entry::new(EntryKind::User, text));
            node.status = Status::Running;
            node.collapsed = false;
            target.clone()
        } else {
            return self.fork_with_prompt(target, text);
        };
        self.refresh_status(target.session);
        Some(target)
    }

    /// Put `text` into `target`'s running turn (steering): it goes in now,
    /// where the agent is. A branch that isn't running takes it as a plain
    /// message (see [`Board::send`]).
    pub fn steer(&mut self, target: &Target, text: &str) -> Option<Target> {
        let node = self.node_mut(target)?;
        if !(node.forks.is_empty() && node.status.is_live()) {
            return self.send(target, text);
        }
        let mut entry = Entry::new(EntryKind::User, text);
        entry.steered = true;
        node.entries.push(entry);
        Some(target.clone())
    }

    /// Keep an aside (`AgentCommand::AskAside`) as a branch under `target`:
    /// the question and answer, waiting. The copy that answered had no
    /// tools, so the branch doesn't use its session: its first reply forks
    /// `target`'s session (tools and all) and says the exchange first
    /// (`seed`). The parent carries on as it was (it never paused).
    pub fn adopt_aside(&mut self, target: &Target, question: &str, answer: &str) -> Option<Target> {
        self.node(target)?;
        let id = self.alloc_node();
        let node = self.node_mut(target)?;
        let mut fork = ReasoningNode::new(title_from(question), Status::Waiting).with_entries([
            Entry::new(EntryKind::User, question),
            Entry::new(EntryKind::Message, answer),
        ]);
        fork.id = id;
        fork.seed = Some(format!(
            "(Earlier, the human asked a copy of you on the side: “{}”. It answered: “{}”. \
             This branch carries on from that exchange.)",
            question.trim(),
            answer.trim()
        ));
        node.forks.push(fork);
        self.refresh_status(target.session);
        Some(Target {
            session: target.session,
            node: id,
        })
    }

    /// A kept aside's first reply: the exchange to say first, taken.
    pub fn take_seed(&mut self, target: &Target) -> Option<String> {
        self.node_mut(target)?.seed.take()
    }

    /// Stopping `target`'s turn: its queued messages go too.
    pub fn drop_queued(&mut self, target: &Target) -> usize {
        self.node_mut(target).map_or(0, ReasoningNode::drop_queued)
    }

    /// Start a new branch off `target` that begins with `prompt`.
    pub fn fork_with_prompt(&mut self, target: &Target, prompt: &str) -> Option<Target> {
        self.node(target)?;
        let id = self.alloc_node();
        let node = self.node_mut(target)?;
        let mut fork = ReasoningNode::new(title_from(prompt), Status::Running)
            .with_entries([Entry::new(EntryKind::User, prompt)]);
        fork.id = id;
        node.forks.push(fork);
        // The parent paused to branch; it no longer waits on its own.
        if node.status.needs_input() || node.status.is_live() {
            node.status = Status::Done;
        }
        self.refresh_status(target.session);
        Some(Target {
            session: target.session,
            node: id,
        })
    }

    /// Let the agent explore `count` empty alternatives from a session's
    /// active branch. Returns that branch and the new ones.
    pub fn fork_alternatives(
        &mut self,
        session: SessionId,
        count: usize,
    ) -> Option<(Target, Vec<Target>)> {
        let base = self.active_target(session)?;
        self.node(&base)?;
        let ids: Vec<NodeId> = (0..count).map(|_| self.alloc_node()).collect();
        let node = self.node_mut(&base)?;
        let first = node.forks.len();
        if node.status.is_live() || node.status.needs_input() {
            node.status = Status::Done;
        }
        let targets = ids
            .into_iter()
            .enumerate()
            .map(|(i, id)| {
                let letter = (b'A' + ((first + i) % 26) as u8) as char;
                let mut fork = ReasoningNode::new(format!("Proposal {letter}"), Status::Running);
                fork.id = id;
                node.forks.push(fork);
                Target { session, node: id }
            })
            .collect();
        self.refresh_status(session);
        Some((base, targets))
    }

    /// Branch from just before the user message at `entry` on `target`.
    ///
    /// Our tree only forks at the end of a node, so the node is split: the
    /// entries before the message become a new prefix node in its place; the
    /// original branch — same id, so selection, animation and its agent
    /// session follow it — moves under the prefix as the first fork, keeping
    /// the rest of its entries; the new branch, starting with `prompt`, is the
    /// second.
    pub fn fork_at(&mut self, target: &Target, entry: usize, prompt: &str) -> Option<ForkAt> {
        let original = self.node(target)?;
        let cursor = original.entries.get(entry)?.cursor.clone()?;
        if entry == 0 {
            // Nothing above the message on this branch: branching before it
            // is a new sibling under the parent, forked at the same point.
            let source = original.agent_session.clone();
            let parent = self.parent_target(target)?;
            let fork = self.fork_with_prompt(&parent, prompt)?;
            return Some(ForkAt {
                prefix: parent,
                continuation: target.clone(),
                fork,
                source,
                cursor,
            });
        }
        let prefix_id = self.alloc_node();
        let fork_id = self.alloc_node();
        let node = self.node_mut(target)?;
        let tail = node.entries.split_off(entry);
        let continuation = ReasoningNode {
            id: node.id,
            label: if node.label == "trunk" {
                "continued".into()
            } else {
                node.label.clone()
            },
            status: node.status,
            entries: tail,
            forks: std::mem::take(&mut node.forks),
            collapsed: false,
            permission: node.permission.take(),
            question: node.question.take(),
            usage: node.usage.take(),
            agent_session: node.agent_session.clone(),
            agent_cursor: node.agent_cursor.clone(),
            subagent: node.subagent.clone(),
            // The live agent session (and its tasks) continue there.
            background: std::mem::take(&mut node.background),
            seed: node.seed.take(),
            queued: std::mem::take(&mut node.queued),
            history_open: node.history_open,
            prompt_open: node.prompt_open,
            // Indexes are per node; the split's tail starts over.
            tools_toggled: Default::default(),
            output_at: None,
        };
        let mut fork = ReasoningNode::new(title_from(prompt), Status::Running)
            .with_entries([Entry::new(EntryKind::User, prompt)]);
        fork.id = fork_id;
        // The node in place becomes the prefix.
        node.id = prefix_id;
        node.status = Status::Done;
        node.collapsed = false;
        node.agent_cursor = Some(cursor.clone());
        node.forks = vec![continuation, fork];
        let source = node.agent_session.clone();

        let at = |node| Target {
            session: target.session,
            node,
        };
        let result = ForkAt {
            prefix: at(prefix_id),
            continuation: target.clone(),
            fork: at(fork_id),
            source,
            cursor,
        };
        self.refresh_status(target.session);
        Some(result)
    }

    /// Record a pick on the branch's pending form. Returns true if the form
    /// is now complete enough to submit on its own (single choice).
    pub fn pick_answer(&mut self, target: &Target, key: &str, value: &str) -> bool {
        let Some(form) = self.node_mut(target).and_then(|n| n.question.as_mut()) else {
            return false;
        };
        form.pick(key, value);
        form.answers_on_pick()
    }

    /// Free text typed for the branch's pending form (see
    /// [`QuestionForm::type_text`]).
    pub fn type_answer(&mut self, target: &Target, text: &str) -> Result<Typed, String> {
        self.node_mut(target)
            .and_then(|n| n.question.as_mut())
            .ok_or_else(|| "No question is waiting here.".to_string())?
            .type_text(text)
    }

    /// Point composer text at one field of the branch's pending form.
    pub fn focus_form_field(&mut self, target: &Target, key: &str) -> bool {
        let Some(form) = self.node_mut(target).and_then(|n| n.question.as_mut()) else {
            return false;
        };
        form.focus = Some(key.to_string());
        true
    }

    /// −/+ on a number field of the branch's pending form.
    pub fn step_form_number(&mut self, target: &Target, key: &str, delta: f64) -> bool {
        let Some(form) = self.node_mut(target).and_then(|n| n.question.as_mut()) else {
            return false;
        };
        form.step_number(key, delta);
        true
    }

    /// The answers collected on the branch's pending form.
    #[cfg(test)]
    pub fn form_answers(
        &self,
        target: &Target,
    ) -> Option<std::collections::BTreeMap<String, FormAnswer>> {
        self.node(target)?
            .question
            .as_ref()
            .map(|f| f.answers.clone())
    }

    /// Where a fork from `target` should start in the agent: the branch's
    /// session, cut at its cursor if it's a prefix.
    pub fn fork_source(&self, target: &Target) -> Option<(String, Option<String>)> {
        let node = self.node(target)?;
        Some((node.agent_session.clone()?, node.agent_cursor.clone()))
    }

    /// Keep `target` and fold its siblings. Returns siblings that were still
    /// running, so the caller can interrupt them.
    /// The other branches of `target`'s parent (what `choose_branch` folds).
    pub fn siblings(&self, target: &Target) -> Vec<Target> {
        let Some(SessionBody::Agent(agent)) = self.session(target.session).map(|s| &s.body) else {
            return Vec::new();
        };
        agent
            .root
            .parent_of(target.node)
            .map(|parent| {
                parent
                    .forks
                    .iter()
                    .filter(|f| f.id != target.node)
                    .map(|f| Target {
                        session: target.session,
                        node: f.id,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn choose_branch(&mut self, target: &Target) -> Vec<Target> {
        let Some(SessionBody::Agent(agent)) = self.session_mut(target.session).map(|s| &mut s.body)
        else {
            return Vec::new();
        };
        let Some((parent, index)) = agent.root.parent_of_mut(target.node) else {
            return Vec::new();
        };
        let mut stopped = Vec::new();
        for (i, sibling) in parent.forks.iter_mut().enumerate() {
            if i == index {
                sibling.collapsed = false;
                continue;
            }
            if sibling.status.is_live() || sibling.status.needs_input() {
                stopped.push(Target {
                    session: target.session,
                    node: sibling.id,
                });
                sibling.status = Status::Done;
            }
            sibling.collapse();
        }
        self.refresh_status(target.session);
        stopped
    }

    /// Apply backend output. Returns true if anything changed.
    pub fn apply(&mut self, update: AgentUpdate) -> bool {
        let output = update.output_target().cloned();
        let changed = self.apply_update(update);
        if changed
            && let Some(target) = output
            && let Some(node) = self.node_mut(&target)
        {
            node.output_at = Some(unix_now());
        }
        changed
    }

    fn apply_update(&mut self, update: AgentUpdate) -> bool {
        match update {
            AgentUpdate::BeginEntry { target, kind } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                node.entries.push(Entry::new(kind, String::new()));
                true
            }
            AgentUpdate::AppendText { target, text } => {
                let Some(entry) = self.node_mut(&target).and_then(|n| n.entries.last_mut()) else {
                    return false;
                };
                entry.text.push_str(&text);
                true
            }
            AgentUpdate::SetStatus { target, status } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                // The turn ended before the agent took queued messages in:
                // they start the next turn, so the branch keeps running.
                if matches!(status, Status::Waiting | Status::Done) && !node.queued.is_empty() {
                    for text in std::mem::take(&mut node.queued) {
                        node.entries.push(Entry::new(EntryKind::User, text));
                    }
                    node.status = Status::Running;
                    self.refresh_status(target.session);
                    return true;
                }
                node.status = status;
                self.refresh_status(target.session);
                true
            }
            AgentUpdate::Chunk {
                target,
                kind,
                id,
                text,
            } => {
                self.wake_for_background(&target);
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                match node.entries.last_mut() {
                    Some(last) if last.kind == kind && last.id == id && last.tool.is_none() => {
                        last.text.push_str(&text);
                    }
                    _ => node.entries.push(Entry {
                        kind,
                        text,
                        id,
                        tool: None,
                        cursor: None,
                        detail: None,
                        images: Vec::new(),
                        steered: false,
                        loop_prompt: false,
                    }),
                }
                true
            }
            AgentUpdate::ToolCall {
                target,
                id,
                title,
                status,
                detail,
            } => {
                self.wake_for_background(&target);
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                let existing = node
                    .entries
                    .iter_mut()
                    .rev()
                    .find(|e| e.kind == EntryKind::Tool && e.id.as_deref() == Some(&id));
                match existing {
                    Some(entry) => {
                        if let Some(title) = title {
                            entry.text = title;
                        }
                        if status.is_some() {
                            entry.tool = status;
                        }
                        if detail.is_some() {
                            entry.detail = detail;
                        }
                    }
                    None => node.entries.push(Entry {
                        kind: EntryKind::Tool,
                        text: title.unwrap_or_else(|| "tool".into()),
                        id: Some(id),
                        tool: Some(status.unwrap_or(ToolStatus::Pending)),
                        cursor: None,
                        detail,
                        images: Vec::new(),
                        steered: false,
                        loop_prompt: false,
                    }),
                }
                true
            }
            AgentUpdate::PermissionRequested { target, request } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                node.permission = Some(request);
                node.status = Status::Blocked;
                self.refresh_status(target.session);
                true
            }
            AgentUpdate::PermissionResolved { target } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                node.permission = None;
                if node.status == Status::Blocked {
                    node.status = Status::Running;
                }
                self.refresh_status(target.session);
                true
            }
            AgentUpdate::QuestionAsked { target, form } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                node.question = Some(Box::new(form));
                node.status = Status::Blocked;
                self.refresh_status(target.session);
                true
            }
            AgentUpdate::QuestionResolved { target } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                if node.question.take().is_none() {
                    return false;
                }
                if node.status == Status::Blocked && node.permission.is_none() {
                    node.status = Status::Running;
                }
                self.refresh_status(target.session);
                true
            }
            AgentUpdate::Notice { target, text } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                node.entries.push(Entry::new(EntryKind::Notice, text));
                true
            }
            AgentUpdate::EntryDetail { target, detail } => {
                let Some(entry) = self.node_mut(&target).and_then(|n| {
                    n.entries
                        .iter_mut()
                        .rev()
                        .find(|e| e.kind == EntryKind::Tool)
                }) else {
                    return false;
                };
                entry.detail = Some(detail);
                true
            }
            AgentUpdate::RemoveEntry { target, id } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                let before = node.entries.len();
                node.entries
                    .retain(|e| !(e.kind == EntryKind::Tool && e.id.as_deref() == Some(&id)));
                node.entries.len() != before
            }
            AgentUpdate::SubagentStarted {
                parent,
                child,
                title,
                description,
            } => {
                // Already known (e.g. announced again): just re-bind it.
                if let Some(existing) = self.target_of_agent_session(parent.session, &child) {
                    self.subagent_binds.push((existing, child));
                    return false;
                }
                if self.node(&parent).is_none() {
                    return false;
                }
                let id = self.alloc_node();
                let Some(node) = self.node_mut(&parent) else {
                    return false;
                };
                let mut sub = ReasoningNode::new(title, Status::Running);
                sub.id = id;
                sub.subagent = Some(description.unwrap_or_else(|| "subagent".into()));
                sub.agent_session = Some(child.clone());
                node.forks.push(sub);
                let target = Target {
                    session: parent.session,
                    node: id,
                };
                self.subagent_binds.push((target, child));
                self.refresh_status(parent.session);
                true
            }
            AgentUpdate::Commands { target, commands } => {
                self.latest_commands = commands.clone();
                self.commands.insert(target.session, commands);
                true
            }
            AgentUpdate::BackgroundStarted { target, id } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                if node.background.contains(&id) {
                    return false;
                }
                node.background.push(id);
                true
            }
            AgentUpdate::BackgroundSnapshot { target, items } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                if node.background == items {
                    return false;
                }
                node.background = items;
                true
            }
            AgentUpdate::BackgroundTurnEnded { target, idle } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                // The wake-up doesn't name its task: retire the oldest.
                if !node.background.is_empty() {
                    node.background.remove(0);
                }
                if idle && node.status == Status::Running {
                    node.status = Status::Waiting;
                    self.refresh_status(target.session);
                }
                true
            }
            AgentUpdate::EnteredWorktree {
                target,
                path,
                branch,
            } => {
                // Ahead of the rescan, if need be.
                let id = self.add_worktree(path, branch);
                self.move_session_to_worktree(target.session, id)
            }
            AgentUpdate::ExitedWorktree { target, path } => match self.worktree_containing(&path) {
                Some(id) => self.move_session_to_worktree(target.session, id),
                None => false,
            },
            // Answered by the workspace, never stored on the board.
            AgentUpdate::BoardRequest { .. } => false,
            AgentUpdate::Verdict { target, verdict } => {
                // Kept on the run whose judge this is; read when it finishes.
                // (Any branch's judge: each keeps its own.)
                self.swarms
                    .iter_mut()
                    .filter_map(|s| s.run.as_mut())
                    .any(|r| r.set_verdict(&target, verdict.clone()))
            }
            AgentUpdate::Usage { target, usage } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                // Agents report a running total that restarts with the agent
                // process: accumulate increases, and treat a drop as a restart.
                let previous = node.usage.unwrap_or_default();
                if previous.context_used >= COMPACTION_FLOOR
                    && usage.context_used > 0
                    && usage.context_used < previous.context_used / 2
                {
                    node.entries.push(Entry::new(
                        EntryKind::Notice,
                        format!(
                            "↻ Context compacted ({} → {})",
                            tokens_label(previous.context_used),
                            tokens_label(usage.context_used)
                        ),
                    ));
                }
                let (total, reported) = match usage.cost_usd {
                    Some(raw) => {
                        let delta = match previous.reported_cost {
                            Some(last) if raw >= last => raw - last,
                            _ => raw,
                        };
                        (Some(previous.cost_usd.unwrap_or(0.0) + delta), Some(raw))
                    }
                    None => (previous.cost_usd, previous.reported_cost),
                };
                node.usage = Some(Usage {
                    context_used: usage.context_used,
                    context_size: usage.context_size,
                    cost_usd: total,
                    reported_cost: reported,
                });
                true
            }
            AgentUpdate::Title { target, title } => {
                // Only the trunk names the session; forks keep their labels.
                if !self.is_root(&target) {
                    return false;
                }
                let Some(session) = self.session_mut(target.session) else {
                    return false;
                };
                // Loop iterations keep their "↺ n · " prefix.
                session.title = match loop_prefix(&session.title) {
                    Some(prefix) => format!("{prefix}{title}"),
                    None => title,
                };
                true
            }
            AgentUpdate::Error { target, message } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                node.entries
                    .push(Entry::new(EntryKind::Message, format!("⚠ {message}")));
                node.drop_queued();
                node.permission = None;
                node.status = Status::Failed;
                self.refresh_status(target.session);
                true
            }
            AgentUpdate::UserMessageId { target, id } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                if node.entries.iter().any(|e| e.id.as_deref() == Some(&id)) {
                    return false;
                }
                let Some(entry) = node
                    .entries
                    .iter_mut()
                    .rev()
                    .find(|e| e.kind == EntryKind::User && e.id.is_none())
                else {
                    // v2 echoes a queued message where it went in.
                    if node.queued.is_empty() {
                        return false;
                    }
                    let text = node.queued.remove(0);
                    let mut entry = Entry::new(EntryKind::User, text);
                    entry.id = Some(id);
                    node.entries.push(entry);
                    return true;
                };
                entry.id = Some(id);
                true
            }
            // The workspace's (it shows them over the canvas).
            AgentUpdate::AsideAnswered { .. } => false,
            AgentUpdate::QueuedTaken { target } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                if node.queued.is_empty() {
                    return false;
                }
                let text = node.queued.remove(0);
                node.entries.push(Entry::new(EntryKind::User, text));
                node.status = Status::Running;
                self.refresh_status(target.session);
                true
            }
            AgentUpdate::Cursor {
                target,
                message_id,
                cursor,
            } => {
                let Some(entry) = self.node_mut(&target).and_then(|n| {
                    n.entries
                        .iter_mut()
                        .find(|e| e.kind == EntryKind::User && e.id.as_deref() == Some(&message_id))
                }) else {
                    return false;
                };
                entry.cursor = Some(cursor);
                true
            }
            AgentUpdate::Replace {
                target,
                kind,
                id,
                text,
            } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                match node
                    .entries
                    .iter_mut()
                    .rev()
                    .find(|e| e.kind == kind && e.id.as_deref() == Some(&id))
                {
                    Some(entry) => entry.text = text,
                    None => node.entries.push(Entry {
                        kind,
                        text,
                        id: Some(id),
                        tool: None,
                        cursor: None,
                        detail: None,
                        images: Vec::new(),
                        steered: false,
                        loop_prompt: false,
                    }),
                }
                true
            }
            AgentUpdate::Bound {
                target,
                agent_session,
            } => {
                let Some(node) = self.node_mut(&target) else {
                    return false;
                };
                node.agent_session = Some(agent_session);
                true
            }
        }
    }

    /// An agent session's status summarizes its branches.
    /// Entries whose text contains `query` (any case), in board order; a
    /// branch whose name matches but none of its entries do is a hit with
    /// no entry (the palette sends names here: "sliding" found nothing
    /// when only "Proposal C · sliding sessions" said it).
    pub fn search(&self, query: &str) -> Vec<(Target, Option<usize>)> {
        let query = query.to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for session in &self.sessions {
            let SessionBody::Agent(agent) = &session.body else {
                continue;
            };
            let root = agent.root.id;
            agent.root.walk(&mut Vec::new(), &mut |_, node| {
                let target = Target {
                    session: session.id,
                    node: node.id,
                };
                let before = hits.len();
                for (i, entry) in node.entries.iter().enumerate() {
                    if entry.text.to_lowercase().contains(&query) {
                        hits.push((target.clone(), Some(i)));
                    }
                }
                // What the card says: a session's first branch goes by
                // the session's title.
                let name = if node.id == root {
                    &session.title
                } else {
                    &node.label
                };
                if hits.len() == before && name.to_lowercase().contains(&query) {
                    hits.push((target, None));
                }
            });
        }
        hits
    }

    /// Make entry `entry` of `target` visible: open its folded history if
    /// the entry is in it (`keep` turns are shown when folded).
    pub fn reveal(&mut self, target: &Target, entry: usize, keep: usize) -> bool {
        let Some(node) = self.node_mut(target) else {
            return false;
        };
        let (start, earlier) = node.fold_point(keep);
        if earlier > 0 && entry < start && !node.history_open {
            node.history_open = true;
            return true;
        }
        false
    }

    /// Images sent with the newest user message on `target`.
    pub fn attach_images(&mut self, target: &Target, images: Vec<std::path::PathBuf>) -> bool {
        let Some(entry) = self.node_mut(target).and_then(|n| {
            n.entries
                .iter_mut()
                .rev()
                .find(|e| e.kind == EntryKind::User)
        }) else {
            return false;
        };
        entry.images = images;
        true
    }

    /// Open or fold one tool entry's output.
    pub fn toggle_tool_output(&mut self, target: &Target, index: usize) -> bool {
        let Some(node) = self.node_mut(target) else {
            return false;
        };
        if !node.tools_toggled.remove(&index) {
            node.tools_toggled.insert(index);
        }
        true
    }

    /// Show or fold a branch's older turns.
    pub fn toggle_history(&mut self, target: &Target) -> bool {
        let Some(node) = self.node_mut(target) else {
            return false;
        };
        node.history_open = !node.history_open;
        true
    }

    /// Slash commands for `session`'s agent (else the latest any agent sent).
    pub fn commands_for(&self, session: Option<SessionId>) -> &[SlashCommand] {
        session
            .and_then(|s| self.commands.get(&s))
            .unwrap_or(&self.latest_commands)
    }

    /// Output on a waiting branch with background tasks out is the agent
    /// waking itself for one (Claude Code's task notification): it's running
    /// again, though we sent nothing.
    fn wake_for_background(&mut self, target: &Target) {
        let Some(node) = self.node_mut(target) else {
            return;
        };
        if node.status == Status::Waiting && !node.background.is_empty() {
            node.status = Status::Running;
            self.refresh_status(target.session);
        }
    }

    fn refresh_status(&mut self, session: SessionId) {
        let Some(s) = self.session_mut(session) else {
            return;
        };
        let SessionBody::Agent(agent) = &s.body else {
            return;
        };
        s.status = if agent.root.count_live() > 0 {
            Status::Running
        } else if agent.root.any_waiting() {
            Status::Waiting
        } else if s.status == Status::Idle {
            Status::Idle
        } else {
            Status::Done
        };
    }
}

/// A short title from the first line of a prompt.
fn title_from(prompt: &str) -> String {
    const MAX: usize = 40;
    let line = prompt.lines().next().unwrap_or("").trim();
    if line.chars().count() <= MAX {
        return if line.is_empty() {
            "Untitled".into()
        } else {
            line.into()
        };
    }
    let cut: String = line.chars().take(MAX).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{cut}…")
}

/// The result of [`Board::fork_at`]: which branches moved where.
#[derive(Clone, Debug, PartialEq)]
pub struct ForkAt {
    /// The split point (same path as the original branch).
    pub prefix: Target,
    /// Where the original branch's continuation now lives (`prefix` + 0).
    pub continuation: Target,
    /// The new branch (`prefix` + 1).
    pub fork: Target,
    /// The agent session the new branch forks from.
    pub source: Option<String>,
    pub cursor: String,
}

/// Board changes the UI needs more than a re-render for.
pub enum BoardEvent {
    /// Carries the removed session so the canvas can animate it out.
    SessionRemoved(Box<Session>),
}

impl gpui::EventEmitter<BoardEvent> for Board {}

#[cfg(test)]
mod tests {
    #[test]
    fn reordering_within_a_group_leaves_everyone_else_in_place() {
        let mut board = crate::mock::board();
        let ids: Vec<SessionId> = board.sessions.iter().map(|s| s.id).collect();
        // A "group" of the first and third: the second must not move.
        let (a, b, c) = (ids[0], ids[1], ids[2]);
        assert!(board.reorder_within(&[a, c], a, None, Some(c)));
        let now: Vec<SessionId> = board.sessions.iter().map(|s| s.id).collect();
        assert_eq!(&now[..3], &[c, b, a]);
        assert_eq!(&now[3..], &ids[3..]);
        assert!(
            !board.reorder_within(&[a, c], a, None, Some(c)),
            "already there"
        );
    }

    #[test]
    fn arrangements_undo_moves_pins_and_swarms() {
        let mut board = crate::mock::board();
        let order = |b: &Board| b.sessions.iter().map(|s| s.id).collect::<Vec<_>>();
        let start = order(&board);
        let (a, c) = (start[0], start[2]);
        let swarm_c = board.session(c).unwrap().swarm;
        board.remember_arrangement();
        board.move_session(c, Some(a), None);
        board.remember_arrangement();
        board.toggle_pin(a);
        board.reswarm(a, None);
        assert!(board.undo_arrangement());
        assert!(!board.session(a).unwrap().pinned);
        assert_eq!(board.session(c).unwrap().swarm, swarm_c);
        assert_ne!(order(&board), start, "the move is still there");
        assert!(board.undo_arrangement());
        assert_eq!(order(&board), start);
        assert!(!board.undo_arrangement(), "nothing left");

        // Redo walks forward again, and a new move ends the trail.
        assert!(board.redo_arrangement());
        assert_ne!(order(&board), start, "the move is back");
        assert!(!board.session(a).unwrap().pinned, "the pin isn't yet");
        assert!(board.redo_arrangement());
        assert!(board.session(a).unwrap().pinned);
        assert!(!board.redo_arrangement(), "nothing left to redo");
        assert!(board.undo_arrangement());
        board.remember_arrangement();
        board.toggle_pin(c);
        assert!(!board.redo_arrangement(), "a new move clears redo");
    }

    #[test]
    fn sessions_move_before_after_or_to_the_end() {
        let mut board = crate::mock::board();
        let ids = |b: &Board| b.sessions.iter().map(|s| s.id).collect::<Vec<_>>();
        let start = ids(&board);
        let (a, b, c) = (start[0], start[1], start[2]);
        assert!(board.move_session(c, Some(a), None));
        assert_eq!(&ids(&board)[..3], &[c, a, b]);
        assert!(board.move_session(c, None, Some(b)));
        assert_eq!(&ids(&board)[..3], &[a, b, c]);
        assert!(!board.move_session(c, None, Some(b)), "already there");
        assert!(!board.move_session(a, Some(a), None), "onto itself");
        assert!(board.move_session(a, None, None));
        assert_eq!(ids(&board).last(), Some(&a));
        assert_eq!(ids(&board).len(), start.len());
    }

    use super::*;

    #[test]
    fn a_branch_waiting_on_you_reads_needs_input_everywhere() {
        let mut node = ReasoningNode::new("x", Status::Waiting);
        assert_eq!(node.status_label(), "needs input");
        assert_eq!(Status::Waiting.label(), "needs input");
        // Tasks it started still run: not yours yet.
        node.background.push("cargo test".into());
        assert_eq!(node.status_label(), "in background");
    }

    #[test]
    fn settling_helpers_leaves_quiet_sessions_alone() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "helper", "m");
        board.lineage.helpers.push(crate::model::Spawned {
            session: t.session,
            node: None,
            by: Target {
                session: SessionId(99),
                node: NodeId(0),
            },
        });
        board.node_mut(&t).unwrap().status = Status::Done;
        let rev = board.revision(t.session);
        assert!(!board.settle_helpers());
        assert_eq!(
            board.revision(t.session),
            rev,
            "nothing changed, same revision"
        );
    }

    #[test]
    fn waiting_counts_group_by_swarm() {
        let mut board = Board::default();
        let a = board.create_swarm("a");
        let b = board.create_swarm("b");
        let mut add = |swarm: Option<SwarmId>| {
            let t = board.create_agent_session(
                Placement {
                    swarm,
                    worktree: None,
                },
                "x",
                "m",
            );
            board.node_mut(&t).unwrap().status = Status::Waiting;
        };
        add(Some(a));
        add(Some(b));
        add(Some(b));
        add(None);
        assert_eq!(
            board.waiting_by_swarm(),
            vec![(Some(b), 2), (Some(a), 1), (None, 1)]
        );
    }

    #[test]
    fn only_quiet_agent_sessions_can_sleep() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "a", "m");
        board.node_mut(&t).unwrap().status = Status::Running;
        assert!(!board.can_sleep(t.session), "running");
        board.node_mut(&t).unwrap().status = Status::Waiting;
        assert!(
            board.can_sleep(t.session),
            "waiting on the human, nothing in flight"
        );
        board.node_mut(&t).unwrap().background.push("task".into());
        assert!(
            !board.can_sleep(t.session),
            "background task lives in the process"
        );
        board.node_mut(&t).unwrap().background.clear();
        let term = board.create_terminal_session(Placement::default(), "sh".into());
        assert!(!board.can_sleep(term), "terminals have no agent");
    }

    #[test]
    fn model_labels_stay_apart_and_people_win() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "work", "m");
        let s = Subject::Session(t.session);
        board.add_labels(s, "blocked");
        let auto = ["blocked", "needs review"].map(String::from);
        assert!(board.set_auto_labels(s, &auto));
        let a = board.annotation(s).unwrap();
        assert_eq!(a.labels, ["blocked"]);
        assert_eq!(
            a.auto_labels,
            ["needs review"],
            "a person's label isn't duplicated"
        );
        assert!(board.session_has_label(t.session, "needs review"));
        // Each look replaces the last; a person adding one takes it over.
        board.set_auto_labels(s, &["done".to_string()]);
        board.add_labels(s, "done");
        let a = board.annotation(s).unwrap();
        assert_eq!((a.labels.len(), a.auto_labels.len()), (2, 0));
        // Removing works on either kind.
        board.set_auto_labels(s, &["risky".to_string()]);
        assert!(board.remove_label(s, "risky"));
        // A person's rename sticks: the model leaves that name alone.
        assert!(board.rename(s, "Single-flight refresh"));
        assert_eq!(
            board.session(t.session).unwrap().title,
            "Single-flight refresh"
        );
        assert!(board.meta.human_named.contains(&s));
        let sw = board.create_swarm("swarm-1");
        assert!(board.rename(Subject::Swarm(sw), "auth"));
        assert_eq!(board.swarm(sw).unwrap().name, "auth");
    }

    #[test]
    fn labels_are_cleaned_deduped_and_annotations_vanish_when_empty() {
        assert_eq!(clean_label("  #needs   review "), "needs review");
        assert_eq!(clean_label(&"x".repeat(50)).len(), MAX_LABEL);
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "work", "m");
        let s = Subject::Session(t.session);
        let rev = board.revision(t.session);
        assert!(board.add_labels(s, "blocked, Blocked, , perf"));
        assert_eq!(board.labels(s), ["blocked", "perf"]);
        assert_ne!(board.revision(t.session), rev, "the card redraws");
        assert!(!board.add_labels(s, "BLOCKED"), "already there");
        assert!(board.remove_label(s, "Blocked"));
        assert!(board.set_note(s, "  why  "));
        assert_eq!(board.note(s), "why");
        assert!(!board.set_note(s, "why"));
        assert!(board.remove_label(s, "perf"));
        assert!(board.set_note(s, ""));
        assert!(board.annotations.is_empty(), "nothing left to keep");
        // Only things on the board.
        assert!(!board.add_labels(Subject::Session(SessionId(999)), "x"));
        board.add_labels(s, "a");
        let other = board.create_agent_session(Placement::default(), "w2", "m");
        board.add_labels(Subject::Session(other.session), "b, a");
        assert_eq!(board.all_labels(), ["a", "b"]);
        // A branch label, and the filter's view of it.
        let fork = board.fork_with_prompt(&t, "try another way").unwrap();
        assert!(board.add_labels(Subject::branch(&fork), "spike"));
        assert!(board.session_has_label(t.session, "SPIKE"));
        assert!(!board.session_has_label(other.session, "spike"));
        let swarm = board.create_swarm("s");
        board.reswarm(other.session, Some(swarm));
        board.add_labels(Subject::Swarm(swarm), "q3");
        assert!(
            board.session_has_label(other.session, "q3"),
            "through its swarm"
        );
    }

    fn agent_with_forks() -> (Board, SessionId) {
        let mut board = Board::default();
        let trunk = board.create_agent_session(Placement::default(), "Plan the migration", "m");
        let (_, forks) = board.fork_alternatives(trunk.session, 3).unwrap();
        assert_eq!(forks.len(), 3);
        (board, trunk.session)
    }

    #[test]
    fn send_to_leaf_continues_in_place() {
        let mut board = Board::default();
        let trunk = board.create_agent_session(Placement::default(), "hi", "m");
        board.apply(AgentUpdate::SetStatus {
            target: trunk.clone(),
            status: Status::Waiting,
        });
        let reply = board.send(&trunk, "more detail please").unwrap();
        assert_eq!(reply, trunk);
        assert_eq!(board.node(&trunk).unwrap().entries.len(), 2);
    }

    #[test]
    fn send_to_forked_branch_starts_a_new_fork() {
        let (mut board, id) = agent_with_forks();
        let root = board.root_target(id).unwrap();
        let reply = board.send(&root, "actually, reconsider").unwrap();
        assert_eq!(Some(reply.clone()), board.target_at(id, &[3]));
        assert_eq!(
            board.node(&reply).unwrap().entries[0].text,
            "actually, reconsider"
        );
    }

    #[test]
    fn choosing_a_branch_folds_and_stops_siblings() {
        let (mut board, id) = agent_with_forks();
        let chosen = board.target_at(id, &[1]).unwrap();
        let stopped = board.choose_branch(&chosen);
        assert_eq!(stopped.len(), 2);
        let root = board.node(&board.root_target(id).unwrap()).unwrap();
        assert!(root.forks[0].collapsed && root.forks[2].collapsed);
        assert!(!root.forks[1].collapsed);
        assert_eq!(board.active_target(id).unwrap(), chosen);
    }

    #[test]
    fn waiting_branches_are_queued_and_drive_session_status() {
        let (mut board, id) = agent_with_forks();
        for i in 0..3 {
            let t = board.target_at(id, &[i]).unwrap();
            let status = if i == 2 {
                Status::Waiting
            } else {
                Status::Done
            };
            board.apply(AgentUpdate::SetStatus { target: t, status });
        }
        assert_eq!(board.session(id).unwrap().status, Status::Waiting);
        assert_eq!(
            board.waiting_targets(),
            vec![board.target_at(id, &[2]).unwrap()]
        );
    }

    #[test]
    fn node_ids_are_unique_and_assigned_to_built_trees() {
        let board = crate::mock::board();
        let mut ids = Vec::new();
        for s in &board.sessions {
            if let SessionBody::Agent(a) = &s.body {
                a.root.walk(&mut Vec::new(), &mut |_, n| ids.push(n.id));
            }
        }
        assert!(ids.iter().all(|id| id.0 != 0));
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());

        // Newly allocated ids don't collide with existing ones.
        let mut board = board;
        let fresh = board.alloc_node();
        assert!(!ids.contains(&fresh));
    }

    /// A message sent mid-turn waits outside the conversation, so the rest
    /// of the running reply stays with its own turn; it goes in where the
    /// agent took it (v1: `QueuedTaken`; v2: the message echo).
    #[test]
    fn mid_turn_messages_queue_until_the_agent_takes_them() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "first", "m");
        board.apply(AgentUpdate::UserMessageId {
            target: t.clone(),
            id: "u1".into(),
        });
        let chunk = |text: &str| AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Thought,
            id: None,
            text: text.into(),
        };
        board.apply(chunk("thinking about it. Finally"));
        assert_eq!(board.send(&t, "also this"), Some(t.clone()));
        board.apply(chunk(", I'll report."));
        let node = board.node(&t).unwrap();
        assert_eq!(node.queued, ["also this"]);
        assert_eq!(
            node.entries.last().unwrap().text,
            "thinking about it. Finally, I'll report."
        );
        // v1: the agent takes it in; its reply follows it.
        board.apply(AgentUpdate::QueuedTaken { target: t.clone() });
        board.apply(chunk("On it."));
        let node = board.node(&t).unwrap();
        assert!(node.queued.is_empty());
        let texts: Vec<_> = node.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts[texts.len() - 2..], ["also this", "On it."]);
        assert_eq!(node.status, Status::Running);

        // v2: the echo of a queued message places it, with its id.
        board.apply(AgentUpdate::UserMessageId {
            target: t.clone(),
            id: "u-later".into(),
        });
        board.send(&t, "and that");
        board.apply(AgentUpdate::UserMessageId {
            target: t.clone(),
            id: "u-that".into(),
        });
        let last = board.node(&t).unwrap().entries.last().unwrap().clone();
        assert_eq!(
            (last.text.as_str(), last.id.as_deref()),
            ("and that", Some("u-that"))
        );
    }

    /// Keeping an aside: a branch with the question and answer on the copy's
    /// session, waiting; the asked branch keeps running.
    #[test]
    fn a_kept_aside_is_a_waiting_branch_and_the_parent_runs_on() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "first", "m");
        let kept = board
            .adopt_aside(&t, "How's it going?", "Halfway.")
            .unwrap();
        assert_eq!(board.node(&t).unwrap().status, Status::Running);
        let node = board.node(&kept).unwrap();
        assert_eq!(node.status, Status::Waiting);
        assert_eq!(node.agent_session, None);
        assert!(
            node.seed
                .as_deref()
                .unwrap()
                .contains("It answered: “Halfway.”")
        );
        let texts: Vec<_> = node.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["How's it going?", "Halfway."]);
    }

    /// A reply while the turn waits on an approval goes behind it too: the
    /// adapter holds it until the turn moves on.
    #[test]
    fn a_reply_during_an_approval_is_queued() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "first", "m");
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Blocked,
        });
        board.send(&t, "and use tabs");
        let node = board.node(&t).unwrap();
        assert_eq!(node.queued, ["and use tabs"]);
        assert_eq!(node.status, Status::Blocked);
    }

    /// Steering puts the message into the running turn at once, tagged; a
    /// branch with no turn running takes it as a plain message.
    #[test]
    fn steering_goes_in_now_and_is_tagged() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "first", "m");
        assert_eq!(board.steer(&t, "use tabs"), Some(t.clone()));
        let node = board.node(&t).unwrap();
        assert!(node.queued.is_empty());
        let last = node.entries.last().unwrap();
        assert_eq!((last.text.as_str(), last.steered), ("use tabs", true));
        assert_eq!(node.status, Status::Running);
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
        board.steer(&t, "next");
        let last = board.node(&t).unwrap().entries.last().unwrap();
        assert_eq!((last.text.as_str(), last.steered), ("next", false));
    }

    /// The turn ended before the agent took a queued message (it starts the
    /// next turn): it goes in and the branch keeps running. Stopping or
    /// failing drops it, and the branch says so.
    #[test]
    fn queued_messages_start_the_next_turn_or_drop_on_stop() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "first", "m");
        board.send(&t, "next");
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
        let node = board.node(&t).unwrap();
        assert_eq!(node.status, Status::Running);
        assert_eq!(node.entries.last().unwrap().text, "next");

        board.send(&t, "one");
        board.send(&t, "two");
        assert_eq!(board.drop_queued(&t), 2);
        let node = board.node(&t).unwrap();
        assert!(node.queued.is_empty());
        assert_eq!(
            node.entries.last().unwrap().text,
            "The 2 messages queued for this turn weren't sent."
        );
        board.send(&t, "three");
        board.apply(AgentUpdate::Error {
            target: t.clone(),
            message: "boom".into(),
        });
        let node = board.node(&t).unwrap();
        assert!(node.queued.is_empty());
        assert_eq!(node.status, Status::Failed);
    }

    #[test]
    fn splitting_keeps_the_original_branch_identity() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "first", "m");
        board.apply(AgentUpdate::UserMessageId {
            target: t.clone(),
            id: "u1".into(),
        });
        board.send(&t, "second").unwrap();
        board.apply(AgentUpdate::UserMessageId {
            target: t.clone(),
            id: "u2".into(),
        });
        board.apply(AgentUpdate::Cursor {
            target: t.clone(),
            message_id: "u2".into(),
            cursor: "before:u2".into(),
        });
        let split = board.fork_at(&t, 1, "other").unwrap();
        // The original id now names the continuation, under a new prefix.
        assert_eq!(split.continuation, t);
        assert_ne!(split.prefix, t);
        assert_eq!(board.target_at(t.session, &[]), Some(split.prefix.clone()));
        assert_eq!(board.target_at(t.session, &[0]), Some(t.clone()));
        assert_eq!(board.target_at(t.session, &[1]), Some(split.fork.clone()));
        assert_eq!(board.node(&t).unwrap().entries[0].text, "second");
        // The prefix is now the trunk, so it names the session.
        board.apply(AgentUpdate::Title {
            target: split.prefix,
            title: "Renamed".into(),
        });
        assert_eq!(board.session(t.session).unwrap().title, "Renamed");
    }

    #[test]
    fn chunks_merge_by_message_id_and_tool_calls_update_in_place() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        let chunk = |id: &str, text: &str| AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Message,
            id: Some(id.into()),
            text: text.into(),
        };
        board.apply(chunk("m1", "Hel"));
        board.apply(chunk("m1", "lo"));
        board.apply(AgentUpdate::ToolCall {
            target: t.clone(),
            id: "tool1".into(),
            title: Some("Terminal".into()),
            status: Some(ToolStatus::Pending),
            detail: None,
        });
        board.apply(AgentUpdate::ToolCall {
            target: t.clone(),
            id: "tool1".into(),
            title: Some("ls -la".into()),
            status: Some(ToolStatus::Done),
            detail: None,
        });
        board.apply(chunk("m2", "Done."));
        let entries = &board.node(&t).unwrap().entries;
        let summary: Vec<_> = entries
            .iter()
            .map(|e| (e.kind, e.text.as_str(), e.tool))
            .collect();
        assert_eq!(
            summary,
            [
                (EntryKind::User, "hi", None),
                (EntryKind::Message, "Hello", None),
                (EntryKind::Tool, "ls -la", Some(ToolStatus::Done)),
                (EntryKind::Message, "Done.", None),
            ]
        );
    }

    #[test]
    fn a_typed_yes_or_no_answers_a_pending_approval() {
        let choice = |id: &str, allows, always| PermissionChoice {
            id: id.into(),
            label: id.into(),
            allows,
            always,
        };
        let request = PermissionRequest {
            title: "cargo test".into(),
            options: vec![
                choice("always", true, true),
                choice("once", true, false),
                choice("reject", false, false),
            ],
        };
        let answer = |text: &str| {
            request
                .option_for_reply(text)
                .map(|a| (a.option, a.message))
        };
        let bare = |id: &str| Some((id.to_string(), false));
        for yes in ["yes", "Y", "ok!", "Go ahead", "do it please", "LGTM."] {
            assert_eq!(answer(yes), bare("once"), "{yes}");
        }
        for always in ["always", "yes, always", "always allow"] {
            assert_eq!(answer(always), bare("always"), "{always}");
        }
        for no in ["no", "Nope.", "don't", "stop"] {
            assert_eq!(answer(no), bare("reject"), "{no}");
        }
        assert_eq!(
            answer("no, use cargo check instead"),
            Some(("reject".into(), true)),
            "the reason goes on to the agent"
        );
        for other in [
            "",
            "what does it do?",
            "go home",
            "nothing yet",
            "yesterday",
        ] {
            assert_eq!(answer(other), None, "{other}");
        }
    }

    #[test]
    fn permission_requests_block_and_queue_for_input() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        board.apply(AgentUpdate::PermissionRequested {
            target: t.clone(),
            request: PermissionRequest {
                title: "rm -rf build".into(),
                options: vec![],
            },
        });
        assert_eq!(board.node(&t).unwrap().status, Status::Blocked);
        assert_eq!(board.waiting_targets(), vec![t.clone()]);
        board.apply(AgentUpdate::PermissionResolved { target: t.clone() });
        let node = board.node(&t).unwrap();
        assert_eq!(node.status, Status::Running);
        assert!(node.permission.is_none());
    }

    fn rich_form() -> QuestionForm {
        let field = |key: &str, title: &str, kind: FieldKind, required: bool| FormField {
            key: key.into(),
            title: Some(title.into()),
            prompt: None,
            kind,
            required,
        };
        QuestionForm {
            message: "Configure".into(),
            fields: vec![
                field("name", "Name", FieldKind::Text, true),
                field("port", "Port", FieldKind::Number { integer: true }, true),
                field(
                    "ratio",
                    "Ratio",
                    FieldKind::Number { integer: false },
                    false,
                ),
                field("tls", "TLS", FieldKind::Boolean, false),
            ],
            answers: Default::default(),
            url: None,
            focus: None,
        }
    }

    #[test]
    fn typed_answers_fill_fields_in_order_and_check_numbers() {
        let mut form = rich_form();
        // First unanswered typeable field: the name.
        assert_eq!(
            form.type_text("api"),
            Ok(Typed::Next {
                label: "Port".into()
            })
        );
        assert_eq!(form.focus.as_deref(), Some("port"));
        // Integers must be whole; numbers must parse. Nothing is recorded.
        assert!(form.type_text("80.5").unwrap_err().contains("whole number"));
        assert!(
            form.type_text("eighty")
                .unwrap_err()
                .contains("needs a number")
        );
        assert!(!form.answers.contains_key("port"));
        assert_eq!(form.type_text(" 8080 "), Ok(Typed::Ready));
        assert_eq!(form.answers["port"], FormAnswer::Number(8080.0));
        assert_eq!(form.focus, None);
    }

    #[test]
    fn focus_and_steppers_answer_a_chosen_field() {
        let mut form = rich_form();
        form.focus = Some("ratio".into());
        assert_eq!(form.typing_field().unwrap().key, "ratio");
        // Optional field answered; the required ones still need answers.
        assert_eq!(
            form.type_text("0.25"),
            Ok(Typed::Next {
                label: "Name".into()
            })
        );
        assert_eq!(form.answers["ratio"], FormAnswer::Number(0.25));
        form.step_number("port", 1.0);
        form.step_number("port", 1.0);
        form.step_number("port", -1.0);
        assert_eq!(form.answers["port"], FormAnswer::Number(1.0));
        // Steppers only touch numbers.
        form.step_number("name", 1.0);
        assert!(!form.answers.contains_key("name"));
        assert!(!form.ready());
        form.focus = None;
        assert_eq!(form.type_text("api"), Ok(Typed::Ready));
    }

    #[test]
    fn tool_output_lands_on_its_entry_and_survives_a_save() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        let detail = crate::tool_detail::ToolDetail::from_content(&serde_json::json!([{
            "type": "content", "content": { "type": "text", "text": "3 notes.txt" }
        }]));
        board.apply(AgentUpdate::ToolCall {
            target: t.clone(),
            id: "c1".into(),
            title: Some("wc -l notes.txt".into()),
            status: Some(ToolStatus::Running),
            detail: None,
        });
        // A later update with output fills it in; one without keeps it.
        board.apply(AgentUpdate::ToolCall {
            target: t.clone(),
            id: "c1".into(),
            title: None,
            status: Some(ToolStatus::Done),
            detail: detail.clone(),
        });
        board.apply(AgentUpdate::ToolCall {
            target: t.clone(),
            id: "c1".into(),
            title: None,
            status: None,
            detail: None,
        });
        let entry = board.node(&t).unwrap().entries.last().unwrap().clone();
        assert_eq!(entry.detail, detail);
        let saved = toml::to_string(&entry).unwrap();
        let loaded: Entry = toml::from_str(&saved).unwrap();
        assert_eq!(loaded.detail, detail);
        // Entries saved before details existed still load.
        let old: Entry = toml::from_str("kind = \"Tool\"\ntext = \"ls\"").unwrap();
        assert_eq!(old.detail, None);
    }

    #[test]
    fn withdrawn_plans_are_removed() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        for id in ["plan-a", "plan-b"] {
            board.apply(AgentUpdate::ToolCall {
                target: t.clone(),
                id: id.into(),
                title: Some("Plan".into()),
                status: Some(ToolStatus::Done),
                detail: None,
            });
        }
        assert!(board.apply(AgentUpdate::RemoveEntry {
            target: t.clone(),
            id: "plan-a".into(),
        }));
        let ids: Vec<_> = board
            .node(&t)
            .unwrap()
            .entries
            .iter()
            .filter_map(|e| e.id.clone())
            .collect();
        assert_eq!(ids, vec!["plan-b".to_string()]);
        // Removing what isn't there changes nothing.
        assert!(!board.apply(AgentUpdate::RemoveEntry {
            target: t,
            id: "plan-a".into(),
        }));
    }

    #[test]
    fn subagents_get_a_branch_under_their_parent() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        assert!(board.apply(AgentUpdate::SubagentStarted {
            parent: t.clone(),
            child: "child-1".into(),
            title: "Count lines".into(),
            description: Some("general-purpose".into()),
        }));
        let binds = board.take_subagent_binds();
        assert_eq!(binds.len(), 1);
        let (sub, child) = &binds[0];
        assert_eq!(child, "child-1");
        let node = board.node(sub).unwrap();
        assert_eq!(node.label, "Count lines");
        assert_eq!(node.subagent.as_deref(), Some("general-purpose"));
        assert_eq!(node.agent_session.as_deref(), Some("child-1"));
        assert_eq!(node.status, Status::Running);
        assert!(board.is_subagent(sub));
        assert!(!board.is_subagent(&t));
        // The parent keeps working (it's waiting on its Task tool).
        assert_eq!(board.node(&t).unwrap().forks.len(), 1);

        // Announced again (e.g. after a restart): re-bound, not duplicated.
        assert!(!board.apply(AgentUpdate::SubagentStarted {
            parent: t.clone(),
            child: "child-1".into(),
            title: "Count lines".into(),
            description: None,
        }));
        assert_eq!(
            board.take_subagent_binds(),
            vec![(sub.clone(), "child-1".into())]
        );
        assert_eq!(board.node(&t).unwrap().forks.len(), 1);
    }

    #[test]
    fn copying_entries_replies_output_and_transcripts() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "List files", "m");
        board.apply(AgentUpdate::ToolCall {
            target: t.clone(),
            id: "c1".into(),
            title: Some("ls".into()),
            status: Some(ToolStatus::Done),
            detail: crate::tool_detail::ToolDetail::from_content(&serde_json::json!([{
                "type": "content", "content": {"type": "text", "text": "a.rs\nb.rs"}
            }])),
        });
        board.apply(AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Message,
            id: Some("m1".into()),
            text: "Two **files**.".into(),
        });
        let tool = board.node(&t).unwrap().entries[1].copy_text();
        assert_eq!(tool, "$ ls\na.rs\nb.rs");
        assert_eq!(board.latest_reply(&t).as_deref(), Some("Two **files**."));
        assert_eq!(board.latest_output(&t).as_deref(), Some("$ ls\na.rs\nb.rs"));

        // A fork sees its parent's history first, then its own.
        let fork = board.fork_with_prompt(&t, "Only .rs?").unwrap();
        assert_eq!(board.latest_reply(&fork).as_deref(), Some("Two **files**."));
        let transcript = board.branch_transcript(&fork);
        assert_eq!(
            transcript,
            "**You:** List files\n\n```\n$ ls\na.rs\nb.rs\n```\n\nTwo **files**.\n\n**You:** Only .rs?"
        );
    }

    #[test]
    fn worktrees_sync_with_git_by_path() {
        let wt = |id: u64, branch: &str, path: &str| Worktree {
            id: WorktreeId(id),
            branch: branch.into(),
            path: path.into(),
        };
        let mut board = Board::new(
            Vec::new(),
            vec![
                wt(1, "main", "/r"),
                wt(2, "feature", "/r/.claude/worktrees/feature"),
            ],
            Vec::new(),
        );
        let s = board.create_agent_session(
            Placement {
                swarm: None,
                worktree: Some(WorktreeId(2)),
            },
            "hi",
            "m",
        );
        // Unchanged: nothing to do.
        let now = board.worktrees.clone();
        assert!(!board.sync_worktrees(&now));
        // A new one (ids from git don't matter; paths do), a renamed branch,
        // and one removed outside the app.
        let listed = vec![
            wt(1, "main-renamed", "/r"),
            wt(9, "spike", "/r/.claude/worktrees/spike"),
        ];
        assert!(board.sync_worktrees(&listed));
        assert_eq!(
            board.worktree(WorktreeId(1)).unwrap().branch,
            "main-renamed"
        );
        let spike = board
            .worktrees
            .iter()
            .find(|w| w.branch == "spike")
            .unwrap()
            .id;
        assert_eq!(spike, WorktreeId(3), "a fresh id, not git's");
        assert!(board.worktree_missing(WorktreeId(2)));
        // Its session stays grouped under it.
        assert_eq!(
            board.session(s.session).unwrap().worktree,
            Some(WorktreeId(2))
        );
        // It comes back.
        let mut back = listed.clone();
        back.push(wt(2, "feature", "/r/.claude/worktrees/feature"));
        assert!(board.sync_worktrees(&back));
        assert!(!board.worktree_missing(WorktreeId(2)));

        // Moving a session regroups it; forgetting a worktree ungroups its sessions.
        assert!(board.move_session_to_worktree(s.session, spike));
        assert!(
            !board.move_session_to_worktree(s.session, spike),
            "already there"
        );
        assert!(!board.move_session_to_worktree(s.session, WorktreeId(99)));
        assert!(board.forget_worktree(spike));
        assert_eq!(board.session(s.session).unwrap().worktree, None);
        // An agent entering a worktree (EnterWorktree) regroups its session,
        // adding the worktree if the rescan hasn't yet.
        assert!(board.apply(AgentUpdate::EnteredWorktree {
            target: s.clone(),
            path: "/r/.claude/worktrees/probe".into(),
            branch: "worktree-probe".into(),
        }));
        let probe = board.session(s.session).unwrap().worktree.unwrap();
        assert_eq!(board.worktree(probe).unwrap().branch, "worktree-probe");
        // ExitWorktree moves it to the worktree holding the directory it went
        // back to: the main checkout, not the linked one inside it.
        let main = board.add_worktree("/r".into(), "main".into());
        assert!(board.apply(AgentUpdate::ExitedWorktree {
            target: s.clone(),
            path: "/r/sub".into(),
        }));
        assert_eq!(board.session(s.session).unwrap().worktree, Some(main));
        assert_eq!(
            board.worktree_containing("/r/.claude/worktrees/probe/x"),
            Some(probe)
        );
        assert_eq!(board.worktree_containing("/rr"), None);
        assert!(!board.apply(AgentUpdate::ExitedWorktree {
            target: s.clone(),
            path: "/elsewhere".into(),
        }));
    }

    #[test]
    fn background_tasks_wake_a_waiting_branch() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "Run it", "m");
        let started = AgentUpdate::BackgroundStarted {
            target: t.clone(),
            id: "b1".into(),
        };
        assert!(board.apply(started.clone()));
        assert!(!board.apply(started), "the same task counts once");
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
        let chunk = |text: &str| AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Message,
            id: Some("m2".into()),
            text: text.into(),
        };
        // The agent wakes itself: running, though we sent nothing.
        board.apply(chunk("It finished."));
        assert_eq!(board.node(&t).unwrap().status, Status::Running);
        board.apply(AgentUpdate::BackgroundTurnEnded {
            target: t.clone(),
            idle: true,
        });
        let node = board.node(&t).unwrap();
        assert_eq!(node.status, Status::Waiting);
        assert!(node.background.is_empty());
        // With nothing out, late output doesn't wake the branch.
        board.apply(chunk(" Really."));
        assert_eq!(board.node(&t).unwrap().status, Status::Waiting);
    }

    #[test]
    fn a_branch_waiting_on_background_tasks_does_not_need_input() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "Run it", "m");
        board.apply(AgentUpdate::BackgroundStarted {
            target: t.clone(),
            id: "b1".into(),
        });
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
        assert!(!board.node(&t).unwrap().needs_input());
        assert!(board.waiting_targets().is_empty());
        // The session's own status still reads "waiting".
        assert_eq!(board.session(t.session).unwrap().status, Status::Waiting);
        // An approval mid-wait still asks the human.
        board.node_mut(&t).unwrap().status = Status::Blocked;
        assert_eq!(board.waiting_targets(), vec![t.clone()]);
        // Once the task is done (v2 empties the list), it needs input again.
        board.node_mut(&t).unwrap().status = Status::Waiting;
        board.apply(AgentUpdate::BackgroundSnapshot {
            target: t.clone(),
            items: Vec::new(),
        });
        assert_eq!(board.waiting_targets(), vec![t]);
    }

    #[test]
    fn a_wake_up_during_our_prompt_leaves_it_running() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "Run it", "m");
        board.apply(AgentUpdate::BackgroundStarted {
            target: t.clone(),
            id: "b1".into(),
        });
        board.apply(AgentUpdate::BackgroundTurnEnded {
            target: t.clone(),
            idle: false,
        });
        let node = board.node(&t).unwrap();
        assert_eq!(node.status, Status::Running);
        assert!(node.background.is_empty());
    }

    #[test]
    fn images_attach_to_the_newest_message() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "look", "m");
        assert!(board.attach_images(&t, vec!["/d/images/a.png".into()]));
        let entry = &board.node(&t).unwrap().entries[0];
        assert_eq!(
            entry.images,
            vec![std::path::PathBuf::from("/d/images/a.png")]
        );
        // Saved with the board, and old boards (no field) still load.
        let json = serde_json::to_value(entry).unwrap();
        assert_eq!(json["images"][0], "/d/images/a.png");
        let old: Entry =
            serde_json::from_value(serde_json::json!({"kind": "User", "text": "x"})).unwrap();
        assert!(old.images.is_empty());
    }

    #[test]
    fn a_loops_prompt_is_marked_and_folds_on_demand() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "goal\n\nThis is round 1", "m");
        board.mark_loop_prompt(&t);
        let node = board.node(&t).unwrap();
        assert!(node.entries[0].loop_prompt, "the prompt is the loop's");
        assert!(!node.prompt_open, "folded by default");
        assert!(board.toggle_loop_prompt(&t));
        assert!(board.node(&t).unwrap().prompt_open);
    }

    #[test]
    fn find_searches_every_branch_and_unfolds_old_turns() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "Fix the Parser", "m");
        for i in 1..5 {
            board.apply(AgentUpdate::SetStatus {
                target: t.clone(),
                status: Status::Waiting,
            });
            board.send(&t, &format!("turn {i}"));
        }
        let other = board.create_agent_session(Placement::default(), "parser docs", "m");
        // Any case, every session, in board order.
        assert_eq!(
            board.search("PARSER"),
            vec![(t.clone(), Some(0)), (other.clone(), Some(0))]
        );
        assert!(board.search("").is_empty());
        // A name alone matches too, as a hit with no entry.
        board.session_mut(other.session).unwrap().title = "Docs: sliding sessions".into();
        assert_eq!(board.search("sliding"), vec![(other, None)]);
        // Entry 0 is in turn 0, folded away when three turns show.
        assert!(board.reveal(&t, 0, 3));
        assert!(board.node(&t).unwrap().history_open);
        // Already open (or not folded): nothing to do.
        assert!(!board.reveal(&t, 0, 3));
    }

    #[test]
    fn tool_output_shows_in_the_latest_turn_unless_toggled() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "u0", "m");
        board.apply(AgentUpdate::ToolCall {
            target: t.clone(),
            id: "a".into(),
            title: Some("ls".into()),
            status: Some(ToolStatus::Done),
            detail: None,
        });
        let node = board.node(&t).unwrap();
        assert!(node.tool_output_open(1), "the latest turn's output shows");
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
        board.send(&t, "u1");
        assert!(
            !board.node(&t).unwrap().tool_output_open(1),
            "its turn is done"
        );
        assert!(board.toggle_tool_output(&t, 1));
        assert!(board.node(&t).unwrap().tool_output_open(1));
        board.toggle_tool_output(&t, 1);
        assert!(!board.node(&t).unwrap().tool_output_open(1));
    }

    #[test]
    fn turns_start_at_user_messages() {
        let mut node = ReasoningNode::new("trunk", Status::Waiting);
        for i in 0..4 {
            node.entries
                .push(Entry::new(EntryKind::User, format!("u{i}")));
            node.entries.push(Entry::new(EntryKind::Tool, "ls"));
            node.entries.push(Entry::new(EntryKind::Message, "ok"));
        }
        // Four turns, keep two: they start at entry 6; two turns fold.
        assert_eq!(node.fold_point(2), (6, 2));
        assert_eq!(node.fold_point(4), (0, 0));
        assert_eq!(node.fold_point(0), (0, 0));
    }

    #[test]
    fn context_levels_and_labels() {
        assert_eq!(context_level(0.5), ContextLevel::Normal);
        assert_eq!(context_level(0.8), ContextLevel::High);
        assert_eq!(context_level(0.95), ContextLevel::Critical);
        assert_eq!(tokens_label(840), "840");
        assert_eq!(tokens_label(25_942), "26k");
        assert_eq!(tokens_label(200_000), "200k");
        assert_eq!(tokens_label(1_000_000), "1M");
        assert_eq!(tokens_label(1_250_000), "1.2M");
        let usage = |used, size| Usage {
            context_used: used,
            context_size: size,
            ..Default::default()
        };
        assert_eq!(usage(50, 200).context_fraction(), Some(0.25));
        assert_eq!(usage(50, 0).context_fraction(), None);
    }

    #[test]
    fn a_context_that_halves_was_compacted() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        let report = |board: &mut Board, used| {
            board.apply(AgentUpdate::Usage {
                target: t.clone(),
                usage: Usage {
                    context_used: used,
                    context_size: 1_000_000,
                    ..Default::default()
                },
            });
        };
        let notices = |board: &Board| -> Vec<String> {
            board
                .node(&t)
                .unwrap()
                .entries
                .iter()
                .filter(|e| e.kind == EntryKind::Notice)
                .map(|e| e.text.clone())
                .collect()
        };
        report(&mut board, 21_764);
        report(&mut board, 25_942);
        report(&mut board, 8_315); // after /compact (live numbers)
        assert_eq!(notices(&board), ["↻ Context compacted (26k → 8k)"]);
        // Small contexts and ordinary dips don't count.
        report(&mut board, 6_000);
        report(&mut board, 2_000);
        assert_eq!(notices(&board).len(), 1);
    }

    #[test]
    fn cost_accumulates_across_agent_restarts() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        let report = |board: &mut Board, raw: Option<f64>| {
            board.apply(AgentUpdate::Usage {
                target: t.clone(),
                usage: Usage {
                    context_used: 1,
                    context_size: 2,
                    cost_usd: raw,
                    reported_cost: None,
                },
            });
        };
        report(&mut board, Some(0.10)); // turn 1
        report(&mut board, None); // mid-turn update without cost
        report(&mut board, Some(0.25)); // turn 2 (running total)
        report(&mut board, Some(0.05)); // resumed: process total restarted
        let cost = board.node(&t).unwrap().usage.unwrap().cost_usd.unwrap();
        assert!((cost - 0.30).abs() < 1e-9, "{cost}");
    }

    #[test]
    fn fork_at_splits_a_branch_before_a_message() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "first", "m");
        board.apply(AgentUpdate::Bound {
            target: t.clone(),
            agent_session: "s1".into(),
        });
        board.apply(AgentUpdate::UserMessageId {
            target: t.clone(),
            id: "u1".into(),
        });
        board.apply(AgentUpdate::Chunk {
            target: t.clone(),
            kind: EntryKind::Message,
            id: Some("a1".into()),
            text: "answer one".into(),
        });
        board.send(&t, "second").unwrap();
        board.apply(AgentUpdate::UserMessageId {
            target: t.clone(),
            id: "u2".into(),
        });
        board.apply(AgentUpdate::Cursor {
            target: t.clone(),
            message_id: "u2".into(),
            cursor: "before:u2".into(),
        });

        let split = board.fork_at(&t, 2, "different second").unwrap();
        assert_eq!(split.cursor, "before:u2");
        assert_eq!(split.source.as_deref(), Some("s1"));

        let prefix = board.node(&split.prefix).unwrap();
        let texts =
            |n: &ReasoningNode| n.entries.iter().map(|e| e.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(prefix), ["first", "answer one"]);
        assert_eq!(
            board.fork_source(&split.prefix),
            Some(("s1".into(), Some("before:u2".into())))
        );

        let cont = board.node(&split.continuation).unwrap();
        assert_eq!(texts(cont), ["second"]);
        assert_eq!(cont.agent_session.as_deref(), Some("s1"));
        assert!(cont.agent_cursor.is_none());

        let fork = board.node(&split.fork).unwrap();
        assert_eq!(texts(fork), ["different second"]);
        assert_eq!(fork.status, Status::Running);
    }

    #[test]
    fn branching_before_a_branch_first_message_adds_a_sibling() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "first", "m");
        board.apply(AgentUpdate::Bound {
            target: t.clone(),
            agent_session: "s1".into(),
        });
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
        board.send(&t, "second").unwrap();
        board.apply(AgentUpdate::UserMessageId {
            target: t.clone(),
            id: "u2".into(),
        });
        board.apply(AgentUpdate::Cursor {
            target: t.clone(),
            message_id: "u2".into(),
            cursor: "before:u2".into(),
        });
        let split = board.fork_at(&t, 1, "other").unwrap();
        // `t` is now the continuation whose first message is "second".
        let again = board.fork_at(&t, 0, "third way").unwrap();
        assert_eq!(again.prefix, split.prefix);
        assert_eq!(again.cursor, "before:u2");
        assert_eq!(again.source.as_deref(), Some("s1"));
        assert_eq!(board.node(&split.prefix).unwrap().forks.len(), 3);
        assert_eq!(board.parent_target(&again.fork), Some(split.prefix));
    }

    #[test]
    fn fork_at_needs_a_cursor() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "first", "m");
        assert!(board.fork_at(&t, 0, "x").is_none());
    }

    fn ask_form() -> QuestionForm {
        QuestionForm {
            message: "Which cache?".into(),
            fields: vec![
                FormField {
                    key: "question_0".into(),
                    title: Some("Cache".into()),
                    prompt: None,
                    kind: FieldKind::Choice {
                        options: vec![
                            FormOption {
                                value: "Redis".into(),
                                label: "Redis".into(),
                                description: None,
                            },
                            FormOption {
                                value: "Memcached".into(),
                                label: "Memcached".into(),
                                description: None,
                            },
                        ],
                        multi: false,
                    },
                    required: false,
                },
                FormField {
                    key: "question_0_custom".into(),
                    title: Some("Other".into()),
                    prompt: None,
                    kind: FieldKind::Text,
                    required: false,
                },
            ],
            answers: Default::default(),
            url: None,
            focus: None,
        }
    }

    #[test]
    fn questions_block_the_branch_and_collect_answers() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        board.apply(AgentUpdate::QuestionAsked {
            target: t.clone(),
            form: ask_form(),
        });
        assert_eq!(board.node(&t).unwrap().status, Status::Blocked);
        assert_eq!(board.waiting_targets(), vec![t.clone()]);

        // A lone single-choice question is answered by picking.
        assert!(board.pick_answer(&t, "question_0", "Redis"));
        assert!(board.type_answer(&t, "  with persistence ").is_ok());
        let answers = board.form_answers(&t).unwrap();
        assert_eq!(
            answers["question_0"],
            FormAnswer::Choices(vec!["Redis".into()])
        );
        assert_eq!(
            answers["question_0_custom"],
            FormAnswer::Text("with persistence".into())
        );

        board.apply(AgentUpdate::QuestionResolved { target: t.clone() });
        let node = board.node(&t).unwrap();
        assert!(node.question.is_none());
        assert_eq!(node.status, Status::Running);
    }

    #[test]
    fn multi_select_picks_toggle() {
        let mut form = ask_form();
        form.fields[0].kind = FieldKind::Choice {
            options: vec![],
            multi: true,
        };
        form.pick("question_0", "a");
        form.pick("question_0", "b");
        form.pick("question_0", "a");
        assert_eq!(
            form.answers["question_0"],
            FormAnswer::Choices(vec!["b".into()])
        );
        assert!(!form.answers_on_pick());
    }

    #[test]
    fn agent_titles_keep_the_loop_prefix() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        board.retitle(t.session, "↺ 12 · Cut cold start".into());
        board.apply(AgentUpdate::Title {
            target: t.clone(),
            title: "Startup profiling".into(),
        });
        assert_eq!(
            board.session(t.session).unwrap().title,
            "↺ 12 · Startup profiling"
        );
        board.retitle(t.session, "plain".into());
        board.apply(AgentUpdate::Title {
            target: t.clone(),
            title: "Renamed".into(),
        });
        assert_eq!(board.session(t.session).unwrap().title, "Renamed");
    }

    #[test]
    fn notices_become_entries() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        board.apply(AgentUpdate::Notice {
            target: t.clone(),
            text: "⚠ Stop hook: blocked".into(),
        });
        let last = board.node(&t).unwrap().entries.last().unwrap();
        assert_eq!(last.kind, EntryKind::Notice);
    }

    #[test]
    fn titles_are_trimmed_at_a_word() {
        assert_eq!(title_from("Short"), "Short");
        let long =
            title_from("Investigate why the release build takes forty minutes on CI runners");
        assert!(long.ends_with('…') && long.chars().count() <= 41);
    }

    #[test]
    fn restored_sessions_never_collide_with_what_is_there() {
        let mut board = crate::mock::board();
        let copy = board.sessions[0].clone();
        let before = board.sessions.len();
        let ids = board.restore_sessions(vec![copy.clone()]);
        assert_eq!(board.sessions.len(), before + 1);
        assert_ne!(ids[0], copy.id, "a taken id is replaced");
        // Branch ids are board-wide: the copy's are all new.
        let mut seen = std::collections::HashSet::new();
        for session in &board.sessions {
            if let SessionBody::Agent(agent) = &session.body {
                agent.root.walk(&mut Vec::new(), &mut |_, n| {
                    assert!(seen.insert(n.id), "branch id {:?} twice", n.id);
                });
            }
        }
    }

    #[test]
    fn output_is_dated_and_the_date_is_saved() {
        let mut board = crate::mock::board();
        let target = board
            .target_at(board.sessions[0].id, &[])
            .expect("a branch");
        board.node_mut(&target).unwrap().output_at = None;
        board.apply(AgentUpdate::AppendText {
            target: target.clone(),
            text: "more".into(),
        });
        let at = board.node(&target).unwrap().output_at.expect("dated");
        assert!(unix_now() - at < 5);
        // Not output: usage doesn't date it.
        board.node_mut(&target).unwrap().output_at = Some(1);
        board.apply(AgentUpdate::Usage {
            target: target.clone(),
            usage: Default::default(),
        });
        assert_eq!(board.node(&target).unwrap().output_at, Some(1));
        // Saved and read back.
        let node = board.node(&target).unwrap().clone();
        let text = toml::to_string(&node).unwrap();
        let back: ReasoningNode = toml::from_str(&text).unwrap();
        assert_eq!(back.output_at, Some(1));
    }
}
