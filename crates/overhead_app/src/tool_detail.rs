//! What a tool call produced, condensed for a card: its output's tail, or a
//! line diff of the edit it made. Pure: built from ACP `tool_call` content
//! (as JSON, which is the same shape in protocol v1 and v2) and capped so a
//! chatty command can't blow up a card.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Lines shown under a tool call; the rest are counted in `more`.
pub const MAX_LINES: usize = 10;
/// Longest line kept (characters); longer ones are cut with "…".
const MAX_LINE_CHARS: usize = 200;
/// Edits bigger than this (lines on either side) are summarized, not diffed.
const MAX_DIFF_LINES: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tone {
    /// Command output.
    Output,
    Added,
    Removed,
    /// Unchanged context, file names, "…".
    Faint,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DetailLine {
    pub tone: Tone,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolDetail {
    pub lines: Vec<DetailLine>,
    /// Lines not shown.
    #[serde(default)]
    pub more: usize,
}

impl ToolDetail {
    /// From a tool call's `content` array (ACP JSON). `None` when there's
    /// nothing worth showing.
    pub fn from_content(content: &Value) -> Option<ToolDetail> {
        let mut all = Vec::new();
        for item in content.as_array()? {
            match item["type"].as_str() {
                Some("diff") => {
                    let path = item["path"].as_str().unwrap_or("");
                    let old = item["oldText"].as_str().unwrap_or("");
                    let new = item["newText"].as_str().unwrap_or("");
                    all.extend(diff_lines(path, old, new));
                }
                Some("content") => {
                    if let Some(text) = item["content"]["text"].as_str() {
                        all.extend(output_lines(text));
                    }
                }
                _ => {}
            }
        }
        if all.is_empty() {
            return None;
        }
        Some(cap(all))
    }
}

/// Keep the most useful part: a diff's start, an output's tail.
fn cap(lines: Vec<DetailLine>) -> ToolDetail {
    if lines.len() <= MAX_LINES {
        return ToolDetail { lines, more: 0 };
    }
    let more = lines.len() - MAX_LINES;
    let is_output = lines.iter().all(|l| l.tone == Tone::Output);
    let lines = if is_output {
        lines[lines.len() - MAX_LINES..].to_vec()
    } else {
        lines[..MAX_LINES].to_vec()
    };
    ToolDetail { lines, more }
}

fn clip(line: &str) -> String {
    let line = line.trim_end();
    if line.chars().count() > MAX_LINE_CHARS {
        let cut: String = line.chars().take(MAX_LINE_CHARS).collect();
        format!("{cut}…")
    } else {
        line.to_string()
    }
}

/// Output text, without the Markdown code fence agents wrap it in.
fn output_lines(text: &str) -> Vec<DetailLine> {
    let mut lines: Vec<&str> = text.lines().collect();
    if lines
        .first()
        .is_some_and(|l| l.trim_start().starts_with("```"))
    {
        lines.remove(0);
        if lines.last().is_some_and(|l| l.trim() == "```") {
            lines.pop();
        }
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines
        .into_iter()
        .map(|l| DetailLine {
            tone: Tone::Output,
            text: clip(l),
        })
        .collect()
}

/// A line diff of `old` → `new` (only changed lines, plus a header).
fn diff_lines(path: &str, old: &str, new: &str) -> Vec<DetailLine> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let name = path.rsplit('/').next().unwrap_or(path);
    let line = |tone, text: String| DetailLine { tone, text };
    if a.len() > MAX_DIFF_LINES || b.len() > MAX_DIFF_LINES {
        return vec![line(
            Tone::Faint,
            format!("{name}: {} → {} lines", a.len(), b.len()),
        )];
    }
    let ops = diff(&a, &b);
    let added = ops.iter().filter(|o| matches!(o, Op::Add(_))).count();
    let removed = ops.iter().filter(|o| matches!(o, Op::Remove(_))).count();
    let mut out = vec![line(Tone::Faint, format!("{name}  +{added} −{removed}"))];
    let mut skipped = false;
    for op in ops {
        match op {
            Op::Keep => skipped = true,
            Op::Add(l) | Op::Remove(l) => {
                if skipped && out.len() > 1 {
                    out.push(line(Tone::Faint, "⋯".into()));
                }
                skipped = false;
                out.push(match op {
                    Op::Add(_) => line(Tone::Added, format!("+ {}", clip(l))),
                    _ => line(Tone::Removed, format!("- {}", clip(l))),
                });
            }
        }
    }
    out
}

#[derive(Debug, PartialEq)]
enum Op<'a> {
    Keep,
    Add(&'a str),
    Remove(&'a str),
}

/// Longest-common-subsequence line diff (inputs are capped, so O(n·m) is
/// fine).
fn diff<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Op<'a>> {
    let (n, m) = (a.len(), b.len());
    // lcs[i][j]: LCS length of a[i..] and b[j..].
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut ops = Vec::new();
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            ops.push(Op::Keep);
            i += 1;
            j += 1;
        } else if i < n && (j == m || lcs[i + 1][j] >= lcs[i][j + 1]) {
            // Removals first, like a unified diff.
            ops.push(Op::Remove(a[i]));
            i += 1;
        } else {
            ops.push(Op::Add(b[j]));
            j += 1;
        }
    }
    ops
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn texts(d: &ToolDetail) -> Vec<(Tone, &str)> {
        d.lines.iter().map(|l| (l.tone, l.text.as_str())).collect()
    }

    #[test]
    fn edits_become_a_line_diff_with_a_header() {
        let d = ToolDetail::from_content(&json!([{
            "type": "diff",
            "path": "/repo/src/lib.rs",
            "oldText": "fn a() {}\nfn b() {}\nfn c() {}",
            "newText": "fn a() {}\nfn b2() {}\nfn c() {}\nfn d() {}"
        }]))
        .unwrap();
        assert_eq!(
            texts(&d),
            vec![
                (Tone::Faint, "lib.rs  +2 −1"),
                (Tone::Removed, "- fn b() {}"),
                (Tone::Added, "+ fn b2() {}"),
                (Tone::Faint, "⋯"),
                (Tone::Added, "+ fn d() {}"),
            ]
        );
    }

    #[test]
    fn new_files_are_all_additions() {
        let d = ToolDetail::from_content(&json!([{
            "type": "diff", "path": "a.txt", "oldText": null, "newText": "hi"
        }]))
        .unwrap();
        assert_eq!(
            texts(&d),
            vec![(Tone::Faint, "a.txt  +1 −0"), (Tone::Added, "+ hi")]
        );
    }

    #[test]
    fn output_keeps_its_tail_without_fences() {
        let body: String = (1..=25).map(|i| format!("line {i}\n")).collect();
        let d = ToolDetail::from_content(&json!([{
            "type": "content",
            "content": { "type": "text", "text": format!("```console\n{body}```") }
        }]))
        .unwrap();
        assert_eq!(d.more, 15);
        assert_eq!(d.lines.len(), MAX_LINES);
        assert_eq!(d.lines.last().unwrap().text, "line 25");
        assert!(d.lines.iter().all(|l| l.tone == Tone::Output));
    }

    #[test]
    fn nothing_to_show_is_none() {
        assert_eq!(ToolDetail::from_content(&json!([])), None);
        assert_eq!(
            ToolDetail::from_content(&json!([{ "type": "terminal", "terminalId": "t" }])),
            None
        );
        assert_eq!(ToolDetail::from_content(&json!(null)), None);
    }

    #[test]
    fn huge_edits_are_summarized() {
        let big = "x\n".repeat(MAX_DIFF_LINES + 1);
        let d = ToolDetail::from_content(&json!([{
            "type": "diff", "path": "big.txt", "oldText": "", "newText": big
        }]))
        .unwrap();
        assert_eq!(texts(&d), vec![(Tone::Faint, "big.txt: 0 → 401 lines")]);
    }
}
