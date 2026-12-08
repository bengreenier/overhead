//! The docked composer: where the human talks to agents.
//!
//! It always shows what it's aimed at — the canvas selection (a branch) for
//! replies and forks, or a placement for a new session. Submitting turns the
//! text into an action (`SendMessage`, `ForkWithPrompt`, `StartSession`) and
//! dispatches it; the composer never touches the board itself.

use gpui::{
    Action, App, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable, Render,
    Subscription, Window, div, prelude::*, px,
};

use crate::backend::Attachment;

use crate::canvas::CanvasView;
use crate::commands;
use crate::commands::{
    AnswerWithText, BranchAt, ComposeFork, ComposeNewSession, ComposeNewSessionIn, ComposeReply,
    ForkWithPrompt, SendMessage, StartSession, placements, target_label,
};
use crate::input::{InputEvent, TextInput};
use crate::keymap::keys;
use crate::model::{Board, Placement, SessionBody, Target};
use crate::text::UI_FONT;
use crate::theme::Theme;

#[derive(Clone, Debug, PartialEq)]
pub enum ComposerMode {
    /// Continue the selected branch.
    Reply,
    /// Start a new branch off the selected one.
    Fork,
    /// Start a new agent session.
    NewSession(Placement),
    /// Branch from just before a user message on a branch.
    BranchAt(Target, usize),
    /// Edit a swarm's goal / prompt / marker.
    LoopText(crate::model::SwarmId, crate::loops::TextField),
    /// Name a new worktree (and its branch).
    NewWorktree,
    /// Add labels to a session or swarm (comma-separated).
    Labels(crate::model::Subject),
    /// Write a session's or swarm's note (multi-line).
    Note(crate::model::Subject),
    /// Rename a session, branch or swarm.
    Rename(crate::model::Subject),
    /// Name a swarm's loop to save it (yours or the repo's).
    SaveLoop(crate::model::SwarmId, crate::loop_library::Source),
    /// Ask a branch's agent something on the side (a copy answers).
    Aside(Target),
    /// A note for a running loop's agents (every round when true).
    LoopNote(crate::model::SwarmId, bool),
}

/// What "Ask aside" starts with (↵ asks it as is).
pub const DEFAULT_ASIDE: &str =
    "What are you doing right now, what's left, and is anything blocking you?";

pub enum ComposerEvent {
    /// Escape: hand focus back to the canvas.
    Blur,
}

pub struct Composer {
    /// Where the composer goes after this submit (guided loop setup:
    /// goal, then check command); `None` returns to replying.
    then: Option<ComposerMode>,
    input: Entity<TextInput>,
    mode: ComposerMode,
    board: Entity<Board>,
    canvas: Entity<CanvasView>,
    /// Images and files to send with the next prompt (chips above the input).
    attachments: Vec<Attachment>,
    /// What `/…` or `@…` at the end of the text could become, and the one
    /// ↑/↓ has picked.
    suggestions: Vec<Suggestion>,
    suggested: usize,
    /// `git ls-files` for a worktree, re-read when stale.
    files: Option<(
        std::path::PathBuf,
        std::time::Instant,
        std::sync::Arc<Vec<String>>,
    )>,
    /// While a swarm's plan is open, the bar edits it (the selected step's
    /// main text, else the goal) instead of replying to some branch that
    /// happens to be selected: (swarm, selected step).
    following: Option<(crate::model::SwarmId, Option<crate::loops::StepId>)>,
    /// A reply set aside while the bar edits the plan: (mode, text,
    /// attachments), back when planning ends.
    parked: Option<(ComposerMode, String, Vec<Attachment>)>,
    /// The agent can take a message into a running turn (`_session/steering`
    /// on v1, any prompt on v2): ⌘↩ steers instead of queueing. Set by the
    /// workspace from the backend.
    pub can_steer: bool,
    _subscriptions: Vec<Subscription>,
}

/// A completion for the end of the composer's text.
#[derive(Clone, Debug, PartialEq)]
pub enum Suggestion {
    Command(crate::model::SlashCommand),
    /// A path relative to the worktree.
    File(String),
}

const MAX_SUGGESTIONS: usize = 8;

/// `/name` being typed: the whole text is a slash and a word.
fn slash_query(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('/')?;
    (!rest.contains(char::is_whitespace)).then_some(rest)
}

/// `@path` being typed: the last word starts with `@`.
fn mention_query(text: &str) -> Option<&str> {
    if text.ends_with(char::is_whitespace) {
        return None;
    }
    let word = text.rsplit(char::is_whitespace).next()?;
    word.strip_prefix('@')
}

/// Commands whose name starts with the query, then ones containing it.
fn match_commands(commands: &[crate::model::SlashCommand], query: &str) -> Vec<Suggestion> {
    let q = query.to_lowercase();
    let (mut starts, mut contains): (Vec<_>, Vec<_>) = commands
        .iter()
        .filter(|c| c.name.to_lowercase().contains(&q))
        .partition(|c| c.name.to_lowercase().starts_with(&q));
    starts.append(&mut contains);
    starts
        .into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|c| Suggestion::Command(c.clone()))
        .collect()
}

/// Files whose name starts with the query, then paths containing it.
fn match_files(files: &[String], query: &str) -> Vec<Suggestion> {
    let q = query.to_lowercase();
    let name = |f: &String| f.rsplit('/').next().unwrap_or(f).to_lowercase();
    let mut starts = Vec::new();
    let mut contains = Vec::new();
    for f in files {
        if name(f).starts_with(&q) {
            starts.push(f);
        } else if f.to_lowercase().contains(&q) {
            contains.push(f);
        }
        if starts.len() >= MAX_SUGGESTIONS {
            break;
        }
    }
    starts
        .into_iter()
        .chain(contains)
        .take(MAX_SUGGESTIONS)
        .map(|f| Suggestion::File(f.clone()))
        .collect()
}

/// The text with its last word replaced by the suggestion.
fn accept(text: &str, suggestion: &Suggestion) -> String {
    match suggestion {
        Suggestion::Command(c) => format!("/{} ", c.name),
        Suggestion::File(path) => {
            let keep = text.rfind(char::is_whitespace).map_or(0, |i| i + 1);
            format!("{}@{path} ", &text[..keep])
        }
    }
}

/// Tracked and untracked (not ignored) files in a worktree.
fn list_files(dir: &std::path::Path) -> Vec<String> {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["ls-files", "--cached", "--others", "--exclude-standard"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Focusable for Composer {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Composer {
    /// Writing the first message of a new session (⌘N).
    pub fn is_new_session(&self) -> bool {
        matches!(self.mode, ComposerMode::NewSession(_))
    }

    pub fn new(
        board: Entity<Board>,
        canvas: Entity<CanvasView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let theme = cx.global::<Theme>().clone();
        let input = cx.new(|cx| {
            TextInput::new(cx).multiline(8).colors(
                theme.text_faint,
                theme.accent.opacity(0.3),
                theme.accent,
            )
        });
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Submit if !this.suggestions.is_empty() => {
                        this.take_suggestion(true, window, cx)
                    }
                    InputEvent::Submit => this.submit(window, cx),
                    InputEvent::SubmitAlt => this.submit_as(true, window, cx),
                    InputEvent::Complete => this.take_suggestion(false, window, cx),
                    InputEvent::Navigate(step) => {
                        let n = this.suggestions.len().max(1) as i32;
                        this.suggested = (this.suggested as i32 + step).rem_euclid(n) as usize;
                        cx.notify();
                    }
                    InputEvent::Changed => this.refresh_suggestions(cx),
                    InputEvent::Cancel => {
                        // Leaving drops a guided follow-up (the check).
                        this.then = None;
                        cx.emit(ComposerEvent::Blur)
                    }
                    InputEvent::PastedImage(image) => {
                        this.attach_image(image, cx);
                    }
                    InputEvent::BackspaceAtStart => {}
                }
            }),
            // Re-render when the target (selection) or its label changes,
            // and follow the plan while one is open.
            cx.observe(&canvas, |this, canvas, cx| {
                let plan = {
                    let c = canvas.read(cx);
                    c.planning().map(|swarm| (swarm, c.plan_step()))
                };
                this.follow_plan(plan, cx);
                cx.notify()
            }),
            cx.observe(&board, |_, _, cx| cx.notify()),
        ];
        Self {
            then: None,
            input,
            mode: ComposerMode::Reply,
            board,
            canvas,
            attachments: Vec::new(),
            suggestions: Vec::new(),
            suggested: 0,
            files: None,
            following: None,
            can_steer: false,
            parked: None,
            _subscriptions: subscriptions,
        }
    }

    /// The worktree the composer's prompt would run in.
    fn cwd(&self, cx: &App) -> std::path::PathBuf {
        let board = self.board.read(cx);
        match &self.mode {
            ComposerMode::NewSession(p) => crate::acp::cwd_for(
                p.worktree
                    .and_then(|w| board.worktree(w))
                    .map(|w| w.path.as_str()),
            ),
            _ => match self.canvas.read(cx).selected() {
                Some(t) => crate::workspace::cwd_for(board, t.session),
                None => crate::acp::cwd_for(None),
            },
        }
    }

    /// Prompts (not loop fields, worktree names or form answers) complete.
    fn completes(&self, cx: &App) -> bool {
        match self.mode {
            ComposerMode::Reply => self.target(cx).is_some_and(|t| !self.has_question(&t, cx)),
            ComposerMode::Fork | ComposerMode::NewSession(_) | ComposerMode::BranchAt(..) => true,
            _ => false,
        }
    }

    fn refresh_suggestions(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().to_string();
        let suggestions = if !self.completes(cx) {
            Vec::new()
        } else if let Some(q) = slash_query(&text) {
            let session = match self.mode {
                ComposerMode::NewSession(_) => None,
                _ => self.target(cx).map(|t| t.session),
            };
            match_commands(self.board.read(cx).commands_for(session), q)
        } else if let Some(q) = mention_query(&text) {
            let dir = self.cwd(cx);
            let fresh = self.files.as_ref().is_some_and(|(d, at, _)| {
                *d == dir && at.elapsed() < std::time::Duration::from_secs(15)
            });
            if !fresh {
                let files = list_files(&dir);
                self.files = Some((dir, std::time::Instant::now(), files.into()));
            }
            let files = self
                .files
                .as_ref()
                .map(|(_, _, f)| f.clone())
                .unwrap_or_default();
            match_files(&files, q)
        } else {
            Vec::new()
        };
        if suggestions != self.suggestions {
            self.suggested = 0;
        }
        self.suggestions = suggestions;
        let on = !self.suggestions.is_empty();
        self.input.update(cx, |input, _| input.set_completing(on));
        cx.notify();
    }

    /// Put the picked suggestion into the text. With `send`, a command typed
    /// out in full goes straight away (Enter on `/compact`).
    fn take_suggestion(&mut self, send: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pick) = self.suggestions.get(self.suggested).cloned() else {
            return;
        };
        let text = self.input.read(cx).text().to_string();
        if let Suggestion::Command(c) = &pick
            && send
            && text.trim() == format!("/{}", c.name)
        {
            self.suggestions.clear();
            self.input
                .update(cx, |input, _| input.set_completing(false));
            self.submit(window, cx);
            return;
        }
        if let Suggestion::File(rel) = &pick {
            let file = Attachment::File {
                path: self.cwd(cx).join(rel),
            };
            if !self.attachments.contains(&file) {
                self.attachments.push(file);
            }
        }
        let next = accept(&text, &pick);
        self.input.update(cx, |input, cx| input.set_text(next, cx));
        self.refresh_suggestions(cx);
    }

    fn attach_image(&mut self, image: &gpui::Image, cx: &mut Context<Self>) {
        let n = 1 + self
            .attachments
            .iter()
            .filter(|a| matches!(a, Attachment::Image { .. }))
            .count();
        let ext = image
            .format
            .mime_type()
            .rsplit('/')
            .next()
            .unwrap_or("png")
            .replace("jpeg", "jpg")
            .replace("svg+xml", "svg");
        self.attachments.push(Attachment::Image {
            name: format!("pasted-{n}.{ext}"),
            mime: image.format.mime_type().into(),
            data: image.bytes.clone().into(),
        });
        cx.notify();
    }

    /// Files dropped on the composer: images go as images, anything else as
    /// a link the agent reads.
    fn attach_paths(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        for path in paths.paths() {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let mime = match ext.as_str() {
                "png" => Some("image/png"),
                "jpg" | "jpeg" => Some("image/jpeg"),
                "gif" => Some("image/gif"),
                "webp" => Some("image/webp"),
                _ => None,
            };
            let attachment = match mime.and_then(|m| std::fs::read(path).ok().map(|d| (m, d))) {
                Some((mime, data)) => Attachment::Image {
                    name: path
                        .file_name()
                        .map_or_else(|| "image".into(), |n| n.to_string_lossy().into()),
                    mime: mime.into(),
                    data: data.into(),
                },
                None => Attachment::File { path: path.clone() },
            };
            if !self.attachments.contains(&attachment) {
                self.attachments.push(attachment);
            }
        }
        cx.notify();
    }

    /// After the next submit, switch to `next` instead of replying.
    pub fn then(&mut self, next: Option<ComposerMode>) {
        self.then = next;
    }

    /// The plan field the bar edits for `step` (`None`: the goal).
    fn plan_field(
        &self,
        swarm: crate::model::SwarmId,
        step: Option<crate::loops::StepId>,
        cx: &App,
    ) -> crate::loops::TextField {
        let board = self.board.read(cx);
        let step = step.and_then(|id| board.swarm(swarm)?.plan.step(id));
        crate::loops::main_text_field(step)
    }

    /// Editing the open plan (rather than something asked for by hand).
    fn on_plan(&self) -> bool {
        matches!((&self.mode, self.following), (ComposerMode::LoopText(id, _), Some((swarm, _))) if *id == swarm)
    }

    /// Typed but not applied: the text differs from the field's value.
    fn unsaved(&self, cx: &App) -> bool {
        let ComposerMode::LoopText(id, field) = self.mode else {
            return !self.input.read(cx).text().trim().is_empty();
        };
        let stored = self
            .board
            .read(cx)
            .swarm(id)
            .map(|s| field.editable(s))
            .unwrap_or_default();
        self.input.read(cx).text().trim() != stored.trim()
    }

    /// Point the bar at a plan field, without taking the keyboard (the
    /// canvas keeps it for the diagram).
    fn edit_plan(
        &mut self,
        swarm: crate::model::SwarmId,
        field: crate::loops::TextField,
        cx: &mut Context<Self>,
    ) {
        let value = self
            .board
            .read(cx)
            .swarm(swarm)
            .map(|s| field.editable(s))
            .unwrap_or_default();
        self.input.update(cx, |input, cx| input.set_text(value, cx));
        self.mode = ComposerMode::LoopText(swarm, field);
        self.then = None;
        self.refresh_suggestions(cx);
    }

    /// The canvas opened, changed or closed a plan: follow it. A reply in
    /// progress is set aside and comes back after; edits not yet applied
    /// are never thrown away (the bar stays on their field).
    fn follow_plan(
        &mut self,
        next: Option<(crate::model::SwarmId, Option<crate::loops::StepId>)>,
        cx: &mut Context<Self>,
    ) {
        if next == self.following {
            return;
        }
        let was_on_plan = self.on_plan();
        self.following = next;
        match next {
            Some((swarm, step)) => {
                let field = self.plan_field(swarm, step, cx);
                match &self.mode {
                    ComposerMode::Reply | ComposerMode::Fork | ComposerMode::BranchAt(..) => {
                        let text = self.input.read(cx).text().to_string();
                        if !text.trim().is_empty() || !self.attachments.is_empty() {
                            self.parked = Some((
                                self.mode.clone(),
                                text,
                                std::mem::take(&mut self.attachments),
                            ));
                        }
                        self.edit_plan(swarm, field, cx);
                    }
                    ComposerMode::LoopText(..) if !self.unsaved(cx) => {
                        self.edit_plan(swarm, field, cx)
                    }
                    // Something asked for by hand (naming, a note), or
                    // edits not applied yet: leave it.
                    _ => {}
                }
            }
            None if was_on_plan && !self.unsaved(cx) => self.unpark(cx),
            None => {}
        }
    }

    /// Back to replying, with the reply set aside while planning.
    fn unpark(&mut self, cx: &mut Context<Self>) {
        let (mode, text, attachments) =
            self.parked
                .take()
                .unwrap_or((ComposerMode::Reply, String::new(), Vec::new()));
        self.input.update(cx, |input, cx| input.set_text(text, cx));
        self.mode = mode;
        self.attachments = attachments;
        self.refresh_suggestions(cx);
    }

    pub fn set_mode(&mut self, mode: ComposerMode, window: &mut Window, cx: &mut Context<Self>) {
        // While a plan is open, replying means editing the plan (⌘L lands
        // on its text, not on some branch that happens to be selected).
        let mode = match (mode, self.following) {
            (ComposerMode::Reply | ComposerMode::Fork, Some((swarm, step))) => {
                ComposerMode::LoopText(swarm, self.plan_field(swarm, step, cx))
            }
            (mode, _) => mode,
        };
        // Editing a loop starts from what's there now.
        let prefill = match &mode {
            ComposerMode::LoopText(id, field) => {
                self.board.read(cx).swarm(*id).map(|s| field.editable(s))
            }
            ComposerMode::Note(subject) => Some(self.board.read(cx).note(*subject).to_string()),
            ComposerMode::Rename(subject) => Some(current_name(self.board.read(cx), *subject)),
            ComposerMode::SaveLoop(id, _) => self.board.read(cx).swarm(*id).map(|s| s.name.clone()),
            ComposerMode::Aside(_) => Some(DEFAULT_ASIDE.to_string()),
            _ => None,
        };
        if let Some(text) = prefill {
            self.input.update(cx, |input, cx| input.set_text(text, cx));
        }
        self.mode = mode;
        self.then = None;
        self.input.focus_handle(cx).focus(window);
        self.refresh_suggestions(cx);
    }

    fn selected_terminal(&self, cx: &App) -> Option<crate::model::SessionId> {
        let id = self.canvas.read(cx).selected_session()?;
        matches!(
            self.board.read(cx).session(id)?.body,
            SessionBody::Terminal(_)
        )
        .then_some(id)
    }

    fn target(&self, cx: &App) -> Option<Target> {
        let target = self.canvas.read(cx).selected()?.clone();
        // Terminals take keystrokes directly (later); the composer is for agents.
        match self.board.read(cx).session(target.session)?.body {
            SessionBody::Agent(_) => Some(target),
            SessionBody::Terminal(_) => None,
        }
    }

    fn has_question(&self, target: &Target, cx: &App) -> bool {
        self.board
            .read(cx)
            .node(target)
            .is_some_and(|n| n.question.is_some())
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submit_as(false, window, cx)
    }

    /// Replying to `target` now would steer its running turn (⌘↩).
    fn steerable(&self, target: &crate::model::Target, cx: &App) -> bool {
        self.can_steer
            && matches!(self.mode, ComposerMode::Reply)
            && self
                .board
                .read(cx)
                .node(target)
                .is_some_and(|n| n.status.is_live() && n.forks.is_empty())
    }

    /// Send what's typed; `steer` (⌘↩) puts a reply into the running turn
    /// instead of queueing it.
    fn submit_as(&mut self, steer: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_string();
        let attachments = self.attachments.clone();
        if text.is_empty() && attachments.is_empty() {
            return;
        }
        // An answer the form will reject (e.g. "15.5" for a whole number)
        // stays in the composer to fix; the workspace says why.
        let rejected = match self.target(cx) {
            Some(t) if matches!(self.mode, ComposerMode::Reply) => self
                .board
                .read(cx)
                .node(&t)
                .and_then(|n| n.question.clone())
                .is_some_and(|mut form| form.type_text(&text).is_err()),
            _ => false,
        };
        // A form's answer is text only: attachments wait for the next prompt.
        let answering_form = matches!(self.mode, ComposerMode::Reply)
            && self.target(cx).is_some_and(|t| self.has_question(&t, cx));
        // A branch waiting on an approval takes "yes"/"no" as the answer;
        // anything said beyond that goes on to the agent as a message.
        let approval = match self.target(cx) {
            Some(t) if matches!(self.mode, ComposerMode::Reply) && !answering_form => self
                .board
                .read(cx)
                .node(&t)
                .and_then(|n| n.permission.as_ref())
                .and_then(|p| p.option_for_reply(&text))
                .map(|a| (t, a)),
            _ => None,
        };
        if let Some((target, approval)) = approval {
            window.dispatch_action(
                Box::new(crate::commands::ResolvePermission(target, approval.option)),
                cx,
            );
            if !approval.message {
                self.input.update(cx, |input, cx| input.clear(cx));
                self.refresh_suggestions(cx);
                return;
            }
        }
        let action: Box<dyn Action> = match self.mode.clone() {
            ComposerMode::Reply => match self.target(cx) {
                // A branch waiting on a question takes typed text as its answer.
                Some(target) if self.has_question(&target, cx) => {
                    Box::new(AnswerWithText(target, text))
                }
                // Subagents only take instructions from their agent.
                Some(target) if self.board.read(cx).is_subagent(&target) => return,
                Some(target) if steer && self.steerable(&target, cx) => {
                    Box::new(crate::commands::SteerMessage(target, text, attachments))
                }
                Some(target) => Box::new(SendMessage(target, text, attachments)),
                // An empty board: what's typed starts the first agent.
                None if self.board.read(cx).sessions.is_empty() => {
                    Box::new(StartSession(Default::default(), text, attachments))
                }
                None => return,
            },
            ComposerMode::Fork => match self.target(cx) {
                Some(target) if self.board.read(cx).is_subagent(&target) => return,
                Some(target) => Box::new(ForkWithPrompt(target, text, attachments)),
                None if self.board.read(cx).sessions.is_empty() => {
                    Box::new(StartSession(Default::default(), text, attachments))
                }
                None => return,
            },
            ComposerMode::NewSession(placement) => {
                Box::new(StartSession(placement, text, attachments))
            }
            ComposerMode::BranchAt(target, entry) => {
                Box::new(BranchAt(target, entry, text, attachments))
            }
            ComposerMode::LoopText(id, field) => {
                Box::new(crate::commands::UpdateLoop(id, field.change(text)))
            }
            ComposerMode::NewWorktree => Box::new(crate::commands::CreateWorktree(text)),
            ComposerMode::Labels(subject) => Box::new(crate::commands::AddLabels(subject, text)),
            ComposerMode::Note(subject) => Box::new(crate::commands::SetNote(subject, text)),
            ComposerMode::Rename(subject) => {
                Box::new(crate::commands::RenameSubject(subject, text))
            }
            ComposerMode::SaveLoop(id, source) => {
                Box::new(crate::commands::SaveLoop(id, source, text))
            }
            ComposerMode::Aside(target) => Box::new(crate::commands::AskAside(target, text)),
            ComposerMode::LoopNote(id, every) => {
                Box::new(crate::commands::AddLoopNote(id, text, every))
            }
        };
        if !rejected {
            self.input.update(cx, |input, cx| input.clear(cx));
        }
        if matches!(
            self.mode,
            ComposerMode::Reply
                | ComposerMode::Fork
                | ComposerMode::NewSession(_)
                | ComposerMode::BranchAt(..)
        ) && !answering_form
        {
            self.attachments.clear();
        }
        // After starting or forking, the natural next step is replying; on
        // an open plan, the same field again (showing what was just set:
        // the change applies after this returns).
        let on_plan = self.on_plan();
        let edited = self.mode.clone();
        let kept = self.input.read(cx).text().to_string();
        self.mode = ComposerMode::Reply;
        let next = self.then.take();
        window.dispatch_action(action, cx);
        if let Some(next) = next {
            self.set_mode(next, window, cx);
        } else if on_plan {
            self.mode = edited;
            self.input.update(cx, |input, cx| input.set_text(kept, cx));
        } else if self.following.is_none() && self.parked.is_some() {
            self.unpark(cx);
        }
        self.refresh_suggestions(cx);
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let board = self.board.read(cx);
        let target = self.target(cx);
        let focused = self.input.focus_handle(cx).contains_focused(window, cx);
        let terminal_selected = self.selected_terminal(cx).is_some();

        // What the composer is aimed at.
        let (aim, ready) = match (self.mode.clone(), &target) {
            (ComposerMode::BranchAt(t, entry), _) => {
                let excerpt: String = board
                    .node(&t)
                    .and_then(|n| n.entries.get(entry))
                    .map(|e| {
                        e.text
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(48)
                            .collect()
                    })
                    .unwrap_or_default();
                (
                    format!("{} · branch before “{excerpt}”", target_label(board, &t)),
                    true,
                )
            }
            (ComposerMode::Labels(subject), _) => {
                let known = board.all_labels();
                let mut aim = format!(
                    "Labels for {} (comma-separated)",
                    subject_name(board, subject)
                );
                if !known.is_empty() {
                    aim.push_str(&format!(
                        " · used: {}",
                        known.iter().take(6).cloned().collect::<Vec<_>>().join(", ")
                    ));
                }
                (aim, true)
            }
            (ComposerMode::SaveLoop(id, source), _) => (
                format!(
                    "Save {}'s loop {} · its steps and settings, not its goal",
                    board.swarm(id).map_or("the swarm", |s| s.name.as_str()),
                    match source {
                        crate::loop_library::Source::Repo => "to this repo (.overhead/loops/)",
                        _ => "to your saved loops",
                    }
                ),
                true,
            ),
            (ComposerMode::Rename(subject), _) => (
                format!(
                    "Rename {} · names you give aren't changed by the metadata model",
                    subject_name(board, subject)
                ),
                true,
            ),
            (ComposerMode::LoopNote(id, every), _) => (
                format!(
                    "Note for {}'s agents · {} · nothing restarts",
                    board.swarm(id).map_or("the loop", |s| s.name.as_str()),
                    if every {
                        "its agents and judges read it every round"
                    } else {
                        "its agents and judges read it next round"
                    }
                ),
                true,
            ),
            (ComposerMode::Aside(target), _) => (
                format!(
                    "Aside · {} · a copy answers; the branch keeps going",
                    crate::commands::target_label(board, &target)
                ),
                true,
            ),
            (ComposerMode::Note(subject), _) => (
                format!(
                    "Note on {} · ⇧↵ new line, ↵ save, empty removes it",
                    subject_name(board, subject)
                ),
                true,
            ),
            (ComposerMode::NewWorktree, _) => (
                "New worktree: name its branch (overhead/<name>, in .claude/worktrees/)".into(),
                true,
            ),
            (ComposerMode::LoopText(id, field), _) => {
                let name = board.swarm(id).map_or("swarm", |s| s.name.as_str());
                let aim = match field {
                    crate::loops::TextField::Goal => format!("Goal for {name}"),
                    crate::loops::TextField::Prompt => format!(
                        "Loop prompt for {name} · use $goal $round $limit $feedback $marker"
                    ),
                    crate::loops::TextField::Marker => {
                        format!("{name}: the loop is done when a reply contains…")
                    }
                    crate::loops::TextField::StepTitle(_) => format!("{name}: step title"),
                    crate::loops::TextField::StepLanes(_) => {
                        format!("{name}: branch names, comma-separated (at least two)")
                    }
                    crate::loops::TextField::StepPrompt(step) => {
                        // Earlier steps' results: $name.reply and friends.
                        let names: Vec<String> = board
                            .swarm(id)
                            .map(|s| s.plan.result_variables(step))
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|(_, vars, _)| {
                                vars.first()?
                                    .split('.')
                                    .next()
                                    .map(|n| format!("${}.…", n.trim_start_matches('{')))
                            })
                            .collect();
                        let results = if names.is_empty() {
                            String::new()
                        } else {
                            format!(" · results: {}", names.join(" "))
                        };
                        format!(
                            "{name}: step prompt · use $goal $round $feedback $candidates $winner{results}"
                        )
                    }
                    crate::loops::TextField::StepCommand(_) => {
                        format!("{name}: check command (exit 0 passes)")
                    }
                    crate::loops::TextField::StepCodes(_) => format!(
                        "{name}: exit codes that mean their own outcome, e.g. 2 = flaky, 3 = needs setup (0 passes; others fail)"
                    ),
                    crate::loops::TextField::StepOptions(_) => format!(
                        "{name}: judge outcomes besides pass and fail, comma-separated (e.g. needs tests, wrong approach)"
                    ),
                    crate::loops::TextField::Check => {
                        format!("{name}: check command (exit 0 passes; empty for none)")
                    }
                    crate::loops::TextField::JudgePrompt => {
                        format!("Judge prompt for {name} · use $goal $round $candidates $winner")
                    }
                };
                (aim, true)
            }
            (ComposerMode::NewSession(p), _) => {
                let label = placements(board)
                    .into_iter()
                    .find(|(_, q)| *q == p)
                    .map(|(l, _)| l);
                match label {
                    Some(label) => (format!("New agent in {label} ▾"), true),
                    None => ("New agent".to_string(), true),
                }
            }
            // Forking reads differently from replying: the text starts a
            // new branch, it doesn't go to this one.
            (ComposerMode::Fork, Some(t)) => (
                format!("Fork · a new branch beside {}", target_label(board, t)),
                true,
            ),
            (_, Some(t)) => {
                let status = board.node(t).map(|n| n.status_label()).unwrap_or("");
                (format!("{} · {status}", target_label(board, t)), true)
            }
            (_, None) if self.selected_terminal(cx).is_some() => {
                let mut hint = "Terminal: click it".to_string();
                if let Some(k) = keys(cx, &commands::ComposeReply) {
                    hint.push_str(&format!(" or {k}"));
                }
                hint.push_str(" to type");
                if let Some(k) = keys(cx, &commands::BlurTerminal) {
                    hint.push_str(&format!(" · {k} back to the canvas"));
                }
                if let Some(k) = keys(cx, &commands::TerminalPaste) {
                    hint.push_str(&format!(" · {k} pastes"));
                }
                (hint, false)
            }
            // An empty board has no branch to click: say what starts one.
            // An empty board: typing here starts the first agent.
            (_, None) if board.sessions.is_empty() => {
                ("Nothing here yet: ↵ starts an agent".to_string(), true)
            }
            (_, None) => (
                match keys(cx, &commands::ComposeNewSession) {
                    Some(k) => format!(
                        "Nothing selected: click a branch to reply to it, or start a new session ({k})"
                    ),
                    None => {
                        "Nothing selected: click a branch to reply to it, or start a new session"
                            .to_string()
                    }
                },
                false,
            ),
        };
        let answering = self.target(cx).is_some_and(|t| self.has_question(&t, cx));
        let subagent = self
            .target(cx)
            .is_some_and(|t| self.board.read(cx).is_subagent(&t));
        let approving = self.target(cx).is_some_and(|t| {
            self.board
                .read(cx)
                .node(&t)
                .is_some_and(|n| n.permission.is_some() && n.question.is_none())
        });
        let approve_keys = match (
            keys(cx, &commands::AllowSelected),
            keys(cx, &commands::RejectSelected),
        ) {
            (Some(a), Some(r)) => format!(" ({a} / {r})"),
            (Some(k), None) | (None, Some(k)) => format!(" ({k})"),
            (None, None) => String::new(),
        };
        let stop_keys = keys(cx, &commands::InterruptSelected)
            .map(|k| format!(" Stop it with {k}."))
            .unwrap_or_default();
        let approving_text =
            format!("Waiting for your approval: type yes or no{approve_keys}, or add why…");
        let subagent_text =
            format!("A subagent is run by its agent: reply on the parent branch.{stop_keys}");
        let placeholder: &str = match self.mode {
            // Nothing to send to yet: an empty box read as broken. On an
            // empty board what's typed starts the first agent.
            ComposerMode::Reply | ComposerMode::Fork
                if self.target(cx).is_none() && self.selected_terminal(cx).is_none() =>
            {
                if self.board.read(cx).sessions.is_empty() {
                    "What should the first agent work on?"
                } else {
                    "Pick a branch on the canvas to reply to it"
                }
            }
            ComposerMode::Reply if ready && answering => "Answer the question…",
            ComposerMode::Reply if ready && approving => &approving_text,
            ComposerMode::Reply | ComposerMode::Fork if ready && subagent => &subagent_text,
            ComposerMode::Reply if ready => "Reply…",
            ComposerMode::Fork if ready => "Describe the alternative to explore…",
            ComposerMode::NewSession(_) => "What should the new agent work on?",
            ComposerMode::NewWorktree => "feature-name",
            ComposerMode::Labels(_) => "blocked, needs review",
            ComposerMode::Rename(_) => "A short name",
            ComposerMode::SaveLoop(..) => "A name for the loop",
            ComposerMode::Note(_) => "What you want to remember about this work…",
            ComposerMode::Aside(_) => "What do you want to know?",
            ComposerMode::LoopNote(..) => "Stop touching the tests; the API is frozen…",
            ComposerMode::BranchAt(..) => "What should happen instead, from this point?",
            ComposerMode::LoopText(_, crate::loops::TextField::Goal) => {
                "What should this swarm achieve?"
            }
            ComposerMode::LoopText(_, crate::loops::TextField::Prompt) => {
                "The prompt each round sends…"
            }
            ComposerMode::LoopText(_, crate::loops::TextField::Marker) => "<promise>DONE</promise>",
            ComposerMode::LoopText(_, crate::loops::TextField::Check)
            | ComposerMode::LoopText(_, crate::loops::TextField::StepCommand(_)) => "cargo test",
            ComposerMode::LoopText(_, crate::loops::TextField::StepTitle(_)) => "Step title",
            ComposerMode::LoopText(_, crate::loops::TextField::StepPrompt(_)) => {
                "What this step asks…"
            }
            ComposerMode::LoopText(_, crate::loops::TextField::JudgePrompt) => {
                "What the judge is asked each round…"
            }
            _ => "",
        };
        // Answering a form: name the field the text goes into.
        let placeholder: gpui::SharedString = match self.target(cx) {
            Some(t) if answering && placeholder == "Answer the question…" => self
                .board
                .read(cx)
                .node(&t)
                .and_then(|n| n.question.as_ref())
                .and_then(|q| q.typing_field())
                .map(|f| format!("Answer “{}”…", crate::model::QuestionForm::label_of(f)).into())
                .unwrap_or_else(|| placeholder.to_string().into()),
            _ => placeholder.to_string().into(),
        };
        self.input
            .update(cx, |input, cx| input.set_placeholder(placeholder, cx));

        let next_placement = {
            let all = placements(self.board.read(cx));
            let current = match self.mode {
                ComposerMode::NewSession(p) => all.iter().position(|(_, q)| *q == p),
                _ => None,
            };
            all.get(current.map_or(0, |i| (i + 1) % all.len()))
                .map(|(_, p)| *p)
                .unwrap_or_default()
        };

        // Reply and Fork need a branch: with none selected they look off.
        let has_target = self.target(cx).is_some();
        let mode_chip = |id: &'static str,
                         label: &'static str,
                         tip: &'static str,
                         active: bool,
                         action: Box<dyn Action>| {
            let needs_target = id != "mode-new";
            let active = active && (has_target || !needs_target);
            div()
                .when(needs_target && !has_target, |d| d.opacity(0.45))
                .id(id)
                .tooltip(crate::tooltip::tip_with_keys(tip, action.boxed_clone()))
                .px_2()
                .py(px(2.))
                .rounded_md()
                .cursor_pointer()
                .text_color(if active { theme.text } else { theme.text_faint })
                .when(active, |d| d.bg(theme.surface_raised))
                .hover(|d| d.text_color(theme.text))
                .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
                .child(label)
        };

        // On an open plan the bar edits it: Plan stands in for Reply and
        // Fork (which would talk to an agent from inside the plan).
        let on_plan = self.on_plan();
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .when(on_plan, |d| {
                d.child(
                    div()
                        .px_2()
                        .rounded_sm()
                        .bg(theme.surface_raised)
                        .text_color(theme.text)
                        .child("Plan"),
                )
            })
            .when(!on_plan, |d| {
                d.child(mode_chip(
                    "mode-reply",
                    "Reply",
                    "Reply on the selected branch",
                    self.mode == ComposerMode::Reply,
                    Box::new(ComposeReply),
                ))
                .child(mode_chip(
                    "mode-fork",
                    "Fork",
                    "Start a new branch from the selected one with this message",
                    self.mode == ComposerMode::Fork,
                    Box::new(ComposeFork),
                ))
            })
            .child(mode_chip(
                "mode-new",
                "New session",
                "Start a new agent session",
                matches!(self.mode, ComposerMode::NewSession(_)),
                Box::new(ComposeNewSession),
            ))
            .child(div().w(px(1.)).h(px(14.)).bg(theme.border))
            .child(
                div()
                    .id("composer-target")
                    .flex_1()
                    .truncate()
                    .text_color(if ready {
                        theme.text_muted
                    } else {
                        theme.text_faint
                    })
                    .when(matches!(self.mode, ComposerMode::NewSession(_)), |d| {
                        // Click to cycle where the new session goes: drawn
                        // as the control it is (as plain text, nothing said
                        // it could change).
                        d.cursor_pointer()
                            .tooltip(crate::tooltip::tip(
                                "Click to change where the new session goes",
                            ))
                            .hover(|d| d.text_color(theme.text))
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(
                                    Box::new(ComposeNewSessionIn(next_placement)),
                                    cx,
                                )
                            })
                    })
                    .child(if matches!(self.mode, ComposerMode::NewSession(_)) {
                        div()
                            .flex()
                            .child(
                                div()
                                    .flex_none()
                                    .px_2()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(theme.border)
                                    .child(aim),
                            )
                            .into_any_element()
                    } else {
                        aim.into_any_element()
                    }),
            )
            .child(div().text_color(theme.text_faint).child({
                // The reply shortcut lands on the plan while one is open
                // (set_mode turns replying into editing) and goes into a
                // selected terminal.
                let reply = keys(cx, &commands::ComposeReply);
                let steerable = self.target(cx).is_some_and(|t| self.steerable(&t, cx));
                match (focused, on_plan, reply) {
                    (true, true, _) => "↵ apply · ⇧↵ newline · esc canvas".to_string(),
                    // Mid-turn: ↵ waits for the agent's next step.
                    (true, false, _) if steerable => format!(
                        "↵ queue · {} steer now · ⇧↵ newline · esc canvas",
                        crate::keymap::display(&crate::keymap::text_key("cmd-enter"))
                    ),
                    (true, false, _) => "↵ send · ⇧↵ newline · esc canvas".to_string(),
                    (false, _, None) => String::new(),
                    // A plan open: the keyboard way round it, which nothing
                    // else in planning mode says.
                    (false, true, Some(k)) => match keys(cx, &commands::ToggleCommandPalette) {
                        Some(p) => format!("← → steps · {p} to wire · {k} to edit"),
                        None => format!("← → steps · {k} to edit"),
                    },
                    (false, false, Some(k)) if terminal_selected => format!("{k} to type"),
                    // Nothing to reply to: an empty board's typing starts an
                    // agent; otherwise the line to the left says what to do.
                    (false, false, Some(k)) if self.target(cx).is_none() => {
                        if self.board.read(cx).sessions.is_empty() {
                            format!("{k} to type")
                        } else {
                            String::new()
                        }
                    }
                    (false, false, Some(k)) => format!("{k} to reply"),
                }
            }));

        div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(if focused {
                theme.accent.opacity(0.5)
            } else {
                theme.border
            })
            .bg(theme.surface)
            .font_family(UI_FONT)
            // Drop images or files on the composer to attach them.
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.attach_paths(paths, cx)))
            .child(header)
            .when(!self.suggestions.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .text_xs()
                        .children(self.suggestions.iter().enumerate().map(|(i, s)| {
                            let (main, detail) = match s {
                                Suggestion::Command(c) => (
                                    format!("/{}", c.name),
                                    match &c.hint {
                                        Some(h) => format!("{} · {h}", c.description),
                                        None => c.description.clone(),
                                    },
                                ),
                                Suggestion::File(f) => (format!("@{f}"), String::new()),
                            };
                            div()
                                .id(("suggestion", i))
                                .flex()
                                .gap_3()
                                .px_3()
                                .py(px(3.))
                                .cursor_pointer()
                                .when(i == self.suggested, |d| d.bg(theme.surface_raised))
                                .hover(|d| d.bg(theme.surface_raised))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.suggested = i;
                                    this.take_suggestion(false, window, cx);
                                    this.input.focus_handle(cx).focus(window);
                                }))
                                .child(div().flex_none().text_color(theme.text).child(main))
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_color(theme.text_faint)
                                        .child(detail),
                                )
                        }))
                        .child(div().px_3().pt_1().text_color(theme.text_faint).child(
                            "↑↓ choose · tab insert · ↵ insert (or run a typed-out command)",
                        )),
                )
            })
            .when(!self.attachments.is_empty(), |d| {
                d.child(div().flex().flex_wrap().gap_2().text_xs().children(
                    self.attachments.iter().enumerate().map(|(i, a)| {
                        let icon = match a {
                            Attachment::Image { .. } => "🖼",
                            Attachment::File { .. } => "📎",
                        };
                        div()
                            .id(("attachment", i))
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py(px(2.))
                            .rounded_md()
                            .bg(theme.surface_raised)
                            .text_color(theme.text_muted)
                            .child(format!("{icon} {}", a.label()))
                            .child(
                                div()
                                    .id(("remove-attachment", i))
                                    .cursor_pointer()
                                    .text_color(theme.text_faint)
                                    .hover(|d| d.text_color(theme.text))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if i < this.attachments.len() {
                                            this.attachments.remove(i);
                                        }
                                        cx.notify();
                                    }))
                                    .child("✕"),
                            )
                    }),
                ))
            })
            .child(
                div()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(theme.text)
                    .when(!ready, |d| d.opacity(0.6))
                    .child(self.input.clone()),
            )
    }
}

/// What a session, branch or swarm is called now (to start a rename from).
fn current_name(board: &Board, subject: crate::model::Subject) -> String {
    match subject {
        crate::model::Subject::Session(id) => board.session(id).map(|s| s.title.clone()),
        crate::model::Subject::Swarm(id) => board.swarm(id).map(|s| s.name.clone()),
        crate::model::Subject::Branch(session, node) => board
            .node(&crate::model::Target { session, node })
            .map(|n| n.label.clone()),
    }
    .unwrap_or_default()
}

/// A session's title or a swarm's name, for the composer's prompt.
fn subject_name(board: &Board, subject: crate::model::Subject) -> String {
    match subject {
        crate::model::Subject::Session(id) => board
            .session(id)
            .map_or("the session".into(), |s| format!("\"{}\"", s.title)),
        crate::model::Subject::Swarm(id) => board
            .swarm(id)
            .map_or("the swarm".into(), |s| format!("swarm {}", s.name)),
        crate::model::Subject::Branch(session, node) => board
            .node(&crate::model::Target { session, node })
            .map_or("the branch".into(), |n| format!("branch \"{}\"", n.label)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SlashCommand;

    fn cmd(name: &str) -> SlashCommand {
        SlashCommand {
            name: name.into(),
            description: String::new(),
            hint: None,
        }
    }

    #[test]
    fn slash_and_mention_queries() {
        assert_eq!(slash_query("/comp"), Some("comp"));
        assert_eq!(slash_query("/"), Some(""));
        assert_eq!(slash_query("/compact now"), None);
        assert_eq!(slash_query("say /x"), None);
        assert_eq!(mention_query("look at @src/ma"), Some("src/ma"));
        assert_eq!(mention_query("@"), Some(""));
        assert_eq!(mention_query("look at @src/main.rs "), None);
        assert_eq!(mention_query("email me@"), None);
    }

    #[test]
    fn commands_match_by_prefix_first() {
        let cmds = [
            cmd("review"),
            cmd("compact"),
            cmd("context"),
            cmd("pr-comments"),
        ];
        let names = |q| -> Vec<String> {
            match_commands(&cmds, q)
                .into_iter()
                .map(|s| match s {
                    Suggestion::Command(c) => c.name,
                    Suggestion::File(f) => f,
                })
                .collect()
        };
        assert_eq!(names("co"), ["compact", "context", "pr-comments"]);
        assert_eq!(names("REV"), ["review"]);
        assert_eq!(names("").len(), 4);
    }

    #[test]
    fn files_match_by_name_then_path() {
        let files: Vec<String> = [
            "src/main.rs",
            "docs/maintainers.md",
            "src/model/main_view.rs",
            "README.md",
        ]
        .map(String::from)
        .into();
        assert_eq!(
            match_files(&files, "main"),
            [
                Suggestion::File("src/main.rs".into()),
                Suggestion::File("docs/maintainers.md".into()),
                Suggestion::File("src/model/main_view.rs".into()),
            ]
        );
        assert_eq!(
            match_files(&files, "model/"),
            [Suggestion::File("src/model/main_view.rs".into())]
        );
    }

    #[test]
    fn accepting_replaces_the_word_being_typed() {
        assert_eq!(
            accept("/comp", &Suggestion::Command(cmd("compact"))),
            "/compact "
        );
        assert_eq!(
            accept("look at @ma", &Suggestion::File("src/main.rs".into())),
            "look at @src/main.rs "
        );
        assert_eq!(
            accept("@ma", &Suggestion::File("src/main.rs".into())),
            "@src/main.rs "
        );
    }
}
