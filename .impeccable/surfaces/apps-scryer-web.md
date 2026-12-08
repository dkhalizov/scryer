---
version: 1
slug: "apps-scryer-web"
primary_target: "apps/scryer-web"
related_targets: []
---

# Scryer web app shell (Operate)

Scope: the whole authenticated web app (`apps/scryer-web`), the shell and the
shared primitives every view uses. Mode: Operate. Build path: code-led.

Audience and task: the home-lab owner checking what landed, what is stuck and
what arrives next, on desktop and phone; long settings sessions on desktop.
Constraints: fork seams only (tokens, palettes, fonts, `components/ui`);
views change only where a token cannot reach. Every palette stays selectable.

Decision process: unattended. No decision page or question tool could reach
the owner, so the assigned direction was built as rolled, without a re-roll
round. Grounded list, ranked by resonance: 1 film stock edge print and
leader; 2 repertory cinema monthly programme; 3 film archive vault labels;
4 video rental shelf (assigned); 5 scrying mirror; 6 newsprint TV listings
grid; 7 cinema marquee letters.

Challenger verdicts:
- Datamatics barcode field: declined. Kept: total neutral commitment.
- Acetate tab manual: declined. Kept: ply is the only rank.
- Boarding pass and gate board: competitive (product clarity). Alternate,
  not built; its "a change stays lit until seen" fits Activity later.
- Dark developer console: competitive (product clarity). Alternate, not
  built; it is close to the existing Graphite palette.
- Zoo guide map: declined. Kept: flat unmodulated colour.
- Character goods catalog: declined. Kept: retired prints in grayscale.

Impeccable's pick (not built): film stock edge print, rank 1. Risk: amber on
black edges toward the media-server category's familiar look.

## Direction contract

THESIS: Scryer is a video shop that runs itself. It refuses the dark SaaS
console (navy ground, indigo on everything, glowing outlines, a box around
every block) and states what each title is doing the way a rental shelf did:
with flat coloured stickers on black cases.

OWN-WORLD: Cassette black (warm neutral, not navy) and label white are the
only neutral family. One accent, sticker yellow, marks the primary action,
the current place and counts. State uses the dot-sticker sheet: red, orange,
green, blue, flat. Headings in a semi-condensed grotesk like a spine label,
UI text in a workhorse sans, tabular figures. Panels separate by a fill step
and one hairline, no glow, no gradient, no glass.
- Raise from Datamatics: every neutral is a mix of cassette black and label
  white; no blue-grey family survives.
- Raise from the acetate manual: three plies only, ground, shelf, overlay;
  only overlays cast a shadow.
- Raise from the zoo map: flat fills everywhere in the chrome; no gradients.
- Raise from the character catalog: unmonitored titles print in grayscale.

STORY: The owner opens Scryer and reads state before anything else: yellow
stickers count what waits, red and orange stickers mark what failed or
stalled, and nothing else competes for colour.

FIRST VIEWPORT: Dashboard. Left rail on the shelf ply, groups in small
labels, the current item a filled row with a yellow icon (no stripe); counts
as round yellow stickers. Top bar: search field as a plain sunk well, no ring until
focus. Main: greeting heading in the spine face, then health panels on the
shelf ply in a two-column grid, tables inside them flat, their status as
stickers. The primary action is the only yellow button on screen.

FORM: video rental shelf, rank 4 of 7 on the grounded list.
seed:313fa09ed599c7c9

Signature move: the shelf sticker. Every state-bearing marker (counts,
health, monitored, missing, failed) is a flat, fully round sticker with
no outline. What needs the owner is a solid sheet colour with dark ink;
healthy states are tinted.

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
