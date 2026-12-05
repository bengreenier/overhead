//! Jev judges: a loop's judge step answered by a Jev (or Jev-compatible)
//! decision model instead of an agent session (loop setting "Judge with").
//!
//! Jev (TypeSafe's "System One" model) takes some state and typed
//! questions and returns typed answers with probabilities, in one HTTPS
//! request: `POST <endpoint>` (default `https://api.typesafe.ai/v1/systemone`)
//! with `{ state, model, questions }`, answered with `{ model, answers,
//! usage }`. Anything serving that contract is Jev-compatible: Ollama (0.35+)
//! serves open decision models such as Kev at `<host>/v1/systemone` with no
//! key, and the jev-cli's "custom" provider points anywhere (`JEV_ENDPOINT`,
//! `JEV_API_KEY`, `JEV_MODEL`). [`JevProvider`] (Settings → Agents, "Jev
//! judge") picks which, with its own default endpoint and model.
//!
//! We ask two questions: did the work achieve the goal (`noul`: the
//! probability of yes), and with several candidates, which is best
//! (`choice`). Jev can't open files, so the state carries the evidence: the
//! goal, each candidate's final message, its check result, and its git
//! changes. Pure except [`ask`].

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::loops::Verdict;

pub const DEFAULT_ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
pub const DEFAULT_MODEL: &str = "jev-latest";
/// Pass when the probability of "yes, achieved" is at least this.
pub const PASS_AT: f64 = 0.5;
/// Jev's per-question context is 32k tokens: keep the state well inside it
/// (~4 characters a token).
const MAX_STATE_CHARS: usize = 100_000;

/// Ollama's default model for Jev-style judging.
pub const OLLAMA_MODEL: &str = "kev:latest";

/// Who answers Jev requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum JevProvider {
    /// TypeSafe's hosted Jev (needs a key).
    #[default]
    TypeSafe,
    /// An open decision model (Kev by default) on this machine's Ollama; no
    /// key. `OLLAMA_HOST` moves it.
    Ollama,
    /// Any Jev-compatible endpoint (`jev_endpoint`); a key is sent if set.
    Custom,
}

impl JevProvider {
    pub const ALL: [JevProvider; 3] = [
        JevProvider::TypeSafe,
        JevProvider::Ollama,
        JevProvider::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            JevProvider::TypeSafe => "TypeSafe (hosted)",
            JevProvider::Ollama => "Ollama (Kev, on this machine)",
            JevProvider::Custom => "Custom endpoint",
        }
    }

    fn default_endpoint(self) -> String {
        match self {
            JevProvider::TypeSafe => DEFAULT_ENDPOINT.into(),
            JevProvider::Ollama => {
                let host = std::env::var("OLLAMA_HOST")
                    .ok()
                    .map(|h| h.trim().trim_end_matches('/').to_string())
                    .filter(|h| !h.is_empty())
                    .unwrap_or_else(|| "http://localhost:11434".into());
                let host = if host.contains("://") {
                    host
                } else {
                    format!("http://{host}")
                };
                format!("{host}/v1/systemone")
            }
            JevProvider::Custom => String::new(),
        }
    }

    fn default_model(self) -> &'static str {
        match self {
            JevProvider::TypeSafe => DEFAULT_MODEL,
            JevProvider::Ollama => OLLAMA_MODEL,
            JevProvider::Custom => "",
        }
    }
}

/// Where and how to reach the judge.
#[derive(Clone, Debug, PartialEq)]
pub struct JevConfig {
    pub provider: JevProvider,
    pub endpoint: String,
    pub model: String,
    pub api_key: Option<String>,
}

impl JevConfig {
    /// From settings (`endpoint` / `model` empty: the provider's), overridden
    /// by the environment the jev-cli uses: `JEV_ENDPOINT`, `JEV_MODEL`, and
    /// the key from `TYPESAFE_API_KEY` or `JEV_API_KEY` (keys never live in
    /// settings files). Settings files from before the provider choice saved
    /// TypeSafe's endpoint and model; those count as unset for the others.
    pub fn resolve(provider: JevProvider, endpoint: &str, model: &str) -> Self {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let pick = |set: &str, typesafe: &str, default: String| {
            let v = set.trim();
            if v.is_empty() || (provider != JevProvider::TypeSafe && v == typesafe) {
                default
            } else {
                v.to_string()
            }
        };
        JevConfig {
            provider,
            endpoint: env("JEV_ENDPOINT")
                .unwrap_or_else(|| pick(endpoint, DEFAULT_ENDPOINT, provider.default_endpoint())),
            model: env("JEV_MODEL")
                .unwrap_or_else(|| pick(model, DEFAULT_MODEL, provider.default_model().into())),
            api_key: env("TYPESAFE_API_KEY").or_else(|| env("JEV_API_KEY")),
        }
    }

    /// Why it can't ask yet (no key for TypeSafe, no endpoint for Custom).
    pub fn missing(&self) -> Option<String> {
        if self.endpoint.trim().is_empty() {
            return Some(
                "No Jev endpoint: set jev_endpoint in settings.toml (or JEV_ENDPOINT), or pick Ollama or TypeSafe in Settings → Loops → Yes/no judge."
                    .into(),
            );
        }
        if self.model.trim().is_empty() {
            return Some("No Jev model: set jev_model in settings.toml (or JEV_MODEL).".into());
        }
        (self.provider == JevProvider::TypeSafe && self.api_key.is_none()).then(|| {
            "No Jev API key: set TYPESAFE_API_KEY (or JEV_API_KEY) in the environment overhead runs in, or judge with Kev on Ollama (Settings → Loops → Yes/no judge)."
                .into()
        })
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
    if let Some(why) = config.missing() {
        return Err(why);
    }
    let ollama = config.provider == JevProvider::Ollama;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut request = agent.post(&config.endpoint);
    // Keys are optional off TypeSafe; send one when it's set.
    if let Some(key) = &config.api_key {
        request = request.header("Authorization", &format!("Bearer {key}"));
    }
    let mut response = request.send_json(body).map_err(|e| {
        let hint = if ollama {
            " Is Ollama running (ollama serve)?"
        } else {
            ""
        };
        format!(
            "Couldn't reach the judge at {}: {e}.{hint}",
            config.endpoint
        )
    })?;
    let status = response.status();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Couldn't read the judge's answer: {e}"))?;
    if !status.is_success() {
        // Ollama says "model 'kev:latest' not found" for a model it doesn't
        // have, and "404 page not found" when it's too old to serve this.
        let hint = match (ollama, text.contains("not found"), text.contains("model")) {
            (true, true, true) => format!(" Pull it first: ollama pull {}", config.model),
            (true, true, false) => " Decision models need Ollama 0.35 or later.".to_string(),
            _ => String::new(),
        };
        return Err(format!(
            "The judge answered {status}: {}{hint}",
            head(&text, 300)
        ));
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
    fn no_key_is_a_clear_error_only_for_typesafe() {
        let config = |provider, endpoint: &str, model: &str| JevConfig {
            provider,
            endpoint: endpoint.into(),
            model: model.into(),
            api_key: None,
        };
        let typesafe = config(JevProvider::TypeSafe, DEFAULT_ENDPOINT, DEFAULT_MODEL);
        let err = ask(&typesafe, &json!({})).unwrap_err();
        assert!(err.contains("TYPESAFE_API_KEY"), "{err}");
        assert_eq!(
            config(
                JevProvider::Ollama,
                "http://localhost:11434/v1/systemone",
                "kev:latest"
            )
            .missing(),
            None,
            "Ollama needs no key"
        );
        assert_eq!(
            config(JevProvider::Custom, "http://x/v1/systemone", "m").missing(),
            None
        );
        assert!(
            config(JevProvider::Custom, "", "m")
                .missing()
                .unwrap()
                .contains("jev_endpoint")
        );
    }

    #[test]
    fn each_provider_has_its_own_defaults() {
        // (Env overrides aside: JEV_ENDPOINT / JEV_MODEL aren't set in tests.)
        if std::env::var("JEV_ENDPOINT").is_ok() || std::env::var("JEV_MODEL").is_ok() {
            return;
        }
        let ollama = JevConfig::resolve(JevProvider::Ollama, "", "");
        assert!(
            ollama.endpoint.ends_with("/v1/systemone"),
            "{}",
            ollama.endpoint
        );
        assert!(ollama.endpoint.starts_with("http"), "{}", ollama.endpoint);
        assert_eq!(ollama.model, "kev:latest");
        // Old settings files saved TypeSafe's values: not Ollama's.
        let old = JevConfig::resolve(JevProvider::Ollama, DEFAULT_ENDPOINT, DEFAULT_MODEL);
        assert_eq!((old.endpoint, old.model), (ollama.endpoint, ollama.model));
        // Yours win.
        let mine = JevConfig::resolve(
            JevProvider::Ollama,
            "http://box:11434/v1/systemone",
            "kev:4b",
        );
        assert_eq!(
            (mine.endpoint.as_str(), mine.model.as_str()),
            ("http://box:11434/v1/systemone", "kev:4b")
        );
        let typesafe = JevConfig::resolve(JevProvider::TypeSafe, "", "");
        assert_eq!(
            (typesafe.endpoint.as_str(), typesafe.model.as_str()),
            (DEFAULT_ENDPOINT, DEFAULT_MODEL)
        );
    }
}
