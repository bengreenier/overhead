//! Saving and loading app state as TOML.
//!
//! - `settings.toml`: the user's [`Settings`].
//! - `boards/<repo>-<hash>.toml`: one board per repository — swarms, worktrees,
//!   sessions and each branch's agent session id, so branches can be resumed.
//!
//! Files live in the platform data directory (override with
//! `$OVERHEAD_DATA_DIR`), never inside the user's repository. Writes are
//! atomic (temp file + rename) so a crash mid-save can't corrupt state.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{Board, Session, Swarm, Worktree, WorktreeId};
use crate::settings::Settings;

/// Bump when the board format changes incompatibly.
const BOARD_VERSION: u32 = 1;

/// Where overhead keeps its files.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OVERHEAD_DATA_DIR") {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        home.map(|h| h.join("Library/Application Support/overhead"))
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("overhead"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".local/share")))
            .map(|d| d.join("overhead"))
    }
}

/// FNV-1a: stable across Rust versions (unlike `DefaultHasher`), so a repo
/// keeps the same file name forever.
fn stable_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The board file for a repository, e.g. `boards/overhead-1a2b3c4d5e6f7a8b.toml`.
pub fn board_path(data_dir: &Path, repo: &Path) -> PathBuf {
    let name: String = repo
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into())
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let hash = stable_hash(repo.to_string_lossy().as_bytes());
    data_dir
        .join("boards")
        .join(format!("{name}-{hash:016x}.toml"))
}

pub fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("settings.toml")
}

/// Write `contents` to `path` atomically.
fn write_atomic(path: &Path, contents: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

#[derive(Serialize, Deserialize)]
struct BoardFile {
    version: u32,
    /// The repository this board belongs to (informational).
    repo: String,
    #[serde(default)]
    swarms: Vec<Swarm>,
    #[serde(default)]
    worktrees: Vec<Worktree>,
    #[serde(default)]
    sessions: Vec<Session>,
}

/// Serialize a board for `repo`.
pub fn board_to_toml(board: &Board, repo: &Path) -> Result<String, toml::ser::Error> {
    toml::to_string(&BoardFile {
        version: BOARD_VERSION,
        repo: repo.display().to_string(),
        swarms: board.swarms.clone(),
        worktrees: board.worktrees.clone(),
        sessions: board.sessions.clone(),
    })
}

pub fn save_board_toml(path: &Path, toml: &str) -> io::Result<()> {
    write_atomic(path, toml)
}

/// Load the saved board for a repository and reconcile it with the worktrees
/// that exist now. `Ok(None)` when nothing was saved yet.
pub fn load_board(path: &Path, current: Vec<Worktree>) -> Result<Option<Board>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("couldn't read {}: {e}", path.display())),
    };
    let file: BoardFile =
        toml::from_str(&text).map_err(|e| format!("couldn't parse {}: {e}", path.display()))?;
    if file.version != BOARD_VERSION {
        return Err(format!(
            "{} is board format v{}, this build reads v{BOARD_VERSION}",
            path.display(),
            file.version
        ));
    }
    // `Board::new` assigns ids to nodes saved before ids existed.
    let mut board = Board::new(file.swarms, current, file.sessions);
    reconcile_worktrees(&mut board, file.worktrees);
    board.settle_after_load();
    Ok(Some(board))
}

/// Worktree ids are positional in `git worktree list`, so they can shift
/// between runs. Re-point saved sessions at the current worktree with the
/// same path; keep saved worktrees that no longer exist so their sessions
/// stay grouped.
fn reconcile_worktrees(board: &mut Board, saved: Vec<Worktree>) {
    let mut remap: HashMap<WorktreeId, WorktreeId> = HashMap::new();
    let mut next = board.worktrees.iter().map(|w| w.id.0).max().unwrap_or(0) + 1;
    for old in saved {
        match board.worktrees.iter().find(|w| w.path == old.path) {
            Some(current) => {
                remap.insert(old.id, current.id);
            }
            None => {
                let id = WorktreeId(next);
                next += 1;
                remap.insert(old.id, id);
                board.worktrees.push(Worktree { id, ..old });
            }
        }
    }
    for session in &mut board.sessions {
        session.worktree = session.worktree.and_then(|w| remap.get(&w).copied());
    }
}

pub fn load_settings(data_dir: &Path) -> Settings {
    std::fs::read_to_string(settings_path(data_dir))
        .ok()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_settings(data_dir: &Path, settings: &Settings) -> io::Result<()> {
    let text = toml::to_string(settings).map_err(io::Error::other)?;
    write_atomic(&settings_path(data_dir), &text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentUpdate, Placement, Status};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("overhead-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn board_round_trips_through_toml() {
        let board = crate::mock::board();
        let repo = Path::new("/src/demo");
        let text = board_to_toml(&board, repo).unwrap();
        let dir = temp_dir("roundtrip");
        let path = board_path(&dir, repo);
        save_board_toml(&path, &text).unwrap();

        let loaded = load_board(&path, board.worktrees.clone()).unwrap().unwrap();
        assert_eq!(loaded.sessions.len(), board.sessions.len());
        assert_eq!(loaded.swarms.len(), board.swarms.len());
        // Same content, modulo live branches settling to "waiting".
        let mut settled = board.clone();
        settled.settle_after_load();
        assert_eq!(
            board_to_toml(&settled, repo).unwrap(),
            board_to_toml(&loaded, repo).unwrap()
        );
        assert!(text.contains("Design token refresh"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn loading_settles_live_branches_and_keeps_agent_sessions() {
        let mut board = Board::default();
        let trunk = board.create_agent_session(Placement::default(), "hi", "m");
        board.apply(AgentUpdate::Bound {
            target: trunk.clone(),
            agent_session: "acp-123".into(),
        });
        let repo = Path::new("/src/demo");
        let dir = temp_dir("settle");
        let path = board_path(&dir, repo);
        save_board_toml(&path, &board_to_toml(&board, repo).unwrap()).unwrap();

        let loaded = load_board(&path, Vec::new()).unwrap().unwrap();
        assert_eq!(loaded.node(&trunk).unwrap().status, Status::Waiting);
        assert_eq!(
            loaded.agent_sessions(),
            vec![(trunk, "acp-123".to_string())]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn worktrees_are_matched_by_path_not_id() {
        let board = crate::mock::board();
        let session = board.sessions[0].id;
        let saved_path = board
            .worktree(board.session(session).unwrap().worktree.unwrap())
            .unwrap()
            .path
            .clone();
        // Today git lists the worktrees in a different order.
        let mut current = board.worktrees.clone();
        current.reverse();
        for (i, w) in current.iter_mut().enumerate() {
            w.id = WorktreeId(i as u64 + 1);
        }
        let repo = Path::new("/src/demo");
        let dir = temp_dir("worktrees");
        let path = board_path(&dir, repo);
        save_board_toml(&path, &board_to_toml(&board, repo).unwrap()).unwrap();

        let loaded = load_board(&path, current).unwrap().unwrap();
        let wt = loaded.session(session).unwrap().worktree.unwrap();
        assert_eq!(loaded.worktree(wt).unwrap().path, saved_path);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn boards_saved_before_node_ids_get_them_on_load() {
        let board = crate::mock::board();
        let repo = Path::new("/src/demo");
        // Remove node ids only, as in a file written before they existed.
        fn strip(node: &mut toml::Table) {
            node.remove("id");
            if let Some(toml::Value::Array(forks)) = node.get_mut("forks") {
                for fork in forks {
                    if let toml::Value::Table(t) = fork {
                        strip(t);
                    }
                }
            }
        }
        let mut doc: toml::Table = board_to_toml(&board, repo).unwrap().parse().unwrap();
        if let Some(toml::Value::Array(sessions)) = doc.get_mut("sessions") {
            for session in sessions {
                if let Some(toml::Value::Table(root)) = session
                    .get_mut("body")
                    .and_then(|b| b.get_mut("Agent"))
                    .and_then(|a| a.get_mut("root"))
                {
                    strip(root);
                }
            }
        }
        let text = toml::to_string(&doc).unwrap();
        assert!(!text.contains("[sessions.body.Agent.root]\nid"));
        let dir = temp_dir("legacy-ids");
        let path = board_path(&dir, repo);
        save_board_toml(&path, &text).unwrap();
        let mut loaded = load_board(&path, board.worktrees.clone()).unwrap().unwrap();
        let root = loaded.root_target(loaded.sessions[0].id).unwrap();
        assert_ne!(root.node.0, 0);
        let fresh = loaded.alloc_node();
        assert_ne!(fresh, root.node);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_file_is_not_an_error() {
        let dir = temp_dir("missing");
        let path = board_path(&dir, Path::new("/nowhere"));
        assert!(load_board(&path, Vec::new()).unwrap().is_none());
    }

    #[test]
    fn board_file_names_are_stable() {
        let a = board_path(Path::new("/d"), Path::new("/src/my repo"));
        assert_eq!(a, board_path(Path::new("/d"), Path::new("/src/my repo")));
        assert!(a.to_string_lossy().contains("my_repo-"));
        assert_ne!(a, board_path(Path::new("/d"), Path::new("/other/my repo")));
    }

    #[test]
    fn settings_round_trip() {
        let dir = temp_dir("settings");
        let mut s = Settings::default();
        s.apply(&crate::settings::SettingChange::AgentModel("sonnet"));
        s.apply(&crate::settings::SettingChange::MaxZoom(3.0));
        save_settings(&dir, &s).unwrap();
        let loaded = load_settings(&dir);
        assert_eq!(loaded.agent_model, "sonnet");
        assert_eq!(loaded.max_zoom, 3.0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
