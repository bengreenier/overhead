//! overhead: a gpui app for watching and steering agent swarms (and terminals)
//! on an infinite canvas.

mod acp;
mod agent_download;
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
mod help;
mod input;
mod jev;
mod keymap;
mod labels;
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
mod syntax;
mod terminal;
mod text;
mod theme;
mod tool_detail;
mod tooltip;
mod workspace;

use gpui::{
    App, Application, Bounds, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions,
    prelude::*, px, size,
};

use commands::{
    ActualSize, AllowSelected, ChooseSelectedBranch, ComposeFork, ComposeNewSession, ComposeReply,
    DeleteSelectedSession, ExploreAlternatives, InterruptSelected, NewTerminalSession,
    NextNeedsInput, Quit, RejectSelected, ToggleCommandPalette, ToggleSettings, UpdateSetting,
    ZoomIn, ZoomOut, ZoomToFit,
};
use settings::Settings;
use theme::Theme;
use workspace::Workspace;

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
    let loaded = persist::load_board(path, worktrees.clone());
    let board = match loaded {
        Ok(board) => board,
        Err(e) => {
            let aside = path.with_extension(format!("toml.bad-{}", persist::unix_now()));
            eprintln!("overhead: {e}");
            let _ = std::fs::rename(path, &aside);
            let name = aside.file_name().map_or_else(
                || aside.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            // Its sessions live in their own files: bring them back (the
            // fresh board's first save would otherwise remove them).
            let recovered = persist::recover_sessions(path, worktrees);
            let n = recovered.sessions.len();
            workspace::AppWarnings::push(
                if n == 0 {
                    format!(
                        "Couldn't read the saved board, so this one starts empty; the old file is kept as {name}"
                    )
                } else {
                    format!(
                        "Couldn't read the saved board; recovered {}, without their swarms or loops (old file: {name})",
                        model::plural(n, "session")
                    )
                },
                cx,
            );
            (n > 0).then_some(recovered)
        }
    };
    // Sessions that couldn't be read were left out; say so.
    let skipped = persist::take_skipped();
    if skipped > 0 {
        workspace::AppWarnings::push(
            format!(
                "{skipped} saved session{} couldn't be read and {} left out; see \"Files that couldn't be read\" in the command palette",
                if skipped == 1 { "" } else { "s" },
                if skipped == 1 { "was" } else { "were" }
            ),
            cx,
        );
    }
    board
}

/// Bind every shortcut from the keymap table plus the user's changes, and
/// rebuild the menus so they show the same keys. Runs at launch and
/// whenever a shortcut changes.
fn rebind_keys(cx: &mut App) {
    let bindings = keymap::bindings(&cx.global::<Settings>().keybindings);
    cx.clear_key_bindings();
    cx.bind_keys(bindings);
    cx.set_menus(menus());
}

fn menus() -> Vec<Menu> {
    vec![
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
        Menu {
            name: "Help".into(),
            items: vec![MenuItem::action(
                "Shortcuts and Terms",
                commands::ToggleHelp,
            )],
        },
    ]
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
    // `overhead demo-shell <name> <dir>`: the demo's stand-in for a shell.
    if std::env::args().nth(1).as_deref() == Some("demo-shell") {
        let mut args = std::env::args().skip(2);
        let name = args.next().unwrap_or_default();
        let dir = args.next().unwrap_or_else(|| "~".into());
        mock::demo_shell(&name, &dir);
    }
    let launch = parse_args();
    Application::new()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            text::init_fonts(cx.text_system());
            let data_dir = persist::data_dir();
            cx.set_global(
                data_dir
                    .as_deref()
                    .map(persist::load_settings)
                    .unwrap_or_default(),
            );
            apply_theme(cx);

            // App-level handlers: settings changes from anywhere (overlay, palette,
            // menus) land here, and are saved immediately (they're tiny).
            // The demo reads your settings but never writes them.
            let settings_dir = data_dir
                .clone()
                .filter(|_| matches!(launch, Launch::Repo(_)));
            cx.on_action(move |action: &UpdateSetting, cx| {
                let keys_before = cx.global::<Settings>().keybindings.clone();
                cx.update_global::<Settings, _>(|settings, _| settings.apply(&action.0));
                if cx.global::<Settings>().keybindings != keys_before {
                    rebind_keys(cx);
                }
                apply_theme(cx);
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
            cx.on_action(|_: &ToggleSettings, cx| settings::open_window(cx));
            cx.on_action(|_: &crate::commands::OpenAgentSettings, cx| {
                settings::open_window_at(cx, settings::Section::Agents)
            });

            rebind_keys(cx);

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
                            // A downloaded Claude adapter: tidy old versions,
                            // look for a newer one (in the background).
                            settings::start_agent_upkeep(cx);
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
                if cx.windows().into_iter().all(settings::is_settings_window) {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}

/// Set the theme the appearance setting asks for (with "Match system", the
/// system's light or dark mode right now); a no-op when it's already set.
pub(crate) fn apply_theme(cx: &mut App) {
    // The window's own chrome (title bar, menus) first: with "Match system"
    // the app stops forcing a look, so the read below sees the system's.
    set_native_appearance(cx.global::<Settings>().appearance);
    let system_light = matches!(
        cx.window_appearance(),
        gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
    );
    let light = cx.global::<Settings>().appearance.is_light(system_light);
    if cx.try_global::<Theme>().is_some_and(|t| t.light == light) {
        return;
    }
    cx.set_global(Theme::for_light(light));
    cx.refresh_windows();
}

/// Force macOS's own window chrome to the chosen look, so a light board
/// doesn't sit under a dark title bar (or the reverse); `None` follows the
/// system.
#[cfg(target_os = "macos")]
fn set_native_appearance(appearance: settings::Appearance) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let name = match appearance {
        settings::Appearance::Dark => Some(unsafe { NSAppearanceNameDarkAqua }),
        settings::Appearance::Light => Some(unsafe { NSAppearanceNameAqua }),
        settings::Appearance::System => None,
    };
    let forced = name.and_then(NSAppearance::appearanceNamed);
    NSApplication::sharedApplication(mtm).setAppearance(forced.as_deref());
}

#[cfg(not(target_os = "macos"))]
fn set_native_appearance(_: settings::Appearance) {}
