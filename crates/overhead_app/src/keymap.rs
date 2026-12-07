//! The app's shortcuts: one table of defaults, the user's changes on top
//! (`Settings::keybindings`), and the rules a new shortcut must follow.
//!
//! The table is the single source: `main.rs` binds from it, Settings →
//! Keybindings lists and edits it, and hints elsewhere ask the live keymap
//! ([`keys`]) instead of spelling keys out, so a changed shortcut shows
//! everywhere. Text-editing keys (`input::bindings`) and a few plain keys
//! that only work in one place stay fixed.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{Action, App, DummyKeyboardMapper, KeyBinding, KeyBindingContextPredicate, Keystroke};

use crate::commands::{self, *};
use crate::settings::CloseSettings;

/// One shortcut the user can change.
pub struct Shortcut {
    /// Stable name in `settings.toml`.
    pub id: &'static str,
    pub label: &'static str,
    /// Defaults; the last one is the one shown.
    pub keys: &'static [&'static str],
    /// Key context it applies in (None: everywhere).
    pub context: Option<&'static str>,
    pub action: fn() -> Box<dyn Action>,
}

macro_rules! shortcut {
    ($id:literal, $label:literal, [$($key:literal),*], $context:expr, $action:expr) => {
        Shortcut {
            id: $id,
            label: $label,
            keys: &[$($key),*],
            context: $context,
            action: || Box::new($action),
        }
    };
}

/// Every changeable shortcut, in the order Settings lists them.
pub fn shortcuts() -> Vec<Shortcut> {
    let terminal = Some("Terminal");
    let workspace = Some("Workspace");
    vec![
        shortcut!(
            "command_palette",
            "Command palette",
            ["cmd-shift-p", "cmd-k"],
            None,
            ToggleCommandPalette
        ),
        shortcut!("settings", "Open settings", ["cmd-,"], None, ToggleSettings),
        shortcut!("help", "Shortcuts and terms", ["cmd-/"], None, ToggleHelp),
        shortcut!("find", "Find", ["cmd-f"], None, commands::Find),
        shortcut!(
            "find_next",
            "Find next",
            ["cmd-g"],
            None,
            commands::FindNext
        ),
        shortcut!(
            "find_previous",
            "Find previous",
            ["cmd-shift-g"],
            None,
            commands::FindPrevious
        ),
        shortcut!("zoom_in", "Zoom in", ["cmd-="], None, ZoomIn),
        shortcut!("zoom_out", "Zoom out", ["cmd--"], None, ZoomOut),
        shortcut!("zoom_to_fit", "Zoom to fit", ["cmd-0"], None, ZoomToFit),
        shortcut!("actual_size", "Actual size", ["cmd-1"], None, ActualSize),
        shortcut!(
            "new_session",
            "New agent session",
            ["cmd-n"],
            None,
            ComposeNewSession
        ),
        shortcut!(
            "new_terminal",
            "New terminal session",
            ["cmd-t"],
            None,
            NewTerminalSession
        ),
        shortcut!(
            "reply",
            "Reply to selected branch",
            ["cmd-l"],
            None,
            ComposeReply
        ),
        shortcut!(
            "fork",
            "Fork selected branch with prompt",
            ["cmd-shift-d"],
            None,
            ComposeFork
        ),
        shortcut!(
            "explore",
            "Explore alternatives",
            ["cmd-d"],
            None,
            ExploreAlternatives
        ),
        shortcut!(
            "next_needs_input",
            "Next branch needing input",
            ["cmd-j"],
            None,
            NextNeedsInput
        ),
        shortcut!(
            "interrupt",
            "Interrupt selected branch",
            ["cmd-."],
            None,
            InterruptSelected
        ),
        shortcut!(
            "choose",
            "Choose selected branch",
            ["cmd-shift-enter"],
            None,
            ChooseSelectedBranch
        ),
        shortcut!(
            "allow",
            "Allow selected request",
            ["cmd-y"],
            None,
            AllowSelected
        ),
        shortcut!(
            "reject",
            "Reject selected request",
            ["cmd-shift-y"],
            None,
            RejectSelected
        ),
        shortcut!(
            "copy_reply",
            "Copy selected reply",
            ["cmd-c"],
            None,
            CopySelected
        ),
        shortcut!(
            "delete_session",
            "Delete selected session",
            ["cmd-backspace"],
            None,
            DeleteSelectedSession
        ),
        shortcut!(
            "move_session_earlier",
            "Move selected session earlier",
            ["cmd-alt-up", "cmd-alt-left"],
            Some(CANVAS_KEYS),
            MoveSessionEarlier
        ),
        shortcut!(
            "move_session_later",
            "Move selected session later",
            ["cmd-alt-down", "cmd-alt-right"],
            Some(CANVAS_KEYS),
            MoveSessionLater
        ),
        shortcut!(
            "undo",
            "Undo delete, move or plan edit",
            ["cmd-z"],
            workspace,
            UndoDelete
        ),
        shortcut!(
            "redo",
            "Redo move or plan edit",
            ["cmd-shift-z"],
            workspace,
            RedoPlan
        ),
        shortcut!(
            "plan",
            "Plan selected swarm's loop",
            ["cmd-shift-l"],
            None,
            TogglePlanningSelected
        ),
        shortcut!(
            "leave_terminal",
            "Leave terminal",
            ["cmd-e"],
            terminal,
            BlurTerminal
        ),
        shortcut!(
            "terminal_copy",
            "Copy in terminal",
            ["cmd-c"],
            terminal,
            TerminalCopy
        ),
        shortcut!(
            "terminal_paste",
            "Paste into terminal",
            ["cmd-v"],
            terminal,
            TerminalPaste
        ),
        shortcut!("quit", "Quit", ["cmd-q"], None, Quit),
    ]
}

/// Where plain keys belong to the canvas: the workspace, but not a
/// terminal or the Settings overlay.
const CANVAS_KEYS: &str = "Workspace && !Terminal && !SettingsOverlay && !ReviewOverlay";

/// Bindings nobody can change: plain keys that only mean something in one
/// place.
fn fixed() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("escape", CloseSettings, Some("SettingsOverlay")),
        KeyBinding::new(
            &platform_key("cmd-w", CTRL_SHIFT),
            CloseSettings,
            Some("SettingsOverlay"),
        ),
        KeyBinding::new("escape", crate::help::CloseHelp, Some("HelpOverlay")),
        KeyBinding::new(
            "escape",
            crate::commands::CloseReview,
            Some("ReviewOverlay"),
        ),
        // On the canvas, ⎋ closes the newest aside (typing keeps its own ⎋).
        KeyBinding::new(
            "escape",
            crate::commands::DismissLatestAside,
            Some(CANVAS_KEYS),
        ),
        KeyBinding::new("backspace", DeletePlanStep, Some("Workspace")),
        KeyBinding::new("delete", DeletePlanStep, Some("Workspace")),
        // Arrow keys move between branches on the canvas; not while typing
        // (inputs bind their own), in a terminal (it gets every key) or in
        // Settings.
        KeyBinding::new("left", SelectNeighbor(Direction::Left), Some(CANVAS_KEYS)),
        KeyBinding::new("right", SelectNeighbor(Direction::Right), Some(CANVAS_KEYS)),
        KeyBinding::new("up", SelectNeighbor(Direction::Up), Some(CANVAS_KEYS)),
        KeyBinding::new("down", SelectNeighbor(Direction::Down), Some(CANVAS_KEYS)),
    ]
}

/// A shortcut's keys after the user's changes (empty: none).
pub fn effective(s: &Shortcut, overrides: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    overrides.get(s.id).cloned().unwrap_or_else(|| defaults(s))
}

/// Whether defaults move off ⌘ (everywhere but macOS).
const CTRL_SHIFT: bool = !cfg!(target_os = "macos");

/// A shortcut's default keys on this platform.
pub fn defaults(s: &Shortcut) -> Vec<String> {
    s.keys.iter().map(|k| platform_key(k, CTRL_SHIFT)).collect()
}

/// A default written for macOS, as it is on this platform. Off macOS, ⌘ is
/// the Super key, which desktops claim (GNOME: Super+L locks the screen,
/// Super+V opens notifications), so defaults use Ctrl+Shift like Linux
/// terminals do, and plain Ctrl keys still reach the shell:
/// - ⌘ + a letter or named key → Ctrl+Shift (⌘D → Ctrl+Shift+D);
/// - ⇧⌘ + a letter → Ctrl+Alt+Shift, so it stays apart from ⌘D (Ctrl+Alt
///   alone collides with desktops: Ctrl+Alt+L locks Ubuntu);
/// - ⌘ + a digit or symbol → Ctrl (Ctrl+= zooms). With Shift most layouts
///   type another symbol, and gpui on Linux reports Ctrl+Shift+= as "ctrl-+",
///   so a Ctrl+Shift+= binding would never fire.
///
/// The user's own shortcuts are never translated: "cmd" there means Super.
pub fn platform_key(key: &str, ctrl_shift: bool) -> String {
    let Ok(mut k) = Keystroke::parse(key) else {
        return key.to_string();
    };
    if !ctrl_shift || !k.modifiers.platform {
        return key.to_string();
    }
    let m = &mut k.modifiers;
    m.platform = false;
    m.control = true;
    let symbol = k.key.chars().count() == 1 && !k.key.chars().all(char::is_alphabetic);
    if !symbol {
        if m.shift {
            m.alt = true;
        } else {
            m.shift = true;
        }
    }
    spell(&k)
}

/// A text-editing key (⌘A, ⌘C…) on this platform: plain Ctrl off macOS,
/// as in every Linux text field.
pub fn text_key(key: &str) -> String {
    if CTRL_SHIFT {
        key.replace("cmd-", "ctrl-")
    } else {
        key.to_string()
    }
}

/// What to do to one shortcut.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyChange {
    /// Use these keys instead (settings' spelling, "cmd-k").
    Set(String),
    /// No keys.
    Remove,
    /// Back to the default keys.
    Reset,
}

/// Whether two spellings are the same keystroke ("cmd-K" and "cmd-k").
fn same(a: &str, b: &str) -> bool {
    match (Keystroke::parse(a), Keystroke::parse(b)) {
        (Ok(a), Ok(b)) => a.modifiers == b.modifiers && a.key == b.key,
        _ => a == b,
    }
}

/// The other shortcut that already uses `keys` where `id` would, if any.
/// Shortcuts in different contexts may share keys: the deeper one wins
/// where it applies (⌘C copies in a terminal, the reply elsewhere).
pub fn conflict(
    id: &str,
    keys: &str,
    overrides: &BTreeMap<String, Vec<String>>,
) -> Option<&'static str> {
    let all = shortcuts();
    let target = all.iter().find(|s| s.id == id)?;
    all.iter()
        .filter(|s| s.id != id && s.context == target.context)
        .find(|s| effective(s, overrides).iter().any(|k| same(k, keys)))
        .map(|s| s.label)
}

/// Apply `change` to the user's overrides. Keys taken by another shortcut
/// in the same context move: that one keeps its other keys, or none. An
/// entry equal to the defaults is dropped, so later default changes reach
/// it.
pub fn change(overrides: &mut BTreeMap<String, Vec<String>>, id: &str, change: &KeyChange) {
    let all = shortcuts();
    let Some(target) = all.iter().find(|s| s.id == id) else {
        return;
    };
    let keys: Vec<String> = match change {
        KeyChange::Set(keys) => match check(keys) {
            Ok(k) => vec![spell(&k)],
            Err(_) => return,
        },
        KeyChange::Remove => Vec::new(),
        KeyChange::Reset => defaults(target),
    };
    for other in all
        .iter()
        .filter(|s| s.id != id && s.context == target.context)
    {
        let before = effective(other, overrides);
        let after: Vec<String> = before
            .iter()
            .filter(|k| !keys.iter().any(|new| same(k, new)))
            .cloned()
            .collect();
        if after.len() != before.len() {
            set(overrides, other, after);
        }
    }
    set(overrides, target, keys);
}

fn set(overrides: &mut BTreeMap<String, Vec<String>>, s: &Shortcut, keys: Vec<String>) {
    if keys == defaults(s) {
        overrides.remove(s.id);
    } else {
        overrides.insert(s.id.to_string(), keys);
    }
}

/// Every binding the app has, with the user's changes. Keys that don't
/// parse (a hand-edited settings file) are skipped.
pub fn bindings(overrides: &BTreeMap<String, Vec<String>>) -> Vec<KeyBinding> {
    let mut out = fixed();
    for s in shortcuts() {
        for key in effective(&s, overrides) {
            let context = s
                .context
                .and_then(|c| KeyBindingContextPredicate::parse(c).ok())
                .map(Rc::new);
            if let Ok(binding) = KeyBinding::load(
                &key,
                (s.action)(),
                context,
                false,
                None,
                &DummyKeyboardMapper,
            ) {
                out.push(binding);
            }
        }
    }
    out.extend(crate::input::bindings());
    out
}

/// Why `keys` can't be a shortcut, if it can't. Shortcuts need ⌘ or ⌃:
/// app-wide bindings win over typing, so a plain or ⌥/⇧-only key would
/// stop terminals and text fields from getting that character.
pub fn check(keys: &str) -> Result<Keystroke, &'static str> {
    let k = Keystroke::parse(keys).map_err(|_| "That key can't be used")?;
    if !(k.modifiers.platform || k.modifiers.control) {
        return Err(if CTRL_SHIFT {
            "Shortcuts need Ctrl or Super, so typing still works"
        } else {
            "Shortcuts need ⌘ or ⌃, so typing still works"
        });
    }
    if k.key.is_empty()
        || matches!(
            k.key.as_str(),
            "shift" | "control" | "alt" | "platform" | "function"
        )
    {
        return Err("Press a key along with the modifiers");
    }
    Ok(k)
}

/// A keystroke in settings' spelling ("cmd-shift-k"). Always "cmd" for
/// the platform key (gpui's own spelling is "super" on Linux), so a
/// settings file means the same keys on every machine; gpui parses "cmd"
/// everywhere.
pub fn spell(k: &Keystroke) -> String {
    let m = k.modifiers;
    let mut out = String::new();
    for (on, name) in [
        (m.function, "fn-"),
        (m.control, "ctrl-"),
        (m.alt, "alt-"),
        (m.platform, "cmd-"),
        (m.shift, "shift-"),
    ] {
        if on {
            out.push_str(name);
        }
    }
    out.push_str(&k.key);
    out
}

/// A keystroke as the UI shows it ("⇧⌘K"); unparseable text as is.
pub fn display(keys: &str) -> String {
    Keystroke::parse(keys).map_or_else(|_| keys.to_string(), |k| show(&k))
}

/// A binding's keys for the UI (see [`show`]).
pub fn binding_text(binding: &KeyBinding) -> String {
    binding
        .keystrokes()
        .iter()
        .map(|k| show(k.inner()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One keystroke for the UI: gpui's symbols on macOS ("⇧⌘K"); elsewhere
/// the words Linux apps use ("Ctrl+Shift+K"), where gpui would print
/// "ctrl-shift-K".
fn show(k: &Keystroke) -> String {
    if cfg!(target_os = "macos") {
        symbols(k)
    } else {
        words(k)
    }
}

/// gpui's macOS spelling, with the keys it leaves as words drawn as the
/// symbols macOS menus use ("⌘⇧enter" → "⌘⇧↩").
fn symbols(k: &Keystroke) -> String {
    let text = k.to_string();
    let symbol = match k.key.as_str() {
        "enter" => "↩",
        "escape" => "⎋",
        "tab" => "⇥",
        "space" => "Space",
        _ => return text,
    };
    match text.strip_suffix(k.key.as_str()) {
        Some(mods) => format!("{mods}{symbol}"),
        None => text,
    }
}

/// "Ctrl+Alt+Shift+K", "Ctrl+=", "Ctrl+Shift+Enter", "Super+K".
fn words(k: &Keystroke) -> String {
    let m = k.modifiers;
    let mut parts: Vec<String> = [
        (m.control, "Ctrl"),
        (m.alt, "Alt"),
        (m.shift, "Shift"),
        (m.platform, "Super"),
        (m.function, "Fn"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| name.to_string())
    .collect();
    let mut chars = k.key.chars();
    parts.push(match (chars.next(), chars.next()) {
        (Some(c), None) => c.to_uppercase().collect(),
        _ => match k.key.as_str() {
            "pageup" => "Page Up".into(),
            "pagedown" => "Page Down".into(),
            "space" => "Space".into(),
            key => {
                let mut c = key.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect())
                    .unwrap_or_default()
            }
        },
    });
    parts.join("+")
}

/// The shown shortcut for `action` in the live keymap (its last binding),
/// or None when it has none. For hints that name a key.
pub fn keys(cx: &App, action: &dyn Action) -> Option<String> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    keymap.bindings_for_action(action).last().map(binding_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys_of(id: &str, overrides: &BTreeMap<String, Vec<String>>) -> Vec<String> {
        let all = shortcuts();
        effective(all.iter().find(|s| s.id == id).unwrap(), overrides)
    }

    #[test]
    fn off_macos_defaults_use_ctrl_shift_and_never_collide() {
        assert_eq!(platform_key("cmd-k", true), "ctrl-shift-k");
        assert_eq!(platform_key("cmd-shift-d", true), "ctrl-alt-shift-d");
        assert_eq!(platform_key("cmd-enter", true), "ctrl-shift-enter");
        assert_eq!(
            platform_key("cmd-shift-enter", true),
            "ctrl-alt-shift-enter"
        );
        assert_eq!(platform_key("cmd-=", true), "ctrl-=");
        assert_eq!(platform_key("cmd-0", true), "ctrl-0");
        assert_eq!(platform_key("cmd-,", true), "ctrl-,");
        // No ⌘ to move, or on macOS: unchanged.
        assert_eq!(platform_key("ctrl-k", true), "ctrl-k");
        assert_eq!(platform_key("cmd-k", false), "cmd-k");

        let all = shortcuts();
        let keys = |s: &Shortcut| -> Vec<String> {
            s.keys.iter().map(|k| platform_key(k, true)).collect()
        };
        for (i, s) in all.iter().enumerate() {
            for k in keys(s) {
                let parsed = check(&k).unwrap_or_else(|e| panic!("{}: {k}: {e}", s.id));
                assert!(!parsed.modifiers.platform, "{}: {k} uses Super", s.id);
                // Plain Ctrl+letter belongs to the shell in a terminal.
                assert!(
                    parsed.modifiers.shift
                        || parsed.key.chars().count() != 1
                        || !parsed.key.chars().all(char::is_alphabetic),
                    "{}: {k} would take a terminal's Ctrl key",
                    s.id
                );
            }
            for other in &all[i + 1..] {
                if s.context == other.context {
                    for k in keys(s) {
                        assert!(
                            !keys(other).iter().any(|o| same(o, &k)),
                            "{} and {} share {k}",
                            s.id,
                            other.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn defaults_parse_and_never_collide() {
        let all = shortcuts();
        for (i, s) in all.iter().enumerate() {
            assert!(!s.keys.is_empty(), "{} has no default", s.id);
            for k in s.keys {
                check(k).unwrap_or_else(|e| panic!("{}: {k}: {e}", s.id));
            }
            for other in &all[i + 1..] {
                assert_ne!(s.id, other.id);
                if s.context == other.context {
                    for k in s.keys {
                        assert!(
                            !other.keys.iter().any(|o| same(k, o)),
                            "{} and {} share {k}",
                            s.id,
                            other.id
                        );
                    }
                }
            }
        }
        // One binding per default key, plus the fixed and text ones.
        let n: usize = all.iter().map(|s| s.keys.len()).sum();
        let empty = BTreeMap::new();
        assert_eq!(
            bindings(&empty).len(),
            n + fixed().len() + crate::input::bindings().len()
        );
    }

    /// A default key as this platform has it (⌘ off macOS is Ctrl+Shift).
    fn d(key: &str) -> String {
        platform_key(key, CTRL_SHIFT)
    }

    #[test]
    fn a_taken_key_moves_and_the_other_keeps_the_rest() {
        let mut o = BTreeMap::new();
        assert_eq!(
            conflict("zoom_in", &d("cmd-k"), &o),
            Some("Command palette")
        );
        change(&mut o, "zoom_in", &KeyChange::Set(d("cmd-k")));
        assert_eq!(keys_of("zoom_in", &o), [d("cmd-k")]);
        // The palette had two; it keeps ⇧⌘P.
        assert_eq!(keys_of("command_palette", &o), [d("cmd-shift-p")]);
        // A one-key shortcut is left with none.
        change(&mut o, "zoom_out", &KeyChange::Set(d("cmd-,")));
        assert!(keys_of("settings", &o).is_empty());
        assert_eq!(conflict("zoom_out", &d("cmd-,"), &o), None);
    }

    #[test]
    fn different_contexts_may_share_keys() {
        let mut o = BTreeMap::new();
        // ⌘C copies the reply on the canvas and the selection in a terminal.
        assert_eq!(conflict("copy_reply", &d("cmd-c"), &o), None);
        change(&mut o, "leave_terminal", &KeyChange::Set(d("cmd-l")));
        assert_eq!(keys_of("reply", &o), [d("cmd-l")]);
        assert_eq!(keys_of("leave_terminal", &o), [d("cmd-l")]);
    }

    #[test]
    fn reset_takes_its_keys_back_and_defaults_leave_no_entry() {
        let mut o = BTreeMap::new();
        change(&mut o, "zoom_in", &KeyChange::Set(d("cmd-k")));
        change(&mut o, "command_palette", &KeyChange::Reset);
        assert_eq!(
            keys_of("command_palette", &o),
            [d("cmd-shift-p"), d("cmd-k")]
        );
        assert!(keys_of("zoom_in", &o).is_empty());
        change(&mut o, "zoom_in", &KeyChange::Reset);
        assert!(o.is_empty(), "{o:?}");
        // Setting a one-key shortcut to its default is no change either.
        change(&mut o, "find", &KeyChange::Set(d("cmd-f")));
        assert!(o.is_empty(), "{o:?}");
        change(&mut o, "quit", &KeyChange::Remove);
        assert_eq!(o.get("quit"), Some(&Vec::new()));
    }

    #[test]
    fn named_keys_are_symbols_on_macos() {
        let k = |s: &str| symbols(&Keystroke::parse(s).unwrap());
        assert!(
            k("cmd-shift-enter").ends_with('↩'),
            "{}",
            k("cmd-shift-enter")
        );
        assert!(!k("cmd-shift-enter").contains("enter"));
        assert!(k("cmd-escape").ends_with('⎋'));
        // Letters keep gpui's spelling.
        assert_eq!(k("cmd-k"), Keystroke::parse("cmd-k").unwrap().to_string());
    }

    #[test]
    fn keys_read_as_words_off_macos() {
        let w = |k: &str| words(&Keystroke::parse(k).unwrap());
        assert_eq!(w("ctrl-shift-k"), "Ctrl+Shift+K");
        assert_eq!(w("ctrl-alt-shift-d"), "Ctrl+Alt+Shift+D");
        assert_eq!(w("ctrl-="), "Ctrl+=");
        assert_eq!(w("ctrl-shift-enter"), "Ctrl+Shift+Enter");
        assert_eq!(w("ctrl-shift-backspace"), "Ctrl+Shift+Backspace");
        assert_eq!(w("cmd-k"), "Super+K");
    }

    #[test]
    fn spelling_is_the_same_on_every_platform() {
        for keys in ["cmd-k", "ctrl-alt-cmd-shift-k", "fn-ctrl-f1", "cmd--"] {
            assert_eq!(spell(&Keystroke::parse(keys).unwrap()), keys);
        }
        assert_eq!(spell(&Keystroke::parse("super-k").unwrap()), "cmd-k");
    }

    #[test]
    fn shortcuts_need_cmd_or_ctrl() {
        assert!(check("k").is_err());
        assert!(check("shift-k").is_err());
        assert!(check("alt-k").is_err());
        assert!(check("ctrl-k").is_ok());
        assert!(check("cmd-alt-k").is_ok());
        assert!(check("not a key!").is_err());
        let mut o = BTreeMap::new();
        change(&mut o, "find", &KeyChange::Set("f".into()));
        assert!(o.is_empty());
        change(&mut o, "nope", &KeyChange::Set("cmd-f".into()));
        assert!(o.is_empty());
    }

    #[test]
    fn hand_edited_keys_that_dont_parse_are_skipped() {
        let mut o = BTreeMap::new();
        o.insert("find".to_string(), vec!["cmd-??-x y z".to_string()]);
        let empty = BTreeMap::new();
        assert!(bindings(&o).len() < bindings(&empty).len());
    }

    #[test]
    fn changed_keys_round_trip_through_settings() {
        let mut settings = crate::settings::Settings::default();
        assert!(!toml::to_string(&settings).unwrap().contains("keybindings"));
        settings.apply(&crate::settings::SettingChange::Shortcut(
            "zoom_in",
            KeyChange::Set("ctrl-shift-=".into()),
        ));
        let text = toml::to_string(&settings).unwrap();
        let back: crate::settings::Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.keybindings, settings.keybindings);
        assert_eq!(keys_of("zoom_in", &back.keybindings), ["ctrl-shift-="]);
        let mut back = back;
        back.apply(&crate::settings::SettingChange::ResetShortcuts);
        assert!(back.keybindings.is_empty());
    }
}
