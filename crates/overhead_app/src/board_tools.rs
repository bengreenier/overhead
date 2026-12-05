//! What the board tools do (agents acting on the board; see `app_tools.rs`
//! for the MCP side). Pure: the workspace calls these to check and describe
//! a call, then makes the change with its own handlers, the same ones the
//! UI uses.
//!
//! Scope ("Agent board tools" setting): Own swarm means the caller's swarm
//! plus swarms its agent created; Everywhere is the whole board.
//! Who-made-what lives on the board (`Board::lineage`) and is saved with it.

use serde_json::Value;

use crate::loops::{Carry, LoopChange, LoopTemplate, RunState};
use crate::model::{
    Board, EntryKind, FieldKind, FormAnswer, FormField, QuestionForm, ReasoningNode, SessionBody,
    SessionId, SwarmId, Target, WorktreeId,
};
use crate::settings::{AgentMode, AgentTools, Settings};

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

/// A swarm argument: its id (number or "3") or exact name.
pub fn parse_swarm(board: &Board, arg: Option<&Value>) -> Result<SwarmId, String> {
    let found = match arg {
        Some(Value::Number(n)) => n.as_u64().and_then(|n| board.swarm(SwarmId(n))),
        Some(Value::String(s)) => {
            let s = s.trim();
            s.parse()
                .ok()
                .and_then(|n| board.swarm(SwarmId(n)))
                .or_else(|| board.swarms.iter().find(|w| w.name == s))
        }
        _ => return Err("`swarm` is required (an id or name from board).".into()),
    };
    found
        .map(|s| s.id)
        .ok_or_else(|| "No such swarm. Use board to list swarm ids.".into())
}

/// A worktree argument: its id, or its branch.
pub fn parse_worktree(board: &Board, arg: Option<&Value>) -> Result<WorktreeId, String> {
    let found = match arg {
        Some(Value::Number(n)) => n.as_u64().and_then(|n| board.worktree(WorktreeId(n))),
        Some(Value::String(s)) => {
            let s = s.trim();
            s.parse()
                .ok()
                .and_then(|n| board.worktree(WorktreeId(n)))
                .or_else(|| {
                    board
                        .worktrees
                        .iter()
                        .find(|w| w.branch == s || w.path == s)
                })
                // The name it was created with (`overhead/<name>`, `…/<name>`).
                .or_else(|| {
                    let last = |p: &str| p.rsplit('/').next().unwrap_or("").to_string();
                    let named: Vec<_> = board
                        .worktrees
                        .iter()
                        .filter(|w| last(&w.branch) == s || last(&w.path) == s)
                        .collect();
                    (named.len() == 1).then(|| named[0])
                })
        }
        _ => return Err("`worktree` is required (an id or branch from board).".into()),
    };
    found
        .map(|w| w.id)
        .ok_or_else(|| "No such worktree. Use board to list worktrees.".into())
}

/// Is `swarm` (`None`: no swarm) the caller's own under the scope?
pub fn owns_swarm(
    board: &Board,
    caller: &Target,
    swarm: Option<SwarmId>,
    scope: AgentTools,
) -> bool {
    match scope {
        AgentTools::Off => false,
        AgentTools::Everywhere => true,
        AgentTools::ReadOnly | AgentTools::OwnSwarm => {
            let Some(mine) = board.session(caller.session) else {
                return false;
            };
            mine.swarm == swarm || swarm.is_some_and(|s| board.created_swarm(caller.session, s))
        }
    }
}

/// May `caller` see `target` under `scope`?
pub fn can_see(board: &Board, caller: &Target, target: &Target, scope: AgentTools) -> bool {
    board
        .session(target.session)
        .is_some_and(|s| owns_swarm(board, caller, s.swarm, scope))
}

/// May the scope change things at all?
pub fn can_act(scope: AgentTools) -> Result<(), String> {
    match scope {
        AgentTools::OwnSwarm | AgentTools::Everywhere => Ok(()),
        AgentTools::ReadOnly => Err("Board tools are read-only (Settings → Board tools).".into()),
        AgentTools::Off => Err("Board tools are off (Settings → Board tools).".into()),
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

/// Room for `adding` more working agents? The caps protect the machine
/// (each agent is a ~320 MB process), so they hold even with approvals off.
pub fn check_live(board: &Board, settings: &Settings, adding: usize) -> Result<(), String> {
    let working = working_agents(board);
    if working + adding > settings.agent_max_live {
        return Err(format!(
            "{working} agents are already working (the limit is {}). Wait for some to finish.",
            settings.agent_max_live
        ));
    }
    Ok(())
}

/// May `caller` start another helper?
pub fn check_spawn(board: &Board, caller: &Target, settings: &Settings) -> Result<(), String> {
    can_act(settings.agent_tools)?;
    let started = board.helpers_of(caller.session);
    if started >= settings.agent_max_spawns {
        return Err(format!(
            "You have {started} helpers on the board, the limit per agent. Wait for them, or work on it yourself."
        ));
    }
    let depth = board.spawn_depth(caller) + 1;
    if depth > settings.agent_max_depth {
        return Err(format!(
            "Helpers can nest {} deep; a helper of yours would be {depth}. Do this part yourself.",
            settings.agent_max_depth
        ));
    }
    check_live(board, settings, 1)
}

/// Starting swarm `swarm`'s loop asks first (with approvals on) when it has
/// no spending or time limit.
pub fn loop_start_is_risky(board: &Board, swarm: SwarmId) -> bool {
    board
        .swarm(swarm)
        .is_some_and(|s| s.plan.guards.budget_usd.is_none() || s.plan.guards.max_minutes.is_none())
}

/// `configure_loop`'s arguments as loop changes (everything but `swarm`),
/// for a swarm whose loop is now `current`. `template` names a built-in or
/// saved loop (`library`); `steps` is a whole graph (`loop_library`'s JSON).
/// Replacing the whole loop comes first, so settings passed with it apply
/// on top.
pub fn loop_changes(
    args: &Value,
    library: &[crate::loop_library::Entry],
    current: &crate::loops::LoopPlan,
) -> Result<Vec<LoopChange>, String> {
    let Some(map) = args.as_object() else {
        return Err("Arguments must be an object.".into());
    };
    let text = |v: &Value, k: &str| {
        v.as_str()
            .map(String::from)
            .ok_or_else(|| format!("`{k}` must be a string."))
    };
    let count = |v: &Value, k: &str| {
        v.as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| format!("`{k}` must be a whole number."))
    };
    if map.contains_key("steps") && map.contains_key("template") {
        return Err("Pass `template` or `steps`, not both.".into());
    }
    let mut changes = Vec::new();
    for (k, v) in map {
        let change = match k.as_str() {
            "swarm" => continue,
            "goal" => LoopChange::Goal(text(v, k)?),
            "prompt" => LoopChange::Prompt(text(v, k)?),
            "judge_prompt" => LoopChange::JudgePrompt(text(v, k)?),
            "check" => LoopChange::Check(text(v, k)?),
            "template" => {
                let name = text(v, k)?;
                let Some(entry) = crate::loop_library::find(library, &name, None) else {
                    let known: Vec<&str> = library.iter().map(|e| e.name.as_str()).collect();
                    return Err(format!(
                        "No loop called \"{name}\" (ralph, best_of_n, implement_review, or a saved one: {}). See list_loop_templates.",
                        known.join(", ")
                    ));
                };
                // Built-ins keep this loop's prompts and settings; saved
                // loops replace the whole loop.
                match entry.source {
                    crate::loop_library::Source::BuiltIn => {
                        LoopChange::Template(entry.plan.template)
                    }
                    _ => LoopChange::Plan(Box::new(entry.plan.clone())),
                }
            }
            "steps" => LoopChange::Plan(Box::new(crate::loop_library::from_json(
                &serde_json::json!({ "steps": v }),
                current,
            )?)),
            "jev_pass_at" => LoopChange::JevPassAt(
                v.as_f64()
                    .filter(|p| (0.0..=1.0).contains(p))
                    .ok_or("`jev_pass_at` is a probability between 0 and 1.")?,
            ),
            "judge_with" => {
                LoopChange::JudgeWith(match text(v, k)?.to_ascii_lowercase().as_str() {
                    "agent" => crate::loops::JudgeWith::Agent,
                    "jev" => crate::loops::JudgeWith::Jev,
                    _ => return Err("`judge_with` is agent or jev.".into()),
                })
            }
            "carry" => LoopChange::Carry(
                match text(v, k)?
                    .to_ascii_lowercase()
                    .replace(['-', ' '], "_")
                    .as_str()
                {
                    "fresh" => Carry::Fresh,
                    "same_branch" => Carry::SameBranch,
                    "fork_previous" => Carry::ForkPrevious,
                    _ => return Err("`carry` is fresh, same_branch or fork_previous.".into()),
                },
            ),
            "workers" => LoopChange::Workers(count(v, k)?.clamp(1, 8) as u8),
            "max_iterations" => LoopChange::MaxIterations(count(v, k)?.max(1)),
            "stall_after" => LoopChange::StallAfter(count(v, k)?),
            "budget_usd" => LoopChange::Budget(match v {
                Value::Null => None,
                v => Some(
                    v.as_f64()
                        .filter(|n| *n > 0.0)
                        .ok_or("`budget_usd` must be a positive number or null.")?,
                ),
            }),
            "max_minutes" => LoopChange::TimeLimit(match v {
                Value::Null => None,
                v => Some(count(v, k)?.max(1)),
            }),
            "check_timeout_minutes" => LoopChange::CheckTimeout(match v {
                Value::Null => None,
                v => Some(count(v, k)?.max(1)),
            }),
            "model" => LoopChange::Model(match v {
                Value::Null => None,
                v => Some(text(v, k)?).filter(|m| m != "default"),
            }),
            other => return Err(format!("Unknown loop setting `{other}`.")),
        };
        changes.push(change);
    }
    if changes.is_empty() {
        return Err("Nothing to change: pass at least one loop setting.".into());
    }
    changes.sort_by_key(|c| !matches!(c, LoopChange::Plan(_) | LoopChange::Template(_)));
    Ok(changes)
}

/// The check command `approve_check` approves for `swarm`: `requested` (one
/// of its loop's commands), else the one its run waits on, else the first
/// not approved yet.
pub fn check_to_approve(
    swarm: &crate::model::Swarm,
    requested: Option<&str>,
) -> Result<String, String> {
    let plan = &swarm.plan;
    let mut commands: Vec<String> = plan
        .steps
        .iter()
        .filter_map(|s| match &s.work {
            crate::loops::StepWork::Check { command, .. } => Some(command.clone()),
            _ => None,
        })
        .collect();
    if !plan.check.is_empty() && !commands.contains(&plan.check) {
        commands.push(plan.check.clone());
    }
    if commands.is_empty() {
        return Err("That swarm's loop has no check command.".into());
    }
    if let Some(want) = requested.map(str::trim).filter(|c| !c.is_empty()) {
        return commands
            .into_iter()
            .find(|c| c == want)
            .ok_or_else(|| format!("`{want}` isn't one of that loop's check commands."));
    }
    let waiting = swarm
        .run
        .as_ref()
        .and_then(|r| r.awaiting_approval().map(str::to_string));
    Ok(waiting
        .or_else(|| {
            commands
                .iter()
                .find(|c| !plan.approved.contains(c))
                .cloned()
        })
        .unwrap_or_else(|| commands[0].clone()))
}

/// `list_loop_templates`: every loop to start from (no `name`), or one
/// loop's graph as JSON (`name`, or a swarm's current loop with `swarm`).
pub fn loop_templates_report(library: &[crate::loop_library::Entry], errors: &[String]) -> String {
    let mut out = String::from(
        "Loops to start from (configure_loop with template: \"<name>\"; pass name here to see one's steps as JSON):\n",
    );
    for e in library {
        out.push_str(&format!(
            "- \"{}\" ({}): {}\n  steps: {}\n",
            e.name,
            e.source.key(),
            e.description,
            e.outline()
        ));
    }
    for err in errors {
        out.push_str(&format!("(couldn't read {err})\n"));
    }
    out
}

/// One loop's graph for agents, with what's wrong with it.
pub fn loop_graph_report(name: &str, plan: &crate::loops::LoopPlan) -> String {
    let json =
        serde_json::to_string_pretty(&crate::loop_library::to_json(plan)).unwrap_or_default();
    let mut out = format!(
        "{name}: {}\nEdit the steps and pass them to configure_loop as `steps`.\n{json}",
        crate::loop_library::outline(plan)
    );
    let problems = plan.problems();
    if !problems.is_empty() {
        out.push_str(&format!("\nProblems: {}", problems.join(" ")));
    }
    out
}

fn loop_line(swarm: &crate::model::Swarm) -> String {
    let plan = &swarm.plan;
    let g = &plan.guards;
    let mut line = format!(
        "loop: {}{}, {} worker(s), max {} iterations, budget {}, time limit {}",
        plan.template.label(),
        if plan.template.judged() && plan.judge_with == crate::loops::JudgeWith::Jev {
            " (judged by Jev)"
        } else {
            ""
        },
        plan.workers,
        g.max_iterations,
        g.budget_usd
            .map(|b| format!("${b:.2}"))
            .unwrap_or("none".into()),
        g.max_minutes
            .map(|m| format!("{m} min"))
            .unwrap_or("none".into()),
    );
    if plan.template == LoopTemplate::Custom {
        line.push_str(&format!(", steps: {}", crate::loop_library::outline(plan)));
    }
    if !plan.check.is_empty() {
        let approved = plan.approved.contains(&plan.check);
        line.push_str(&format!(
            ", check `{}`{}",
            plan.check,
            if approved { "" } else { " (not approved yet)" }
        ));
    }
    match swarm.run.as_ref().map(|r| (&r.state, r.iteration)) {
        None => line.push_str(" — not started"),
        Some((RunState::Running, i)) => line.push_str(&format!(" — running, iteration {i}")),
        Some((RunState::Paused, i)) => line.push_str(&format!(" — paused at iteration {i}")),
        Some((RunState::Finished(why), i)) => {
            line.push_str(&format!(" — finished after {i}: {}", why.label()))
        }
    }
    line
}

/// The board as text for `board`: swarms (with loops), sessions and their
/// branches with status and latest line, and worktrees; the caller marked.
pub fn summary(board: &Board, caller: &Target, scope: AgentTools) -> String {
    let mut out = String::new();
    let mut groups: Vec<Option<&crate::model::Swarm>> = board.swarms.iter().map(Some).collect();
    groups.push(None);
    for swarm in groups {
        let id = swarm.map(|s| s.id);
        if !owns_swarm(board, caller, id, scope) {
            continue;
        }
        let sessions: Vec<_> = board.sessions.iter().filter(|s| s.swarm == id).collect();
        match swarm {
            Some(s) => {
                out.push_str(&format!("swarm {} \"{}\"", s.id.0, s.name));
                if !s.goal.is_empty() {
                    out.push_str(&format!(" — goal: {}", s.goal));
                }
                out.push_str(&annotation_line(board, crate::model::Subject::Swarm(s.id)));
                out.push_str(&format!("\n  {}\n", loop_line(s)));
            }
            None if sessions.is_empty() => continue,
            None => out.push_str("no swarm\n"),
        }
        for session in sessions {
            let you = if session.id == caller.session {
                " (you)"
            } else {
                ""
            };
            out.push_str(&format!(
                "  session {} \"{}\"{you}",
                session.id.0, session.title
            ));
            out.push_str(&annotation_line(
                board,
                crate::model::Subject::Session(session.id),
            ));
            if let Some(wt) = session.worktree.and_then(|w| board.worktree(w)) {
                out.push_str(&format!(" [worktree {} {}]", wt.id.0, wt.branch));
            }
            match board.session_spawned_by(session.id) {
                Some(by) if *by == crate::bridge::OUTSIDE => {
                    out.push_str(" (started by an outside agent)")
                }
                Some(by) => out.push_str(&format!(" (started by {})", branch_id(by))),
                None => {}
            }
            out.push('\n');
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
                    let notes = annotation_line(board, crate::model::Subject::branch(&t));
                    // A helper branch: who started it.
                    let by = board
                        .lineage
                        .helpers
                        .iter()
                        .find(|h| h.session == t.session && h.node == Some(t.node))
                        .map(|h| format!(" (started by {})", branch_id(&h.by)))
                        .unwrap_or_default();
                    out.push_str(&format!(
                        "    branch {} \"{}\" {}{you}{by}{notes}: {}\n",
                        branch_id(&t),
                        node.label,
                        status_word(node),
                        clip(&last_text(node), 100)
                    ));
                });
            }
        }
    }
    if !board.worktrees.is_empty() {
        out.push_str("worktrees:\n");
        for wt in &board.worktrees {
            out.push_str(&format!("  {} {} ({})\n", wt.id.0, wt.branch, wt.path));
        }
    }
    if out.is_empty() {
        out.push_str("Nothing on the board you can see.");
    }
    out
}

/// " [labels: a, b] [note: first line…]" for `board`'s summary.
fn annotation_line(board: &Board, subject: crate::model::Subject) -> String {
    let mut out = String::new();
    let labels = board.labels(subject);
    if !labels.is_empty() {
        out.push_str(&format!(" [labels: {}]", labels.join(", ")));
    }
    let auto = board
        .annotation(subject)
        .map_or(&[][..], |a| &a.auto_labels[..]);
    if !auto.is_empty() {
        out.push_str(&format!(" [status: {}]", auto.join(", ")));
    }
    let note = board.note(subject);
    if !note.is_empty() {
        let first = note.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        out.push_str(&format!(" [note: {}]", clip(first, 80)));
    }
    out
}

/// `annotate`'s answer: a subject's labels and full note.
pub fn annotation_report(board: &Board, subject: crate::model::Subject) -> String {
    let labels = board.labels(subject);
    let note = board.note(subject);
    format!(
        "labels: {}\nnote:\n{}",
        if labels.is_empty() {
            "(none)".into()
        } else {
            labels.join(", ")
        },
        if note.is_empty() { "(none)" } else { note }
    )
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
    let pending = pending_report(board, target)
        .map(|p| format!("\n{p}"))
        .unwrap_or_default();
    Some(format!(
        "branch {} \"{}\" — {}\n{}{pending}",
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
            Some(node) => {
                out.push_str(&format!(
                    "branch {} \"{}\" — {}\n  latest reply: {}\n",
                    branch_id(t),
                    node.label,
                    status_word(node),
                    clip(&last_reply(node), 1500)
                ));
                if let Some(p) = pending_report(board, t) {
                    out.push_str(&p);
                    out.push('\n');
                }
            }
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
pub fn wait_timeout(args: &Value) -> u64 {
    args.get("timeout_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(300)
        .clamp(1, 1800)
}

/// May `caller` steer `t` (message, answer, interrupt, fork, choose)? A
/// branch of its own session, or one its agent started; Everywhere: any.
pub fn may_steer(board: &Board, caller: &Target, t: &Target, scope: AgentTools) -> bool {
    scope == AgentTools::Everywhere
        || t.session == caller.session
        || board
            .spawned_by(t)
            .is_some_and(|by| by.session == caller.session)
}

/// Why `caller` can't choose `t` (folding its siblings), if it can't: never
/// its own branch or one it's under, nor branches it couldn't steer.
pub fn check_choose(
    board: &Board,
    caller: &Target,
    t: &Target,
    scope: AgentTools,
) -> Result<(), String> {
    let siblings = board.siblings(t);
    if siblings.is_empty() {
        return Err("That branch has no alternatives to choose between.".into());
    }
    for sib in &siblings {
        let holds_caller = sib.session == caller.session
            && board
                .node(sib)
                .is_some_and(|n| n.find(caller.node).is_some());
        if holds_caller {
            return Err("Choosing it would fold your own branch.".into());
        }
        if !may_steer(board, caller, sib, scope) {
            return Err(format!(
                "Branch {} beside it isn't yours to fold.",
                branch_id(sib)
            ));
        }
    }
    Ok(())
}

/// What a branch that needs input is waiting on, and who can answer it, for
/// `wait`, `read_branch` and `board`: without it a lead only sees "needs
/// input" and waits again.
pub fn pending_report(board: &Board, target: &Target) -> Option<String> {
    let node = board.node(target)?;
    if let Some(form) = &node.question {
        if crate::loops::asked_by_loop(board, target).is_some() {
            return Some(format!(
                "  waiting on the human: the loop's question \"{}\"",
                clip(form.message.trim(), 300)
            ));
        }
        let mut out = format!(
            "  waiting on a question (answer it with answer): {}",
            clip(form.message.trim(), 600)
        );
        if let Some(url) = &form.url {
            out.push_str(&format!(
                "\n    it asks the human to open {url}; only they can"
            ));
        }
        for f in &form.fields {
            let what = match &f.kind {
                FieldKind::Choice { options, multi } => format!(
                    "{} of: {}",
                    if *multi { "any" } else { "one" },
                    options
                        .iter()
                        .map(|o| format!("\"{}\"", o.value))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                FieldKind::Text => "text".into(),
                FieldKind::Number { integer: true } => "a whole number".into(),
                FieldKind::Number { integer: false } => "a number".into(),
                FieldKind::Boolean => "true or false".into(),
            };
            let label = f.prompt.as_deref().or(f.title.as_deref()).unwrap_or("");
            out.push_str(&format!(
                "\n    field \"{}\"{}{}: {what}",
                f.key,
                if label.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", clip(label, 200))
                },
                if f.required { ", required" } else { "" }
            ));
        }
        return Some(out);
    }
    node.permission.as_ref().map(|p| {
        format!(
            "  waiting on the human's approval: {} (only they can approve; interrupt it, or wait)",
            clip(p.title.trim(), 300)
        )
    })
}

/// `answer`'s answers for `form`, from `answers` (field key → value) or,
/// for a form with one field to fill, `text`. Checked against the fields so
/// a wrong value gets a useful error, not a silent half-answer.
pub fn form_answers(
    form: &QuestionForm,
    args: &Value,
) -> Result<std::collections::BTreeMap<String, FormAnswer>, String> {
    if form.url.is_some() {
        return Err("This question asks the human to open a link; only they can answer it.".into());
    }
    let mut given: Vec<(String, Value)> = match args.get("answers") {
        Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(_) => return Err("`answers` maps field keys to values.".into()),
    };
    if let Some(text) = args.get("text").and_then(Value::as_str) {
        let mut open: Vec<&FormField> = form
            .fields
            .iter()
            .filter(|f| !given.iter().any(|(k, _)| *k == f.key))
            .collect();
        // Claude's questions carry an optional "custom answer" field beside
        // each choice: `text` means the one that needs an answer.
        if open.len() > 1 && open.iter().filter(|f| f.required).count() == 1 {
            open.retain(|f| f.required);
        }
        match open.as_slice() {
            [one] => given.push((one.key.clone(), Value::String(text.to_string()))),
            [] => return Err("Every field already has an answer; drop `text`.".into()),
            _ => {
                return Err(format!(
                    "This question has several fields; pass `answers` with {}.",
                    open.iter()
                        .map(|f| format!("\"{}\"", f.key))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    for (key, value) in given {
        let field = form
            .fields
            .iter()
            .find(|f| f.key == key)
            .ok_or_else(|| format!("No field \"{key}\" on this question."))?;
        out.insert(key, field_answer(field, &value)?);
    }
    if let Some(missing) = form
        .fields
        .iter()
        .find(|f| f.required && !out.contains_key(&f.key))
    {
        return Err(format!("Field \"{}\" needs an answer.", missing.key));
    }
    Ok(out)
}

fn field_answer(field: &FormField, value: &Value) -> Result<FormAnswer, String> {
    let key = &field.key;
    match &field.kind {
        FieldKind::Choice { options, multi } => {
            let picks: Vec<String> = match value {
                Value::Array(a) => a
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(String::from)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .collect(),
                Value::String(s) => vec![s.clone()],
                other => vec![other.to_string()],
            };
            // An option's value or its label, either way.
            let mut values = Vec::new();
            for pick in &picks {
                let found = options.iter().find(|o| {
                    o.value.eq_ignore_ascii_case(pick.trim())
                        || o.label.eq_ignore_ascii_case(pick.trim())
                });
                match found {
                    Some(o) => values.push(o.value.clone()),
                    None => {
                        return Err(format!(
                            "\"{pick}\" isn't an option of \"{key}\" ({}).",
                            options
                                .iter()
                                .map(|o| format!("\"{}\"", o.value))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                }
            }
            if values.is_empty() {
                return Err(format!("Pick an option for \"{key}\"."));
            }
            if !multi && values.len() > 1 {
                return Err(format!("\"{key}\" takes one option."));
            }
            Ok(FormAnswer::Choices(values))
        }
        FieldKind::Text => match value {
            Value::String(s) => Ok(FormAnswer::Text(s.clone())),
            other => Ok(FormAnswer::Text(other.to_string())),
        },
        FieldKind::Number { integer } => {
            let n = match value {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse().ok(),
                _ => None,
            }
            .ok_or_else(|| format!("\"{key}\" takes a number."))?;
            if *integer && n.fract() != 0.0 {
                return Err(format!("\"{key}\" takes a whole number."));
            }
            Ok(FormAnswer::Number(n))
        }
        FieldKind::Boolean => match value {
            Value::Bool(b) => Ok(FormAnswer::Bool(*b)),
            Value::String(s) if s.eq_ignore_ascii_case("true") || s == "yes" => {
                Ok(FormAnswer::Bool(true))
            }
            Value::String(s) if s.eq_ignore_ascii_case("false") || s == "no" => {
                Ok(FormAnswer::Bool(false))
            }
            _ => Err(format!("\"{key}\" takes true or false.")),
        },
    }
}

/// A helper's permission mode from `spawn_agent`'s `mode`: never looser
/// than the human's own setting, so an agent can't hand a helper more
/// freedom than the human gave it.
pub fn helper_mode(arg: &str, human: AgentMode) -> Result<AgentMode, String> {
    let mode = match arg
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '-'], "_")
        .as_str()
    {
        "" => return Ok(human),
        "plan" | "plan_only" => AgentMode::Plan,
        "ask" | "ask_first" | "default" | "manual" => AgentMode::Manual,
        "accept_edits" | "acceptedits" => AgentMode::AcceptEdits,
        "auto" => AgentMode::Auto,
        other => {
            return Err(format!(
                "`mode` is plan, ask, accept_edits or auto (not \"{other}\")."
            ));
        }
    };
    // Plan < ask < accept edits < auto.
    let rank = |m: AgentMode| match m {
        AgentMode::Plan => 0,
        AgentMode::Manual => 1,
        AgentMode::AcceptEdits => 2,
        AgentMode::Auto => 3,
    };
    if rank(mode) > rank(human) {
        return Err(format!(
            "Helpers can't get a looser mode than the human's ({}); use that or stricter.",
            human.label()
        ));
    }
    Ok(mode)
}

/// A helper's model from `spawn_agent`'s `model`: one of the aliases the
/// human can pick too.
pub fn helper_model(arg: &str, human: &str) -> Result<String, String> {
    let arg = arg.trim().to_ascii_lowercase();
    if arg.is_empty() {
        return Ok(human.to_string());
    }
    crate::settings::AGENT_MODELS
        .iter()
        .find(|(label, value)| *value == arg || label.eq_ignore_ascii_case(&arg))
        .map(|(_, value)| (*value).to_string())
        .ok_or_else(|| {
            format!(
                "`model` is one of: {}.",
                crate::settings::AGENT_MODELS
                    .iter()
                    .map(|(_, v)| *v)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

/// `dry_run_loop`'s answer: walk a swarm's loop with picked outcomes (by
/// step id or title, used in order), "pass" where none is given, and report
/// the path. Nothing runs: it's the dry run the human steps through by hand.
pub fn dry_run_report(
    board: &Board,
    swarm: SwarmId,
    picks: &[(String, String)],
) -> Result<String, String> {
    let mut run = crate::dry_run::DryRun::start(board, swarm)?;
    let mut picks: Vec<(String, String)> = picks.to_vec();
    let mut out = String::new();
    // A loop that never ends on passes alone stops here.
    for _ in 0..60 {
        if let Some(reason) = run.finished() {
            out.push_str(&format!("Finished: {reason}\n"));
            return Ok(out);
        }
        let waiting = run.waiting();
        let Some(w) = waiting.iter().find(|w| !w.choices.is_empty()) else {
            let why = waiting
                .iter()
                .filter_map(|w| w.note.as_deref().map(|n| format!("{} {n}", w.title)))
                .collect::<Vec<_>>()
                .join("; ");
            out.push_str(&format!(
                "Stuck: nothing can move{}\n",
                if why.is_empty() {
                    String::new()
                } else {
                    format!(" ({why})")
                }
            ));
            return Ok(out);
        };
        let step = w.step.to_string();
        let scripted = picks.iter().position(|(at, _)| {
            at.eq_ignore_ascii_case(&step) || at.eq_ignore_ascii_case(&w.title)
        });
        let choice = match scripted {
            Some(i) => {
                let (_, outcome) = picks.remove(i);
                w.choices
                    .iter()
                    .find(|(label, o)| {
                        String::from(o.clone()).eq_ignore_ascii_case(&outcome)
                            || label.eq_ignore_ascii_case(&outcome)
                    })
                    .cloned()
                    .ok_or_else(|| {
                        format!(
                            "\"{outcome}\" can't happen at {} (it can: {}).",
                            w.title,
                            w.choices
                                .iter()
                                .map(|(l, o)| format!("{} = {l}", String::from(o.clone())))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })?
            }
            None => w.choices[0].clone(),
        };
        out.push_str(&format!(
            "round {}: {}{} → {}\n",
            run.round(),
            w.title,
            w.lane
                .as_ref()
                .map(|l| format!(" [{l}]"))
                .unwrap_or_default(),
            choice.0
        ));
        run.pick(w.token, &choice.1);
    }
    out.push_str("Stopped after 60 steps without finishing; give outcomes that end it.\n");
    Ok(out)
}

/// Appended to the system prompt of agents that have the board tools, so
/// they know where they are before they read a tool list.
pub const PRIMER: &str = "You are running inside overhead, a canvas where a human watches and steers many agent sessions. \
The mcp__overhead__* tools act on that board: `board` lists it (your own session and branch are marked \"(you)\"), \
`spawn_agent` starts helpers you can `message`, `wait` on, `answer` when they ask a question, `interrupt`, fork or choose between. \
When `wait` says a helper waits on the human's approval, only the human can give it: carry on or interrupt the helper. \
The human sees everything you start, and risky actions wait for their approval.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentUpdate, Placement, Status};
    use serde_json::json;

    fn in_swarm(swarm: SwarmId) -> Placement {
        Placement {
            swarm: Some(swarm),
            worktree: None,
        }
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
    fn helper_branches_hang_under_a_working_caller_without_pausing_it() {
        let mut board = Board::default();
        let lead = board.create_agent_session(Placement::default(), "lead", "m");
        board.apply(AgentUpdate::SetStatus {
            target: lead.clone(),
            status: Status::Running,
        });
        let helper = board.add_child_branch(&lead, "check the tests").unwrap();
        board.record_spawn(&lead, &helper, true);
        assert_eq!(
            board.node(&lead).unwrap().status,
            Status::Running,
            "caller keeps working"
        );
        assert_eq!(board.node(&helper).unwrap().status, Status::Running);
        assert_eq!(board.spawned_by(&helper), Some(&lead));
        assert_eq!(
            board.session_spawned_by(lead.session),
            None,
            "not a helper session"
        );
        assert_eq!(board.helpers_of(lead.session), 1);
        let text = summary(&board, &lead, AgentTools::OwnSwarm);
        assert!(
            text.contains(&format!("(started by {})", branch_id(&lead))),
            "{text}"
        );

        // Finished, it reports to the agent: done, not waiting on the human.
        board.apply(AgentUpdate::SetStatus {
            target: helper.clone(),
            status: Status::Waiting,
        });
        assert!(board.settle_helpers());
        assert_eq!(board.node(&helper).unwrap().status, Status::Done);
        assert!(
            settled(&board, std::slice::from_ref(&helper)),
            "wait still sees it finish"
        );
        // The caller's own branch is the human's, as before.
        board.apply(AgentUpdate::SetStatus {
            target: lead.clone(),
            status: Status::Waiting,
        });
        assert!(!board.settle_helpers());
        assert_eq!(board.node(&lead).unwrap().status, Status::Waiting);
    }

    #[test]
    fn swarms_and_worktrees_resolve_by_id_or_name() {
        let mut board = Board::default();
        let s = board.create_swarm("alpha");
        assert_eq!(parse_swarm(&board, Some(&json!(s.0))), Ok(s));
        assert_eq!(parse_swarm(&board, Some(&json!(s.0.to_string()))), Ok(s));
        assert_eq!(parse_swarm(&board, Some(&json!("alpha"))), Ok(s));
        assert!(parse_swarm(&board, Some(&json!("beta"))).is_err());
        assert!(parse_swarm(&board, None).is_err());
        let w = board.add_worktree("/r/.wt/x".into(), "overhead/x".into());
        assert_eq!(parse_worktree(&board, Some(&json!("overhead/x"))), Ok(w));
        assert_eq!(parse_worktree(&board, Some(&json!(w.0))), Ok(w));
        assert_eq!(parse_worktree(&board, Some(&json!("x"))), Ok(w), "its name");
        assert!(parse_worktree(&board, Some(&json!("nope"))).is_err());
    }

    #[test]
    fn spawning_respects_scope_and_every_cap() {
        let mut board = Board::default();
        let caller = board.create_agent_session(Placement::default(), "lead", "m");
        let mut s = Settings::default();
        assert!(check_spawn(&board, &caller, &s).is_ok());

        s.agent_tools = AgentTools::ReadOnly;
        assert!(check_spawn(&board, &caller, &s).is_err(), "read-only");
        s.agent_tools = AgentTools::OwnSwarm;

        // Per-agent cap: helpers still on the board count.
        let mut helpers = Vec::new();
        for _ in 0..s.agent_max_spawns {
            let h = board.create_agent_session(Placement::default(), "helper", "m");
            board.record_spawn(&caller, &h, false);
            helpers.push(h);
        }
        let err = check_spawn(&board, &caller, &s).unwrap_err();
        assert!(err.contains("limit per agent"), "{err}");
        // Deleting one frees a slot.
        board.remove_session(helpers[0].session);
        assert!(check_spawn(&board, &caller, &s).is_ok());

        // Depth: at the default 2, a helper's helper may not start another.
        let a = helpers[1].clone();
        let b = board.create_agent_session(Placement::default(), "b", "m");
        board.record_spawn(&a, &b, false);
        assert_eq!(board.spawn_depth(&b), 2);
        assert!(check_spawn(&board, &a, &s).is_ok(), "a's helper is depth 2");
        let err = check_spawn(&board, &b, &s).unwrap_err();
        assert!(err.contains("deep"), "{err}");

        // Machine cap: working agents.
        for t in [&caller, &a] {
            board.apply(AgentUpdate::SetStatus {
                target: t.clone(),
                status: Status::Running,
            });
        }
        s.agent_max_live = 2;
        let err = check_spawn(&board, &a, &s).unwrap_err();
        assert!(err.contains("already working"), "{err}");
        // Exactly at the cap: nothing more may start.
        s.agent_max_live = working_agents(&board);
        assert!(check_live(&board, &s, 0).is_ok());
        assert!(check_live(&board, &s, 1).is_err());
    }

    #[test]
    fn own_swarm_is_the_callers_plus_the_ones_it_made() {
        let mut board = Board::default();
        let s1 = board.create_swarm("one");
        let s2 = board.create_swarm("two");
        let s3 = board.create_swarm("three");
        let a = board.create_agent_session(in_swarm(s1), "in one", "m");
        let b = board.create_agent_session(in_swarm(s2), "in two", "m");
        board.record_swarm(a.session, s3);
        let own = AgentTools::OwnSwarm;
        assert!(can_see(&board, &a, &a, own));
        assert!(!can_see(&board, &a, &b, own));
        assert!(can_see(&board, &a, &b, AgentTools::Everywhere));
        assert!(owns_swarm(&board, &a, Some(s3), own), "made it");
        assert!(!owns_swarm(&board, &b, Some(s3), own));
        board.add_labels(crate::model::Subject::Session(a.session), "blocked");
        board.set_note(
            crate::model::Subject::Swarm(s1),
            "Ship by Friday.\nMore detail.",
        );
        let text = summary(&board, &a, own);
        assert!(text.contains("\"one\"") && text.contains("(you)"), "{text}");
        assert!(text.contains("[labels: blocked]"), "{text}");
        assert!(text.contains("[note: Ship by Friday.]"), "{text}");
        let report = annotation_report(&board, crate::model::Subject::Swarm(s1));
        assert!(
            report.contains("labels: (none)") && report.contains("More detail."),
            "{report}"
        );
        assert!(
            text.contains("\"three\"") && text.contains("not started"),
            "{text}"
        );
        assert!(!text.contains("\"two\""), "{text}");
        assert!(summary(&board, &a, AgentTools::Everywhere).contains("\"two\""));
    }

    #[test]
    fn loop_settings_parse_into_changes() {
        let lib = crate::loop_library::built_ins();
        let cur = crate::loops::LoopPlan::default();
        let loop_changes = |v: Value| super::loop_changes(&v, &lib, &cur);
        let changes = loop_changes(json!({
            "swarm": 1,
            "goal": "tests pass",
            "template": "best-of-n",
            "workers": 3,
            "budget_usd": 2.5,
            "max_minutes": null,
            "carry": "fork_previous",
            "model": "default",
            "judge_with": "jev",
            "jev_pass_at": 0.8,
        }))
        .unwrap();
        assert_eq!(
            changes[0],
            LoopChange::Template(LoopTemplate::BestOfN),
            "the template goes first"
        );
        assert!(changes.contains(&LoopChange::Goal("tests pass".into())));
        assert!(changes.contains(&LoopChange::JevPassAt(0.8)));
        assert!(loop_changes(json!({"jev_pass_at": 2})).is_err());
        assert!(changes.contains(&LoopChange::Template(LoopTemplate::BestOfN)));
        assert!(changes.contains(&LoopChange::Workers(3)));
        assert!(changes.contains(&LoopChange::Budget(Some(2.5))));
        assert!(changes.contains(&LoopChange::TimeLimit(None)));
        assert!(changes.contains(&LoopChange::Carry(Carry::ForkPrevious)));
        assert!(changes.contains(&LoopChange::Model(None)));
        assert!(changes.contains(&LoopChange::JudgeWith(crate::loops::JudgeWith::Jev)));
        assert!(
            loop_changes(json!({"swarm": 1})).is_err(),
            "nothing to change"
        );
        assert!(
            loop_changes(json!({"bogus": 1}))
                .unwrap_err()
                .contains("bogus")
        );
        assert!(loop_changes(json!({"budget_usd": -1})).is_err());
        assert!(loop_changes(json!({"template": "spiral"})).is_err());
        // A whole graph, and the settings passed with it on top.
        let changes = loop_changes(json!({
            "steps": [{"id": "work", "kind": "agent", "prompt": "do it"},
                      {"id": "test", "kind": "check", "command": "make test"}],
            "max_iterations": 3,
        }))
        .unwrap();
        let LoopChange::Plan(plan) = &changes[0] else {
            panic!("{changes:?}")
        };
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(changes[1], LoopChange::MaxIterations(3));
        assert!(
            loop_changes(json!({"steps": [], "template": "ralph"}))
                .unwrap_err()
                .contains("not both")
        );
        assert!(
            loop_changes(json!({"steps": [{"id": "x"}]}))
                .unwrap_err()
                .contains("kind")
        );
    }

    #[test]
    fn approve_check_picks_a_command_from_the_graph() {
        let mut board = Board::default();
        let s = board.create_swarm("x");
        let plan = crate::loop_library::from_json(
            &json!({"steps": [
                {"id": "build", "kind": "agent", "prompt": "build"},
                {"id": "lint", "kind": "check", "command": "make lint"},
                {"id": "test", "kind": "check", "command": "make test"}
            ]}),
            &crate::loops::LoopPlan::default(),
        )
        .unwrap();
        board.update_loop(s, &LoopChange::Plan(Box::new(plan)));
        let swarm = board.swarm(s).unwrap();
        assert_eq!(check_to_approve(swarm, None).unwrap(), "make lint");
        assert_eq!(
            check_to_approve(swarm, Some("make test")).unwrap(),
            "make test"
        );
        assert!(check_to_approve(swarm, Some("rm -rf /")).is_err());
        board.update_loop(s, &LoopChange::Approve("make lint".into()));
        assert_eq!(
            check_to_approve(board.swarm(s).unwrap(), None).unwrap(),
            "make test",
            "the first not approved yet"
        );
        let empty = board.create_swarm("y");
        assert!(check_to_approve(board.swarm(empty).unwrap(), None).is_err());
    }

    #[test]
    fn a_new_loop_keeps_the_swarms_approvals_and_lists_its_steps() {
        let mut board = Board::default();
        let s = board.create_swarm("x");
        board.update_loop(s, &LoopChange::Approve("make test".into()));
        let lib = crate::loop_library::built_ins();
        let current = board.swarm(s).unwrap().plan.clone();
        let changes = loop_changes(
            &json!({"steps": [
                {"id": "work", "kind": "agent", "prompt": "go"},
                {"id": "test", "kind": "check", "command": "make test", "exits": {"fail": "work"}}
            ]}),
            &lib,
            &current,
        )
        .unwrap();
        for c in &changes {
            board.update_loop(s, c);
        }
        let swarm = board.swarm(s).unwrap();
        assert!(swarm.plan.approved.contains(&"make test".to_string()));
        assert!(
            swarm.plan.problems().is_empty(),
            "{:?}",
            swarm.plan.problems()
        );
        assert!(
            loop_line(swarm).contains("steps: work → test"),
            "{}",
            loop_line(swarm)
        );
        let report = loop_graph_report("x", &swarm.plan);
        assert!(report.contains("\"kind\": \"check\""), "{report}");
        let list = loop_templates_report(&lib, &[]);
        assert!(list.contains("\"Best-of-N\" (built_in)"), "{list}");
    }

    #[test]
    fn unbounded_loops_are_risky_to_start() {
        let mut board = Board::default();
        let s = board.create_swarm("x");
        assert!(
            !loop_start_is_risky(&board, s),
            "defaults have a budget and time limit"
        );
        board.update_loop(s, &LoopChange::Budget(None));
        assert!(loop_start_is_risky(&board, s));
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
    fn choice_form() -> crate::model::QuestionForm {
        use crate::model::{FieldKind, FormField, FormOption};
        let opt = |v: &str| FormOption {
            value: v.into(),
            label: format!("{v} label"),
            description: None,
        };
        crate::model::QuestionForm {
            message: "Which store?".into(),
            fields: vec![
                FormField {
                    key: "store".into(),
                    title: None,
                    prompt: Some("Pick one".into()),
                    kind: FieldKind::Choice {
                        options: vec![opt("redis"), opt("sqlite")],
                        multi: false,
                    },
                    required: true,
                },
                FormField {
                    key: "why".into(),
                    title: None,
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
    fn a_waiting_helper_says_what_it_waits_on_and_who_can_answer() {
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "hi", "m");
        board.apply(AgentUpdate::QuestionAsked {
            target: t.clone(),
            form: choice_form(),
        });
        let report = wait_report(&board, std::slice::from_ref(&t), false);
        assert!(report.contains("needs input"), "{report}");
        assert!(report.contains("answer it with answer"), "{report}");
        assert!(
            report.contains("field \"store\" (Pick one), required: one of: \"redis\", \"sqlite\""),
            "{report}"
        );
        assert!(
            read_branch(&board, &t, 4000)
                .unwrap()
                .contains("Which store?")
        );

        let p = board.create_agent_session(Placement::default(), "go", "m");
        board.apply(AgentUpdate::PermissionRequested {
            target: p.clone(),
            request: crate::model::PermissionRequest {
                title: "rm -rf build".into(),
                options: vec![],
            },
        });
        let report = wait_report(&board, std::slice::from_ref(&p), false);
        assert!(
            report.contains("waiting on the human's approval: rm -rf build"),
            "{report}"
        );
        assert!(report.contains("only they can approve"), "{report}");
    }

    #[test]
    fn answers_are_checked_against_the_question() {
        use crate::model::FormAnswer;
        let form = choice_form();
        // By value or label, any case.
        let a = form_answers(&form, &json!({"answers": {"store": "SQLite label"}})).unwrap();
        assert_eq!(a["store"], FormAnswer::Choices(vec!["sqlite".into()]));
        let e = form_answers(&form, &json!({"answers": {"store": "mongo"}})).unwrap_err();
        assert!(e.contains("\"redis\", \"sqlite\""), "{e}");
        assert!(form_answers(&form, &json!({"answers": {"store": ["redis", "sqlite"]}})).is_err());
        assert!(form_answers(&form, &json!({"answers": {"nope": "x"}})).is_err());
        // Required fields need an answer.
        let e = form_answers(&form, &json!({"answers": {"why": "fast"}})).unwrap_err();
        assert!(e.contains("\"store\""), "{e}");
        // `text` fills the one field left; with two open it asks for `answers`.
        let a = form_answers(
            &form,
            &json!({"answers": {"store": "redis"}, "text": "fast"}),
        )
        .unwrap();
        assert_eq!(a["why"], FormAnswer::Text("fast".into()));
        // With one required field open, `text` answers it.
        let a = form_answers(&form, &json!({"text": "redis"})).unwrap();
        assert_eq!(a["store"], FormAnswer::Choices(vec!["redis".into()]));
        let mut two = form.clone();
        two.fields[1].required = true;
        assert!(
            form_answers(&two, &json!({"text": "redis"}))
                .unwrap_err()
                .contains("several fields")
        );
        // A link is for the human.
        let mut link = form.clone();
        link.url = Some("https://example.com".into());
        assert!(form_answers(&link, &json!({"answers": {"store": "redis"}})).is_err());
    }

    #[test]
    fn helpers_never_get_a_looser_mode_than_the_human() {
        use crate::settings::AgentMode;
        assert_eq!(
            helper_mode("", AgentMode::AcceptEdits),
            Ok(AgentMode::AcceptEdits)
        );
        assert_eq!(helper_mode("plan", AgentMode::Manual), Ok(AgentMode::Plan));
        assert_eq!(helper_mode("Ask", AgentMode::Auto), Ok(AgentMode::Manual));
        assert!(helper_mode("auto", AgentMode::AcceptEdits).is_err());
        assert!(helper_mode("accept_edits", AgentMode::Plan).is_err());
        assert!(helper_mode("yolo", AgentMode::Auto).is_err());
        assert_eq!(helper_model("", "opus").unwrap(), "opus");
        assert_eq!(helper_model("Sonnet", "opus").unwrap(), "sonnet");
        assert!(helper_model("gpt-5", "opus").is_err());
    }

    #[test]
    fn choosing_never_folds_the_caller_or_branches_it_cant_steer() {
        let mut board = Board::default();
        let lead = board.create_agent_session(Placement::default(), "lead", "m");
        let a = board.add_child_branch(&lead, "a").unwrap();
        board.record_spawn(&lead, &a, true);
        let b = board.add_child_branch(&lead, "b").unwrap();
        board.record_spawn(&lead, &b, true);
        assert_eq!(board.siblings(&a), vec![b.clone()]);
        assert_eq!(
            check_choose(&board, &lead, &a, AgentTools::OwnSwarm),
            Ok(())
        );
        // The lead itself has no alternatives to fold.
        assert!(check_choose(&board, &lead, &lead, AgentTools::OwnSwarm).is_err());
        // A helper choosing its sibling would fold itself.
        let e = check_choose(&board, &a, &b, AgentTools::Everywhere).unwrap_err();
        assert!(e.contains("your own branch"), "{e}");
        // Someone else's alternatives aren't another agent's to fold.
        let other = board.create_agent_session(Placement::default(), "other", "m");
        assert!(check_choose(&board, &other, &a, AgentTools::OwnSwarm).is_err());
        assert!(may_steer(&board, &lead, &a, AgentTools::OwnSwarm));
        assert!(!may_steer(&board, &other, &a, AgentTools::OwnSwarm));
        assert!(may_steer(&board, &other, &a, AgentTools::Everywhere));
    }

    #[test]
    fn a_dry_run_walks_the_loop_with_the_given_outcomes() {
        let plan = crate::loop_library::from_json(
            &json!({"steps": [
                {"id": "build", "kind": "agent", "prompt": "x", "exits": {"pass": "test"}},
                {"id": "test", "kind": "check", "command": "make test",
                 "exits": {"pass": "done", "fail": {"to": "fix", "max": 2, "then": "done"}}},
                {"id": "fix", "kind": "agent", "prompt": "x", "exits": {"pass": "test"}}
            ]}),
            &crate::loops::LoopPlan::default(),
        )
        .unwrap();
        let mut board = Board::default();
        let swarm = board.create_swarm("s");
        board.swarm_mut(swarm).unwrap().plan = plan;
        let report = dry_run_report(&board, swarm, &[]).unwrap();
        assert!(report.contains("build → Finishes its turn"), "{report}");
        assert!(report.ends_with("Finished: done\n"), "{report}");
        // One failing check sends it to fix, then back to test.
        let report = dry_run_report(&board, swarm, &[("test".into(), "fail".into())]).unwrap();
        assert!(report.contains("fix → Finishes its turn"), "{report}");
        assert_eq!(report.matches("test →").count(), 2, "{report}");
        let e = dry_run_report(&board, swarm, &[("test".into(), "maybe".into())]).unwrap_err();
        assert!(e.contains("can't happen at test"), "{e}");
        assert!(board.sessions.is_empty());
    }
}
