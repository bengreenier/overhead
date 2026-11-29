//! overhead: a gpui app for watching and steering agent swarms (and terminals)
//! on an infinite canvas.

mod acp;
mod anim;
mod app_tools;
mod assets;
mod backend;
mod board_tools;
mod bridge;
mod canvas;
mod commands;
mod composer;
mod dry_run;
mod find;
mod forms;
mod fps;
mod grouping;
mod input;
mod jev;
mod layout;
mod loop_library;
mod loops;
mod markdown;
mod meta;
mod mock;
mod model;
mod notify;
mod palette;
mod perf;
#[cfg(test)]
mod perf_smoke;
mod persist;
mod repo;
mod settings;
mod terminal;
mod text;
mod theme;
mod tool_detail;
mod tooltip;
mod workspace;

use gpui::{
    App, Application, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowOptions, prelude::*, px, size,
};

use commands::{
    ActualSize, AllowSelected, ChooseSelectedBranch, ComposeFork, ComposeNewSession, ComposeReply,
    DeleteSelectedSession, ExploreAlternatives, InterruptSelected, NewTerminalSession,
    NextNeedsInput, Quit, RejectSelected, ToggleCommandPalette, ToggleSettings, UpdateSetting,
    ZoomIn, ZoomOut, ZoomToFit,
};
use settings::{CloseSettings, Settings};
use theme::Theme;
use workspace::Workspace;

/// Where plain keys belong to the canvas: the workspace, but not a
/// terminal or the Settings overlay.
const CANVAS_KEYS: &str = "Workspace && !Terminal && !SettingsOverlay";

/// What the window shows.
enum Launch {
    /// The scripted demo board with a mock backend (`--demo`).
    Demo,
    /// A real repository's worktrees, with agents over ACP.
    Repo(std::path::PathBuf),
}

/// Load a saved board. A file that can't be read is moved aside (never
/// overwritten) so nothing is lost, and the app starts with a fresh board.
fn load_or_quarantine(
    path: &std::path::Path,
    worktrees: Vec<model::Worktree>,
    cx: &mut gpui::App,
) -> Option<model::Board> {
    let loaded = persist::load_board(path, worktrees);
    // Sessions that couldn't be read were left out; say so.
    let skipped = persist::take_skipped();
    if skipped > 0 {
        workspace::AppWarnings::push(
            format!(
                "{skipped} saved session{} couldn't be read and {} left out (kept as .bad files next to the board)",
                if skipped == 1 { "" } else { "s" },
                if skipped == 1 { "was" } else { "were" }
            ),
            cx,
        );
    }
    match loaded {
        Ok(board) => board,
        Err(e) => {
            let aside = path.with_extension(format!("toml.bad-{}", persist::unix_now()));
            eprintln!("overhead: {e}");
            let _ = std::fs::rename(path, &aside);
            // Without this the board just looks empty, as if work was lost.
            workspace::AppWarnings::push(
                format!(
                    "Couldn't read the saved board, so this one starts empty; the old file is kept as {}",
                    aside.file_name().map_or_else(
                        || aside.display().to_string(),
                        |n| n.to_string_lossy().into_owned()
                    )
                ),
                cx,
            );
            None
        }
    }
}

/// `overhead_app [--demo] [repo-dir]`
fn parse_args() -> Launch {
    let mut demo = false;
    let mut dir = None;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--demo" => demo = true,
            "-h" | "--help" => {
                println!(
                    "usage: overhead_app [--demo] [repo-dir]\n       overhead_app mcp   (stdio MCP relay for outside agents)"
                );
                std::process::exit(0);
            }
            path => dir = Some(std::path::PathBuf::from(path)),
        }
    }
    if demo {
        return Launch::Demo;
    }
    let dir = dir
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| ".".into());
    Launch::Repo(dir.canonicalize().unwrap_or(dir))
}

fn main() {
    // `overhead mcp`: relay an outside agent's MCP to the running app.
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        bridge::run_client();
    }
    let launch = parse_args();
    Application::new()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            cx.set_global(Theme::dark());
            let data_dir = persist::data_dir();
            cx.set_global(
                data_dir
                    .as_deref()
                    .map(persist::load_settings)
                    .unwrap_or_default(),
            );

            // App-level handlers: settings changes from anywhere (overlay, palette,
            // menus) land here, and are saved immediately (they're tiny).
            // The demo reads your settings but never writes them.
            let settings_dir = data_dir
                .clone()
                .filter(|_| matches!(launch, Launch::Repo(_)));
            cx.on_action(move |action: &UpdateSetting, cx| {
                cx.update_global::<Settings, _>(|settings, _| settings.apply(&action.0));
                if let Some(dir) = &settings_dir
                    && let Err(e) = persist::save_settings(dir, cx.global::<Settings>())
                {
                    workspace::AppWarnings::push(
                        format!("Couldn't save settings ({e}); the change lasts until you quit"),
                        cx,
                    );
                }
            });
            cx.on_action(|_: &Quit, cx| cx.quit());

            cx.bind_keys([
                // Last binding for an action is the one shown in the UI.
                KeyBinding::new("cmd-shift-p", ToggleCommandPalette, None),
                KeyBinding::new("cmd-k", ToggleCommandPalette, None),
                KeyBinding::new("cmd-f", commands::Find, None),
                KeyBinding::new("cmd-g", commands::FindNext, None),
                KeyBinding::new("cmd-shift-g", commands::FindPrevious, None),
                KeyBinding::new("cmd-,", ToggleSettings, None),
                KeyBinding::new("escape", CloseSettings, Some("SettingsOverlay")),
                // ⌘⎋ never reaches the app on macOS, so ⌘E leaves a terminal.
                KeyBinding::new("cmd-e", commands::BlurTerminal, Some("Terminal")),
                KeyBinding::new("cmd-shift-l", commands::TogglePlanningSelected, None),
                KeyBinding::new("cmd-v", commands::TerminalPaste, Some("Terminal")),
                // On the canvas: copy the selected branch's latest reply. Text
                // inputs bind their own ⌘C, which wins while they're focused.
                KeyBinding::new("cmd-c", commands::CopySelected, None),
                KeyBinding::new("cmd-c", commands::TerminalCopy, Some("Terminal")),
                KeyBinding::new("cmd-=", ZoomIn, None),
                KeyBinding::new("cmd--", ZoomOut, None),
                KeyBinding::new("cmd-0", ZoomToFit, None),
                KeyBinding::new("cmd-1", ActualSize, None),
                KeyBinding::new("cmd-n", ComposeNewSession, None),
                KeyBinding::new("cmd-t", NewTerminalSession, None),
                KeyBinding::new("cmd-l", ComposeReply, None),
                KeyBinding::new("cmd-shift-d", ComposeFork, None),
                KeyBinding::new("cmd-d", ExploreAlternatives, None),
                KeyBinding::new("cmd-j", NextNeedsInput, None),
                KeyBinding::new("cmd-.", InterruptSelected, None),
                KeyBinding::new("cmd-shift-enter", ChooseSelectedBranch, None),
                KeyBinding::new("cmd-y", AllowSelected, None),
                KeyBinding::new("cmd-shift-y", RejectSelected, None),
                KeyBinding::new("cmd-backspace", DeleteSelectedSession, None),
                KeyBinding::new("cmd-z", commands::UndoDelete, Some("Workspace")),
                KeyBinding::new("cmd-shift-z", commands::RedoPlan, Some("Workspace")),
                KeyBinding::new("backspace", commands::DeletePlanStep, Some("Workspace")),
                // Arrow keys move between branches on the canvas; not while
                // typing (inputs bind their own), in a terminal (it gets
                // every key) or in Settings.
                KeyBinding::new(
                    "left",
                    commands::SelectNeighbor(commands::Direction::Left),
                    Some(CANVAS_KEYS),
                ),
                KeyBinding::new(
                    "right",
                    commands::SelectNeighbor(commands::Direction::Right),
                    Some(CANVAS_KEYS),
                ),
                KeyBinding::new(
                    "up",
                    commands::SelectNeighbor(commands::Direction::Up),
                    Some(CANVAS_KEYS),
                ),
                KeyBinding::new(
                    "down",
                    commands::SelectNeighbor(commands::Direction::Down),
                    Some(CANVAS_KEYS),
                ),
                KeyBinding::new("delete", commands::DeletePlanStep, Some("Workspace")),
                KeyBinding::new("cmd-q", Quit, None),
            ]);
            cx.bind_keys(input::bindings());

            cx.set_menus(vec![
                Menu {
                    name: "overhead".into(),
                    items: vec![MenuItem::action("Quit overhead", Quit)],
                },
                Menu {
                    name: "Session".into(),
                    items: vec![
                        MenuItem::action("New Agent Session…", ComposeNewSession),
                        MenuItem::action("New Terminal Session", NewTerminalSession),
                        MenuItem::separator(),
                        MenuItem::action("Reply to Selected Branch", ComposeReply),
                        MenuItem::action("Fork Selected Branch…", ComposeFork),
                        MenuItem::action("Explore Alternatives", ExploreAlternatives),
                        MenuItem::action("Choose Selected Branch", ChooseSelectedBranch),
                        MenuItem::action("Interrupt Selected Branch", InterruptSelected),
                        MenuItem::action("Allow Selected Request", AllowSelected),
                        MenuItem::action("Reject Selected Request", RejectSelected),
                        MenuItem::separator(),
                        MenuItem::action("Next Branch Needing Input", NextNeedsInput),
                        MenuItem::separator(),
                        MenuItem::action("Delete Selected Session", DeleteSelectedSession),
                    ],
                },
                Menu {
                    name: "View".into(),
                    items: vec![
                        MenuItem::action("Command Palette…", ToggleCommandPalette),
                        MenuItem::action("Find…", commands::Find),
                        MenuItem::action("Find Next", commands::FindNext),
                        MenuItem::action("Find Previous", commands::FindPrevious),
                        MenuItem::action("Settings…", ToggleSettings),
                        MenuItem::separator(),
                        MenuItem::action("Zoom In", ZoomIn),
                        MenuItem::action("Zoom Out", ZoomOut),
                        MenuItem::action("Zoom to Fit", ZoomToFit),
                        MenuItem::action("Actual Size", ActualSize),
                    ],
                },
            ]);

            let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("overhead".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    let (board, backend, persistence): (
                        model::Board,
                        Box<dyn backend::AgentBackend>,
                        Option<workspace::Persistence>,
                    ) = match &launch {
                        // The demo always starts fresh and is never saved.
                        Launch::Demo => {
                            let (board, backend) = mock::seed();
                            cx.set_global(settings::AgentInfo {
                                source: "the demo's simulated agent".into(),
                                demo: true,
                                ..Default::default()
                            });
                            (board, Box::new(backend), None)
                        }
                        Launch::Repo(dir) => {
                            let worktrees = repo::worktrees(dir);
                            let persistence = data_dir.as_deref().map(|data| {
                                let path = persist::board_path(data, dir);
                                // One overhead per board: a second one is read-only.
                                let (lock, read_only) = match persist::lock_board(&path) {
                                    Ok(lock) => (Some(lock), None),
                                    Err(pid) => (None, Some(pid)),
                                };
                                workspace::Persistence {
                                    path,
                                    repo: dir.clone(),
                                    _lock: lock,
                                    read_only,
                                }
                            });
                            let board = persistence
                                .as_ref()
                                .and_then(|p| load_or_quarantine(&p.path, worktrees.clone(), cx))
                                .unwrap_or_else(|| model::Board::for_worktrees(worktrees));
                            (
                                board,
                                {
                                    let setting = cx.global::<Settings>().agent_command.clone();
                                    let (backend, info) = acp::spawn_agent(setting.as_deref());
                                    cx.set_global(info);
                                    Box::new(backend)
                                },
                                persistence,
                            )
                        }
                    };
                    cx.new(|cx| Workspace::new(board, backend, persistence, window, cx))
                },
            )
            .expect("failed to open window");

            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}
