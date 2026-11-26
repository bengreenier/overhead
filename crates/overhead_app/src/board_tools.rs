//! What the board tools do (agents acting on the board; see `app_tools.rs`
//! for the MCP side). Pure: the workspace calls these to answer a call,
//! then makes the change with its own handlers, the same ones the UI uses.

use std::collections::HashMap;

use crate::model::{Board, EntryKind, ReasoningNode, SessionBody, SessionId, Target};
use crate::settings::{AgentTools, Settings};

/// A branch id as agents see it: "session:branch".
pub fn branch_id(t: &Target) -> String {
    format!("{}:{}", t.session.0, t.node.0)
}

/// Parse a branch id ("12:3"); a bare session id means its active branch.
pub fn parse_branch(board: &Board, id: &str) -> Option<Target> {
    let id = id.trim();
    match id.split_once(':') {
        Some((s, n)) => {
            let target = Target {
                session: SessionId(s.trim().parse().ok()?),
                node: crate::model::NodeId(n.trim().parse().ok()?),
            };
            board.node(&target).map(|_| target)
        }
        None => board.active_target(SessionId(id.parse().ok()?)),
    }
}

/// Who started which helper sessions (via `spawn_agent`).
#[derive(Default, Debug)]
pub struct Lineage {
    /// Helper session → the branch that started it.
    pub spawned_by: HashMap<SessionId, Target>,
    /// Session → helpers it has started.
    pub spawns: HashMap<SessionId, usize>,
}

impl Lineage {
    /// How deep a session is: 0 for one a person started, 1 for its
    /// helpers, 2 for theirs…
    pub fn depth(&self, session: SessionId) -> usize {
        let mut depth = 0;
        let mut at = session;
        while let Some(parent) = self.spawned_by.get(&at) {
            depth += 1;
            at = parent.session;
            if depth > 64 {
                break;
            }
        }
        depth
    }

    pub fn record(&mut self, caller: &Target, helper: SessionId) {
        self.spawned_by.insert(helper, caller.clone());
        *self.spawns.entry(caller.session).or_default() += 1;
    }

    /// Did `caller`'s session start `session`?
    pub fn started(&self, caller: SessionId, session: SessionId) -> bool {
        self.spawned_by
            .get(&session)
            .is_some_and(|t| t.session == caller)
    }
}

/// May `caller` see `target` under `scope`?
pub fn can_see(board: &Board, caller: &Target, target: &Target, scope: AgentTools) -> bool {
    match scope {
        AgentTools::Off => false,
        AgentTools::Everywhere => true,
        AgentTools::ReadOnly | AgentTools::OwnSwarm => {
            let swarm = |s: SessionId| board.session(s).map(|s| s.swarm);
            swarm(caller.session).is_some() && swarm(caller.session) == swarm(target.session)
        }
    }
}

/// Agent sessions working right now (any branch running).
pub fn working_agents(board: &Board) -> usize {
    board
        .sessions
        .iter()
        .filter(|s| match &s.body {
            SessionBody::Agent(agent) => any_running(&agent.root),
            SessionBody::Terminal(_) => false,
        })
        .count()
}

fn any_running(node: &ReasoningNode) -> bool {
    node.status.is_live() || node.forks.iter().any(any_running)
}

/// May `caller` start another helper? The caps protect the machine (each
/// agent is a ~320 MB process), so they hold even with approvals off.
pub fn check_spawn(
    board: &Board,
    lineage: &Lineage,
    caller: &Target,
    settings: &Settings,
) -> Result<(), String> {
    if !matches!(
        settings.agent_tools,
        AgentTools::OwnSwarm | AgentTools::Everywhere
    ) {
        return Err("Starting helpers is off (Settings → Agents → Agent board tools).".into());
    }
    let started = lineage.spawns.get(&caller.session).copied().unwrap_or(0);
    if started >= settings.agent_max_spawns {
        return Err(format!(
            "You've started {started} helpers, the limit per agent. Wait for them, or work on it yourself."
        ));
    }
    let depth = lineage.depth(caller.session) + 1;
    if depth > settings.agent_max_depth {
        return Err(format!(
            "Helpers can nest {} deep; a helper of yours would be {depth}. Do this part yourself.",
            settings.agent_max_depth
        ));
    }
    let working = working_agents(board);
    if working >= settings.agent_max_live {
        return Err(format!(
            "{working} agents are already working (the limit is {}). Wait for some to finish.",
            settings.agent_max_live
        ));
    }
    Ok(())
}

/// The board as text for `board`: swarms, sessions and their branches with
/// status and latest line; the caller's own session marked.
pub fn summary(board: &Board, caller: &Target, scope: AgentTools) -> String {
    let mut out = String::new();
    let caller_swarm = board.session(caller.session).map(|s| s.swarm);
    let mut swarms: Vec<(Option<crate::model::SwarmId>, String, String)> = board
        .swarms
        .iter()
        .map(|s| (Some(s.id), s.name.clone(), s.goal.clone()))
        .collect();
    swarms.push((None, "No swarm".into(), String::new()));
    for (id, name, goal) in swarms {
        if scope != AgentTools::Everywhere && caller_swarm != Some(id) {
            continue;
        }
        let sessions: Vec<_> = board.sessions.iter().filter(|s| s.swarm == id).collect();
        if sessions.is_empty() {
            continue;
        }
        out.push_str(&format!("swarm \"{name}\""));
        if !goal.is_empty() {
            out.push_str(&format!(" — goal: {goal}"));
        }
        out.push('\n');
        for session in sessions {
            let you = if session.id == caller.session {
                " (you)"
            } else {
                ""
            };
            out.push_str(&format!(
                "  session {} \"{}\"{you}\n",
                session.id.0, session.title
            ));
            if let SessionBody::Agent(agent) = &session.body {
                agent.root.walk(&mut Vec::new(), &mut |_, node| {
                    if node.collapsed {
                        return;
                    }
                    let t = Target {
                        session: session.id,
                        node: node.id,
                    };
                    let you = if t == *caller { " (you)" } else { "" };
                    out.push_str(&format!(
                        "    branch {} \"{}\" {}{you}: {}\n",
                        branch_id(&t),
                        node.label,
                        status_word(node),
                        clip(&last_text(node), 100)
                    ));
                });
            }
        }
    }
    if out.is_empty() {
        out.push_str("Nothing on the board you can see.");
    }
    out
}

fn status_word(node: &ReasoningNode) -> &'static str {
    if node.needs_input() {
        "needs input"
    } else {
        node.status.label()
    }
}

/// A branch's recent conversation, newest last, within `max_chars`.
pub fn read_branch(board: &Board, target: &Target, max_chars: usize) -> Option<String> {
    let node = board.node(target)?;
    let mut lines: Vec<String> = node
        .entries
        .iter()
        .map(|e| {
            let who = match e.kind {
                EntryKind::User => "user",
                EntryKind::Message => "agent",
                EntryKind::Thought => "thinking",
                EntryKind::Tool => "tool",
                EntryKind::Notice => "notice",
            };
            format!("[{who}] {}", e.text.trim())
        })
        .collect();
    // Keep the newest that fit.
    let mut total = 0;
    let mut keep = 0;
    for line in lines.iter().rev() {
        if total + line.len() > max_chars && keep > 0 {
            break;
        }
        total += line.len() + 1;
        keep += 1;
    }
    let skipped = lines.len() - keep;
    let mut out = lines.split_off(skipped).join("\n");
    if skipped > 0 {
        out = format!("[{skipped} earlier entries not shown]\n{out}");
    }
    Some(format!(
        "branch {} \"{}\" — {}\n{}",
        branch_id(target),
        node.label,
        status_word(node),
        clip(&out, max_chars + 200)
    ))
}

/// Has every branch stopped working (or turned to the human)?
pub fn settled(board: &Board, targets: &[Target]) -> bool {
    targets.iter().all(|t| {
        board
            .node(t)
            .is_none_or(|n| !n.status.is_live() && n.background.is_empty())
    })
}

/// `wait`'s answer: each branch's status and latest reply.
pub fn wait_report(board: &Board, targets: &[Target], timed_out: bool) -> String {
    let mut out = String::new();
    if timed_out {
        out.push_str("Timed out; some branches are still working.\n");
    }
    for t in targets {
        match board.node(t) {
            Some(node) => out.push_str(&format!(
                "branch {} \"{}\" — {}\n  latest reply: {}\n",
                branch_id(t),
                node.label,
                status_word(node),
                clip(&last_reply(node), 1500)
            )),
            None => out.push_str(&format!("branch {} — gone\n", branch_id(t))),
        }
    }
    out
}

/// The latest agent message (else any latest text).
fn last_reply(node: &ReasoningNode) -> String {
    node.entries
        .iter()
        .rev()
        .find(|e| e.kind == EntryKind::Message && !e.text.trim().is_empty())
        .map(|e| e.text.trim().to_string())
        .unwrap_or_else(|| last_text(node))
}

fn last_text(node: &ReasoningNode) -> String {
    node.entries
        .iter()
        .rev()
        .find(|e| !e.text.trim().is_empty())
        .map(|e| e.text.trim().replace('\n', " "))
        .unwrap_or_default()
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{cut}…")
    }
}

/// Seconds `wait` may block (default 300, at most 1800).
pub fn wait_timeout(args: &serde_json::Value) -> u64 {
    args.get("timeout_seconds")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(300)
        .clamp(1, 1800)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentUpdate, Placement, Status};

    fn settings() -> Settings {
        Settings::default()
    }

    #[test]
    fn branch_ids_round_trip_and_bare_sessions_mean_their_active_branch() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        assert_eq!(parse_branch(&board, &branch_id(&t)), Some(t.clone()));
        assert_eq!(
            parse_branch(&board, &t.session.0.to_string()),
            Some(t.clone())
        );
        assert_eq!(parse_branch(&board, "999:1"), None);
        assert_eq!(parse_branch(&board, "nonsense"), None);
    }

    #[test]
    fn spawning_respects_scope_and_every_cap() {
        let mut board = Board::default();
        let caller = board.create_agent_session(Placement::default(), "lead", "m");
        let mut lineage = Lineage::default();
        let mut s = settings();
        assert!(check_spawn(&board, &lineage, &caller, &s).is_ok());

        s.agent_tools = AgentTools::ReadOnly;
        assert!(
            check_spawn(&board, &lineage, &caller, &s).is_err(),
            "read-only"
        );
        s.agent_tools = AgentTools::OwnSwarm;

        // Per-agent cap.
        for _ in 0..s.agent_max_spawns {
            let h = board.create_agent_session(Placement::default(), "helper", "m");
            board.apply(AgentUpdate::SetStatus {
                target: h.clone(),
                status: Status::Done,
            });
            lineage.record(&caller, h.session);
        }
        let err = check_spawn(&board, &lineage, &caller, &s).unwrap_err();
        assert!(err.contains("limit per agent"), "{err}");

        // Depth: a helper's helper's helper is too deep at the default 2.
        let mut lineage = Lineage::default();
        let a = board.create_agent_session(Placement::default(), "a", "m");
        let b = board.create_agent_session(Placement::default(), "b", "m");
        lineage.record(&caller, a.session);
        lineage.record(&a, b.session);
        assert_eq!(lineage.depth(b.session), 2);
        assert!(
            check_spawn(&board, &lineage, &a, &s).is_ok(),
            "a's helper is depth 2"
        );
        let err = check_spawn(&board, &lineage, &b, &s).unwrap_err();
        assert!(err.contains("deep"), "{err}");

        // Machine cap: working agents.
        s.agent_max_live = 2;
        let err = check_spawn(&board, &Lineage::default(), &caller, &s).unwrap_err();
        assert!(err.contains("already working"), "{err}");
    }

    #[test]
    fn own_swarm_sees_only_its_swarm() {
        let mut board = Board::default();
        let s1 = board.create_swarm("one");
        let s2 = board.create_swarm("two");
        let a = board.create_agent_session(
            Placement {
                swarm: Some(s1),
                worktree: None,
            },
            "in one",
            "m",
        );
        let b = board.create_agent_session(
            Placement {
                swarm: Some(s2),
                worktree: None,
            },
            "in two",
            "m",
        );
        assert!(can_see(&board, &a, &a, AgentTools::OwnSwarm));
        assert!(!can_see(&board, &a, &b, AgentTools::OwnSwarm));
        assert!(can_see(&board, &a, &b, AgentTools::Everywhere));
        let text = summary(&board, &a, AgentTools::OwnSwarm);
        assert!(text.contains("\"one\"") && text.contains("(you)"), "{text}");
        assert!(!text.contains("\"two\""), "{text}");
        assert!(summary(&board, &a, AgentTools::Everywhere).contains("\"two\""));
    }

    #[test]
    fn wait_reports_when_helpers_settle() {
        let mut board = Board::default();
        let h = board.create_agent_session(Placement::default(), "helper", "m");
        board.apply(AgentUpdate::SetStatus {
            target: h.clone(),
            status: Status::Running,
        });
        assert!(!settled(&board, std::slice::from_ref(&h)));
        board.apply(AgentUpdate::Chunk {
            target: h.clone(),
            kind: EntryKind::Message,
            id: Some("m1".into()),
            text: "pong".into(),
        });
        board.apply(AgentUpdate::SetStatus {
            target: h.clone(),
            status: Status::Waiting,
        });
        assert!(settled(&board, std::slice::from_ref(&h)));
        let report = wait_report(&board, std::slice::from_ref(&h), false);
        assert!(report.contains("latest reply: pong"), "{report}");
        let read = read_branch(&board, &h, 4000).unwrap();
        assert!(
            read.contains("[user] helper") && read.contains("[agent] pong"),
            "{read}"
        );
    }
}
