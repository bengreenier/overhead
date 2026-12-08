//! Zoomed-out labels: which form of each name shows, and which drop out.
//!
//! Far from the board there isn't room for every name. Rather than cut a
//! name until it says nothing ("Review auth/to…", "Pr…"), each label has a
//! ladder of whole forms: the full name on one line, then on two; the part
//! before " · " ("Proposal C" for "Proposal C · sliding sessions"); for a
//! path, its last segments ("…/tokens"). The plan places labels in order
//! of importance (needs you first, finished work last), each taking the
//! longest form that overlaps nothing placed before it. A label with no
//! form that fits is hidden and shown on hover, the way a map drops a
//! town's name instead of abbreviating it.
//!
//! Widths are measured (`GlyphWidths`), not guessed from a character
//! count, so a name that fits shows and one that doesn't never runs into
//! its neighbour. A label showing a shorter form needs a few pixels more
//! before it grows back (`GROW_SLACK`), so zooming across a threshold
//! doesn't flicker.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{FontId, FontWeight, SharedString, TextSystem, px};

use crate::layout::Rect;
use crate::model::{NodeId, SessionId};

/// Text widths in the UI font.
pub trait Widths {
    /// Width (px) of `text` set on one line at `size`.
    fn width(&self, text: &str, size: f32) -> f32;
    /// The same in the medium weight (the outermost group's name).
    fn medium(&self, text: &str, size: f32) -> f32 {
        self.width(text, size) * 1.04
    }
}

/// Widths from the font's own advances, cached per character (a label is
/// a sum of advances; kerning in a UI font moves it by a pixel or two).
pub struct GlyphWidths {
    text_system: Arc<TextSystem>,
    regular: FontId,
    medium: FontId,
    cache: RefCell<HashMap<(char, bool), f32>>,
}

/// Advances are read at this size and scaled.
const REF_SIZE: f32 = 100.;

impl GlyphWidths {
    pub fn new(text_system: Arc<TextSystem>) -> Self {
        let mut font = gpui::font(crate::text::UI_FONT);
        let regular = text_system.resolve_font(&font);
        font.weight = FontWeight::MEDIUM;
        let medium = text_system.resolve_font(&font);
        Self {
            text_system,
            regular,
            medium,
            cache: RefCell::default(),
        }
    }

    fn sum(&self, text: &str, size: f32, medium: bool) -> f32 {
        let mut cache = self.cache.borrow_mut();
        let font = if medium { self.medium } else { self.regular };
        let units: f32 = text
            .chars()
            .map(|ch| {
                *cache.entry((ch, medium)).or_insert_with(|| {
                    self.text_system
                        .advance(font, px(REF_SIZE), ch)
                        .map_or(REF_SIZE * 0.55, |s| f32::from(s.width))
                })
            })
            .sum();
        units * size / REF_SIZE
    }
}

impl Widths for GlyphWidths {
    fn width(&self, text: &str, size: f32) -> f32 {
        self.sum(text, size, false)
    }

    fn medium(&self, text: &str, size: f32) -> f32 {
        self.sum(text, size, true)
    }
}

/// Another `Widths` in the medium weight.
pub struct Medium<'a>(pub &'a dyn Widths);

impl Widths for Medium<'_> {
    fn width(&self, text: &str, size: f32) -> f32 {
        self.0.medium(text, size)
    }
}

/// Widths estimated at 0.55em a character: tests, and the fallback.
#[cfg(test)]
pub struct Estimate;

#[cfg(test)]
impl Widths for Estimate {
    fn width(&self, text: &str, size: f32) -> f32 {
        text.chars().count() as f32 * size * 0.55
    }
}

/// One way to show a name: its text (lines joined by "\n"), its widest
/// line, how many lines, and whether it's the whole name (if not, hover
/// shows the whole).
#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    pub text: SharedString,
    pub width: f32,
    pub lines: usize,
    pub whole: bool,
    /// A session's labels follow the name (its first form, when there's
    /// room for both).
    pub chips: bool,
}

/// The separator between a name and its detail ("Proposal C · sliding
/// sessions"): the short form is what comes before it.
const DETAIL: &str = " · ";

/// The forms of `name` at `size` no wider than `max`, longest first: the
/// whole name on one line; on up to `lines` lines (broken between words,
/// at its " · " when it has one); the part before " · "; for a path, its
/// last whole segments. With `cut`, last of all the name cut at a word
/// with "…" (when names aren't hidden and shown on hover instead).
pub fn forms(
    name: &str,
    size: f32,
    max: f32,
    lines: usize,
    cut: bool,
    w: &dyn Widths,
) -> Vec<Form> {
    let mut out: Vec<Form> = Vec::new();
    let mut push = |form: Form| {
        if form.width <= max && !form.text.is_empty() && !out.iter().any(|f| f.text == form.text) {
            out.push(form);
        }
    };
    let name = name.trim();
    let full = w.width(name, size);
    push(Form {
        text: name.to_string().into(),
        width: full,
        lines: 1,
        whole: true,
        chips: false,
    });
    if lines >= 2
        && let Some((a, b)) = balanced_split(name, size, w)
    {
        push(Form {
            width: w.width(&a, size).max(w.width(&b, size)),
            text: format!("{a}\n{b}").into(),
            lines: 2,
            whole: true,
            chips: false,
        });
    }
    if let Some((head, _)) = name.split_once(DETAIL) {
        let head = head.trim();
        push(Form {
            text: head.to_string().into(),
            width: w.width(head, size),
            lines: 1,
            whole: false,
            chips: false,
        });
    }
    if name.contains('/') && !name.contains(char::is_whitespace) {
        // "…/b/c", then "…/c": whole segments, the end that tells
        // siblings apart.
        let mut rest = name;
        while let Some((_, tail)) = rest.split_once('/') {
            if tail.is_empty() {
                break;
            }
            let text = format!("…/{tail}");
            push(Form {
                width: w.width(&text, size),
                text: text.into(),
                lines: 1,
                whole: false,
                chips: false,
            });
            rest = tail;
        }
    }
    if cut {
        for width in [max, max * 0.7, max * 0.5] {
            let text = cut_words(name, size, width, w);
            if text.as_ref() != name {
                push(Form {
                    width: w.width(&text, size),
                    text,
                    lines: 1,
                    whole: false,
                    chips: false,
                });
            }
        }
    }
    out
}

/// `name` broken into two lines between words, as evenly as it goes. A
/// break beside " · " drops the dot: the line break separates them.
fn balanced_split(name: &str, size: f32, w: &dyn Widths) -> Option<(String, String)> {
    let words: Vec<&str> = name.split_whitespace().collect();
    (1..words.len())
        .filter_map(|i| {
            let a = words[..i].join(" ");
            let b = words[i..].join(" ");
            let a = a.trim_end_matches(" ·").trim_end_matches('·').trim_end();
            let b = b
                .trim_start_matches("· ")
                .trim_start_matches('·')
                .trim_start();
            (!a.is_empty() && !b.is_empty()).then(|| (a.to_string(), b.to_string()))
        })
        .min_by(|x, y| {
            let wx = w.width(&x.0, size).max(w.width(&x.1, size));
            let wy = w.width(&y.0, size).max(w.width(&y.1, size));
            wx.total_cmp(&wy)
        })
}

/// `text` cut at a word to fit `width`, ending "…" (a single long word
/// is cut inside it).
pub fn cut_words(text: &str, size: f32, width: f32, w: &dyn Widths) -> SharedString {
    if w.width(text, size) <= width {
        return text.to_string().into();
    }
    let mut line = String::new();
    for word in text.split_whitespace() {
        let next = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if w.width(&format!("{next}…"), size) > width {
            break;
        }
        line = next;
    }
    if line.is_empty() {
        // Not even the first word: as much of it as fits.
        for ch in text.chars() {
            line.push(ch);
            if w.width(&format!("{line}…"), size) > width {
                line.pop();
                break;
            }
        }
    }
    let line = line.trim_end_matches([',', ';', ':', '.', ' ', '·']);
    format!("{line}…").into()
}

/// An excerpt (a branch's latest words) in at most `lines` lines of
/// `width`, broken between words, the last ending "…" when it doesn't all
/// fit. Excerpts are cut, not dropped: they're a glimpse, not a name.
pub fn excerpt(text: &str, size: f32, width: f32, lines: usize, w: &dyn Widths) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut i = 0;
    while i < words.len() {
        if out.len() == lines {
            // Out of lines: the last ends with "…".
            let last = out.pop().unwrap_or_default();
            let rest = std::iter::once(last.as_str())
                .chain(words[i..].iter().copied())
                .collect::<Vec<_>>()
                .join(" ");
            out.push(cut_words(&rest, size, width, w).to_string());
            return out;
        }
        let mut line = String::new();
        while i < words.len() {
            let next = if line.is_empty() {
                words[i].to_string()
            } else {
                format!("{line} {}", words[i])
            };
            if w.width(&next, size) > width && !line.is_empty() {
                break;
            }
            line = next;
            i += 1;
        }
        if w.width(&line, size) > width {
            line = cut_words(&line, size, width, w).to_string();
        }
        out.push(line);
    }
    out
}

/// What a label names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LabelKey {
    Session(SessionId),
    Branch(SessionId, NodeId),
    Preview(SessionId, NodeId),
}

/// How a label sits on screen.
#[derive(Clone, Copy, Debug)]
pub enum Anchor {
    /// Centred on `x`, its first line's top at `y`.
    Below { x: f32, y: f32 },
    /// Centred on `x`, its last line's bottom at `y` (titles over cards).
    Above { x: f32, y: f32 },
}

/// A label to place.
pub struct Candidate {
    pub key: LabelKey,
    /// Lower goes first (`priority`).
    pub rank: (u8, u8),
    pub anchor: Anchor,
    pub line_h: f32,
    /// Width every form takes beyond its text (a dot, padding), and the
    /// least the label's box is (a status word under a branch's name).
    pub extra: f32,
    pub min_w: f32,
    /// Lines that come with every form (a branch's status word).
    pub fixed_lines: usize,
    pub forms: Vec<Form>,
    /// Shown even when every form overlaps: the last form, or nothing
    /// beyond the fixed lines.
    pub forced: bool,
    /// It names something (else it's an excerpt, or a branch whose name
    /// the header above already says): a missing name shows on hover.
    pub named: bool,
}

/// Importance: what needs you, then the selection, failures, work in
/// progress, the rest, and finished work last.
pub fn priority(needs_you: bool, selected: bool, status: crate::model::Status) -> u8 {
    use crate::model::Status;
    if needs_you {
        0
    } else if selected {
        1
    } else {
        match status {
            Status::Failed => 2,
            Status::Running => 3,
            Status::Done => 5,
            _ => 4,
        }
    }
}

/// A placed label: which form (`None`: only its fixed lines, or nothing),
/// and its box.
#[derive(Clone, Debug)]
pub struct Placed {
    pub form: Option<Form>,
    pub rect: Rect,
    rung: usize,
    named: bool,
}

impl Placed {
    /// Its name isn't all there: hovering shows it whole.
    pub fn needs_hover(&self) -> bool {
        self.named && !self.whole()
    }

    /// It has a name and none of it shows.
    pub fn dropped(&self) -> bool {
        self.named && self.form.is_none()
    }

    /// The name shows whole (no hover needed).
    pub fn whole(&self) -> bool {
        self.form.as_ref().is_some_and(|f| f.whole)
    }
}

/// Extra room a label needs to grow back to a longer form than it showed
/// last frame (each side).
pub const GROW_SLACK: f32 = 6.;

/// Clear space a name keeps from the next one: boxes that only had to not
/// overlap set "silent refreshProposal B" edge to edge. Small: 6px dropped
/// "Review auth/tokens" between its neighbours at 23%, and a title's box
/// already holds its dot and padding.
pub const LABEL_GAP: f32 = 2.;

/// Every placed label this frame.
#[derive(Default)]
pub struct Plan {
    pub placed: HashMap<LabelKey, Placed>,
    /// Everything placed or reserved so far, for later passes.
    taken: Grid,
    points_in: bool,
}

impl Plan {
    pub fn get(&self, key: LabelKey) -> Option<&Placed> {
        self.placed.get(&key)
    }

    /// The form each label showed (for `GROW_SLACK` next frame).
    pub fn rungs(&self) -> HashMap<LabelKey, usize> {
        self.placed.iter().map(|(k, p)| (*k, p.rung)).collect()
    }

    /// Places `candidates` (in importance order, ties top to bottom then
    /// left to right) around `points` (stars no label may cover) and
    /// what's already placed. `previous`: last frame's rungs.
    pub fn place(
        &mut self,
        mut candidates: Vec<Candidate>,
        points: &[(f32, f32)],
        previous: &HashMap<LabelKey, usize>,
    ) {
        let taken = &mut self.taken;
        if !self.points_in {
            for &(x, y) in points {
                taken.insert_point(x, y);
            }
            self.points_in = true;
        }
        candidates.sort_by(|a, b| {
            let (ay, ax) = a.anchor.xy();
            let (by, bx) = b.anchor.xy();
            a.rank
                .cmp(&b.rank)
                .then(ay.total_cmp(&by))
                .then(ax.total_cmp(&bx))
        });
        // What always shows (a branch's state) is held first: a name
        // placed earlier ran over a calmer branch's "done".
        for c in candidates.iter().filter(|c| c.fixed_lines > 0) {
            taken.insert_owned(c.boxed(None), Some(c.key));
        }
        // Every name holds its shortest whole form before any grows, then
        // they grow in importance order (what needs you first). Placed one
        // by one, "Proposal A · silent refresh" took its full name and left
        // Proposal B with none; letting needs-you skip the hold did the same
        // the moment a neighbour was clicked.
        let calm_from = 0;
        let mut reserved = false;
        for (index, c) in candidates.iter().enumerate() {
            if index >= calm_from && !reserved {
                reserved = true;
                for c in &candidates[calm_from..] {
                    let shortest = (0..c.forms.len()).rev().find(|&i| {
                        let r = c.boxed(Some(i));
                        !taken.hits(
                            Rect::new(r.x - LABEL_GAP, r.y, r.w + 2. * LABEL_GAP, r.h),
                            Some(c.key),
                        )
                    });
                    if let Some(i) = shortest {
                        taken.insert_owned(c.boxed(Some(i)), Some(c.key));
                    }
                }
            }
            if reserved {
                // Its own hold goes; what it takes now replaces it.
                taken.remove_owned(c.key);
                if c.fixed_lines > 0 {
                    taken.insert_owned(c.boxed(None), Some(c.key));
                }
            }
            let prev = previous.get(&c.key).copied().unwrap_or(usize::MAX);
            let boxed = |i: Option<usize>| c.boxed(i);
            let pick = (0..c.forms.len()).find(|&i| {
                let r = boxed(Some(i));
                let slack = LABEL_GAP + if i < prev { GROW_SLACK } else { 0. };
                !taken.hits(
                    Rect::new(r.x - slack, r.y, r.w + 2. * slack, r.h),
                    Some(c.key),
                )
            });
            let (form, rung) = match pick {
                Some(i) => (Some(i), i),
                None if c.forced => (None, c.forms.len()),
                None if c.fixed_lines > 0 => (None, c.forms.len()),
                None => {
                    self.placed.insert(
                        c.key,
                        Placed {
                            form: None,
                            rect: Rect::default(),
                            rung: c.forms.len(),
                            named: c.named,
                        },
                    );
                    continue;
                }
            };
            let rect = boxed(form);
            if rect.h > 0. {
                taken.insert_owned(rect, Some(c.key));
            }
            self.placed.insert(
                c.key,
                Placed {
                    form: form.map(|i| c.forms[i].clone()),
                    rect,
                    rung,
                    named: c.named,
                },
            );
        }
    }
}

impl Plan {
    /// Widens a placed label to `form` (its labels after its name) when
    /// that overlaps nothing: done after every name is placed, so chips
    /// never cost a neighbour its name.
    pub fn grow(&mut self, key: LabelKey, form: Form, extra: f32) {
        let Some(p) = self.placed.get(&key) else {
            return;
        };
        if p.form.is_none() {
            return;
        }
        let w = form.width + extra;
        let r = Rect::new(p.rect.x + p.rect.w / 2. - w / 2., p.rect.y, w, p.rect.h);
        let clear = Rect::new(r.x - LABEL_GAP, r.y, r.w + 2. * LABEL_GAP, r.h);
        if self.taken.hits(clear, Some(key)) {
            return;
        }
        self.taken.insert_owned(r, Some(key));
        if let Some(p) = self.placed.get_mut(&key) {
            p.form = Some(form);
            p.rect = r;
        }
    }
}

impl Candidate {
    /// Its box with form `i` (`None`: its fixed lines alone).
    fn boxed(&self, i: Option<usize>) -> Rect {
        let (w, lines) = match i {
            Some(i) => (
                (self.forms[i].width + self.extra).max(self.min_w),
                self.forms[i].lines,
            ),
            None => (self.min_w, 0),
        };
        let h = (lines + self.fixed_lines) as f32 * self.line_h;
        match self.anchor {
            Anchor::Below { x, y } => Rect::new(x - w / 2., y, w, h),
            Anchor::Above { x, y } => Rect::new(x - w / 2., y - h, w, h),
        }
    }
}

impl Anchor {
    fn xy(&self) -> (f32, f32) {
        match *self {
            Anchor::Below { x, y } | Anchor::Above { x, y } => (y, x),
        }
    }
}

/// Boxes bucketed by screen cell, so a check looks at its neighbours, not
/// every label on the board.
#[derive(Default)]
struct Grid {
    /// Each box, and whose it is (a label never collides with its own).
    cells: HashMap<(i32, i32), Vec<Owned>>,
}

/// A box and the label it belongs to (`None`: a star).
type Owned = (Rect, Option<LabelKey>);

const CELL: f32 = 96.;
/// A star's footprint: a label keeps this far from its centre.
const STAR: f32 = 5.;

impl Grid {
    fn span(r: Rect) -> impl Iterator<Item = (i32, i32)> {
        let (x0, x1) = (
            (r.x / CELL).floor() as i32,
            (r.right() / CELL).floor() as i32,
        );
        let (y0, y1) = (
            (r.y / CELL).floor() as i32,
            (r.bottom() / CELL).floor() as i32,
        );
        (x0..=x1).flat_map(move |x| (y0..=y1).map(move |y| (x, y)))
    }

    fn insert_owned(&mut self, r: Rect, owner: Option<LabelKey>) {
        for cell in Self::span(r) {
            self.cells.entry(cell).or_default().push((r, owner));
        }
    }

    /// Drops every box `owner` holds.
    fn remove_owned(&mut self, owner: LabelKey) {
        for boxes in self.cells.values_mut() {
            boxes.retain(|(_, o)| *o != Some(owner));
        }
    }

    fn insert_point(&mut self, x: f32, y: f32) {
        self.insert_owned(Rect::new(x - STAR, y - STAR, 2. * STAR, 2. * STAR), None);
    }

    fn hits(&self, r: Rect, me: Option<LabelKey>) -> bool {
        Self::span(r).any(|cell| {
            self.cells.get(&cell).is_some_and(|rs| {
                rs.iter()
                    .any(|(o, owner)| (owner.is_none() || *owner != me) && o.intersects(&r))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: &Estimate = &Estimate;

    fn texts(f: &[Form]) -> Vec<&str> {
        f.iter().map(|f| f.text.as_ref()).collect()
    }

    #[test]
    fn a_name_steps_down_through_whole_forms_never_a_cut_one() {
        let name = "Proposal C · sliding sessions";
        // Room for it all: every form, longest first.
        let all = forms(name, 11., 400., 2, false, W);
        assert_eq!(
            texts(&all),
            [
                "Proposal C · sliding sessions",
                "Proposal C\nsliding sessions",
                "Proposal C"
            ]
        );
        assert!(all[0].whole && all[1].whole && !all[2].whole);
        // Too narrow for one line: two, broken at the dot, or the short form.
        let narrow = forms(name, 11., 110., 2, false, W);
        assert_eq!(
            texts(&narrow),
            ["Proposal C\nsliding sessions", "Proposal C"]
        );
        // Narrower than any whole form: nothing (hidden, shown on hover).
        assert!(forms(name, 11., 40., 2, false, W).is_empty());
        // No detail, no path: whole or nothing.
        assert!(
            forms(
                "Investigate flaky integration tests",
                11.,
                100.,
                1,
                false,
                W
            )
            .is_empty()
        );
    }

    #[test]
    fn paths_keep_their_last_whole_segments() {
        let f = forms("bengreenier/auth/tokens", 11., 80., 1, false, W);
        assert_eq!(texts(&f), ["…/auth/tokens", "…/tokens"]);
    }

    #[test]
    fn without_hover_titles_a_name_is_cut_at_a_word_as_a_last_resort() {
        let f = forms("Investigate flaky integration tests", 11., 120., 1, true, W);
        assert_eq!(f[0].text.as_ref(), "Investigate flaky…");
        assert!(f.iter().all(|f| f.width <= 120. && !f.whole));
    }

    #[test]
    fn excerpts_break_between_words_and_end_with_an_ellipsis() {
        let lines = excerpt(
            "Viable as a first cut but the retry path drops headers",
            11.,
            100.,
            2,
            W,
        );
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('…'));
        assert!(lines.iter().all(|l| W.width(l, 11.) <= 100.));
        assert_eq!(excerpt("short", 11., 100., 2, W), ["short"]);
    }

    fn candidate(key: LabelKey, rank: u8, x: f32, name: &str) -> Candidate {
        Candidate {
            key,
            rank: (rank, 0),
            anchor: Anchor::Below { x, y: 0. },
            line_h: 15.,
            extra: 0.,
            min_w: 0.,
            fixed_lines: 0,
            forms: forms(name, 11., 300., 1, false, W),
            forced: false,
            named: true,
        }
    }

    #[test]
    fn what_needs_you_keeps_its_name_and_a_neighbour_steps_down_or_drops() {
        let (a, b) = (SessionId(1), SessionId(2));
        let urgent = candidate(LabelKey::Session(a), 0, 100., "Proposal A · retry budget");
        let calm = candidate(LabelKey::Session(b), 4, 240., "Proposal B · token refresh");
        let mut plan = Plan::default();
        plan.place(vec![calm, urgent], &[], &HashMap::new());
        assert!(plan.get(LabelKey::Session(a)).unwrap().whole());
        // The calm one gets what's left: its short form ends before the
        // urgent one's box.
        let b = plan.get(LabelKey::Session(b)).unwrap();
        assert_eq!(b.form.as_ref().unwrap().text.as_ref(), "Proposal B");
        assert!(b.rect.x >= plan.get(LabelKey::Session(a)).unwrap().rect.right());
    }

    #[test]
    fn a_label_grows_back_only_with_room_to_spare() {
        let key = LabelKey::Session(SessionId(1));
        let name = "Proposal A · retry";
        let full_w = W.width(name, 11.);
        // A neighbour whose box ends just short of where the full name
        // would start.
        let obstacle = |gap: f32| {
            let mut plan = Plan::default();
            plan.taken.insert_owned(
                Rect::new(0., 0., 100. - full_w / 2. - LABEL_GAP - gap, 15.),
                Some(LabelKey::Session(SessionId(9))),
            );
            plan
        };
        let shown = |plan: &Plan| plan.get(key).unwrap().form.clone().unwrap().text;
        // Showing the short form last frame: 2px clear isn't enough.
        let mut plan = obstacle(2.);
        plan.place(
            vec![candidate(key, 4, 100., name)],
            &[],
            &HashMap::from([(key, 1)]),
        );
        assert_eq!(shown(&plan).as_ref(), "Proposal A");
        // Showing it whole last frame: 2px clear keeps it.
        let mut plan = obstacle(2.);
        plan.place(
            vec![candidate(key, 4, 100., name)],
            &[],
            &HashMap::from([(key, 0)]),
        );
        assert_eq!(shown(&plan).as_ref(), name);
    }

    #[test]
    fn what_needs_you_grows_first_but_never_starves_a_neighbour() {
        let (urgent, calm) = (SessionId(1), SessionId(2));
        let long = "Proposal C · sliding sessions";
        let x = 100. + W.width(long, 11.) / 2. + W.width("Proposal B", 11.) / 2. - 20.;
        let mut plan = Plan::default();
        plan.place(
            vec![
                candidate(LabelKey::Session(urgent), 0, 100., long),
                candidate(LabelKey::Session(calm), 5, x, "Proposal B"),
            ],
            &[],
            &HashMap::new(),
        );
        let shown = |k| {
            plan.get(LabelKey::Session(k))
                .and_then(|p| p.form.clone())
                .map(|f| f.text.to_string())
        };
        assert_eq!(shown(calm).as_deref(), Some("Proposal B"));
        assert_eq!(shown(urgent).as_deref(), Some("Proposal C"));
    }

    #[test]
    fn a_name_for_everyone_beats_one_long_name() {
        let (a, b) = (SessionId(1), SessionId(2));
        let long = "Proposal A · silent refresh";
        // Same importance; B sits where A's full name would reach.
        let x = 100. + W.width(long, 11.) / 2. + W.width("Proposal B", 11.) / 2. - 20.;
        let left = candidate(LabelKey::Session(a), 5, 100., long);
        let right = candidate(LabelKey::Session(b), 5, x, "Proposal B");
        let mut plan = Plan::default();
        plan.place(vec![left, right], &[], &HashMap::new());
        let shown = |k| {
            plan.get(LabelKey::Session(k))
                .and_then(|p| p.form.clone())
                .map(|f| f.text.to_string())
        };
        assert_eq!(shown(b).as_deref(), Some("Proposal B"), "B keeps a name");
        assert_eq!(
            shown(a).as_deref(),
            Some("Proposal A"),
            "A steps down for it"
        );
    }

    #[test]
    fn neighbouring_names_never_touch() {
        let (a, b) = (SessionId(1), SessionId(2));
        let name = "Proposal A · silent refresh";
        let full_w = W.width(name, 11.);
        let left = candidate(LabelKey::Session(a), 0, 100., name);
        // Its box would start right where the first one's full name ends.
        let x = 100. + full_w / 2. + W.width("Proposal B", 11.) / 2. + 1.;
        let right = candidate(LabelKey::Session(b), 4, x, "Proposal B");
        let mut plan = Plan::default();
        plan.place(vec![left, right], &[], &HashMap::new());
        let (l, r) = (
            plan.get(LabelKey::Session(a)).unwrap(),
            plan.get(LabelKey::Session(b)).unwrap(),
        );
        assert!(l.form.is_some() && r.form.is_some(), "both keep a name");
        assert!(
            r.rect.x - l.rect.right() >= LABEL_GAP,
            "with a gap between them"
        );
    }

    #[test]
    fn labels_keep_off_other_stars() {
        let key = LabelKey::Session(SessionId(1));
        let mut plan = Plan::default();
        // A star under where the full name would sit, clear of the short
        // form.
        plan.place(
            vec![candidate(key, 4, 100., "Proposal A · retry budget")],
            &[(170., 7.)],
            &HashMap::new(),
        );
        assert_eq!(
            plan.get(key).unwrap().form.as_ref().unwrap().text.as_ref(),
            "Proposal A"
        );
    }

    #[test]
    fn a_calm_branchs_state_is_held_before_louder_names() {
        let (a, b) = (SessionId(1), SessionId(2));
        let loud = candidate(
            LabelKey::Branch(a, NodeId(1)),
            0,
            100.,
            "Proposal A · retry budget",
        );
        // A quieter branch beside it: its name may drop, its "done" stays.
        let mut calm = candidate(LabelKey::Branch(b, NodeId(2)), 5, 170., "Proposal B");
        calm.fixed_lines = 1;
        calm.min_w = 30.;
        calm.forced = true;
        let mut plan = Plan::default();
        plan.place(vec![loud, calm], &[], &HashMap::new());
        let loud = plan.get(LabelKey::Branch(a, NodeId(1))).unwrap();
        let calm = plan.get(LabelKey::Branch(b, NodeId(2))).unwrap();
        assert!(!loud.rect.intersects(&calm.rect), "{loud:?} {calm:?}");
        assert_eq!(loud.form.as_ref().unwrap().text.as_ref(), "Proposal A");
    }

    #[test]
    fn labels_follow_a_name_only_where_they_cost_no_neighbour_theirs() {
        let (a, b) = (SessionId(1), SessionId(2));
        let mut plan = Plan::default();
        plan.place(
            vec![
                candidate(LabelKey::Session(a), 4, 100., "Design"),
                candidate(LabelKey::Session(b), 4, 200., "Review"),
            ],
            &[],
            &HashMap::new(),
        );
        let wide = |plan: &Plan| Form {
            width: 220.,
            chips: true,
            ..plan
                .get(LabelKey::Session(a))
                .unwrap()
                .form
                .clone()
                .unwrap()
        };
        // 220px of name and labels would reach the neighbour: not added.
        let form = wide(&plan);
        plan.grow(LabelKey::Session(a), form, 0.);
        assert!(
            !plan
                .get(LabelKey::Session(a))
                .unwrap()
                .form
                .as_ref()
                .unwrap()
                .chips
        );
        assert!(plan.get(LabelKey::Session(b)).unwrap().whole());
        // Alone, they fit.
        let mut alone = Plan::default();
        alone.place(
            vec![candidate(LabelKey::Session(a), 4, 100., "Design")],
            &[],
            &HashMap::new(),
        );
        let form = wide(&alone);
        alone.grow(LabelKey::Session(a), form, 0.);
        assert!(
            alone
                .get(LabelKey::Session(a))
                .unwrap()
                .form
                .as_ref()
                .unwrap()
                .chips
        );
    }
}
