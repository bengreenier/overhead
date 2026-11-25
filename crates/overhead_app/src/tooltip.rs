//! Hover tooltips: a short label, plus the shortcut for the action the
//! element runs when it has one. gpui shows them after a short hover.

use gpui::{
    Action, AnyView, App, Context, IntoElement, Render, SharedString, Window, div, prelude::*, px,
};

use crate::theme::Theme;

pub struct Tooltip {
    text: SharedString,
    keys: Option<SharedString>,
}

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        // Tooltips are drawn at the cursor; pad away from it.
        div().pl(px(10.)).pt(px(14.)).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .max_w(px(320.))
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface_raised)
                .shadow_md()
                .text_xs()
                .text_color(theme.text)
                // Near the window's edge the box gets less room: wrap the
                // label, never squeeze the shortcut.
                .child(div().min_w_0().child(self.text.clone()))
                .children(self.keys.clone().map(|k| {
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(theme.text_faint)
                        .child(k)
                })),
        )
    }
}

/// A tooltip builder for `.tooltip(…)`.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| {
        let text = text.clone();
        cx.new(|_| Tooltip { text, keys: None }).into()
    }
}

/// A tooltip that also shows the shortcut bound to `action`, if any.
pub fn tip_with_keys(
    text: impl Into<SharedString>,
    action: Box<dyn Action>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |window, cx| {
        let text = text.clone();
        let keys = shortcut(window, action.as_ref());
        cx.new(|_| Tooltip { text, keys }).into()
    }
}

/// The shortcut for `action`, or None when it has none (gpui's fallback is
/// the action's name).
pub fn shortcut(window: &Window, action: &dyn Action) -> Option<SharedString> {
    let keys = window.keystroke_text_for(action);
    (keys != action.name()).then(|| keys.into())
}
