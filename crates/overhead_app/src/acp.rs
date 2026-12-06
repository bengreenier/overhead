//! [`AgentBackend`] over the Agent Client Protocol.
//!
//! One agent process (e.g. the Claude ACP adapter) hosts every session. The
//! connection runs on its own thread with a small futures executor; the UI
//! talks to it through channels:
//!
//! - [`AgentCommand`]s go in. Each becomes a task on the connection, so many
//!   branches can stream at once.
//! - [`AgentUpdate`]s come out, mapped from ACP `session/update`
//!   notifications and permission requests, keyed by our [`Target`].
//!
//! Every branch of our tree is its own ACP session; forks use `session/fork`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    CancelNotification, ClientCapabilities, ClientSessionCapabilities, CloseSessionRequest,
    ContentBlock, CreateElicitationRequest, CreateElicitationResponse, CursorId, ElicitationAction,
    ElicitationCapabilities, ElicitationFormCapabilities, ElicitationUrlCapabilities,
    ForkSessionRequest, InitializeRequest, McpError, McpServer, McpServerAcp, MessageMcpRequest,
    MessageMcpResponse, NewSessionRequest, NoticeCapabilities, PermissionOptionKind, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    ResumeSessionRequest, SelectedPermissionOutcome, SessionConfigValueId,
    SessionId as AcpSessionId, SessionNotification, SessionUpdate, SetSessionConfigOptionRequest,
    SetSessionModeRequest, StopReason, SubagentCapabilities, TextContent, ToolCallStatus,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client};
use futures::StreamExt;
use futures::channel::mpsc as fmpsc;

use crate::backend::{AgentBackend, AgentCommand, AgentDefaults, Attachment, BackendStatus};
use crate::forms;
use crate::model::{
    AgentUpdate, EntryKind, FormResponse, PermissionChoice, PermissionRequest, QuestionForm,
    SessionId, Status, Target, ToolStatus, Usage,
};

/// How to launch the agent process.
#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub command: PathBuf,
    pub env: Vec<(String, String)>,
}

/// Where the agent binary came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentSource {
    Env,
    Setting,
    Path,
}

impl AgentSource {
    pub fn label(self) -> &'static str {
        match self {
            // Shown as "From … · status" under Settings → Agents.
            AgentSource::Env => "$OVERHEAD_AGENT",
            AgentSource::Setting => "your choice here",
            AgentSource::Path => "claude-agent-acp on your PATH",
        }
    }
}

/// Find the agent to run: `$OVERHEAD_AGENT`, then the Settings choice
/// (`setting`), then `claude-agent-acp` on `PATH` (or where installers put
/// it: an app opened from the Dock doesn't get the shell's PATH). Nothing
/// is bundled: any ACP agent will do. A Settings choice
/// that doesn't exist is an error, not a silent fallback. Points the adapter
/// at the installed `claude` when there is one.
pub fn resolve_agent(setting: Option<&str>) -> Result<(AgentConfig, AgentSource), String> {
    let env = std::env::var_os("OVERHEAD_AGENT").map(PathBuf::from);
    let (command, source) = if let Some(path) = env {
        (path, AgentSource::Env)
    } else if let Some(path) = setting {
        let path = expand_home(path);
        if !path.is_file() {
            return Err(format!(
                "The agent chosen in Settings doesn't exist: {}",
                path.display()
            ));
        }
        (path, AgentSource::Setting)
    } else if let Some(path) = which("claude-agent-acp").or_else(|| installed("claude-agent-acp")) {
        (path, AgentSource::Path)
    } else {
        // Short: it's shown in the top bar. Settings → Agents explains
        // where overhead looks (PATH, $OVERHEAD_AGENT).
        return Err("No agent yet: choose any ACP agent in Settings → Agents".to_string());
    };
    // The adapter runs the Claude Code it ships with, which always matches
    // it. We used to point it at the `claude` on PATH, but adapters from
    // v0.114.0 refuse an installed Claude Code older than they need (MCP
    // servers go over stdin), so every session with our tools failed to
    // start. A CLAUDE_CODE_EXECUTABLE the user set still reaches it: the
    // agent inherits our environment.
    let mut env = Vec::new();
    // Claude Code ends any MCP tool call after a fixed wall-clock limit
    // (progress doesn't extend it). The board tools' `wait` and
    // `branch_self` may take up to 30 minutes: leave them room, unless the
    // user set their own.
    if std::env::var_os("MCP_TOOL_TIMEOUT").is_none() {
        env.push(("MCP_TOOL_TIMEOUT".into(), MCP_TOOL_TIMEOUT_MS.to_string()));
    }
    Ok((AgentConfig { command, env }, source))
}

/// Resolve and start the agent; also what Settings → Agents shows.
pub fn spawn_agent(setting: Option<&str>) -> (AcpBackend, crate::settings::AgentInfo) {
    match resolve_agent(setting) {
        Ok((config, source)) => {
            let info = crate::settings::AgentInfo {
                path: Some(config.command.display().to_string()),
                source: source.label().into(),
                ..Default::default()
            };
            (AcpBackend::spawn(Ok(config)), info)
        }
        Err(e) => {
            let info = crate::settings::AgentInfo {
                error: Some(e.clone()),
                ..Default::default()
            };
            (AcpBackend::spawn(Err(e)), info)
        }
    }
}

/// `~/x` → `$HOME/x`.
fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

/// `name` where installers usually put it, for when PATH is the GUI's
/// short default (an app opened from the Dock or Finder).
fn installed(name: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    [
        Some(PathBuf::from("/opt/homebrew/bin")),
        Some(PathBuf::from("/usr/local/bin")),
        home.as_ref().map(|h| h.join(".local/bin")),
    ]
    .into_iter()
    .flatten()
    .map(|dir| dir.join(name))
    .find(|p| p.is_file())
}

fn which(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|p| p.join(name))
        .find(|p| p.is_file())
}

/// Callback that answers one pending form with response JSON (the shape of
/// `CreateElicitationResponse`, shared by v1 and v2).
type FormReply = Box<dyn FnOnce(serde_json::Value) + Send>;

/// Render an ACP notice (v1 or v2, as JSON) as one entry's text.
fn notice_text(notice: &serde_json::Value) -> String {
    let glyph = match notice["severity"].as_str() {
        Some("warning") => "⚠",
        Some("error") => "⛔",
        _ => "ℹ",
    };
    let title = notice["title"].as_str().unwrap_or("");
    match notice["description"].as_str().filter(|d| !d.is_empty()) {
        Some(description) => format!("{glyph} {title}\n{description}"),
        None => format!("{glyph} {title}"),
    }
}

/// Callback that answers one pending permission request.
type Answer = Box<dyn FnOnce(Option<String>) + Send>;

/// State shared by the connection's handlers and command tasks.
struct Shared {
    updates: mpsc::Sender<AgentUpdate>,
    /// ACP session id → our branch.
    targets: Mutex<HashMap<String, Target>>,
    /// Our branch → ACP session id.
    sessions: Mutex<HashMap<Target, AcpSessionId>>,
    permissions: Mutex<HashMap<Target, Answer>>,
    /// Pending forms (elicitations) and how to answer each.
    forms: Mutex<HashMap<Target, (QuestionForm, FormReply)>>,
    /// Sessions from a previous run, resumed on first use.
    dormant: Mutex<HashMap<Target, Dormant>>,
    /// v2: branches whose current turn has been seen running (so an `idle`
    /// state ends it), and branches replaying history during a resume.
    #[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]
    active: Mutex<std::collections::HashSet<Target>>,
    #[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]
    replaying: Mutex<std::collections::HashSet<Target>>,
    /// Subagents announced but not yet given a branch: their traffic waits
    /// here until the board creates one (`AgentCommand::BindSubagent`).
    pending_children: Mutex<HashMap<String, PendingChild>>,
    /// Agent session ids that are subagents (bound to their branch).
    children: Mutex<std::collections::HashSet<String>>,
    /// v1: how many prompts of ours each branch has in flight (so a turn the
    /// agent started itself can tell whether it ends with the branch idle).
    /// More than one when the human sends while a turn runs: the adapter
    /// queues it (`promptQueueing`) and Claude Code takes it in at the next
    /// step, which ends the first prompt early with an empty result. Only
    /// the last one to end settles the branch.
    prompting: Mutex<HashMap<Target, usize>>,
    /// The agent accepts MCP servers over ACP (`mcp_capabilities.acp`).
    mcp_over_acp: AtomicBool,
    /// Throwaway copies of a session answering an aside
    /// (`AgentCommand::AskAside`), by session id. They have no branch; their
    /// permission requests are refused.
    asides: Mutex<HashMap<String, AsideState>>,
    /// A message can go into a running turn: v1 agents that advertise
    /// `_meta.steering.supported` on initialize, and every v2 agent (a
    /// prompt sent mid-turn steers there).
    steering: Arc<AtomicBool>,
    /// The agent takes images in prompts (`prompt_capabilities.image`).
    images: AtomicBool,
    /// v2: the agent lists its background work on state updates, so counting
    /// task starts and wake-ups (the v1 heuristic) is off.
    #[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]
    lists_background: AtomicBool,
    /// Our MCP-over-ACP server ids → the branch each was offered to, and
    /// which tools it offers.
    app_servers: Mutex<HashMap<String, (Target, crate::app_tools::Offer)>>,
    next_server: AtomicU64,
    /// Board tool calls waiting on the workspace: request id → how to
    /// answer the agent (the transport's responder, wrapped).
    board_replies: Mutex<HashMap<u64, Respond>>,
    next_board: AtomicU64,
    /// The agent's last few stderr lines: why it died, if it does before
    /// answering (`AcpBackend::spawn`'s start deadline quotes them).
    stderr_tail: Mutex<std::collections::VecDeque<String>>,
}

/// How to answer one inner MCP request (wraps the transport's responder).
type Respond = Box<dyn FnOnce(crate::app_tools::Reply) + Send>;

/// Claude Code's MCP tool-call limit for our agents: past the board tools'
/// longest wait (30 minutes).
const MCP_TOOL_TIMEOUT_MS: u64 = 31 * 60 * 1000;

/// `_meta` for a new, forked or resumed session: Claude Code options from
/// the app (claude-agent-acp hands `_meta.claudeCode.options` to Claude
/// Code), and, for agents with the board tools, a short primer appended to
/// the system prompt (`_meta.systemPrompt.append`). `None` when there's
/// nothing to say.
fn session_meta(defaults: &AgentDefaults) -> Option<serde_json::Map<String, serde_json::Value>> {
    let mut meta = serde_json::Map::new();
    if defaults.hide_agent_tool {
        // "Task" is the Agent tool's older name.
        meta.insert(
            "claudeCode".into(),
            serde_json::json!({"options": {"disallowedTools": ["Agent", "Task"]}}),
        );
    }
    if defaults.board_tools {
        meta.insert(
            "systemPrompt".into(),
            serde_json::json!({"append": crate::board_tools::PRIMER}),
        );
    }
    (!meta.is_empty()).then_some(meta)
}

/// Session options for an aside's copy: no tools at all, so it can only
/// answer (a small model told "don't run tools" still tried to redo the
/// work). The app's MCP servers aren't given to it either.
fn aside_meta() -> Option<serde_json::Map<String, serde_json::Value>> {
    serde_json::json!({"claudeCode": {"options": {"tools": []}}})
        .as_object()
        .cloned()
}

/// A subagent's traffic from before its branch exists.
#[derive(Default)]
struct PendingChild {
    notifications: Vec<SessionNotification>,
    permissions: Vec<(RequestPermissionRequest, Answer)>,
    status: Option<Status>,
}

/// A subagent's `state` (ACP JSON) as a branch status. `requires_action`
/// is left to the permission request that comes with it.
fn subagent_status(state: &serde_json::Value) -> Option<Status> {
    match state["state"].as_str()? {
        "running" => Some(Status::Running),
        "idle" => Some(match state["stopReason"].as_str() {
            Some("refusal") => Status::Failed,
            _ => Status::Done,
        }),
        _ => None,
    }
}

/// A session message's text, without Claude's bookkeeping tags
/// (`<tools-used-before-summary>…</tools-used-before-summary>`).
fn session_message_text(content: &serde_json::Value) -> String {
    let text = content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    let mut out = text.as_str();
    let mut kept = String::new();
    while let Some(start) = out.find("<tools-used-before-summary>") {
        kept.push_str(&out[..start]);
        match out[start..].find("</tools-used-before-summary>") {
            Some(end) => out = &out[start + end + "</tools-used-before-summary>".len()..],
            None => {
                out = "";
                break;
            }
        }
    }
    kept.push_str(out);
    kept.trim().to_string()
}

/// A saved branch whose agent session hasn't been resumed yet.
struct Dormant {
    id: AcpSessionId,
    cwd: PathBuf,
    defaults: AgentDefaults,
}

impl Shared {
    fn send(&self, update: AgentUpdate) {
        let _ = self.updates.send(update);
    }

    /// New mode and model for `session`: dormant branches pick them up when
    /// resumed; returns the live agent sessions to reconfigure now
    /// (subagents follow their parent, so they're left out).
    fn retune(
        &self,
        session: crate::model::SessionId,
        defaults: &AgentDefaults,
    ) -> Vec<(Target, AcpSessionId)> {
        for (_, d) in self
            .dormant
            .lock()
            .unwrap()
            .iter_mut()
            .filter(|(t, _)| t.session == session)
        {
            d.defaults.mode = defaults.mode.clone();
            d.defaults.model = defaults.model.clone();
        }
        let children = self.children.lock().unwrap();
        self.sessions
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, id)| t.session == session && !children.contains(&id.to_string()))
            .map(|(t, id)| (t.clone(), id.clone()))
            .collect()
    }

    /// Register the app's MCP server for a new or forked session, returning
    /// its id: the verdict tool for loop judges and/or the board tools, if
    /// the agent can take them. Each transport wraps the id in its own
    /// `McpServer::Acp`.
    fn offer_app_server(&self, target: &Target, defaults: &AgentDefaults) -> Option<String> {
        let offer = crate::app_tools::Offer {
            verdict: defaults.verdict_tool,
            board: defaults.board_tools,
            outcomes: defaults.verdict_outcomes.clone(),
        };
        if !(offer.verdict || offer.board) || !self.mcp_over_acp.load(Ordering::Relaxed) {
            return None;
        }
        // Ids are never reused on a connection.
        let id = format!(
            "overhead-{}",
            self.next_server.fetch_add(1, Ordering::Relaxed)
        );
        self.app_servers
            .lock()
            .unwrap()
            .insert(id.clone(), (target.clone(), offer));
        Some(id)
    }

    /// v1 session/new and session/fork `mcp_servers`.
    fn app_servers_for(&self, target: &Target, defaults: &AgentDefaults) -> Vec<McpServer> {
        self.offer_app_server(target, defaults)
            .map(|id| McpServer::Acp(McpServerAcp::new(crate::app_tools::SERVER_NAME, id)))
            .into_iter()
            .collect()
    }

    /// Whether a permission request (its title and the tool call as JSON) is
    /// for the app's own MCP tool, on a branch we offered it to.
    fn is_app_tool(&self, target: &Target, title: Option<&str>, tool_call_json: &str) -> bool {
        let offered = self
            .app_servers
            .lock()
            .unwrap()
            .values()
            .any(|(t, _)| t == target);
        if !offered {
            return false;
        }
        // Any of our tools: their own policy (caps, approval cards) applies
        // in the workspace, not the agent's generic MCP prompt.
        let server = crate::app_tools::SERVER_NAME;
        let full = format!("mcp__{server}__");
        let shown = format!("{server}: ");
        title.is_some_and(|t| t.starts_with(&shown)) || tool_call_json.contains(&full)
    }

    /// One inner MCP request from the agent to an app server, either
    /// transport, answered through `respond`: now, or (a board tool call)
    /// once the workspace replies (`answer_board`). The connection never
    /// blocks on it, so a `wait` can outlive many other messages.
    fn handle_mcp(
        &self,
        server_id: &str,
        method: &str,
        params: Option<&serde_json::Map<String, serde_json::Value>>,
        respond: Respond,
    ) {
        use crate::app_tools::{Outcome, Reply};
        let server = self.app_servers.lock().unwrap().get(server_id).cloned();
        let Some((target, offer)) = server else {
            return respond(Reply::Error(-32001, "Unknown server".into()));
        };
        let outcome = crate::app_tools::handle_with(method, params, &offer);
        if std::env::var_os("OVERHEAD_DEBUG_MCP").is_some() {
            eprintln!("[mcp] {method} {params:?} -> {outcome:?}");
        }
        match outcome {
            Outcome::Reply(reply) => respond(reply),
            Outcome::Verdict(reply, verdict) => {
                self.send(AgentUpdate::Verdict { target, verdict });
                respond(reply);
            }
            Outcome::Board(tool, args) => {
                let id = self.next_board.fetch_add(1, Ordering::Relaxed);
                self.board_replies.lock().unwrap().insert(id, respond);
                self.send(AgentUpdate::BoardRequest {
                    id,
                    caller: target,
                    tool,
                    args,
                });
            }
        }
    }

    /// The workspace answered board tool call `id`.
    fn answer_board(&self, id: u64, text: &str, is_error: bool) {
        if let Some(respond) = self.board_replies.lock().unwrap().remove(&id) {
            respond(crate::app_tools::Reply::Result(
                crate::app_tools::tool_text(text, is_error),
            ));
        }
    }

    /// v1 `mcp/message`.
    fn on_mcp_message(
        &self,
        request: MessageMcpRequest,
        respond: impl FnOnce(MessageMcpResponse) + Send + 'static,
    ) {
        self.handle_mcp(
            &request.server_id.0,
            &request.method,
            request.params.as_ref(),
            Box::new(move |reply| {
                respond(match reply {
                    crate::app_tools::Reply::Result(value) => MessageMcpResponse::success(value),
                    crate::app_tools::Reply::Error(code, message) => {
                        MessageMcpResponse::error(McpError::new(code, message))
                    }
                })
            }),
        );
    }

    fn error(&self, target: &Target, message: impl std::fmt::Display) {
        self.send(AgentUpdate::Error {
            target: target.clone(),
            message: message.to_string(),
        });
    }

    fn new(updates: mpsc::Sender<AgentUpdate>) -> Self {
        Self {
            updates,
            targets: Mutex::default(),
            sessions: Mutex::default(),
            permissions: Mutex::default(),
            forms: Mutex::default(),
            dormant: Mutex::default(),
            active: Mutex::default(),
            replaying: Mutex::default(),
            mcp_over_acp: AtomicBool::new(false),
            images: AtomicBool::new(false),
            lists_background: AtomicBool::new(false),
            app_servers: Mutex::default(),
            next_server: AtomicU64::new(0),
            board_replies: Mutex::default(),
            next_board: AtomicU64::new(1),
            stderr_tail: Mutex::default(),
            pending_children: Mutex::default(),
            children: Mutex::default(),
            prompting: Mutex::default(),
            steering: Arc::default(),
            asides: Mutex::default(),
        }
    }

    fn bind(&self, target: &Target, id: AcpSessionId) {
        self.targets
            .lock()
            .unwrap()
            .insert(id.to_string(), target.clone());
        self.sessions
            .lock()
            .unwrap()
            .insert(target.clone(), id.clone());
        // Record it on the board so the branch can be resumed after a restart.
        self.send(AgentUpdate::Bound {
            target: target.clone(),
            agent_session: id.to_string(),
        });
    }

    /// The branch's live session, resuming a dormant one if needed.
    async fn live_session(
        &self,
        cx: &ConnectionTo<Agent>,
        target: &Target,
    ) -> Option<AcpSessionId> {
        if let Some(id) = self.session_of(target) {
            return Some(id);
        }
        let dormant = self.dormant.lock().unwrap().remove(target)?;
        match cx
            .send_request(
                ResumeSessionRequest::new(dormant.id.clone(), dormant.cwd)
                    .meta(session_meta(&dormant.defaults)),
            )
            .block_task()
            .await
        {
            Ok(_) => {
                self.bind(target, dormant.id.clone());
                // A resumed session must not fall back to the agent's own
                // default mode.
                configure(cx, self, target, &dormant.id, &dormant.defaults).await;
                Some(dormant.id)
            }
            Err(e) => {
                self.error(
                    target,
                    format!("Couldn't resume this branch's session: {e}"),
                );
                None
            }
        }
    }

    /// What to fork for a new branch off `parent`: the board's (session,
    /// cursor) when known, else the parent's live or dormant session.
    fn fork_source(
        &self,
        parent: &Target,
        source: Option<(String, Option<String>)>,
    ) -> Option<(AcpSessionId, Option<String>)> {
        match source {
            Some((id, cursor)) => Some((AcpSessionId::new(id), cursor)),
            None => self.forkable_session(parent).map(|id| (id, None)),
        }
    }

    /// A session id to fork from: live or dormant (forking reads the stored
    /// transcript, so the parent needn't be resumed).
    /// Put session `session`'s bound agent sessions to sleep: each becomes
    /// dormant (resumed on demand, as after a restart) and the ones to close
    /// are returned. Not while it has subagents (they run in its process).
    fn sleep(
        &self,
        session: SessionId,
        cwd: &std::path::Path,
        defaults: &AgentDefaults,
    ) -> Vec<AcpSessionId> {
        let bound: Vec<(Target, AcpSessionId)> = self
            .sessions
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| t.session == session)
            .map(|(t, id)| (t.clone(), id.clone()))
            .collect();
        let children = self.children.lock().unwrap().clone();
        // Subagents live in their parent's process: leave it running.
        if bound
            .iter()
            .any(|(_, id)| children.contains(&id.to_string()))
        {
            return Vec::new();
        }
        let mut close = Vec::new();
        for (target, id) in bound {
            self.withdraw(&target);
            self.sessions.lock().unwrap().remove(&target);
            self.targets.lock().unwrap().remove(&id.to_string());
            self.dormant.lock().unwrap().insert(
                target,
                Dormant {
                    id: id.clone(),
                    cwd: cwd.to_path_buf(),
                    defaults: defaults.clone(),
                },
            );
            close.push(id);
        }
        close
    }

    fn forkable_session(&self, target: &Target) -> Option<AcpSessionId> {
        self.session_of(target).or_else(|| {
            self.dormant
                .lock()
                .unwrap()
                .get(target)
                .map(|d| d.id.clone())
        })
    }

    fn session_of(&self, target: &Target) -> Option<AcpSessionId> {
        self.sessions.lock().unwrap().get(target).cloned()
    }

    fn target_of(&self, id: &AcpSessionId) -> Option<Target> {
        self.targets.lock().unwrap().get(&id.to_string()).cloned()
    }

    /// Answer (or withdraw) a pending permission request.
    fn resolve(&self, target: &Target, option: Option<String>) {
        if let Some(answer) = self.permissions.lock().unwrap().remove(target) {
            answer(option);
            self.send(AgentUpdate::PermissionResolved {
                target: target.clone(),
            });
        }
    }

    /// Withdraw anything the agent is waiting on for this branch (turn ended,
    /// interrupted, closed).
    /// A prompt of ours on `target` is in flight (v1).
    fn begin_prompt(&self, target: &Target) {
        *self
            .prompting
            .lock()
            .unwrap()
            .entry(target.clone())
            .or_default() += 1;
    }

    /// A prompt on `target` ended; true when it was the last one in flight.
    fn end_prompt(&self, target: &Target) -> bool {
        let mut prompting = self.prompting.lock().unwrap();
        match prompting.get_mut(target) {
            Some(n) if *n > 1 => {
                *n -= 1;
                false
            }
            _ => {
                prompting.remove(target);
                true
            }
        }
    }

    fn withdraw(&self, target: &Target) {
        self.resolve(target, None);
        self.answer_form(target, FormResponse::Cancel);
    }

    /// An elicitation request (v1 or v2, as JSON): AskUserQuestion or an MCP
    /// form/URL. Held until the human answers.
    fn on_form(&self, request: serde_json::Value, reply: FormReply) {
        let target = request["sessionId"]
            .as_str()
            .and_then(|s| self.target_of(&AcpSessionId::new(s)));
        let Some(target) = target else {
            // Request-scoped or unknown session: nowhere to show it.
            reply(serde_json::json!({ "action": "cancel" }));
            return;
        };
        let message = request["message"].as_str().unwrap_or_default();
        let form = match request["mode"].as_str() {
            Some("url") => forms::url_form(message, request["url"].as_str().unwrap_or_default()),
            _ => forms::parse_schema(message, &request["requestedSchema"]),
        };
        let previous = self
            .forms
            .lock()
            .unwrap()
            .insert(target.clone(), (form.clone(), reply));
        if let Some((_, previous)) = previous {
            previous(serde_json::json!({ "action": "cancel" }));
        }
        self.send(AgentUpdate::QuestionAsked { target, form });
    }

    fn answer_form(&self, target: &Target, response: FormResponse) {
        let pending = self.forms.lock().unwrap().remove(target);
        if let Some((form, reply)) = pending {
            reply(forms::response_json(&form, &response));
            self.send(AgentUpdate::QuestionResolved {
                target: target.clone(),
            });
        }
    }

    fn on_notification(&self, n: SessionNotification) {
        if std::env::var_os("OVERHEAD_DEBUG_ACP").is_some() {
            eprintln!(
                "[acp] {}",
                serde_json::to_string(&n)
                    .unwrap_or_default()
                    .chars()
                    .take(600)
                    .collect::<String>()
            );
        }
        // A subagent whose branch doesn't exist yet: hold its traffic.
        if let Some(pending) = self
            .pending_children
            .lock()
            .unwrap()
            .get_mut(&*n.session_id.0)
        {
            pending.notifications.push(n);
            return;
        }
        // An aside's copy: keep its reply, show nothing.
        if let Some(aside) = self.asides.lock().unwrap().get_mut(&*n.session_id.0) {
            if let SessionUpdate::AgentMessageChunk(chunk) = n.update
                && let ContentBlock::Text(t) = chunk.content
            {
                aside.reply.push_str(&t.text);
            }
            return;
        }
        // Unknown sessions are ignored.
        let Some(target) = self.target_of(&n.session_id) else {
            return;
        };
        match n.update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                if let ContentBlock::Text(t) = chunk.content {
                    self.send(AgentUpdate::Chunk {
                        target,
                        kind: EntryKind::Message,
                        id: chunk.message_id.map(|m| m.to_string()),
                        text: t.text,
                    });
                }
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                if let ContentBlock::Text(t) = chunk.content {
                    self.send(AgentUpdate::Chunk {
                        target,
                        kind: EntryKind::Thought,
                        id: chunk.message_id.map(|m| m.to_string()),
                        text: t.text,
                    });
                }
            }
            SessionUpdate::ToolCall(call) => self.send(AgentUpdate::ToolCall {
                target,
                id: call.tool_call_id.to_string(),
                detail: tool_detail(&call),
                title: Some(call.title),
                status: Some(tool_status(call.status)),
            }),
            SessionUpdate::ToolCallUpdate(update) => {
                if let Some((path, branch)) = entered_worktree(&update) {
                    self.send(AgentUpdate::EnteredWorktree {
                        target: target.clone(),
                        path,
                        branch,
                    });
                }
                if let Some(path) = exited_worktree(&update) {
                    self.send(AgentUpdate::ExitedWorktree {
                        target: target.clone(),
                        path,
                    });
                }
                if let Some(id) = background_task(&update) {
                    self.send(AgentUpdate::BackgroundStarted {
                        target: target.clone(),
                        id,
                    });
                }
                self.send(AgentUpdate::ToolCall {
                    target,
                    id: update.tool_call_id.to_string(),
                    detail: tool_detail(&update),
                    title: update.fields.title,
                    status: update.fields.status.map(tool_status),
                })
            }
            SessionUpdate::Plan(plan) => {
                use agent_client_protocol::v1::schema::PlanEntryStatus as S;
                let steps = plan
                    .entries
                    .iter()
                    .map(|e| {
                        let step = match e.status {
                            S::Completed => PlanStep::Done,
                            S::InProgress => PlanStep::Active,
                            _ => PlanStep::Pending,
                        };
                        (e.content.clone(), step)
                    })
                    .collect();
                // v1 has one plan per session.
                self.send(plan_update(target, "plan".into(), steps));
            }
            SessionUpdate::SubagentUpdate(update) => {
                let json = serde_json::to_value(&update).unwrap_or_default();
                let status = subagent_status(&json["state"]);
                if let Some(child) = self.target_of(&update.session_id) {
                    if let Some(status) = status {
                        self.send(AgentUpdate::SetStatus {
                            target: child,
                            status,
                        });
                    }
                    return;
                }
                let child = update.session_id.to_string();
                let announce = {
                    let mut pending = self.pending_children.lock().unwrap();
                    let announce = !pending.contains_key(&child);
                    let entry = pending.entry(child.clone()).or_default();
                    if status.is_some() {
                        entry.status = status;
                    }
                    announce
                };
                if announce {
                    self.send(AgentUpdate::SubagentStarted {
                        parent: target,
                        child,
                        title: json["title"].as_str().unwrap_or("subagent").to_string(),
                        description: json["description"].as_str().map(String::from),
                    });
                }
            }
            SessionUpdate::SessionMessage(message) => {
                let json = serde_json::to_value(&message).unwrap_or_default();
                let here = Some(&*n.session_id.0);
                if json["recipientSessionId"].as_str() != here
                    || json["senderSessionId"].as_str() == here
                {
                    return;
                }
                let text = session_message_text(&json["content"]);
                let id = json["messageId"].as_str().unwrap_or("message").to_string();
                // On a subagent: its task, from the agent that runs it. On
                // the parent: what the subagent reported back.
                let on_subagent = self.children.lock().unwrap().contains(&*n.session_id.0);
                let (kind, text) = if on_subagent {
                    (EntryKind::User, text)
                } else {
                    (EntryKind::Notice, format!("↩ Subagent replied: {text}"))
                };
                self.send(AgentUpdate::Replace {
                    target,
                    kind,
                    id,
                    text,
                });
            }
            SessionUpdate::UsageUpdate(usage) => {
                let woken = ends_woken_turn(&usage);
                self.send(AgentUpdate::Usage {
                    target: target.clone(),
                    usage: Usage {
                        context_used: usage.used,
                        context_size: usage.size,
                        cost_usd: usage.cost.map(|c| c.amount),
                        reported_cost: None,
                    },
                });
                if woken {
                    let idle = !self.prompting.lock().unwrap().contains_key(&target);
                    self.send(AgentUpdate::BackgroundTurnEnded { target, idle });
                }
            }
            SessionUpdate::Notice(notice) => {
                if let Ok(json) = serde_json::to_value(&notice) {
                    self.send(AgentUpdate::Notice {
                        target,
                        text: notice_text(&json),
                    });
                }
            }
            SessionUpdate::SessionInfoUpdate(info) => {
                if let MaybeUndefined::Value(title) = info.title {
                    self.send(AgentUpdate::Title { target, title });
                }
            }
            SessionUpdate::AvailableCommandsUpdate(update) => {
                self.send(AgentUpdate::Commands {
                    target,
                    commands: slash_commands(&update),
                });
            }
            _ => {}
        }
    }

    fn on_permission(&self, request: RequestPermissionRequest, answer: Answer) {
        // A subagent asking before its branch exists: ask once it does.
        if let Some(pending) = self
            .pending_children
            .lock()
            .unwrap()
            .get_mut(&*request.session_id.0)
        {
            pending.permissions.push((request, answer));
            return;
        }
        let Some(target) = self.target_of(&request.session_id) else {
            answer(None);
            return;
        };
        // The app's own tool (a judge's verdict) never needs a human.
        if self.is_app_tool(
            &target,
            request.tool_call.fields.title.as_deref(),
            &serde_json::to_string(&request.tool_call).unwrap_or_default(),
        ) {
            let allow = request
                .options
                .iter()
                .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                .or_else(|| {
                    request
                        .options
                        .iter()
                        .find(|o| o.kind == PermissionOptionKind::AllowAlways)
                });
            if let Some(allow) = allow {
                answer(Some(allow.option_id.to_string()));
                return;
            }
        }
        let title = request
            .tool_call
            .fields
            .title
            .clone()
            .unwrap_or_else(|| "use a tool".into());
        let options = request
            .options
            .iter()
            .map(|o| PermissionChoice {
                id: o.option_id.to_string(),
                label: o.name.clone(),
                allows: matches!(
                    o.kind,
                    PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways
                ),
                always: matches!(
                    o.kind,
                    PermissionOptionKind::AllowAlways | PermissionOptionKind::RejectAlways
                ),
            })
            .collect();
        // A newer request replaces (and withdraws) an unanswered one.
        if let Some(previous) = self
            .permissions
            .lock()
            .unwrap()
            .insert(target.clone(), answer)
        {
            previous(None);
        }
        self.send(AgentUpdate::PermissionRequested {
            target,
            request: PermissionRequest { title, options },
        });
    }
}

/// Claude Code's EnterWorktree finishing: (worktree path, branch), from the
/// update's `_meta.claudeCode.toolResponse`.
/// The agent's slash commands, from an `available_commands_update` (read as
/// JSON so v1 and v2 share it).
fn slash_commands(update: &impl serde::Serialize) -> Vec<crate::model::SlashCommand> {
    let json = serde_json::to_value(update).unwrap_or_default();
    let list = json["availableCommands"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    list.iter()
        .filter_map(|c| {
            Some(crate::model::SlashCommand {
                name: c["name"].as_str()?.to_string(),
                description: c["description"].as_str().unwrap_or("").to_string(),
                hint: c["input"]["hint"]
                    .as_str()
                    .filter(|h| !h.is_empty())
                    .map(String::from),
            })
        })
        .collect()
}

/// A command the agent sent to the background (Claude Code's Bash with
/// `run_in_background`): its tool response carries the task's id.
fn background_task(update: &impl serde::Serialize) -> Option<String> {
    let json = serde_json::to_value(update).ok()?;
    json["_meta"]["claudeCode"]["toolResponse"]["backgroundTaskId"]
        .as_str()
        .map(String::from)
}

/// Whether a usage update closes a turn the agent started itself because a
/// background task finished (`_meta._claude/origin.kind`). Claude Code wakes
/// the agent with the task's result after our prompt has already returned.
fn ends_woken_turn(usage: &impl serde::Serialize) -> bool {
    serde_json::to_value(usage).is_ok_and(|json| {
        json["_meta"]["_claude/origin"]["kind"].as_str() == Some("task-notification")
    })
}

fn entered_worktree(update: &impl serde::Serialize) -> Option<(String, String)> {
    let json = serde_json::to_value(update).ok()?;
    let claude = &json["_meta"]["claudeCode"];
    if claude["toolName"].as_str() != Some("EnterWorktree") {
        return None;
    }
    let response = &claude["toolResponse"];
    let path = response["worktreePath"].as_str()?.to_string();
    let branch = response["worktreeBranch"]
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| path.rsplit('/').next().unwrap_or("").to_string());
    Some((path, branch))
}

/// Claude Code's ExitWorktree finishing: the directory the session went
/// back to (`restoredCwd` when the original was gone, else `originalCwd`).
fn exited_worktree(update: &impl serde::Serialize) -> Option<String> {
    let json = serde_json::to_value(update).ok()?;
    let claude = &json["_meta"]["claudeCode"];
    if claude["toolName"].as_str() != Some("ExitWorktree") {
        return None;
    }
    let response = &claude["toolResponse"];
    response["restoredCwd"]
        .as_str()
        .or_else(|| response["originalCwd"].as_str())
        .map(String::from)
}

/// A tool call's output/diff (`content`, the same JSON in v1 and v2).
fn tool_detail(call: &impl serde::Serialize) -> Option<crate::tool_detail::ToolDetail> {
    let json = serde_json::to_value(call).ok()?;
    let content = match &json["content"] {
        serde_json::Value::Null => &json["fields"]["content"],
        content => content,
    };
    crate::tool_detail::ToolDetail::from_content(content)
}

/// Where one step of an agent's plan is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PlanStep {
    Pending,
    Active,
    Done,
    /// Only v2 plans can cancel a step.
    #[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]
    Cancelled,
}

/// The agent's plan as one tool-style entry (`id`), updated in place: a
/// checklist, running until every step is done or cancelled.
fn plan_update(target: Target, id: String, steps: Vec<(String, PlanStep)>) -> AgentUpdate {
    use crate::tool_detail::{DetailLine, Tone, ToolDetail};
    let finished = |s: &PlanStep| matches!(s, PlanStep::Done | PlanStep::Cancelled);
    let done = steps.iter().filter(|(_, s)| *s == PlanStep::Done).count();
    let total = steps.len();
    let all_finished = steps.iter().all(|(_, s)| finished(s));
    let lines = steps
        .into_iter()
        .map(|(text, step)| DetailLine {
            tone: if finished(&step) {
                Tone::Faint
            } else {
                Tone::Output
            },
            text: format!(
                "{} {text}",
                match step {
                    PlanStep::Done => "✓",
                    PlanStep::Cancelled => "✗",
                    PlanStep::Active => "▸",
                    PlanStep::Pending => "○",
                }
            ),
        })
        .collect();
    AgentUpdate::ToolCall {
        target,
        id,
        title: Some(format!("Plan · {done}/{total}")),
        status: Some(if all_finished {
            ToolStatus::Done
        } else {
            ToolStatus::Running
        }),
        detail: Some(ToolDetail { lines, more: 0 }),
    }
}

/// A free-form (Markdown) plan as one entry, its first lines shown.
#[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]
fn plan_markdown(target: Target, id: String, markdown: &str) -> AgentUpdate {
    use crate::tool_detail::{DetailLine, Tone, ToolDetail};
    const SHOWN: usize = 20;
    let lines: Vec<&str> = markdown
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    let more = lines.len().saturating_sub(SHOWN);
    AgentUpdate::ToolCall {
        target,
        id,
        title: Some("Plan".into()),
        status: Some(ToolStatus::Done),
        detail: Some(ToolDetail {
            lines: lines
                .into_iter()
                .take(SHOWN)
                .map(|l| DetailLine {
                    tone: Tone::Output,
                    text: l.to_string(),
                })
                .collect(),
            more,
        }),
    }
}

fn tool_status(status: ToolCallStatus) -> ToolStatus {
    match status {
        ToolCallStatus::Pending => ToolStatus::Pending,
        ToolCallStatus::InProgress => ToolStatus::Running,
        ToolCallStatus::Completed => ToolStatus::Done,
        ToolCallStatus::Failed => ToolStatus::Failed,
        _ => ToolStatus::Running,
    }
}

/// An attachment as the prompt carries it (either protocol version).
#[derive(Clone, Debug, PartialEq)]
enum Part {
    Image { data: String, mime: String },
    Link { name: String, uri: String },
}

/// Attachments as prompt parts. Images go only to agents that take them;
/// the second value counts the ones left out.
fn attachment_parts(attachments: &[Attachment], images: bool) -> (Vec<Part>, usize) {
    use base64::Engine as _;
    let mut dropped = 0;
    let parts = attachments
        .iter()
        .filter_map(|a| match a {
            Attachment::Image { mime, data, .. } if images => Some(Part::Image {
                data: base64::engine::general_purpose::STANDARD.encode(data),
                mime: mime.clone(),
            }),
            Attachment::Image { .. } => {
                dropped += 1;
                None
            }
            Attachment::File { path } => Some(Part::Link {
                name: a.label(),
                uri: file_uri(path),
            }),
        })
        .collect();
    (parts, dropped)
}

/// `file://` URI for an absolute path, escaping what a URI can't hold.
fn file_uri(path: &std::path::Path) -> String {
    let mut uri = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(b as char)
            }
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    uri
}

impl Shared {
    /// Attachments the agent can take, saying so on the branch when some
    /// can't go.
    fn parts_for(&self, target: &Target, attachments: &[Attachment]) -> Vec<Part> {
        let (parts, dropped) = attachment_parts(attachments, self.images.load(Ordering::Relaxed));
        if dropped > 0 {
            self.send(AgentUpdate::Notice {
                target: target.clone(),
                text: format!(
                    "This agent can't take images: sent without {dropped} {}.",
                    if dropped == 1 { "image" } else { "images" }
                ),
            });
        }
        parts
    }
}

fn blocks(prompt: &str, parts: Vec<Part>) -> Vec<ContentBlock> {
    let mut out = vec![ContentBlock::Text(TextContent::new(prompt))];
    out.extend(parts.into_iter().map(|p| match p {
        Part::Image { data, mime } => ContentBlock::Image(
            agent_client_protocol::v1::schema::ImageContent::new(data, mime),
        ),
        Part::Link { name, uri } => ContentBlock::ResourceLink(
            agent_client_protocol::v1::schema::ResourceLink::new(name, uri),
        ),
    }));
    out
}

const EXPLORE_PROMPT: &str = "Explore one alternative approach to the problem above, different from \
     what has been tried so far. Keep it concise and say how it compares.";

pub struct AcpBackend {
    commands: fmpsc::UnboundedSender<AgentCommand>,
    updates: mpsc::Receiver<AgentUpdate>,
    status: Arc<Mutex<BackendStatus>>,
    /// See [`Shared::steering`].
    steering: Arc<AtomicBool>,
}

/// A `with_debug` hook that keeps the agent's last few stderr lines.
fn keep_stderr(
    shared: &Arc<Shared>,
) -> impl Fn(&str, agent_client_protocol::LineDirection) + Send + Sync + 'static {
    let shared = shared.clone();
    move |line, direction| {
        if matches!(direction, agent_client_protocol::LineDirection::Stderr)
            && !line.trim().is_empty()
        {
            let mut tail = shared.stderr_tail.lock().unwrap();
            if tail.len() == 5 {
                tail.pop_front();
            }
            tail.push_back(line.trim().to_string());
        }
    }
}

/// How long an agent may take to answer `initialize` before overhead says
/// it didn't start. An agent that dies at launch (e.g. a script whose
/// interpreter isn't on the app's PATH) otherwise left it "starting…"
/// forever: the connection doesn't notice.
const START_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

impl AcpBackend {
    /// Start the agent on a background thread. With `Err`, every command is
    /// answered with that error so the UI can say what's wrong.
    pub fn spawn(config: Result<AgentConfig, String>) -> Self {
        Self::spawn_with_deadline(config, START_DEADLINE)
    }

    fn spawn_with_deadline(
        config: Result<AgentConfig, String>,
        deadline: std::time::Duration,
    ) -> Self {
        let (cmd_tx, cmd_rx) = fmpsc::unbounded();
        let (upd_tx, upd_rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(BackendStatus::Starting));
        let shared = Arc::new(Shared::new(upd_tx));
        let steering = shared.steering.clone();
        if let Ok(config) = &config {
            let (status, shared) = (status.clone(), shared.clone());
            let program = config.command.display().to_string();
            std::thread::Builder::new()
                .name("acp-start-deadline".into())
                .spawn(move || {
                    let started = std::time::Instant::now();
                    while started.elapsed() < deadline {
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        if !matches!(*status.lock().unwrap(), BackendStatus::Starting) {
                            return;
                        }
                    }
                    // Its last words may still be on their way (a slow or
                    // busy machine): give them a moment, so the message says
                    // why rather than just that it didn't answer.
                    let mut why = None;
                    for _ in 0..30 {
                        why = shared.stderr_tail.lock().unwrap().back().cloned();
                        if why.is_some()
                            || !matches!(*status.lock().unwrap(), BackendStatus::Starting)
                        {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    let mut status = status.lock().unwrap();
                    if matches!(*status, BackendStatus::Starting) {
                        *status = BackendStatus::Failed(match why {
                            Some(line) => format!("The agent didn't start: {line}"),
                            None => format!("The agent didn't start ({program} didn't answer)"),
                        });
                    }
                })
                .ok();
        }

        let thread_status = status.clone();
        std::thread::Builder::new()
            .name("acp-agent".into())
            .spawn(move || {
                #[cfg(feature = "acp-v2")]
                let (config, cmd_rx) = match config {
                    // Prefer protocol v2; fall back to v1 if the agent doesn't speak it.
                    Ok(config) => match v2::run(
                        config.clone(),
                        cmd_rx,
                        shared.clone(),
                        thread_status.clone(),
                    ) {
                        v2::Outcome::Done(error) => {
                            *thread_status.lock().unwrap() = BackendStatus::Failed(error);
                            return;
                        }
                        v2::Outcome::Rejected(error, rx) => {
                            reject_all(rx, &shared, &error);
                            return;
                        }
                        v2::Outcome::NotSupported(rx) => (Ok(config), rx),
                    },
                    Err(e) => (Err(e), cmd_rx),
                };
                let error = match config {
                    Ok(config) => {
                        match run(config, cmd_rx, shared.clone(), thread_status.clone()) {
                            Ok(()) => "The agent connection closed.".to_string(),
                            Err((e, rx)) => {
                                // Keep answering commands so the UI isn't left hanging.
                                reject_all(rx, &shared, &e);
                                return;
                            }
                        }
                    }
                    Err(e) => e,
                };
                *thread_status.lock().unwrap() = BackendStatus::Failed(error);
            })
            .expect("spawn acp thread");

        Self {
            commands: cmd_tx,
            updates: upd_rx,
            status,
            steering,
        }
    }
}

/// After a failed start, report the failure on every branch that asks.
fn reject_all(mut rx: fmpsc::UnboundedReceiver<AgentCommand>, shared: &Shared, error: &str) {
    futures::executor::block_on(async {
        while let Some(cmd) = rx.next().await {
            match cmd {
                AgentCommand::Start { target, .. }
                | AgentCommand::Send { target, .. }
                | AgentCommand::Fork { target, .. } => shared.error(&target, error),
                _ => {}
            }
        }
    });
}

type RunError = (String, fmpsc::UnboundedReceiver<AgentCommand>);

fn run(
    config: AgentConfig,
    commands: fmpsc::UnboundedReceiver<AgentCommand>,
    shared: Arc<Shared>,
    status: Arc<Mutex<BackendStatus>>,
) -> Result<(), RunError> {
    let mut agent_config = AcpAgentConfig::new(config.command.clone());
    for (k, v) in &config.env {
        agent_config = agent_config.env(k.clone(), v.clone());
    }
    let agent = AcpAgent::new(agent_config).with_debug(keep_stderr(&shared));

    // The receiver moves into the connection; if connecting fails before it's
    // taken, hand it back so failures can still be reported.
    let commands = Arc::new(Mutex::new(Some(commands)));
    let commands_for_run = commands.clone();
    let notify = shared.clone();
    let ask = shared.clone();
    let ask_form = shared.clone();
    let mcp = shared.clone();
    let program = config.command.display().to_string();

    let result = futures::executor::block_on(
        Client
            .v1()
            .name("overhead")
            .on_receive_notification(
                async move |n: SessionNotification, _cx| {
                    notify.on_notification(n);
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: RequestPermissionRequest, responder, _cx| {
                    let answer: Answer = Box::new(move |option: Option<String>| {
                        let outcome = match option {
                            Some(id) => RequestPermissionOutcome::Selected(
                                SelectedPermissionOutcome::new(id),
                            ),
                            None => RequestPermissionOutcome::Cancelled,
                        };
                        let _ = responder.respond(RequestPermissionResponse::new(outcome));
                    });
                    ask.on_permission(request, answer);
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: CreateElicitationRequest, responder, _cx| {
                    let reply: FormReply = Box::new(move |json| {
                        let response = serde_json::from_value::<CreateElicitationResponse>(json)
                            .unwrap_or_else(|_| {
                                CreateElicitationResponse::new(ElicitationAction::Cancel)
                            });
                        let _ = responder.respond(response);
                    });
                    ask_form.on_form(serde_json::to_value(&request).unwrap_or_default(), reply);
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: MessageMcpRequest, responder, _cx| {
                    mcp.on_mcp_message(request, move |response| {
                        let _ = responder.respond(response);
                    });
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
                let init = cx
                    .send_request(
                        InitializeRequest::new(ProtocolVersion::V1).client_capabilities(
                            ClientCapabilities::new()
                                // AskUserQuestion and MCP forms/links. Without
                                // this the adapter disables AskUserQuestion.
                                .elicitation(
                                    ElicitationCapabilities::new()
                                        .form(ElicitationFormCapabilities::new())
                                        .url(ElicitationUrlCapabilities::new()),
                                )
                                // Hook output and warnings.
                                .session(
                                    ClientSessionCapabilities::new()
                                        .notices(NoticeCapabilities::new()),
                                )
                                // Claude's subagents, shown as child branches.
                                .subagents(SubagentCapabilities::new()),
                        ),
                    )
                    .block_task()
                    .await?;
                shared.mcp_over_acp.store(
                    init.agent_capabilities.mcp_capabilities.acp,
                    Ordering::Relaxed,
                );
                shared
                    .steering
                    .store(advertises_steering(init.meta.as_ref()), Ordering::Relaxed);
                shared.images.store(
                    init.agent_capabilities.prompt_capabilities.image,
                    Ordering::Relaxed,
                );
                let name = init
                    .agent_info
                    .map(|i| format!("{} {}", i.title.unwrap_or(i.name), i.version))
                    .unwrap_or_else(|| "agent".into());
                *status.lock().unwrap() = BackendStatus::Ready { name };

                let mut rx = commands_for_run
                    .lock()
                    .unwrap()
                    .take()
                    .expect("command receiver");
                while let Some(command) = rx.next().await {
                    dispatch(&cx, &shared, command)?;
                }
                Ok(())
            }),
    );

    match result {
        Ok(()) => Ok(()),
        Err(e) => {
            let message = format!("Couldn't run the agent ({program}): {e}");
            let rx = commands.lock().unwrap().take();
            match rx {
                Some(rx) => Err((message, rx)),
                None => {
                    // The connection died after starting.
                    Ok(())
                }
            }
        }
    }
}

/// Turn one command into a task on the connection.
fn dispatch(
    cx: &ConnectionTo<Agent>,
    shared: &Arc<Shared>,
    command: AgentCommand,
) -> Result<(), agent_client_protocol::Error> {
    let cx2 = cx.clone();
    let shared = shared.clone();
    match command {
        AgentCommand::Start {
            target,
            prompt,
            attachments,
            cwd,
            defaults,
        } => cx.spawn(async move {
            match cx2
                .send_request(
                    NewSessionRequest::new(cwd)
                        .mcp_servers(shared.app_servers_for(&target, &defaults))
                        .meta(session_meta(&defaults)),
                )
                .block_task()
                .await
            {
                Ok(session) => {
                    shared.bind(&target, session.session_id.clone());
                    configure(&cx2, &shared, &target, &session.session_id, &defaults).await;
                    let parts = shared.parts_for(&target, &attachments);
                    run_prompt(&cx2, &shared, target, session.session_id, &prompt, parts).await;
                }
                Err(e) => shared.error(&target, format!("Couldn't start a session: {e}")),
            }
            Ok(())
        }),
        AgentCommand::Send {
            target,
            text,
            attachments,
        } => cx.spawn(async move {
            match shared.live_session(&cx2, &target).await {
                Some(id) => {
                    let parts = shared.parts_for(&target, &attachments);
                    run_prompt(&cx2, &shared, target, id, &text, parts).await
                }
                None => {
                    if shared.forkable_session(&target).is_none() {
                        shared.error(&target, "This branch has no agent session to continue.");
                    }
                }
            }
            Ok(())
        }),
        AgentCommand::Steer {
            target,
            text,
            attachments,
        } => cx.spawn(async move {
            let Some(id) = shared.live_session(&cx2, &target).await else {
                shared.error(&target, "This branch has no agent session to steer.");
                return Ok(());
            };
            let parts = shared.parts_for(&target, &attachments);
            if !steer(&cx2, &id, &text, parts.clone()).await {
                // No turn to steer (it just ended) or no steering: a prompt.
                run_prompt(&cx2, &shared, target, id, &text, parts).await;
            }
            Ok(())
        }),
        AgentCommand::Fork {
            parent,
            target,
            source,
            prompt,
            attachments,
            cwd,
            defaults,
        } => cx.spawn(async move {
            let Some((parent_id, cursor)) = shared.fork_source(&parent, source) else {
                shared.error(
                    &target,
                    "Can't fork: the parent branch has no agent session.",
                );
                return Ok(());
            };
            let mut request = ForkSessionRequest::new(parent_id, cwd)
                .mcp_servers(shared.app_servers_for(&target, &defaults))
                .meta(session_meta(&defaults));
            if let Some(cursor) = cursor {
                request = request.cursor_id(CursorId::new(cursor));
            }
            match cx2.send_request(request).block_task().await {
                Ok(fork) => {
                    shared.bind(&target, fork.session_id.clone());
                    configure(&cx2, &shared, &target, &fork.session_id, &defaults).await;
                    let prompt = prompt.as_deref().unwrap_or(EXPLORE_PROMPT);
                    let parts = shared.parts_for(&target, &attachments);
                    run_prompt(&cx2, &shared, target, fork.session_id, prompt, parts).await;
                }
                Err(e) => shared.error(&target, format!("Couldn't fork: {e}")),
            }
            Ok(())
        }),
        AgentCommand::AskAside {
            target,
            ask,
            question,
            recent,
            history,
            fork_at,
            cwd,
            defaults: _,
        } => cx.spawn(async move {
            let asked = AsideAsk {
                question,
                recent,
                history,
                fork_at,
            };
            let answer = ask_aside(&cx2, &shared, &target, &asked, cwd).await;
            let (session, answer) = match answer {
                Ok((session, reply)) => (Some(session), Ok(reply)),
                Err((session, why)) => (session, Err(why)),
            };
            shared.send(AgentUpdate::AsideAnswered {
                target,
                ask,
                session,
                answer,
            });
            Ok(())
        }),
        AgentCommand::EndAside { session, keep } => {
            let id = AcpSessionId::new(session);
            match keep {
                // It carries on as a branch of its own, in the branch's mode.
                Some((target, defaults)) => {
                    shared.bind(&target, id.clone());
                    cx.spawn(async move {
                        configure(&cx2, &shared, &target, &id, &defaults).await;
                        Ok(())
                    })?;
                }
                None => {
                    cx.spawn(async move {
                        let _ = cx2
                            .send_request(CloseSessionRequest::new(id))
                            .block_task()
                            .await;
                        Ok(())
                    })?;
                }
            }
            Ok(())
        }
        AgentCommand::Interrupt { target } | AgentCommand::Cancel { target } => {
            shared.withdraw(&target);
            if let Some(id) = shared.session_of(&target) {
                cx.send_notification(CancelNotification::new(id))?;
            }
            Ok(())
        }
        AgentCommand::Resolve { target, option } => {
            shared.resolve(&target, option);
            Ok(())
        }
        AgentCommand::Reconfigure { session, defaults } => {
            for (target, id) in shared.retune(session, &defaults) {
                let (cx3, shared, defaults) = (cx.clone(), shared.clone(), defaults.clone());
                cx.spawn(async move {
                    configure(&cx3, &shared, &target, &id, &defaults).await;
                    Ok(())
                })?;
            }
            Ok(())
        }
        AgentCommand::Answer { target, response } => {
            shared.answer_form(&target, response);
            Ok(())
        }
        AgentCommand::BoardReply { id, text, is_error } => {
            shared.answer_board(id, &text, is_error);
            Ok(())
        }
        AgentCommand::BindSubagent { target, child } => {
            // Bind, then replay what the subagent sent before its branch
            // existed (handlers run on this one connection thread, in order).
            let pending = shared.pending_children.lock().unwrap().remove(&child);
            shared.children.lock().unwrap().insert(child.clone());
            shared.bind(&target, AcpSessionId::new(child));
            if let Some(pending) = pending {
                if let Some(status) = pending.status {
                    shared.send(AgentUpdate::SetStatus {
                        target: target.clone(),
                        status,
                    });
                }
                for n in pending.notifications {
                    shared.on_notification(n);
                }
                for (request, answer) in pending.permissions {
                    shared.on_permission(request, answer);
                }
            }
            Ok(())
        }
        AgentCommand::Attach {
            target,
            agent_session,
            cwd,
            defaults,
        } => {
            shared.dormant.lock().unwrap().insert(
                target,
                Dormant {
                    id: AcpSessionId::new(agent_session),
                    cwd,
                    defaults,
                },
            );
            Ok(())
        }
        AgentCommand::Close { session } => {
            shared
                .dormant
                .lock()
                .unwrap()
                .retain(|t, _| t.session != session);
            let ids: Vec<(Target, AcpSessionId)> = shared
                .sessions
                .lock()
                .unwrap()
                .iter()
                .filter(|(t, _)| t.session == session)
                .map(|(t, id)| (t.clone(), id.clone()))
                .collect();
            for (target, id) in ids {
                shared.withdraw(&target);
                shared.sessions.lock().unwrap().remove(&target);
                shared.targets.lock().unwrap().remove(&id.to_string());
                cx.send_notification(CancelNotification::new(id.clone()))?;
                let cx3 = cx.clone();
                cx.spawn(async move {
                    let _ = cx3
                        .send_request(CloseSessionRequest::new(id))
                        .block_task()
                        .await;
                    Ok(())
                })?;
            }
            Ok(())
        }
        AgentCommand::Sleep {
            session,
            cwd,
            defaults,
        } => {
            for id in shared.sleep(session, &cwd, &defaults) {
                let cx3 = cx.clone();
                cx.spawn(async move {
                    let _ = cx3
                        .send_request(CloseSessionRequest::new(id))
                        .block_task()
                        .await;
                    Ok(())
                })?;
            }
            Ok(())
        }
    }
}

/// Apply our permission mode and model to a new (or forked) session. Never
/// inherit the user's global default mode: it may be fully automatic.
async fn configure(
    cx: &ConnectionTo<Agent>,
    shared: &Shared,
    target: &Target,
    id: &AcpSessionId,
    defaults: &AgentDefaults,
) {
    if let Err(e) = cx
        .send_request(SetSessionModeRequest::new(
            id.clone(),
            defaults.mode.clone(),
        ))
        .block_task()
        .await
    {
        shared.error(
            target,
            format!("Couldn't set permission mode '{}': {e}", defaults.mode),
        );
    }
    if defaults.model != "default"
        && let Err(e) = cx
            .send_request(SetSessionConfigOptionRequest::new(
                id.clone(),
                "model",
                SessionConfigValueId::new(defaults.model.clone()),
            ))
            .block_task()
            .await
    {
        shared.error(
            target,
            format!("Couldn't select model '{}': {e}", defaults.model),
        );
    }
}

async fn run_prompt(
    cx: &ConnectionTo<Agent>,
    shared: &Shared,
    target: Target,
    id: AcpSessionId,
    prompt: &str,
    parts: Vec<Part>,
) {
    shared.begin_prompt(&target);
    let result = cx
        .send_request(PromptRequest::new(id, blocks(prompt, parts)))
        .block_task()
        .await;
    let last = shared.end_prompt(&target);
    match result {
        // A prompt sent while another ran: the turn goes on with the queued
        // message, which goes into the conversation here (see `prompting`).
        Ok(_) if !last => shared.send(AgentUpdate::QueuedTaken { target }),
        Ok(response) => {
            // Whatever happened, nothing is waiting on an approval anymore.
            shared.withdraw(&target);
            let status = match response.stop_reason {
                StopReason::Refusal => Status::Failed,
                _ => Status::Waiting,
            };
            shared.send(AgentUpdate::SetStatus { target, status });
        }
        Err(e) => {
            if last {
                shared.withdraw(&target);
            }
            shared.error(&target, e)
        }
    }
}

/// An aside's copy, while it answers.
#[derive(Default)]
struct AsideState {
    reply: String,
    /// v2: its turn started (an `Idle` before that is stale).
    #[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]
    running: bool,
    /// v2: told when its turn ends (a v2 prompt answers when it goes in,
    /// not when the agent is done).
    #[cfg_attr(not(feature = "acp-v2"), allow(dead_code))]
    done: Option<futures::channel::oneshot::Sender<()>>,
}

/// What an aside asks about, as the board shows the branch.
struct AsideAsk {
    question: String,
    /// The current turn (`meta::turn_so_far`).
    recent: String,
    /// The whole conversation (`meta::conversation_text`).
    history: String,
    /// The cursor just before the current turn, if the agent gave one.
    fork_at: Option<String>,
}

/// Where an aside's copy comes from.
#[derive(Debug, PartialEq)]
enum AsideSource {
    /// The branch is at rest: its session, as it stands, is complete.
    Live,
    /// Mid-turn: the session just before the current turn (a copy taken
    /// mid-run has a half-finished tool call it tries to finish).
    Before(String),
    /// Mid-turn with no such point: a fresh session that reads the
    /// conversation as the board shows it.
    Fresh,
}

impl AsideAsk {
    fn source(&self, working: bool) -> AsideSource {
        match (&self.fork_at, working) {
            (_, false) => AsideSource::Live,
            (Some(cursor), true) => AsideSource::Before(cursor.clone()),
            (None, true) => AsideSource::Fresh,
        }
    }

    /// The prompt for a copy from `source`.
    fn prompt(&self, source: &AsideSource) -> String {
        let ask = format!(
            "{}\n\n(A side question from the human watching. Answer briefly, as the agent, \
             about where its work stands. Don't run tools or change anything: the real agent \
             carries on elsewhere.)",
            self.question
        );
        match source {
            AsideSource::Live => ask,
            AsideSource::Before(_) => format!(
                "You are a copy of an agent that is still working, made just before its current \
                 turn. This is that turn so far, exactly as the human sees it:\n\n{}\n\n{ask}",
                self.recent.trim()
            ),
            AsideSource::Fresh => format!(
                "You are answering for a coding agent that is still working in this folder. Its \
                 conversation so far, as the human sees it:\n\n{}\n\nIts current turn right \
                 now:\n\n{}\n\n{ask}",
                self.history.trim(),
                self.recent.trim()
            ),
        }
    }
}

/// Ask a throwaway copy of `target`'s session (forked as it stands, unable to
/// act) `question`; its reply, with the copy's session id. On failure, why
/// (and the copy's id, if one was made, so it can be closed).
async fn ask_aside(
    cx: &ConnectionTo<Agent>,
    shared: &Shared,
    target: &Target,
    ask: &AsideAsk,
    cwd: PathBuf,
) -> Result<(String, String), (Option<String>, String)> {
    let working = shared.prompting.lock().unwrap().contains_key(target);
    let source = ask.source(working);
    let id = match &source {
        AsideSource::Fresh => {
            cx.send_request(NewSessionRequest::new(cwd).meta(aside_meta()))
                .block_task()
                .await
                .map_err(|e| (None, format!("Couldn't start a session: {e}")))?
                .session_id
        }
        AsideSource::Live | AsideSource::Before(_) => {
            let (parent, cursor) = match &source {
                AsideSource::Before(cursor) => shared
                    .session_of(target)
                    .map(|id| (id, Some(cursor.clone()))),
                _ => shared.fork_source(target, None),
            }
            .ok_or((None, "This branch has no agent session to ask.".to_string()))?;
            let mut request = ForkSessionRequest::new(parent, cwd).meta(aside_meta());
            if let Some(cursor) = cursor {
                request = request.cursor_id(CursorId::new(cursor));
            }
            cx.send_request(request)
                .block_task()
                .await
                .map_err(|e| (None, format!("Couldn't copy the session: {e}")))?
                .session_id
        }
    };
    let key = id.to_string();
    shared
        .asides
        .lock()
        .unwrap()
        .insert(key.clone(), AsideState::default());
    // "Ask first": anything it asks to run or change is refused, since an
    // aside has no branch to ask on (`on_permission`). Not plan mode: its
    // instructions took over the answer ("I am currently in Plan Mode…").
    let _ = cx
        .send_request(SetSessionModeRequest::new(id.clone(), "default"))
        .block_task()
        .await;
    let result = cx
        .send_request(PromptRequest::new(
            id.clone(),
            blocks(&ask.prompt(&source), Vec::new()),
        ))
        .block_task()
        .await;
    let reply = shared
        .asides
        .lock()
        .unwrap()
        .remove(&key)
        .map(|a| a.reply)
        .unwrap_or_default();
    aside_outcome(key, result.map(|_| ()).map_err(|e| e.to_string()), reply)
}

/// An aside's answer from how its prompt went and what the copy wrote.
fn aside_outcome(
    key: String,
    result: Result<(), String>,
    reply: String,
) -> Result<(String, String), (Option<String>, String)> {
    match result {
        Ok(()) if !reply.trim().is_empty() => Ok((key, reply.trim().to_string())),
        Ok(()) => Err((Some(key), "The agent didn't answer.".into())),
        Err(e) => Err((Some(key), format!("Couldn't ask: {e}"))),
    }
}

/// Put a message into the running turn of `id` (Claude's `_session/steering`
/// extension). False when it didn't go in: no turn running
/// (`promptRequired`, as we ask for) or the agent can't steer.
async fn steer(cx: &ConnectionTo<Agent>, id: &AcpSessionId, text: &str, parts: Vec<Part>) -> bool {
    let params = serde_json::json!({
        "sessionId": id.to_string(),
        "prompt": blocks(text, parts),
        "_meta": {"steering": {"idleBehavior": "promptRequired"}},
    });
    let Ok(request) = agent_client_protocol::UntypedMessage::new(STEER_METHOD, params) else {
        return false;
    };
    match cx.send_request(request).block_task().await {
        Ok(result) => steered(&result),
        Err(_) => false,
    }
}

/// `InitializeResponse._meta.steering.supported` (the Claude adapter's
/// steering extension).
fn advertises_steering(meta: Option<&serde_json::Map<String, serde_json::Value>>) -> bool {
    meta.and_then(|m| m.get("steering"))
        .and_then(|s| s["supported"].as_bool())
        .unwrap_or(false)
}

/// The steering request (v1, Claude adapter ≥ 0.110).
const STEER_METHOD: &str = "_session/steering";

/// Whether a steering result says the message went into the running turn.
fn steered(result: &serde_json::Value) -> bool {
    result["outcome"].as_str() == Some("injected")
}

impl AgentBackend for AcpBackend {
    fn submit(&mut self, command: AgentCommand) {
        let _ = self.commands.unbounded_send(command);
    }

    fn poll(&mut self) -> Vec<AgentUpdate> {
        self.updates.try_iter().collect()
    }

    fn status(&self) -> BackendStatus {
        self.status.lock().unwrap().clone()
    }

    fn can_steer(&self) -> bool {
        self.steering.load(Ordering::Relaxed)
    }
}

/// Where sessions for a placement run.
pub fn cwd_for(path: Option<&str>) -> PathBuf {
    path.map(PathBuf::from)
        .filter(|p| p.is_absolute() && Path::new(p).is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// ACP protocol v2 (Preview), behind the `acp-v2` feature.
///
/// Differences from v1 that matter here: a prompt response only means
/// "accepted" — output and the end of the turn arrive as `state_update`s;
/// agents announce fork cursors before user messages; messages can arrive as
/// whole snapshots; there are no session modes (the permission mode is the
/// `mode` config option).
#[cfg(feature = "acp-v2")]
mod v2 {
    use std::sync::atomic::{AtomicBool, Ordering};

    use agent_client_protocol::schema::{MaybeUndefined, ProtocolVersion};
    use agent_client_protocol::v2::{ConnectionTo, schema as s2};

    use super::*;

    pub enum Outcome {
        /// The connection ran and ended (the message says why).
        Done(String),
        /// Couldn't start the agent at all.
        Rejected(String, fmpsc::UnboundedReceiver<AgentCommand>),
        /// The agent doesn't speak v2; try v1 with these commands.
        NotSupported(fmpsc::UnboundedReceiver<AgentCommand>),
    }

    fn sid(id: &AcpSessionId) -> s2::SessionId {
        s2::SessionId::new(id.0.clone())
    }

    fn v1_sid(id: &s2::SessionId) -> AcpSessionId {
        AcpSessionId::new(id.0.clone())
    }

    fn content_text(blocks: &[s2::ContentBlock]) -> String {
        blocks
            .iter()
            .filter_map(|b| match b {
                s2::ContentBlock::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn tool_status(status: s2::ToolCallStatus) -> ToolStatus {
        match status {
            s2::ToolCallStatus::Pending => ToolStatus::Pending,
            s2::ToolCallStatus::InProgress => ToolStatus::Running,
            s2::ToolCallStatus::Completed => ToolStatus::Done,
            s2::ToolCallStatus::Failed => ToolStatus::Failed,
            _ => ToolStatus::Running,
        }
    }

    /// A background item's id: its terminal, tool call or subagent session.
    fn background_id(item: &s2::BackgroundWork) -> String {
        serde_json::to_value(item)
            .ok()
            .and_then(|v| {
                ["terminalId", "toolCallId", "sessionId"]
                    .iter()
                    .find_map(|k| v[*k].as_str().map(String::from))
            })
            .unwrap_or_else(|| "background".into())
    }

    pub(super) fn on_notification(shared: &Shared, n: s2::UpdateSessionNotification) {
        if std::env::var_os("OVERHEAD_DEBUG_ACP").is_some() {
            eprintln!(
                "[acp2] {}",
                serde_json::to_string(&n)
                    .unwrap_or_default()
                    .chars()
                    .take(600)
                    .collect::<String>()
            );
        }
        // An aside's copy: keep its reply; say when its turn ends.
        if let Some(aside) = shared.asides.lock().unwrap().get_mut(&*n.session_id.0) {
            use s2::SessionUpdate as U;
            match n.update {
                U::AgentMessageChunk(chunk) => {
                    if let s2::ContentBlock::Text(t) = chunk.content {
                        aside.reply.push_str(&t.text);
                    }
                }
                U::StateUpdate(s2::StateUpdate::Idle(_)) if aside.running => {
                    if let Some(done) = aside.done.take() {
                        let _ = done.send(());
                    }
                }
                U::StateUpdate(s2::StateUpdate::Idle(_)) => {}
                U::StateUpdate(_) => aside.running = true,
                _ => {}
            }
            return;
        }
        let Some(target) = shared.target_of(&v1_sid(&n.session_id)) else {
            return;
        };
        // A resume replays history we already have; skip it.
        if shared.replaying.lock().unwrap().contains(&target) {
            return;
        }
        use s2::SessionUpdate as U;
        match n.update {
            U::UserMessage(m) => shared.send(AgentUpdate::UserMessageId {
                target,
                id: m.message_id.0.to_string(),
            }),
            U::AgentMessageChunk(chunk) => {
                if let s2::ContentBlock::Text(t) = chunk.content {
                    shared.send(AgentUpdate::Chunk {
                        target,
                        kind: EntryKind::Message,
                        id: Some(chunk.message_id.0.to_string()),
                        text: t.text,
                    });
                }
            }
            U::AgentThoughtChunk(chunk) => {
                if let s2::ContentBlock::Text(t) = chunk.content {
                    shared.send(AgentUpdate::Chunk {
                        target,
                        kind: EntryKind::Thought,
                        id: Some(chunk.message_id.0.to_string()),
                        text: t.text,
                    });
                }
            }
            U::AgentMessage(m) => {
                if let MaybeUndefined::Value(blocks) = m.content {
                    shared.send(AgentUpdate::Replace {
                        target,
                        kind: EntryKind::Message,
                        id: m.message_id.0.to_string(),
                        text: content_text(&blocks),
                    });
                }
            }
            U::AgentThought(m) => {
                if let MaybeUndefined::Value(blocks) = m.content {
                    shared.send(AgentUpdate::Replace {
                        target,
                        kind: EntryKind::Thought,
                        id: m.message_id.0.to_string(),
                        text: content_text(&blocks),
                    });
                }
            }
            U::ToolCallUpdate(call)
                if super::entered_worktree(&call).is_some()
                    || super::exited_worktree(&call).is_some()
                    || super::background_task(&call).is_some() =>
            {
                if let Some((path, branch)) = super::entered_worktree(&call) {
                    shared.send(AgentUpdate::EnteredWorktree {
                        target: target.clone(),
                        path,
                        branch,
                    });
                }
                if let Some(path) = super::exited_worktree(&call) {
                    shared.send(AgentUpdate::ExitedWorktree {
                        target: target.clone(),
                        path,
                    });
                }
                if let Some(id) = super::background_task(&call)
                    && !shared.lists_background.load(Ordering::Relaxed)
                {
                    shared.send(AgentUpdate::BackgroundStarted {
                        target: target.clone(),
                        id,
                    });
                }
                shared.send(AgentUpdate::ToolCall {
                    target,
                    detail: super::tool_detail(&call),
                    id: call.tool_call_id.0.to_string(),
                    title: match call.title {
                        MaybeUndefined::Value(t) => Some(t),
                        _ => None,
                    },
                    status: match call.status {
                        MaybeUndefined::Value(s) => Some(tool_status(s)),
                        _ => None,
                    },
                })
            }
            U::ToolCallUpdate(call) => shared.send(AgentUpdate::ToolCall {
                target,
                detail: super::tool_detail(&call),
                id: call.tool_call_id.0.to_string(),
                title: match call.title {
                    MaybeUndefined::Value(t) => Some(t),
                    _ => None,
                },
                status: match call.status {
                    MaybeUndefined::Value(s) => Some(tool_status(s)),
                    _ => None,
                },
            }),
            // v2: several plans per session, by id; items or Markdown.
            U::PlanUpdate(update) => match update.plan {
                s2::PlanUpdateContent::Items(items) => {
                    let steps = items
                        .entries
                        .iter()
                        .map(|e| {
                            let step = match e.status {
                                s2::PlanEntryStatus::Completed => super::PlanStep::Done,
                                s2::PlanEntryStatus::InProgress => super::PlanStep::Active,
                                s2::PlanEntryStatus::Cancelled => super::PlanStep::Cancelled,
                                _ => super::PlanStep::Pending,
                            };
                            (e.content.clone(), step)
                        })
                        .collect();
                    let id = format!("plan-{}", items.plan_id.0);
                    shared.send(super::plan_update(target, id, steps));
                }
                s2::PlanUpdateContent::Markdown(md) => {
                    let id = format!("plan-{}", md.plan_id.0);
                    shared.send(super::plan_markdown(target, id, &md.content));
                }
                _ => {}
            },
            U::PlanRemoved(removed) => shared.send(AgentUpdate::RemoveEntry {
                target,
                id: format!("plan-{}", removed.plan_id.0),
            }),
            U::StateUpdate(state) => {
                // The agent's own list of what's still running: exact.
                if let Some(items) = state.background() {
                    shared.lists_background.store(true, Ordering::Relaxed);
                    shared.send(AgentUpdate::BackgroundSnapshot {
                        target: target.clone(),
                        items: items.iter().map(background_id).collect(),
                    });
                }
                match state {
                    // Running without a prompt of ours in flight: the agent
                    // started a turn itself (a background task woke it).
                    s2::StateUpdate::Running(_) => {
                        if shared.active.lock().unwrap().insert(target.clone()) {
                            shared.send(AgentUpdate::SetStatus {
                                target,
                                status: Status::Running,
                            });
                        }
                    }
                    s2::StateUpdate::Idle(idle) => {
                        // Only end a turn we saw start (an idle can be stale).
                        if shared.active.lock().unwrap().remove(&target) {
                            let status = match idle.stop_reason {
                                Some(s2::StopReason::Refusal) => Status::Failed,
                                _ => Status::Waiting,
                            };
                            shared.send(AgentUpdate::SetStatus { target, status });
                        }
                    }
                    _ => {
                        shared.active.lock().unwrap().insert(target);
                    }
                }
            }
            U::AvailableCommandsUpdate(update) => shared.send(AgentUpdate::Commands {
                target,
                commands: super::slash_commands(&update),
            }),
            U::UsageUpdate(usage) => {
                let woken = super::ends_woken_turn(&usage);
                shared.send(AgentUpdate::Usage {
                    target: target.clone(),
                    usage: Usage {
                        context_used: usage.used,
                        context_size: usage.size,
                        cost_usd: match usage.cost {
                            MaybeUndefined::Value(c) => Some(c.amount),
                            _ => None,
                        },
                        reported_cost: None,
                    },
                });
                if woken && !shared.lists_background.load(Ordering::Relaxed) {
                    // v2's run states already move the branch; just count.
                    shared.send(AgentUpdate::BackgroundTurnEnded {
                        target,
                        idle: false,
                    });
                }
            }
            U::Notice(notice) => {
                if let Ok(json) = serde_json::to_value(&notice) {
                    shared.send(AgentUpdate::Notice {
                        target,
                        text: notice_text(&json),
                    });
                }
            }
            U::SessionInfoUpdate(info) => {
                if let MaybeUndefined::Value(title) = info.title {
                    shared.send(AgentUpdate::Title { target, title });
                }
            }
            U::CursorUpdate(cursor) => {
                // Cursor ids from the Claude adapter are `before:<message id>`.
                let id = cursor.cursor_id.0.to_string();
                if let Some(message_id) = id.strip_prefix("before:") {
                    shared.send(AgentUpdate::Cursor {
                        target,
                        message_id: message_id.to_string(),
                        cursor: id.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    /// v2 session/new and session/fork `mcp_servers`.
    fn app_servers(
        shared: &Shared,
        target: &Target,
        defaults: &AgentDefaults,
    ) -> Vec<s2::McpServer> {
        shared
            .offer_app_server(target, defaults)
            .map(|id| s2::McpServer::Acp(s2::McpServerAcp::new(crate::app_tools::SERVER_NAME, id)))
            .into_iter()
            .collect()
    }

    fn on_permission(shared: &Shared, request: s2::RequestPermissionRequest, answer: Answer) {
        let Some(target) = shared.target_of(&v1_sid(&request.session_id)) else {
            answer(None);
            return;
        };
        // The app's own tool (a judge's verdict) never needs a human.
        if shared.is_app_tool(
            &target,
            Some(request.title.as_str()),
            &serde_json::to_string(&request).unwrap_or_default(),
        ) {
            let allow = request
                .options
                .iter()
                .find(|o| o.kind == s2::PermissionOptionKind::AllowOnce)
                .or_else(|| {
                    request
                        .options
                        .iter()
                        .find(|o| o.kind == s2::PermissionOptionKind::AllowAlways)
                });
            if let Some(allow) = allow {
                answer(Some(allow.option_id.0.to_string()));
                return;
            }
        }
        let options = request
            .options
            .iter()
            .map(|o| PermissionChoice {
                id: o.option_id.0.to_string(),
                label: o.name.clone(),
                allows: matches!(
                    o.kind,
                    s2::PermissionOptionKind::AllowOnce | s2::PermissionOptionKind::AllowAlways
                ),
                always: matches!(
                    o.kind,
                    s2::PermissionOptionKind::AllowAlways | s2::PermissionOptionKind::RejectAlways
                ),
            })
            .collect();
        if let Some(previous) = shared
            .permissions
            .lock()
            .unwrap()
            .insert(target.clone(), answer)
        {
            previous(None);
        }
        shared.send(AgentUpdate::PermissionRequested {
            target,
            request: PermissionRequest {
                title: request.title,
                options,
            },
        });
    }

    pub fn run(
        config: AgentConfig,
        commands: fmpsc::UnboundedReceiver<AgentCommand>,
        shared: Arc<Shared>,
        status: Arc<Mutex<BackendStatus>>,
    ) -> Outcome {
        let mut agent_config = AcpAgentConfig::new(config.command.clone());
        for (k, v) in &config.env {
            agent_config = agent_config.env(k.clone(), v.clone());
        }
        let agent = AcpAgent::new(agent_config).with_debug(super::keep_stderr(&shared));
        let commands = Arc::new(Mutex::new(Some(commands)));
        let commands_for_run = commands.clone();
        let not_v2 = Arc::new(AtomicBool::new(false));
        let not_v2_flag = not_v2.clone();
        let notify = shared.clone();
        let ask = shared.clone();
        let ask_form = shared.clone();
        let mcp = shared.clone();
        let program = config.command.display().to_string();

        let result = futures::executor::block_on(
            Client
                .v2()
                .name("overhead")
                .on_receive_notification(
                    async move |n: s2::UpdateSessionNotification, _cx| {
                        on_notification(&notify, n);
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: s2::RequestPermissionRequest, responder, _cx| {
                        let answer: Answer = Box::new(move |option: Option<String>| {
                            let outcome: s2::RequestPermissionOutcome = match option {
                                Some(id) => s2::RequestPermissionOutcome::Selected(
                                    s2::SelectedPermissionOutcome::new(id),
                                ),
                                None => s2::CancelledPermissionOutcome::new().into(),
                            };
                            let _ = responder.respond(s2::RequestPermissionResponse::new(outcome));
                        });
                        on_permission(&ask, request, answer);
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |request: s2::CreateElicitationRequest, responder, _cx| {
                        let reply: FormReply = Box::new(move |json| {
                            let response =
                                serde_json::from_value::<s2::CreateElicitationResponse>(json)
                                    .unwrap_or_else(|_| {
                                        s2::CreateElicitationResponse::new(
                                            s2::ElicitationAction::Cancel,
                                        )
                                    });
                            let _ = responder.respond(response);
                        });
                        ask_form.on_form(serde_json::to_value(&request).unwrap_or_default(), reply);
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |request: s2::MessageMcpRequest, responder, _cx| {
                        mcp.handle_mcp(
                            &request.server_id.0,
                            &request.method,
                            request.params.as_ref(),
                            Box::new(move |reply| {
                                let _ = responder.respond(match reply {
                                    crate::app_tools::Reply::Result(value) => {
                                        s2::MessageMcpResponse::success(value)
                                    }
                                    crate::app_tools::Reply::Error(code, message) => {
                                        s2::MessageMcpResponse::error(s2::McpError::new(
                                            code, message,
                                        ))
                                    }
                                });
                            }),
                        );
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
                    let init = cx
                        .send_request(
                            s2::InitializeRequest::new(
                                ProtocolVersion::V2,
                                s2::Implementation::new("overhead", env!("CARGO_PKG_VERSION")),
                            )
                            // AskUserQuestion and MCP forms/links (notices need
                            // no capability in v2).
                            .capabilities(
                                s2::ClientCapabilities::new().elicitation(
                                    s2::ElicitationCapabilities::new()
                                        .form(s2::ElicitationFormCapabilities::new())
                                        .url(s2::ElicitationUrlCapabilities::new()),
                                ),
                            ),
                        )
                        .block_task()
                        .await;
                    let init = match init {
                        Ok(init)
                            if init.protocol_version == ProtocolVersion::V2
                                && init.capabilities.session.is_some() =>
                        {
                            init
                        }
                        Ok(_) | Err(_) => {
                            not_v2_flag.store(true, Ordering::SeqCst);
                            return Err(agent_client_protocol::Error::invalid_params()
                                .data("agent does not support ACP v2"));
                        }
                    };
                    shared.steering.store(true, Ordering::Relaxed);
                    shared.mcp_over_acp.store(
                        init.capabilities
                            .session
                            .as_ref()
                            .and_then(|c| c.mcp.as_ref())
                            .is_some_and(|m| m.acp.is_some()),
                        Ordering::Relaxed,
                    );
                    shared.images.store(
                        init.capabilities
                            .session
                            .as_ref()
                            .and_then(|c| c.prompt.as_ref())
                            .is_some_and(|p| p.image.is_some()),
                        Ordering::Relaxed,
                    );
                    let name = format!(
                        "{} {} · ACP v2",
                        init.info.title.clone().unwrap_or(init.info.name.clone()),
                        init.info.version
                    );
                    *status.lock().unwrap() = BackendStatus::Ready { name };

                    let mut rx = commands_for_run
                        .lock()
                        .unwrap()
                        .take()
                        .expect("command receiver");
                    while let Some(command) = rx.next().await {
                        dispatch(&cx, &shared, command)?;
                    }
                    Ok(())
                }),
        );

        let rx = commands.lock().unwrap().take();
        match (result, rx) {
            (_, Some(rx)) if not_v2.load(Ordering::SeqCst) => Outcome::NotSupported(rx),
            (Err(e), Some(rx)) => {
                Outcome::Rejected(format!("Couldn't run the agent ({program}): {e}"), rx)
            }
            (Err(e), None) => Outcome::Done(format!("The agent connection failed: {e}")),
            (Ok(()), _) => Outcome::Done("The agent connection closed.".into()),
        }
    }

    fn blocks(prompt: &str, parts: Vec<super::Part>) -> Vec<s2::ContentBlock> {
        let mut out = vec![s2::ContentBlock::Text(s2::TextContent::new(prompt))];
        out.extend(parts.into_iter().map(|p| match p {
            super::Part::Image { data, mime } => {
                s2::ContentBlock::Image(s2::ImageContent::new(data, &mime))
            }
            super::Part::Link { name, uri } => {
                s2::ContentBlock::ResourceLink(s2::ResourceLink::new(name, uri))
            }
        }));
        out
    }

    fn cwd(path: PathBuf) -> s2::AbsolutePath {
        s2::AbsolutePath::new(path)
    }

    /// Apply permission mode and model (both are config options in v2).
    /// v2's aside (see the v1 `ask_aside`): the prompt answers when it goes
    /// in, so the reply is complete when the copy's turn goes idle.
    async fn ask_aside(
        cx: &ConnectionTo<Agent>,
        shared: &Shared,
        target: &Target,
        ask: &super::AsideAsk,
        dir: std::path::PathBuf,
    ) -> Result<(String, String), (Option<String>, String)> {
        use super::AsideSource;
        let working = shared.active.lock().unwrap().contains(target);
        let source = ask.source(working);
        let id = match &source {
            AsideSource::Fresh => v1_sid(
                &cx.send_request(s2::NewSessionRequest::new(cwd(dir)).meta(super::aside_meta()))
                    .block_task()
                    .await
                    .map_err(|e| (None, format!("Couldn't start a session: {e}")))?
                    .session_id,
            ),
            AsideSource::Live | AsideSource::Before(_) => {
                let (parent, cursor) = match &source {
                    AsideSource::Before(cursor) => shared
                        .session_of(target)
                        .map(|id| (id, Some(cursor.clone()))),
                    _ => shared.fork_source(target, None),
                }
                .ok_or((None, "This branch has no agent session to ask.".to_string()))?;
                let mut request =
                    s2::ForkSessionRequest::new(sid(&parent), cwd(dir)).meta(super::aside_meta());
                if let Some(cursor) = cursor {
                    request = request.cursor_id(s2::CursorId::new(cursor));
                }
                v1_sid(
                    &cx.send_request(request)
                        .block_task()
                        .await
                        .map_err(|e| (None, format!("Couldn't copy the session: {e}")))?
                        .session_id,
                )
            }
        };
        let key = id.to_string();
        let (done, ended) = futures::channel::oneshot::channel();
        shared.asides.lock().unwrap().insert(
            key.clone(),
            super::AsideState {
                done: Some(done),
                ..Default::default()
            },
        );
        // "Ask first": its asks are refused (no branch to ask on).
        let _ = cx
            .send_request(s2::SetSessionConfigOptionRequest::new(
                sid(&id),
                "mode",
                s2::SessionConfigValueId::new("default"),
            ))
            .block_task()
            .await;
        let sent = cx
            .send_request(s2::PromptRequest::new(
                sid(&id),
                blocks(&ask.prompt(&source), Vec::new()),
            ))
            .block_task()
            .await
            .map(|_| ())
            .map_err(|e| e.to_string());
        if sent.is_ok() {
            let _ = ended.await;
        }
        let reply = shared
            .asides
            .lock()
            .unwrap()
            .remove(&key)
            .map(|a| a.reply)
            .unwrap_or_default();
        super::aside_outcome(key, sent, reply)
    }

    async fn configure(
        cx: &ConnectionTo<Agent>,
        shared: &Shared,
        target: &Target,
        id: &AcpSessionId,
        defaults: &AgentDefaults,
    ) {
        let mut options = vec![("mode", defaults.mode.clone())];
        if defaults.model != "default" {
            options.push(("model", defaults.model.clone()));
        }
        for (option, value) in options {
            if let Err(e) = cx
                .send_request(s2::SetSessionConfigOptionRequest::new(
                    sid(id),
                    option,
                    s2::SessionConfigValueId::new(value.clone()),
                ))
                .block_task()
                .await
            {
                shared.error(target, format!("Couldn't set {option} to '{value}': {e}"));
            }
        }
    }

    /// Send a prompt. Accepted is all the response means in v2; the turn ends
    /// with an `idle` state update.
    async fn prompt(
        cx: &ConnectionTo<Agent>,
        shared: &Shared,
        target: Target,
        id: AcpSessionId,
        prompt: &str,
        parts: Vec<super::Part>,
    ) {
        match cx
            .send_request(s2::PromptRequest::new(sid(&id), blocks(prompt, parts)))
            .block_task()
            .await
        {
            Ok(response) => {
                shared.active.lock().unwrap().insert(target.clone());
                shared.send(AgentUpdate::UserMessageId {
                    target,
                    id: response.message_id.0.to_string(),
                });
            }
            Err(e) => shared.error(&target, e),
        }
    }

    /// The branch's live session, resuming a dormant one (without replaying
    /// its history into the board) if needed.
    async fn live_session(
        cx: &ConnectionTo<Agent>,
        shared: &Shared,
        target: &Target,
    ) -> Option<AcpSessionId> {
        if let Some(id) = shared.session_of(target) {
            return Some(id);
        }
        let dormant = shared.dormant.lock().unwrap().remove(target)?;
        shared.bind(target, dormant.id.clone());
        shared.replaying.lock().unwrap().insert(target.clone());
        let resumed = cx
            .send_request(
                s2::ResumeSessionRequest::new(sid(&dormant.id), cwd(dormant.cwd))
                    .meta(session_meta(&dormant.defaults)),
            )
            .block_task()
            .await;
        shared.replaying.lock().unwrap().remove(target);
        match resumed {
            Ok(_) => {
                configure(cx, shared, target, &dormant.id, &dormant.defaults).await;
                Some(dormant.id)
            }
            Err(e) => {
                shared.error(
                    target,
                    format!("Couldn't resume this branch's session: {e}"),
                );
                None
            }
        }
    }

    fn dispatch(
        cx: &ConnectionTo<Agent>,
        shared: &Arc<Shared>,
        command: AgentCommand,
    ) -> Result<(), agent_client_protocol::Error> {
        let cx2 = cx.clone();
        let shared = shared.clone();
        // v2 steers any prompt sent while a turn runs (the adapter gives it
        // priority "now"), so steering is a plain prompt.
        let command = match command {
            AgentCommand::Steer {
                target,
                text,
                attachments,
            } => AgentCommand::Send {
                target,
                text,
                attachments,
            },
            command => command,
        };
        match command {
            AgentCommand::Start {
                target,
                prompt: text,
                attachments,
                cwd: dir,
                defaults,
            } => cx.spawn(async move {
                match cx2
                    .send_request(
                        s2::NewSessionRequest::new(cwd(dir))
                            .mcp_servers(app_servers(&shared, &target, &defaults))
                            .meta(session_meta(&defaults)),
                    )
                    .block_task()
                    .await
                {
                    Ok(session) => {
                        let id = v1_sid(&session.session_id);
                        shared.bind(&target, id.clone());
                        configure(&cx2, &shared, &target, &id, &defaults).await;
                        let parts = shared.parts_for(&target, &attachments);
                        prompt(&cx2, &shared, target, id, &text, parts).await;
                    }
                    Err(e) => shared.error(&target, format!("Couldn't start a session: {e}")),
                }
                Ok(())
            }),
            AgentCommand::Send {
                target,
                text,
                attachments,
            } => cx.spawn(async move {
                match live_session(&cx2, &shared, &target).await {
                    Some(id) => {
                        let parts = shared.parts_for(&target, &attachments);
                        prompt(&cx2, &shared, target, id, &text, parts).await
                    }
                    None => {
                        if shared.forkable_session(&target).is_none() {
                            shared.error(&target, "This branch has no agent session to continue.");
                        }
                    }
                }
                Ok(())
            }),
            AgentCommand::Fork {
                parent,
                target,
                source,
                prompt: text,
                attachments,
                cwd: dir,
                defaults,
            } => cx.spawn(async move {
                let Some((parent_id, cursor)) = shared.fork_source(&parent, source) else {
                    shared.error(
                        &target,
                        "Can't fork: the parent branch has no agent session.",
                    );
                    return Ok(());
                };
                let mut request = s2::ForkSessionRequest::new(sid(&parent_id), cwd(dir))
                    .mcp_servers(app_servers(&shared, &target, &defaults))
                    .meta(session_meta(&defaults));
                if let Some(cursor) = cursor {
                    request = request.cursor_id(s2::CursorId::new(cursor));
                }
                match cx2.send_request(request).block_task().await {
                    Ok(fork) => {
                        let id = v1_sid(&fork.session_id);
                        shared.bind(&target, id.clone());
                        configure(&cx2, &shared, &target, &id, &defaults).await;
                        let text = text.as_deref().unwrap_or(EXPLORE_PROMPT);
                        let parts = shared.parts_for(&target, &attachments);
                        prompt(&cx2, &shared, target, id, text, parts).await;
                    }
                    Err(e) => shared.error(&target, format!("Couldn't fork: {e}")),
                }
                Ok(())
            }),
            AgentCommand::Interrupt { target } | AgentCommand::Cancel { target } => {
                shared.withdraw(&target);
                if let Some(id) = shared.session_of(&target) {
                    cx.send_notification(s2::CancelSessionNotification::new(sid(&id)))?;
                }
                Ok(())
            }
            // Turned into `Send` above.
            AgentCommand::Steer { .. } => Ok(()),
            AgentCommand::AskAside {
                target,
                ask,
                question,
                recent,
                history,
                fork_at,
                cwd: dir,
                defaults: _,
            } => cx.spawn(async move {
                let asked = super::AsideAsk {
                    question,
                    recent,
                    history,
                    fork_at,
                };
                let answer = ask_aside(&cx2, &shared, &target, &asked, dir).await;
                let (session, answer) = match answer {
                    Ok((session, reply)) => (Some(session), Ok(reply)),
                    Err((session, why)) => (session, Err(why)),
                };
                shared.send(AgentUpdate::AsideAnswered {
                    target,
                    ask,
                    session,
                    answer,
                });
                Ok(())
            }),
            AgentCommand::EndAside { session, keep } => {
                let id = AcpSessionId::new(session);
                match keep {
                    Some((target, defaults)) => {
                        shared.bind(&target, id.clone());
                        cx.spawn(async move {
                            configure(&cx2, &shared, &target, &id, &defaults).await;
                            Ok(())
                        })?;
                    }
                    None => {
                        cx.spawn(async move {
                            let _ = cx2
                                .send_request(s2::CloseSessionRequest::new(sid(&id)))
                                .block_task()
                                .await;
                            Ok(())
                        })?;
                    }
                }
                Ok(())
            }
            AgentCommand::Close { session } => {
                shared
                    .dormant
                    .lock()
                    .unwrap()
                    .retain(|t, _| t.session != session);
                let ids: Vec<(Target, AcpSessionId)> = shared
                    .sessions
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(t, _)| t.session == session)
                    .map(|(t, id)| (t.clone(), id.clone()))
                    .collect();
                for (target, id) in ids {
                    shared.withdraw(&target);
                    shared.sessions.lock().unwrap().remove(&target);
                    shared.targets.lock().unwrap().remove(&id.to_string());
                    let cx3 = cx.clone();
                    cx.spawn(async move {
                        let _ = cx3
                            .send_request(s2::CloseSessionRequest::new(sid(&id)))
                            .block_task()
                            .await;
                        Ok(())
                    })?;
                }
                Ok(())
            }
            AgentCommand::Sleep {
                session,
                cwd,
                defaults,
            } => {
                for id in shared.sleep(session, &cwd, &defaults) {
                    let cx3 = cx.clone();
                    cx.spawn(async move {
                        let _ = cx3
                            .send_request(s2::CloseSessionRequest::new(sid(&id)))
                            .block_task()
                            .await;
                        Ok(())
                    })?;
                }
                Ok(())
            }
            AgentCommand::Reconfigure { session, defaults } => {
                for (target, id) in shared.retune(session, &defaults) {
                    let (cx3, shared, defaults) = (cx.clone(), shared.clone(), defaults.clone());
                    cx.spawn(async move {
                        configure(&cx3, &shared, &target, &id, &defaults).await;
                        Ok(())
                    })?;
                }
                Ok(())
            }
            // Bookkeeping is the same as v1.
            other @ (AgentCommand::Resolve { .. }
            | AgentCommand::Answer { .. }
            | AgentCommand::BoardReply { .. }
            | AgentCommand::Attach { .. }
            | AgentCommand::BindSubagent { .. }) => local(&shared, other),
        }
    }

    /// Commands that only touch local state.
    fn local(shared: &Shared, command: AgentCommand) -> Result<(), agent_client_protocol::Error> {
        match command {
            AgentCommand::Resolve { target, option } => shared.resolve(&target, option),
            AgentCommand::Answer { target, response } => shared.answer_form(&target, response),
            AgentCommand::BoardReply { id, text, is_error } => {
                shared.answer_board(id, &text, is_error)
            }
            AgentCommand::Attach {
                target,
                agent_session,
                cwd,
                defaults,
            } => {
                shared.dormant.lock().unwrap().insert(
                    target,
                    Dormant {
                        id: AcpSessionId::new(agent_session),
                        cwd,
                        defaults,
                    },
                );
            }
            // v2 doesn't opt into subagents yet.
            AgentCommand::BindSubagent { .. } => {}
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CI (and anyone with an agent) can check the real handshake: set
    /// `OVERHEAD_TEST_AGENT` to an ACP agent (CI fetches the pinned Claude
    /// adapter). It must start and answer `initialize`; no model is called.
    #[test]
    fn a_real_agent_starts_and_introduces_itself() {
        use crate::backend::AgentBackend;
        let Some(agent) = std::env::var_os("OVERHEAD_TEST_AGENT") else {
            return;
        };
        let backend = AcpBackend::spawn(Ok(AgentConfig {
            command: PathBuf::from(agent),
            env: Vec::new(),
        }));
        let started = std::time::Instant::now();
        loop {
            match backend.status() {
                BackendStatus::Ready { name } => {
                    assert!(!name.is_empty());
                    eprintln!("agent ready: {name}");
                    break;
                }
                BackendStatus::Failed(e) => panic!("agent failed to start: {e}"),
                BackendStatus::Starting => {
                    assert!(
                        started.elapsed() < std::time::Duration::from_secs(60),
                        "agent didn't answer initialize within 60 s"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }

    #[test]
    fn an_agent_that_dies_at_launch_says_why() {
        use crate::backend::AgentBackend;
        // As a script-launched agent does when its interpreter isn't on
        // the app's PATH.
        let dir = std::env::temp_dir().join(format!("overhead-dead-agent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("agent");
        std::fs::write(
            &script,
            "#!/bin/sh\necho 'exec: interpreter: not found' >&2\nexit 127\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let backend = AcpBackend::spawn_with_deadline(
            Ok(AgentConfig {
                command: script,
                env: Vec::new(),
            }),
            std::time::Duration::from_secs(2),
        );
        let started = std::time::Instant::now();
        let why = loop {
            match backend.status() {
                BackendStatus::Failed(e) => break e,
                BackendStatus::Ready { .. } => panic!("a dead agent can't be ready"),
                BackendStatus::Starting => {
                    assert!(started.elapsed().as_secs() < 15, "still starting");
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        };
        assert!(why.contains("interpreter: not found"), "{why}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_settings_choice_must_exist_and_is_reported_as_the_source() {
        // $OVERHEAD_AGENT wins over everything; nothing to test then.
        if std::env::var_os("OVERHEAD_AGENT").is_some() {
            return;
        }
        let err = resolve_agent(Some("/definitely/not/an/agent")).unwrap_err();
        assert!(err.contains("doesn't exist"), "{err}");
        let (config, source) = resolve_agent(Some("/bin/sh")).unwrap();
        assert_eq!(config.command, PathBuf::from("/bin/sh"));
        assert_eq!(source, AgentSource::Setting);
    }

    #[test]
    fn hiding_the_agent_tool_disallows_it_for_claude_code() {
        let mut defaults = AgentDefaults {
            mode: "default".into(),
            model: "default".into(),
            verdict_tool: false,
            verdict_outcomes: Vec::new(),
            board_tools: false,
            hide_agent_tool: false,
            costs_are_estimates: false,
        };
        assert_eq!(session_meta(&defaults), None);
        defaults.board_tools = true;
        let meta = serde_json::Value::Object(session_meta(&defaults).unwrap());
        assert!(
            meta["systemPrompt"]["append"]
                .as_str()
                .unwrap()
                .contains("overhead")
        );
        defaults.hide_agent_tool = true;
        let meta = serde_json::Value::Object(session_meta(&defaults).unwrap());
        let tools = &meta["claudeCode"]["options"]["disallowedTools"];
        assert!(
            tools
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("Agent"))
        );
    }

    #[test]
    fn home_is_expanded() {
        if let Some(home) = std::env::var_os("HOME") {
            assert_eq!(expand_home("~/x"), PathBuf::from(home).join("x"));
        }
        assert_eq!(expand_home("/abs"), PathBuf::from("/abs"));
    }
}

#[cfg(test)]
mod tool_tests {
    use super::*;

    #[test]
    fn subagent_states_and_replies() {
        use serde_json::json;
        assert_eq!(
            subagent_status(&json!({"state": "running"})),
            Some(Status::Running)
        );
        assert_eq!(
            subagent_status(&json!({"state": "idle", "stopReason": "end_turn"})),
            Some(Status::Done)
        );
        assert_eq!(
            subagent_status(&json!({"state": "idle", "stopReason": "refusal"})),
            Some(Status::Failed)
        );
        // Waiting on a permission: the request itself blocks the branch.
        assert_eq!(subagent_status(&json!({"state": "requires_action"})), None);
        assert_eq!(subagent_status(&json!(null)), None);

        let content = json!([
            {"type": "text", "text": "<tools-used-before-summary>Bash, Read</tools-used-before-summary>\n"},
            {"type": "text", "text": "3\n\nThree lines."}
        ]);
        assert_eq!(session_message_text(&content), "3\n\nThree lines.");
        assert_eq!(
            session_message_text(&json!([{"type": "text", "text": " plain "}])),
            "plain"
        );
    }

    #[test]
    fn slash_commands_come_from_available_commands_updates() {
        let update: agent_client_protocol::v1::schema::AvailableCommandsUpdate =
            serde_json::from_value(serde_json::json!({
                "availableCommands": [
                    {"name": "compact", "description": "Clear history but keep a summary",
                     "input": {"hint": "<optional instructions>"}},
                    {"name": "review", "description": "Review a pull request"}
                ]
            }))
            .unwrap();
        let commands = slash_commands(&update);
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0].name, "compact");
        assert_eq!(commands[0].hint.as_deref(), Some("<optional instructions>"));
        assert_eq!(commands[1].hint, None);
    }

    #[test]
    fn attachments_become_prompt_parts() {
        let image = Attachment::Image {
            name: "pasted-1.png".into(),
            mime: "image/png".into(),
            data: vec![1u8, 2, 3].into(),
        };
        let file = Attachment::File {
            path: "/r/My Notes/a#1.md".into(),
        };
        let (parts, dropped) = attachment_parts(&[image.clone(), file.clone()], true);
        assert_eq!(dropped, 0);
        assert_eq!(
            parts,
            vec![
                Part::Image {
                    data: "AQID".into(),
                    mime: "image/png".into()
                },
                Part::Link {
                    name: "a#1.md".into(),
                    uri: "file:///r/My%20Notes/a%231.md".into()
                },
            ]
        );
        // An agent without image support gets the file, not the image.
        let (parts, dropped) = attachment_parts(&[image, file], false);
        assert_eq!(dropped, 1);
        assert!(matches!(parts.as_slice(), [Part::Link { .. }]));
        // Text leads; attachments follow as their own blocks.
        let blocks = blocks("look", parts);
        assert!(matches!(
            blocks.as_slice(),
            [ContentBlock::Text(_), ContentBlock::ResourceLink(_)]
        ));
    }

    /// An aside's copy has no branch: its reply is collected for the panel
    /// and nothing reaches the board.
    #[test]
    fn an_asides_reply_is_kept_off_the_board() {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = Shared::new(tx);
        shared
            .asides
            .lock()
            .unwrap()
            .insert("a1".into(), AsideState::default());
        let chunk = |text: &str| {
            serde_json::from_value::<SessionNotification>(serde_json::json!({
                "sessionId": "a1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": text},
                },
            }))
            .unwrap()
        };
        shared.on_notification(chunk("Halfway; "));
        shared.on_notification(chunk("tests next."));
        assert_eq!(
            shared.asides.lock().unwrap()["a1"].reply,
            "Halfway; tests next."
        );
        assert!(rx.try_recv().is_err());
        // Where the copy comes from, and what it's told.
        let ask = |fork_at: Option<&str>| AsideAsk {
            question: "How's it going?".into(),
            recent: "Tool (running): cargo test".into(),
            history: "User: fix it\nAgent: on it".into(),
            fork_at: fork_at.map(String::from),
        };
        assert_eq!(ask(Some("c1")).source(false), AsideSource::Live);
        assert_eq!(
            ask(Some("c1")).source(true),
            AsideSource::Before("c1".into())
        );
        assert_eq!(ask(None).source(true), AsideSource::Fresh);
        let live = ask(None).prompt(&AsideSource::Live);
        assert!(live.starts_with("How's it going?\n\n") && !live.contains("cargo test"));
        let before = ask(Some("c1")).prompt(&AsideSource::Before("c1".into()));
        assert!(before.contains("made just before its current turn"));
        assert!(before.contains("Tool (running): cargo test") && !before.contains("on it"));
        let fresh = ask(None).prompt(&AsideSource::Fresh);
        assert!(fresh.contains("Agent: on it") && fresh.contains("Tool (running): cargo test"));
    }

    /// Live (adapter v0.115.0): initialize says `_meta.steering.supported`,
    /// and `_session/steering` answers `injected` mid-turn or, as we ask,
    /// `promptRequired` when no turn runs (then it's sent as a prompt).
    #[test]
    fn steering_is_read_from_initialize_and_its_outcome() {
        let meta = |v: serde_json::Value| v.as_object().cloned();
        assert!(advertises_steering(
            meta(serde_json::json!({"steering": {"supported": true}})).as_ref()
        ));
        assert!(!advertises_steering(
            meta(serde_json::json!({"sessionRead": {}})).as_ref()
        ));
        assert!(!advertises_steering(None));
        assert!(steered(&serde_json::json!({"outcome": "injected"})));
        assert!(!steered(
            &serde_json::json!({"outcome": "promptRequired", "reason": "noRunningTurn"})
        ));
        assert!(!steered(&serde_json::json!({"outcome": "startedNewTurn"})));
    }

    /// Live (adapter v0.115.0, v1): a prompt sent while a turn runs is queued
    /// and taken in at the next step, which ends the first prompt early with
    /// an empty `end_turn`. Only the last prompt to end settles the branch.
    #[test]
    fn a_prompt_sent_mid_turn_keeps_the_branch_running() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let shared = Shared::new(tx);
        let target = Target {
            session: crate::model::SessionId(1),
            node: crate::model::NodeId(0),
        };
        shared.begin_prompt(&target);
        shared.begin_prompt(&target);
        assert!(!shared.end_prompt(&target), "the queued prompt still runs");
        assert!(shared.prompting.lock().unwrap().contains_key(&target));
        assert!(shared.end_prompt(&target));
        assert!(!shared.prompting.lock().unwrap().contains_key(&target));
        // Ending with none in flight (e.g. after a reconnect) is harmless.
        assert!(shared.end_prompt(&target));
    }

    /// The v2 sequence logged live (adapter v0.110.0) for a background
    /// `sleep 30`: the agent's list drives the count, and the turn it starts
    /// on its own shows as running.
    /// v2 aside: the copy's reply is kept off the board, and its end is the
    /// turn going idle after it ran (an idle before that is stale).
    #[cfg(feature = "acp-v2")]
    #[test]
    fn v2_asides_end_when_the_copys_turn_goes_idle() {
        use agent_client_protocol::v2::schema as s2;
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = Shared::new(tx);
        let (done, mut ended) = futures::channel::oneshot::channel();
        shared.asides.lock().unwrap().insert(
            "c1".into(),
            AsideState {
                done: Some(done),
                ..Default::default()
            },
        );
        let send = |update: serde_json::Value| {
            let n: s2::UpdateSessionNotification =
                serde_json::from_value(serde_json::json!({"sessionId": "c1", "update": update}))
                    .unwrap();
            v2::on_notification(&shared, n);
        };
        let state = |s: &str| serde_json::json!({"sessionUpdate": "state_update", "state": s});
        send(state("idle"));
        assert!(matches!(ended.try_recv(), Ok(None)), "stale idle");
        send(state("running"));
        send(serde_json::json!({
            "sessionUpdate": "agent_message_chunk",
            "messageId": "m1",
            "content": {"type": "text", "text": "Halfway."}
        }));
        send(state("idle"));
        assert!(matches!(ended.try_recv(), Ok(Some(()))));
        assert_eq!(shared.asides.lock().unwrap()["c1"].reply, "Halfway.");
        assert!(rx.try_recv().is_err());
    }

    #[cfg(feature = "acp-v2")]
    #[test]
    fn v2_background_lists_and_self_started_turns() {
        use agent_client_protocol::v2::schema as s2;
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = Shared::new(tx);
        let target = Target {
            session: crate::model::SessionId(1),
            node: crate::model::NodeId(0),
        };
        shared.bind(&target, AcpSessionId::new("s1"));
        rx.try_iter().for_each(drop); // `Bound`
        let term = serde_json::json!([{"type": "terminal", "terminalId": "toolu_1"}]);
        let state = |state: &str, background: serde_json::Value| {
            let n: s2::UpdateSessionNotification = serde_json::from_value(serde_json::json!({
                "sessionId": "s1",
                "update": {"sessionUpdate": "state_update", "state": state, "background": background}
            }))
            .unwrap();
            v2::on_notification(&shared, n);
            rx.try_iter().collect::<Vec<_>>()
        };
        let snapshot = |items: &[&str]| AgentUpdate::BackgroundSnapshot {
            target: target.clone(),
            items: items.iter().map(|s| s.to_string()).collect(),
        };
        let set = |status| AgentUpdate::SetStatus {
            target: target.clone(),
            status,
        };
        // Our prompt starts (we're already running), then Bash backgrounds.
        assert_eq!(
            state("running", serde_json::json!([])),
            [snapshot(&[]), set(Status::Running)]
        );
        assert_eq!(state("running", term.clone()), [snapshot(&["toolu_1"])]);
        // The turn ends with the task still out.
        assert_eq!(
            state("idle", term),
            [snapshot(&["toolu_1"]), set(Status::Waiting)]
        );
        // It finishes; then the agent wakes itself and answers.
        assert_eq!(state("idle", serde_json::json!([])), [snapshot(&[])]);
        assert_eq!(
            state("running", serde_json::json!([])),
            [snapshot(&[]), set(Status::Running)]
        );
        assert_eq!(
            state("idle", serde_json::json!([])),
            [snapshot(&[]), set(Status::Waiting)]
        );
        assert!(shared.lists_background.load(Ordering::Relaxed));
    }

    #[test]
    fn background_tasks_and_their_wake_ups_are_recognized() {
        // As logged from the adapter (v0.110.0): the Bash call's response...
        let update: agent_client_protocol::v1::schema::ToolCallUpdate =
            serde_json::from_value(serde_json::json!({
                "toolCallId": "toolu_1",
                "_meta": {"claudeCode": {"toolName": "Bash", "toolResponse": {
                    "stdout": "", "stderr": "", "interrupted": false,
                    "backgroundTaskId": "b2i6oroxd"
                }}}
            }))
            .unwrap();
        assert_eq!(background_task(&update).as_deref(), Some("b2i6oroxd"));
        // ...and the usage update closing the turn it woke the agent for.
        let usage = |kind: &str| -> agent_client_protocol::v1::schema::UsageUpdate {
            serde_json::from_value(serde_json::json!({
                "used": 26459, "size": 1000000,
                "cost": {"amount": 0.07, "currency": "USD"},
                "_meta": {"_claude/origin": {"kind": kind}}
            }))
            .unwrap()
        };
        assert!(ends_woken_turn(&usage("task-notification")));
        assert!(!ends_woken_turn(&usage("human")));
    }

    #[test]
    fn enter_worktree_is_recognized_from_claude_meta() {
        // As logged from the adapter (v0.110.0).
        let update: agent_client_protocol::v1::schema::ToolCallUpdate =
            serde_json::from_value(serde_json::json!({
                "toolCallId": "toolu_1",
                "_meta": {"claudeCode": {
                    "toolName": "EnterWorktree",
                    "toolResponse": {
                        "worktreePath": "/r/.claude/worktrees/probe-wt",
                        "worktreeBranch": "worktree-probe-wt"
                    }
                }}
            }))
            .unwrap();
        assert_eq!(
            entered_worktree(&update),
            Some((
                "/r/.claude/worktrees/probe-wt".to_string(),
                "worktree-probe-wt".to_string()
            ))
        );
        // Other tools, or EnterWorktree before it has a response, aren't.
        let other: agent_client_protocol::v1::schema::ToolCallUpdate =
            serde_json::from_value(serde_json::json!({
                "toolCallId": "toolu_2",
                "_meta": {"claudeCode": {"toolName": "EnterWorktree"}}
            }))
            .unwrap();
        assert_eq!(entered_worktree(&other), None);
    }

    #[test]
    fn exit_worktree_names_where_the_session_went_back_to() {
        let exit = |response: serde_json::Value| {
            let update: agent_client_protocol::v1::schema::ToolCallUpdate =
                serde_json::from_value(serde_json::json!({
                    "toolCallId": "toolu_3",
                    "_meta": {"claudeCode": {
                        "toolName": "ExitWorktree",
                        "toolResponse": response
                    }}
                }))
                .unwrap();
            exited_worktree(&update)
        };
        // Shape from Claude Code 2.1's ExitWorktree output schema.
        assert_eq!(
            exit(serde_json::json!({
                "action": "keep",
                "originalCwd": "/r",
                "worktreePath": "/r/.claude/worktrees/probe",
                "message": "Exited worktree."
            })),
            Some("/r".to_string())
        );
        // The original was gone: it says where it went instead.
        assert_eq!(
            exit(serde_json::json!({
                "action": "remove",
                "originalCwd": "/gone",
                "restoredCwd": "/r",
                "worktreePath": "/r/.claude/worktrees/probe"
            })),
            Some("/r".to_string())
        );
        assert_eq!(exit(serde_json::json!(null)), None);
    }

    #[test]
    fn plans_are_one_checklist_entry_until_done() {
        let target = Target {
            session: crate::model::SessionId(1),
            node: crate::model::NodeId(0),
        };
        let steps = |done: bool| {
            vec![
                ("Edit notes.txt".to_string(), PlanStep::Done),
                (
                    "Run wc -l".to_string(),
                    if done {
                        PlanStep::Done
                    } else {
                        PlanStep::Active
                    },
                ),
            ]
        };
        let AgentUpdate::ToolCall {
            id,
            title,
            status,
            detail,
            ..
        } = plan_update(target.clone(), "plan".into(), steps(false))
        else {
            panic!()
        };
        assert_eq!(id, "plan");
        assert_eq!(title.as_deref(), Some("Plan · 1/2"));
        assert_eq!(status, Some(ToolStatus::Running));
        let lines: Vec<String> = detail.unwrap().lines.into_iter().map(|l| l.text).collect();
        assert_eq!(lines, vec!["✓ Edit notes.txt", "▸ Run wc -l"]);
        let AgentUpdate::ToolCall { status, .. } =
            plan_update(target.clone(), "plan".into(), steps(true))
        else {
            panic!()
        };
        assert_eq!(status, Some(ToolStatus::Done));

        // Cancelled steps finish a plan too, and show as ✗.
        let AgentUpdate::ToolCall { status, detail, .. } = plan_update(
            target.clone(),
            "plan-a".into(),
            vec![
                ("Ship".into(), PlanStep::Done),
                ("Polish".into(), PlanStep::Cancelled),
            ],
        ) else {
            panic!()
        };
        assert_eq!(status, Some(ToolStatus::Done));
        assert_eq!(detail.unwrap().lines[1].text, "✗ Polish");

        // Markdown plans: their non-empty lines, capped.
        let md: String = (1..=25).map(|i| format!("- step {i}\n\n")).collect();
        let AgentUpdate::ToolCall { id, detail, .. } = plan_markdown(target, "plan-b".into(), &md)
        else {
            panic!()
        };
        assert_eq!(id, "plan-b");
        let detail = detail.unwrap();
        assert_eq!(detail.lines.len(), 20);
        assert_eq!(detail.more, 5);
        assert_eq!(detail.lines[0].text, "- step 1");
    }
}
