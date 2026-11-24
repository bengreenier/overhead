//! The app's own MCP server, offered to judge sessions over ACP
//! (MCP-over-ACP: the agent sends `mcp/message` requests back to us, so
//! there's no process or port). It has one tool, `submit_verdict`, which
//! gives a judge a structured way to answer instead of `VERDICT:` lines.
//!
//! Pure: [`handle`] turns one inner MCP request into its result and, for a
//! successful tool call, the verdict to record. `acp.rs` does the transport.

use serde_json::{Map, Value, json};

use crate::loops::Verdict;

/// The server's name as the agent sees it (`mcp__overhead__submit_verdict`).
pub const SERVER_NAME: &str = "overhead";
pub const VERDICT_TOOL: &str = "submit_verdict";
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

/// Answer one inner MCP request. Returns the verdict when it was a valid
/// `submit_verdict` call.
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

fn tool_text(text: &str, is_error: bool) -> Value {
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
