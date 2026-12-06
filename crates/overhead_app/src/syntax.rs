//! Light syntax colouring for code lines (the review panel's diff): strings,
//! comments, numbers and keywords, by file extension. A line-at-a-time
//! scanner, not a parser: a block comment or string spanning lines only
//! colours its first line, which is fine for reading a diff. Pure, so it's
//! tested without a window.

use std::ops::Range;

/// What a span of a line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Keyword,
    String,
    Comment,
    Number,
}

/// How a language writes comments and strings, and its keywords.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lang {
    /// Line comment marker (`//`, `#`, `--`).
    comment: &'static str,
    /// `'…'` is a string (not in Rust: lifetimes).
    single_quotes: bool,
    /// `` `…` `` is a string (JavaScript, Go).
    backticks: bool,
    keywords: &'static [&'static str],
}

const RUST: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "false",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe",
    "use", "where", "while",
];
const JS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "of",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "yield",
];
const GO: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "false",
    "for",
    "func",
    "go",
    "if",
    "import",
    "interface",
    "map",
    "nil",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "true",
    "type",
    "var",
];
const C: &[&str] = &[
    "auto",
    "bool",
    "break",
    "case",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "double",
    "else",
    "enum",
    "extern",
    "false",
    "final",
    "float",
    "for",
    "if",
    "import",
    "int",
    "long",
    "new",
    "null",
    "nullptr",
    "override",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "struct",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typedef",
    "union",
    "unsigned",
    "using",
    "var",
    "void",
    "while",
];
const PYTHON: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "False", "finally", "for", "from", "if", "import", "in", "is", "lambda",
    "None", "not", "or", "pass", "raise", "return", "self", "True", "try", "while", "with",
    "yield",
];
const SHELL: &[&str] = &[
    "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in",
    "local", "return", "then", "while",
];
const RUBY: &[&str] = &[
    "begin", "class", "def", "do", "else", "elsif", "end", "ensure", "false", "if", "module",
    "nil", "require", "rescue", "return", "self", "true", "unless", "until", "while", "yield",
];
const SQL: &[&str] = &[
    "ALTER", "AND", "AS", "BY", "CREATE", "DELETE", "FROM", "GROUP", "INDEX", "INSERT", "INTO",
    "JOIN", "KEY", "NOT", "NULL", "ON", "OR", "ORDER", "PRIMARY", "SELECT", "SET", "TABLE",
    "UPDATE", "VALUES", "WHERE", "and", "as", "by", "create", "delete", "from", "insert", "into",
    "join", "not", "null", "on", "or", "select", "set", "table", "update", "values", "where",
];

/// The language for a file path, by extension; `None` for prose and data
/// the scanner would only make noisier (Markdown, text, JSON).
pub fn lang_for(path: &str) -> Option<Lang> {
    let ext = path.rsplit_once('.').map(|(_, e)| e)?;
    let lang = |comment, single_quotes, backticks, keywords| Lang {
        comment,
        single_quotes,
        backticks,
        keywords,
    };
    Some(match ext {
        "rs" => lang("//", false, false, RUST),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" => lang("//", true, true, JS),
        "go" => lang("//", true, true, GO),
        "c" | "h" | "cc" | "cpp" | "hpp" | "java" | "kt" | "swift" | "cs" | "scala" => {
            lang("//", true, false, C)
        }
        "py" => lang("#", true, false, PYTHON),
        "sh" | "bash" | "zsh" => lang("#", true, false, SHELL),
        "rb" => lang("#", true, false, RUBY),
        "toml" | "yaml" | "yml" => lang("#", true, false, &[]),
        "sql" => lang("--", true, false, SQL),
        _ => return None,
    })
}

/// The coloured spans of one line (byte ranges, in order, not overlapping).
pub fn spans(line: &str, lang: &Lang) -> Vec<(Range<usize>, Token)> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &line[i..];
        let c = bytes[i];
        if rest.starts_with(lang.comment) {
            out.push((i..line.len(), Token::Comment));
            break;
        }
        let quote =
            c == b'"' || (c == b'\'' && lang.single_quotes) || (c == b'`' && lang.backticks);
        if quote {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != c {
                j += if bytes[j] == b'\\' { 2 } else { 1 };
            }
            let end = (j + 1).min(bytes.len());
            out.push((i..end, Token::String));
            i = end;
            continue;
        }
        let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        if word(c) {
            let mut j = i;
            while j < bytes.len() && word(bytes[j]) {
                j += 1;
            }
            let text = &line[i..j];
            if c.is_ascii_digit() {
                out.push((i..j, Token::Number));
            } else if lang.keywords.contains(&text) {
                out.push((i..j, Token::Keyword));
            }
            i = j;
            continue;
        }
        // Step over one character (whole, if it's multi-byte).
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens<'a>(line: &'a str, path: &str) -> Vec<(&'a str, Token)> {
        spans(line, &lang_for(path).unwrap())
            .into_iter()
            .map(|(r, t)| (&line[r], t))
            .collect()
    }

    #[test]
    fn keywords_strings_numbers_and_comments() {
        assert_eq!(
            tokens(r#"    let n = 42; // "not a string""#, "a.rs"),
            [
                ("let", Token::Keyword),
                ("42", Token::Number),
                (r#"// "not a string""#, Token::Comment),
            ]
        );
        assert_eq!(
            tokens(r#"println!("a \"b\" c", x)"#, "a.rs"),
            [(r#""a \"b\" c""#, Token::String)]
        );
        // Rust lifetimes aren't strings; JS single quotes are.
        assert!(
            tokens("fn f<'a>(x: &'a str)", "a.rs")
                .iter()
                .all(|(_, t)| *t != Token::String)
        );
        assert_eq!(
            tokens("const s = 'hi'", "a.ts"),
            [("const", Token::Keyword), ("'hi'", Token::String)]
        );
        assert_eq!(
            tokens("def f(): # done", "a.py"),
            [("def", Token::Keyword), ("# done", Token::Comment)]
        );
        // Unterminated strings stop at the end of the line; words with digits
        // aren't numbers; non-ASCII is stepped over whole.
        assert_eq!(tokens("x = \"open", "a.go"), [("\"open", Token::String)]);
        assert!(tokens("v2 = é + h1", "a.rs").is_empty());
        assert!(lang_for("README.md").is_none() && lang_for("Makefile").is_none());
    }
}
