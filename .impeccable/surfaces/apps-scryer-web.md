---
version: 1
slug: "apps-scryer-web"
primary_target: "apps/scryer-web"
related_targets: []
---

# Scryer web app (Operate)

Scope: the whole authenticated web app (`apps/scryer-web`): shell, Home,
Library, Calendar, title pages, settings, dialogs. Mode: Operate. Build
path: code-led. One user, the owner; desktop and phone.

Constraints (owner, 2026-12-19): not a SaaS layout, no metaphors, fun but
clear and simple; Settings keeps every section in its menu. Views may
change (D146/D147 lift the tokens-only rule). Real titles never in
committed files or screenshots.

Decision process: three rounds on the decision page. Round 1 (seed
c3414e4ada87c8ec) and a bolder re-roll were rejected as SaaS, then as
metaphors ("wtf is flight landed"). The owner steered to plain and simple,
picked the Bright layout with Evening as dark mode, approved a live demo.
The approved Home opened with a sentence of counts; the owner later had it
replaced by the plain title "Home" (P93).

## Direction contract

THESIS: A personal media app that shows only what needs you, what is
downloading, what arrived and what is next. It refuses the SaaS console
(sidebar of twenty items, equal boxes, dashboards of counters) and refuses
metaphor.

OWN-WORLD: Light "Bright": warm off-white ground #f7f7f4, near-black ink,
black action buttons, one bold colour per media type (movie tomato
#ff5a36, series cobalt #2f5bff, anime pink #ff4fa3), arrived green, sun
yellow for warnings. Dark "Evening": warm charcoal #161514, off-white
text, lime #c6f432 actions. Bricolage Grotesque for headings, Inter for UI.
Sections divide by space and hairlines, not boxes; posters are the main
imagery. Settings and tables use plain panels. DESIGN.md holds the details.

STORY: The owner sees what needs them, fixes it with one button, glances at
downloads and arrivals, and leaves.

FIRST VIEWPORT: Top bar: brand, four pill tabs (Home, Library, Calendar,
Settings), search, light/dark, Add. The title "Home"; beside it one warning
line for a nearly full folder. Left column: Needs you rows (media-type dot,
title, state pill, reason, one fix button), then Arrived posters. Right
column: Downloading bars, Coming up. On a phone the tabs and Add are a
bottom bar and the sections run in one column.

FORM: seed: none (pinned) — owner, 2026-12-19: "fun, but clear ... simply
and understandble version for personal use", chose Bright with Evening as
dark, "approved, implement the whole thing now. dont simplifcy settings
menu tho."

Signature move: the media colours. A title's type is one bold colour
everywhere it appears: poster tag, row dot, cover without artwork.

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
