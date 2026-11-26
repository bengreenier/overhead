//! The app's own MCP server, offered to agent sessions over ACP
//! (MCP-over-ACP: the agent sends `mcp/message` requests back to us, so
//! there's no process or port).
//!
//! - Loop judges get `submit_verdict`, a structured way to answer instead of
//!   `VERDICT:` lines.
//! - With Settings → Agents → "Agent board tools" on, every session gets the
//!   board tools (`board`, `read_branch`, `spawn_agent`, `message`,
//!   `wait`): agents can look at and act on the board the way a person can.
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Offer {
    /// `submit_verdict` (loop judges).
    pub verdict: bool,
    /// The board tools.
    pub board: bool,
}

/// The board tools' names (answered by the workspace).
/// (`fork` of the caller itself waits for a "fork when the turn ends"
/// mechanism: forking a branch mid-turn would end it.)
pub const BOARD_TOOLS: [&str; 5] = ["board", "read_branch", "spawn_agent", "message", "wait"];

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
pub fn handle_with(method: &str, params: Option<&Map<String, Value>>, offer: Offer) -> Outcome {
    match method {
        "tools/list" => {
            let mut tools = Vec::new();
            if offer.verdict {
                tools.push(verdict_tool());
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
            match handle(method, params) {
                (reply, Some(verdict)) => Outcome::Verdict(reply, verdict),
                (reply, None) => Outcome::Reply(reply),
            }
        }
        _ => Outcome::Reply(handle(method, params).0),
    }
}

fn instructions(offer: Offer) -> String {
    let mut parts = Vec::new();
    if offer.verdict {
        parts.push("Judges: call submit_verdict once with your verdict.");
    }
    if offer.board {
        parts.push(
            "Board tools: see the overhead board (board, read_branch), start helper agents \
             (spawn_agent), steer them (message) and collect their results (wait). Helpers are real sessions the human can see and steer.",
        );
    }
    parts.join(" ")
}

/// The board tools' schemas.
fn board_tools() -> Vec<Value> {
    let branch = json!({"type": "string", "description": "A branch id like \"12:3\" (session:branch), from board or spawn_agent."});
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
            "description": "Start a new helper agent session (in your swarm and worktree) working on `prompt`. Returns its branch id right away; use wait to collect the result. The human sees and can steer it.",
            "inputSchema": {"type": "object", "properties": {
                "prompt": {"type": "string", "description": "The helper's task, self-contained."}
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
            "description": "Wait until branches stop working (or need input), then return each one's status and latest reply.",
            "inputSchema": {"type": "object", "properties": {
                "branches": {"type": "array", "items": branch},
                "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 1800, "description": "Default 300."}
            }, "required": ["branches"]}
        }),
    ]
}

/// Answer one inner MCP request (verdict server only). Returns the verdict
/// when it was a valid `submit_verdict` call.
pub fn handle(method: &str, params: Option<&Map<String, Value>>) -> (Reply, Option<Verdict>) {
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
        "tools/list" => Reply::Result(json!({ "tools": [verdict_tool()] })),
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
            return match parse_args(args) {
                Ok(verdict) => {
                    let text = format!(
                        "Verdict recorded: {}{}. Nothing else is needed; you can stop here.",
                        if verdict.pass { "PASS" } else { "FAIL" },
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

fn verdict_tool() -> Value {
    json!({
        "name": VERDICT_TOOL,
        "description": "Submit your verdict on the work you reviewed. Call this once, \
            after inspecting the work, instead of writing VERDICT/WINNER/FEEDBACK lines.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "verdict": {
                    "type": "string",
                    "enum": ["pass", "fail"],
                    "description": "pass only if the goal is fully achieved."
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

fn parse_args(args: Option<&Map<String, Value>>) -> Result<Verdict, String> {
    let args = args.ok_or("Missing arguments.")?;
    let pass = match args
        .get("verdict")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
    {
        Some(v) if v == "pass" => true,
        Some(v) if v == "fail" => false,
        _ => return Err("`verdict` must be \"pass\" or \"fail\".".into()),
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
        };
        let Outcome::Reply(Reply::Result(list)) = handle_with("tools/list", None, both) else {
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
        };
        let Outcome::Reply(Reply::Result(list)) = handle_with("tools/list", None, board_only)
        else {
            panic!()
        };
        assert_eq!(list["tools"].as_array().unwrap().len(), BOARD_TOOLS.len());

        let call = obj(json!({"name": "spawn_agent", "arguments": {"prompt": "hi"}}));
        assert_eq!(
            handle_with("tools/call", Some(&call), board_only),
            Outcome::Board("spawn_agent".into(), json!({"prompt": "hi"}))
        );
        // Not offered: an unknown tool.
        let judge = Offer {
            verdict: true,
            board: false,
        };
        assert!(matches!(
            handle_with("tools/call", Some(&call), judge),
            Outcome::Reply(Reply::Error(..))
        ));
        let verdict = obj(
            json!({"name": "submit_verdict", "arguments": {"verdict": "pass", "feedback": "ok"}}),
        );
        assert!(matches!(
            handle_with("tools/call", Some(&verdict), board_only),
            Outcome::Reply(Reply::Error(..))
        ));
        assert!(matches!(
            handle_with("tools/call", Some(&verdict), judge),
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
                feedback: "ship it".into()
            })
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
