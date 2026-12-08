---
version: 1
slug: "site-templates-index-html"
primary_target: "site/templates/index.html"
related_targets: []
---

# Surface: project website (landing + docs)

Scope: site/ (Zola). Landing at / is Persuade; /docs/ is Read.
Audience: developers who run coding agents (Claude Code and other ACP agents) and juggle several at once.
Job: understand overhead in one viewport, download it (GitHub Releases, being set up), then learn it in the docs.
Proof/content: README facts only. No invented users, quotes or numbers. The hero canvas is demo data, labelled as such.
Constraints: no Node anywhere in the site toolchain or copy; Zola only; self-hosted fonts; dark is the scene (developers at a desk beside a dark editor), light honoured via prefers-color-scheme.

## Direction contract
THESIS: The page *is* the board. Refuses the category hero (headline over a static screenshot in a fake window) by running a live, labelled demo of the canvas: the glance, ⌘J, a reply, a fork.
OWN-WORLD: The app's world. Graphite ground (#16171a), hairline borders, cards #1f2024; colour only means state: blue running, amber needs you, red failed, finished neutral. Geist for words, Geist Mono for keys and code; keycaps as the recurring component.
STORY: Visitor sees many agents at once, sees which one needs them, watches one key take them there, believes it's real and native, downloads; docs answer how.
FIRST VIEWPORT: Left third: lowercase "overhead" wordmark, "Mission control for coding agents.", one line of what it does, Download for macOS (primary), Read the docs; "or build from source". Right two thirds, full height: the live board in an app-window frame, zooming between overview and card on a loop, keycap overlay "⌘J".
FORM: Vite-style site (landing + docs with sidebar) pinned by the user. seed: none (pinned) "a vite-like site … part flashy landing page, part docs", "Live canvas in the page".
FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
