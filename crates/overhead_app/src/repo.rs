//! Discovering the repository and its git worktrees.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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

/// Merge `branch` into whatever is checked out at `worktree`, with a merge
/// commit. Refuses if that worktree has uncommitted changes; on conflicts the
/// merge is aborted (nothing left half-merged) and the error returned.
pub fn merge_branch(worktree: &Path, branch: &str, message: &str) -> Result<(), String> {
    let status = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["status", "--porcelain", "--untracked-files=no"])
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !status.status.success() {
        return Err(String::from_utf8_lossy(&status.stderr).trim().to_string());
    }
    if !status.stdout.is_empty() {
        return Err("the target worktree has uncommitted changes".into());
    }
    match git(worktree, &["merge", "--no-ff", "-m", message, branch]) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = git(worktree, &["merge", "--abort"]);
            Err(if e.is_empty() {
                "merge conflict".into()
            } else {
                e
            })
        }
    }
}

/// Run a loop's check command (`sh -c`) in `cwd`. Returns its exit code
/// (`None` if it couldn't run, was killed, or timed out; `Some(0)` passes)
/// and the tail of its combined output. Past `timeout` the command and
/// everything it started (its process group) is stopped, and it fails.
pub fn run_check(cwd: &Path, command: &str, timeout: Option<Duration>) -> (Option<i32>, String) {
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so a timeout stops `cargo test`'s children too.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => return (None, format!("couldn't run `{command}`: {e}")),
    };
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        })
    };
    let stdout = read(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = read(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );

    let started = Instant::now();
    let mut timed_out = false;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {}
            Err(_) => break None,
        }
        if timeout.is_some_and(|t| started.elapsed() >= t) {
            stop_group(&mut child);
            timed_out = true;
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    // Something it left running in the background may hold the pipes open:
    // take what arrived and don't wait for it.
    let deadline = Instant::now() + Duration::from_secs(2);
    while !(stdout.is_finished() && stderr.is_finished()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut text = String::new();
    for reader in [stdout, stderr] {
        if reader.is_finished()
            && let Ok(buf) = reader.join()
        {
            text.push_str(&String::from_utf8_lossy(&buf));
        }
    }
    if let (true, Some(t)) = (timed_out, timeout) {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!(
            "⏱ Stopped: still running after {}.",
            format_duration(t)
        ));
    }
    let chars: Vec<char> = text.chars().collect();
    (
        code,
        chars[chars.len().saturating_sub(4000)..].iter().collect(),
    )
}

/// Stop a command and its process group: TERM, then KILL if it lingers.
fn stop_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let group = format!("-{}", child.id());
        let signal = |sig: &str| {
            let _ = Command::new("kill")
                .args([sig, "--", group.as_str()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        };
        signal("-TERM");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                // The shell is gone; make sure nothing it started outlives it.
                signal("-KILL");
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        signal("-KILL");
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 && secs.is_multiple_of(60) {
        format!("{} min", secs / 60)
    } else if secs >= 1 {
        format!("{secs} s")
    } else {
        format!("{} ms", d.as_millis())
    }
}

/// Delete a branch, merged or not.
/// What changed in a worktree, for a judge that can't look (Jev): status,
/// the uncommitted diff, and the latest commits with their diffs, each cut
/// to fit.
pub fn changes(dir: &Path) -> String {
    let run = |args: &[&str], max: usize| -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(Stdio::null())
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let text = String::from_utf8_lossy(&o.stdout).to_string();
                if text.len() > max {
                    let mut end = max;
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    format!("{}\n…[cut]", &text[..end])
                } else {
                    text
                }
            }
            _ => String::new(),
        }
    };
    let mut out = String::new();
    for (title, args, max) in [
        ("git status", &["status", "--short"][..], 4_000),
        ("uncommitted diff", &["diff", "HEAD"][..], 30_000),
        (
            "recent commits",
            &["log", "-3", "-p", "--stat", "--format=%h %s"][..],
            30_000,
        ),
    ] {
        let text = run(args, max);
        if !text.trim().is_empty() {
            out.push_str(&format!("--- {title} ---\n{}\n", text.trim_end()));
        }
    }
    // New files aren't in any diff: show the small ones.
    let untracked = run(&["ls-files", "--others", "--exclude-standard"], 20_000);
    for name in untracked.lines().filter(|l| !l.is_empty()).take(10) {
        let path = dir.join(name);
        match std::fs::read(&path) {
            Ok(bytes) if bytes.len() <= 8_000 && !bytes.contains(&0) => {
                out.push_str(&format!(
                    "--- new file {name} ---\n{}\n",
                    String::from_utf8_lossy(&bytes).trim_end()
                ));
            }
            Ok(bytes) => out.push_str(&format!(
                "--- new file {name} ({} bytes, not shown) ---\n",
                bytes.len()
            )),
            Err(_) => {}
        }
    }
    out
}

/// A branch's changes for review: everything in `dir` (commits and
/// uncommitted work) since it forked from the base branch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Review {
    /// "since it branched from main", or "uncommitted changes".
    pub against: String,
    pub files: Vec<FileStat>,
    pub lines: Vec<DiffLine>,
    /// Diff lines left out past the cap.
    pub cut: usize,
    /// New files git doesn't track yet (not in the diff).
    pub untracked: Vec<String>,
    /// Changed files not committed yet (a merge takes commits only).
    pub uncommitted: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileStat {
    pub path: String,
    /// `None` for binary files.
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    /// `diff --git …`, `+++`/`---`, `index …`.
    File,
    /// `@@ … @@`.
    Hunk,
    Added,
    Removed,
    Context,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

/// Most diff lines a review reads. The panel only draws the lines on screen,
/// so this only bounds memory for huge diffs (generated files, vendored code).
pub const REVIEW_LINES: usize = 100_000;

/// `git diff --numstat` output.
pub fn parse_numstat(text: &str) -> Vec<FileStat> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let (a, r, path) = (parts.next()?, parts.next()?, parts.next()?);
            Some(FileStat {
                path: path.to_string(),
                added: a.parse().ok(),
                removed: r.parse().ok(),
            })
        })
        .collect()
}

/// A unified diff as tagged lines, at most `max`; the second value counts
/// the lines left out.
pub fn parse_diff(text: &str, max: usize) -> (Vec<DiffLine>, usize) {
    let mut lines = Vec::new();
    let mut cut = 0;
    let mut in_header = false;
    for line in text.lines() {
        if lines.len() >= max {
            cut += 1;
            continue;
        }
        let kind = if line.starts_with("diff --git ") {
            in_header = true;
            DiffKind::File
        } else if line.starts_with("@@") {
            in_header = false;
            DiffKind::Hunk
        } else if in_header {
            DiffKind::File
        } else if line.starts_with('+') {
            DiffKind::Added
        } else if line.starts_with('-') {
            DiffKind::Removed
        } else {
            DiffKind::Context
        };
        lines.push(DiffLine {
            kind,
            text: line.to_string(),
        });
    }
    (lines, cut)
}

/// Gather the review of `dir`: against where it forked from `base` (a
/// branch), or against `HEAD` (uncommitted work) without one.
pub fn review(dir: &Path, base: Option<&str>) -> Result<Review, String> {
    let out = |args: &[&str]| -> Result<String, String> {
        let o = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("git: {e}"))?;
        if o.status.success() {
            Ok(String::from_utf8_lossy(&o.stdout).to_string())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
        }
    };
    let fork = base.and_then(|b| {
        out(&["merge-base", "HEAD", b])
            .ok()
            .map(|r| (b, r.trim().to_string()))
    });
    let (rev, against) = match &fork {
        Some((b, rev)) => (rev.as_str(), format!("since it branched from {b}")),
        None => ("HEAD", "uncommitted changes".to_string()),
    };
    let files = parse_numstat(&out(&["diff", "--numstat", rev])?);
    let (lines, cut) = parse_diff(&out(&["diff", rev])?, REVIEW_LINES);
    let untracked = out(&["ls-files", "--others", "--exclude-standard"])?
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    let uncommitted = out(&["status", "--porcelain", "--untracked-files=no"])?
        .lines()
        .filter(|l| !l.is_empty())
        .count();
    Ok(Review {
        against,
        files,
        lines,
        cut,
        untracked,
        uncommitted,
    })
}

/// The branch checked out at `dir` (`None` when detached or not a repo).
pub fn current_branch(dir: &Path) -> Option<String> {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["symbolic-ref", "--short", "HEAD"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|b| !b.is_empty())
}

/// Delete `branch` only if it's merged (`git branch -d`): unmerged work stays.
pub fn delete_merged_branch(repo: &Path, branch: &str) -> Result<(), String> {
    git(repo, &["branch", "-d", branch])
}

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

/// Show `$HOME` as `~` for display, and a long path cut short.
pub fn display_path(path: &str) -> String {
    shorten_path(&tilde(path))
}

/// `path` with `$HOME` shown as `~` (the whole path otherwise).
pub fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && path.starts_with(&home) => {
            format!("~{}", &path[home.len()..])
        }
        _ => path.to_string(),
    }
}

/// A long path cut to its last two parts ("…/scratchpad/repo"): the end of
/// a path says which one it is, its start rarely does.
fn shorten_path(path: &str) -> String {
    const MAX: usize = 48;
    if path.chars().count() <= MAX {
        return path.to_string();
    }
    let parts: Vec<&str> = path.trim_end_matches('/').rsplitn(3, '/').collect();
    match parts.as_slice() {
        [last, parent, _] => format!("…/{parent}/{last}"),
        _ => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_paths_keep_their_end() {
        assert_eq!(shorten_path("~/src/overhead"), "~/src/overhead");
        assert_eq!(
            shorten_path(
                "/private/tmp/a-long-scratch-directory-name/another-long-directory/workspaces/bt/repo"
            ),
            "…/bt/repo"
        );
    }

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
    fn changes_show_diffs_commits_and_new_files() {
        let dir = std::env::temp_dir().join(format!("overhead-changes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "{args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-qm", "add a"]);
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("hello.txt"), "hi\n").unwrap();
        let text = changes(&dir);
        assert!(text.contains("-one") && text.contains("+two"), "{text}");
        assert!(text.contains("add a"), "{text}");
        assert!(text.contains("--- new file hello.txt ---\nhi"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A branch's review: its commits and uncommitted work since it forked,
    /// new files listed apart, and how much isn't committed yet.
    #[test]
    fn a_review_covers_commits_and_work_since_the_fork() {
        let dir = std::env::temp_dir().join(format!("overhead-review-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "{args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-qm", "add a"]);
        git(&["checkout", "-qb", "feat"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        git(&["commit", "-qam", "two"]);
        std::fs::write(dir.join("b.txt"), "bee\n").unwrap();
        git(&["add", "b.txt"]);
        std::fs::write(dir.join("new.txt"), "?\n").unwrap();
        assert_eq!(current_branch(&dir).as_deref(), Some("feat"));

        let r = review(&dir, Some("main")).unwrap();
        assert_eq!(r.against, "since it branched from main");
        let files: Vec<_> = r
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.added, f.removed))
            .collect();
        assert_eq!(
            files,
            [("a.txt", Some(1), Some(0)), ("b.txt", Some(1), Some(0))]
        );
        assert!(
            r.lines
                .iter()
                .any(|l| l.kind == DiffKind::Added && l.text == "+two")
        );
        assert!(r.lines.iter().any(|l| l.kind == DiffKind::Hunk));
        assert_eq!(r.untracked, ["new.txt"]);
        assert_eq!(r.uncommitted, 1);
        // No base: just what isn't committed.
        let r = review(&dir, None).unwrap();
        assert_eq!(r.against, "uncommitted changes");
        assert_eq!(r.files.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);

        let (lines, cut) = parse_diff(
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n",
            5,
        );
        let kinds: Vec<_> = lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            [
                DiffKind::File,
                DiffKind::File,
                DiffKind::File,
                DiffKind::Hunk,
                DiffKind::Removed
            ]
        );
        assert_eq!(cut, 1);
        assert_eq!(parse_numstat("-\t-\tlogo.png")[0].added, None);
    }

    /// "…and branch" deletes a merged branch and keeps unmerged work.
    #[test]
    fn only_merged_branches_are_deleted() {
        let dir = std::env::temp_dir().join(format!("overhead-delbr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "{args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-qm", "a"]);
        git(&["branch", "merged"]);
        git(&["checkout", "-qb", "work"]);
        std::fs::write(dir.join("a.txt"), "b\n").unwrap();
        git(&["commit", "-qam", "b"]);
        git(&["checkout", "-q", "main"]);
        assert!(
            delete_merged_branch(&dir, "work").is_err(),
            "unmerged work stays"
        );
        assert!(delete_merged_branch(&dir, "merged").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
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
        // CI runners have no global git identity; merges need one.
        git(&["config", "user.name", "overhead-test"]);
        git(&["config", "user.email", "test@overhead.invalid"]);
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

        // Merging a candidate's branch back into the main checkout.
        let (wt, b) = add_worktree(&dir, "m-1-1", None).unwrap();
        let commit = |at: &str, file: &str, text: &str| {
            std::fs::write(std::path::Path::new(at).join(file), text).unwrap();
            let run = |args: &[&str]| {
                assert!(
                    Command::new("git")
                        .arg("-C")
                        .arg(at)
                        .args(args)
                        .output()
                        .unwrap()
                        .status
                        .success(),
                    "{args:?}"
                );
            };
            run(&["add", file]);
            run(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                file,
            ]);
        };
        commit(&wt, "a.txt", "from the candidate");
        let main = dir.to_string_lossy().into_owned();
        // Uncommitted changes in the target: refused.
        std::fs::write(dir.join("tracked.txt"), "1").unwrap();
        super::git(&dir, &["add", "tracked.txt"]).unwrap();
        assert!(
            merge_branch(&dir, &b, "merge")
                .unwrap_err()
                .contains("uncommitted")
        );
        super::git(
            &dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "t",
            ],
        )
        .unwrap();
        // Clean target: merged.
        merge_branch(&dir, &b, "Merge loop winner").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "from the candidate"
        );
        // A conflict is aborted, leaving the target as it was.
        let (wt2, b2) = add_worktree(&dir, "m-1-2", Some("HEAD~1")).unwrap();
        commit(&wt2, "a.txt", "conflicting");
        assert!(merge_branch(&dir, &b2, "merge").is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "from the candidate"
        );
        let clean = Command::new("git")
            .arg("-C")
            .arg(&main)
            .args(["status", "--porcelain"])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&clean.stdout)
                .lines()
                .all(|l| !l.starts_with("UU"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checks_report_exit_status_and_output() {
        let dir = std::env::temp_dir();
        let (code, out) = run_check(&dir, "echo hello; echo oops >&2; exit 3", None);
        assert_eq!(code, Some(3));
        assert!(out.contains("hello") && out.contains("oops"));
        let (code, _) = run_check(&dir, "true", None);
        assert_eq!(code, Some(0));
        // Long output keeps its tail.
        let (_, out) = run_check(&dir, "seq 1 5000", None);
        assert!(out.ends_with("5000\n") && out.chars().count() <= 4000);
    }

    #[test]
    fn checks_past_their_timeout_are_stopped_with_their_children() {
        let dir = std::env::temp_dir();
        let marker = dir.join(format!("overhead-timeout-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let started = Instant::now();
        // A child that would outlive the shell if only `sh` were killed.
        let command = format!(
            "echo started; (sleep 3; touch {}) & sleep 30",
            marker.display()
        );
        let (code, out) = run_check(&dir, &command, Some(Duration::from_millis(300)));
        assert_eq!(code, None);
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "{:?}",
            started.elapsed()
        );
        assert!(out.contains("started"), "{out}");
        assert!(out.contains("Stopped: still running after 300 ms"), "{out}");
        std::thread::sleep(Duration::from_secs(4));
        assert!(!marker.exists(), "the background child was killed too");
        // Within the limit, nothing changes.
        assert_eq!(
            run_check(&dir, "true", Some(Duration::from_secs(5))).0,
            Some(0)
        );
    }
}
