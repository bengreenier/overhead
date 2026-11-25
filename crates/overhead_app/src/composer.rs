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
use crate::commands::{
    AnswerWithText, BranchAt, ComposeFork, ComposeNewSession, ComposeNewSessionIn, ComposeReply,
    ForkWithPrompt, SendMessage, StartSession, placements, target_label,
};
use crate::input::{InputEvent, TextInput};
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
}

pub enum ComposerEvent {
    /// Escape: hand focus back to the canvas.
    Blur,
}

pub struct Composer {
    input: Entity<TextInput>,
    mode: ComposerMode,
    board: Entity<Board>,
    canvas: Entity<CanvasView>,
    /// Images and files to send with the next prompt (chips above the input).
    attachments: Vec<Attachment>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Focusable for Composer {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Composer {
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
        let subscriptions =
            vec![
                cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::Submit => this.submit(window, cx),
                        InputEvent::Cancel => cx.emit(ComposerEvent::Blur),
                        InputEvent::PastedImage(image) => {
                            this.attach_image(image, cx);
                        }
                        InputEvent::Changed | InputEvent::BackspaceAtStart => {}
                    }
                }),
                // Re-render when the target (selection) or its label changes.
                cx.observe(&canvas, |_, _, cx| cx.notify()),
                cx.observe(&board, |_, _, cx| cx.notify()),
            ];
        Self {
            input,
            mode: ComposerMode::Reply,
            board,
            canvas,
            attachments: Vec::new(),
            _subscriptions: subscriptions,
        }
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

    pub fn set_mode(&mut self, mode: ComposerMode, window: &mut Window, cx: &mut Context<Self>) {
        // Editing a loop starts from what's there now.
        let prefill = match &mode {
            ComposerMode::LoopText(id, field) => {
                self.board.read(cx).swarm(*id).map(|s| field.value(s))
            }
            _ => None,
        };
        if let Some(text) = prefill {
            self.input.update(cx, |input, cx| input.set_text(text, cx));
        }
        self.mode = mode;
        self.input.focus_handle(cx).focus(window);
        cx.notify();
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
        let action: Box<dyn Action> = match self.mode.clone() {
            ComposerMode::Reply => match self.target(cx) {
                // A branch waiting on a question takes typed text as its answer.
                Some(target) if self.has_question(&target, cx) => {
                    Box::new(AnswerWithText(target, text))
                }
                // Subagents only take instructions from their agent.
                Some(target) if self.board.read(cx).is_subagent(&target) => return,
                Some(target) => Box::new(SendMessage(target, text, attachments)),
                None => return,
            },
            ComposerMode::Fork => match self.target(cx) {
                Some(target) if self.board.read(cx).is_subagent(&target) => return,
                Some(target) => Box::new(ForkWithPrompt(target, text, attachments)),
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
        // After starting or forking, the natural next step is replying.
        self.mode = ComposerMode::Reply;
        window.dispatch_action(action, cx);
        cx.notify();
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let board = self.board.read(cx);
        let target = self.target(cx);
        let focused = self.input.focus_handle(cx).contains_focused(window, cx);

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
            (ComposerMode::NewWorktree, _) => (
                "New worktree: name its branch (overhead/<name>, in .claude/worktrees/)".into(),
                true,
            ),
            (ComposerMode::LoopText(id, field), _) => {
                let name = board.swarm(id).map_or("swarm", |s| s.name.as_str());
                let aim = match field {
                    crate::loops::TextField::Goal => format!("Goal for {name}"),
                    crate::loops::TextField::Prompt => format!(
                        "Loop prompt for {name} · {{{{goal}}}} {{{{iteration}}}} {{{{max_iterations}}}} {{{{previous}}}} {{{{marker}}}}"
                    ),
                    crate::loops::TextField::Marker => {
                        format!("{name}: the loop is done when a reply contains…")
                    }
                    crate::loops::TextField::StepTitle(_) => format!("{name}: step title"),
                    crate::loops::TextField::StepPrompt(_) => format!(
                        "{name}: step prompt · {{{{goal}}}} {{{{iteration}}}} {{{{previous}}}} {{{{candidates}}}} {{{{winner}}}}"
                    ),
                    crate::loops::TextField::StepCommand(_) => {
                        format!("{name}: check command (exit 0 passes)")
                    }
                    crate::loops::TextField::Check => {
                        format!("{name}: check command (exit 0 passes; empty for none)")
                    }
                    crate::loops::TextField::JudgePrompt => format!(
                        "Judge prompt for {name} · {{{{goal}}}} {{{{iteration}}}} {{{{candidates}}}} {{{{winner}}}}"
                    ),
                };
                (aim, true)
            }
            (ComposerMode::NewSession(p), _) => {
                let label = placements(board)
                    .into_iter()
                    .find(|(_, q)| *q == p)
                    .map_or_else(|| "No swarm".to_string(), |(l, _)| l);
                (format!("New agent in {label}"), true)
            }
            (_, Some(t)) => {
                let status = board.node(t).map(|n| n.status_label()).unwrap_or("");
                (format!("{} · {status}", target_label(board, t)), true)
            }
            (_, None) if self.selected_terminal(cx).is_some() => (
                "Terminal: click it or ⌘L to type · ⌘E back to the canvas · ⌘V pastes".into(),
                false,
            ),
            (_, None) => (
                "Select a branch on the canvas, or start a new session".into(),
                false,
            ),
        };
        let answering = self.target(cx).is_some_and(|t| self.has_question(&t, cx));
        let subagent = self
            .target(cx)
            .is_some_and(|t| self.board.read(cx).is_subagent(&t));
        let placeholder = match self.mode {
            ComposerMode::Reply if ready && answering => "Answer the question…",
            ComposerMode::Reply | ComposerMode::Fork if ready && subagent => {
                "A subagent is run by its agent: reply on the parent branch. Stop it with ⌘."
            }
            ComposerMode::Reply if ready => "Reply…",
            ComposerMode::Fork if ready => "Describe the alternative to explore…",
            ComposerMode::NewSession(_) => "What should the new agent work on?",
            ComposerMode::NewWorktree => "feature-name",
            ComposerMode::BranchAt(..) => "What should happen instead, from this point?",
            ComposerMode::LoopText(_, crate::loops::TextField::Goal) => {
                "What should this swarm achieve?"
            }
            ComposerMode::LoopText(_, crate::loops::TextField::Prompt) => {
                "The prompt each iteration sends…"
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
                .unwrap_or(placeholder.into()),
            _ => placeholder.into(),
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

        let mode_chip =
            |id: &'static str, label: &'static str, active: bool, action: Box<dyn Action>| {
                div()
                    .id(id)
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

        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .child(mode_chip(
                "mode-reply",
                "Reply",
                self.mode == ComposerMode::Reply,
                Box::new(ComposeReply),
            ))
            .child(mode_chip(
                "mode-fork",
                "Fork",
                self.mode == ComposerMode::Fork,
                Box::new(ComposeFork),
            ))
            .child(mode_chip(
                "mode-new",
                "New session",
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
                        // Click to cycle where the new session goes.
                        d.cursor_pointer()
                            .hover(|d| d.text_color(theme.text))
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(
                                    Box::new(ComposeNewSessionIn(next_placement)),
                                    cx,
                                )
                            })
                    })
                    .child(aim),
            )
            .child(div().text_color(theme.text_faint).child(if focused {
                "↵ send · ⇧↵ newline · esc canvas"
            } else {
                "⌘L to reply"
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
