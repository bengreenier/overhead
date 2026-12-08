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

/// Board size for stress tests, from `OVERHEAD_STRESS` (with `--demo`), e.g.
/// `swarms=8,worktrees=2,sessions=3,branches=3,turns=4,live=0.1`: that many
/// swarms, each with that many worktrees, each with that many agent
/// sessions; each session a trunk plus `branches - 1` forks, every branch
/// with `turns` turns; `live` is the fraction of branches that keep
/// streaming output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StressSpec {
    pub swarms: usize,
    pub worktrees: usize,
    pub sessions: usize,
    pub branches: usize,
    pub turns: usize,
    pub live: f32,
}

impl StressSpec {
    pub fn parse(spec: &str) -> Self {
        let mut s = StressSpec {
            swarms: 4,
            worktrees: 2,
            sessions: 2,
            branches: 3,
            turns: 3,
            live: 0.0,
        };
        for part in spec.split(',') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let n = v.trim().parse::<f32>().unwrap_or(0.);
            match k.trim() {
                "swarms" => s.swarms = n as usize,
                "worktrees" => s.worktrees = n.max(1.) as usize,
                "sessions" => s.sessions = n.max(1.) as usize,
                "branches" => s.branches = n.max(1.) as usize,
                "turns" => s.turns = n as usize,
                "live" => s.live = n.clamp(0., 1.),
                _ => {}
            }
        }
        s
    }
}

/// One stress turn on a branch: a user message, a tool call with output,
/// and a reply.
fn stress_turn(board: &mut Board, t: &Target, i: usize) {
    if i > 0 {
        board.send(t, &format!("Turn {i}: keep going."));
    }
    board.apply(AgentUpdate::ToolCall {
        target: t.clone(),
        id: format!("tool-{}-{}-{i}", t.session.0, t.node),
        title: Some(format!("cargo test case_{i}")),
        status: Some(ToolStatus::Done),
        detail: crate::tool_detail::ToolDetail::from_content(&serde_json::json!([{
            "type": "content",
            "content": {"type": "text", "text": "running 4 tests\ntest a ... ok\ntest b ... ok\ntest result: ok. 4 passed"}
        }])),
    });
    board.apply(AgentUpdate::Chunk {
        target: t.clone(),
        kind: Message,
        id: Some(format!("m-{}-{}-{i}", t.session.0, t.node)),
        text: format!(
            "Turn {i} done: **4 passed**. Next I'll look at case {}.",
            i + 1
        ),
    });
}

/// A synthetic board for stress tests; returns it with the branches that
/// should keep streaming.
pub fn stress_board(spec: StressSpec) -> (Board, Vec<Target>) {
    let mut board = Board::default();
    let mut all = Vec::new();
    for s in 0..spec.swarms {
        let swarm = board.create_swarm(format!("swarm-{s}"));
        for w in 0..spec.worktrees {
            let worktree = board.add_worktree(
                format!("~/src/repo/.worktrees/s{s}-w{w}"),
                format!("s{s}/w{w}"),
            );
            for k in 0..spec.sessions {
                let placement = Placement {
                    swarm: Some(swarm),
                    worktree: Some(worktree),
                };
                let trunk = board.create_agent_session(
                    placement,
                    &format!("Session {k} of s{s}/w{w}: make the tests pass"),
                    "mock",
                );
                for i in 0..spec.turns {
                    stress_turn(&mut board, &trunk, i);
                }
                all.push(trunk.clone());
                for b in 1..spec.branches {
                    if let Some(fork) = board.fork_with_prompt(&trunk, &format!("Alternative {b}"))
                    {
                        for i in 0..spec.turns {
                            stress_turn(&mut board, &fork, i + 1);
                        }
                        all.push(fork);
                    }
                }
            }
        }
    }
    // Settle every branch, then pick an evenly spread `live` fraction.
    let every = if spec.live > 0. {
        (1. / spec.live).round().max(1.) as usize
    } else {
        usize::MAX
    };
    let mut live = Vec::new();
    for (i, t) in all.iter().enumerate() {
        let status = if spec.live > 0. && i % every == 0 {
            live.push(t.clone());
            Status::Running
        } else if i % 7 == 3 {
            Status::Waiting
        } else {
            Status::Done
        };
        board.apply(AgentUpdate::SetStatus {
            target: t.clone(),
            status,
        });
    }
    (board, live)
}

/// The demo board plus a backend primed to keep its live branches streaming.
pub fn seed() -> (Board, MockBackend) {
    // Stress tests: a synthetic board of any size, its live branches
    // streaming for as long as the test runs.
    if let Ok(spec) = std::env::var("OVERHEAD_STRESS") {
        let (board, live) = stress_board(StressSpec::parse(&spec));
        let mut backend = MockBackend::default();
        for t in live {
            let entries: Vec<Entry> = (0..400)
                .map(|i| {
                    if i % 5 == 0 {
                        e(Tool, &format!("cargo test case_{i}"))
                    } else {
                        e(Message, &format!("Working through case {i}: checking the edge where the token expires mid-request."))
                    }
                })
                .collect();
            backend.script(t, entries, Status::Done);
        }
        return (board, backend);
    }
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

/// A custom loop for the demo: measure, check the number, and either
/// review it or optimize and check again (two branches after the check);
/// an approved result asks you, then merges.
pub(crate) fn perf_plan() -> crate::loops::LoopPlan {
    use crate::loops::{LoopChange as C, LoopPlan, NewStep, Next, Outcome, StepChange as S};
    let mut plan = LoopPlan::default();
    let measure = plan.steps[0].id;
    let step = |plan: &LoopPlan, i: usize| plan.steps[i].id;
    plan.apply(&C::Step(measure, S::Title("Measure".into())));
    plan.apply(&C::Step(measure, S::Decides(false)));
    plan.apply(&C::AddStep {
        after: measure,
        kind: NewStep::Check,
    });
    let check = step(&plan, 1);
    plan.apply(&C::Step(
        check,
        S::Command("scripts/startup-ms.sh --under 300".into()),
    ));
    plan.apply(&C::AddStep {
        after: check,
        kind: NewStep::Judge,
    });
    let review = step(&plan, 2);
    plan.apply(&C::Step(review, S::Title("Review".into())));
    plan.apply(&C::AddStep {
        after: review,
        kind: NewStep::Agent,
    });
    let optimize = step(&plan, 3);
    plan.apply(&C::Step(optimize, S::Title("Optimize".into())));
    plan.apply(&C::Step(
        optimize,
        S::Prompt(
            "Startup is still too slow. Fix the biggest remaining cost.\n\n\
             The check printed:\n{{check.output}}\n\n\
             The last review said: {{review.feedback}}"
                .into(),
        ),
    ));
    plan.apply(&C::Step(review, S::Exit(Outcome::Pass, Next::Finish)));
    // A three-way review: approved, changes requested (back to Measure, a
    // new round), or "flaky numbers": run the check once more, then start
    // over.
    let flaky = Outcome::Named("flaky numbers".into());
    plan.apply(&C::Step(review, S::Options(vec!["flaky numbers".into()])));
    plan.apply(&C::Step(review, S::Exit(flaky.clone(), Next::Step(check))));
    plan.apply(&C::Step(review, S::Max(flaky.clone(), Some(1))));
    plan.apply(&C::Step(review, S::Then(flaky, Next::Step(measure))));
    // A capped retry: a failing check gets 3 optimize passes per round,
    // then the run stops.
    plan.apply(&C::Step(
        check,
        S::Exit(Outcome::Fail, Next::Step(optimize)),
    ));
    plan.apply(&C::Step(check, S::Max(Outcome::Fail, Some(3))));
    plan.apply(&C::Step(
        optimize,
        S::Exit(Outcome::Pass, Next::Step(check)),
    ));
    // An approved result waits for you, then merges. Reviews get a stronger
    // model than the agents doing the work.
    plan.apply(&C::InsertStep {
        from: review,
        outcome: Outcome::Pass,
        kind: NewStep::Human,
    });
    let ship = step(&plan, 3);
    plan.apply(&C::Step(ship, S::Title("Ship it?".into())));
    plan.apply(&C::Step(
        ship,
        S::Prompt("The check passed:\n{{check.output}}\n\nMerge it?".into()),
    ));
    plan.apply(&C::InsertStep {
        from: ship,
        outcome: Outcome::Pass,
        kind: NewStep::Merge,
    });
    plan.apply(&C::Step(review, S::Model(Some("opus".into()))));
    plan
}

pub fn board() -> Board {
    let swarms = vec![
        Swarm {
            id: SwarmId(1),
            name: "auth-rewrite".into(),
            goal: "Replace session cookies with short-lived tokens".into(),
            plan: Default::default(),
            run: None,
            loop_notes: Vec::new(),
        },
        Swarm {
            id: SwarmId(2),
            name: "perf-sweep".into(),
            goal: "Cut cold start below 300ms".into(),
            plan: perf_plan(),
            run: None,
            loop_notes: Vec::new(),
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
        pinned: false,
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
        pinned: false,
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
        pinned: false,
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
        pinned: false,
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
        pinned: false,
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
        pinned: false,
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

    let mut board = Board::new(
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
    );
    // Labels and a note, as a dev would leave them.
    {
        use crate::model::Subject;
        board.add_labels(Subject::Session(SessionId(1)), "needs review, auth");
        board.set_note(
            Subject::Session(SessionId(1)),
            "Refresh must be single-flight: two tabs refreshing at once \
             invalidated each other's tokens in staging.\n\nAsk the API team \
             whether rotation can be made idempotent before we ship.",
        );
        board.add_labels(Subject::Swarm(SwarmId(1)), "ship by Q3");
    }
    // The token-refresh agent started the reviewer with the board tools
    // (a lineage arc on the canvas).
    if let Some(SessionBody::Agent(agent)) = board.session(SessionId(1)).map(|s| &s.body) {
        let by = Target {
            session: SessionId(1),
            node: agent.root.id,
        };
        if let Some(reviewer) = board.active_target(SessionId(3)) {
            board.record_spawn(&by, &reviewer, false);
        }
    }
    // What each branch has cost so far, and how full its context is, as an
    // agent reports them: the cards' meta lines and the top bar's total
    // show what a real board looks like. (Made-up figures, steady from run
    // to run so screenshots match.)
    for session in &mut board.sessions {
        if let SessionBody::Agent(agent) = &mut session.body {
            spend(&mut agent.root);
        }
    }
    board
}

/// Demo usage on `node` and its forks, from the length of each label.
fn spend(node: &mut crate::model::ReasoningNode) {
    let n = node.label.len() as u64;
    node.usage = Some(crate::model::Usage {
        context_used: 24_000 + (n * 3_100) % 90_000,
        context_size: 200_000,
        cost_usd: Some(0.06 + (n % 9) as f64 * 0.07),
        reported_cost: None,
    });
    for fork in &mut node.forks {
        spend(fork);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_custom_loop_is_valid_and_branches() {
        let plan = perf_plan();
        assert_eq!(plan.template, crate::loops::LoopTemplate::Custom);
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let titles: Vec<&str> = plan.steps.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Measure", "Check", "Review", "Ship it?", "Merge", "Optimize"
            ]
        );
        let review = &plan.steps[2];
        assert_eq!(review.outcomes().len(), 3, "a three-way review");
        let flaky = review
            .exit(&crate::loops::Outcome::Named("flaky numbers".into()))
            .unwrap();
        assert_eq!(flaky.max, Some(1));
        let check = plan.steps[1].exit(&crate::loops::Outcome::Fail).unwrap();
        assert_eq!(check.max, Some(3));
        assert_eq!(check.fallback(), Some(crate::loops::Next::Finish));
    }

    #[test]
    fn seed_scripts_point_at_real_branches() {
        let (board, _) = seed();
        for (session, path) in [(1, &[0][..]), (1, &[1]), (2, &[0, 0]), (4, &[])] {
            assert!(board.target_at(SessionId(session), path).is_some());
        }
    }
}

#[cfg(test)]
mod stress_tests {
    use super::*;

    #[test]
    fn stress_boards_have_the_asked_for_shape() {
        let spec =
            StressSpec::parse("swarms=3,worktrees=2,sessions=2,branches=3,turns=2,live=0.25");
        assert_eq!(
            spec,
            StressSpec {
                swarms: 3,
                worktrees: 2,
                sessions: 2,
                branches: 3,
                turns: 2,
                live: 0.25
            }
        );
        let (board, live) = stress_board(spec);
        assert_eq!(board.swarms.len(), 3);
        assert_eq!(board.worktrees.len(), 6);
        assert_eq!(board.sessions.len(), 12);
        // 12 sessions × 3 branches, a quarter streaming.
        assert_eq!(live.len(), 9);
        let (_, none) = stress_board(StressSpec::parse("swarms=1,live=0"));
        assert!(none.is_empty(), "live=0 streams nothing");
    }
}

/// The demo's terminals: canned output under a generic prompt, then
/// anything typed is answered, not run. Runs as `overhead demo-shell`
/// inside the terminal's PTY (which echoes and edits the line), so the
/// demo never starts your shell or shows your user@host.
pub fn demo_shell(name: &str, dir: &str) -> ! {
    use std::io::{BufRead, Write};
    let prompt = format!("\x1b[32mdemo@overhead\x1b[0m \x1b[34m{dir}\x1b[0m % ");
    let mut out = std::io::stdout();
    let pause = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
    // What it's "running", as a shell's title would say.
    if name == "bench" {
        let _ = write!(out, "\x1b]0;cargo bench\x07");
    }
    let lines: &[&str] = if name == "bench" {
        &[
            "cargo bench --bench startup",
            "   \x1b[32mCompiling\x1b[0m overhead v0.1.0",
            "    \x1b[32mFinished\x1b[0m `bench` profile [optimized] in 41.2s",
            "     \x1b[32mRunning\x1b[0m benches/startup.rs",
            "cold start              time:   [418.2 ms \x1b[1m420.6 ms\x1b[0m 423.1 ms]",
            "                        change: [\x1b[32m-43.9% -43.2% -42.4%\x1b[0m] (p = 0.00 < 0.05)",
            "                        Performance has \x1b[32mimproved\x1b[0m.",
        ]
    } else {
        &[]
    };
    if let Some((command, rest)) = lines.split_first() {
        let _ = write!(out, "{prompt}");
        let _ = out.flush();
        pause(400);
        let _ = writeln!(out, "{command}");
        for line in rest {
            pause(150);
            let _ = writeln!(out, "{line}");
        }
    }
    // Under 80 columns: longer, its last word wrapped to a line of its own.
    let _ = writeln!(
        out,
        "\x1b[2mDemo: nothing you type here runs. Open a repository for a real shell.\x1b[0m"
    );
    let stdin = std::io::stdin();
    loop {
        let _ = write!(out, "{prompt}");
        let _ = out.flush();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => std::process::exit(0),
            Ok(_) => {}
        }
        let command = line.trim();
        match command {
            "" => {}
            "exit" | "logout" => std::process::exit(0),
            _ => {
                let word = command.split_whitespace().next().unwrap_or(command);
                let _ = writeln!(out, "{word}: not run (this is the demo)");
            }
        }
    }
}
