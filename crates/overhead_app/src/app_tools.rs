//! The app's own MCP server, offered to agent sessions over ACP
//! (MCP-over-ACP: the agent sends `mcp/message` requests back to us, so
//! there's no process or port).
//!
//! - Loop judges get `submit_verdict`, a structured way to answer instead of
//!   `VERDICT:` lines.
//! - With Settings → Agents → "Agent board tools" on, every session gets the
//!   board tools (see [`BOARD_TOOLS`]: look, spawn helpers, worktrees,
//!   swarms and loops): agents can look at and act on the board the way a person can.
//!   Their calls are answered by the workspace (`board_tools.rs`), so here
//!   they only route.
//!
//! Pure: [`handle_with`] turns one inner MCP request into its result, a
//! verdict to record, or a board call to forward. `acp.rs` does transport.

use serde_json::{Map, Value, json};

use crate::loops::Verdict;

/// The server's name as the agent sees it (`mcp__overhead__submit_verdict`).
pub const SERVER_NAME: &str = "overhead";
pub const VERDICT_TOOL: &str = "submit_verdict";

/// What a session's server offers.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Offer {
    /// `submit_verdict` (loop judges).
    pub verdict: bool,
    /// The board tools.
    pub board: bool,
    /// The judge's named outcomes: verdicts it can give besides pass / fail.
    pub outcomes: Vec<String>,
}

/// The board tools' names (answered by the workspace).
/// (Not "fork" for `branch_self`: Claude Code's Agent tool has a fork of
/// its own, and models mixed the two up.)
pub const BOARD_TOOLS: [&str; 24] = [
    "board",
    "annotate",
    "rename",
    "branch_self",
    "read_branch",
    "spawn_agent",
    "message",
    "wait",
    "answer",
    "interrupt",
    "fork_branch",
    "choose_branch",
    "move_session",
    "dry_run_loop",
    "create_worktree",
    "create_swarm",
    "configure_loop",
    "list_loop_templates",
    "save_loop",
    "loop",
    "approve_check",
    "merge_loop",
    "remove_worktree",
    "delete_session",
];

/// The outcome of one inner MCP request, for [`handle_with`].
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Reply(Reply),
    /// A valid `submit_verdict` call: the reply and the verdict to record.
    Verdict(Reply, Verdict),
    /// A board tool call for the workspace to answer: tool and arguments.
    Board(String, Value),
}
/// The MCP protocol version we speak when the agent doesn't name one.
const PROTOCOL_VERSION: &str = "2025-06-18";
/// Stateless MCP (no `initialize`; `server/discover` instead, version in
/// each request's `_meta`). What claude-agent-acp's bridge speaks.
const STATELESS_VERSION: &str = "2026-07-28";

/// The outcome of one inner MCP request.
#[derive(Debug, PartialEq)]
pub enum Reply {
    Result(Value),
    /// A JSON-RPC error (`code`, `message`) for the inner request.
    Error(i32, String),
}

/// Answer one inner MCP request for a server offering `offer`.
pub fn handle_with(method: &str, params: Option<&Map<String, Value>>, offer: &Offer) -> Outcome {
    match method {
        "tools/list" => {
            let mut tools = Vec::new();
            if offer.verdict {
                tools.push(verdict_tool(&offer.outcomes));
            }
            if offer.board {
                tools.extend(board_tools());
            }
            Outcome::Reply(Reply::Result(json!({ "tools": tools })))
        }
        "server/discover" => Outcome::Reply(Reply::Result(json!({
            "supportedVersions": [STATELESS_VERSION, PROTOCOL_VERSION],
            "capabilities": { "tools": {} },
            "instructions": instructions(offer),
        }))),
        "tools/call" => {
            let name = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if offer.board && BOARD_TOOLS.contains(&name) {
                let args = params
                    .and_then(|p| p.get("arguments"))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                return Outcome::Board(name.to_string(), args);
            }
            if !offer.verdict && name == VERDICT_TOOL {
                return Outcome::Reply(Reply::Error(-32602, format!("Unknown tool: {name}")));
            }
            match handle_judge(method, params, &offer.outcomes) {
                (reply, Some(verdict)) => Outcome::Verdict(reply, verdict),
                (reply, None) => Outcome::Reply(reply),
            }
        }
        _ => Outcome::Reply(handle_judge(method, params, &offer.outcomes).0),
    }
}

fn instructions(offer: &Offer) -> String {
    let mut parts = Vec::new();
    if offer.verdict {
        parts.push("Judges: call submit_verdict once with your verdict.");
    }
    if offer.board {
        parts.push(
            "Board tools: see the overhead board (board, read_branch), start helper agents \
             (spawn_agent), branch yourself (branch_self), steer helpers (message) and collect \
             their results (wait); make \
             worktrees and swarms, configure and run a swarm's loop. Everything you start is a \
             real session the human can see and steer. Some actions (removing, deleting, \
             merging, approving check commands, unbounded loops) may wait for the human's \
             approval.",
        );
    }
    parts.join(" ")
}

/// The board tools' schemas.
fn board_tools() -> Vec<Value> {
    let branch = json!({"type": "string", "description": "A branch id like \"12:3\" (session:branch), from board or spawn_agent."});
    let swarm = json!({"type": ["string", "integer"], "description": "A swarm id or name (from board or create_swarm)."});
    vec![
        json!({
            "name": "board",
            "description": "List what's on the overhead board: swarms, sessions, their branches (ids, status, latest line). Your own session is marked.",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "read_branch",
            "description": "Read a branch's recent conversation (newest last).",
            "inputSchema": {"type": "object", "properties": {
                "branch": branch.clone(),
                "max_chars": {"type": "integer", "minimum": 200, "description": "Default 4000."}
            }, "required": ["branch"]}
        }),
        json!({
            "name": "spawn_agent",
            "description": "Start a helper agent on `prompt` (a fresh conversation, no copy of yours). By default it's a branch under yours; with `swarm` or `worktree` it's a session of its own there. Returns its branch id right away, so several can run at once; use wait to collect results. The human sees and can steer them.",
            "inputSchema": {"type": "object", "properties": {
                "prompt": {"type": "string", "description": "The helper's task, self-contained."},
                "swarm": swarm.clone(),
                "worktree": {"type": ["string", "integer"], "description": "A worktree id or branch (from board or create_worktree) for the helper to work in."},
                "model": {"type": "string", "description": "default, sonnet, opus or fable (default: the human's setting). A smaller model for simple helpers saves money."},
                "mode": {"type": "string", "enum": ["plan", "ask", "accept_edits", "auto"], "description": "How much the helper may do before asking (default: the human's setting; never looser than it). plan: read and plan only."}
            }, "required": ["prompt"]}
        }),
        json!({
            "name": "message",
            "description": "Send a follow-up message to a helper you started (or a branch of yours).",
            "inputSchema": {"type": "object", "properties": {
                "branch": branch.clone(),
                "text": {"type": "string"}
            }, "required": ["branch", "text"]}
        }),
        json!({
            "name": "wait",
            "description": "Wait until branches stop working (or need input), then return each one's status and latest reply, and what any of them waits on: a question you can answer (answer) or an approval only the human can give.",
            "inputSchema": {"type": "object", "properties": {
                "branches": {"type": "array", "items": branch},
                "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 1800, "description": "Default 300."}
            }, "required": ["branches"]}
        }),
        json!({
            "name": "answer",
            "description": "Answer the question a helper of yours is asking (wait and read_branch show its fields and options), or skip it. Approvals are the human's; this answers questions only.",
            "inputSchema": {"type": "object", "properties": {
                "branch": branch.clone(),
                "answers": {"type": "object", "description": "Field key → value: an option's value (or a list, for fields that take several), text, a number or true/false."},
                "text": {"type": "string", "description": "The answer, for a question with one field to fill."},
                "skip": {"type": "boolean", "description": "Let the helper carry on without an answer."}
            }, "required": ["branch"]}
        }),
        json!({
            "name": "interrupt",
            "description": "Stop a helper's current turn (it keeps its conversation; message it to go on). Also withdraws an approval it's waiting on.",
            "inputSchema": {"type": "object", "properties": {
                "branch": branch.clone()
            }, "required": ["branch"]}
        }),
        json!({
            "name": "fork_branch",
            "description": "Fork a helper's branch: a copy of its conversation so far continues with `prompt` as a new branch under it. Fork the same branch more than once to try alternatives side by side, then choose_branch the best. Returns the new branch id right away; use wait to collect it.",
            "inputSchema": {"type": "object", "properties": {
                "branch": branch.clone(),
                "prompt": {"type": "string"}
            }, "required": ["branch", "prompt"]}
        }),
        json!({
            "name": "choose_branch",
            "description": "Keep one branch and fold the others forked from the same branch (its alternatives), stopping any still working. Use it after fork_branch-ing one branch several times.",
            "inputSchema": {"type": "object", "properties": {
                "branch": branch.clone()
            }, "required": ["branch"]}
        }),
        json!({
            "name": "rename",
            "description": "Rename a branch, session or swarm, so the human can tell them apart at a glance.",
            "inputSchema": {"type": "object", "properties": {
                "branch": branch.clone(),
                "session": {"type": ["string", "integer"], "description": "A session id (or a branch id in it)."},
                "swarm": swarm.clone(),
                "name": {"type": "string"}
            }, "required": ["name"]}
        }),
        json!({
            "name": "move_session",
            "description": "Move a helper session of yours to another swarm (null: none) and/or group it under another worktree.",
            "inputSchema": {"type": "object", "properties": {
                "session": {"type": ["string", "integer"], "description": "A session id (or a branch id in it)."},
                "swarm": {"type": ["string", "integer", "null"], "description": "A swarm id or name, or null for no swarm."},
                "worktree": {"type": ["string", "integer"]}
            }, "required": ["session"]}
        }),
        json!({
            "name": "dry_run_loop",
            "description": "Walk a swarm's loop without running anything, to check it does what you meant before starting it. Steps finish as \"pass\" unless `outcomes` says otherwise; the reply lists each step taken and how it ended.",
            "inputSchema": {"type": "object", "properties": {
                "swarm": swarm.clone(),
                "outcomes": {"type": "array", "items": {"type": "object", "properties": {
                    "step": {"type": "string", "description": "A step id or title."},
                    "outcome": {"type": "string", "description": "pass, fail, or a named outcome."}
                }, "required": ["step", "outcome"]}, "description": "Outcomes in order; each is used once, the next time that step decides."}
            }, "required": ["swarm"]}
        }),
        json!({
            "name": "branch_self",
            "description": "Branch your own conversation: a copy of it so far continues with `prompt` as a new branch under yours on the overhead board (the human can see and steer it), and this call returns that branch's final answer. Use it to try an alternative or hand off a part that needs your context.",
            "inputSchema": {"type": "object", "properties": {
                "prompt": {"type": "string", "description": "What the new branch should do differently."}
            }, "required": ["prompt"]}
        }),
        json!({
            "name": "annotate",
            "description": "Read or change the labels (short tags shown as chips) and note (long-form text) on a branch, session or swarm. Pass only `branch`, `session` or `swarm` to read them. Use labels for state others should see at a glance (\"blocked\", \"needs review\"), and the note for what's worth remembering about the work.",
            "inputSchema": {"type": "object", "properties": {
                "branch": branch.clone(),
                "session": {"type": ["string", "integer"], "description": "A session id (or a branch id in it)."},
                "swarm": swarm.clone(),
                "add_labels": {"type": "array", "items": {"type": "string"}},
                "remove_labels": {"type": "array", "items": {"type": "string"}},
                "note": {"type": "string", "description": "Replaces the note; empty removes it."}
            }}
        }),
        json!({
            "name": "create_worktree",
            "description": "Create a git worktree (a new branch checked out in its own directory). Returns its id and branch; pass it to spawn_agent to work there.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string", "description": "Letters, digits, - and _."}
            }, "required": ["name"]}
        }),
        json!({
            "name": "create_swarm",
            "description": "Create a swarm (a group of sessions with a goal and a loop). It counts as yours for the other tools.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"},
                "goal": {"type": "string"}
            }, "required": ["name"]}
        }),
        json!({
            "name": "configure_loop",
            "description": format!("Change a swarm's loop. Pass only what to change. `template` starts from a built-in (ralph: repeat until done; best_of_n: parallel attempts, a judge picks; implement_review) or a saved loop (list_loop_templates). `steps` replaces the loop with your own graph of steps; the reply lists any problems that would stop it starting. Settings passed with either apply on top. A check command only runs once a human approved it (approve_check). Graph: {}", crate::loop_library::JSON_HELP),
            "inputSchema": {"type": "object", "properties": {
                "swarm": swarm.clone(),
                "goal": {"type": "string"},
                "template": {"type": "string", "description": "ralph, best_of_n, implement_review, or a saved loop's name."},
                "steps": {"type": "array", "items": {"type": "object"}, "description": "The whole loop as steps (see the tool description), e.g. [{\"id\": \"build\", \"kind\": \"agent\", \"prompt\": \"...\"}, {\"id\": \"test\", \"kind\": \"check\", \"command\": \"cargo test\", \"exits\": {\"fail\": \"build\"}}]."},
                "prompt": {"type": "string", "description": "Each iteration's prompt ({{goal}}, {{previous}} expand)."},
                "workers": {"type": "integer", "minimum": 1, "maximum": 8},
                "judge_prompt": {"type": "string"},
                "jev_pass_at": {"type": "number", "minimum": 0, "maximum": 1, "description": "With Jev judging: pass when p(achieved) is at least this (default 0.5)."},
                "judge_with": {"type": "string", "enum": ["agent", "jev"], "description": "Who judges: an agent session, or Jev (a fast decision model; needs a key in overhead's environment)."},
                "check": {"type": "string", "description": "A shell command that passes when the goal is met (empty: none)."},
                "carry": {"type": "string", "enum": ["fresh", "same_branch", "fork_previous"]},
                "max_iterations": {"type": "integer", "minimum": 1},
                "budget_usd": {"type": ["number", "null"], "description": "Spending cap for the run; null: none."},
                "max_minutes": {"type": ["integer", "null"], "description": "Time limit; null: none."},
                "stall_after": {"type": "integer"},
                "check_timeout_minutes": {"type": ["integer", "null"]},
                "model": {"type": ["string", "null"], "description": "Model alias for the loop's agents; null or default: the app setting."}
            }, "required": ["swarm"]}
        }),
        json!({
            "name": "list_loop_templates",
            "description": "List the loops a swarm can start from: built-ins, the human's saved loops and the repo's. With `name`, show that loop's steps as JSON (the format configure_loop's `steps` takes); with `swarm`, show that swarm's current loop the same way, to edit it.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"},
                "swarm": swarm.clone()
            }}
        }),
        json!({
            "name": "save_loop",
            "description": "Save a swarm's loop (its steps and settings, not its goal or check approvals) as a named loop, so new swarms can start from it (list_loop_templates, configure_loop template, the human's command palette). `to`: mine (the human's saved loops, every board; default) or repo (.overhead/loops/ in the repo, shared with it). Saving to the repo, or over a saved loop with the same name, waits for the human's approval.",
            "inputSchema": {"type": "object", "properties": {
                "swarm": swarm.clone(),
                "name": {"type": "string"},
                "description": {"type": "string", "description": "What the loop is for, shown when picking one."},
                "to": {"type": "string", "enum": ["mine", "repo"]}
            }, "required": ["swarm", "name"]}
        }),
        json!({
            "name": "loop",
            "description": "Start, pause, resume or stop a swarm's loop. Starting one with no budget or time limit waits for the human's approval.",
            "inputSchema": {"type": "object", "properties": {
                "swarm": swarm.clone(),
                "action": {"type": "string", "enum": ["start", "pause", "resume", "stop"]}
            }, "required": ["swarm", "action"]}
        }),
        json!({
            "name": "approve_check",
            "description": "Approve one of a swarm's check commands so its loop may run it (and run it now if the loop is waiting on it). Without `command`: the one the loop waits on, else the first not approved yet. Waits for the human's approval.",
            "inputSchema": {"type": "object", "properties": {
                "swarm": swarm.clone(),
                "command": {"type": "string", "description": "The exact command, as in the loop's check step."}
            }, "required": ["swarm"]}
        }),
        json!({
            "name": "merge_loop",
            "description": "Merge a finished loop's winning branch into the branch it started from. Waits for the human's approval.",
            "inputSchema": {"type": "object", "properties": {
                "swarm": swarm.clone()
            }, "required": ["swarm"]}
        }),
        json!({
            "name": "remove_worktree",
            "description": "Remove a worktree's directory (never forced: refused with uncommitted changes; its branch stays). Waits for the human's approval.",
            "inputSchema": {"type": "object", "properties": {
                "worktree": {"type": ["string", "integer"]}
            }, "required": ["worktree"]}
        }),
        json!({
            "name": "delete_session",
            "description": "Delete a session from the board (stops its agent). Only helpers you started, unless allowed everywhere. Waits for the human's approval.",
            "inputSchema": {"type": "object", "properties": {
                "session": {"type": ["string", "integer"], "description": "A session id (or any of its branch ids)."}
            }, "required": ["session"]}
        }),
    ]
}

/// Answer one inner MCP request (verdict server only). Returns the verdict
/// when it was a valid `submit_verdict` call.
#[cfg(test)]
pub fn handle(method: &str, params: Option<&Map<String, Value>>) -> (Reply, Option<Verdict>) {
    handle_judge(method, params, &[])
}

/// [`handle`] for a judge with named outcomes.
fn handle_judge(
    method: &str,
    params: Option<&Map<String, Value>>,
    outcomes: &[String],
) -> (Reply, Option<Verdict>) {
    let reply = match method {
        "initialize" => Reply::Result(json!({
            "protocolVersion": params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
        })),
        // Stateless MCP's handshake.
        "server/discover" => Reply::Result(json!({
            "supportedVersions": [STATELESS_VERSION, PROTOCOL_VERSION],
            "capabilities": { "tools": {} },
            "instructions": "overhead's loop tools. Judges: call submit_verdict once with your verdict.",
        })),
        "ping" => Reply::Result(json!({})),
        "tools/list" => Reply::Result(json!({ "tools": [verdict_tool(outcomes)] })),
        "tools/call" => {
            let name = params.and_then(|p| p.get("name")).and_then(Value::as_str);
            if name != Some(VERDICT_TOOL) {
                return (
                    Reply::Error(-32602, format!("Unknown tool: {}", name.unwrap_or(""))),
                    None,
                );
            }
            let args = params
                .and_then(|p| p.get("arguments"))
                .and_then(Value::as_object);
            return match parse_args(args, outcomes) {
                Ok(verdict) => {
                    let text = format!(
                        "Verdict recorded: {}{}. Nothing else is needed; you can stop here.",
                        match (&verdict.outcome, verdict.pass) {
                            (Some(name), _) => name.clone(),
                            (None, true) => "PASS".into(),
                            (None, false) => "FAIL".into(),
                        },
                        verdict
                            .winner
                            .map(|n| format!(", winner {n}"))
                            .unwrap_or_default(),
                    );
                    (Reply::Result(tool_text(&text, false)), Some(verdict))
                }
                // Bad arguments are a tool error the model can see and fix.
                Err(e) => (Reply::Result(tool_text(&e, true)), None),
            };
        }
        // Notifications (e.g. `notifications/initialized`) need no answer.
        m if m.starts_with("notifications/") => Reply::Result(Value::Null),
        m => Reply::Error(-32601, format!("Method not found: {m}")),
    };
    (reply, None)
}

pub fn tool_text(text: &str, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

fn verdict_tool(outcomes: &[String]) -> Value {
    let verdicts: Vec<&str> = ["pass", "fail"]
        .into_iter()
        .chain(outcomes.iter().map(String::as_str))
        .collect();
    let about = if outcomes.is_empty() {
        "pass only if the goal is fully achieved.".to_string()
    } else {
        "pass only if the goal is fully achieved; one of the other outcomes when it fits \
         better than fail."
            .to_string()
    };
    json!({
        "name": VERDICT_TOOL,
        // Claude Code otherwise defers MCP tools behind ToolSearch: the judge
        // sees only the name and either writes VERDICT lines or calls it
        // blind with made-up arguments (seen on Ollama: 1 of 3 calls valid
        // without this, 3 of 3 with it). The board tools stay deferred.
        "_meta": { "anthropic/alwaysLoad": true },
        "description": "Submit your verdict on the work you reviewed. Call this once, \
            after inspecting the work, instead of writing VERDICT/WINNER/FEEDBACK lines.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "verdict": {
                    "type": "string",
                    "enum": verdicts,
                    "description": about
                },
                "winner": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "With several candidates: the number of the best one."
                },
                "feedback": {
                    "type": "string",
                    "description": "Concrete guidance for the next attempt."
                }
            },
            "required": ["verdict", "feedback"]
        }
    })
}

fn parse_args(args: Option<&Map<String, Value>>, outcomes: &[String]) -> Result<Verdict, String> {
    let args = args.ok_or("Missing arguments.")?;
    let given = args.get("verdict").and_then(Value::as_str).unwrap_or("");
    let named = outcomes
        .iter()
        .find(|o| crate::loops::same_name(o, given))
        .cloned();
    let pass = match given.to_ascii_lowercase() {
        v if v == "pass" => true,
        v if v == "fail" => false,
        _ if named.is_some() => false,
        _ if outcomes.is_empty() => return Err("`verdict` must be \"pass\" or \"fail\".".into()),
        _ => {
            return Err(format!(
                "`verdict` must be \"pass\", \"fail\" or one of: {}.",
                outcomes.join(", ")
            ));
        }
    };
    let winner = match args.get("winner") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .filter(|n| *n >= 1)
                .ok_or("`winner` must be a candidate number (1, 2, …).")?,
        ),
    };
    let feedback = args
        .get("feedback")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    Ok(Verdict {
        pass,
        winner,
        feedback,
        outcome: named,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_tools_are_listed_and_forwarded_only_when_offered() {
        let both = Offer {
            verdict: true,
            board: true,
            outcomes: Vec::new(),
        };
        let Outcome::Reply(Reply::Result(list)) = handle_with("tools/list", None, &both) else {
            panic!()
        };
        let names: Vec<_> = list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert!(names.contains(&"submit_verdict".to_string()));
        for t in BOARD_TOOLS {
            assert!(names.contains(&t.to_string()), "{t}");
        }
        let board_only = Offer {
            verdict: false,
            board: true,
            outcomes: Vec::new(),
        };
        let Outcome::Reply(Reply::Result(list)) = handle_with("tools/list", None, &board_only)
        else {
            panic!()
        };
        assert_eq!(list["tools"].as_array().unwrap().len(), BOARD_TOOLS.len());

        let call = obj(json!({"name": "spawn_agent", "arguments": {"prompt": "hi"}}));
        assert_eq!(
            handle_with("tools/call", Some(&call), &board_only),
            Outcome::Board("spawn_agent".into(), json!({"prompt": "hi"}))
        );
        // Not offered: an unknown tool.
        let judge = Offer {
            verdict: true,
            board: false,
            outcomes: Vec::new(),
        };
        assert!(matches!(
            handle_with("tools/call", Some(&call), &judge),
            Outcome::Reply(Reply::Error(..))
        ));
        let verdict = obj(
            json!({"name": "submit_verdict", "arguments": {"verdict": "pass", "feedback": "ok"}}),
        );
        assert!(matches!(
            handle_with("tools/call", Some(&verdict), &board_only),
            Outcome::Reply(Reply::Error(..))
        ));
        assert!(matches!(
            handle_with("tools/call", Some(&verdict), &judge),
            Outcome::Verdict(..)
        ));
    }

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn handshake_and_listing() {
        let (r, v) = handle(
            "initialize",
            Some(&obj(json!({"protocolVersion": "2025-03-26"}))),
        );
        let Reply::Result(r) = r else { panic!() };
        assert_eq!(r["protocolVersion"], "2025-03-26");
        assert!(r["capabilities"]["tools"].is_object());
        assert!(v.is_none());

        assert_eq!(
            handle("notifications/initialized", None).0,
            Reply::Result(Value::Null)
        );
        let (Reply::Result(d), _) = handle("server/discover", None) else {
            panic!()
        };
        assert!(
            d["supportedVersions"]
                .as_array()
                .unwrap()
                .contains(&json!(STATELESS_VERSION))
        );
        let (Reply::Result(list), _) = handle("tools/list", None) else {
            panic!()
        };
        assert_eq!(list["tools"][0]["name"], VERDICT_TOOL);
        assert!(matches!(
            handle("resources/list", None).0,
            Reply::Error(-32601, _)
        ));
    }

    #[test]
    fn a_call_records_the_verdict() {
        let params = obj(json!({
            "name": VERDICT_TOOL,
            "arguments": {"verdict": "PASS", "winner": 2, "feedback": " ship it "}
        }));
        let (Reply::Result(r), v) = handle("tools/call", Some(&params)) else {
            panic!()
        };
        assert_eq!(r["isError"], false);
        assert_eq!(
            v,
            Some(Verdict {
                pass: true,
                winner: Some(2),
                feedback: "ship it".into(),
                outcome: None,
            })
        );
    }

    #[test]
    fn a_judge_with_named_outcomes_can_give_one() {
        let judge = Offer {
            verdict: true,
            board: false,
            outcomes: vec!["needs tests".into()],
        };
        let Outcome::Reply(Reply::Result(list)) = handle_with("tools/list", None, &judge) else {
            panic!()
        };
        assert_eq!(
            list["tools"][0]["inputSchema"]["properties"]["verdict"]["enum"],
            json!(["pass", "fail", "needs tests"])
        );
        // Loaded up front, not hidden behind Claude Code's tool search.
        assert_eq!(list["tools"][0]["_meta"]["anthropic/alwaysLoad"], true);
        let call = |verdict: &str| {
            obj(json!({"name": VERDICT_TOOL, "arguments": {"verdict": verdict, "feedback": "f"}}))
        };
        let Outcome::Verdict(_, v) = handle_with("tools/call", Some(&call("Needs_Tests")), &judge)
        else {
            panic!()
        };
        assert_eq!((v.pass, v.outcome.as_deref()), (false, Some("needs tests")));
        let Outcome::Reply(Reply::Result(r)) =
            handle_with("tools/call", Some(&call("maybe")), &judge)
        else {
            panic!()
        };
        assert_eq!(r["isError"], true);
        assert!(
            r["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("needs tests")
        );
    }

    #[test]
    fn bad_calls_are_tool_errors_and_record_nothing() {
        let params = obj(json!({"name": VERDICT_TOOL, "arguments": {"verdict": "maybe"}}));
        let (Reply::Result(r), v) = handle("tools/call", Some(&params)) else {
            panic!()
        };
        assert_eq!(r["isError"], true);
        assert!(v.is_none());

        let params =
            obj(json!({"name": VERDICT_TOOL, "arguments": {"verdict": "fail", "winner": 0}}));
        assert!(handle("tools/call", Some(&params)).1.is_none());

        let params = obj(json!({"name": "rm_rf", "arguments": {}}));
        assert!(matches!(
            handle("tools/call", Some(&params)).0,
            Reply::Error(-32602, _)
        ));
    }
}
