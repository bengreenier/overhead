//! ⌘K command palette.
//!
//! The palette never performs operations itself: picking an item emits
//! [`PaletteEvent::Run`] with the item's action, and the workspace dispatches
//! it exactly like a menu item or keybinding would.

use gpui::{
    Action, App, Context, Entity, EventEmitter, FocusHandle, Focusable, MouseButton, Render,
    ScrollHandle, SharedString, Subscription, Window, div, prelude::*, px,
};

use crate::commands::{PaletteItem, PaletteKind, fuzzy_score};
use crate::input::{self, InputEvent, TextInput};
use crate::theme::Theme;

pub enum PaletteEvent {
    Dismiss,
    Run(Box<dyn Action>),
}

struct Page {
    title: Option<SharedString>,
    /// A question the page asks (guided setups).
    question: Option<SharedString>,
    items: Vec<PaletteItem>,
    /// Index of the parent item this page was opened from.
    origin: Option<usize>,
}

pub struct CommandPalette {
    input: Entity<TextInput>,
    stack: Vec<Page>,
    /// Indices into the current page's items, best match first.
    matches: Vec<usize>,
    selected: usize,
    scroll: ScrollHandle,
    _input_events: Subscription,
}

impl EventEmitter<PaletteEvent> for CommandPalette {}

impl Focusable for CommandPalette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl CommandPalette {
    pub fn new(items: Vec<PaletteItem>, cx: &mut Context<Self>) -> Self {
        let theme = cx.global::<Theme>().clone();
        let input = cx.new(|cx| {
            TextInput::new(cx).placeholder("Type a command…").colors(
                theme.text_faint,
                theme.accent.opacity(0.3),
                theme.accent,
            )
        });
        let input_events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Changed => {
                this.refilter(cx);
                cx.notify();
            }
            InputEvent::Submit => this.confirm(this.selected, cx),
            InputEvent::Cancel => cx.emit(PaletteEvent::Dismiss),
            InputEvent::BackspaceAtStart => this.back(cx),
            InputEvent::PastedImage(_) | InputEvent::Navigate(_) | InputEvent::Complete => {}
        });
        let mut this = Self {
            input,
            stack: vec![Page {
                title: None,
                question: None,
                items,
                origin: None,
            }],
            matches: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            _input_events: input_events,
        };
        this.refilter(cx);
        this
    }

    fn page(&self) -> &Page {
        self.stack.last().expect("palette always has a root page")
    }

    fn refilter(&mut self, cx: &App) {
        let query = self.input.read(cx).text().trim().to_string();
        let query = query.as_str();
        let mut scored: Vec<(i32, usize)> = self
            .page()
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| !(query.is_empty() && item.search_only))
            .filter_map(|(i, item)| fuzzy_score(query, &item.search_text()).map(|s| (s, i)))
            .collect();
        // Stable: equal scores keep registry order.
        scored.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
        self.matches = scored.into_iter().map(|(_, i)| i).collect();
        // Start on the checked item when entering a choice page.
        self.selected = if query.is_empty() {
            self.matches
                .iter()
                .position(|&i| self.page().items[i].checked)
                .unwrap_or(0)
        } else {
            0
        };
        self.scroll.scroll_to_item(self.selected);
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.matches.is_empty() {
            return;
        }
        let len = self.matches.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn confirm(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(&item_ix) = self.matches.get(index) else {
            return;
        };
        let page = self.stack.last_mut().expect("root page");
        match &mut page.items[item_ix].kind {
            PaletteKind::Run(action) => cx.emit(PaletteEvent::Run(action.boxed_clone())),
            PaletteKind::Page(items) => {
                let items = std::mem::take(items);
                let title = page.items[item_ix].title.clone();
                let question = page.items[item_ix].asks.clone();
                self.stack.push(Page {
                    title: Some(title),
                    question,
                    items,
                    origin: Some(item_ix),
                });
                self.reset_query(cx);
            }
        }
    }

    /// Open the root page's sub-page titled `title` (e.g. the guided loop
    /// setup, from a button outside the palette). No-op if there's none.
    pub fn enter(&mut self, title: &str, cx: &mut Context<Self>) {
        let root = self.stack.first_mut().expect("root page");
        let Some(ix) = root.items.iter().position(|i| i.title.as_ref() == title) else {
            return;
        };
        let item = &mut root.items[ix];
        let PaletteKind::Page(items) = &mut item.kind else {
            return;
        };
        let page = Page {
            title: Some(item.title.clone()),
            question: item.asks.clone(),
            items: std::mem::take(items),
            origin: Some(ix),
        };
        self.stack.truncate(1);
        self.stack.push(page);
        self.reset_query(cx);
    }

    fn reset_query(&mut self, cx: &mut Context<Self>) {
        let placeholder = if self.stack.len() > 1 {
            "Filter… (⌫ to go back)"
        } else {
            "Type a command…"
        };
        self.input.update(cx, |input, cx| {
            input.clear(cx);
            input.set_placeholder(placeholder, cx);
        });
        self.refilter(cx);
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.stack.len() <= 1 {
            return;
        }
        let page = self.stack.pop().expect("checked len");
        // Return the items to the parent entry they came from.
        if let Some(entry) = page
            .origin
            .and_then(|ix| self.stack.last_mut()?.items.get_mut(ix))
        {
            entry.kind = PaletteKind::Page(page.items);
        }
        self.reset_query(cx);
    }
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let page = self.page();

        let breadcrumb = page.title.clone();
        let note = self
            .matches
            .get(self.selected)
            .and_then(|&i| page.items[i].note.clone());
        let input = div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(44.))
            .px_4()
            .border_b_1()
            .border_color(theme.border)
            .when_some(breadcrumb, |d, title| {
                d.child(
                    div()
                        .px_2()
                        .rounded_sm()
                        .bg(theme.surface_raised)
                        .text_xs()
                        .text_color(theme.text_muted)
                        .child(title),
                )
            })
            .child(
                div()
                    .flex_1()
                    .text_size(px(15.))
                    .line_height(px(20.))
                    .text_color(theme.text)
                    .child(self.input.clone()),
            );

        let rows = self.matches.iter().enumerate().map(|(row, &item_ix)| {
            let item = &page.items[item_ix];
            let selected = row == self.selected;
            let shortcut = match &item.kind {
                PaletteKind::Run(action) => window
                    .highest_precedence_binding_for_action(&**action)
                    .map(|_| window.keystroke_text_for(&**action)),
                PaletteKind::Page(_) => None,
            };
            let is_page = matches!(item.kind, PaletteKind::Page(_));

            div()
                .id(("palette-row", row))
                .flex()
                .items_center()
                .gap_3()
                .h(px(32.))
                .px_4()
                .cursor_pointer()
                .when(selected, |d| d.bg(theme.surface_raised))
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.selected != row {
                        this.selected = row;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.confirm(row, cx)))
                .child(
                    div()
                        .w(px(14.))
                        .text_color(theme.accent)
                        .child(if item.checked { "✓" } else { "" }),
                )
                .child(
                    div()
                        .w(px(64.))
                        .text_xs()
                        .text_color(theme.text_faint)
                        .child(item.category),
                )
                .child(
                    // The title always shows in full; the detail gives way.
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(if selected {
                            theme.text
                        } else {
                            theme.text_muted
                        })
                        .child(item.title.clone()),
                )
                // Fills the row (keeping shortcuts at the right edge), holding
                // the detail when there is one. Left-aligned: gpui cuts
                // right-aligned text mid-letter at the left ("ı token…")
                // instead of ending it with "…".
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl_4()
                        .text_xs()
                        .text_color(theme.text_faint)
                        .truncate()
                        .children(item.detail.clone()),
                )
                .when_some(shortcut, |d, keys| {
                    d.child(
                        div()
                            .px_1()
                            .rounded_sm()
                            .bg(theme.background)
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child(keys),
                    )
                })
                .when(is_page, |d| {
                    d.child(div().text_color(theme.text_faint).child("›"))
                })
        });

        let list = div()
            .id("palette-list")
            .max_h(px(380.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .py_1()
            .children(rows)
            .when(self.matches.is_empty(), |d| {
                d.child(
                    div()
                        .px_4()
                        .py_3()
                        .text_sm()
                        .text_color(theme.text_faint)
                        .child("No matching commands"),
                )
            });

        div()
            .id("palette-backdrop")
            .key_context("CommandPalette")
            // The input is single-line, so up/down bubble here.
            .on_action(cx.listener(|this, _: &input::Up, _, cx| this.move_selection(-1, cx)))
            .on_action(cx.listener(|this, _: &input::Down, _, cx| this.move_selection(1, cx)))
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(96.))
            .bg(theme.backdrop)
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(PaletteEvent::Dismiss)),
            )
            .child(
                div()
                    .id("palette")
                    .w(px(600.))
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme.border_strong)
                    .bg(theme.surface)
                    .shadow_lg()
                    .text_sm()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(input)
                    .children(page.question.clone().map(|q| {
                        div()
                            .px_4()
                            .pt_3()
                            .pb_1()
                            .text_size(px(15.))
                            .text_color(theme.text)
                            .child(q)
                    }))
                    .child(list)
                    .children(note.map(|note| {
                        div()
                            .px_4()
                            .py_3()
                            .border_t_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .text_xs()
                            .line_height(px(17.))
                            .text_color(theme.text_muted)
                            .child(note)
                    })),
            )
    }
}
