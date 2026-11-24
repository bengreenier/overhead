//! Agent forms (ACP elicitation) <-> [`QuestionForm`].
//!
//! Claude's AskUserQuestion tool and MCP servers ask the human questions via
//! ACP `elicitation/create`: a message plus a small JSON Schema of fields
//! (single choice, multi choice, text, number, boolean), or a URL to open.
//! The v1 and v2 Rust schema types differ but share this JSON shape, so both
//! protocol paths go through JSON here and the mapping exists once.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::model::{FieldKind, FormAnswer, FormField, FormOption, FormResponse, QuestionForm};

/// Parse a form-mode request's `requestedSchema` (as JSON) into fields.
pub fn parse_schema(message: &str, schema: &Value) -> QuestionForm {
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let fields = schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|props| {
            let mut fields: Vec<FormField> = props
                .iter()
                .map(|(key, prop)| FormField {
                    key: key.clone(),
                    title: str_field(prop, "title"),
                    prompt: str_field(prop, "description"),
                    kind: field_kind(prop),
                    required: required.contains(&key.as_str()),
                })
                .collect();
            // Agents number their fields (`question_0`, `question_0_custom`, …);
            // keep that order rather than JSON-object order.
            fields.sort_by_key(|f| natural_key(&f.key));
            fields
        })
        .unwrap_or_default();
    QuestionForm {
        message: message.to_string(),
        fields,
        answers: BTreeMap::new(),
        url: None,
        focus: None,
    }
}

/// A URL-mode request: the human opens a link.
pub fn url_form(message: &str, url: &str) -> QuestionForm {
    QuestionForm {
        message: message.to_string(),
        fields: Vec::new(),
        answers: BTreeMap::new(),
        url: Some(url.to_string()),
        focus: None,
    }
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Sort `question_10` after `question_2`.
fn natural_key(key: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut digits = String::new();
    for c in key.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            if !digits.is_empty() {
                out.push((std::mem::take(&mut text), digits.parse().unwrap_or(0)));
                digits.clear();
            }
            text.push(c);
        }
    }
    out.push((text, digits.parse().unwrap_or(0)));
    out
}

/// Options from `oneOf`/`anyOf` ({const|value, title, description}) or `enum`.
fn options(v: &Value) -> Option<Vec<FormOption>> {
    if let Some(list) = v
        .get("oneOf")
        .or_else(|| v.get("anyOf"))
        .and_then(Value::as_array)
    {
        return Some(
            list.iter()
                .filter_map(|o| {
                    let value = o
                        .get("const")
                        .or_else(|| o.get("value"))
                        .and_then(Value::as_str)?
                        .to_string();
                    Some(FormOption {
                        label: str_field(o, "title").unwrap_or_else(|| value.clone()),
                        description: str_field(o, "description"),
                        value,
                    })
                })
                .collect(),
        );
    }
    v.get("enum").and_then(Value::as_array).map(|list| {
        list.iter()
            .filter_map(Value::as_str)
            .map(|s| FormOption {
                value: s.to_string(),
                label: s.to_string(),
                description: None,
            })
            .collect()
    })
}

fn field_kind(prop: &Value) -> FieldKind {
    match prop.get("type").and_then(Value::as_str) {
        Some("array") => FieldKind::Choice {
            options: prop.get("items").and_then(options).unwrap_or_default(),
            multi: true,
        },
        Some("boolean") => FieldKind::Boolean,
        Some("number") => FieldKind::Number { integer: false },
        Some("integer") => FieldKind::Number { integer: true },
        _ => match options(prop) {
            Some(options) => FieldKind::Choice {
                options,
                multi: false,
            },
            None => FieldKind::Text,
        },
    }
}

/// The `CreateElicitationResponse` JSON for a form and the human's response.
pub fn response_json(form: &QuestionForm, response: &FormResponse) -> Value {
    match response {
        FormResponse::Decline => json!({ "action": "decline" }),
        FormResponse::Cancel => json!({ "action": "cancel" }),
        FormResponse::Accept(answers) => {
            let mut content = Map::new();
            for field in &form.fields {
                let Some(answer) = answers.get(&field.key) else {
                    continue;
                };
                let value = match (&field.kind, answer) {
                    (FieldKind::Choice { multi: true, .. }, FormAnswer::Choices(picks)) => {
                        json!(picks)
                    }
                    (FieldKind::Choice { .. }, FormAnswer::Choices(picks)) => match picks.first() {
                        Some(pick) => json!(pick),
                        None => continue,
                    },
                    (FieldKind::Number { integer: true }, FormAnswer::Number(n)) => {
                        json!(n.round() as i64)
                    }
                    (_, FormAnswer::Number(n)) => json!(n),
                    (_, FormAnswer::Bool(b)) => json!(b),
                    (_, FormAnswer::Text(t)) if !t.is_empty() => json!(t),
                    _ => continue,
                };
                content.insert(field.key.clone(), value);
            }
            json!({ "action": "accept", "content": content })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::{CreateElicitationRequest, CreateElicitationResponse};

    /// What the Claude ACP adapter sends for AskUserQuestion (two questions,
    /// one multi-select), shaped exactly like its `askUserQuestionsToCreateRequest`.
    fn adapter_request() -> Value {
        json!({
            "mode": "form",
            "sessionId": "s1",
            "message": "Please answer the following questions.",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "question_0": { "type": "string", "title": "Cache", "description": "Which cache?",
                        "oneOf": [ { "const": "Redis", "title": "Redis", "description": "fast" },
                                   { "const": "Memcached", "title": "Memcached" } ] },
                    "question_0_custom": { "type": "string", "title": "Other" },
                    "question_1": { "type": "array", "title": "Regions", "description": "Where?",
                        "items": { "anyOf": [ { "const": "us", "title": "US" }, { "const": "eu", "title": "EU" } ] } },
                    "question_1_custom": { "type": "string", "title": "Other" }
                }
            }
        })
    }

    #[test]
    fn parses_the_adapters_ask_user_question_form_through_the_typed_schema() {
        // Round-trip through the protocol type, as the backend receives it.
        let request: CreateElicitationRequest = serde_json::from_value(adapter_request()).unwrap();
        let value = serde_json::to_value(&request).unwrap();
        let form = parse_schema(&request.message, &value["requestedSchema"]);

        let keys: Vec<&str> = form.fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "question_0",
                "question_0_custom",
                "question_1",
                "question_1_custom"
            ]
        );
        match &form.fields[0].kind {
            FieldKind::Choice { options, multi } => {
                assert!(!multi);
                assert_eq!(options[0].value, "Redis");
                assert_eq!(options[0].description.as_deref(), Some("fast"));
            }
            other => panic!("expected choice, got {other:?}"),
        }
        assert_eq!(form.fields[0].prompt.as_deref(), Some("Which cache?"));
        assert!(matches!(form.fields[1].kind, FieldKind::Text));
        assert!(matches!(
            form.fields[2].kind,
            FieldKind::Choice { multi: true, .. }
        ));
    }

    #[test]
    fn answers_serialize_to_a_valid_protocol_response() {
        let request: CreateElicitationRequest = serde_json::from_value(adapter_request()).unwrap();
        let value = serde_json::to_value(&request).unwrap();
        let mut form = parse_schema(&request.message, &value["requestedSchema"]);
        form.pick("question_0", "Redis");
        form.pick("question_1", "eu");
        form.pick("question_1", "us");
        form.type_text("with persistence").unwrap();

        let json = response_json(&form, &FormResponse::Accept(form.answers.clone()));
        assert_eq!(json["content"]["question_0"], json!("Redis"));
        assert_eq!(json["content"]["question_1"], json!(["eu", "us"]));
        assert_eq!(
            json["content"]["question_0_custom"],
            json!("with persistence")
        );
        // And the protocol type accepts it.
        let typed: CreateElicitationResponse = serde_json::from_value(json).unwrap();
        let back = serde_json::to_value(typed).unwrap();
        assert_eq!(back["action"], json!("accept"));
        assert_eq!(back["content"]["question_1"], json!(["eu", "us"]));

        for (response, action) in [
            (FormResponse::Decline, "decline"),
            (FormResponse::Cancel, "cancel"),
        ] {
            let typed: CreateElicitationResponse =
                serde_json::from_value(response_json(&form, &response)).unwrap();
            assert_eq!(
                serde_json::to_value(typed).unwrap()["action"],
                json!(action)
            );
        }
    }

    #[test]
    fn plain_enums_booleans_and_numbers() {
        let form = parse_schema(
            "Configure",
            &json!({ "type": "object", "required": ["n"], "properties": {
                "color": { "type": "string", "enum": ["red", "blue"] },
                "ok": { "type": "boolean" },
                "n": { "type": "integer" }
            }}),
        );
        let by_key = |k: &str| form.fields.iter().find(|f| f.key == k).unwrap();
        assert!(matches!(
            by_key("color").kind,
            FieldKind::Choice { multi: false, .. }
        ));
        assert_eq!(by_key("ok").kind, FieldKind::Boolean);
        assert_eq!(by_key("n").kind, FieldKind::Number { integer: true });
        assert!(by_key("n").required);
    }
}
