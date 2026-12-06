---
version: 1
slug: "crates-overhead-app-src-canvas-rs"
primary_target: "crates/overhead_app/src/canvas.rs"
related_targets: ["crates/overhead_app/src/workspace.rs","crates/overhead_app/src/theme.rs"]
---

Scope: the whole overhead app window (canvas, top bar, composer, panels, overlays). Visitor mode: Operate.

Audience and job: a developer watching several coding agents; the glance (who works, who needs you, what each produced), a brief jump in, out.

Constraints: native gpui, macOS; no custom shaders; text wrapping measured in layout (Helvetica Neue UI face, mono for code); status colours keep their meanings.

## Direction contract

THESIS: overhead looks like a first-party dark developer tool: the canvas is a calm graphite workspace where only state carries colour. It refuses the themed sky (stars, nebulae, glows) the board used to wear.

OWN-WORLD: graphite neutrals (canvas, panel, raised), hairline borders, 8px card radius, soft neutral drop shadows; one blue accent that is also "running"; amber only for needs-you, red only for failed; done reads neutral. A faint dot grid on the canvas. Swarms are flat, labelled section areas.

STORY: at a glance the visitor sees which cards are blue (working), amber (needs you) or red (failed); everything else is quiet. They select, reply, steer, review, and leave.

FIRST VIEWPORT: top bar (repo, counts, needs-you chip, agent status, grouping, zoom, ⌘K) over a dot-grid canvas of section areas holding session titles and branch cards; the docked composer at the bottom is the primary action.

FORM: category standard (canon), chosen over the roll; craft bar Zed and Raycast. seed:9b4e3f4ddfae2f49 (canon taken).

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
