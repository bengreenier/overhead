//! Help: the product's words and every shortcut, on one sheet (⌘/, the
//! palette's "Help: shortcuts and terms", the Help menu).
//!
//! The terms are the ones the canvas uses without explaining them; the
//! shortcuts come from the live keymap, so a changed shortcut shows here
//! too.

use gpui::{
    App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, IntoElement, MouseButton,
    ParentElement, Render, Styled, Window, actions, div, prelude::*, px,
};

use crate::theme::Theme;

actions!(help, [CloseHelp]);

/// The words the canvas uses, in the order you meet them.
pub const TERMS: &[(&str, &str)] = &[
    (
        "Session",
        "One agent conversation (or one terminal) on the canvas. Drag its header to move it; pin it to keep it first.",
    ),
    (
        "Agent",
        "The program a session talks to: the Claude adapter, any ACP agent, or a local model (Settings → Agents).",
    ),
    (
        "Branch",
        "A line of a conversation. Fork a reply to try something else beside it, then choose the one to keep.",
    ),
    (
        "Needs input",
        "An agent is waiting on you: an approval, a question, or the end of its turn.",
    ),
    (
        "Swarm",
        "Sessions working toward one goal, grouped together, with a loop that can run them.",
    ),
    (
        "Worktree",
        "A separate checkout of your repository (git worktree), so agents can change code side by side without colliding.",
    ),
    (
        "Loop",
        "A swarm's plan: steps that repeat until a check passes, a judge approves, or a limit stops them.",
    ),
    (
        "Round",
        "One pass through a loop's steps. Limits count rounds, dollars and minutes.",
    ),
    (
        "Trail",
        "How long a branch has worked: its line lights a fifth at once, all of it after five minutes.",
    ),
    (
        "Queued",
        "A message you sent while the agent worked. It goes in when the agent reaches its next step; stopping the turn drops it.",
    ),
    (
        "Steered",
        "A message put into the running turn at once (⌘↩ in the composer), where the agent read it mid-work.",
    ),
    (
        "Aside",
        "A side question a no-tools copy of the agent answers while the branch works. Keep the exchange as a branch, or dismiss it.",
    ),
    (
        "Loop note",
        "A note a loop's agents and judges read, next round or every round, set before or during a run. Nothing restarts.",
    ),
    (
        "$goal · $round · $limit",
        "In a prompt: the goal, this round's number, the most rounds. $step.reply is an earlier step's reply.",
    ),
];

pub struct HelpOverlay {
    focus_handle: FocusHandle,
    /// The sheet's scroll, to fade its bottom edge while there's more
    /// below (as Settings does).
    scroll: gpui::ScrollHandle,
    more_below: bool,
}

impl EventEmitter<DismissEvent> for HelpOverlay {}

impl Focusable for HelpOverlay {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl HelpOverlay {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            more_below: false,
        }
    }

    fn scrolls_further(&self) -> bool {
        let max = f32::from(self.scroll.max_offset().height);
        let at = -f32::from(self.scroll.offset().y);
        max > 1. && at < max - 1.
    }
}

impl Render for HelpOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        // Re-checked after layout; notifies only when it changes.
        let more_below = self.more_below;
        cx.on_next_frame(window, |this, _, cx| {
            let now = this.scrolls_further();
            if now != this.more_below {
                this.more_below = now;
                cx.notify();
            }
        });
        let overrides = cx.global::<crate::settings::Settings>().keybindings.clone();
        let section = |title: &'static str| {
            div()
                .pb_1()
                .text_sm()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text)
                .child(title)
        };
        let terms = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(section("Terms"))
            .children(TERMS.iter().map(|(term, meaning)| {
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_sm()
                            .text_color(theme.text)
                            .child(*term)
                            // The mark it has on the canvas.
                            .when(*term == "Worktree", |d| {
                                d.child(
                                    gpui::svg()
                                        .path(crate::assets::GIT_ICON)
                                        .size(px(12.))
                                        .text_color(theme.text_muted),
                                )
                            }),
                    )
                    .child(div().text_xs().text_color(theme.text_muted).child(*meaning))
            }));
        let row = |label: String, keys: String| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .text_xs()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.text_muted)
                        .child(label),
                )
                .child(
                    div()
                        .flex_none()
                        .px_2()
                        .rounded_sm()
                        .bg(theme.surface_raised)
                        .text_color(if keys.is_empty() {
                            theme.text_faint
                        } else {
                            theme.text
                        })
                        .child(if keys.is_empty() { "None".into() } else { keys }),
                )
        };
        let shortcuts = div()
            .w(px(300.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(section("Shortcuts"))
            .children(crate::keymap::shortcuts().into_iter().map(|s| {
                let keys = crate::keymap::effective(&s, &overrides)
                    .iter()
                    .map(|k| crate::keymap::display(k))
                    .collect::<Vec<_>>()
                    .join("  ");
                let label = match s.context {
                    Some("Terminal") => format!("{} (in a terminal)", s.label),
                    _ => s.label.to_string(),
                };
                row(label, keys)
            }))
            .child(row(
                "Move between branches (plan steps, in a plan)".into(),
                "← ↑ → ↓".into(),
            ))
            .child(row(
                "Steer the running turn (typing a reply)".into(),
                crate::keymap::display(&crate::keymap::text_key("cmd-enter")),
            ))
            .child(row(
                "Close the review or the newest aside".into(),
                "⎋".into(),
            ))
            .child(row(
                "Zoom at the pointer / pan".into(),
                "scroll / drag".into(),
            ))
            .child(
                div()
                    .id("help-change-keys")
                    .pt_2()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .cursor_pointer()
                    .hover(|d| d.text_color(theme.text))
                    .on_click(cx.listener(|_, _, window, cx| {
                        cx.emit(DismissEvent);
                        window.dispatch_action(Box::new(crate::commands::ToggleSettings), cx);
                    }))
                    .child("Change shortcuts in Settings → Keybindings"),
            );
        let panel = div()
            .id("help-panel")
            .w(px(760.))
            // A real height (not just a cap), so the sheet scrolls inside
            // instead of being cut off: as tall as the window allows.
            .h(px(
                (f32::from(window.viewport_size().height) - 80.).clamp(320., 720.)
            ))
            .flex()
            .flex_col()
            .rounded_lg()
            .overflow_hidden()
            .border_1()
            .border_color(theme.border_strong)
            .bg(theme.background)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .px_6()
                    .pt_4()
                    .pb_2()
                    .child(
                        div()
                            .flex_1()
                            .text_lg()
                            .text_color(theme.text)
                            .child("Shortcuts and terms"),
                    )
                    .child(
                        div()
                            .id("help-close")
                            .px_2()
                            .rounded_md()
                            .cursor_pointer()
                            .text_color(theme.text_muted)
                            .hover(|d| d.bg(theme.surface_raised))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
                            .child("esc ✕"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("help-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
                            .px_6()
                            .pb_6()
                            .flex()
                            // Columns keep their own height (stretched to
                            // the box, they'd never overflow it to scroll).
                            .items_start()
                            .gap_8()
                            .child(terms)
                            .child(shortcuts),
                    )
                    // More below: the sheet fades out at the bottom.
                    .when(more_below, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(40.))
                                .bg(gpui::linear_gradient(
                                    180.,
                                    gpui::linear_color_stop(theme.background.opacity(0.), 0.),
                                    gpui::linear_color_stop(theme.background, 1.),
                                )),
                        )
                    }),
            );
        div()
            .id("help-overlay")
            .key_context("HelpOverlay")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &CloseHelp, _, cx| cx.emit(DismissEvent)))
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.backdrop)
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(DismissEvent)),
            )
            .child(panel)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn terms_are_short_enough_to_scan() {
        for (term, meaning) in super::TERMS {
            assert!(meaning.len() <= 130, "{term}: {} chars", meaning.len());
            assert!(meaning.ends_with('.'), "{term}");
        }
    }
}
