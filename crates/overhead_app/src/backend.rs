//! The seam between the UI and whatever runs agents and terminals.
//!
//! The UI submits [`AgentCommand`]s after it has already recorded the human
//! side on the board (the user's message, a new branch). The backend produces
//! [`AgentUpdate`]s — streamed text and status changes — which the workspace
//! drains with [`AgentBackend::poll`] and applies via `Board::apply`.
//!
//! [`MockBackend`] scripts plausible output so the UI can be built before real
//! agents are wired in.

use std::collections::VecDeque;
use std::path::PathBuf;

use crate::model::{
    AgentUpdate, Entry, EntryKind, FieldKind, FormAnswer, FormField, FormOption, FormResponse,
    QuestionForm, SessionId, Status, Target,
};

/// Per-session agent settings applied when a session is created or forked.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentDefaults {
    /// ACP session mode id (e.g. `default` = ask before acting).
    pub mode: String,
    /// Value for the agent's `model` config option (`default` = agent's choice).
    pub model: String,
    /// Offer the app's `submit_verdict` MCP tool (loop judges), when the
    /// agent supports MCP over ACP.
    pub verdict_tool: bool,
    /// The judge's named outcomes, offered as verdicts besides pass / fail.
    pub verdict_outcomes: Vec<String>,
    /// Offer the board tools (Settings → Agents → "Agent board tools").
    pub board_tools: bool,
    /// Take away Claude Code's own subagent tool (Agent), so helpers are
    /// started with the board tools instead (Settings → Agents).
    pub hide_agent_tool: bool,
    /// Costs are list-price estimates ([`costs_are_estimates`]): loops don't
    /// hold them against a budget.
    pub costs_are_estimates: bool,
}

/// Agents run against something other than Anthropic's API (a local model
/// via `ANTHROPIC_BASE_URL`, e.g. Ollama): the dollar figures Claude Code
/// reports are list-price estimates, not what anything costs, so they're
/// not shown.
/// The model server agents talk to when it isn't Anthropic's (Ollama, a
/// proxy): its host, for saying so ("localhost:11434").
pub fn model_server() -> Option<String> {
    let url = std::env::var("ANTHROPIC_BASE_URL").ok()?;
    let url = url.trim();
    if url.is_empty() || url.contains("anthropic.com") {
        return None;
    }
    let host = url.split("://").nth(1).unwrap_or(url);
    Some(host.trim_end_matches('/').to_string())
}

pub fn costs_are_estimates() -> bool {
    static LOCAL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOCAL.get_or_init(|| {
        std::env::var("ANTHROPIC_BASE_URL")
            .is_ok_and(|url| !url.trim().is_empty() && !url.contains("anthropic.com"))
    })
}

/// The model agents use when none is chosen, as the environment names it
/// (`ANTHROPIC_MODEL`, e.g. a local model), if it does.
pub fn env_model() -> Option<String> {
    std::env::var("ANTHROPIC_MODEL")
        .ok()
        .filter(|m| !m.trim().is_empty())
}

/// Something sent with a prompt besides its text.
#[derive(Clone, Debug, PartialEq)]
pub enum Attachment {
    /// Image bytes (a pasted screenshot, a dropped PNG).
    Image {
        name: String,
        mime: String,
        data: std::sync::Arc<[u8]>,
    },
    /// A file, sent as a link the agent reads itself.
    File { path: PathBuf },
}

impl Attachment {
    /// For chips and the board's user entry: "screenshot.png · 120 KB".
    pub fn label(&self) -> String {
        match self {
            Attachment::Image { name, data, .. } => {
                format!("{name} · {}", human_size(data.len()))
            }
            Attachment::File { path } => path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into(),
            ),
        }
    }

    /// The user's message as the board shows it: the text, then a line per
    /// attachment.
    pub fn annotate(text: &str, attachments: &[Attachment]) -> String {
        let mut out = text.to_string();
        for a in attachments {
            let icon = match a {
                Attachment::Image { .. } => "🖼",
                Attachment::File { .. } => "📎",
            };
            out.push_str(&format!("\n{icon} {}", a.label()));
        }
        out
    }
}

fn human_size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum AgentCommand {
    /// A new session's trunk was created with its first prompt.
    Start {
        target: Target,
        prompt: String,
        attachments: Vec<Attachment>,
        cwd: PathBuf,
        defaults: AgentDefaults,
    },
    /// A user message was added to `target`; respond on that branch.
    Send {
        target: Target,
        text: String,
        attachments: Vec<Attachment>,
    },
    /// `target` is a new branch forked from `parent`. With a prompt, the human
    /// steered it; without, the agent explores an alternative on its own.
    Fork {
        parent: Target,
        target: Target,
        /// The agent session to fork, and the cursor to cut it at (from the
        /// board). Falls back to the parent's live session when `None`.
        source: Option<(String, Option<String>)>,
        prompt: Option<String>,
        attachments: Vec<Attachment>,
        cwd: PathBuf,
        defaults: AgentDefaults,
    },
    /// Put a message into `target`'s running turn now (the board already
    /// shows it, tagged steered). Falls back to `Send` when no turn runs.
    Steer {
        target: Target,
        text: String,
        attachments: Vec<Attachment>,
    },
    /// Ask `target`'s agent a question on the side: a throwaway copy of its
    /// session (forked as it stands, unable to act) answers, and the branch
    /// itself never sees it. Answered with `AgentUpdate::AsideAnswered`.
    AskAside {
        target: Target,
        ask: u64,
        question: String,
        /// The branch's current turn as the board shows it
        /// (`meta::turn_so_far`).
        recent: String,
        /// The branch's whole conversation as the board shows it, for a
        /// fresh session (asked mid-turn with no fork point before it).
        history: String,
        /// Fork just before the current turn (its first message's cursor),
        /// asked mid-turn: a copy taken mid-run has a half-finished tool
        /// call it tries to finish.
        fork_at: Option<String>,
        cwd: PathBuf,
        defaults: AgentDefaults,
    },
    /// Done with an aside's session (`AsideAnswered::session`): close it, or
    /// with `keep`, carry on with it as that (new) branch.
    EndAside {
        session: String,
        keep: Option<(Target, AgentDefaults)>,
    },
    /// Stop work on a branch and hand control back to the human.
    Interrupt { target: Target },
    /// Silently drop work on a branch (e.g. it lost to a chosen sibling).
    Cancel { target: Target },
    /// Answer the branch's pending permission request (`None` = cancel it).
    Resolve {
        target: Target,
        option: Option<String>,
    },
    /// Respond to the branch's pending form (AskUserQuestion, elicitation).
    Answer {
        target: Target,
        response: FormResponse,
    },
    /// A subagent's branch was created: route agent session `child`'s
    /// traffic (buffered until now) to `target`.
    BindSubagent { target: Target, child: String },
    /// After a restart: `target` was bound to the agent's `agent_session`.
    /// Backends resume it lazily, the first time the branch is used.
    Attach {
        target: Target,
        agent_session: String,
        cwd: PathBuf,
        defaults: AgentDefaults,
    },
    /// The workspace's answer to a board tool call (`AgentUpdate::BoardRequest`).
    BoardReply {
        id: u64,
        text: String,
        is_error: bool,
    },
    /// The permission mode or model changed in Settings: apply it to the
    /// session's live (and dormant) agent sessions.
    Reconfigure {
        session: SessionId,
        defaults: AgentDefaults,
    },
    /// The session was deleted; drop any in-flight work.
    Close { session: SessionId },
    /// The session has been idle a while: close its agent sessions (their
    /// processes exit) but keep them resumable, as after a restart. The next
    /// message or fork resumes them (`cwd`/`defaults` for that).
    Sleep {
        session: SessionId,
        cwd: std::path::PathBuf,
        defaults: AgentDefaults,
    },
}

/// Whether the backend can take work.
#[derive(Clone, Debug, PartialEq)]
pub enum BackendStatus {
    Starting,
    Ready { name: String },
    Failed(String),
}

pub trait AgentBackend {
    fn submit(&mut self, command: AgentCommand);
    /// Output produced since the last poll.
    fn poll(&mut self) -> Vec<AgentUpdate>;
    fn status(&self) -> BackendStatus;
    /// Whether a message can go into a running turn (`AgentCommand::Steer`).
    fn can_steer(&self) -> bool {
        false
    }
    /// A scripted stand-in (the demo), not a real agent. Only its output
    /// pauses when "Animate the demo" is off.
    fn simulated(&self) -> bool {
        false
    }
}

/// A scripted branch: entries streamed a few characters per poll, then a final
/// status.
struct Script {
    target: Target,
    entries: VecDeque<Entry>,
    started_entry: bool,
    end: Status,
    /// Ask this instead of ending with `end`.
    ask: Option<QuestionForm>,
    /// Replies to messages sent mid-turn, in order: like Claude Code, each
    /// is taken in when the running script ends (`QueuedTaken`).
    then: VecDeque<Vec<Entry>>,
}

#[derive(Default)]
pub struct MockBackend {
    scripts: Vec<Script>,
    queued: Vec<AgentUpdate>,
    /// For fake user message ids.
    next_message: u64,
}

const CHARS_PER_POLL: usize = 6;

impl MockBackend {
    /// Like a real agent: give the user message an id and, when there's
    /// history before it, a fork cursor.
    fn acknowledge_message(&mut self, target: &Target, has_history: bool) {
        self.next_message += 1;
        let id = format!("mock-u{}", self.next_message);
        self.queued.push(AgentUpdate::UserMessageId {
            target: target.clone(),
            id: id.clone(),
        });
        if has_history {
            self.queued.push(AgentUpdate::Cursor {
                target: target.clone(),
                message_id: id.clone(),
                cursor: format!("before:{id}"),
            });
        }
    }

    /// Stream `entries` into `target`, then set `end`.
    pub fn script(
        &mut self,
        target: Target,
        entries: impl IntoIterator<Item = Entry>,
        end: Status,
    ) {
        self.scripts.retain(|s| s.target != target);
        self.scripts.push(Script {
            target,
            entries: entries.into_iter().collect(),
            started_entry: false,
            end,
            ask: None,
            then: VecDeque::new(),
        });
    }
}

/// A scripted judge / reviewer for `loops` judge prompts: asks for changes
/// (or gives its first named outcome) in round 1, approves (picking
/// candidate 2) from round 2.
fn demo_judge(prompt: &str) -> Option<Vec<Entry>> {
    use EntryKind::*;
    if !prompt.contains("VERDICT: PASS") {
        return None;
    }
    let round: u32 = prompt
        .split("round ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let picks = prompt.contains("WINNER:");
    let winner = if picks { "WINNER: 2\n" } else { "" };
    // A judge with named outcomes answers with the first one in round 1
    // (e.g. "needs a benchmark", which can send the loop somewhere else).
    let named = prompt
        .split_once("your verdict can be one of these outcomes: “")
        .and_then(|(_, rest)| rest.split_once('”'))
        .map(|(name, _)| name.to_string());
    let verdict = if let (1, Some(name)) = (round, &named) {
        format!(
            "Faster, but there's no benchmark to hold the gain.\n\nVERDICT: {name}\n{winner}FEEDBACK: Add a startup benchmark first."
        )
    } else if round >= 2 {
        format!(
            "Candidate work holds up: tests pass and cold start is 288ms.\n\nVERDICT: PASS\n{winner}FEEDBACK: Ship it."
        )
    } else {
        format!(
            "Good direction, not there yet: 512ms.\n\nVERDICT: FAIL\n{winner}FEEDBACK: Defer font loading too; it's the next biggest cost."
        )
    };
    Some(vec![
        Entry::new(
            Thought,
            format!("Round {round}: comparing the work against the goal."),
        ),
        Entry::new(Tool, "git diff --stat && cargo test -q"),
        Entry::new(Message, verdict),
    ])
}

/// A scripted loop iteration for prompts rendered by `loops::LoopPlan`
/// ("iteration N of at most M … end your reply with MARKER"): steady
/// progress, done on iteration 3.
fn demo_iteration(prompt: &str) -> Option<Vec<Entry>> {
    use EntryKind::*;
    // "This is iteration" in plans saved before loops said "round".
    let rest = prompt
        .split("This is round ")
        .nth(1)
        .or_else(|| prompt.split("This is iteration ").nth(1))?;
    let n: u32 = rest.split_whitespace().next()?.parse().ok()?;
    let marker = prompt
        .split("end your reply with ")
        .nth(1)
        .map(|m| m.trim().trim_end_matches('.'))
        .unwrap_or("");
    let ms = [742, 512, 288].get(n as usize - 1).copied().unwrap_or(288);
    let mut entries = vec![
        Entry::new(
            Thought,
            format!("Round {n}: measure, then remove the biggest cost."),
        ),
        Entry::new(Tool, "hyperfine --warmup 3 ./target/release/overhead"),
    ];
    entries.push(Entry::new(
        Message,
        if n >= 3 {
            format!("Cold start is {ms}ms, under the 300ms goal. Verified across 10 runs. {marker}")
        } else {
            format!("Cold start is {ms}ms (deferred font loading). Not under 300ms yet.")
        },
    ));
    Some(entries)
}

/// The form the demo agent asks (shaped like Claude's AskUserQuestion).
fn demo_question() -> QuestionForm {
    let choice = |v: &str, d: &str| FormOption {
        value: v.into(),
        label: v.into(),
        description: Some(d.into()),
    };
    QuestionForm {
        message: "Which cache should the session store use?".into(),
        fields: vec![
            FormField {
                key: "question_0".into(),
                title: Some("Cache".into()),
                prompt: None,
                kind: FieldKind::Choice {
                    options: vec![
                        choice("Redis", "Fast, persistent, one more service to run"),
                        choice("In-process LRU", "Simplest; lost on restart"),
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
            // A typed number too, so the demo shows every input.
            FormField {
                key: "ttl_minutes".into(),
                title: Some("TTL (minutes)".into()),
                prompt: None,
                kind: FieldKind::Number { integer: true },
                required: true,
            },
        ],
        answers: Default::default(),
        url: None,
        focus: None,
    }
}

fn excerpt(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let cut: String = line.chars().take(60).collect();
    if cut.len() < line.len() {
        format!("{cut}…")
    } else {
        cut
    }
}

impl AgentBackend for MockBackend {
    fn simulated(&self) -> bool {
        true
    }

    fn can_steer(&self) -> bool {
        true
    }

    fn submit(&mut self, command: AgentCommand) {
        use EntryKind::*;
        // Loop iterations (any way they arrive) get a scripted iteration.
        let loop_prompt = match &command {
            AgentCommand::Start { target, prompt, .. }
            | AgentCommand::Send {
                target,
                text: prompt,
                ..
            }
            | AgentCommand::Fork {
                target,
                prompt: Some(prompt),
                ..
            } => demo_judge(prompt)
                .or_else(|| demo_iteration(prompt))
                .map(|entries| (target.clone(), entries)),
            _ => None,
        };
        if let Some((target, entries)) = loop_prompt {
            let reuse = matches!(command, AgentCommand::Send { .. });
            self.acknowledge_message(&target, reuse);
            self.script(target, entries, Status::Waiting);
            return;
        }
        match command {
            AgentCommand::Start { target, prompt, .. } if prompt.contains("ask me") => {
                // Demo of AskUserQuestion: think, then ask.
                self.acknowledge_message(&target, false);
                self.script(
                    target.clone(),
                    [Entry::new(
                        Thought,
                        "Two reasonable choices here; better to ask.",
                    )],
                    Status::Waiting,
                );
                if let Some(script) = self.scripts.last_mut() {
                    script.ask = Some(demo_question());
                }
            }
            AgentCommand::Start { target, prompt, .. } => {
                self.acknowledge_message(&target, false);
                self.script(
                target,
                [
                    Entry::new(Thought, format!("Planning: {}", excerpt(&prompt))),
                    Entry::new(Tool, "git status --short"),
                    Entry::new(Tool, "rg --files | head -40"),
                    Entry::new(
                        Message,
                        "I have a plan in three steps. Want me to proceed, or explore alternatives first?",
                    ),
                ],
                Status::Waiting,
            );
            }
            AgentCommand::Send { target, text, .. } => {
                let reply = vec![
                    Entry::new(
                        Thought,
                        format!("Taking that into account: “{}”", excerpt(&text)),
                    ),
                    Entry::new(Tool, "read_file src/lib.rs"),
                    Entry::new(Message, "Updated the approach accordingly. What next?"),
                ];
                // Mid-turn: queued behind the running script.
                if let Some(running) = self.scripts.iter_mut().find(|s| s.target == target) {
                    running.then.push_back(reply);
                    return;
                }
                self.acknowledge_message(&target, true);
                self.script(target, reply, Status::Waiting);
            }
            AgentCommand::Fork {
                target,
                prompt: Some(text),
                ..
            } => {
                self.acknowledge_message(&target, true);
                self.script(
                    target,
                    [
                        Entry::new(
                            Thought,
                            format!("Taking that into account: “{}”", excerpt(&text)),
                        ),
                        Entry::new(Tool, "read_file src/lib.rs"),
                        Entry::new(Message, "Updated the approach accordingly. What next?"),
                    ],
                    Status::Waiting,
                );
            }
            AgentCommand::Fork {
                target,
                prompt: None,
                ..
            } => self.script(
                target,
                [
                    Entry::new(
                        Thought,
                        "Exploring this alternative in parallel with its siblings.",
                    ),
                    Entry::new(Tool, "read_file src/lib.rs"),
                    Entry::new(Message, "Viable. Summarized trade-offs for comparison."),
                ],
                Status::Done,
            ),
            // A demo answer, as a copy of the agent would give.
            AgentCommand::AskAside {
                target,
                ask,
                question,
                ..
            } => {
                self.next_message += 1;
                self.queued.push(AgentUpdate::AsideAnswered {
                    target,
                    ask,
                    session: Some(format!("mock-aside-{}", self.next_message)),
                    answer: Ok(format!(
                        "On “{}”: I'm partway through. I've read the code and I'm making the \
                         change now; next I'll run the tests. Nothing is blocking me.",
                        excerpt(&question)
                    )),
                });
            }
            AgentCommand::EndAside { .. } => {}
            // Like a steered Claude: it reads the message at once and turns
            // to it, dropping what it was about to write.
            AgentCommand::Steer { target, text, .. } => {
                self.acknowledge_message(&target, true);
                self.script(
                    target,
                    [
                        Entry::new(Thought, format!("Changing course: “{}”", excerpt(&text))),
                        Entry::new(Message, "Done that way instead. What next?"),
                    ],
                    Status::Waiting,
                );
            }
            AgentCommand::Interrupt { target } => {
                let was_running = self.scripts.iter().any(|s| s.target == target);
                self.scripts.retain(|s| s.target != target);
                if was_running {
                    self.queued.push(AgentUpdate::BeginEntry {
                        target: target.clone(),
                        kind: Message,
                    });
                    self.queued.push(AgentUpdate::AppendText {
                        target: target.clone(),
                        text: "Interrupted.".into(),
                    });
                }
                self.queued.push(AgentUpdate::SetStatus {
                    target,
                    status: Status::Waiting,
                });
            }
            AgentCommand::Cancel { target } => self.scripts.retain(|s| s.target != target),
            AgentCommand::Resolve { .. }
            | AgentCommand::Reconfigure { .. }
            | AgentCommand::BoardReply { .. }
            | AgentCommand::Attach { .. }
            | AgentCommand::BindSubagent { .. } => {}
            AgentCommand::Answer { target, response } => {
                self.queued.push(AgentUpdate::QuestionResolved {
                    target: target.clone(),
                });
                let reply = match &response {
                    FormResponse::Accept(answers) => {
                        let picked: Vec<String> = answers
                            .values()
                            .map(|a| match a {
                                FormAnswer::Choices(c) => c.join(", "),
                                FormAnswer::Text(t) => t.clone(),
                                FormAnswer::Number(n) => n.to_string(),
                                FormAnswer::Bool(b) => b.to_string(),
                            })
                            .collect();
                        format!("Going with: {}.", picked.join("; "))
                    }
                    FormResponse::Decline => "No preference given; picking the default.".into(),
                    FormResponse::Cancel => "Stopped, as requested.".into(),
                };
                self.queued.push(AgentUpdate::Notice {
                    target: target.clone(),
                    text: "ℹ Stop hook: formatted 2 files".into(),
                });
                self.script(target, [Entry::new(Message, reply)], Status::Waiting);
            }
            AgentCommand::Close { session } => {
                self.scripts.retain(|s| s.target.session != session);
            }
            AgentCommand::Sleep { .. } => {}
        }
    }

    fn status(&self) -> BackendStatus {
        BackendStatus::Ready {
            name: "demo".into(),
        }
    }

    fn poll(&mut self) -> Vec<AgentUpdate> {
        let mut out = std::mem::take(&mut self.queued);
        let next_message = &mut self.next_message;
        self.scripts.retain_mut(|script| {
            if script.entries.is_empty()
                && let Some(next) = script.then.pop_front()
            {
                out.push(AgentUpdate::QueuedTaken {
                    target: script.target.clone(),
                });
                *next_message += 1;
                out.push(AgentUpdate::UserMessageId {
                    target: script.target.clone(),
                    id: format!("mock-u{next_message}"),
                });
                script.entries = next.into();
                script.started_entry = false;
                return true;
            }
            let Some(entry) = script.entries.front_mut() else {
                out.push(match script.ask.take() {
                    Some(form) => AgentUpdate::QuestionAsked {
                        target: script.target.clone(),
                        form,
                    },
                    None => AgentUpdate::SetStatus {
                        target: script.target.clone(),
                        status: script.end,
                    },
                });
                return false;
            };
            if !script.started_entry {
                out.push(AgentUpdate::BeginEntry {
                    target: script.target.clone(),
                    kind: entry.kind,
                });
                script.started_entry = true;
            }
            let split = entry
                .text
                .char_indices()
                .nth(CHARS_PER_POLL)
                .map_or(entry.text.len(), |(i, _)| i);
            let chunk: String = entry.text.drain(..split).collect();
            out.push(AgentUpdate::AppendText {
                target: script.target.clone(),
                text: chunk,
            });
            if entry.text.is_empty() {
                if let Some(detail) = entry.detail.take() {
                    out.push(AgentUpdate::EntryDetail {
                        target: script.target.clone(),
                        detail,
                    });
                }
                script.entries.pop_front();
                script.started_entry = false;
            }
            true
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Board, Placement};

    fn test_defaults() -> AgentDefaults {
        AgentDefaults {
            mode: "default".into(),
            model: "default".into(),
            verdict_tool: false,
            verdict_outcomes: Vec::new(),
            board_tools: false,
            hide_agent_tool: false,
            costs_are_estimates: false,
        }
    }

    fn drain(backend: &mut MockBackend, board: &mut Board) {
        for _ in 0..500 {
            for update in backend.poll() {
                board.apply(update);
            }
        }
    }

    #[test]
    fn attachments_are_listed_under_the_message() {
        let image = Attachment::Image {
            name: "pasted-1.png".into(),
            mime: "image/png".into(),
            data: vec![0u8; 3000].into(),
        };
        let file = Attachment::File {
            path: "/r/src/main.rs".into(),
        };
        assert_eq!(
            Attachment::annotate("What's wrong here?", &[image, file]),
            "What's wrong here?\n🖼 pasted-1.png · 3 KB\n📎 main.rs"
        );
        assert_eq!(Attachment::annotate("hi", &[]), "hi");
    }

    #[test]
    fn start_streams_a_reply_and_waits_for_input() {
        let mut board = Board::default();
        let mut backend = MockBackend::default();
        let trunk = board.create_agent_session(Placement::default(), "Refactor auth", "m");
        backend.submit(AgentCommand::Start {
            target: trunk.clone(),
            prompt: "Refactor auth".into(),
            attachments: Vec::new(),
            cwd: PathBuf::new(),
            defaults: test_defaults(),
        });
        drain(&mut backend, &mut board);
        let node = board.node(&trunk).unwrap();
        assert_eq!(node.status, Status::Waiting);
        assert_eq!(node.entries.len(), 5);
        assert!(node.entries[1].text.contains("Refactor auth"));
        assert_eq!(board.waiting_targets(), vec![trunk]);
    }

    /// Like Claude Code: a message sent while a reply streams is taken in
    /// when that reply ends, and answered after it.
    #[test]
    fn a_message_sent_mid_reply_is_answered_after_it() {
        let mut board = Board::default();
        let mut backend = MockBackend::default();
        let trunk = board.create_agent_session(Placement::default(), "x", "m");
        backend.submit(AgentCommand::Start {
            target: trunk.clone(),
            prompt: "x".into(),
            attachments: Vec::new(),
            cwd: PathBuf::new(),
            defaults: test_defaults(),
        });
        for u in backend.poll() {
            board.apply(u);
        }
        board.send(&trunk, "also y");
        backend.submit(AgentCommand::Send {
            target: trunk.clone(),
            text: "also y".into(),
            attachments: Vec::new(),
        });
        assert_eq!(board.node(&trunk).unwrap().queued, ["also y"]);
        drain(&mut backend, &mut board);
        let node = board.node(&trunk).unwrap();
        assert!(node.queued.is_empty());
        assert_eq!(node.status, Status::Waiting);
        let at = node
            .entries
            .iter()
            .position(|e| e.text == "also y")
            .expect("taken in");
        // The first reply finished before it; the second answers it.
        assert_eq!(at, 5);
        assert!(node.entries[at + 1].text.contains("also y"));
        assert!(node.entries[at].id.is_some());
    }

    /// Steering: the agent turns to the message at once.
    #[test]
    fn a_steered_message_is_answered_right_away() {
        let mut board = Board::default();
        let mut backend = MockBackend::default();
        let trunk = board.create_agent_session(Placement::default(), "x", "m");
        backend.submit(AgentCommand::Start {
            target: trunk.clone(),
            prompt: "x".into(),
            attachments: Vec::new(),
            cwd: PathBuf::new(),
            defaults: test_defaults(),
        });
        for u in backend.poll() {
            board.apply(u);
        }
        board.steer(&trunk, "use tabs");
        backend.submit(AgentCommand::Steer {
            target: trunk.clone(),
            text: "use tabs".into(),
            attachments: Vec::new(),
        });
        drain(&mut backend, &mut board);
        let node = board.node(&trunk).unwrap();
        let at = node.entries.iter().position(|e| e.steered).unwrap();
        assert!(node.entries[at + 1].text.contains("use tabs"));
        assert_eq!(node.status, Status::Waiting);
        assert!(backend.can_steer());
    }

    #[test]
    fn an_aside_gets_a_demo_answer() {
        let mut backend = MockBackend::default();
        let target = Target {
            session: crate::model::SessionId(1),
            node: crate::model::NodeId(0),
        };
        backend.submit(AgentCommand::AskAside {
            target: target.clone(),
            ask: 7,
            question: "How's it going?".into(),
            recent: String::new(),
            history: String::new(),
            fork_at: None,
            cwd: PathBuf::new(),
            defaults: test_defaults(),
        });
        let answered = backend.poll().into_iter().any(|u| {
            matches!(
                u,
                AgentUpdate::AsideAnswered {
                    ask: 7,
                    session: Some(_),
                    answer: Ok(_),
                    ..
                }
            )
        });
        assert!(answered);
    }

    #[test]
    fn interrupt_stops_streaming() {
        let mut board = Board::default();
        let mut backend = MockBackend::default();
        let trunk = board.create_agent_session(Placement::default(), "x", "m");
        backend.submit(AgentCommand::Start {
            target: trunk.clone(),
            prompt: "x".into(),
            attachments: Vec::new(),
            cwd: PathBuf::new(),
            defaults: test_defaults(),
        });
        for u in backend.poll() {
            board.apply(u);
        }
        backend.submit(AgentCommand::Interrupt {
            target: trunk.clone(),
        });
        drain(&mut backend, &mut board);
        let node = board.node(&trunk).unwrap();
        assert_eq!(node.status, Status::Waiting);
        assert_eq!(node.entries.last().unwrap().text, "Interrupted.");
    }
}
