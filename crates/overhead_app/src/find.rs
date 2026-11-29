//! The find bar (⌘F): a query field floating over the canvas. The workspace
//! owns the matches and moves the canvas; this only reports what's typed and
//! shows "3 of 12".

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, Render, SharedString, Subscription,
    Window, div, prelude::*, px,
};

use crate::input::{InputEvent, TextInput};
use crate::text::UI_FONT;
use crate::theme::Theme;

pub enum FindEvent {
    /// The query changed.
    Query(String),
    /// Enter: the next match.
    Next,
    /// Escape.
    Close,
}

pub struct FindBar {
    input: Entity<TextInput>,
    /// "3 of 12", "No matches".
    status: SharedString,
    _subscription: Subscription,
}

impl EventEmitter<FindEvent> for FindBar {}

impl Focusable for FindBar {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl FindBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let theme = cx.global::<Theme>().clone();
        let input = cx.new(|cx| {
            TextInput::new(cx)
                .placeholder("Find in every branch…")
                .colors(theme.text_faint, theme.accent.opacity(0.3), theme.accent)
        });
        let subscription = cx.subscribe(&input, |_, input, event: &InputEvent, cx| match event {
            InputEvent::Changed => {
                let query = input.read(cx).text().to_string();
                cx.emit(FindEvent::Query(query));
            }
            InputEvent::Submit => cx.emit(FindEvent::Next),
            InputEvent::Cancel => cx.emit(FindEvent::Close),
            _ => {}
        });
        Self {
            input,
            status: SharedString::default(),
            _subscription: subscription,
        }
    }

    pub fn set_status(&mut self, status: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.status = status.into();
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.focus_handle(cx).focus(window);
    }
}

impl Render for FindBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        // Top center, clear of the FPS meter at the top right.
        div()
            .absolute()
            .top_2()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .w(px(420.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.accent.opacity(0.5))
                    .bg(theme.surface)
                    .shadow_lg()
                    .font_family(UI_FONT)
                    .text_size(px(13.))
                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child(self.status.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.text_faint)
                            .child(
                                match crate::keymap::keys(cx, &crate::commands::FindPrevious) {
                                    Some(k) => format!("↵ next · {k} prev · esc"),
                                    None => "↵ next · esc".to_string(),
                                },
                            ),
                    ),
            )
    }
}
