//! Markdown for agent messages on cards, laid out the way every card entry
//! is: wrapped into exact lines up front (so heights are known before
//! painting), one line height throughout. Inline styles (bold, italic,
//! `code`, links) are runs mapped onto the wrapped lines; blocks (headings,
//! lists, code, quotes, tables, rules) set a line's indent and look.
//!
//! Pure: [`parse`] → blocks, [`layout`] → lines, measured with the app's
//! [`TextMeasure`].

use std::sync::Arc;

use gpui::SharedString;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use crate::text::{TextMeasure, TextStyle};

/// Inline style of a run of text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    /// A link's target.
    pub link: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub style: RunStyle,
}

/// What a block is, which decides how its lines look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    /// `#` = 1, `##` = 2, …
    Heading {
        level: u8,
    },
    /// A list item at `depth` (0 = top level).
    Item {
        depth: u8,
    },
    Code,
    Quote,
    Rule,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: BlockKind,
    /// For list items: "•", "1.", "☐", "☑".
    pub marker: Option<String>,
    pub runs: Vec<Run>,
}

impl Block {
    #[cfg(test)]
    fn plain(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }
}

/// One laid-out line: where it starts and its styled pieces.
#[derive(Clone, Debug, PartialEq)]
pub struct RichLine {
    pub kind: BlockKind,
    /// Left indent in characters' worth of `INDENT_PX` steps.
    pub indent: u8,
    /// The list marker, on an item's first line only.
    pub marker: Option<SharedString>,
    pub runs: Vec<(SharedString, RunStyle)>,
    /// On a code block's first line: the whole block, for its copy button.
    pub copy: Option<SharedString>,
}

impl RichLine {
    pub fn text(&self) -> String {
        self.runs.iter().map(|(t, _)| t.as_ref()).collect()
    }

    fn blank() -> Self {
        RichLine {
            kind: BlockKind::Paragraph,
            indent: 0,
            marker: None,
            runs: Vec::new(),
            copy: None,
        }
    }
}

/// Pixels per indent step (a list level, or a quote).
pub const INDENT_PX: f32 = 14.0;

/// A heading's font size (body text is 12; the 17 px line height fits all).
pub fn heading_size(level: u8) -> f32 {
    match level {
        1 => 15.0,
        2 => 14.0,
        _ => 13.0,
    }
}

/// The text to wrap a block by: its plain text, with inline code made
/// unbreakable (its spaces and punctuation, where wrappers break, become
/// letters of the same byte length) so `refresh()` never splits at `(`.
fn measure_text(block: &Block) -> String {
    let mut out = String::new();
    for run in &block.runs {
        if run.style.code && block.kind != BlockKind::Code {
            out.extend(run.text.chars().map(|c| {
                if c == ' ' || c.is_ascii_punctuation() {
                    'x'
                } else {
                    c
                }
            }));
        } else {
            out.push_str(&run.text);
        }
    }
    out
}

/// Parse Markdown (CommonMark + tables, strikethrough, task lists).
pub fn parse(text: &str) -> Vec<Block> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let mut blocks: Vec<Block> = Vec::new();
    let mut current: Option<Block> = None;
    let mut style = RunStyle::default();
    // Open lists: Some(next number) for ordered, None for bullets.
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut quote = 0u8;
    let mut in_code = false;
    let mut pending_marker: Option<String> = None;
    let mut table_cells: Vec<String> = Vec::new();
    let mut in_table = false;

    let flush = |current: &mut Option<Block>, blocks: &mut Vec<Block>| {
        if let Some(block) = current.take()
            && (!block.runs.is_empty() || block.kind == BlockKind::Rule)
        {
            blocks.push(block);
        }
    };
    let start = |current: &mut Option<Block>,
                 blocks: &mut Vec<Block>,
                 kind: BlockKind,
                 marker: Option<String>| {
        flush(current, blocks);
        *current = Some(Block {
            kind,
            marker,
            runs: Vec::new(),
        });
    };

    for event in Parser::new_ext(text, options) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    // A paragraph inside an item continues that item.
                    if current.as_ref().is_some_and(|b| {
                        matches!(b.kind, BlockKind::Item { .. }) && b.runs.is_empty()
                    }) {
                        continue;
                    }
                    let kind = if quote > 0 {
                        BlockKind::Quote
                    } else if !lists.is_empty() {
                        BlockKind::Item {
                            depth: (lists.len() - 1) as u8,
                        }
                    } else {
                        BlockKind::Paragraph
                    };
                    let marker = pending_marker.take();
                    start(&mut current, &mut blocks, kind, marker);
                }
                Tag::Heading { level, .. } => {
                    let kind = BlockKind::Heading { level: level as u8 };
                    start(&mut current, &mut blocks, kind, None);
                    style.bold = true;
                }
                Tag::BlockQuote(_) => quote += 1,
                Tag::CodeBlock(_) => {
                    in_code = true;
                    start(&mut current, &mut blocks, BlockKind::Code, None);
                }
                Tag::List(first) => lists.push(first),
                Tag::Item => {
                    let marker = match lists.last_mut() {
                        Some(Some(n)) => {
                            let m = format!("{n}.");
                            *n += 1;
                            m
                        }
                        _ => "•".to_string(),
                    };
                    let depth = lists.len().saturating_sub(1) as u8;
                    start(
                        &mut current,
                        &mut blocks,
                        BlockKind::Item { depth },
                        Some(marker),
                    );
                    pending_marker = None;
                }
                Tag::Emphasis => style.italic = true,
                Tag::Strong => style.bold = true,
                Tag::Strikethrough => style.strike = true,
                Tag::Link { dest_url, .. } => style.link = Some(dest_url.to_string().into()),
                Tag::Table(_) => in_table = true,
                Tag::TableRow | Tag::TableHead => table_cells.clear(),
                Tag::TableCell => table_cells.push(String::new()),
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Paragraph => {
                    if !current
                        .as_ref()
                        .is_some_and(|b| matches!(b.kind, BlockKind::Item { .. }))
                    {
                        flush(&mut current, &mut blocks);
                    }
                }
                TagEnd::Heading(_) => {
                    style.bold = false;
                    flush(&mut current, &mut blocks);
                }
                TagEnd::BlockQuote(_) => quote = quote.saturating_sub(1),
                TagEnd::CodeBlock => {
                    in_code = false;
                    // Code keeps its own lines; drop the final newline.
                    if let Some(block) = current.as_mut()
                        && let Some(last) = block.runs.last_mut()
                    {
                        while last.text.ends_with('\n') {
                            last.text.pop();
                        }
                    }
                    flush(&mut current, &mut blocks);
                }
                TagEnd::List(_) => {
                    lists.pop();
                    flush(&mut current, &mut blocks);
                }
                TagEnd::Item => flush(&mut current, &mut blocks),
                TagEnd::Emphasis => style.italic = false,
                TagEnd::Strong => style.bold = false,
                TagEnd::Strikethrough => style.strike = false,
                TagEnd::Link => style.link = None,
                TagEnd::TableHead | TagEnd::TableRow => {
                    let row = table_cells.join("  │  ");
                    start(&mut current, &mut blocks, BlockKind::Paragraph, None);
                    if let Some(block) = current.as_mut() {
                        block.runs.push(Run {
                            text: row,
                            style: RunStyle {
                                bold: matches!(end, TagEnd::TableHead),
                                ..RunStyle::default()
                            },
                        });
                    }
                    flush(&mut current, &mut blocks);
                    table_cells.clear();
                }
                TagEnd::Table => in_table = false,
                _ => {}
            },
            Event::Text(text) => {
                if in_table {
                    if let Some(cell) = table_cells.last_mut() {
                        cell.push_str(&text);
                    }
                    continue;
                }
                if current.is_none() {
                    start(&mut current, &mut blocks, BlockKind::Paragraph, None);
                }
                let style = if in_code {
                    RunStyle {
                        code: true,
                        ..RunStyle::default()
                    }
                } else {
                    style.clone()
                };
                push_run(current.as_mut(), &text, style);
            }
            Event::Code(text) => {
                if in_table {
                    if let Some(cell) = table_cells.last_mut() {
                        cell.push_str(&text);
                    }
                    continue;
                }
                if current.is_none() {
                    start(&mut current, &mut blocks, BlockKind::Paragraph, None);
                }
                push_run(
                    current.as_mut(),
                    &text,
                    RunStyle {
                        code: true,
                        ..style.clone()
                    },
                );
            }
            Event::SoftBreak => push_run(current.as_mut(), " ", style.clone()),
            Event::HardBreak => push_run(current.as_mut(), "\n", style.clone()),
            Event::Rule => {
                start(&mut current, &mut blocks, BlockKind::Rule, None);
                flush(&mut current, &mut blocks);
            }
            Event::TaskListMarker(done) => {
                if let Some(block) = current.as_mut() {
                    block.marker = Some(if done { "☑" } else { "☐" }.to_string());
                }
            }
            // Raw HTML and the rest: show as written.
            Event::Html(text) | Event::InlineHtml(text) => {
                push_run(current.as_mut(), &text, style.clone())
            }
            _ => {}
        }
    }
    flush(&mut current, &mut blocks);
    blocks
}

fn push_run(block: Option<&mut Block>, text: &str, style: RunStyle) {
    let Some(block) = block else {
        return;
    };
    match block.runs.last_mut() {
        Some(last) if last.style == style => last.text.push_str(text),
        _ => block.runs.push(Run {
            text: text.to_string(),
            style,
        }),
    }
}

/// Whether `text` uses any Markdown worth rendering (plain prose stays on
/// the plain path, which is cheaper and exact).
pub fn looks_like_markdown(text: &str) -> bool {
    text.contains("**")
        || text.contains('`')
        || text.contains("](")
        || text.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with("# ")
                || t.starts_with("## ")
                || t.starts_with("### ")
                || t.starts_with("- ")
                || t.starts_with("* ")
                || t.starts_with("> ")
                || t.starts_with('|')
                || t.split_once(". ")
                    .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        })
}

/// Lay blocks out into lines of `width` px, a blank line between blocks.
/// Styled runs are wider than the plain text they're measured as, so lines
/// holding bold or code are wrapped a little narrower.
pub fn layout(blocks: &[Block], measure: &mut dyn TextMeasure, width: f32) -> Vec<RichLine> {
    let mut out = Vec::new();
    for (i, block) in blocks.iter().enumerate() {
        if i > 0 && !(is_item(block) && is_item(&blocks[i - 1])) {
            out.push(RichLine::blank());
        }
        if block.kind == BlockKind::Rule {
            out.push(RichLine {
                kind: BlockKind::Rule,
                ..RichLine::blank()
            });
            continue;
        }
        let indent = match block.kind {
            BlockKind::Item { depth } => depth + 1,
            BlockKind::Quote => 1,
            _ => 0,
        };
        let styled = block.runs.iter().any(|r| r.style.bold || r.style.code);
        let slack = match block.kind {
            // Larger and bold: wrap narrower in proportion.
            BlockKind::Heading { level } => TextStyle::Body.size() / heading_size(level) * 0.92,
            _ if styled => 0.9,
            _ => 1.0,
        };
        let text_style = if block.kind == BlockKind::Code {
            TextStyle::Mono
        } else {
            TextStyle::Body
        };
        let avail = ((width - f32::from(indent) * INDENT_PX) * slack).max(8.0);
        let plain = measure_text(block);
        let wrapped = measure.wrap(&plain, text_style, avail);
        let mut cursor = 0usize;
        for (n, line) in wrapped.iter().enumerate() {
            // Wrapped lines are substrings of `plain` (trailing spaces cut,
            // a newline between hard-broken lines), except that wrapped
            // code continues with a hanging indent: find the code without
            // it, then put it back in front.
            let (hang, line) = if block.kind == BlockKind::Code && n > 0 {
                let rest = line.trim_start_matches(' ');
                (line.len() - rest.len(), rest)
            } else {
                (0, line.as_ref())
            };
            let at = plain[cursor..]
                .find(line)
                .map_or(cursor, |off| cursor + off);
            let end = at + line.len();
            let mut runs = slice_runs(&block.runs, at, end);
            if hang > 0
                && let Some(first) = runs.first().map(|(_, style)| style.clone())
            {
                runs.insert(0, (" ".repeat(hang).into(), first));
            }
            out.push(RichLine {
                kind: block.kind,
                indent,
                marker: (n == 0)
                    .then(|| block.marker.clone().map(Into::into))
                    .flatten(),
                runs,
                copy: (n == 0 && block.kind == BlockKind::Code).then(|| {
                    block
                        .runs
                        .iter()
                        .map(|r| r.text.as_str())
                        .collect::<String>()
                        .into()
                }),
            });
            cursor = end;
        }
    }
    out
}

fn is_item(block: &Block) -> bool {
    matches!(block.kind, BlockKind::Item { .. })
}

/// The runs covering `[start, end)` of the block's plain text.
fn slice_runs(runs: &[Run], start: usize, end: usize) -> Vec<(SharedString, RunStyle)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    for run in runs {
        let (a, b) = (pos, pos + run.text.len());
        pos = b;
        let (from, to) = (a.max(start), b.min(end));
        if from >= to {
            continue;
        }
        let piece = &run.text[from - a..to - a];
        let piece = piece.replace('\n', "");
        if !piece.is_empty() {
            out.push((SharedString::from(piece), run.style.clone()));
        }
    }
    out
}

/// Shared, cheap-to-clone lines for a frame.
pub type RichLines = Arc<[RichLine]>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::FixedTextMeasure;

    fn kinds(blocks: &[Block]) -> Vec<BlockKind> {
        blocks.iter().map(|b| b.kind).collect()
    }

    #[test]
    fn blocks_and_inline_styles() {
        let blocks = parse(
            "# Plan\n\nDo **this** then `that`, see [docs](https://x.dev).\n\n- one\n- two\n  - nested\n1. first\n2. second\n\n```rust\nfn main() {}\n```\n\n> quoted\n\n---\n\n- [x] done\n- [ ] todo",
        );
        assert_eq!(
            kinds(&blocks),
            vec![
                BlockKind::Heading { level: 1 },
                BlockKind::Paragraph,
                BlockKind::Item { depth: 0 },
                BlockKind::Item { depth: 0 },
                BlockKind::Item { depth: 1 },
                BlockKind::Item { depth: 0 },
                BlockKind::Item { depth: 0 },
                BlockKind::Code,
                BlockKind::Quote,
                BlockKind::Rule,
                BlockKind::Item { depth: 0 },
                BlockKind::Item { depth: 0 },
            ]
        );
        assert!(blocks[0].runs[0].style.bold);
        let p = &blocks[1].runs;
        assert_eq!(p[1].text, "this");
        assert!(p[1].style.bold);
        assert!(p[3].style.code);
        assert_eq!(
            p[5].style.link.as_ref().map(|l| l.as_ref()),
            Some("https://x.dev")
        );
        assert_eq!(blocks[2].marker.as_deref(), Some("•"));
        assert_eq!(blocks[5].marker.as_deref(), Some("1."));
        assert_eq!(blocks[6].marker.as_deref(), Some("2."));
        assert_eq!(blocks[7].plain(), "fn main() {}");
        assert_eq!(blocks[10].marker.as_deref(), Some("☑"));
        assert_eq!(blocks[11].marker.as_deref(), Some("☐"));
    }

    #[test]
    fn tables_flatten_to_rows() {
        let blocks = parse("| a | b |\n|---|---|\n| 1 | 2 |");
        let rows: Vec<String> = blocks.iter().map(|b| b.plain()).collect();
        assert_eq!(rows, vec!["a  │  b", "1  │  2"]);
        assert!(blocks[0].runs[0].style.bold, "header row is bold");
    }

    #[test]
    fn layout_wraps_and_keeps_styles_on_the_right_lines() {
        let blocks = parse("aaa **bbb ccc** ddd\n\n- item one two three");
        let mut m = FixedTextMeasure { advance: 1.0 };
        // Styled paragraph wraps at 90% of 12 = 10 chars.
        let lines = layout(&blocks, &mut m, 12.0);
        let texts: Vec<String> = lines.iter().map(|l| l.text()).collect();
        assert_eq!(texts[0], "aaa bbb");
        assert_eq!(texts[1], "ccc ddd");
        // "bbb" on line 0 and "ccc" on line 1 stay bold; "aaa" / "ddd" don't.
        assert!(!lines[0].runs[0].1.bold && lines[0].runs[1].1.bold);
        assert!(lines[1].runs[0].1.bold && !lines[1].runs[1].1.bold);
        // A blank line between blocks; the item is indented with its marker
        // on its first line only.
        assert_eq!(texts[2], "");
        let item: Vec<&RichLine> = lines[3..].iter().collect();
        assert!(item.iter().all(|l| l.indent == 1));
        assert_eq!(item[0].marker.as_ref().map(|m| m.as_ref()), Some("•"));
        assert!(item[1..].iter().all(|l| l.marker.is_none()));
    }

    #[test]
    fn a_code_blocks_first_line_carries_the_whole_block_to_copy() {
        let blocks = parse("Run:\n\n```sh\ncargo build --release\ncargo test\n```\n\nDone.");
        let mut m = FixedTextMeasure { advance: 1.0 };
        // Narrow enough that the code lines wrap too.
        let lines = layout(&blocks, &mut m, 14.0);
        let copies: Vec<&str> = lines
            .iter()
            .filter_map(|l| l.copy.as_ref().map(|c| c.as_ref()))
            .collect();
        assert_eq!(copies, vec!["cargo build --release\ncargo test"]);
        let first = lines.iter().position(|l| l.copy.is_some()).unwrap();
        assert_eq!(lines[first].kind, BlockKind::Code);
        assert!(lines[first - 1].kind != BlockKind::Code);
    }

    #[test]
    fn inline_code_never_splits_and_keeps_its_text() {
        // Without the guard, a wrapper may break `refresh()` at `(`.
        let blocks = parse("wait on the same `refresh()` call");
        assert_eq!(measure_text(&blocks[0]), "wait on the same refreshxx call");
        let mut m = FixedTextMeasure { advance: 1.0 };
        for width in 8..40 {
            let lines = layout(&blocks, &mut m, width as f32);
            let all: String = lines.iter().map(|l| l.text()).collect::<Vec<_>>().join("|");
            assert!(all.contains("refresh()"), "split at width {width}: {all}");
        }
    }

    #[test]
    fn headings_carry_their_level_and_wrap_narrower() {
        let blocks = parse("# One\n\n## Two\n\n#### Four");
        assert_eq!(blocks[0].kind, BlockKind::Heading { level: 1 });
        assert_eq!(blocks[2].kind, BlockKind::Heading { level: 4 });
        assert!(heading_size(1) > heading_size(2) && heading_size(2) > heading_size(3));
        assert!(heading_size(1) <= 17.0, "fits the line height");
        // A heading wraps where the same words as body text wouldn't.
        let mut m = FixedTextMeasure { advance: 1.0 };
        let body = layout(&parse("aaaa bbbb cc"), &mut m, 12.0);
        let head = layout(&parse("# aaaa bbbb cc"), &mut m, 12.0);
        assert_eq!(body.len(), 1);
        assert!(head.len() > 1);
    }

    #[test]
    fn only_markdown_looking_text_takes_the_rich_path() {
        assert!(!looks_like_markdown("Done. The tests pass."));
        assert!(!looks_like_markdown("Fixed 3 bugs. 2 remain."));
        assert!(looks_like_markdown("Use `cargo test`."));
        assert!(looks_like_markdown("Steps:\n1. build\n2. run"));
        assert!(looks_like_markdown("- a\n- b"));
        assert!(looks_like_markdown("**Note:** careful"));
    }
}
