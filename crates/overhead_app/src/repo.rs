//! Discovering the repository and its git worktrees.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::model::{Worktree, WorktreeId};

/// The worktrees of the git repository containing `dir`. A directory that
/// isn't in a git repository is treated as a single worktree.
/// Create a worktree for an app-run agent, where Claude Code puts its own:
/// `<repo>/.claude/worktrees/<name>`, on a new branch `overhead/<name>`
/// from `base` (or HEAD). Returns (path, branch).
pub fn add_worktree(
    repo: &Path,
    name: &str,
    base: Option<&str>,
) -> Result<(String, String), String> {
    let path = repo.join(".claude").join("worktrees").join(name);
    let branch = format!("overhead/{name}");
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(["worktree", "add", "-b", &branch])
        .arg(&path);
    if let Some(base) = base {
        cmd.arg(base);
    }
    let out = cmd.output().map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok((path.to_string_lossy().into_owned(), branch))
}

/// Remove a worktree. Never forced: one with uncommitted changes is refused
/// (and kept).
pub fn remove_worktree(repo: &Path, path: &str) -> Result<(), String> {
    git(repo, &["worktree", "remove", path])
}

/// Delete a branch, merged or not.
pub fn delete_branch(repo: &Path, branch: &str) -> Result<(), String> {
    git(repo, &["branch", "-D", branch])
}

fn git(repo: &Path, args: &[&str]) -> Result<(), String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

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

    #[test]
    fn add_worktree_creates_a_branch_under_claude_worktrees() {
        let dir = std::env::temp_dir().join(format!("overhead-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&dir)
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{args:?}"
            );
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ]);
        let (path, branch) = add_worktree(&dir, "s-1-1", None).unwrap();
        assert!(path.ends_with(".claude/worktrees/s-1-1"));
        assert_eq!(branch, "overhead/s-1-1");
        assert!(std::path::Path::new(&path).join(".git").exists());
        // Branch from another worktree's branch.
        let (_, b2) = add_worktree(&dir, "s-2-1", Some(&branch)).unwrap();
        assert_eq!(b2, "overhead/s-2-1");
        assert!(add_worktree(&dir, "s-1-1", None).is_err(), "existing path");
        // A dirty worktree is kept; a clean one goes, and so can its branch.
        std::fs::write(std::path::Path::new(&path).join("wip.txt"), "x").unwrap();
        assert!(remove_worktree(&dir, &path).is_err());
        assert!(std::path::Path::new(&path).exists());
        std::fs::remove_file(std::path::Path::new(&path).join("wip.txt")).unwrap();
        remove_worktree(&dir, &path).unwrap();
        assert!(!std::path::Path::new(&path).exists());
        delete_branch(&dir, &branch).unwrap();
        assert!(delete_branch(&dir, &branch).is_err(), "already gone");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
