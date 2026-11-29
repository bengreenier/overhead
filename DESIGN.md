# Design: Long Exposure

The board is the night sky photographed over time: agents are stars, and
what they just did is the light they leave behind. Chosen 2026-11-25 from the
user's "galaxy of thoughts / neurons" brief (see PRODUCT.md). Tokens live in
`crates/overhead_app/src/theme.rs`; canvas rendering in `canvas.rs`.

## Rules

- **One warm colour.** Amber (`#ffb547`, blocked `#ffa04d`) means "needs
  you" and nothing else is warm. Running is cyan `#7fd4ff`, failed is red
  `#ff6b6b`, done is quiet starlight `#cdd6f0`, idle is faint.
- **Only change moves.** New output sends one spark down the branch's
  connection (`SPARK_SECS`); needs-you pulses. A still sky means nothing is
  happening. No ambient animation.
- **Three honest zoom bands**, never a blurry miniature between them:
  - *Far* (< `FAR_ZOOM` 22%): swarm names, nebulae, branches as stars
    (size = output, colour = state) joined by constellation lines; terminals
    are single stars.
  - *Middle* (< `LOD_ZOOM` 45%): stars gain name, state and latest line;
    session titles float with a glowing dot. Screen-size text (`LOD_TEXT`).
  - *Near*: full cards on the sky. Agent sessions are a floating title over
    their branch cards (no box); terminals keep a solid card.
- **Cards stay crisp.** Solid `surface` cards; no glow or haze over text.
  Working and waiting cards give off a soft light of their status colour;
  finished cards are quiet. Selection is a neutral light outline.
- **The galaxy is always findable.** Off-screen branches that need you are
  amber beacons pinned to the screen edge; click to fly there.
- **Background.** `#070a14` sky, a two-layer parallax starfield (the
  "Background stars" setting), a soft nebula per swarm (blurred shadow; gpui
  has no radial gradient).
- **Type.** System UI sans; roles at 100%: group 16 medium, session 14
  medium, branch 12, status/meta 11, nothing under 10. Every text colour is
  ≥ 5.6:1 on every surface.

- **Opening: released from a black hole.** On launch a black circle inside
  a soft, breathing ring of light (an Einstein ring; a blurred shadow, no
  gradients in gpui) holds at the middle of the view while the agent
  starts (at least 0.8s). Then the galaxy is released over 1.6s: stars
  leave the ring as short lensed arcs, become themselves and unwind to
  where they live (decelerating, nearer stars first), the hole shrinks
  away, connection lines draw in, then swarm areas and titles. The demo
  board (nothing to wait for) gets a 0.7s quarter-turn unwind with no hole.
  Every star finishes exactly where it lives; any key, click or scroll
  skips; Settings → Canvas → "Intro animation" turns it off. The black
  hole's look was chosen by the user ("omniscient circle") over a
  realistic edge-on accretion disk — keep it a circle.

- **Long exposure.** A working branch lights its connection from itself
  back toward its parent: a fifth at once, all of it after five minutes of
  running, so how long it has worked shows as trail length. Its header
  says so too ("running · 4m", from a minute in).
- **Ages.** "done · 4m ago" comes from when the agent last wrote on that
  branch, saved with the board, so ages outlast a restart.
