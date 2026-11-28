//! Jev judges: a loop's judge step answered by a Jev (or Jev-compatible)
//! decision model instead of an agent session (loop setting "Judge with").
//!
//! Jev (TypeSafe's "System One" model) takes some state and typed
//! questions and returns typed answers with probabilities, in one HTTPS
//! request: `POST <endpoint>` (default `https://api.typesafe.ai/v1/systemone`)
//! with `{ state, model, questions }`, answered with `{ model, answers,
//! usage }`. Anything serving that contract is Jev-compatible (the jev-cli's
//! "custom" provider: `JEV_ENDPOINT`, `JEV_API_KEY`, `JEV_MODEL`).
//!
//! We ask two questions: did the work achieve the goal (`noul`: the
//! probability of yes), and with several candidates, which is best
//! (`choice`). Jev can't open files, so the state carries the evidence: the
//! goal, each candidate's final message, its check result, and its git
//! changes. Pure except [`ask`].

use std::time::Duration;

use serde_json::{Value, json};

use crate::loops::Verdict;

pub const DEFAULT_ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
pub const DEFAULT_MODEL: &str = "jev-latest";
/// Pass when the probability of "yes, achieved" is at least this.
pub const PASS_AT: f64 = 0.5;
/// Jev's per-question context is 32k tokens: keep the state well inside it
/// (~4 characters a token).
const MAX_STATE_CHARS: usize = 100_000;

/// Where and how to reach the judge.
#[derive(Clone, Debug, PartialEq)]
pub struct JevConfig {
    pub endpoint: String,
    pub model: String,
    pub api_key: Option<String>,
}

impl JevConfig {
    /// From settings, overridden by the environment the jev-cli uses:
    /// `JEV_ENDPOINT`, `JEV_MODEL`, and the key from `TYPESAFE_API_KEY` or
    /// `JEV_API_KEY` (keys never live in settings files).
    pub fn resolve(endpoint: &str, model: &str) -> Self {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        JevConfig {
            endpoint: env("JEV_ENDPOINT").unwrap_or_else(|| endpoint.to_string()),
            model: env("JEV_MODEL").unwrap_or_else(|| model.to_string()),
            api_key: env("TYPESAFE_API_KEY").or_else(|| env("JEV_API_KEY")),
        }
    }
}

/// One candidate as the judge sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Evidence {
    /// 1-based; 0 when there's only one.
    pub n: u8,
    pub final_message: String,
    /// The check's result, if a check ran: (passed, output).
    pub check: Option<(bool, String)>,
    /// `git status` / diff / log of its worktree.
    pub changes: String,
}

/// The request body.
pub fn request(goal: &str, model: &str, candidates: &[Evidence]) -> Value {
    let many = candidates.len() > 1;
    let mut state = format!("Goal: {}\n", goal.trim());
    let share = MAX_STATE_CHARS / candidates.len().max(1);
    for c in candidates {
        let mut part = String::new();
        if many {
            part.push_str(&format!("\n=== Candidate {} ===\n", c.n));
        } else {
            part.push_str("\n=== The attempt ===\n");
        }
        part.push_str(&format!("Its final message:\n{}\n", c.final_message.trim()));
        if let Some((ok, output)) = &c.check {
            part.push_str(&format!(
                "Check: {}\n{}\n",
                if *ok { "passed" } else { "FAILED" },
                tail(output, 3000)
            ));
        }
        if !c.changes.trim().is_empty() {
            part.push_str(&format!("Changes:\n{}\n", c.changes.trim()));
        }
        state.push_str(&head(&part, share));
    }
    let mut questions = serde_json::Map::new();
    questions.insert(
        "pass".into(),
        json!({
            "type": "noul",
            "instructions": if many {
                "Does the best candidate fully achieve the goal?"
            } else {
                "Does this attempt fully achieve the goal?"
            },
            "criteria": {
                "true": "The goal is fully achieved: the changes do what it asks, and nothing it asks for is missing or broken.",
                "false": "Something the goal asks for is missing, wrong, or broken, or there's no evidence it was done."
            }
        }),
    );
    if many {
        let options: serde_json::Map<String, Value> = candidates
            .iter()
            .map(|c| (c.n.to_string(), Value::String(format!("Candidate {}", c.n))))
            .collect();
        questions.insert(
            "winner".into(),
            json!({
                "type": "choice",
                "instructions": "Which candidate best achieves the goal?",
                "criteria": options,
            }),
        );
    }
    json!({ "state": state, "model": model, "questions": questions })
}

/// The verdict from a response: pass when p(achieved) >= `pass_at`.
pub fn verdict(response: &Value, many: bool, pass_at: f64) -> Result<Verdict, String> {
    let answers = response.get("answers").ok_or_else(|| {
        format!(
            "No answers in the judge's response: {}",
            head(&response.to_string(), 300)
        )
    })?;
    let p = answers["pass"]["noul"]
        .as_f64()
        .ok_or("The judge didn't answer whether it passed.")?;
    let pass = p >= pass_at;
    let mut winner = None;
    let mut feedback = format!(
        "Jev judged it {} (p(achieved) = {p:.2}; passes at {pass_at:.2}).",
        if pass { "achieved" } else { "not achieved yet" }
    );
    if many {
        let choice = answers["winner"]["choice"].as_str();
        winner = choice.and_then(|c| c.parse::<u8>().ok());
        if let Some(n) = winner {
            let conf = answers["winner"]["confidence"].as_f64().unwrap_or(0.);
            feedback.push_str(&format!(" Best: candidate {n} (confidence {conf:.2})."));
        }
    }
    if !pass {
        feedback.push_str(
            " It saw the goal, the final message, the check and the git changes; \
             make sure the changes do everything the goal asks.",
        );
    }
    Ok(Verdict {
        pass,
        winner,
        feedback,
        outcome: None,
    })
}

/// Ask the judge (blocking; run it off the UI thread).
pub fn ask(config: &JevConfig, body: &Value) -> Result<Value, String> {
    let Some(key) = &config.api_key else {
        return Err(
            "No Jev API key: set TYPESAFE_API_KEY (or JEV_API_KEY) in the environment overhead runs in."
                .into(),
        );
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut response = agent
        .post(&config.endpoint)
        .header("Authorization", &format!("Bearer {key}"))
        .send_json(body)
        .map_err(|e| format!("Couldn't reach the judge at {}: {e}", config.endpoint))?;
    let status = response.status();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Couldn't read the judge's answer: {e}"))?;
    if !status.is_success() {
        return Err(format!("The judge answered {status}: {}", head(&text, 300)));
    }
    serde_json::from_str(&text).map_err(|e| format!("The judge's answer isn't JSON: {e}"))
}

fn head(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[cut]", &s[..end])
}

fn tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("[cut]…{}", &s[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(n: u8, msg: &str) -> Evidence {
        Evidence {
            n,
            final_message: msg.into(),
            check: Some((n != 2, "3 passed".into())),
            changes: format!(" M src/lib.rs\n+fn answer() -> u32 {{ {n} }}"),
        }
    }

    #[test]
    fn one_attempt_asks_only_whether_it_passed() {
        let body = request("make tests pass", "jev-latest", &[evidence(0, "Done.")]);
        assert_eq!(body["model"], "jev-latest");
        let state = body["state"].as_str().unwrap();
        assert!(state.contains("Goal: make tests pass"));
        assert!(state.contains("Its final message:\nDone."));
        assert!(state.contains("Check: passed") && state.contains("+fn answer()"));
        assert_eq!(body["questions"]["pass"]["type"], "noul");
        assert!(body["questions"].get("winner").is_none());
    }

    #[test]
    fn several_candidates_also_ask_which_is_best() {
        let body = request("x", "m", &[evidence(1, "a"), evidence(2, "b")]);
        let winner = &body["questions"]["winner"];
        assert_eq!(winner["type"], "choice");
        assert_eq!(winner["criteria"]["2"], "Candidate 2");
        let state = body["state"].as_str().unwrap();
        assert!(state.contains("=== Candidate 2 ===") && state.contains("Check: FAILED"));
    }

    #[test]
    fn huge_evidence_is_cut_to_fit() {
        let mut big = evidence(0, "done");
        big.changes = "x".repeat(MAX_STATE_CHARS * 3);
        let body = request("g", "m", &[big]);
        assert!(body["state"].as_str().unwrap().len() < MAX_STATE_CHARS + 500);
    }

    #[test]
    fn answers_become_a_verdict() {
        let response = json!({
            "model": "jev-1.14.0",
            "answers": {
                "pass": {"type": "noul", "noul": 0.82},
                "winner": {"type": "choice", "choice": "2", "confidence": 0.7,
                           "probabilities": {"1": 0.3, "2": 0.7}}
            },
            "usage": {"input_tokens": 900, "output_tokens": 0}
        });
        let v = verdict(&response, true, PASS_AT).unwrap();
        // A stricter loop: the same answer doesn't pass.
        assert!(!verdict(&response, true, 0.9).unwrap().pass);
        assert!(v.pass);
        assert_eq!(v.winner, Some(2));
        assert!(v.feedback.contains("0.82") && v.feedback.contains("candidate 2"));

        let fail = json!({"answers": {"pass": {"type": "noul", "noul": 0.2}}});
        let v = verdict(&fail, false, PASS_AT).unwrap();
        assert!(!v.pass && v.winner.is_none());
        assert!(v.feedback.contains("not achieved"));

        assert!(verdict(&json!({"error": "bad key"}), false, PASS_AT).is_err());
    }

    #[test]
    fn no_key_is_a_clear_error() {
        let config = JevConfig {
            endpoint: DEFAULT_ENDPOINT.into(),
            model: DEFAULT_MODEL.into(),
            api_key: None,
        };
        let err = ask(&config, &json!({})).unwrap_err();
        assert!(err.contains("TYPESAFE_API_KEY"), "{err}");
    }
}
