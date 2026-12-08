//! The command layer.
//!
//! Every user-facing operation is a gpui [`Action`]. Menus, keybindings, the
//! settings overlay, toolbar buttons and the command palette all *dispatch*
//! actions; each action has exactly one handler (settings: in `main.rs` via
//! [`Settings::apply`]; canvas/board: in `Workspace`). Nothing re-implements
//! an operation for a particular surface.
//!
//! [`palette_items`] is the registry the palette reads. Settings entries are
//! generated from [`settings::definitions`], the same table the settings
//! overlay renders, so a new setting shows up in both automatically.
//!
//! [`Settings::apply`]: crate::settings::Settings::apply

use gpui::{Action, SharedString, actions};

use crate::model::{Board, Placement, SessionBody, SessionId, SwarmId, Target, WorktreeId};
use crate::settings::{self, Control, SettingChange, Settings};

actions!(
    overhead,
    [
        ToggleSettings,
        OpenAgentSettings,
        MoveSessionEarlier,
        MoveSessionLater,
        /// Open the sheet of shortcuts and terms.
        ToggleHelp,
        // The planning inspector's "How it runs" fields (model, limits).
        ToggleHowItRuns,
        ToggleCommandPalette,
        UndoDelete,
        RedoPlan,
        DeletePlanStep,
        ZoomIn,
        ZoomOut,
        ZoomToFit,
        ActualSize,
        Quit,
        NewTerminalSession,
        /// Return the keyboard from the focused terminal to the canvas.
        BlurTerminal,
        /// Paste the clipboard into the focused terminal.
        TerminalPaste,
        /// Start a fresh shell in the selected terminal.
        RestartSelectedTerminal,
        DeleteSelectedSession,
        ExploreAlternatives,
        MoveSelectedToNewSwarm,
        /// Create a swarm and set its goal (its loop then runs toward it).
        NewSwarm,
        /// Plan the selected session's swarm (or leave planning mode).
        TogglePlanningSelected,
        /// Focus the composer to reply to the selected branch.
        ComposeReply,
        /// Focus the composer to fork the selected branch with a prompt.
        ComposeFork,
        /// Focus the composer to start a new agent session.
        ComposeNewSession,
        /// Jump to the next branch waiting on a human.
        NextNeedsInput,
        InterruptSelected,
        /// Keep the selected branch and fold its siblings.
        ChooseSelectedBranch,
        /// Approve the selected branch's pending request (narrowest "allow").
        AllowSelected,
        /// Allow every branch's waiting permission request at once.
        AllowAllRequests,
        /// Read the files loading set aside again; sessions that read now
        /// come back on the board.
        RetrySetAside,
        /// Reject the selected branch's pending request.
        RejectSelected,
        /// Open the palette on the guided loop setup.
        SetUpLoopGuided,
    ]
);

/// Title of the guided loop setup's palette page.
pub const LOOP_WIZARD_TITLE: &str = "Set up a loop (guided)…";

/// Open the composer to branch from just before user message `.1` of `.0`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ComposeBranchAt(pub Target, pub usize);

/// Branch from just before user message `.1` of `.0`, with a new prompt.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct BranchAt(
    pub Target,
    pub usize,
    pub String,
    pub Vec<crate::backend::Attachment>,
);

/// Create a swarm set up from the guided loop setup's answers, then ask
/// for its goal.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct SetUpLoop(pub crate::loops::Recipe);

/// Name swarm `.0`'s loop in the composer, to save it to `.1` (yours or
/// the repo's).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ComposeSaveLoop(pub SwarmId, pub crate::loop_library::Source);

/// Save swarm `.0`'s loop to `.1` as `.2`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct SaveLoop(pub SwarmId, pub crate::loop_library::Source, pub String);

/// A new swarm running the saved loop `.1` (from `.0`), then ask its goal.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct NewSwarmFromLoop(pub crate::loop_library::Source, pub String);

/// Replace swarm `.0`'s loop with the saved loop `.2` (from `.1`).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct UseLoop(pub SwarmId, pub crate::loop_library::Source, pub String);

/// Copy swarm `.0`'s loop to the clipboard as TOML.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct CopyLoop(pub SwarmId);

/// Dry-run swarm `.0`'s loop (planning mode): pick each step's outcome
/// by hand; no agents run.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct StartDryRun(pub SwarmId);

/// In the dry run, line of work `.0` comes out as `.1`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct DryRunPick(pub u32, pub crate::loops::Outcome);

/// End the dry run.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct EndDryRun;

/// Write swarm `.0`'s loop to a TOML file (a save dialog).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ExportLoopFile(pub SwarmId);

/// Replace swarm `.0`'s loop with a TOML file (an open dialog).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ImportLoopFile(pub SwarmId);

/// Replace swarm `.0`'s loop with the TOML on the clipboard.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct PasteLoop(pub SwarmId);

/// Edit swarm `.0`'s loop (goal, prompt, carry, guards).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct UpdateLoop(pub SwarmId, pub crate::loops::LoopChange);

/// Start / pause / resume / stop swarm `.0`'s loop.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ControlLoop(pub SwarmId, pub crate::loops::LoopControl);

/// Type labels for `.0` in the composer (comma-separated).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ComposeLabels(pub crate::model::Subject);

/// Rename `.0` in the composer (starts from its current name).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ComposeRename(pub crate::model::Subject);

/// Rename `.0` to `.1` (a person's name: the metadata model leaves it).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct RenameSubject(pub crate::model::Subject, pub String);

/// Ask `.0`'s agent something on the side, in the composer (a copy of it
/// answers; the branch carries on undisturbed).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ComposeAside(pub Target);

/// Ask `.0`'s agent `.1` on the side (see [`ComposeAside`]).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct AskAside(pub Target, pub String);

/// Keep aside `.0`'s copy as a branch.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct KeepAside(pub u64);

/// Close the newest aside (⎋ on the canvas).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct DismissLatestAside;

/// Close aside `.0` (its copy goes away).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct DismissAside(pub u64);

/// Write a note for swarm `.0`'s running loop in the composer: for every
/// round when `.1`, else the next one.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ComposeLoopNote(pub crate::model::SwarmId, pub bool);

/// Add note `.1` to swarm `.0`'s running loop (every round when `.2`).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct AddLoopNote(pub crate::model::SwarmId, pub String, pub bool);

/// Remove swarm `.0`'s loop note number `.1`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct RemoveLoopNote(pub crate::model::SwarmId, pub usize);

/// Pin session `.0` first in its group, or unpin it.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct TogglePin(pub crate::model::SessionId);

/// Have the metadata model write session `.0`'s note (and labels) now.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct RefreshNote(pub crate::model::SessionId);

/// Write `.0`'s note in the composer (starts from the current one).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ComposeNote(pub crate::model::Subject);

/// Show `.0`'s note over the canvas, or hide it if it's showing.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ToggleNote(pub crate::model::Subject);

/// Dim everything without label `.0` (`None`: show everything).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct FilterByLabel(pub Option<String>);

/// Add labels (comma-separated) to `.0`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct AddLabels(pub crate::model::Subject, pub String);

/// Remove label `.1` from `.0`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct RemoveLabel(pub crate::model::Subject, pub String);

/// Replace `.0`'s note (empty removes it).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct SetNote(pub crate::model::Subject, pub String);

/// Edit one of swarm `.0`'s text fields (goal, prompt, marker) in the
/// composer.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ComposeLoopText(pub SwarmId, pub crate::loops::TextField);

/// Remove swarm `.0`'s finished run's candidate worktrees (keeps the
/// winner's branch).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct CleanUpWorktrees(pub SwarmId);

/// Merge swarm `.0`'s Best-of-N winner into the branch the run started from.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct MergeWinner(pub SwarmId);

/// Select step `.1` of swarm `.0`'s plan in planning mode (`None` clears).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct SelectPlanStep(pub SwarmId, pub Option<crate::loops::StepId>);

/// Show a file in Finder (or its folder, elsewhere).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct RevealFile(pub std::path::PathBuf);

/// Scroll a branch back to its latest output and follow it again.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct FollowLatest(pub Target);

/// Enter (or leave) planning mode for swarm `.0`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct TogglePlanning(pub SwarmId);

/// Select terminal `.0` and send keystrokes to it.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct FocusTerminal(pub SessionId);

/// Resize terminal `.0` to `.1` columns × `.2` rows.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ResizeTerminal(pub SessionId, pub u16, pub u16);

/// Type into field `.1` of `.0`'s pending form (focus it in the composer).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct FocusFormField(pub Target, pub String);

/// −/+ (`.2`) on number field `.1` of `.0`'s pending form.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct StepFormNumber(pub Target, pub String, pub i8);

/// Copy entry `.1` of branch `.0` (its text, or a tool's command + output).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct CopyEntry(pub Target, pub usize);

/// Copy this text (a code block's hover button).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct CopyText(pub SharedString);

/// What to copy from a branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyWhat {
    LatestReply,
    LatestOutput,
    Transcript,
}

/// Copy something from branch `.0` (⌘C: its latest reply).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct CopyFromBranch(pub Target, pub CopyWhat);

/// ⌘C in a terminal: its selected text (else the canvas's ⌘C).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct TerminalCopy;

/// ⌘C on the canvas: the selected branch's latest reply.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct CopySelected;

/// Name a new worktree in the composer.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ComposeNewWorktree;

/// Create worktree `.0` (branch `overhead/<.0>` in `.claude/worktrees/`).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct CreateWorktree(pub String);

/// Review session `.0`'s changes: a diff of its worktree since it branched.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ReviewChanges(pub crate::model::SessionId);

/// Merge the reviewed worktree's branch into the repository's branch.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct MergeReviewed;

/// Merge the reviewed branch into the next checkout instead (cycles).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct CycleMergeTarget;

/// Remove the reviewed worktree; with `.0`, its branch too if it's merged.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct RemoveReviewedWorktree(pub bool);

/// Close the review panel.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct CloseReview;

/// Remove worktree `.0` from git (refused with uncommitted changes).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct RemoveWorktree(pub WorktreeId);

/// Move session `.0` under worktree `.1`.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct MoveSessionToWorktree(pub SessionId, pub WorktreeId);

/// Pick (or toggle) option `.2` of field `.1` on `.0`'s pending form.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct PickAnswer(pub Target, pub String, pub String);

/// How to finish a pending form.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FormDecision {
    /// Send the collected answers (for a link: open it and accept).
    Submit,
    /// Continue without answering.
    Skip,
    /// Abort the agent's request.
    Cancel,
}

/// Finish `.0`'s pending form.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct RespondToForm(pub Target, pub FormDecision);

/// Free-text answer for `.0`'s pending form (from the composer); submits it.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct AnswerWithText(pub Target, pub String);

/// Answer a branch's pending permission request with a specific option.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ResolvePermission(pub Target, pub String);

/// Add a user message to a branch.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct SendMessage(pub Target, pub String, pub Vec<crate::backend::Attachment>);

/// Put a message into `Target`'s running turn now (⌘↩ in the composer),
/// instead of queueing it for the agent's next step.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct SteerMessage(pub Target, pub String, pub Vec<crate::backend::Attachment>);

/// Start a new branch off `Target` beginning with the given prompt.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ForkWithPrompt(pub Target, pub String, pub Vec<crate::backend::Attachment>);

/// Create an agent session with a first prompt.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct StartSession(
    pub Placement,
    pub String,
    pub Vec<crate::backend::Attachment>,
);

/// Open the composer in "new session" mode for a specific placement.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ComposeNewSessionIn(pub Placement);

/// ⌘F: find text in every branch.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct Find;

/// ⌘G / ⇧⌘G: the next / previous find match.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct FindNext;

#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct FindPrevious;

/// Open or fold a tool entry's output (`.1` is the entry).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ToggleToolOutput(pub Target, pub usize);

/// Show or fold a branch's older turns.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ToggleHistory(pub Target);

/// Show or fold the prompt a loop round was started with.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct ToggleLoopPrompt(pub Target);

/// Select a branch and bring it into view.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct FocusTarget(pub Target);

/// A way to move on the canvas with the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Select the nearest branch (or terminal) that way from the selected one,
/// keeping the zoom (arrow keys on the canvas).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct SelectNeighbor(pub Direction);

/// Change one setting. The only way settings are mutated.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct UpdateSetting(pub SettingChange);

/// Select a session and bring it into view.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct FocusSession(pub SessionId);

/// The next branch waiting on you in one swarm (`None` = outside swarms).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct NextNeedsInputIn(pub Option<SwarmId>);

/// Move the selected session to a swarm (`None` = no swarm).
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = overhead, no_json)]
pub struct MoveSelectedToSwarm(pub Option<SwarmId>);

/// "Set up a loop": questions as palette pages, each answer with advice;
/// the last page's rows create the swarm.
pub fn loop_wizard() -> PaletteItem {
    use crate::loops::{DoneWhen, Effort, Recipe};
    let effort_page = |done: DoneWhen, attempts: u8| {
        Effort::ALL
            .iter()
            .map(|&effort| {
                let recipe = Recipe {
                    done,
                    attempts,
                    effort,
                };
                PaletteItem::run("Loop", effort.label(), SetUpLoop(recipe)).note(format!(
                    "Creates: {}. {}",
                    recipe.summary(),
                    recipe.advice()
                ))
            })
            .collect::<Vec<_>>()
    };
    let size_q = "How big is the job? (sets rounds, budget and time limits)";
    let approach_page = |done: DoneWhen| {
        let several = [2u8, 3, 4]
            .iter()
            .map(|&n| {
                PaletteItem::page(
                    "Loop",
                    format!("{n} attempts a round"),
                    effort_page(done, n),
                )
                .asks(size_q)
                .note(match n {
                    2 => "Two takes to compare: a cheap way to hedge a risky change.",
                    3 => "A good default when you're unsure which approach wins.",
                    _ => "Most coverage; also the most expensive. Each attempt runs a full agent.",
                })
            })
            .collect();
        vec![
            PaletteItem::page("Loop", "One approach: keep at it", effort_page(done, 1))
                .asks(size_q)
                .note(
                    "The fix is clear and just needs doing (failing tests, a known bug, \
                     a migration). One agent works round after round.",
                ),
            PaletteItem::page("Loop", "Several: try in parallel, keep the best", several)
                .asks("How many attempts each round?")
                .note(
                    "There are competing designs or you're not sure what will work. \
                     Attempts run side by side in separate worktrees and a judge picks \
                     the winner. Costs scale with the number of attempts.",
                ),
        ]
    };
    let approach_q = "Is there one obvious approach, or several worth trying?";
    PaletteItem::page(
        "Loop",
        LOOP_WIZARD_TITLE,
        vec![
            PaletteItem::page(
                "Loop",
                "A command passes (tests, build, lint)",
                approach_page(DoneWhen::Check),
            )
            .asks(approach_q)
            .note(
                "Most reliable: after each round the loop runs your command and stops \
                 when it exits 0. Pick this whenever the goal can be checked by a script.",
            ),
            PaletteItem::page(
                "Loop",
                "Another agent reviews the work",
                approach_page(DoneWhen::Review),
            )
            .asks(approach_q)
            .note(
                "A second agent reads the diff, runs things, then approves or sends \
                 feedback. For goals that take judgment: refactors, docs, UX polish.",
            ),
            PaletteItem::page(
                "Loop",
                "The agent decides it's done",
                approach_page(DoneWhen::AgentSays),
            )
            .asks(approach_q)
            .note(
                "Cheapest and simplest, but agents tend to declare victory early. \
                 Fine for chores with an obvious finish line.",
            ),
        ],
    )
    .asks("How will you know the work is done?")
    .detail("answer a few questions; get a loop")
    .note(
        "Not sure which loop fits? Answer three questions and overhead picks a \
         template and sensible limits, and says why.",
    )
}

/// One row in the command palette.
pub struct PaletteItem {
    pub category: &'static str,
    pub title: SharedString,
    /// Secondary text, e.g. a setting's current value.
    pub detail: Option<SharedString>,
    /// Marks the current value inside a choice page.
    pub checked: bool,
    /// Advice shown below the list while this row is highlighted.
    pub note: Option<SharedString>,
    /// For a page: the question its page asks, shown above its rows.
    pub asks: Option<SharedString>,
    /// Listed only once the user types (e.g. "Permissions: Auto", a
    /// shortcut into a choice page).
    pub search_only: bool,
    pub kind: PaletteKind,
}

pub enum PaletteKind {
    Run(Box<dyn Action>),
    /// Opens a nested page of items (e.g. choosing a setting's value).
    Page(Vec<PaletteItem>),
}

impl PaletteItem {
    fn run(category: &'static str, title: impl Into<SharedString>, action: impl Action) -> Self {
        Self {
            category,
            title: title.into(),
            detail: None,
            checked: false,
            note: None,
            asks: None,
            search_only: false,
            kind: PaletteKind::Run(Box::new(action)),
        }
    }

    fn page(
        category: &'static str,
        title: impl Into<SharedString>,
        items: Vec<PaletteItem>,
    ) -> Self {
        Self {
            category,
            title: title.into(),
            detail: None,
            checked: false,
            note: None,
            asks: None,
            search_only: false,
            kind: PaletteKind::Page(items),
        }
    }

    /// A one-line hint on the right. Multi-line text (prompts) is folded to
    /// its first lines and shortened, so it never spills over other rows.
    fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(one_line(&detail.into(), 60).into());
        self
    }

    fn note(mut self, note: impl Into<SharedString>) -> Self {
        self.note = Some(note.into());
        self
    }

    fn asks(mut self, question: impl Into<SharedString>) -> Self {
        self.asks = Some(question.into());
        self
    }

    fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Text the palette filters against.
    pub fn search_text(&self) -> String {
        format!("{} {}", self.category, self.title)
    }
}

/// What the palette needs to know to build context-sensitive commands.
pub struct CommandContext<'a> {
    pub board: &'a Board,
    pub settings: &'a Settings,
    pub selected: Option<&'a Target>,
    /// The canvas's label filter, if any.
    pub label_filter: Option<&'a str>,
    /// Loops to start from (built-in and saved).
    pub loops: &'a [crate::loop_library::Entry],
    /// The demo board (demo-only settings are offered).
    pub demo: bool,
    /// Files loading set aside because they couldn't be read.
    pub set_aside: &'a [std::path::PathBuf],
    /// The open plan and its selected step, if any: steps can be selected
    /// and their exits wired from here (the keyboard's way to do what
    /// clicking a card and dragging a port do).
    pub plan_step: Option<(SwarmId, Option<crate::loops::StepId>)>,
}

/// With a step selected on an open plan: "Send “done” to…" for each of its
/// outcomes, a page of where it can go (every step, the end of the run,
/// nowhere). What dragging a port onto a step does, by keyboard.
fn plan_step_items(cx: &CommandContext) -> Vec<PaletteItem> {
    use crate::loops::{LoopChange, Next, Outcome, StepChange};
    let Some((swarm_id, selected)) = cx.plan_step else {
        return Vec::new();
    };
    let Some(swarm) = cx.board.swarm(swarm_id) else {
        return Vec::new();
    };
    let plan = &swarm.plan;
    // Choosing a step (what clicking its card does).
    let select = PaletteItem::page(
        "Step",
        "Select step…",
        plan.steps
            .iter()
            .map(|s| {
                PaletteItem::run(
                    "Step",
                    s.title.clone(),
                    SelectPlanStep(swarm_id, Some(s.id)),
                )
                .checked(selected == Some(s.id))
            })
            .collect(),
    );
    let Some(step) = selected.and_then(|id| plan.step(id)) else {
        return vec![select];
    };
    let step_id = step.id;
    let (pass, fail) = crate::loops::outcome_words(&step.work, plan.fans_out());
    let title_of = |next: &Next| match next {
        Next::Step(id) => plan
            .step(*id)
            .map_or_else(|| "a missing step".to_string(), |s| s.title.clone()),
        Next::Finish => "the end of the run".to_string(),
    };
    step.outcomes()
        .into_iter()
        .map(|outcome| {
            let name = match &outcome {
                Outcome::Pass if pass.is_empty() => "next".to_string(),
                Outcome::Pass => pass.to_string(),
                Outcome::Fail if fail.is_empty() => "fails".to_string(),
                Outcome::Fail => fail.to_string(),
                Outcome::Named(name) => name.clone(),
            };
            let now = step.exit(&outcome).map(|e| e.to);
            let wire = |next: Next| {
                UpdateLoop(
                    swarm_id,
                    LoopChange::Step(step_id, StepChange::Exit(outcome.clone(), next)),
                )
            };
            let mut rows: Vec<PaletteItem> = plan
                .steps
                .iter()
                .map(|to| {
                    PaletteItem::run("Step", to.title.clone(), wire(Next::Step(to.id)))
                        .checked(now == Some(Next::Step(to.id)))
                })
                .collect();
            rows.push(
                PaletteItem::run("Step", "End the run", wire(Next::Finish))
                    .checked(now == Some(Next::Finish)),
            );
            if now.is_some() {
                rows.push(PaletteItem::run(
                    "Step",
                    "Nowhere (unwire it)",
                    UpdateLoop(
                        swarm_id,
                        LoopChange::Step(step_id, StepChange::Unwire(outcome.clone())),
                    ),
                ));
            }
            PaletteItem::page("Step", format!("Send “{name}” to…"), rows)
                .asks(format!("Where “{name}” goes from {}", step.title))
                .detail(
                    now.as_ref()
                        .map_or_else(|| "nowhere yet".into(), |n| format!("now: {}", title_of(n))),
                )
        })
        .chain(std::iter::once(select))
        .collect()
}

/// Places a new session could go: every swarm/worktree pair in use, plus
/// each swarm on its own. Labels are "swarm › branch".
pub fn placements(board: &Board) -> Vec<(String, Placement)> {
    let mut out: Vec<(String, Placement)> = Vec::new();
    let mut push = |p: Placement| {
        if out.iter().any(|(_, q)| *q == p) {
            return;
        }
        // Outside any swarm it's just its worktree ("main"), not
        // "No swarm › main".
        let swarm = p
            .swarm
            .and_then(|id| board.swarm(id))
            .map(|s| s.name.as_str());
        let label = match (swarm, p.worktree.and_then(|id| board.worktree(id))) {
            (Some(swarm), Some(w)) => format!("{swarm} › {}", w.branch),
            (None, Some(w)) => w.branch.clone(),
            (Some(swarm), None) => swarm.to_string(),
            (None, None) => "Standalone".to_string(),
        };
        out.push((label, p));
    };
    for s in &board.sessions {
        push(Placement {
            swarm: s.swarm,
            worktree: s.worktree,
        });
    }
    for s in &board.swarms {
        push(Placement {
            swarm: Some(s.id),
            worktree: None,
        });
    }
    for w in &board.worktrees {
        push(Placement {
            swarm: None,
            worktree: Some(w.id),
        });
    }
    out
}

/// Label for a target, e.g. "Design token refresh › Proposal C".
pub fn target_label(board: &Board, target: &Target) -> String {
    match board.describe(target) {
        Some((session, Some(branch))) => format!("{session} › {branch}"),
        Some((session, None)) => session,
        None => "?".into(),
    }
}

/// Every command the palette offers, in display order.
pub fn palette_items(cx: &CommandContext) -> Vec<PaletteItem> {
    let mut items = vec![
        PaletteItem::run("View", "Open settings", ToggleSettings),
        PaletteItem::run("Help", "Shortcuts and terms", ToggleHelp),
        PaletteItem::run("View", "Change agent or model…", OpenAgentSettings)
            .detail("Settings → Agents: the Claude adapter, any ACP agent, or a local model"),
        PaletteItem::run("View", "Zoom in", ZoomIn),
        PaletteItem::run("View", "Zoom out", ZoomOut),
        PaletteItem::run("View", "Zoom to fit", ZoomToFit),
        PaletteItem::run("View", "Actual size", ActualSize),
        PaletteItem::run(
            "View",
            "Next grouping",
            UpdateSetting(SettingChange::Grouping(cx.settings.grouping + 1)),
        )
        .detail(cx.settings.grouping_label()),
        PaletteItem::page(
            "View",
            "Go to session…",
            cx.board
                .sessions
                .iter()
                .map(|s| {
                    PaletteItem::run("Session", s.title.clone(), FocusSession(s.id))
                        .detail(s.status.label())
                        .checked(cx.selected.is_some_and(|t| t.session == s.id))
                })
                .collect(),
        ),
        PaletteItem::run("Agent", "New agent session…", ComposeNewSession),
        PaletteItem::page(
            "Agent",
            "New agent session in…",
            placements(cx.board)
                .into_iter()
                .map(|(label, p)| PaletteItem::run("Agent", label, ComposeNewSessionIn(p)))
                .collect(),
        ),
        PaletteItem::run("Session", "New terminal session", NewTerminalSession),
        PaletteItem::run("Worktree", "New worktree…", ComposeNewWorktree),
    ];

    // Copy out of the selected branch.
    if let Some(target) = cx.selected.filter(|t| cx.board.node(t).is_some()) {
        for (label, what) in [
            ("Copy latest reply", CopyWhat::LatestReply),
            ("Copy latest command output", CopyWhat::LatestOutput),
            ("Copy branch transcript (Markdown)", CopyWhat::Transcript),
        ] {
            items.push(PaletteItem::run(
                "Agent",
                label,
                CopyFromBranch(target.clone(), what),
            ));
        }
    }

    // Worktrees besides the main checkout (git lists it first).
    let removable: Vec<PaletteItem> = cx
        .board
        .worktrees
        .iter()
        .skip(1)
        .map(|w| {
            PaletteItem::run("Worktree", w.branch.clone(), RemoveWorktree(w.id))
                .detail(w.path.clone())
        })
        .collect();
    if !removable.is_empty() {
        items.push(PaletteItem::page("Worktree", "Remove worktree…", removable));
    }
    if let Some(session) = cx.selected.and_then(|t| cx.board.session(t.session)) {
        let targets: Vec<PaletteItem> = cx
            .board
            .worktrees
            .iter()
            .filter(|w| session.worktree != Some(w.id))
            .map(|w| {
                PaletteItem::run(
                    "Worktree",
                    w.branch.clone(),
                    MoveSessionToWorktree(session.id, w.id),
                )
                .detail(w.path.clone())
            })
            .collect();
        if !targets.is_empty() {
            items.push(
                PaletteItem::page("Worktree", "Move session to worktree…", targets)
                    .detail(session.title.clone()),
            );
        }
    }

    // Every branch on the board, for when the canvas is crowded.
    let mut branches = Vec::new();
    for session in &cx.board.sessions {
        let SessionBody::Agent(agent) = &session.body else {
            continue;
        };
        agent.root.walk(&mut Vec::new(), &mut |_, node| {
            let t = Target {
                session: session.id,
                node: node.id,
            };
            branches.push(
                PaletteItem::run("Agent", target_label(cx.board, &t), FocusTarget(t))
                    .detail(node.status_label()),
            );
        });
    }
    if !branches.is_empty() {
        items.push(PaletteItem::page("Agent", "Go to branch…", branches));
    }

    // What needs you, moved to the top below (after the selected branch's
    // own actions): ⌘K with "2 need input" in the top bar shouldn't open
    // on "Open settings".
    let urgent_start = items.len();
    let waiting = cx.board.waiting_targets();
    if !waiting.is_empty() {
        items.push(
            PaletteItem::run("Agent", "Next branch needing input", NextNeedsInput)
                .detail(format!("{} need input", waiting.len())),
        );
        items.push(PaletteItem::page(
            "Agent",
            "Needs input…",
            waiting
                .iter()
                .map(|t| {
                    PaletteItem::run("Agent", target_label(cx.board, t), FocusTarget(t.clone()))
                        .checked(cx.selected == Some(t))
                })
                .collect(),
        ));
    }
    // Several approvals waiting: allow them all, after one confirmation.
    let requests = waiting
        .iter()
        .filter(|t| {
            cx.board
                .node(t)
                .is_some_and(|n| n.permission.is_some() && n.question.is_none())
        })
        .count();
    if requests >= 2 {
        items.push(
            PaletteItem::page(
                "Agent",
                "Allow all waiting requests…",
                vec![PaletteItem::run(
                    "Agent",
                    format!("Allow all {requests}"),
                    AllowAllRequests,
                )],
            )
            .asks(format!(
                "Allow {requests} requests? Each agent then does what it asked to."
            ))
            .detail(format!("{requests} requests")),
        );
    }
    let urgent: Vec<PaletteItem> = items.drain(urgent_start..).collect();

    // The selected branch's own actions, moved to the top below: with a
    // branch selected, ⌘K opens on what you can do to it, not on "Zoom in".
    let branch_start = items.len();
    items.extend(plan_step_items(cx));
    // Files that couldn't be read when the board loaded: try them again, or
    // look at them (the top bar said so, then went away).
    if !cx.set_aside.is_empty() {
        let mut rows = vec![PaletteItem::run(
            "File",
            "Try reading them again",
            RetrySetAside,
        )];
        rows.extend(cx.set_aside.iter().map(|path| {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            PaletteItem::run(
                "File",
                format!("Show {name} in Finder"),
                RevealFile(path.clone()),
            )
        }));
        items.push(
            PaletteItem::page("File", "Files that couldn't be read…", rows)
                .asks("Fix one by hand (it's TOML), then try reading them again")
                .detail(crate::model::plural(cx.set_aside.len(), "file")),
        );
    }
    if let Some(target) = cx.selected
        && let Some(SessionBody::Agent(_)) = cx.board.session(target.session).map(|s| &s.body)
    {
        // Just the branch's own name: these rows now lead the list, and the
        // session › branch path, the same on each, ran out of room.
        let label = match cx.board.describe(target) {
            Some((_, Some(branch))) | Some((branch, None)) => branch,
            None => "?".into(),
        };
        items.push(
            PaletteItem::run("Agent", "Reply to selected branch", ComposeReply)
                .detail(label.clone()),
        );
        items.push(
            PaletteItem::run("Agent", "Fork selected branch with prompt…", ComposeFork)
                .detail(label.clone()),
        );
        items.push(
            PaletteItem::run("Agent", "Explore alternatives", ExploreAlternatives)
                .detail(label.clone()),
        );
        if let Some(node) = cx.board.node(target) {
            let branchable: Vec<PaletteItem> = node
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.cursor.is_some())
                .map(|(i, e)| {
                    let excerpt: String = e
                        .text
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(60)
                        .collect();
                    PaletteItem::run("Agent", excerpt, ComposeBranchAt(target.clone(), i))
                })
                .collect();
            if !branchable.is_empty() {
                items.push(
                    PaletteItem::page("Agent", "Branch from earlier message…", branchable)
                        .detail(label.clone()),
                );
            }
            if let Some(form) = &node.question {
                let mut page: Vec<PaletteItem> = Vec::new();
                for field in &form.fields {
                    if let crate::model::FieldKind::Choice { options, .. } = &field.kind {
                        for option in options {
                            page.push(
                                PaletteItem::run(
                                    "Answer",
                                    option.label.clone(),
                                    PickAnswer(
                                        target.clone(),
                                        field.key.clone(),
                                        option.value.clone(),
                                    ),
                                )
                                .checked(form.is_picked(&field.key, &option.value))
                                .detail(field.title.clone().unwrap_or_default()),
                            );
                        }
                    }
                }
                page.push(PaletteItem::run(
                    "Answer",
                    "Submit answers",
                    RespondToForm(target.clone(), FormDecision::Submit),
                ));
                page.push(PaletteItem::run(
                    "Answer",
                    "Skip question",
                    RespondToForm(target.clone(), FormDecision::Skip),
                ));
                items.push(
                    PaletteItem::page("Agent", "Answer question…", page)
                        .detail(form.message.clone()),
                );
            }
            if let Some(request) = &node.permission {
                items.push(
                    PaletteItem::page(
                        "Agent",
                        "Answer request…",
                        request
                            .options
                            .iter()
                            .map(|o| {
                                PaletteItem::run(
                                    "Agent",
                                    o.label.clone(),
                                    ResolvePermission(target.clone(), o.id.clone()),
                                )
                            })
                            .collect(),
                    )
                    .detail(request.title.clone()),
                );
            }
            if node.status.is_live() {
                items.push(
                    PaletteItem::run("Agent", "Interrupt selected branch", InterruptSelected)
                        .detail(label.clone()),
                );
            }
            if node.subagent.is_none() {
                items.push(
                    PaletteItem::run(
                        "Agent",
                        "Ask aside: how's it going?…",
                        ComposeAside(target.clone()),
                    )
                    .detail(format!("{label} · a copy answers; it isn't interrupted")),
                );
            }
            if cx.board.root_target(target.session).as_ref() != Some(target) {
                items.push(
                    PaletteItem::run("Agent", "Choose selected branch", ChooseSelectedBranch)
                        .detail(label.clone()),
                );
            }
        }
    }

    let mut branch: Vec<PaletteItem> = items.drain(branch_start..).collect();
    // What it's waiting on comes first.
    branch.sort_by_key(|i| !i.title.starts_with("Answer"));

    // Filter the board by a label (everything else dims).
    let labels = cx.board.all_labels();
    if !labels.is_empty() {
        items.push(PaletteItem::page(
            "View",
            "Filter by label…",
            labels
                .into_iter()
                .map(|l| {
                    let on = cx.label_filter.is_some_and(|f| f.eq_ignore_ascii_case(&l));
                    PaletteItem::run("Label", l.clone(), FilterByLabel(Some(l))).checked(on)
                })
                .collect(),
        ));
    }
    if let Some(f) = cx.label_filter {
        items.push(
            PaletteItem::run("View", "Clear label filter", FilterByLabel(None))
                .detail(f.to_string()),
        );
    }

    if let Some(selected) = cx.selected.and_then(|t| cx.board.session(t.session)) {
        // Labels and notes: on the branch, the session, and its swarm.
        let mut subjects = vec![(
            crate::model::Subject::Session(selected.id),
            "Session",
            selected.title.clone(),
        )];
        // The selected branch too (when it isn't the trunk).
        if let Some(t) = cx.selected
            && let Some(node) = cx.board.node(t)
            && cx.board.root_target(t.session).as_ref() != Some(t)
        {
            subjects.insert(
                0,
                (
                    crate::model::Subject::branch(t),
                    "Branch",
                    node.label.clone(),
                ),
            );
        }
        if let Some(swarm) = selected.swarm.and_then(|id| cx.board.swarm(id)) {
            subjects.push((
                crate::model::Subject::Swarm(swarm.id),
                "Swarm",
                swarm.name.clone(),
            ));
        }
        for (subject, category, name) in subjects {
            let what = match category {
                "Swarm" => "swarm",
                "Branch" => "branch",
                _ => "session",
            };
            items.push(
                PaletteItem::run(category, format!("Rename {what}…"), ComposeRename(subject))
                    .detail(name.clone()),
            );
            items.push(
                PaletteItem::run(
                    category,
                    format!("Add label to {what}…"),
                    ComposeLabels(subject),
                )
                .detail(name.clone()),
            );
            let labels = cx.board.labels(subject);
            if !labels.is_empty() {
                items.push(
                    PaletteItem::page(
                        category,
                        format!("Remove {what} label…"),
                        labels
                            .iter()
                            .map(|l| {
                                PaletteItem::run(
                                    category,
                                    l.clone(),
                                    RemoveLabel(subject, l.clone()),
                                )
                            })
                            .collect(),
                    )
                    .detail(labels.join(", ")),
                );
            }
            let note = cx.board.note(subject);
            // Listed in the demo too (it says why it can't), so searching
            // "review" never ends at "No matching commands".
            if let crate::model::Subject::Session(session) = subject {
                let detail = if cx.demo {
                    format!("{name} · needs a real repository (not the demo)")
                } else {
                    format!("{name} · a diff of its worktree since it branched")
                };
                items.push(
                    PaletteItem::run(category, "Review session's changes", ReviewChanges(session))
                        .detail(detail),
                );
            }
            if let crate::model::Subject::Session(session) = subject {
                items.push(
                    PaletteItem::run(category, "Move session earlier", MoveSessionEarlier)
                        .detail(format!("{name} · one place back in its group")),
                );
                items.push(
                    PaletteItem::run(category, "Move session later", MoveSessionLater)
                        .detail(format!("{name} · one place on in its group")),
                );
                let pinned = cx.board.session(session).is_some_and(|s| s.pinned);
                items.push(
                    PaletteItem::run(
                        category,
                        if pinned {
                            "Unpin session"
                        } else {
                            "Pin session"
                        },
                        TogglePin(session),
                    )
                    .detail(if pinned {
                        format!("{name} · back into its group's order")
                    } else {
                        format!("{name} · keep it first in its group")
                    }),
                );
                items.push(
                    PaletteItem::run(category, "Update session note now", RefreshNote(session))
                        .detail(format!("{name} · the metadata model sums it up again")),
                );
            }
            let verb = if note.is_empty() { "Add" } else { "Edit" };
            items.push(
                PaletteItem::run(
                    category,
                    format!("{verb} {what} note…"),
                    ComposeNote(subject),
                )
                .detail(name),
            );
            if !note.is_empty() {
                items.push(
                    PaletteItem::run(category, format!("Show {what} note"), ToggleNote(subject))
                        .detail(note.lines().next().unwrap_or_default().to_string()),
                );
                items.push(PaletteItem::run(
                    category,
                    format!("Remove {what} note"),
                    SetNote(subject, String::new()),
                ));
            }
        }
        let mut swarms: Vec<PaletteItem> = cx
            .board
            .swarms
            .iter()
            .map(|s| {
                PaletteItem::run("Swarm", s.name.clone(), MoveSelectedToSwarm(Some(s.id)))
                    .checked(selected.swarm == Some(s.id))
            })
            .collect();
        swarms.push(
            PaletteItem::run("Swarm", "None", MoveSelectedToSwarm(None))
                .checked(selected.swarm.is_none()),
        );
        swarms.push(PaletteItem::run(
            "Swarm",
            "New swarm",
            MoveSelectedToNewSwarm,
        ));
        items.push(
            PaletteItem::page("Session", "Move selected to swarm…", swarms)
                .detail(selected.title.clone()),
        );
        if let SessionBody::Terminal(term) = &selected.body {
            let id = selected.id;
            items.push(
                PaletteItem::run("Terminal", "Focus terminal", FocusTerminal(id))
                    .detail(selected.title.clone()),
            );
            items.push(
                PaletteItem::run("Terminal", "Restart terminal", RestartSelectedTerminal)
                    .detail(selected.title.clone()),
            );
            let sizes = crate::terminal::GridSize::PRESETS
                .iter()
                .map(|g| {
                    PaletteItem::run(
                        "Terminal",
                        format!("{} × {}", g.cols, g.rows),
                        ResizeTerminal(id, g.cols, g.rows),
                    )
                    .checked((term.cols, term.rows) == (g.cols, g.rows))
                })
                .collect();
            items.push(
                PaletteItem::page("Terminal", "Resize terminal…", sizes)
                    .detail(format!("{} × {}", term.cols, term.rows)),
            );
        }
        items.push(
            PaletteItem::run("Session", "Delete selected session", DeleteSelectedSession)
                .detail(selected.title.clone()),
        );
    }

    items.push(loop_wizard());
    items.push(PaletteItem::run("Loop", "New swarm…", NewSwarm));
    if !cx.loops.is_empty() {
        items.push(
            PaletteItem::page(
                "Loop",
                "New swarm from a saved loop…",
                cx.loops
                    .iter()
                    .map(|e| {
                        PaletteItem::run(
                            "Loop",
                            e.name.clone(),
                            NewSwarmFromLoop(e.source, e.name.clone()),
                        )
                        .detail(e.source.label())
                        .note(saved_loop_note(e))
                    })
                    .collect(),
            )
            .asks("Which loop should the new swarm run?")
            .detail("built in, yours, and this repo's"),
        );
    }
    items.push(PaletteItem::run(
        "Loop",
        "Plan selected swarm's loop",
        TogglePlanningSelected,
    ));
    for swarm in &cx.board.swarms {
        items.push(
            PaletteItem::page(
                "Loop",
                format!("Loop · {}…", swarm.name),
                loop_items(cx.board, swarm, cx.loops),
            )
            .detail(loop_status(cx.board, swarm)),
        );
    }

    for def in settings::definitions()
        .into_iter()
        .filter(|d| cx.demo || !d.demo_only())
    {
        let item = match def.control {
            Control::Toggle(field) => {
                let on = cx.settings.get_bool(field);
                PaletteItem::run(
                    "Settings",
                    format!("Toggle {}", def.title.to_lowercase()),
                    UpdateSetting(SettingChange::Toggle(field)),
                )
                .detail(if on { "on" } else { "off" })
            }
            Control::Choice(options) => {
                let options = options();
                let current = options
                    .iter()
                    .find(|(_, c)| cx.settings.is_current(c))
                    .map(|(label, _)| label.clone());
                // Each value is also reachable by searching for it.
                for (label, change) in &options {
                    let mut direct = PaletteItem::run(
                        "Settings",
                        format!("{}: {label}", def.title),
                        UpdateSetting(change.clone()),
                    );
                    direct.search_only = true;
                    if cx.settings.is_current(change) {
                        direct = direct.detail("current");
                    }
                    items.push(direct);
                }
                let page = options
                    .into_iter()
                    .map(|(label, change)| {
                        let checked = cx.settings.is_current(&change);
                        PaletteItem::run("Settings", label, UpdateSetting(change)).checked(checked)
                    })
                    .collect();
                let mut item = PaletteItem::page("Settings", format!("{}…", def.title), page);
                if let Some(current) = current {
                    item = item.detail(current);
                }
                item
            }
        };
        items.push(item);
    }

    items.push(PaletteItem::run("App", "Quit", Quit));
    items.splice(0..0, branch.into_iter().chain(urgent));
    items
}

/// Score `candidate` against `query` as a case-insensitive subsequence match.
/// Higher is better; `None` means no match. Rewards contiguous runs and
/// matches at word starts.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let candidate: Vec<char> = candidate.to_lowercase().chars().collect();
    let mut score = 0;
    let mut ci = 0;
    let mut prev_match: Option<usize> = None;
    for q in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let found = (ci..candidate.len()).find(|&i| candidate[i] == q)?;
        score += 1;
        if prev_match.is_some_and(|p| p + 1 == found) {
            score += 4;
        }
        if found == 0 || !candidate[found - 1].is_alphanumeric() {
            score += 3;
        }
        score -= (found - ci).min(4) as i32;
        prev_match = Some(found);
        ci = found + 1;
    }
    Some(score)
}

/// Whether `query` matches `candidate` closely: as one run of letters
/// ("for" in "Fork"), every word of it somewhere ("new ses"), or the
/// initials of words in order ("zf" for "Zoom to fit"). Letters scattered
/// across words ("for" in "Refresh names… hour") match `fuzzy_score` but
/// not this; the palette shows those only when nothing matches closely.
pub fn tight_match(query: &str, candidate: &str) -> bool {
    let candidate = candidate.to_lowercase();
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return true;
    }
    if words.iter().all(|w| candidate.contains(w)) {
        return true;
    }
    let initials: Vec<char> = candidate
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| w.chars().next())
        .collect();
    let mut at = 0;
    query.chars().filter(|c| !c.is_whitespace()).all(|q| {
        match initials[at..].iter().position(|&c| c == q) {
            Some(i) => {
                at += i + 1;
                true
            }
            None => false,
        }
    })
}

/// `text` on one line: whitespace runs (newlines included) become single
/// spaces, cut to `max` characters with an ellipsis.
pub fn one_line(text: &str, max: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= max {
        return joined;
    }
    let cut: String = joined.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// One line describing a swarm's loop, e.g. "Repeat until done · round 2/5 · running".
pub fn loop_status(board: &Board, swarm: &crate::model::Swarm) -> String {
    use crate::loops::RunState;
    let plan = &swarm.plan;
    let head = plan.template.label();
    match &swarm.run {
        None => format!("{head} · not started"),
        Some(run) => {
            let state = match &run.state {
                RunState::Running if run.awaiting_approval().is_some() => {
                    "check needs approval".to_string()
                }
                RunState::Running if !run.checks().is_empty() => "checking".to_string(),
                RunState::Running | RunState::Paused if run.asking().is_some() => {
                    "needs input".to_string()
                }
                RunState::Running if run.merging() => "merging".to_string(),
                RunState::Running if run.judge().is_some() => "judging".to_string(),
                RunState::Running if run.branches() > 1 => {
                    format!("{} branches running", run.branches())
                }
                RunState::Running if run.active().len() > 1 => {
                    format!("{} candidates working", run.active().len())
                }
                RunState::Running => "running".to_string(),
                RunState::Paused => "paused".to_string(),
                RunState::Finished(reason) => reason.label(),
            };
            // A local model's dollar figures are estimates: hidden here as
            // on the cards, and the budget doesn't apply to them.
            let cost = if crate::backend::costs_are_estimates() {
                String::new()
            } else {
                let spent = crate::loops::spent(board, run);
                let budget = plan
                    .guards
                    .budget_usd
                    .map_or(String::new(), |b| format!(" / ${b:.2}"));
                format!(" · ${spent:.2}{budget}")
            };
            let winner = match (
                &run.merged,
                run.history.last().and_then(|r| r.winner_branch.as_ref()),
            ) {
                (Some(b), _) => format!(" · merged {b}"),
                (None, Some(b)) => format!(" · winner {b}"),
                _ => String::new(),
            };
            format!(
                "{head} · round {}/{}{cost} · {state}{winner}",
                run.iteration, plan.guards.max_iterations
            )
        }
    }
}

/// A saved loop's description and steps, under its palette row.
fn saved_loop_note(e: &crate::loop_library::Entry) -> String {
    let steps = format!("Steps: {}", e.outline());
    if e.description.trim().is_empty() {
        steps
    } else {
        format!("{} {steps}", e.description.trim())
    }
}

fn loop_items(
    board: &Board,
    swarm: &crate::model::Swarm,
    loops: &[crate::loop_library::Entry],
) -> Vec<PaletteItem> {
    use crate::loops::{FieldControl, LoopControl, RunState};
    let id = swarm.id;
    let state = swarm.run.as_ref().map(|r| r.state.clone());
    let mut items = Vec::new();
    let mut control = |title: &'static str, c: LoopControl| {
        items.push(PaletteItem::run("Loop", title, ControlLoop(id, c)))
    };
    match state {
        None | Some(RunState::Finished(_)) => control("Start loop", LoopControl::Start),
        Some(RunState::Running) => {
            control("Pause loop", LoopControl::Pause);
            control("Stop loop", LoopControl::Stop);
        }
        Some(RunState::Paused) => {
            control("Resume loop", LoopControl::Resume);
            control("Stop loop", LoopControl::Stop);
        }
    }
    // The winner's work, before merging it.
    if let Some(run) = swarm.run.as_ref().filter(|r| r.merged.is_none())
        && let Some(head) = &run.head
    {
        items.push(
            PaletteItem::run(
                "Loop",
                "Review the winner's changes",
                ReviewChanges(head.session),
            )
            .detail("A diff of its worktree since it branched, with Merge"),
        );
    }
    // Notes for its agents and judges (no plan edit, no restart); before a
    // run, for the next one.
    {
        let notes = crate::loops::notes(swarm);
        items.push(
            PaletteItem::run(
                "Loop",
                "Add a note for the next round…",
                ComposeLoopNote(id, false),
            )
            .detail("Its agents and judges read it next round"),
        );
        items.push(
            PaletteItem::run(
                "Loop",
                "Add a note for every round…",
                ComposeLoopNote(id, true),
            )
            .detail("Its agents and judges read it every round"),
        );
        if !notes.is_empty() {
            items.push(PaletteItem::page(
                "Loop",
                "Remove loop note…",
                notes
                    .iter()
                    .enumerate()
                    .map(|(i, n)| PaletteItem::run("Loop", n.text.clone(), RemoveLoopNote(id, i)))
                    .collect(),
            ));
        }
    }
    if let Some(command) = swarm
        .run
        .as_ref()
        .and_then(|r| r.awaiting_approval().map(str::to_string))
    {
        items.push(
            PaletteItem::run(
                "Loop",
                "Approve check and continue",
                ControlLoop(id, LoopControl::Approve),
            )
            .detail(command),
        );
    }
    items.push(PaletteItem::run("Loop", "Plan loop", TogglePlanning(id)));
    {
        use crate::loop_library::Source;
        items.push(
            PaletteItem::run("Loop", "Save loop as…", ComposeSaveLoop(id, Source::Mine))
                .note("Saves this loop's steps and settings (not its goal or check approvals) to your saved loops, for any board."),
        );
        items.push(
            PaletteItem::run("Loop", "Save loop to this repo…", ComposeSaveLoop(id, Source::Repo))
                .note("Saves it to .overhead/loops/ in the repo, so whoever has the repo can start swarms from it."),
        );
        items.push(PaletteItem::run("Loop", "Copy loop as TOML", CopyLoop(id)));
        items.push(
            PaletteItem::run("Loop", "Export loop to a file…", ExportLoopFile(id))
                .note("Writes this loop as a TOML file you can share or keep."),
        );
        // Swapping the loop out mid-run would strand the run's steps.
        let idle = state
            .as_ref()
            .is_none_or(|s| matches!(s, RunState::Finished(_)));
        if idle {
            items.push(
                PaletteItem::run("Loop", "Import loop from a file…", ImportLoopFile(id))
                    .note("Replaces this loop with a loop TOML file (a saved loop, or a plan)."),
            );
            items.push(
                PaletteItem::run("Loop", "Paste loop from clipboard", PasteLoop(id)).note(
                    "Replaces this loop with TOML from the clipboard (a saved loop, or a plan).",
                ),
            );
            if !loops.is_empty() {
                items.push(
                    PaletteItem::page(
                        "Loop",
                        "Use a saved loop…",
                        loops
                            .iter()
                            .map(|e| {
                                PaletteItem::run(
                                    "Loop",
                                    e.name.clone(),
                                    UseLoop(id, e.source, e.name.clone()),
                                )
                                .detail(e.source.label())
                                .note(saved_loop_note(e))
                            })
                            .collect(),
                    )
                    .asks("Replace this loop with…"),
                );
            }
        }
    }
    if let Some(merge) = crate::loops::merge_plan(board, id, false) {
        items.push(
            PaletteItem::run("Loop", "Merge winner", MergeWinner(id))
                .detail(format!("{} → {}", merge.branch, merge.into_branch)),
        );
    }
    if let Some(plan) = crate::loops::cleanup_plan(board, id) {
        items.push(
            PaletteItem::run("Loop", "Clean up worktrees", CleanUpWorktrees(id)).detail(format!(
                "{} worktrees{}",
                plan.worktrees.len(),
                plan.keep.map_or(String::new(), |k| format!(" · keeps {k}"))
            )),
        );
    }
    // Every parameter, from the same table the planning inspector uses.
    for field in crate::loops::fields()
        .into_iter()
        .filter(|f| (f.applies)(swarm.plan.template))
    {
        match field.control {
            FieldControl::Text(text) => items.push(
                PaletteItem::run(
                    "Loop",
                    format!("{}…", field.title),
                    ComposeLoopText(id, text),
                )
                .detail(text.value(swarm)),
            ),
            FieldControl::Choice(options) => {
                let options = options(swarm);
                let current = options
                    .iter()
                    .find(|(_, _, on)| *on)
                    .map(|(label, _, _)| label.clone())
                    .unwrap_or_default();
                let page = options
                    .into_iter()
                    .map(|(label, change, on)| {
                        PaletteItem::run("Loop", label, UpdateLoop(id, change)).checked(on)
                    })
                    .collect();
                items.push(
                    PaletteItem::page("Loop", format!("{}…", field.title), page).detail(current),
                );
            }
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_outside_a_swarm_go_by_their_worktree() {
        let mut board = Board::default();
        let main = board.add_worktree("/repo".into(), "main".into());
        let swarm = board.create_swarm("auth");
        let labels: Vec<String> = placements(&board).into_iter().map(|(l, _)| l).collect();
        assert!(labels.contains(&"main".to_string()), "{labels:?}");
        assert!(labels.contains(&"auth".to_string()), "{labels:?}");
        assert!(!labels.iter().any(|l| l.contains("No swarm")), "{labels:?}");
        let _ = (main, swarm);
    }

    #[test]
    fn close_matches_are_runs_words_or_initials() {
        assert!(tight_match("for", "Agent Fork selected branch"));
        assert!(tight_match("new ses", "Agent New session"));
        assert!(tight_match("zf", "View Zoom to fit"));
        assert!(!tight_match(
            "for",
            "Settings Refresh names and notes: Every hour"
        ));
        assert!(!tight_match("for", "Settings Cluster flow: Rows"));
        // Still a loose match, for when nothing matches closely.
        assert!(fuzzy_score("for", "Settings Cluster flow: Rows").is_some());
    }

    #[test]
    fn fuzzy_prefers_word_starts_and_runs() {
        assert!(fuzzy_score("zf", "View Zoom to fit").is_some());
        assert!(fuzzy_score("xyz", "View Zoom to fit").is_none());
        let fit = fuzzy_score("fit", "View Zoom to fit").unwrap();
        let scattered =
            fuzzy_score("fit", "Settings Toggle simulate live activity").unwrap_or(i32::MIN);
        assert!(fit > scattered);
    }

    #[test]
    fn the_loop_wizard_asks_with_advice_and_ends_in_a_recipe() {
        use crate::loops::{DoneWhen, Effort, LoopTemplate};
        // Walk every path: each page asks a question, every row has advice,
        // and every leaf creates a loop.
        fn walk(item: &PaletteItem, leaves: &mut Vec<crate::loops::Recipe>) {
            assert!(item.note.is_some(), "{} has no advice", item.title);
            match &item.kind {
                PaletteKind::Page(items) => {
                    assert!(item.asks.is_some(), "{} asks nothing", item.title);
                    for i in items {
                        walk(i, leaves);
                    }
                }
                PaletteKind::Run(action) => {
                    let a = action
                        .as_any()
                        .downcast_ref::<SetUpLoop>()
                        .expect("leaves set up a loop");
                    leaves.push(a.0);
                }
            }
        }
        let mut leaves = Vec::new();
        walk(&loop_wizard(), &mut leaves);
        // 3 ways to finish × (1 + 3 parallel counts) × 3 sizes.
        assert_eq!(leaves.len(), 3 * 4 * 3);
        let review = leaves
            .iter()
            .find(|r| r.done == DoneWhen::Review && r.attempts == 1 && r.effort == Effort::Small)
            .unwrap();
        assert_eq!(review.template(), LoopTemplate::ImplementReview);
        assert!(
            leaves
                .iter()
                .filter(|r| r.attempts > 1)
                .all(|r| r.template() == LoopTemplate::BestOfN)
        );
    }

    #[test]
    fn a_selected_branch_opens_the_palette_on_its_own_actions() {
        let board = crate::mock::board();
        let settings = Settings::default();
        let titles = |selected| {
            palette_items(&CommandContext {
                board: &board,
                settings: &settings,
                selected,
                label_filter: None,
                loops: &[],
                demo: false,
                set_aside: &[],
                plan_step: None,
            })
            .into_iter()
            .map(|i| i.title.to_string())
            .collect::<Vec<_>>()
        };
        // Nothing selected: what needs you comes first (the demo board has
        // branches waiting), ahead of "Open settings".
        assert!(!board.waiting_targets().is_empty());
        let none = titles(None);
        assert_eq!(none[0], "Next branch needing input", "{none:?}");
        assert_eq!(none[1], "Needs input…");
        assert!(none.iter().position(|t| t == "Open settings").unwrap() > 1);
        let target = board.active_target(board.sessions[0].id).unwrap();
        let with = titles(Some(&target));
        let reply = with
            .iter()
            .position(|t| t == "Reply to selected branch")
            .unwrap();
        let settings_at = with.iter().position(|t| t == "Open settings").unwrap();
        assert!(reply < settings_at, "{with:?}");
        // The branch's own actions, then what needs you, then the rest.
        let next = with
            .iter()
            .position(|t| t == "Next branch needing input")
            .unwrap();
        assert!(reply < next && next < settings_at, "{with:?}");
        assert!(
            with[0] == "Reply to selected branch" || with[0].starts_with("Answer"),
            "{with:?}"
        );
    }

    #[test]
    fn every_setting_appears_in_the_palette() {
        let board = crate::mock::board();
        let settings = Settings::default();
        let items = palette_items(&CommandContext {
            board: &board,
            settings: &settings,
            selected: None,
            label_filter: None,
            loops: &[],
            demo: false,
            set_aside: &[],
            plan_step: None,
        });
        let settings_items = items
            .iter()
            .filter(|i| i.category == "Settings" && !i.search_only)
            .count();
        // All but the demo-only ones (this isn't the demo).
        assert_eq!(
            settings_items,
            settings::definitions()
                .iter()
                .filter(|d| !d.demo_only())
                .count()
        );
    }

    #[test]
    fn plan_steps_are_selected_and_wired_from_the_palette() {
        use crate::loops::{LoopChange, LoopTemplate, Next, Outcome, StepChange};
        let mut board = Board::default();
        let swarm = board.create_swarm("s");
        let plan = &mut board
            .swarms
            .iter_mut()
            .find(|s| s.id == swarm)
            .unwrap()
            .plan;
        plan.apply(&LoopChange::Template(LoopTemplate::ImplementReview));
        let review = plan.steps.iter().find(|s| s.title == "Review").unwrap().id;
        let settings = Settings::default();
        let items = |step| {
            palette_items(&CommandContext {
                board: &board,
                settings: &settings,
                selected: None,
                label_filter: None,
                loops: &[],
                demo: false,
                set_aside: &[],
                plan_step: Some((swarm, step)),
            })
        };
        // Plan open, nothing selected: choose a step.
        let none = items(None);
        let select = none
            .iter()
            .find(|i| i.title.as_ref() == "Select step…")
            .unwrap();
        let PaletteKind::Page(rows) = &select.kind else {
            panic!()
        };
        assert_eq!(rows.len(), 2);
        // Review selected: its two outcomes, each with where it goes now,
        // leading the list.
        let with = items(Some(review));
        let titles: Vec<&str> = with.iter().map(|i| i.title.as_ref()).collect();
        assert_eq!(titles[0], "Send “approved” to…", "{titles:?}");
        assert_eq!(titles[1], "Send “changes requested” to…");
        let back = &with[1];
        assert_eq!(
            back.detail.as_ref().map(|d| d.as_ref()),
            Some("now: Implement")
        );
        let PaletteKind::Page(rows) = &back.kind else {
            panic!()
        };
        // Every step, the end of the run, and unwiring.
        let names: Vec<&str> = rows.iter().map(|r| r.title.as_ref()).collect();
        assert_eq!(
            names,
            ["Implement", "Review", "End the run", "Nowhere (unwire it)"]
        );
        assert!(rows[0].checked, "Implement is where it goes now");
        let PaletteKind::Run(action) = &rows[2].kind else {
            panic!()
        };
        assert!(action.partial_eq(&UpdateLoop(
            swarm,
            LoopChange::Step(review, StepChange::Exit(Outcome::Fail, Next::Finish))
        )));
    }

    #[test]
    fn several_waiting_approvals_can_be_allowed_at_once() {
        use crate::model::{AgentUpdate, PermissionChoice, PermissionRequest};
        let mut board = Board::default();
        let request = || PermissionRequest {
            title: "cargo test".into(),
            options: vec![PermissionChoice {
                id: "once".into(),
                label: "Allow".into(),
                allows: true,
                always: false,
            }],
        };
        let settings = Settings::default();
        let titles = |board: &Board| -> Vec<String> {
            palette_items(&CommandContext {
                board,
                settings: &settings,
                selected: None,
                label_filter: None,
                loops: &[],
                demo: false,
                set_aside: &[],
                plan_step: None,
            })
            .into_iter()
            .map(|i| i.title.to_string())
            .collect()
        };
        let a = board.create_agent_session(Placement::default(), "a", "m");
        board.apply(AgentUpdate::PermissionRequested {
            target: a,
            request: request(),
        });
        // One: answer it where it is.
        assert!(!titles(&board).iter().any(|t| t.starts_with("Allow all")));
        let b = board.create_agent_session(Placement::default(), "b", "m");
        board.apply(AgentUpdate::PermissionRequested {
            target: b,
            request: request(),
        });
        let two = titles(&board);
        let at = two
            .iter()
            .position(|t| t == "Allow all waiting requests…")
            .expect("offered with two waiting");
        // After what needs you: going to them comes first.
        assert_eq!(two[0], "Next branch needing input");
        assert!(at > 1, "{two:?}");
    }

    #[test]
    fn saved_loops_start_swarms_and_replace_idle_loops() {
        let board = crate::mock::board();
        let settings = Settings::default();
        let loops = crate::loop_library::built_ins();
        let items = palette_items(&CommandContext {
            board: &board,
            settings: &settings,
            selected: None,
            label_filter: None,
            loops: &loops,
            demo: false,
            set_aside: &[],
            plan_step: None,
        });
        let page = |items: &[PaletteItem], title: &str| -> Vec<String> {
            let item = items
                .iter()
                .find(|i| i.title.as_ref() == title)
                .unwrap_or_else(|| panic!("no {title}"));
            let PaletteKind::Page(rows) = &item.kind else {
                panic!("{title} is a page")
            };
            rows.iter().map(|r| r.title.to_string()).collect()
        };
        assert_eq!(
            page(&items, "New swarm from a saved loop…"),
            vec!["Repeat until done", "Best-of-N", "Implement ↔ Review"]
        );
        // Each swarm's loop page can save it, and (when it isn't running)
        // swap in a saved one.
        for swarm in &board.swarms {
            let rows = page(&items, &format!("Loop · {}…", swarm.name));
            assert!(rows.contains(&"Save loop as…".to_string()), "{rows:?}");
            assert!(rows.contains(&"Copy loop as TOML".to_string()));
            let running = swarm
                .run
                .as_ref()
                .is_some_and(|r| !matches!(r.state, crate::loops::RunState::Finished(_)));
            assert_eq!(
                rows.contains(&"Use a saved loop…".to_string()),
                !running,
                "{rows:?}"
            );
            assert_eq!(
                rows.contains(&"Import loop from a file…".to_string()),
                !running
            );
        }
    }

    #[test]
    fn searching_a_setting_value_finds_it_directly() {
        let board = crate::mock::board();
        let settings = Settings::default();
        let items = palette_items(&CommandContext {
            board: &board,
            settings: &settings,
            selected: None,
            label_filter: None,
            loops: &[],
            demo: false,
            set_aside: &[],
            plan_step: None,
        });
        let hits: Vec<_> = items
            .iter()
            .filter(|i| fuzzy_score("auto", &i.search_text()).is_some())
            .map(|i| i.title.to_string())
            .collect();
        assert!(hits.contains(&"Permissions: Auto".to_string()), "{hits:?}");
        let auto = items
            .iter()
            .find(|i| i.title.as_ref() == "Permissions: Auto")
            .unwrap();
        assert!(auto.search_only, "hidden until the user types");
        assert_eq!(auto.detail.as_ref().map(|d| d.as_ref()), Some("current"));
        let PaletteKind::Run(action) = &auto.kind else {
            panic!("runs directly")
        };
        assert_eq!(
            action.as_any().downcast_ref::<UpdateSetting>(),
            Some(&UpdateSetting(SettingChange::AgentMode(
                settings::AgentMode::Auto
            )))
        );
    }

    #[test]
    fn palette_details_are_one_short_line() {
        assert_eq!(one_line("a\n\n  b\tc", 60), "a b c");
        let long = one_line(&"word ".repeat(40), 20);
        assert!(long.chars().count() <= 20 && long.ends_with('…'));
    }
}
