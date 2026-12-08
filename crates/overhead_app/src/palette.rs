//! ⌘K command palette.
//!
//! The palette never performs operations itself: picking an item emits
//! [`PaletteEvent::Run`] with the item's action, and the workspace dispatches
//! it exactly like a menu item or keybinding would.

use gpui::{
    Action, App, Context, Entity, EventEmitter, FocusHandle, Focusable, MouseButton, Render,
    ScrollHandle, SharedString, Subscription, Window, div, prelude::*, px,
};

use crate::commands::{PaletteItem, PaletteKind, fuzzy_score, tight_match};
use crate::input::{self, InputEvent, TextInput};
use crate::theme::Theme;

pub enum PaletteEvent {
    Dismiss,
    Run(Box<dyn Action>),
    /// Nothing matched: find these words on the board instead (⌘F).
    SearchBoard(String),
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
            InputEvent::Submit | InputEvent::SubmitAlt => this.confirm(this.selected, cx),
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
        // Letters scattered across words only when nothing matches closely:
        // "for" listed seven settings that merely contain f, o and r.
        let tight: Vec<bool> = scored
            .iter()
            .map(|&(_, i)| tight_match(query, &self.page().items[i].search_text()))
            .collect();
        if tight.iter().any(|t| *t) {
            scored = scored
                .into_iter()
                .zip(tight)
                .filter_map(|(m, t)| t.then_some(m))
                .collect();
        }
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

    /// What ↵ does when nothing matched: search the board for the query
    /// (top level only; a sub-page's choices aren't words on the board).
    fn board_query(&self, cx: &App) -> Option<String> {
        let query = self.input.read(cx).text().trim().to_string();
        (self.matches.is_empty() && self.stack.len() == 1 && !query.is_empty()).then_some(query)
    }

    fn confirm(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(query) = self.board_query(cx) {
            cx.emit(PaletteEvent::SearchBoard(query));
            return;
        }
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

/// Row text sizes and spacing, as `render` lays a row out (600 wide).
const PANEL_W: f32 = 600.;
const ROW_PAD: f32 = 16.;
const ROW_GAP: f32 = 12.;
const TITLE_SIZE: f32 = 14.;
const DETAIL_SIZE: f32 = 12.;

/// Width left for a row's detail: the panel less the check, category,
/// title, shortcut and page arrow (with the gaps between them).
fn detail_room(
    w: &dyn crate::labels::Widths,
    title: &str,
    shortcut: Option<&str>,
    is_page: bool,
) -> f32 {
    let mut used = 2. * ROW_PAD + 14. + ROW_GAP + 64. + ROW_GAP + w.width(title, TITLE_SIZE);
    // The detail's own gap and left padding.
    used += ROW_GAP + 16.;
    if let Some(keys) = shortcut {
        // ⌘ ⇧ ⌥ come from a fallback font the UI font can't measure:
        // count each key glyph as a full em.
        used += ROW_GAP + 8. + keys.chars().count() as f32 * DETAIL_SIZE;
    }
    if is_page {
        used += ROW_GAP + w.width("›", TITLE_SIZE);
    }
    // A few px for rounding and kerning the sums don't see.
    (PANEL_W - used - 6.).max(0.)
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

        let widths = crate::labels::GlyphWidths::new(cx.text_system().clone());
        let rows = self.matches.iter().enumerate().map(|(row, &item_ix)| {
            let item = &page.items[item_ix];
            let selected = row == self.selected;
            let shortcut = match &item.kind {
                PaletteKind::Run(action) => crate::tooltip::shortcut(window, &**action),
                PaletteKind::Page(_) => None,
            };
            let is_page = matches!(item.kind, PaletteKind::Page(_));
            // gpui clipped long details mid-word with no "…": cut them at a
            // word ourselves, to the room the row leaves them.
            let detail = item.detail.as_ref().map(|d| {
                let room = detail_room(
                    &widths,
                    &item.title,
                    shortcut.as_ref().map(|k| k.as_ref()),
                    is_page,
                );
                crate::labels::cut_words(d, DETAIL_SIZE, room, &widths)
            });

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
                        .children(detail),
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
                // A way on, not a dead end: ↵ looks for the words on the board.
                let empty = match self.board_query(cx) {
                    Some(q) => format!(
                        "No matching commands · ↵ searches the board for “{}”",
                        crate::commands::one_line(&q, 40)
                    ),
                    None => "No matching commands".to_string(),
                };
                d.child(
                    div()
                        .px_4()
                        .py_3()
                        .text_sm()
                        .text_color(theme.text_faint)
                        .child(empty),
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
                    .w(px(PANEL_W))
                    // The font details are measured in, so a cut fits.
                    .font_family(crate::text::UI_FONT)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::labels::{Estimate, Widths};

    #[test]
    fn a_long_detail_ends_at_a_word_within_its_room() {
        let title = "Change agent or model…";
        let detail = "Settings → Agents: the Claude adapter, any ACP agent, or a local model";
        let room = detail_room(&Estimate, title, None, false);
        let cut = crate::labels::cut_words(detail, DETAIL_SIZE, room, &Estimate);
        assert!(cut.ends_with('…'), "{cut}");
        assert!(Estimate.width(&cut, DETAIL_SIZE) <= room);
        assert!(
            detail.starts_with(cut.trim_end_matches('…')),
            "whole words: {cut}"
        );
        // A shortcut takes room too.
        assert!(detail_room(&Estimate, title, Some("⌘⇧D"), false) < room);
    }
}
