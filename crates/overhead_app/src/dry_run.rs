//! Dry runs: step through a loop plan by picking each step's outcome by
//! hand, before spending anything on agents.
//!
//! It's the real engine (`loops.rs`) on a private copy of the board: the
//! agents it "starts" are cards in the copy that never talk to an agent, and
//! check commands and merges never run. Where the run waits (an agent's
//! turn, a judge, a check, your question, a merge), [`DryRun::waiting`]
//! offers the step's outcomes; [`DryRun::pick`] feeds the engine the result
//! that leads there (a reply with or without the done marker, a verdict, an
//! exit code, an answer, a merge that worked or not). Splits, Joins, retry
//! caps and guards behave exactly as they would for real.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::backend::AgentDefaults;
use crate::loops::{
    self, CheckReport, LoopControl, LoopEffect, LoopEnv, MergeReport, Outcome, RunState, StepId,
    StepWork,
};
use crate::model::{AgentUpdate, Board, EntryKind, SessionId, Status, SwarmId, Target};

/// Where the dry run waits on a line of work.
#[derive(Clone, Debug, PartialEq)]
pub struct Waiting {
    pub token: u32,
    /// Its parallel branch, if it's in one.
    pub lane: Option<String>,
    pub step: StepId,
    pub title: String,
    /// What can happen next: (label, outcome). Empty: nothing to pick (it
    /// waits for the other branches, or for room under the agent cap).
    pub choices: Vec<(String, Outcome)>,
    /// Why there's nothing to pick, or what the picks mean (Jev).
    pub note: Option<String>,
}

/// A dry run of one swarm's loop.
pub struct DryRun {
    /// The swarm in the private copy.
    pub swarm: SwarmId,
    /// The real swarm it dry-runs (whose diagram shows it).
    pub swarm_shown: SwarmId,
    /// The plan revision it runs (a newer plan restarts it).
    pub rev: u32,
    board: Board,
    /// Each line of work's merge in flight: (step, branches, into branch).
    merges: HashMap<u32, (StepId, Vec<String>, String)>,
    /// What happened, oldest first.
    pub log: Vec<String>,
}

fn defaults() -> AgentDefaults {
    AgentDefaults {
        mode: "default".into(),
        model: "default".into(),
        verdict_tool: false,
        verdict_outcomes: Vec::new(),
        board_tools: false,
        hide_agent_tool: false,
        costs_are_estimates: true,
    }
}

fn cwd(_: &Board, _: SessionId) -> PathBuf {
    PathBuf::from("/dry-run")
}

fn worktree(name: &str, _: Option<&str>) -> Result<(String, String), String> {
    Ok((format!("/dry-run/{name}"), format!("dry-run/{name}")))
}

/// Run `f` with an engine environment for the copy (time stands still, so
/// a time limit never trips).
fn with_env<T>(f: impl FnOnce(&LoopEnv) -> T) -> T {
    let defaults = defaults();
    let env = LoopEnv {
        defaults: &defaults,
        model_label: "dry run",
        now: 0,
        cwd_for: &cwd,
        make_worktree: &worktree,
    };
    f(&env)
}

impl DryRun {
    /// Start a dry run of `swarm`'s loop as it is now.
    pub fn start(board: &Board, swarm: SwarmId) -> Result<Self, String> {
        let s = board.swarm(swarm).ok_or("No such swarm.")?;
        if let Some(problem) = s.plan.problems().into_iter().next() {
            return Err(problem);
        }
        let rev = s.plan.rev;
        // Only this swarm, in a board of its own.
        let mut copy = Board::default();
        let id = copy.create_swarm(s.name.clone());
        let mine = copy.swarm_mut(id).expect("just made");
        mine.goal = if s.goal.trim().is_empty() {
            "(dry run)".into()
        } else {
            s.goal.clone()
        };
        mine.plan = s.plan.clone();
        // Checks never wait for approval. A Jev judge stays Jev: the run
        // waits where it would ask Jev, and you pick its answer.
        let commands: Vec<String> = mine
            .plan
            .steps
            .iter()
            .filter_map(|st| match &st.work {
                StepWork::Check { command, .. } => Some(command.clone()),
                _ => None,
            })
            .chain((!mine.plan.check.is_empty()).then(|| mine.plan.check.clone()))
            .collect();
        mine.plan.approved.extend(commands);
        copy.add_worktree("/dry-run".into(), "main".into());
        let mut run = DryRun {
            swarm: id,
            swarm_shown: swarm,
            rev,
            board: copy,
            merges: HashMap::new(),
            log: vec!["Started.".into()],
        };
        let effects = with_env(|env| loops::control(&mut run.board, id, LoopControl::Start, env))?;
        run.absorb(effects);
        Ok(run)
    }

    fn run(&self) -> Option<&loops::LoopRun> {
        self.board.swarm(self.swarm)?.run.as_ref()
    }

    fn plan(&self) -> Option<&loops::LoopPlan> {
        self.board.swarm(self.swarm).map(|s| &s.plan)
    }

    /// Remember what the engine asked for (merges to report back on).
    fn absorb(&mut self, effects: Vec<LoopEffect>) {
        for effect in effects {
            if let LoopEffect::Merge {
                token,
                step,
                branches,
                into_branch,
                ..
            } = effect
            {
                self.merges.insert(token, (step, branches, into_branch));
            }
        }
        if let Some(RunState::Finished(reason)) = self.run().map(|r| r.state.clone()) {
            let line = format!("Finished: {}.", reason.label());
            if self.log.last() != Some(&line) {
                self.log.push(line);
            }
        }
    }

    /// The steps it's at (highlighted on the diagram).
    pub fn steps(&self) -> Vec<StepId> {
        self.run().map(|r| r.steps()).unwrap_or_default()
    }

    /// The round it's in.
    pub fn round(&self) -> u32 {
        self.run().map_or(0, |r| r.iteration)
    }

    /// How it ended, once it has.
    pub fn finished(&self) -> Option<String> {
        match &self.run()?.state {
            RunState::Finished(reason) => Some(reason.label()),
            _ => None,
        }
    }

    /// Lines of work waiting for Jev's answer (no request is ever sent).
    fn jev_tokens(&self) -> Vec<u32> {
        loops::jev_waiting(&self.board)
            .into_iter()
            .filter(|(s, ..)| *s == self.swarm)
            .map(|(.., token)| token)
            .collect()
    }

    /// Where each line of work waits, and what can happen there.
    pub fn waiting(&self) -> Vec<Waiting> {
        let (Some(run), Some(plan)) = (self.run(), self.plan()) else {
            return Vec::new();
        };
        if matches!(run.state, RunState::Finished(_)) {
            return Vec::new();
        }
        // The words the diagram's ports and edges use ("Approved",
        // "Changes requested"), so a pick reads like the line it takes.
        let fans_out = plan.fans_out();
        let both = |work: &StepWork| {
            let (pass, fail) = loops::outcome_words(work, fans_out);
            vec![
                (loops::capitalize(pass), Outcome::Pass),
                (loops::capitalize(fail), Outcome::Fail),
            ]
        };
        let named = |options: &[String]| {
            options
                .iter()
                .map(|o| (o.clone(), Outcome::Named(o.clone())))
                .collect::<Vec<_>>()
        };
        let jev = self.jev_tokens();
        let pass_at = plan.jev_pass_at;
        run.tokens
            .iter()
            .filter_map(|t| {
                let step_id = t.step?;
                let step = plan.step(step_id)?;
                let mut note = None;
                let choices: Vec<(String, Outcome)> = if t.queued {
                    note = Some("waits for room under the agent cap".to_string());
                    Vec::new()
                } else if t.arrived.is_some() {
                    note = Some("waits at its Join for the other branches".to_string());
                    Vec::new()
                } else if t.merging {
                    vec![
                        ("Merged".into(), Outcome::Pass),
                        ("Didn't merge".into(), Outcome::Fail),
                    ]
                } else if t.asking.is_some() {
                    let StepWork::Human { options, .. } = &step.work else {
                        return None;
                    };
                    let mut c = both(&step.work);
                    c.extend(named(options));
                    c
                } else if jev.contains(&t.id) {
                    // Jev passes at its threshold; the labels say which side
                    // of it each pick is, and the note why there are two.
                    note = Some(format!(
                        "Jev answers how likely the goal is met; the loop passes at {pass_at:.2} or more."
                    ));
                    vec![
                        (format!("Jev: achieved (p ≥ {pass_at:.2})"), Outcome::Pass),
                        (format!("Jev: not yet (p < {pass_at:.2})"), Outcome::Fail),
                    ]
                } else if t.checks.iter().any(|c| c.ok.is_none()) {
                    let StepWork::Check { codes, .. } = &step.work else {
                        return None;
                    };
                    let mut c = both(&step.work);
                    let mut seen = Vec::new();
                    for code in codes {
                        if !seen.contains(&code.outcome) {
                            seen.push(code.outcome.clone());
                            c.push((
                                format!("{} (exit {})", code.outcome, code.code),
                                Outcome::Named(code.outcome.clone()),
                            ));
                        }
                    }
                    c
                } else if !t.active.is_empty() {
                    match &step.work {
                        StepWork::Agent { decides: true, .. } => vec![
                            ("Done".into(), Outcome::Pass),
                            ("Not done".into(), Outcome::Fail),
                        ],
                        StepWork::Agent { .. } => {
                            vec![("Finishes its turn".into(), Outcome::Pass)]
                        }
                        StepWork::Judge { options, .. } => {
                            let mut c = both(&step.work);
                            c.extend(named(options));
                            c
                        }
                        _ => Vec::new(),
                    }
                } else {
                    return None;
                };
                Some(Waiting {
                    token: t.id,
                    lane: t.lane.clone(),
                    step: step_id,
                    title: step.title.clone(),
                    choices,
                    note,
                })
            })
            .collect()
    }

    /// Line of work `token` comes out as `outcome` at the step it waits on.
    pub fn pick(&mut self, token: u32, outcome: &Outcome) {
        let Some(w) = self.waiting().into_iter().find(|w| w.token == token) else {
            return;
        };
        let Some(label) = w
            .choices
            .iter()
            .find(|(_, o)| o == outcome)
            .map(|(l, _)| l.clone())
        else {
            return;
        };
        self.log.push(match &w.lane {
            Some(lane) => format!("{} ({lane}): {label}", w.title),
            None => format!("{}: {label}", w.title),
        });
        let swarm = self.swarm;
        let Some(t) = self.run().and_then(|r| r.token_by(token)).cloned() else {
            return;
        };
        let iteration = self.round();
        let jev = self.jev_tokens().contains(&token);
        let pass_at = self.plan().map_or(crate::jev::PASS_AT, |p| p.jev_pass_at);
        let effects = with_env(|env| {
            let board = &mut self.board;
            if t.merging {
                let Some((step, branches, into_branch)) = self.merges.remove(&token) else {
                    return Vec::new();
                };
                return loops::merge_done(
                    board,
                    MergeReport {
                        swarm,
                        iteration,
                        step,
                        token,
                        branches,
                        into_branch,
                        result: match outcome {
                            Outcome::Pass => Ok(()),
                            _ => Err("a conflict (dry run)".into()),
                        },
                    },
                    env,
                );
            }
            if jev {
                // An answer just past the threshold, either way; the winner
                // (with several candidates) is the first that passed its check.
                let pass = *outcome == Outcome::Pass;
                let p = if pass {
                    pass_at
                } else {
                    (pass_at - 0.01).max(0.0)
                };
                let verdict = loops::Verdict {
                    pass,
                    winner: None,
                    feedback: format!(
                        "Jev judged it {} (dry run: p(achieved) = {p:.2}; passes at {pass_at:.2}).",
                        if pass { "achieved" } else { "not achieved yet" }
                    ),
                    outcome: None,
                };
                return loops::jev_done(board, swarm, iteration, w.step, token, Ok(verdict), env);
            }
            if let Some(target) = t.asking.clone() {
                use crate::model::{FormAnswer, FormResponse};
                let value = match outcome {
                    Outcome::Pass => "pass".to_string(),
                    Outcome::Fail => "fail".to_string(),
                    Outcome::Named(n) => n.clone(),
                };
                let answers =
                    std::iter::once((loops::HUMAN_DECISION.to_string(), FormAnswer::Text(value)))
                        .collect();
                return loops::human_done_at(
                    board,
                    swarm,
                    &target,
                    FormResponse::Accept(answers),
                    env,
                )
                .unwrap_or_default();
            }
            if t.checks.iter().any(|c| c.ok.is_none()) {
                // The step's code for a named outcome, else 0 / 1.
                let code = match outcome {
                    Outcome::Pass => 0,
                    Outcome::Fail => 1,
                    Outcome::Named(n) => board
                        .swarm(swarm)
                        .and_then(|s| s.plan.step(w.step))
                        .and_then(|s| match &s.work {
                            StepWork::Check { codes, .. } => {
                                codes.iter().find(|c| &c.outcome == n).map(|c| c.code)
                            }
                            _ => None,
                        })
                        .unwrap_or(1),
                };
                let mut out = Vec::new();
                for (key, _) in t.checks.iter().enumerate().filter(|(_, c)| c.ok.is_none()) {
                    out.extend(loops::check_done(
                        board,
                        CheckReport {
                            swarm,
                            iteration,
                            step: w.step,
                            token,
                            key,
                            ok: code == 0,
                            code: Some(code),
                            output: format!("(dry run: exit {code})"),
                        },
                        env,
                    ));
                }
                return out;
            }
            // Agents and judges: their turns end with a reply that leads to
            // the outcome.
            let marker = board
                .swarm(swarm)
                .map(|s| s.plan.marker.clone())
                .unwrap_or_default();
            let many = t.candidates.len() > 1;
            for active in &t.active {
                let text = match (active.role, outcome) {
                    (loops::Role::Judge, Outcome::Pass) if many => {
                        "WINNER: 1\nVERDICT: PASS".into()
                    }
                    (loops::Role::Judge, Outcome::Pass) => "VERDICT: PASS".into(),
                    (loops::Role::Judge, Outcome::Fail) => {
                        "VERDICT: FAIL\nFEEDBACK: (dry run)".into()
                    }
                    (loops::Role::Judge, Outcome::Named(n)) => format!("VERDICT: {n}"),
                    (_, Outcome::Pass) => format!("(dry run) {marker}"),
                    _ => "(dry run) not done yet".into(),
                };
                reply(board, &active.target, &text);
            }
            loops::tick(board, env)
        });
        self.absorb(effects);
        // Anything that was waiting for room may have started.
        let more = with_env(|env| loops::tick(&mut self.board, env));
        self.absorb(more);
    }
}

/// End an agent card's turn in the copy with `text`.
fn reply(board: &mut Board, target: &Target, text: &str) {
    board.apply(AgentUpdate::BeginEntry {
        target: target.clone(),
        kind: EntryKind::Message,
    });
    board.apply(AgentUpdate::AppendText {
        target: target.clone(),
        text: text.into(),
    });
    board.apply(AgentUpdate::SetStatus {
        target: target.clone(),
        status: Status::Waiting,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loops::{LoopChange, LoopPlan};
    use serde_json::json;

    /// A board with one swarm running `plan`.
    fn board_with(plan: LoopPlan) -> (Board, SwarmId) {
        let mut board = Board::default();
        let swarm = board.create_swarm("x");
        board.swarm_mut(swarm).unwrap().plan = plan;
        (board, swarm)
    }

    /// Pick `label` wherever it's offered first.
    fn pick(run: &mut DryRun, label: &str) {
        let w = run.waiting();
        let (token, outcome) = w
            .iter()
            .find_map(|w| {
                w.choices
                    .iter()
                    .find(|(l, _)| l == label)
                    .map(|(_, o)| (w.token, o.clone()))
            })
            .unwrap_or_else(|| panic!("no “{label}” in {w:#?}"));
        run.pick(token, &outcome);
    }

    #[test]
    fn a_dry_run_follows_the_picks_through_branches_retries_and_questions() {
        let plan = crate::loop_library::from_json(
            &json!({"steps": [
                {"id": "spec", "kind": "agent", "prompt": "spec"},
                {"id": "split", "kind": "split", "lanes": ["code", "tests"],
                 "exits": {"code": "implement", "tests": "write-tests"}},
                {"id": "implement", "kind": "agent", "prompt": "x", "exits": {"pass": "join"}},
                {"id": "write-tests", "kind": "agent", "prompt": "x", "exits": {"pass": "join"}},
                {"id": "join", "kind": "join", "exits": {"pass": "check", "fail": "spec"}},
                {"id": "check", "kind": "check", "command": "make test",
                 "exits": {"pass": "merge", "fail": {"to": "fix", "max": 1, "then": "decide"}}},
                {"id": "fix", "kind": "agent", "prompt": "x", "exits": {"pass": "check"}},
                {"id": "decide", "kind": "human", "prompt": "go on?",
                 "exits": {"pass": "merge", "fail": "done"}},
                {"id": "merge", "kind": "merge", "exits": {"pass": "done", "fail": "done"}}
            ]}),
            &LoopPlan::default(),
        )
        .unwrap();
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let (board, swarm) = board_with(plan.clone());
        let mut run = DryRun::start(&board, swarm).unwrap();
        assert_eq!(run.steps(), vec![StepId(1)]);
        pick(&mut run, "Finishes its turn");
        // Both branches wait.
        let w = run.waiting();
        assert_eq!(w.len(), 2, "{w:#?}");
        assert!(w.iter().any(|w| w.lane.as_deref() == Some("code")));
        pick(&mut run, "Finishes its turn");
        let w = run.waiting();
        assert!(
            w.iter().any(|w| w.note.is_some()),
            "one waits at the Join: {w:#?}"
        );
        pick(&mut run, "Finishes its turn");
        // Joined: the Join's merge.
        pick(&mut run, "Merged");
        // The check fails once (fix), then again (its cap: you decide).
        pick(&mut run, "Fails");
        assert_eq!(run.steps(), vec![StepId(7)]);
        pick(&mut run, "Finishes its turn");
        pick(&mut run, "Fails");
        assert_eq!(run.waiting()[0].title, "decide");
        pick(&mut run, "You approve");
        pick(&mut run, "Merged");
        assert_eq!(run.finished().as_deref(), Some("done"));
        assert!(run.log.iter().any(|l| l == "check: Fails"), "{:?}", run.log);
        // Nothing reached the real board.
        assert!(board.sessions.is_empty());
        assert!(board.swarm(swarm).unwrap().run.is_none());
    }

    #[test]
    fn a_jev_judge_waits_for_its_answer_at_the_threshold() {
        let mut plan = crate::loop_library::from_json(
            &json!({"steps": [
                {"id": "work", "kind": "agent", "prompt": "x"},
                {"id": "review", "kind": "judge", "exits": {"pass": "done", "fail": "work"}}
            ]}),
            &LoopPlan::default(),
        )
        .unwrap();
        plan.apply(&LoopChange::JudgeWith(loops::JudgeWith::Jev));
        plan.apply(&LoopChange::JevPassAt(0.8));
        plan.apply(&LoopChange::MaxIterations(3));
        let (board, swarm) = board_with(plan);
        let mut run = DryRun::start(&board, swarm).unwrap();
        pick(&mut run, "Finishes its turn");
        // No judge agent: it waits on Jev, offering each side of 0.80.
        let w = run.waiting();
        assert_eq!(w.len(), 1, "{w:#?}");
        assert_eq!(w[0].title, "review");
        // It says why there are two choices and where the line is.
        assert!(
            w[0].note.as_deref().is_some_and(|n| n.contains("0.80")),
            "{w:#?}"
        );
        pick(&mut run, "Jev: not yet (p < 0.80)");
        assert_eq!(run.round(), 2, "fail goes back to work");
        pick(&mut run, "Finishes its turn");
        pick(&mut run, "Jev: achieved (p ≥ 0.80)");
        assert_eq!(run.finished().as_deref(), Some("done"));
    }

    #[test]
    fn named_outcomes_and_problems() {
        let mut plan = crate::loop_library::from_json(
            &json!({"steps": [
                {"id": "work", "kind": "agent", "prompt": "x", "decides": true,
                 "exits": {"fail": "work"}},
                {"id": "review", "kind": "judge", "outcomes": ["needs tests"],
                 "exits": {"pass": "done", "fail": "work", "needs tests": "work"}}
            ]}),
            &LoopPlan::default(),
        )
        .unwrap();
        plan.apply(&LoopChange::MaxIterations(3));
        let (board, swarm) = board_with(plan);
        let mut run = DryRun::start(&board, swarm).unwrap();
        pick(&mut run, "Done");
        pick(&mut run, "needs tests");
        assert_eq!(run.round(), 2, "back to the entry: a new round");
        pick(&mut run, "Done");
        pick(&mut run, "Approved");
        assert_eq!(run.finished().as_deref(), Some("done"));
        // A plan with problems doesn't start.
        let mut broken = LoopPlan::default();
        broken.apply(&LoopChange::Prompt(String::new()));
        broken.steps.clear();
        let (board, swarm) = board_with(broken);
        assert!(DryRun::start(&board, swarm).is_err());
    }
}
