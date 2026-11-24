//! Discovering the repository and its git worktrees.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::model::{Worktree, WorktreeId};

/// The worktrees of the git repository containing `dir`. A directory that
/// isn't in a git repository is treated as a single worktree.
pub fn worktrees(dir: &Path) -> Vec<Worktree> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["worktree", "list", "--porcelain"])
        .output();
    let parsed = match output {
        Ok(out) if out.status.success() => parse_porcelain(&String::from_utf8_lossy(&out.stdout)),
        _ => Vec::new(),
    };
    if parsed.is_empty() {
        let name = dir.file_name().map_or_else(
            || dir.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        return vec![Worktree {
            id: WorktreeId(1),
            branch: name,
            path: dir.display().to_string(),
        }];
    }
    parsed
}

/// Parse `git worktree list --porcelain`.
fn parse_porcelain(text: &str) -> Vec<Worktree> {
    let mut out = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    let mut flush = |path: &mut Option<PathBuf>, branch: &mut Option<String>| {
        if let Some(p) = path.take() {
            let id = WorktreeId(out.len() as u64 + 1);
            let name = branch.take().unwrap_or_else(|| "(detached)".into());
            out.push(Worktree {
                id,
                branch: name,
                path: p.display().to_string(),
            });
        }
    };
    for line in text.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            flush(&mut path, &mut branch);
            path = Some(PathBuf::from(p));
        } else if let Some(b) = line.strip_prefix("branch ") {
            branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
        } else if line == "bare" {
            // A bare repository has no working directory to run agents in.
            path = None;
        }
    }
    flush(&mut path, &mut branch);
    out
}

/// Show `$HOME` as `~` for display.
pub fn display_path(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && path.starts_with(&home) => {
            format!("~{}", &path[home.len()..])
        }
        _ => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_output() {
        let text = "worktree /src/overhead\nHEAD abc\nbranch refs/heads/main\n\n\
                    worktree /src/overhead/.wt/auth\nHEAD def\nbranch refs/heads/auth/tokens\n\n\
                    worktree /src/overhead/.wt/scratch\nHEAD 123\ndetached\n";
        let wts = parse_porcelain(text);
        let summary: Vec<_> = wts
            .iter()
            .map(|w| (w.branch.as_str(), w.path.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                ("main", "/src/overhead"),
                ("auth/tokens", "/src/overhead/.wt/auth"),
                ("(detached)", "/src/overhead/.wt/scratch"),
            ]
        );
    }

    #[test]
    fn this_repo_has_a_worktree() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(!worktrees(here).is_empty());
    }
}
