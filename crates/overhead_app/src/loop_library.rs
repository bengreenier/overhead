//! Saved loops: loop plans kept as TOML files so they can start swarms on
//! any board, shared through the repo, and built by agents.
//!
//! - **Where**: your own in `<data dir>/loops/` ([`Source::Mine`]), the
//!   team's in the repo's `.overhead/loops/` ([`Source::Repo`], committed
//!   with the code), and the three built-in templates ([`Source::BuiltIn`],
//!   read-only).
//! - **Format**: `name`, `description` and a `[plan]` table: the same
//!   `LoopPlan` a board saves. A file with just a plan's fields loads too
//!   (named after the file). Check-command approvals never travel with a
//!   template: whoever runs it approves its commands.
//! - **Agents** read and write loops as a small JSON graph ([`to_json`] /
//!   [`from_json`]): steps with string ids, a `kind`, its settings, and
//!   `exits` mapping outcomes to step ids or `"done"`.
//!
//! Pure except the file reads and writes ([`list`], [`save`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::loops::{
    Carry, CodeOutcome, Exit, JoinWait, LoopChange, LoopPlan, LoopTemplate, Next, Outcome, Step,
    StepId, StepWork,
};

/// Where a saved loop lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    BuiltIn,
    /// Yours: the data dir, on every board.
    Mine,
    /// The repo's `.overhead/loops/`, shared with whoever has the repo.
    Repo,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::BuiltIn => "built in",
            Source::Mine => "yours",
            Source::Repo => "this repo",
        }
    }

    /// The word agents use for it (`list_loop_templates`).
    pub fn key(self) -> &'static str {
        match self {
            Source::BuiltIn => "built_in",
            Source::Mine => "mine",
            Source::Repo => "repo",
        }
    }
}

/// A saved loop file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedLoop {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub plan: LoopPlan,
}

/// One loop you can start a swarm from.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub description: String,
    pub source: Source,
    /// Its file (`None`: built in).
    pub path: Option<PathBuf>,
    pub plan: LoopPlan,
}

impl Entry {
    /// "Spec → Split (code ‖ tests) → Join → Check → Merge".
    pub fn outline(&self) -> String {
        outline(&self.plan)
    }
}

/// Where your own saved loops go.
pub fn mine_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("loops")
}

/// Where a repo's shared loops go.
pub fn repo_dir(repo: &Path) -> PathBuf {
    repo.join(".overhead").join("loops")
}

/// The three templates, as loops to start from.
pub fn built_ins() -> Vec<Entry> {
    LoopTemplate::ALL
        .into_iter()
        .map(|t| {
            let mut plan = LoopPlan::default();
            plan.apply(&LoopChange::Template(t));
            plan.normalize();
            Entry {
                name: t.label().to_string(),
                description: t.description().to_string(),
                source: Source::BuiltIn,
                path: None,
                plan,
            }
        })
        .collect()
}

/// Every loop to start from: built-ins, then yours, then the repo's (each
/// sorted by name). Files that don't parse come back as errors ("file:
/// why"), not entries.
pub fn list(data_dir: Option<&Path>, repo: Option<&Path>) -> (Vec<Entry>, Vec<String>) {
    let mut entries = built_ins();
    let mut errors = Vec::new();
    let dirs = [
        (Source::Mine, data_dir.map(mine_dir)),
        (Source::Repo, repo.map(repo_dir)),
    ];
    for (source, dir) in dirs {
        let Some(dir) = dir else { continue };
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut found: Vec<Entry> = Vec::new();
        for path in read.flatten().map(|e| e.path()) {
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|text| from_toml(&text, &stem))
            {
                Ok(saved) => found.push(Entry {
                    name: saved.name,
                    description: saved.description,
                    source,
                    path: Some(path),
                    plan: saved.plan,
                }),
                Err(e) => errors.push(format!("{}: {e}", path.display())),
            }
        }
        found.sort_by_key(|e| e.name.to_lowercase());
        entries.extend(found);
    }
    (entries, errors)
}

/// The loop called `name` (any case; `-`, `_` and spaces alike), preferring
/// `source` when given. Yours win over the repo's, which win over built-ins
/// with the same name.
pub fn find<'a>(entries: &'a [Entry], name: &str, source: Option<Source>) -> Option<&'a Entry> {
    let key = slug(name);
    let matching = entries
        .iter()
        .filter(|e| source.is_none_or(|s| e.source == s))
        .filter(|e| slug(&e.name) == key || builtin_key(e) == Some(key.as_str()));
    let rank = |e: &&Entry| match e.source {
        Source::Mine => 0,
        Source::Repo => 1,
        Source::BuiltIn => 2,
    };
    matching.min_by_key(rank)
}

/// Built-ins also answer to the names agents already use.
fn builtin_key(entry: &Entry) -> Option<&'static str> {
    if entry.source != Source::BuiltIn {
        return None;
    }
    Some(match entry.plan.template {
        LoopTemplate::Ralph => "ralph",
        LoopTemplate::BestOfN => "best-of-n",
        LoopTemplate::ImplementReview => "implement-review",
        LoopTemplate::Custom => return None,
    })
}

/// A file name for `name`: lowercase letters, digits and `-`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// What gets saved: the plan without this swarm's approvals or edit count.
fn portable(plan: &LoopPlan) -> LoopPlan {
    let mut plan = plan.clone();
    plan.approved.clear();
    plan.rev = 0;
    plan
}

/// A loop as a TOML file.
pub fn to_toml(name: &str, description: &str, plan: &LoopPlan) -> Result<String, String> {
    toml::to_string(&SavedLoop {
        name: name.trim().to_string(),
        description: description.trim().to_string(),
        plan: portable(plan),
    })
    .map_err(|e| format!("couldn't write the loop as TOML: {e}"))
}

/// A loop from TOML: a saved loop, or just a plan's fields (then named
/// `fallback_name`). Approvals in the file are dropped.
pub fn from_toml(text: &str, fallback_name: &str) -> Result<SavedLoop, String> {
    let value: toml::Value = toml::from_str(text).map_err(|e| format!("not TOML: {e}"))?;
    let mut saved = if value.get("plan").is_some() {
        value
            .try_into::<SavedLoop>()
            .map_err(|e| format!("not a saved loop: {e}"))?
    } else {
        let plan: LoopPlan = value
            .try_into()
            .map_err(|e| format!("not a loop plan: {e}"))?;
        SavedLoop {
            name: fallback_name.to_string(),
            description: String::new(),
            plan,
        }
    };
    if saved.name.trim().is_empty() {
        saved.name = fallback_name.to_string();
    }
    saved.plan = portable(&saved.plan);
    saved.plan.normalize();
    if saved.plan.steps.is_empty() {
        return Err("the loop has no steps".into());
    }
    Ok(saved)
}

/// Save a loop as `<dir>/<slug>.toml` (replacing one of the same name).
pub fn save(dir: &Path, name: &str, description: &str, plan: &LoopPlan) -> Result<PathBuf, String> {
    let file = slug(name);
    if file.is_empty() {
        return Err("give the loop a name with letters or digits".into());
    }
    let text = to_toml(name, description, plan)?;
    std::fs::create_dir_all(dir).map_err(|e| format!("couldn't create {}: {e}", dir.display()))?;
    let path = dir.join(format!("{file}.toml"));
    std::fs::write(&path, text).map_err(|e| format!("couldn't write {}: {e}", path.display()))?;
    Ok(path)
}

/// "Spec → Split (code ‖ tests) → Join → Check": the steps in order, with
/// a Split's branches.
pub fn outline(plan: &LoopPlan) -> String {
    plan.steps
        .iter()
        .map(|s| match &s.work {
            StepWork::Split { lanes } => format!("{} ({})", s.title, lanes.join(" ‖ ")),
            StepWork::Agent { workers, .. } if *workers > 1 => format!("{} ×{workers}", s.title),
            _ => s.title.clone(),
        })
        .collect::<Vec<_>>()
        .join(" → ")
}

// --- The JSON graph agents read and write -----------------------------------

/// The ids agents see: each step's title as a name ("Write tests" →
/// "write-tests"), made unique.
fn json_ids(plan: &LoopPlan) -> BTreeMap<StepId, String> {
    let mut ids = BTreeMap::new();
    let mut used: Vec<String> = Vec::new();
    for step in &plan.steps {
        let base = match slug(&step.title) {
            s if s.is_empty() || s == "done" => format!("step-{}", step.id.0),
            s => s,
        };
        let mut id = base.clone();
        let mut n = 2;
        while used.contains(&id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        used.push(id.clone());
        ids.insert(step.id, id);
    }
    ids
}

fn outcome_key(o: &Outcome) -> String {
    match o {
        Outcome::Pass => "pass".into(),
        Outcome::Fail => "fail".into(),
        Outcome::Named(n) => n.clone(),
    }
}

/// A loop's steps as the JSON graph agents use: `{"steps": [...]}`. The
/// first step is the entry.
pub fn to_json(plan: &LoopPlan) -> Value {
    let ids = json_ids(plan);
    let to = |n: &Next| match n {
        Next::Finish => "done".to_string(),
        Next::Step(id) => ids.get(id).cloned().unwrap_or_else(|| "done".into()),
    };
    let steps: Vec<Value> = plan
        .steps
        .iter()
        .map(|s| {
            let mut o = Map::new();
            o.insert("id".into(), json!(ids[&s.id]));
            o.insert("title".into(), json!(s.title));
            match &s.work {
                StepWork::Agent {
                    prompt,
                    workers,
                    carry,
                    decides,
                } => {
                    o.insert("kind".into(), json!("agent"));
                    o.insert("prompt".into(), json!(prompt));
                    if *workers > 1 {
                        o.insert("workers".into(), json!(workers));
                    }
                    if *carry != Carry::Fresh {
                        o.insert("carry".into(), json!(carry_key(*carry)));
                    }
                    if *decides {
                        o.insert("decides".into(), json!(true));
                    }
                }
                StepWork::Judge { prompt, options } => {
                    o.insert("kind".into(), json!("judge"));
                    o.insert("prompt".into(), json!(prompt));
                    if !options.is_empty() {
                        o.insert("outcomes".into(), json!(options));
                    }
                }
                StepWork::Check { command, codes } => {
                    o.insert("kind".into(), json!("check"));
                    o.insert("command".into(), json!(command));
                    if !codes.is_empty() {
                        let map: Map<String, Value> = codes
                            .iter()
                            .map(|c| (c.code.to_string(), json!(c.outcome)))
                            .collect();
                        o.insert("codes".into(), Value::Object(map));
                    }
                }
                StepWork::Human { prompt, options } => {
                    o.insert("kind".into(), json!("human"));
                    o.insert("prompt".into(), json!(prompt));
                    if !options.is_empty() {
                        o.insert("outcomes".into(), json!(options));
                    }
                }
                StepWork::Merge => {
                    o.insert("kind".into(), json!("merge"));
                }
                StepWork::Split { lanes } => {
                    o.insert("kind".into(), json!("split"));
                    o.insert("lanes".into(), json!(lanes));
                }
                StepWork::Join { wait } => {
                    o.insert("kind".into(), json!("join"));
                    o.insert(
                        "wait".into(),
                        json!(match wait {
                            JoinWait::All => "all",
                            JoinWait::Any => "any",
                            JoinWait::First => "first",
                        }),
                    );
                }
            }
            if let Some(m) = &s.model {
                o.insert("model".into(), json!(m));
            }
            if let Some(m) = s.mode {
                o.insert("mode".into(), json!(mode_key(m)));
            }
            if let Some(t) = s.timeout {
                o.insert("timeout_minutes".into(), json!(t));
            }
            let exits: Map<String, Value> = s
                .outcomes()
                .iter()
                .filter_map(|outcome| {
                    let e = s.exit(outcome)?;
                    let v = match e.max {
                        None => json!(to(&e.to)),
                        Some(max) => json!({
                            "to": to(&e.to),
                            "max": max,
                            "then": to(&e.fallback().unwrap_or(Next::Finish)),
                        }),
                    };
                    Some((outcome_key(outcome), v))
                })
                .collect();
            o.insert("exits".into(), Value::Object(exits));
            Value::Object(o)
        })
        .collect();
    json!({ "steps": steps })
}

fn carry_key(c: Carry) -> &'static str {
    match c {
        Carry::Fresh => "fresh",
        Carry::SameBranch => "same_branch",
        Carry::ForkPrevious => "fork_previous",
    }
}

fn mode_key(m: crate::settings::AgentMode) -> &'static str {
    use crate::settings::AgentMode;
    match m {
        AgentMode::Manual => "ask_first",
        AgentMode::AcceptEdits => "accept_edits",
        AgentMode::Plan => "plan",
        AgentMode::Auto => "auto",
    }
}

/// How the graph's fields read to an agent (for errors and the tool's
/// description).
pub const JSON_HELP: &str = "steps: a list; the first is where each round starts. Each step: \
    id (unique), kind (agent | judge | check | human | merge | split | join), title (optional; \
    prompts refer to results as {{title.reply}} etc.), and exits: {outcome: step id or \"done\"}, \
    or {outcome: {to, max, then}} for a retry limit per round. pass defaults to the next step \
    (done after the last), fail to done (stops the run). agent: prompt, workers (≥2: parallel \
    candidates in worktrees), carry (fresh | same_branch | fork_previous), decides (pass only \
    when a reply has the done marker). judge: prompt, outcomes (named verdicts besides pass / \
    fail, each needs an exit). check: command (exit 0 passes), codes {\"2\": \"flaky\"} \
    (named outcomes), timeout_minutes. human: prompt (asked on the latest work's card), \
    outcomes. merge: merges the work into the checkout the run started from. split: lanes \
    (branch names, ≥2), exits {lane: first step of that branch}; each branch runs in its own \
    worktree until its Join. join: wait (all | any | first), exits pass / fail. Any step: \
    model, mode (ask_first | accept_edits | plan | auto).";

/// A loop's steps from the JSON graph agents write (see [`JSON_HELP`]),
/// on top of `base` (its prompt, guards and other settings stay). The
/// result is Custom; it may still have problems (`LoopPlan::problems`).
pub fn from_json(graph: &Value, base: &LoopPlan) -> Result<LoopPlan, String> {
    let steps = graph
        .get("steps")
        .or(Some(graph).filter(|g| g.is_array()))
        .and_then(Value::as_array)
        .ok_or("Pass the loop as {\"steps\": [...]}.")?;
    if steps.is_empty() {
        return Err("A loop needs at least one step.".into());
    }
    if steps.len() > 200 {
        return Err("A loop can have at most 200 steps.".into());
    }
    // String ids → StepIds, in order.
    let mut ids: Vec<String> = Vec::new();
    for (i, s) in steps.iter().enumerate() {
        let id = s
            .get("id")
            .and_then(|v| match v {
                Value::String(s) => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .ok_or(format!("Step {} has no id.", i + 1))?;
        if id.eq_ignore_ascii_case("done") {
            return Err("\"done\" means the end of the loop; give that step another id.".into());
        }
        if ids.contains(&id) {
            return Err(format!("Two steps have the id \"{id}\"."));
        }
        ids.push(id);
    }
    let sid = |i: usize| StepId((i + 1) as u8);
    let resolve = |name: &str, from: &str| -> Result<Next, String> {
        if name.trim().eq_ignore_ascii_case("done") {
            return Ok(Next::Finish);
        }
        ids.iter()
            .position(|id| id == name.trim())
            .map(|i| Next::Step(sid(i)))
            .ok_or(format!(
                "\"{from}\" leads to \"{name}\", which isn't a step id (or \"done\")."
            ))
    };
    let mut out = Vec::new();
    for (i, s) in steps.iter().enumerate() {
        let id = &ids[i];
        let field = |k: &str| s.get(k);
        let text = |k: &str| field(k).and_then(Value::as_str).map(str::to_string);
        let names = |k: &str| -> Result<Vec<String>, String> {
            match field(k) {
                None | Some(Value::Null) => Ok(Vec::new()),
                Some(Value::Array(a)) => a
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .ok_or(format!("\"{id}\": `{k}` must be a list of names."))
                    })
                    .collect(),
                _ => Err(format!("\"{id}\": `{k}` must be a list of names.")),
            }
        };
        let kind = text("kind").unwrap_or_default().to_ascii_lowercase();
        let work = match kind.as_str() {
            "agent" => StepWork::Agent {
                prompt: text("prompt")
                    .filter(|p| !p.trim().is_empty())
                    .ok_or(format!("Agent step \"{id}\" needs a prompt."))?,
                workers: field("workers")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .clamp(1, 8) as u8,
                carry: match text("carry").as_deref().map(|c| c.replace(['-', ' '], "_")) {
                    None => Carry::Fresh,
                    Some(c) => match c.as_str() {
                        "fresh" => Carry::Fresh,
                        "same_branch" => Carry::SameBranch,
                        "fork_previous" => Carry::ForkPrevious,
                        _ => {
                            return Err(format!(
                                "\"{id}\": carry is fresh, same_branch or fork_previous."
                            ));
                        }
                    },
                },
                decides: field("decides").and_then(Value::as_bool).unwrap_or(false),
            },
            "judge" => StepWork::Judge {
                prompt: text("prompt").unwrap_or_else(|| crate::loops::DEFAULT_JUDGE_PROMPT.into()),
                options: names("outcomes")?,
            },
            "check" => StepWork::Check {
                command: text("command")
                    .filter(|c| !c.trim().is_empty())
                    .ok_or(format!("Check step \"{id}\" needs a command."))?,
                codes: match field("codes") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Object(m)) => m
                        .iter()
                        .map(|(code, name)| {
                            Ok(CodeOutcome {
                                code: code.trim().parse().ok().filter(|c: &i32| *c != 0).ok_or(
                                    format!("\"{id}\": codes are exit codes other than 0."),
                                )?,
                                outcome: name
                                    .as_str()
                                    .map(|n| n.trim().to_string())
                                    .filter(|n| !n.is_empty())
                                    .ok_or(format!("\"{id}\": each code names an outcome."))?,
                            })
                        })
                        .collect::<Result<_, String>>()?,
                    _ => return Err(format!("\"{id}\": codes is {{\"2\": \"flaky\"}}.")),
                },
            },
            "human" => StepWork::Human {
                prompt: text("prompt").unwrap_or_else(|| crate::loops::DEFAULT_HUMAN_PROMPT.into()),
                options: names("outcomes")?,
            },
            "merge" => StepWork::Merge,
            "split" => {
                let mut lanes = names("lanes")?;
                if lanes.is_empty()
                    && let Some(Value::Object(exits)) = field("exits")
                {
                    lanes = exits.keys().cloned().collect();
                }
                if lanes.len() < 2 {
                    return Err(format!(
                        "Split \"{id}\" needs at least two lanes, each with an exit to its first step."
                    ));
                }
                StepWork::Split { lanes }
            }
            "join" => StepWork::Join {
                wait: match text("wait").as_deref().unwrap_or("all") {
                    "all" => JoinWait::All,
                    "any" => JoinWait::Any,
                    "first" => JoinWait::First,
                    _ => return Err(format!("Join \"{id}\": wait is all, any or first.")),
                },
            },
            "" => return Err(format!("Step \"{id}\" has no kind.")),
            other => {
                return Err(format!(
                    "Step \"{id}\": unknown kind \"{other}\" (agent, judge, check, human, merge, split or join)."
                ));
            }
        };
        let title = text("title")
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| id.clone());
        let next_default = if i + 1 < steps.len() {
            Next::Step(sid(i + 1))
        } else {
            Next::Finish
        };
        let mut step = Step::new(sid(i), title, work, next_default, Next::Finish);
        // Splits have one exit per lane instead of pass / fail.
        if matches!(step.work, StepWork::Split { .. }) {
            step.exits.clear();
        }
        let exits = match field("exits") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(m)) => m.clone(),
            _ => return Err(format!("\"{id}\": exits is {{outcome: step id}}.")),
        };
        for (outcome, v) in &exits {
            let outcome = match outcome.trim().to_ascii_lowercase().as_str() {
                "pass" => Outcome::Pass,
                "fail" => Outcome::Fail,
                _ => Outcome::Named(outcome.trim().to_string()),
            };
            let exit = match v {
                Value::String(to) => Exit::new(outcome.clone(), resolve(to, id)?),
                Value::Object(o) => {
                    let to = o
                        .get("to")
                        .and_then(Value::as_str)
                        .ok_or(format!("\"{id}\": an exit object needs `to`."))?;
                    Exit {
                        outcome: outcome.clone(),
                        to: resolve(to, id)?,
                        max: o
                            .get("max")
                            .and_then(Value::as_u64)
                            .map(|m| m.clamp(1, 1000) as u32),
                        then: o
                            .get("then")
                            .and_then(Value::as_str)
                            .map(|t| resolve(t, id))
                            .transpose()?,
                    }
                }
                _ => {
                    return Err(format!(
                        "\"{id}\": each exit is a step id or {{to, max, then}}."
                    ));
                }
            };
            match step.exits.iter_mut().find(|e| e.outcome == outcome) {
                Some(e) => *e = exit,
                None => step.exits.push(exit),
            }
        }
        if let Some(m) = text("model").filter(|m| !m.trim().is_empty() && m != "default") {
            step.model = Some(m);
        }
        if let Some(m) = text("mode") {
            use crate::settings::AgentMode;
            step.mode = Some(
                match m.to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
                    "ask_first" | "manual" | "default" => AgentMode::Manual,
                    "accept_edits" => AgentMode::AcceptEdits,
                    "plan" => AgentMode::Plan,
                    "auto" => AgentMode::Auto,
                    _ => {
                        return Err(format!(
                            "\"{id}\": mode is ask_first, accept_edits, plan or auto."
                        ));
                    }
                },
            );
        }
        if let Some(t) = field("timeout_minutes").and_then(Value::as_u64) {
            step.timeout = Some(t.min(24 * 60) as u32);
        }
        out.push(step);
    }
    let mut plan = base.clone();
    plan.template = LoopTemplate::Custom;
    plan.steps = out;
    plan.rev = plan.rev.wrapping_add(1);
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "overhead-loops-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// The plan doc's example: spec, then implement ‖ tests, joined,
    /// checked (retried up to 3 times, then you decide), reviewed, merged.
    fn example() -> Value {
        json!({"steps": [
            {"id": "spec", "kind": "agent", "prompt": "Write a spec for {{goal}}."},
            {"id": "split", "kind": "split", "lanes": ["code", "tests"],
             "exits": {"code": "implement", "tests": "write-tests"}},
            {"id": "implement", "kind": "agent", "prompt": "Implement {{spec.reply}}.",
             "exits": {"pass": "join"}},
            {"id": "write-tests", "kind": "agent", "title": "Write tests",
             "prompt": "Write tests for {{spec.reply}}.", "exits": {"pass": "join"}},
            {"id": "join", "kind": "join", "exits": {"pass": "check", "fail": "spec"}},
            {"id": "check", "kind": "check", "command": "cargo test",
             "exits": {"pass": "review", "fail": {"to": "fix", "max": 3, "then": "decide"}}},
            {"id": "fix", "kind": "agent", "prompt": "Fix: {{check.output}}", "exits": {"pass": "check"}},
            {"id": "decide", "kind": "human", "prompt": "The check keeps failing.",
             "exits": {"pass": "review", "fail": "done"}},
            {"id": "review", "kind": "judge", "outcomes": ["needs tests"],
             "exits": {"pass": "merge", "fail": "implement", "needs tests": "write-tests"}},
            {"id": "merge", "kind": "merge", "exits": {"pass": "done", "fail": "done"}}
        ]})
    }

    #[test]
    fn the_example_graph_builds_and_has_no_problems() {
        let plan = from_json(&example(), &LoopPlan::default()).unwrap();
        assert_eq!(plan.template, LoopTemplate::Custom);
        assert_eq!(plan.steps.len(), 10);
        let problems = plan.problems();
        // The review's fail goes into a branch from outside it.
        assert!(
            problems.iter().all(|p| p.contains("from outside")),
            "{problems:?}"
        );
        let mut fixed = example();
        fixed["steps"][8]["exits"] =
            json!({"pass": "merge", "fail": "spec", "needs tests": "spec"});
        let plan = from_json(&fixed, &LoopPlan::default()).unwrap();
        assert!(plan.problems().is_empty(), "{:?}", plan.problems());
        let check = &plan.steps[5];
        let fail = check.exit(&Outcome::Fail).unwrap();
        assert_eq!(fail.max, Some(3));
        assert_eq!(fail.fallback(), Some(Next::Step(StepId(8))));
        assert_eq!(plan.steps[3].title, "Write tests");
        // Round trip through what agents read.
        let again = from_json(&to_json(&plan), &LoopPlan::default()).unwrap();
        assert_eq!(again.steps, plan.steps);
    }

    #[test]
    fn graph_mistakes_are_explained() {
        let base = LoopPlan::default();
        let err = |g: Value| from_json(&g, &base).unwrap_err();
        assert!(err(json!({})).contains("steps"));
        assert!(err(json!({"steps": [{"kind": "agent", "prompt": "x"}]})).contains("no id"));
        assert!(err(json!({"steps": [{"id": "a", "kind": "wizard"}]})).contains("unknown kind"));
        assert!(err(json!({"steps": [{"id": "a", "kind": "agent"}]})).contains("needs a prompt"));
        assert!(
            err(json!({"steps": [{"id": "a", "kind": "agent", "prompt": "x", "exits": {"pass": "b"}}]}))
                .contains("isn't a step id")
        );
        assert!(
            err(json!({"steps": [{"id": "a", "kind": "split", "lanes": ["x"]}]}))
                .contains("two lanes")
        );
        // Defaults: pass to the next step, the last to done; fail stops.
        let plan = from_json(
            &json!([
                {"id": "a", "kind": "agent", "prompt": "x"},
                {"id": "b", "kind": "check", "command": "true", "mode": "auto"}
            ]),
            &base,
        )
        .unwrap();
        assert_eq!(
            plan.steps[0].next(&Outcome::Pass),
            Some(Next::Step(StepId(2)))
        );
        assert_eq!(plan.steps[1].next(&Outcome::Pass), Some(Next::Finish));
        assert_eq!(plan.steps[1].next(&Outcome::Fail), Some(Next::Finish));
        assert_eq!(plan.steps[1].mode, Some(crate::settings::AgentMode::Auto));
    }

    #[test]
    fn saved_loops_round_trip_without_approvals_and_list_beside_built_ins() {
        let data = temp_dir("data");
        let repo = temp_dir("repo");
        let mut plan = from_json(&example(), &LoopPlan::default()).unwrap();
        plan.approved.push("cargo test".into());
        plan.guards.max_iterations = 7;
        let path = save(&mine_dir(&data), "Spec ‖ build", "my loop", &plan).unwrap();
        assert!(path.ends_with("loops/spec-build.toml"), "{path:?}");
        std::fs::create_dir_all(repo_dir(&repo)).unwrap();
        // A bare plan file (as a board stores it) loads too, named by file.
        let mut bare = LoopPlan::default();
        bare.apply(&LoopChange::Template(LoopTemplate::BestOfN));
        bare.normalize();
        std::fs::write(
            repo_dir(&repo).join("team-best.toml"),
            toml::to_string(&bare).unwrap(),
        )
        .unwrap();
        std::fs::write(repo_dir(&repo).join("broken.toml"), "steps = 3").unwrap();
        let (entries, errors) = list(Some(&data), Some(&repo));
        assert_eq!(errors.len(), 1, "{errors:?}");
        let names: Vec<(&str, Source)> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.source))
            .collect();
        assert_eq!(
            names,
            vec![
                ("Repeat until done", Source::BuiltIn),
                ("Best-of-N", Source::BuiltIn),
                ("Implement ↔ Review", Source::BuiltIn),
                ("Spec ‖ build", Source::Mine),
                ("team-best", Source::Repo),
            ]
        );
        let mine = find(&entries, "spec-build", None).unwrap();
        assert!(mine.plan.approved.is_empty(), "approvals don't travel");
        assert_eq!(mine.plan.steps, plan.steps);
        assert_eq!(mine.plan.guards.max_iterations, 7);
        assert_eq!(mine.description, "my loop");
        assert_eq!(
            find(&entries, "best_of_n", None).unwrap().source,
            Source::BuiltIn
        );
        assert_eq!(
            find(&entries, "Team Best", None).unwrap().plan.workers,
            bare.workers
        );
        assert!(
            mine.outline()
                .starts_with("spec → split (code ‖ tests) → implement")
        );
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&repo);
    }
}
