//! Saving and loading app state as TOML.
//!
//! - `settings.toml`: the user's [`Settings`].
//! - `boards/<repo>-<hash>.toml`: one board per repository — swarms,
//!   worktrees and the order of its sessions.
//! - `boards/<repo>-<hash>.sessions/<id>.toml`: one file per session, with
//!   its transcript and each branch's agent session id (so branches can be
//!   resumed). Only sessions that changed are rewritten on save, so a long
//!   transcript isn't rewritten every second.
//!
//! Files live in the platform data directory (override with
//! `$OVERHEAD_DATA_DIR`), never inside the user's repository. Writes are
//! atomic (temp file + rename) so a crash mid-save can't corrupt state.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{Board, Session, SessionId, Swarm, Worktree, WorktreeId};
use crate::settings::Settings;

/// Bump when the board format changes incompatibly.
const BOARD_VERSION: u32 = 1;

/// Where overhead keeps its files.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OVERHEAD_DATA_DIR") {
        return Some(PathBuf::from(dir));
    }
    default_data_dir().map(|dir| {
        // Dev builds keep to themselves, so a test run never touches the
        // boards and settings of the overhead you work in.
        if cfg!(debug_assertions) {
            dir.with_file_name(format!(
                "{}-dev",
                dir.file_name().unwrap_or_default().to_string_lossy()
            ))
        } else {
            dir
        }
    })
}

/// Where a release build keeps its data, per platform.
fn default_data_dir() -> Option<PathBuf> {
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

/// Holds a board's advisory lock (`<board>.lock`) while alive.
pub struct BoardLock {
    _file: std::fs::File,
}

/// Lock the board at `path` for this process. `Err(pid)` when another
/// overhead holds it (its pid, if it wrote one): open the board read-only
/// then, so two instances never overwrite each other. A filesystem that
/// can't lock counts as unlocked.
pub fn lock_board(path: &Path) -> Result<BoardLock, Option<u32>> {
    use std::io::{Read, Seek, Write};
    let lock_path = path.with_extension("lock");
    if let Some(parent) = lock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
    else {
        return Err(None);
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.set_len(0);
            let _ = file.rewind();
            let _ = write!(file, "{}", std::process::id());
            let _ = file.flush();
            Ok(BoardLock { _file: file })
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let mut text = String::new();
            let _ = file.read_to_string(&mut text);
            Err(text.trim().parse().ok())
        }
        Err(std::fs::TryLockError::Error(_)) => Ok(BoardLock { _file: file }),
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
    /// Boards saved before sessions had their own files keep them inline;
    /// they move out on the next save.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sessions: Vec<Session>,
    /// The sessions in `<board>.sessions/`, in board order.
    #[serde(default)]
    session_order: Vec<u64>,
    /// Helpers and swarms agents made with the board tools.
    #[serde(default, skip_serializing_if = "crate::model::Lineage::is_empty")]
    lineage: crate::model::Lineage,
    /// Labels and notes on sessions and swarms.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    annotations: Vec<crate::model::Annotation>,
    /// What the metadata model has named and labeled.
    #[serde(default, skip_serializing_if = "crate::meta::MetaState::is_empty")]
    meta: crate::meta::MetaState,
    /// Answered asides still on screen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    asides: Vec<crate::model::SavedAside>,
}

/// One session's file.
#[derive(Serialize, Deserialize)]
struct SessionFile {
    session: Session,
}

/// A board serialized for saving: the index plus one TOML text per session.
#[cfg(test)]
pub struct BoardSnapshot {
    index: String,
    sessions: Vec<(u64, String)>,
}

/// `<board>.sessions/`, next to the board file.
fn sessions_dir(board_path: &Path) -> PathBuf {
    board_path.with_extension("sessions")
}

/// A terminal session's saved history: `<board>.sessions/<id>.scrollback`.
pub fn scrollback_path(board_path: &Path, session: u64) -> PathBuf {
    sessions_dir(board_path).join(format!("{session}.scrollback"))
}

/// Write a terminal's history (atomically, like the board files).
pub fn save_scrollback(board_path: &Path, session: u64, text: &str) -> std::io::Result<()> {
    let path = scrollback_path(board_path, session);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("scrollback.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)
}

pub fn load_scrollback(board_path: &Path, session: u64) -> Option<String> {
    std::fs::read_to_string(scrollback_path(board_path, session))
        .ok()
        .filter(|t| !t.trim().is_empty())
}

/// Serialize a whole board for `repo` (every session: for tests and
/// exports; the app saves incrementally with [`changes_since`]).
#[cfg(test)]
pub fn snapshot_board(board: &Board, repo: &Path) -> Result<BoardSnapshot, toml::ser::Error> {
    let index = toml::to_string(&BoardFile {
        version: BOARD_VERSION,
        repo: repo.display().to_string(),
        swarms: board.swarms.clone(),
        worktrees: board.worktrees.clone(),
        sessions: Vec::new(),
        session_order: board.sessions.iter().map(|s| s.id.0).collect(),
        lineage: board.lineage.clone(),
        annotations: board.annotations.clone(),
        meta: board.meta.clone(),
        asides: board.asides.clone(),
    })?;
    let sessions = board
        .sessions
        .iter()
        .map(|s| toml::to_string(&SessionFile { session: s.clone() }).map(|text| (s.id.0, text)))
        .collect::<Result<_, _>>()?;
    Ok(BoardSnapshot { index, sessions })
}

/// What a save needs, taken on the UI thread without serializing anything:
/// the index's parts and clones of the sessions that changed since the last
/// save. [`save_changes`] serializes and writes it in the background.
pub struct BoardChanges {
    file: BoardFile,
    changed: Vec<Session>,
    live: Vec<u64>,
}

impl BoardChanges {
    /// Sessions in this save (for tests).
    #[cfg(test)]
    pub fn changed(&self) -> usize {
        self.changed.len()
    }
}

/// Each session's revision when it was last handed to a save.
pub type SavedRevisions = HashMap<SessionId, (u64, u64)>;

/// What changed since the last save (per `saved`, which is updated). Cheap:
/// compares revisions and clones only changed sessions (usually one or two).
pub fn changes_since(board: &Board, repo: &Path, saved: &mut SavedRevisions) -> BoardChanges {
    let mut changed = Vec::new();
    for s in &board.sessions {
        let rev = board.revision(s.id);
        if saved.get(&s.id) != Some(&rev) {
            changed.push(s.clone());
            saved.insert(s.id, rev);
        }
    }
    saved.retain(|id, _| board.session(*id).is_some());
    BoardChanges {
        file: BoardFile {
            version: BOARD_VERSION,
            repo: repo.display().to_string(),
            swarms: board.swarms.clone(),
            worktrees: board.worktrees.clone(),
            sessions: Vec::new(),
            session_order: board.sessions.iter().map(|s| s.id.0).collect(),
            lineage: board.lineage.clone(),
            annotations: board.annotations.clone(),
            meta: board.meta.clone(),
            asides: board.asides.clone(),
        },
        live: board.sessions.iter().map(|s| s.id.0).collect(),
        changed,
    }
}

/// Serialize and write [`changes_since`]'s result (off the UI thread): the
/// changed sessions' files, then the index, then remove files of sessions
/// that are gone.
pub fn save_changes(path: &Path, changes: &BoardChanges, written: &mut Written) -> io::Result<()> {
    let index = toml::to_string(&changes.file).map_err(io::Error::other)?;
    let dir = sessions_dir(path);
    std::fs::create_dir_all(&dir)?;
    for session in &changes.changed {
        let text = toml::to_string(&SessionFile {
            session: session.clone(),
        })
        .map_err(io::Error::other)?;
        let id = session.id.0;
        let hash = stable_hash(text.as_bytes());
        if written.get(&id) != Some(&hash) {
            write_atomic(&dir.join(format!("{id}.toml")), &text)?;
            written.insert(id, hash);
        }
    }
    write_atomic(path, &index)?;
    let live: std::collections::HashSet<u64> = changes.live.iter().copied().collect();
    written.retain(|id, _| live.contains(id));
    remove_stale(&dir, &live)
}

/// Remove files of sessions that are gone (and their terminal histories).
fn remove_stale(dir: &Path, live: &std::collections::HashSet<u64>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        let stale = name
            .to_str()
            .and_then(|n| {
                n.strip_suffix(".toml")
                    .or_else(|| n.strip_suffix(".scrollback"))
            })
            .and_then(|n| n.parse::<u64>().ok())
            .is_some_and(|id| !live.contains(&id));
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// What's on disk, so unchanged sessions aren't rewritten: session id →
/// hash of the text last written.
pub type Written = HashMap<u64, u64>;

/// Write a snapshot: the index, sessions whose text changed since the last
/// save (per `written`), and remove files of sessions that are gone.
#[cfg(test)]
pub fn save_board(path: &Path, snapshot: &BoardSnapshot, written: &mut Written) -> io::Result<()> {
    let dir = sessions_dir(path);
    std::fs::create_dir_all(&dir)?;
    for (id, text) in &snapshot.sessions {
        let hash = stable_hash(text.as_bytes());
        if written.get(id) != Some(&hash) {
            write_atomic(&dir.join(format!("{id}.toml")), text)?;
            written.insert(*id, hash);
        }
    }
    // The index last: it only names sessions whose files exist.
    write_atomic(path, &snapshot.index)?;
    let live: std::collections::HashSet<u64> =
        snapshot.sessions.iter().map(|(id, _)| *id).collect();
    written.retain(|id, _| live.contains(id));
    remove_stale(&dir, &live)
}

/// Sessions the last `load_board` left out because their files couldn't be
/// read (the app says how many; the details go to stderr).
static SKIPPED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Seconds since the epoch, for names of files moved aside.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// How many sessions loading left out since the last call.
pub fn take_skipped() -> usize {
    SKIPPED.swap(0, std::sync::atomic::Ordering::Relaxed)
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
    // Sessions inline (older boards), then those in their own files. A file
    // that's missing or unreadable loses that session, not the board.
    let dir = sessions_dir(path);
    let mut sessions = file.sessions;
    // Files the index doesn't list (e.g. an older build rewrote the index
    // without `session_order`) are loaded too, after the listed ones, so
    // switching builds can't hide sessions.
    let mut order = file.session_order;
    let listed: std::collections::HashSet<u64> = order
        .iter()
        .copied()
        .chain(sessions.iter().map(|s| s.id.0))
        .collect();
    let mut unlisted: Vec<u64> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".toml")?
                .parse::<u64>()
                .ok()
        })
        .filter(|id| !listed.contains(id))
        .collect();
    unlisted.sort_unstable();
    order.extend(unlisted);
    for result in read_sessions(&dir, &order) {
        match result {
            Ok(session) => sessions.push(session),
            Err(e) => {
                eprintln!("overhead: {e}");
                SKIPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    // `Board::new` assigns ids to nodes saved before ids existed.
    let mut board = Board::new(file.swarms, current, sessions);
    board.lineage = file.lineage;
    board.meta = file.meta;
    // Annotations of sessions or swarms that are gone go with them.
    board.annotations = file
        .annotations
        .into_iter()
        .filter(|a| board.has_subject(a.subject))
        .collect();
    // Asides on branches that are gone go with them.
    board.asides = file
        .asides
        .into_iter()
        .filter(|a| board.node(&a.target).is_some())
        .collect();
    reconcile_worktrees(&mut board, file.worktrees);
    board.settle_after_load();
    Ok(Some(board))
}

/// Read `<id>.toml` for each of `ids` from `dir`, in order, on several
/// threads (a 1,024-session board took ~480 ms on one). A file that can't
/// be read is moved aside as `<id>.toml.bad-<time>` (the next save removes
/// session files the board doesn't list, which would lose it for good).
fn read_sessions(dir: &Path, ids: &[u64]) -> Vec<Result<Session, String>> {
    let read = |id: &u64| {
        let path = dir.join(format!("{id}.toml"));
        std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|t| toml::from_str::<SessionFile>(&t).map_err(|e| e.to_string()))
            .map(|f| f.session)
            .map_err(|e| {
                let aside = path.with_extension(format!("toml.bad-{}", unix_now()));
                match std::fs::rename(&path, &aside) {
                    Ok(()) => format!(
                        "skipping {}: {e}; kept as {}",
                        path.display(),
                        aside.display()
                    ),
                    Err(_) => format!("skipping {}: {e}", path.display()),
                }
            })
    };
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, 8);
    let chunk = ids.len().div_ceil(threads).max(16);
    std::thread::scope(|scope| {
        let parts: Vec<_> = ids
            .chunks(chunk)
            .map(|ids| scope.spawn(move || ids.iter().map(read).collect::<Vec<_>>()))
            .collect();
        parts
            .into_iter()
            .flat_map(|p| p.join().unwrap_or_default())
            .collect()
    })
}

/// The board's own index couldn't be read: its sessions, from their own
/// files. Without the index their swarms, worktrees and loops are gone, so
/// they come back standalone; without this, the fresh board's first save
/// removed every session file it didn't list. Unreadable ones are counted
/// (`take_skipped`) and moved aside as usual.
pub fn recover_sessions(path: &Path, current: Vec<Worktree>) -> Board {
    let dir = sessions_dir(path);
    let mut ids: Vec<u64> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".toml")?
                .parse::<u64>()
                .ok()
        })
        .collect();
    ids.sort_unstable();
    let mut sessions = Vec::new();
    for result in read_sessions(&dir, &ids) {
        match result {
            Ok(mut session) => {
                session.swarm = None;
                session.worktree = None;
                sessions.push(session);
            }
            Err(e) => {
                eprintln!("overhead: {e}");
                SKIPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    let mut board = Board::new(Vec::new(), current, sessions);
    board.settle_after_load();
    board
}

/// Files loading set aside because they couldn't be read: the board's own
/// (`<board>.toml.bad-<time>`) and its sessions' (`<id>.toml.bad-<time>`).
pub fn set_aside_files(path: &Path) -> Vec<PathBuf> {
    let board_prefix = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| format!("{n}.bad-"));
    let mut out: Vec<PathBuf> = Vec::new();
    if let (Some(prefix), Some(parent)) = (board_prefix, path.parent()) {
        out.extend(
            std::fs::read_dir(parent)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(&prefix))
                }),
        );
    }
    out.extend(
        std::fs::read_dir(sessions_dir(path))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains(".toml.bad-"))
            }),
    );
    out.sort();
    out
}

/// Try the set-aside session files again (fixed by hand, or by a newer
/// build): those that read now are returned and their files removed; the
/// rest stay. Returns (sessions, files still unreadable).
pub fn reread_set_aside(path: &Path) -> (Vec<Session>, usize) {
    let mut sessions = Vec::new();
    let mut still = 0;
    for file in set_aside_files(path) {
        let is_session = file.parent() == Some(sessions_dir(path).as_path());
        let read = is_session
            .then(|| std::fs::read_to_string(&file).ok())
            .flatten()
            .and_then(|t| toml::from_str::<SessionFile>(&t).ok());
        match read {
            Some(f) => {
                let _ = std::fs::remove_file(&file);
                sessions.push(f.session);
            }
            None => still += 1,
        }
    }
    (sessions, still)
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
    // Loop runs remember where their branches work.
    for swarm in &mut board.swarms {
        if let Some(run) = &mut swarm.run {
            run.remap_worktrees(|w| remap.get(&w).copied());
        }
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
    #[test]
    fn terminal_history_round_trips_next_to_the_board() {
        let dir = std::env::temp_dir().join(format!("overhead-scrollback-{}", std::process::id()));
        let board = dir.join("boards/r-1.toml");
        assert_eq!(load_scrollback(&board, 7), None);
        save_scrollback(&board, 7, "$ ls\na.rs").unwrap();
        assert!(dir.join("boards/r-1.sessions/7.scrollback").exists());
        assert_eq!(load_scrollback(&board, 7).as_deref(), Some("$ ls\na.rs"));
        // Blank history counts as none.
        save_scrollback(&board, 7, "  \n").unwrap();
        assert_eq!(load_scrollback(&board, 7), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;
    use crate::model::{AgentUpdate, Placement, Status};

    /// Save in the current (split) format.
    fn save(path: &Path, board: &Board, repo: &Path) {
        save_board(
            path,
            &snapshot_board(board, repo).unwrap(),
            &mut Written::new(),
        )
        .unwrap();
    }

    /// The single-file format boards had before sessions got their own
    /// files (still loaded).
    fn board_to_toml(board: &Board, repo: &Path) -> Result<String, toml::ser::Error> {
        toml::to_string(&BoardFile {
            version: BOARD_VERSION,
            repo: repo.display().to_string(),
            swarms: board.swarms.clone(),
            worktrees: board.worktrees.clone(),
            sessions: board.sessions.clone(),
            session_order: Vec::new(),
            lineage: board.lineage.clone(),
            annotations: board.annotations.clone(),
            meta: board.meta.clone(),
            asides: board.asides.clone(),
        })
    }

    fn save_board_toml(path: &Path, toml: &str) -> io::Result<()> {
        write_atomic(path, toml)
    }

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
        save(&path, &board, repo);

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
    fn labels_and_notes_survive_a_restart() {
        use crate::model::Subject;
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "work", "m");
        let swarm = board.create_swarm("s");
        let session = Subject::Session(t.session);
        assert!(board.add_labels(session, "#blocked, needs review,  "));
        assert!(board.set_note(session, "Line one\n\nWhy: the API is flaky."));
        assert!(board.add_labels(Subject::Swarm(swarm), "q3"));
        board.set_auto_labels(session, &["risky".to_string()]);
        board.meta.titled.push((t.session, 2));
        board.rename(Subject::Swarm(swarm), "auth");
        let repo = Path::new("/src/demo");
        let dir = temp_dir("annotations");
        let path = board_path(&dir, repo);
        save(&path, &board, repo);

        let loaded = load_board(&path, Vec::new()).unwrap().unwrap();
        assert_eq!(loaded.labels(session), ["blocked", "needs review"]);
        assert_eq!(loaded.note(session), "Line one\n\nWhy: the API is flaky.");
        assert_eq!(loaded.labels(Subject::Swarm(swarm)), ["q3"]);
        assert_eq!(loaded.annotation(session).unwrap().auto_labels, ["risky"]);
        assert_eq!(loaded.meta.titled, [(t.session, 2)]);
        assert!(loaded.meta.human_named.contains(&Subject::Swarm(swarm)));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Answered asides survive a restart; ones on a branch that's gone don't.
    #[test]
    fn asides_survive_a_restart() {
        use crate::model::{NodeId, SavedAside, Target};
        let mut board = Board::default();
        let t = board.create_agent_session(Placement::default(), "first", "m");
        let aside = |target: Target| SavedAside {
            target,
            question: "How's it going?".into(),
            answer: "Halfway.".into(),
            session: Some("copy-1".into()),
        };
        board.asides.push(aside(t.clone()));
        board.asides.push(aside(Target {
            session: t.session,
            node: NodeId(99),
        }));
        let repo = Path::new("/src/demo");
        let dir = temp_dir("asides");
        let path = board_path(&dir, repo);
        save(&path, &board, repo);
        let loaded = load_board(&path, Vec::new()).unwrap().unwrap();
        assert_eq!(loaded.asides, [aside(t)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn incremental_saves_write_only_changes_and_load_like_a_full_save() {
        use crate::model::{EntryKind, Subject};
        let mut board = Board::default();
        let a = board.create_agent_session(Placement::default(), "first", "m");
        let b = board.create_agent_session(Placement::default(), "second", "m");
        let c = board.create_agent_session(Placement::default(), "third", "m");
        let repo = Path::new("/src/demo");
        let dir = temp_dir("incremental");
        let path = board_path(&dir, repo);
        let mut saved = SavedRevisions::new();
        let mut written = Written::new();

        // The first save has everything.
        let changes = changes_since(&board, repo, &mut saved);
        assert_eq!(changes.changed(), 3);
        save_changes(&path, &changes, &mut written).unwrap();
        // Nothing changed: nothing to serialize.
        assert_eq!(changes_since(&board, repo, &mut saved).changed(), 0);

        // Output streams into one; another is renamed and labeled; one goes.
        board.apply(AgentUpdate::Chunk {
            target: a.clone(),
            kind: EntryKind::Message,
            id: Some("m".into()),
            text: "streamed".into(),
        });
        board.rename(Subject::Session(b.session), "Renamed");
        board.add_labels(Subject::Session(b.session), "blocked");
        board.remove_session(c.session);
        let changes = changes_since(&board, repo, &mut saved);
        assert_eq!(changes.changed(), 2, "only the two that changed");
        save_changes(&path, &changes, &mut written).unwrap();
        assert!(
            !sessions_dir(&path)
                .join(format!("{}.toml", c.session.0))
                .exists(),
            "a removed session's file goes"
        );

        // What loads is what a full save would have written.
        let loaded = load_board(&path, Vec::new()).unwrap().unwrap();
        let mut settled = board.clone();
        settled.settle_after_load();
        assert_eq!(
            board_to_toml(&settled, repo).unwrap(),
            board_to_toml(&loaded, repo).unwrap()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn lineage_survives_a_restart() {
        let mut board = Board::default();
        let lead = board.create_agent_session(Placement::default(), "lead", "m");
        let helper = board.create_agent_session(Placement::default(), "helper", "m");
        board.record_spawn(&lead, &helper, false);
        let branch = board.add_child_branch(&lead, "a helper branch").unwrap();
        board.record_spawn(&lead, &branch, true);
        let swarm = board.create_swarm("made by lead");
        board.record_swarm(lead.session, swarm);
        let repo = Path::new("/src/demo");
        let dir = temp_dir("lineage");
        let path = board_path(&dir, repo);
        save(&path, &board, repo);

        let loaded = load_board(&path, Vec::new()).unwrap().unwrap();
        assert_eq!(loaded.spawned_by(&helper), Some(&lead));
        assert_eq!(loaded.spawned_by(&branch), Some(&lead));
        assert_eq!(loaded.spawned_by(&lead), None);
        assert_eq!(loaded.helpers_of(lead.session), 2);
        assert_eq!(loaded.spawn_depth(&branch), 1);
        assert!(loaded.created_swarm(lead.session, swarm));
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
        save(&path, &board, repo);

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
        save(&path, &board, repo);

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
    fn sessions_live_in_their_own_files_and_only_changes_are_rewritten() {
        let mut board = crate::mock::board();
        let repo = Path::new("/src/demo");
        let dir = temp_dir("split");
        let path = board_path(&dir, repo);
        let mut written = Written::new();
        save_board(&path, &snapshot_board(&board, repo).unwrap(), &mut written).unwrap();
        let files = sessions_dir(&path);
        assert_eq!(
            std::fs::read_dir(&files).unwrap().count(),
            board.sessions.len()
        );
        // The index doesn't carry transcripts.
        let index = std::fs::read_to_string(&path).unwrap();
        assert!(!index.contains("Design token refresh"), "{index}");

        // Change one session: only its file is rewritten.
        let mtime = |id: u64| {
            std::fs::metadata(files.join(format!("{id}.toml")))
                .unwrap()
                .modified()
                .unwrap()
        };
        let (a, b) = (board.sessions[0].id.0, board.sessions[1].id.0);
        let before = (mtime(a), mtime(b));
        std::thread::sleep(std::time::Duration::from_millis(20));
        board.retitle(board.sessions[1].id, "Renamed".into());
        save_board(&path, &snapshot_board(&board, repo).unwrap(), &mut written).unwrap();
        assert_eq!(mtime(a), before.0, "unchanged session not rewritten");
        assert_ne!(mtime(b), before.1);

        // A deleted session's file (and terminal history) goes away; a
        // corrupt file skips just it.
        save_scrollback(&path, board.sessions[0].id.0, "$ ls").unwrap();
        save_scrollback(&path, b, "$ pwd").unwrap();
        let gone = board.sessions.remove(0).id.0;
        save_board(&path, &snapshot_board(&board, repo).unwrap(), &mut written).unwrap();
        assert!(!files.join(format!("{gone}.toml")).exists());
        assert!(!files.join(format!("{gone}.scrollback")).exists());
        assert_eq!(load_scrollback(&path, b).as_deref(), Some("$ pwd"));
        std::fs::write(files.join(format!("{b}.toml")), "not toml [").unwrap();
        let loaded = load_board(&path, board.worktrees.clone()).unwrap().unwrap();
        assert_eq!(loaded.sessions.len(), board.sessions.len() - 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn session_files_missing_from_the_index_still_load() {
        let board = crate::mock::board();
        let repo = Path::new("/src/demo");
        let dir = temp_dir("unlisted");
        let path = board_path(&dir, repo);
        save(&path, &board, repo);
        // An older build rewrote the index without `session_order`.
        let mut index: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        index.remove("session_order");
        std::fs::write(&path, toml::to_string(&index).unwrap()).unwrap();
        let loaded = load_board(&path, board.worktrees.clone()).unwrap().unwrap();
        assert_eq!(loaded.sessions.len(), board.sessions.len());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unreadable_sessions_are_left_out_and_counted() {
        let board = crate::mock::board();
        let repo = Path::new("/src/demo");
        let dir = temp_dir("unreadable");
        let path = board_path(&dir, repo);
        save(&path, &board, repo);
        let first = board.sessions[0].id;
        std::fs::write(
            sessions_dir(&path).join(format!("{}.toml", first.0)),
            "not = [toml",
        )
        .unwrap();
        let loaded = load_board(&path, board.worktrees.clone()).unwrap().unwrap();
        assert_eq!(loaded.sessions.len(), board.sessions.len() - 1);
        // Other tests load boards in parallel, so at least this one.
        assert!(take_skipped() >= 1);
        // The unreadable file is kept, under a name saving won't remove.
        save(&path, &loaded, repo);
        let kept: Vec<String> = std::fs::read_dir(sessions_dir(&path))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(&format!("{}.toml.bad-", first.0)))
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn set_aside_sessions_come_back_once_they_read() {
        let board = crate::mock::board();
        let repo = Path::new("/src/demo");
        let dir = temp_dir("retry");
        let path = board_path(&dir, repo);
        save(&path, &board, repo);
        let first = &board.sessions[0];
        let file = sessions_dir(&path).join(format!("{}.toml", first.id.0));
        let good = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, "not = [toml").unwrap();
        let mut loaded = load_board(&path, board.worktrees.clone()).unwrap().unwrap();
        let set_aside = set_aside_files(&path);
        assert_eq!(set_aside.len(), 1, "{set_aside:?}");
        // Still broken: nothing comes back, the file stays.
        assert_eq!(reread_set_aside(&path).0.len(), 0);
        assert_eq!(set_aside_files(&path).len(), 1);
        // Fixed by hand: it comes back (under its own id, which is free)
        // and the set-aside file goes.
        std::fs::write(&set_aside[0], good).unwrap();
        let (sessions, still) = reread_set_aside(&path);
        assert_eq!((sessions.len(), still), (1, 0));
        let ids = loaded.restore_sessions(sessions);
        assert_eq!(ids, vec![first.id]);
        assert_eq!(loaded.sessions.len(), board.sessions.len());
        assert_eq!(loaded.session(first.id).unwrap().title, first.title);
        assert!(set_aside_files(&path).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unreadable_board_keeps_its_sessions() {
        let board = crate::mock::board();
        let repo = Path::new("/src/demo");
        let dir = temp_dir("badindex");
        let path = board_path(&dir, repo);
        save(&path, &board, repo);
        std::fs::write(&path, "version = [").unwrap();
        assert!(load_board(&path, board.worktrees.clone()).is_err());
        let recovered = recover_sessions(&path, board.worktrees.clone());
        assert_eq!(recovered.sessions.len(), board.sessions.len());
        assert!(recovered.swarms.is_empty());
        assert!(recovered.sessions.iter().all(|s| s.swarm.is_none()));
        // Saved again, it loads like any board.
        save(&path, &recovered, repo);
        let again = load_board(&path, board.worktrees.clone()).unwrap().unwrap();
        assert_eq!(again.sessions.len(), board.sessions.len());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn single_file_boards_load_and_move_out_on_save() {
        let board = crate::mock::board();
        let repo = Path::new("/src/demo");
        let dir = temp_dir("migrate");
        let path = board_path(&dir, repo);
        save_board_toml(&path, &board_to_toml(&board, repo).unwrap()).unwrap();
        let loaded = load_board(&path, board.worktrees.clone()).unwrap().unwrap();
        assert_eq!(loaded.sessions.len(), board.sessions.len());
        save(&path, &loaded, repo);
        let index = std::fs::read_to_string(&path).unwrap();
        assert!(!index.contains("[[sessions]]"));
        let again = load_board(&path, board.worktrees.clone()).unwrap().unwrap();
        assert_eq!(again.sessions.len(), board.sessions.len());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn one_overhead_holds_a_board_at_a_time() {
        let dir = temp_dir("lock");
        let path = board_path(&dir, Path::new("/src/demo"));
        let first = lock_board(&path).expect("free board locks");
        // A second holder (another overhead) is refused, and told who has it.
        assert_eq!(lock_board(&path).err(), Some(Some(std::process::id())));
        drop(first);
        // Released when the holder goes away (quits or crashes). Other tests
        // fork processes, and a child holds a copy of our descriptors until it
        // execs (they're close-on-exec), so allow the release a moment.
        let relocked = (0..100).any(|_| {
            lock_board(&path).is_ok() || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                false
            }
        });
        assert!(relocked, "lock released after its holder dropped it");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dev_builds_keep_their_own_data() {
        // `$OVERHEAD_DATA_DIR` always wins; nothing to check then.
        if std::env::var_os("OVERHEAD_DATA_DIR").is_some() {
            return;
        }
        let (Some(dev), Some(release)) = (data_dir(), default_data_dir()) else {
            return;
        };
        // Tests build with debug assertions, like `cargo run`.
        assert_eq!(dev.parent(), release.parent());
        assert_eq!(
            dev.file_name().unwrap().to_string_lossy(),
            format!("{}-dev", release.file_name().unwrap().to_string_lossy())
        );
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
