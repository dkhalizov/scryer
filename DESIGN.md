---
name: Scryer
description: Rental shelf. A self-hosted media manager that reads like a video shop running itself.
colors:
  sticker-yellow: "#f2cf3a"
  sticker-yellow-deep: "#e3bd1f"
  sticker-red: "#ec5a47"
  sticker-orange: "#f2913a"
  sticker-green: "#4cbc68"
  sticker-blue: "#4f9de6"
  sticker-ink: "#17150f"
  accent-text-light: "#735a00"
  accent-ring-light: "#a88500"
  cassette-ground: "#121110"
  cassette-shelf: "#1a1917"
  cassette-overlay: "#201e1b"
  cassette-hover: "#252320"
  cassette-well: "#0e0d0c"
  cassette-hairline: "#2a2824"
  cassette-hairline-strong: "#34322d"
  cassette-input-line: "#403c36"
  label-ink: "#f4f1ea"
  label-body: "#e7e3da"
  label-muted: "#a39c8f"
  label-faint: "#8c8579"
  stock-ground: "#f3f1ec"
  stock-shelf: "#fbfaf7"
  stock-overlay: "#ffffff"
  stock-hover: "#e9e6df"
  stock-well: "#f6f5f1"
  stock-hairline: "#e0ddd5"
  stock-hairline-strong: "#d3cfc5"
  stock-input-line: "#c9c4b9"
  stock-ink: "#151411"
  stock-body: "#2a2824"
  stock-muted: "#5f5a52"
typography:
  heading-page:
    fontFamily: "Sofia Sans Semi Condensed, Inter Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1.5625rem"
    fontWeight: 700
    lineHeight: 1.15
    letterSpacing: "0em"
  heading-panel:
    fontFamily: "Sofia Sans Semi Condensed, Inter Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1.125rem"
    fontWeight: 600
    lineHeight: 1.2
    letterSpacing: "0em"
  body:
    fontFamily: "Inter Variable, ui-sans-serif, system-ui, -apple-system, sans-serif"
    fontSize: "0.875rem"
    fontWeight: 400
    lineHeight: 1.45
    letterSpacing: "0em"
  label:
    fontFamily: "Inter Variable, ui-sans-serif, system-ui, -apple-system, sans-serif"
    fontSize: "0.75rem"
    fontWeight: 600
    lineHeight: 1.2
    letterSpacing: "0em"
  code:
    fontFamily: "JetBrains Mono Variable, ui-monospace, SFMono-Regular, Menlo, monospace"
    fontSize: "0.8125rem"
    fontWeight: 400
    lineHeight: 1.4
    letterSpacing: "0em"
rounded:
  sm: "2px"
  md: "4px"
  lg: "6px"
  xl: "10px"
  full: "9999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
components:
  button-primary:
    backgroundColor: "{colors.sticker-yellow}"
    textColor: "{colors.sticker-ink}"
    rounded: "{rounded.md}"
    padding: "8px 16px"
    height: "36px"
  button-primary-hover:
    backgroundColor: "{colors.sticker-yellow-deep}"
  button-destructive:
    backgroundColor: "{colors.sticker-red}"
    textColor: "{colors.sticker-ink}"
    rounded: "{rounded.md}"
    height: "36px"
  sticker-count:
    backgroundColor: "{colors.sticker-yellow}"
    textColor: "{colors.sticker-ink}"
    rounded: "{rounded.full}"
    padding: "2px 8px"
  sticker-failed:
    backgroundColor: "{colors.sticker-red}"
    textColor: "{colors.sticker-ink}"
    rounded: "{rounded.full}"
    padding: "2px 8px"
  panel-dark:
    backgroundColor: "{colors.cassette-shelf}"
    textColor: "{colors.label-body}"
    rounded: "{rounded.lg}"
    padding: "16px"
  panel-light:
    backgroundColor: "{colors.stock-shelf}"
    textColor: "{colors.stock-body}"
    rounded: "{rounded.lg}"
    padding: "16px"
  input-dark:
    backgroundColor: "{colors.cassette-well}"
    textColor: "{colors.label-body}"
    rounded: "{rounded.md}"
    height: "40px"
---

# Design System: Scryer

## Overview

**Rental shelf.** Scryer is a video shop that runs itself. The old look (navy
ground, indigo on everything, glowing outlines, a box around every block) is
gone. The library now reads the way a rental shelf did: black cases, white
labels, and small flat coloured stickers that say what each title is doing.

This is an Operate surface. The world lends only type, palette, density and
one signature move. Layout, navigation and controls stay the standard web
ones: side rail, top bar, tables, tabs, selects, dialogs. Someone who has used
any *arr tool should know where everything is before they notice the world.

Classic, the default palette, follows the light or dark preference: cassette
black in dark, label stock in light. The seven other palettes stay selectable
and keep their own colours; the state colours and the sticker rule apply to
all of them.

The tokens live in `apps/scryer-web/app/globals.css` (`:root` for light
Classic, `.dark` for dark). Fixed palettes override them in
`app/palettes.css`. Token names (`--scry-*`, shadcn names) are kept from
upstream; only values changed. Add new tokens next to their family, never
rename one.

## Colors

### Primary

**Sticker yellow** (`--scry-accent`, `#f2cf3a`) is the one accent. It is a
fill, never an ink on a light ground. It marks:

- the primary action (one per view, ideally),
- counts that wait for the owner (sidebar badges, `Badge tone="accent"`),
- the current selection in a segmented control or toggle group,
- the focus ring in dark mode.

On light grounds, text and icons that ask for the primary colour render in
`--scry-accent-text` (`#735a00`); a rule at the end of `globals.css` does this
for `text-primary`, `hover:text-primary` and `caret-primary`. Anything on a
yellow fill uses `--primary-foreground` (sticker ink), never white.

### Sticker sheet (state)

| State | Solid (sticker) | Ink on solid | Text on ground (light / dark) |
|---|---|---|---|
| danger, failed | `--scry-danger-solid` `#ec5a47` | sticker ink | `#a3271a` / `#ffa597` |
| warning, stalled | `--scry-warning-solid` `#f2913a` | sticker ink | `#8f4a08` / `#ffc792` |
| success, healthy | `--scry-success-solid` `#4cbc68` | sticker ink | `#1c6633` / `#a9e7b8` |
| info | `--scry-info-solid` `#4f9de6` | sticker ink | `#19568f` / `#b6d9f8` |

The solids are the same in both modes. Every `-on-solid` token is sticker ink
(`#17150f`). `-bg` and `-border` tokens are 10-20% and 35-60% tints of the
state hue for alert bands and tinted chips.

Warning is orange, not amber, so it never reads as the yellow accent.

### Facets

Movie teal `#2bb3a0`, series blue `#4f9de6`, anime pink `#d9609a`. Facets
identify the catalog a title belongs to. They are flat fills; the
`--scry-facet-*-grad` tokens are kept for compatibility but resolve to a flat
colour.

### Neutral

One family only: cassette black to label white. No blue-grey or slate value
survives in Classic.

| Role | Dark | Light | Token |
|---|---|---|---|
| ground | `#121110` | `#f3f1ec` | `--background`, `--scry-bg` |
| shelf (panels) | `#1a1917` | `#fbfaf7` | `--card`, `--scry-card2` |
| rail | `#161513` | `#eceae4` | `--sidebar`, `--scry-side1` |
| overlay | `#201e1b` | `#ffffff` | `--popover` |
| well (inputs) | `#0e0d0c` | `#f6f5f1` | `--field`, `--scry-inset` |
| hover | `#252320` | `#e9e6df` | `--scry-hover` |
| current place | ink 10% over shelf | same | `--scry-nav-active-bg` |
| hairline | `#2a2824` | `#e0ddd5` | `--border-color`, `--scry-border` |
| strong line | `#34322d` | `#d3cfc5` | `--scry-border2` |
| input line | `#403c36` | `#c9c4b9` | `--input`, `--scry-binput` |
| ink | `#f4f1ea` | `#151411` | `--scry-ink`, `--scry-ink2` |
| body | `#e7e3da` | `#2a2824` | `--foreground`, `--scry-body` |
| muted | `#a39c8f` | `#5f5a52` | `--muted-foreground`, `--scry-muted` |
| faint | `#8c8579` | `#736e65` | `--scry-faint` (decoration and hints only) |

### Named Rules

**The fill rule.** Yellow is a fill. Text in yellow appears only on the
cassette-black ground.

**The state-first rule.** Solid stickers are for what needs the owner:
failed, stalled, waiting. Healthy and informational states are tinted, so a
red sticker in a column of green text is the first thing the eye finds.

**The one-family rule.** Every neutral is a mix of cassette black and label
white. A new grey is a bug.

## Typography

Two voices and a code face:

- **Spine face**, Sofia Sans Semi Condensed (OFL, self-hosted in
  `app/fonts/`, Latin and Cyrillic): every `h1`-`h6` through the base layer.
  The CSS variable keeps its upstream name, `--font-space-grotesk`.
- **UI face**, Inter Variable (`--font-inter`): body, labels, buttons, tables,
  data. Tabular figures (`tabular-nums`) for every count, size and time.
- **Code face**, JetBrains Mono (`--font-code`): paths, release names, logs,
  code. Never as decoration.

### Hierarchy

| Role | Face | Size / weight |
|---|---|---|
| Page title | spine | 25px / 700 |
| Panel title | spine | 18px / 600 |
| Body | Inter | 14px / 400 |
| Table header, label | Inter | 12px / 600, muted |
| Sticker | Inter | 12px / 600, tabular |
| Code | JetBrains Mono | 13px / 400 |

The scale steps by about 1.2. Sizes are fixed rem, never fluid.

### Named Rules

**The label rule.** Spine face for headings only. Never set buttons, labels,
table cells or numbers in it.

## Layout

Standard shell: left rail (groups, items, counts), top bar (search, user),
content on the ground. Content panels sit in a grid with 12px or 16px gaps.
Dense where the owner works (tables, settings), calmer on posters and title
pages. Spacing steps: 4, 8, 12, 16, 24px. More space above a heading than
below it.

## Elevation & Depth

Three plies and no others:

1. **Ground**: the page.
2. **Shelf**: panels and the rail. A fill step plus one hairline. No shadow.
3. **Overlay**: dialogs, sheets, selects, popovers, toasts, the search panel.
   The only ply with a shadow, `--scry-overlay-shadow`.

### Shadow Vocabulary

- `--scry-overlay-shadow` dark: `0 16px 40px -8px rgba(0,0,0,0.6), 0 2px 8px rgba(0,0,0,0.35)`.
- `--scry-overlay-shadow` light: `0 12px 32px -8px rgba(23,21,15,0.22), 0 2px 6px rgba(23,21,15,0.08)`.
- Dialog scrim: `rgba(10,9,8,0.62)`, no blur.

### Named Rules

**The flat rule.** No gradients, sheen, glass, backdrop blur or inset
highlights in the chrome. A card inside a card loses its border and fill
(rule in `globals.css`); it is a section, not a second box.

## Shapes

`--radius` is 6px. Buttons, inputs and selects use 4px (`rounded-md`),
panels and overlays 6px (`rounded-lg`), checkboxes 3px. Stickers and switches
are fully round. Nothing else is round.

## Components

### Buttons

- **Primary**: sticker yellow, sticker ink, 600 weight, 4px radius; hover
  deepens to `#e3bd1f`; focus ring yellow (dark) or `#a88500` (light) with a
  2px offset.
- **Destructive**: sticker red fill, sticker ink. Used for the confirming
  action inside a dialog, never as a row action.
- **Outline**: transparent, strong line, ink text; hover fills with hover
  grey.
- **Secondary**: chip fill, no border.
- **Ghost**: muted text, hover fill.
- **Row and toolbar icon actions** (`IconButton`, `TextActionButton`, tones in
  `lib/utils/action-button-styles.ts`): a quiet chip at rest. Colour only
  where the action carries meaning (search blue, automatic green). **Delete**
  is a bare red icon with no fill until hover or focus.

### Stickers (signature)

`Badge` is the sticker: fully round, no border, 12px 600 tabular.

- `accent`: yellow with ink (counts that wait).
- `negative`, `warning`: solid red or orange with ink (needs the owner).
- `positive`, `info`: tinted with dark text (healthy, informational).
- `neutral`: chip fill, secondary text (quality tiers, tags).

Sidebar counts use `bg-primary` and are yellow stickers automatically.

### Cards / Containers

`Card` is a shelf panel: 6px radius, hairline, shelf fill, 16px padding, no
shadow. `CardTitle` is the spine face at 18px. Prefer one panel per job;
inside a panel, separate with space or a hairline, not another box.

### Inputs / Fields

Input, textarea and select trigger share one look: the well fill, the input
line, 4px radius, 40px tall (selects follow their size prop). Hover darkens
the line; focus turns it to the ring colour with a soft yellow ring. Invalid
uses danger line and ring.

### Navigation

Rail items are plain rows. The current item has the `--scry-nav-active-bg`
fill, 600 weight, ink text and a yellow icon (dark) or ochre icon (light). No
stripe, no gradient, no outline. Tabs are a segmented control on the well:
the active tab takes the current-place fill and ink, never a state colour.

### Switch and checkbox

Switch on: success green track. Off: input-line grey (off is not an error).
Label-white thumb. Checkbox checked: yellow fill, ink check.

### Tables

Header row on the shelf fill, 12px 600 muted labels, a strong line below.
Rows separate by hairlines; hover is the hover fill across the whole row;
selected rows take a 14% yellow tint, no stripe.

## Do's and Don'ts

### Do:

- Use tokens (`--scry-*`, shadcn names) in every view; add a token rather than
  a literal.
- Put state in stickers, and keep healthy states quiet.
- Keep one primary (yellow) button per view.
- Show unmonitored titles in grayscale (the "retired" print), not just faded.
- Check both modes and at least one fixed palette after a change.

### Don't:

- Don't use navy, indigo, violet or blue-grey neutrals in Classic.
- Don't draw gradients, glass, glow outlines, inset highlights or lifted hover
  shadows.
- Don't box a box: no card in a card, no bordered tile around a page icon.
- Don't use a coloured border-left or inset stripe to mark selection.
- Don't put white text on a sticker or yellow text on a light ground.
- Don't use state colours for neutral meaning (an active tab is not
  "success", a switched-off toggle is not "danger").
- Don't use a kicker or eyebrow label above a heading.
