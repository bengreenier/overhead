# Design: Graphite

overhead looks like a first-party dark developer tool: a calm graphite
workspace where only state carries colour. Chosen 2026-12-05 as the category
standard, played straight (over three cybercore renditions); the craft bar is
Zed and Raycast. It replaced "Long Exposure" (the board as a night sky).
Tokens live in `crates/overhead_app/src/theme.rs`; canvas rendering in
`canvas.rs`.

## Tokens

| Token | Value | Use |
|---|---|---|
| `background` | `#16171a` | canvas and window ground |
| `surface` | `#1f2024` | cards, panels, composer |
| `surface_raised` | `#27292e` | user messages, chips, palette, hover toolbars |
| `border` | `#303238` | card and panel hairlines |
| `border_strong` | `#3e4148` | controls, toolbar outlines |
| `text` | `#e8e9eb` | primary text |
| `text_muted` | `#a9adb4` | secondary text, done state, notices |
| `text_faint` | `#8c9098` | hints, idle state (≥4.5:1 on `surface`) |
| `accent` | `#cfd2d7` | controls, links, focus (a light neutral) |
| `selection` | `#e8e9eb` | the selected card's outline (neutral) |
| `grid` | white at 9% | canvas dots |
| running | `#5b9cff` | working: the only blue |
| needs you | `#f5a524` (blocked `#f59324`) | the only warm colour |
| failed | `#f26b6b` | the only red |
| done | `#a9adb4` | quiet: not a hue |
| diff added | `#6fcf8f` | added lines (diffs only) |
| swarm areas | blue / violet / teal / rose at 4–4.5% | section tints, cycled per swarm |

### Light (Settings → General → Appearance)

The same rules in daylight (`Theme::light`): `background` `#edeef0`,
`surface` `#ffffff`, `surface_raised` `#f2f3f5`, `border` `#dcdee2`,
`border_strong` `#c4c7cd`, `text` `#1b1c20`, `text_muted` `#555a63`,
`text_faint` `#666b74`, `accent` `#33363c`, grid black at 10%. State hues
go deeper to read on white: running `#2563d9`, needs you `#a86400` (ochre:
amber can't be bright and legible), failed `#c42a31`, diff added
`#1a7f45`. Swarm areas at 4.5–5%. Terminals switch to a light ANSI palette.
A test holds every text and state colour to 4.5:1 (amber 3:1) on every
surface in both themes. "Match system" follows macOS as it changes; the
window's title bar is macOS's own and follows the system.

## Rules

- **Only state is coloured.** Blue means working (and nothing else: buttons,
  links and focus use the neutral accent), amber means "needs you", red
  means failed. Everything else (done, idle, chrome, notices, status-bar
  messages, label chips, the "started →" arcs between sessions, named at
  every zoom) is a neutral. A swarm's loop row says "↺ Loop: …".
- **One elevation per element.** Cards are a 1px hairline (state-coloured
  when working or needing you; 2px neutral when selected), radius 12, no
  shadow and no glow. Overlays that float (palette, review, asides) take the
  raised surface. No zero-offset coloured halos anywhere.
- **The canvas.** A world-space dot grid (1.5px dots on a 24-unit lattice,
  doubling as you zoom out so dots stay 16–32px apart); Settings → Canvas
  "Canvas grid". Each outermost swarm sits on a flat, rounded section area
  of its tint ("Swarm areas").
- **Jumps land in context.** ⌘J (or any jump to a branch) frames the
  branch together with as much of its swarm's top-left as fits, its name
  and loop row first, near the top of the window; never mid-board under a
  loop row nobody can place.
- **Headers name themselves.** A swarm has one title row (name, labels,
  goal) and its loop row; a worktree inside it is a small muted label (⎇
  name, count; the path on hover). Each session's first card carries the
  session: its title, with the worktree, labels, model, context and cost on
  a second line. No card header is ever blank.
- **The tree is legible.** Parent-to-fork connectors are the brightest
  neutral line on the canvas; a working branch lights its own in blue.
- **Three honest zoom bands**, never a blurry miniature between them:
  far (< `FAR_ZOOM` 22%) branches are dots joined by lines, sized by output;
  middle (< `LOD_ZOOM` 65%) dots gain name (two lines, broken between
  words, when it's long and there's room), state and latest line; a
  session's title dot is its first branch's own state, as up close; a
  swarm's area grows to hold its titles, and a terminal gets room for its
  three-line caption; near
  shows full cards. Card headers never draw text under 9px on screen.
- **Zoomed out, names drop rather than shrink** (`labels.rs`). Each name
  has whole forms, longest first: one line, two lines (broken at its
  " · "), the part before " · ", a path's last segments ("…/tokens").
  Labels are placed by importance (needs you, selected, failed, running,
  idle, done). Every name first holds its shortest whole form, then
  each grows, in that order (what needs you first), into the longest that
  keeps 2px clear of every other label and star (a name for everyone
  beats one long name, even a needs-you one); with none left it's hidden and shown whole on hover. A
  branch's state word is reserved before any name; a session's label
  chips come last, only where they cost no neighbour its name. Widths are
  measured from the font, never guessed. A label grows back to a longer
  form only with 6px to spare, so zooming doesn't flicker. Latest-words
  excerpts are the one thing cut with "…" (they're a glimpse, not a name).
  A calm state word leaves with its name (alone it read as a neighbour's);
  needs-you and failed keep theirs, and far out (dots only) they carry
  their branch's name above the word. Full size, a card header's model
  always reads short ("opus 5.5", the full id on hover; one model, one
  name on every card) and drops when crowded; the meter's word "context"
  gives way before it.
- **The window's chrome follows the theme.** The appearance setting sets
  macOS's own title bar too; "Match system" leaves it to the system.
- **Hover actions float.** A card header's actions (ask, changes, pin,
  summarize) appear on hover as a small raised toolbar just above the
  card's top-right edge, never over the name they act on. Hidden, they're
  not there at all (no clicks); the strip above the card and the header
  are one hover zone, so the pointer can move up onto them. A fork's title row is its name's: its
  context meter shows there only once it's filling (80%+).
- **Headers are handles.** A session's header (its first card's, or a
  terminal's) shows the open hand; dragging it moves the session within its
  group or into another swarm (or ⌘⌥↑/↓ for the selected one; ⌘Z takes a
  move or pin back). On hover a faint grip shows in the header's left
  margin, and a real board says it once (a tip, the first time it has two
  sessions). Where it would land is a 3px accent line,
  with a raised chip by the pointer saying what happens (or why it can't:
  a session stays in its worktree). Zoomed out, the band its title floats
  in is the handle. Auto-layout still places everything; the drag only
  changes the order it follows. A pinned session leads its group and says
  "pinned" (faint) after its title.
- **The top bar says what it costs** (the board's total, by swarm on hover)
  and names an adapter update as a quiet "update" link beside the agent,
  never a sentence across the bar.
- **Only change moves.** New output sends one small dot down the branch's
  connection; a branch that needs you pulses its ring. A still board means
  nothing is happening. The launch intro is off by default (Settings →
  Canvas → "Intro animation").
- **Working time shows.** A working branch lights its connection back
  toward its parent, a fifth at once and all of it after five minutes; its
  header says "running · 4m" from a minute in. "done · 4m ago" comes from
  when the agent last wrote, saved with the board.
- **Findable.** Off-screen branches that need you are amber markers pinned
  to the screen edge; click to fly there.
- **Type.** UI face Helvetica Neue (no optical sizing, so layout's wrapping
  is exact); the mono face is picked from the installed monospace families.
  Roles at 100%: group 16 medium, session 14 medium, branch 12, status and
  meta 11, nothing under 10.
- **Diffs.** Review diffs colour code by file type (`syntax.rs`) on a
  tinted line background for added and removed lines.

## Website (`site/`)

The project site (Zola; landing page and docs) wears the app's world at
page scale: the same graphite and light tokens, hairline borders, and colour
only for state. Where it differs, and why:

- **Type.** Hanken Grotesk for words (a plain grotesque near the app's
  Helvetica Neue, self-hosted so every visitor gets it), Geist Mono for keys
  and code. Keycaps (`kbd`) are the recurring component: an even border and
  a soft shadow.
- **Light-mode amber and faint** are a step deeper than the app's
  (`#8a5200`, `#595e67`): on the site they sit on the grey page and swarm
  areas, not on white cards, and still need 4.5:1.
- **The hero is the board.** A scripted SVG demo of the canvas (the glance,
  ⌘J, a reply, a fork), labelled "Sample data"; far out it shows dots and
  words, close in the card, like the app. It pauses off screen and holds
  still for reduced motion. `#board=<ms>` in the URL freezes it at a beat.
