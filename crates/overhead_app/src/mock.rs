//! Mock board and backend used until real agent / terminal backends exist.

use crate::backend::MockBackend;
use crate::model::*;

use EntryKind::{Message, Thought, Tool, User};

fn e(kind: EntryKind, text: &str) -> Entry {
    Entry::new(kind, text)
}

/// A tool call with what it produced (ACP `content` JSON).
fn tool(text: &str, content: serde_json::Value) -> Entry {
    let mut entry = Entry::new(Tool, text);
    entry.detail = crate::tool_detail::ToolDetail::from_content(&content);
    entry
}

fn at(board: &Board, session: u64, path: &[usize]) -> Target {
    board
        .target_at(SessionId(session), path)
        .expect("mock script points at a real branch")
}

/// A session with `turns` turns (message, tool call with output, reply).
fn long_session(board: &mut Board, turns: usize) {
    let t = board.create_agent_session(Placement::default(), "Long-running branch: turn 0", "mock");
    for i in 0..turns {
        if i > 0 {
            board.send(&t, &format!("Turn {i}: keep going on the parser."));
        }
        board.apply(AgentUpdate::ToolCall {
            target: t.clone(),
            id: format!("tool-{i}"),
            title: Some(format!("cargo test parser::case_{i}")),
            status: Some(ToolStatus::Done),
            detail: crate::tool_detail::ToolDetail::from_content(&serde_json::json!([{
                "type": "content",
                "content": {"type": "text", "text": "running 4 tests\ntest a ... ok\ntest b ... ok\ntest c ... ok\ntest d ... ok\ntest result: ok. 4 passed"}
            }])),
        });
        board.apply(AgentUpdate::Chunk {
            target: t.clone(),
            kind: Message,
            id: Some(format!("m{i}")),
            text: format!(
                "Turn {i} done: **4 passed**. Next I'll look at case {}.",
                i + 1
            ),
        });
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status: Status::Waiting,
        });
    }
}

/// The demo board plus a backend primed to keep its live branches streaming.
pub fn seed() -> (Board, MockBackend) {
    let mut board = board();
    // For measuring long branches: OVERHEAD_DEMO_TURNS=200 adds one.
    if let Some(turns) = std::env::var("OVERHEAD_DEMO_TURNS")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
    {
        long_session(&mut board, turns);
    }
    let board = board;
    let mut backend = MockBackend::default();

    backend.script(
        at(&board, 1, &[0]),
        [
            e(
                Thought,
                "Simple, but a sleeping laptop wakes with a dead token and the timer fires late.",
            ),
            e(Tool, "grep -r \"expires_at\" src/"),
            e(
                Message,
                "Viable as a baseline; needs a 401 retry fallback anyway.",
            ),
        ],
        Status::Done,
    );
    backend.script(
        at(&board, 1, &[1]),
        [
            e(
                Thought,
                "Concurrent requests stampede the refresh endpoint unless they share one in-flight future.",
            ),
            tool(
                "edit src/auth/client.rs (+38 −4)",
                serde_json::json!([{
                    "type": "diff",
                    "path": "src/auth/client.rs",
                    "oldText": "let token = self.token().await?;\nself.send(req, token).await",
                    "newText": "let token = self.refresh.shared().await?;\nself.send(req, token).await"
                }]),
            ),
            e(
                Message,
                "## Single-flight refresh\n\nOne **shared future** per token:\n\n- concurrent 401s wait on the same `refresh()`\n- handles *sleep/wake* for free\n\n```rust\nlet token = self.refresh.shared().await?;\n```\n\nSee [RFC 6749](https://datatracker.ietf.org/doc/html/rfc6749).",
            ),
        ],
        Status::Done,
    );
    backend.script(
        at(&board, 2, &[0, 0]),
        [
            e(Thought, "Keyset pagination on id; cheap and resumable."),
            e(Tool, "write migrations/0042_backfill.sql"),
        ],
        Status::Done,
    );
    backend.script(
        at(&board, 4, &[]),
        [
            e(
                Thought,
                "Font loading dominates: 310ms spent enumerating system fonts on the main thread.",
            ),
            e(Tool, "edit src/text.rs (+22 −9)"),
            e(
                Message,
                "Moved font enumeration off the main thread. Measured 420ms. Keep going?",
            ),
        ],
        Status::Waiting,
    );

    (board, backend)
}

pub fn board() -> Board {
    let swarms = vec![
        Swarm {
            id: SwarmId(1),
            name: "auth-rewrite".into(),
            goal: "Replace session cookies with short-lived tokens".into(),
            plan: Default::default(),
            run: None,
        },
        Swarm {
            id: SwarmId(2),
            name: "perf-sweep".into(),
            goal: "Cut cold start below 300ms".into(),
            plan: Default::default(),
            run: None,
        },
    ];
    let worktrees = vec![
        Worktree {
            id: WorktreeId(1),
            branch: "auth/tokens".into(),
            path: "~/src/overhead/.worktrees/auth-tokens".into(),
        },
        Worktree {
            id: WorktreeId(2),
            branch: "auth/migration".into(),
            path: "~/src/overhead/.worktrees/auth-migration".into(),
        },
        Worktree {
            id: WorktreeId(3),
            branch: "perf/startup".into(),
            path: "~/src/overhead/.worktrees/perf-startup".into(),
        },
        Worktree {
            id: WorktreeId(4),
            branch: "main".into(),
            path: "~/src/overhead".into(),
        },
    ];

    let forked_agent = Session {
        id: SessionId(1),
        title: "Design token refresh".into(),
        status: Status::Running,
        swarm: Some(SwarmId(1)),
        worktree: Some(WorktreeId(1)),
        body: SessionBody::Agent(AgentBody {
            model: "claude-opus-5-5".into(),
            root: ReasoningNode::new("trunk", Status::Done)
                .with_entries([
                    e(
                        User,
                        "Tokens expire every 15m. Design the refresh flow so in-flight requests never fail.",
                    ),
                    e(Thought, "Three viable shapes. Exploring them in parallel before committing."),
                    e(Tool, "read_file src/auth/session.rs (412 lines)"),
                ])
                .with_forks([
                    ReasoningNode::new("Proposal A · silent refresh", Status::Running)
                        .with_entries([e(Thought, "Refresh 60s before expiry on a timer.")]),
                    ReasoningNode::new("Proposal B · 401 interceptor", Status::Running)
                        .with_entries([e(Thought, "Retry once on 401 after refreshing.")]),
                    ReasoningNode::new("Proposal C · sliding sessions", Status::Waiting).with_entries([
                        e(Thought, "Server extends expiry on each request; no client refresh."),
                        e(Message, "Needs backend changes. Waiting on a human: is the API team in scope?"),
                    ]),
                ]),
        }),
    };

    let nested_fork_agent = Session {
        id: SessionId(2),
        title: "Migrate stored sessions".into(),
        status: Status::Running,
        swarm: Some(SwarmId(1)),
        worktree: Some(WorktreeId(2)),
        body: SessionBody::Agent(AgentBody {
            model: "claude-sonnet-5-5".into(),
            root: ReasoningNode::new("trunk", Status::Done)
                .with_entries([
                    e(User, "Write the migration for existing sessions."),
                    tool(
                        "run sqlx migrate info",
                        serde_json::json!([{
                            "type": "content",
                            "content": { "type": "text", "text": "```\n0041/applied  sessions\n0042/pending  backfill\n```" }
                        }]),
                    ),
                ])
                .with_forks([
                    ReasoningNode::new("Online backfill", Status::Done)
                        .with_entries([e(
                            Thought,
                            "Backfill in batches of 10k while dual-writing.",
                        )])
                        .with_forks([
                            ReasoningNode::new("Batch by id", Status::Running),
                            ReasoningNode::new("Batch by created_at", Status::Failed).with_entries(
                                [
                                    e(Thought, "Index on created_at is missing in prod."),
                                    e(Message, "Abandoned: would table-scan 40M rows."),
                                ],
                            ),
                        ]),
                    ReasoningNode::new("Force re-login", Status::Done).with_entries([e(
                        Message,
                        "Simplest, but logs out ~1.2M users. Kept as fallback.",
                    )]),
                ]),
        }),
    };

    let reviewer = Session {
        id: SessionId(3),
        title: "Review auth/tokens".into(),
        status: Status::Idle,
        swarm: Some(SwarmId(1)),
        worktree: Some(WorktreeId(1)),
        body: SessionBody::Agent(AgentBody {
            model: "claude-haiku-5-5".into(),
            root: ReasoningNode::new("trunk", Status::Idle).with_entries([
                e(
                    User,
                    "Review the diff when the design agent lands a proposal.",
                ),
                e(Message, "Standing by."),
            ]),
        }),
    };

    let perf_agent = Session {
        id: SessionId(4),
        title: "Profile cold start".into(),
        status: Status::Running,
        swarm: Some(SwarmId(2)),
        worktree: Some(WorktreeId(3)),
        body: SessionBody::Agent(AgentBody {
            model: "claude-opus-5-5".into(),
            root: ReasoningNode::new("trunk", Status::Running).with_entries([
                e(User, "Cold start is 740ms. Find the biggest wins."),
                e(Tool, "run cargo build --timings"),
            ]),
        }),
    };

    let perf_terminal = Session {
        id: SessionId(5),
        title: "bench".into(),
        status: Status::Running,
        swarm: Some(SwarmId(2)),
        worktree: Some(WorktreeId(3)),
        body: SessionBody::Terminal(TerminalBody {
            shell: "zsh".into(),
            cwd: "~/src/overhead/.worktrees/perf-startup".into(),
            cols: 100,
            rows: 20,
            exit: None,
        }),
    };

    let loose_terminal = Session {
        id: SessionId(6),
        title: "scratch".into(),
        status: Status::Idle,
        swarm: None,
        worktree: Some(WorktreeId(4)),
        body: SessionBody::Terminal(TerminalBody {
            shell: "zsh".into(),
            cwd: "~/src/overhead".into(),
            cols: 80,
            rows: 16,
            exit: None,
        }),
    };

    Board::new(
        swarms,
        worktrees,
        vec![
            forked_agent,
            nested_fork_agent,
            reviewer,
            perf_agent,
            perf_terminal,
            loose_terminal,
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_scripts_point_at_real_branches() {
        let (board, _) = seed();
        for (session, path) in [(1, &[0][..]), (1, &[1]), (2, &[0, 0]), (4, &[])] {
            assert!(board.target_at(SessionId(session), path).is_some());
        }
    }
}
