---
name: Scryer
description: A personal media app that is fun, but clear. Bright by day, Evening after dark.
colors:
  ink: "#141414"
  lime: "#c6f432"
  tomato: "#ff5a36"
  cobalt: "#2f5bff"
  cobalt-evening: "#6f8dff"
  pink: "#ff4fa3"
  sun: "#ffd23f"
  arrived: "#34b267"
  bright-ground: "#f7f7f4"
  bright-panel: "#ffffff"
  bright-hover: "#ecebe5"
  bright-inset: "#efeee8"
  bright-line: "#e4e3dc"
  bright-line-strong: "#d6d5cd"
  bright-body: "#2b2b28"
  bright-muted: "#5f5f59"
  bright-faint: "#6b6b65"
  bright-danger-tint: "#ffe4dc"
  bright-danger-text: "#8a1f05"
  bright-warning-tint: "#fff1bd"
  bright-warning-text: "#6b4d00"
  bright-success-tint: "#dcf3e4"
  bright-success-text: "#17703d"
  bright-info-tint: "#e3e9ff"
  bright-info-text: "#2440d6"
  evening-ground: "#161514"
  evening-panel: "#201f1d"
  evening-overlay: "#24231f"
  evening-hover: "#2b2a27"
  evening-inset: "#1b1a18"
  evening-line: "#34322e"
  evening-line-strong: "#45423d"
  evening-ink: "#f4f1ea"
  evening-body: "#dedad2"
  evening-muted: "#a39f96"
  evening-faint: "#908c83"
  evening-danger-tint: "#4a2219"
  evening-danger-text: "#ffb4a1"
  evening-warning-tint: "#3d3313"
  evening-warning-text: "#ffe082"
  evening-success-tint: "#193524"
  evening-success-text: "#9fe3b8"
  evening-info-tint: "#1f2747"
  evening-info-text: "#b8c6ff"
typography:
  display:
    fontFamily: "Bricolage Grotesque Variable, Inter Variable, system-ui, sans-serif"
    fontSize: "clamp(30px, 3.3vw, 46px)"
    fontWeight: 700
    lineHeight: 1.08
    letterSpacing: "-0.03em"
  headline:
    fontFamily: "Bricolage Grotesque Variable, Inter Variable, system-ui, sans-serif"
    fontSize: "25px"
    fontWeight: 700
    letterSpacing: "-0.01em"
  section:
    fontFamily: "Bricolage Grotesque Variable, Inter Variable, system-ui, sans-serif"
    fontSize: "22px"
    fontWeight: 700
    lineHeight: 1.2
    letterSpacing: "-0.01em"
  title:
    fontFamily: "Bricolage Grotesque Variable, Inter Variable, system-ui, sans-serif"
    fontSize: "15px"
    fontWeight: 600
    lineHeight: 1.25
    letterSpacing: "-0.01em"
  body:
    fontFamily: "Inter Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "15px"
    fontWeight: 400
    lineHeight: 1.45
  control:
    fontFamily: "Inter Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "14px"
    fontWeight: 500
  label:
    fontFamily: "Inter Variable, ui-sans-serif, system-ui, sans-serif"
    fontSize: "12px"
    fontWeight: 600
  code:
    fontFamily: "JetBrains Mono Variable, ui-monospace, Menlo, monospace"
    fontSize: "13px"
    fontWeight: 400
rounded:
  sm: "6px"
  md: "8px"
  lg: "10px"
  xl: "14px"
  2xl: "18px"
  full: "9999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
  2xl: "32px"
components:
  button-primary:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.bright-panel}"
    typography: "{typography.control}"
    rounded: "{rounded.lg}"
    padding: "8px 16px"
    height: "36px"
  button-primary-evening:
    backgroundColor: "{colors.lime}"
    textColor: "{colors.ink}"
  button-outline:
    backgroundColor: "{colors.bright-panel}"
    textColor: "{colors.ink}"
    rounded: "{rounded.lg}"
    height: "36px"
  button-secondary:
    backgroundColor: "{colors.bright-hover}"
    rounded: "{rounded.lg}"
    height: "36px"
  button-destructive:
    backgroundColor: "{colors.tomato}"
    textColor: "{colors.ink}"
    rounded: "{rounded.lg}"
    height: "36px"
  button-page:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.bright-panel}"
    rounded: "{rounded.lg}"
    padding: "0 18px"
    height: "40px"
  tab-active:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.bright-ground}"
    rounded: "{rounded.full}"
    padding: "6px 14px"
  tab-active-evening:
    backgroundColor: "{colors.evening-ink}"
    textColor: "{colors.evening-ground}"
  chip:
    backgroundColor: "{colors.bright-panel}"
    textColor: "{colors.bright-body}"
    rounded: "{rounded.full}"
    padding: "0 14px"
    height: "36px"
  state-pill-problem:
    backgroundColor: "{colors.bright-danger-tint}"
    textColor: "{colors.bright-danger-text}"
    rounded: "{rounded.full}"
    padding: "2px 10px"
  media-tag-movie:
    backgroundColor: "{colors.tomato}"
    textColor: "{colors.ink}"
    rounded: "{rounded.sm}"
    padding: "4px 7px"
  media-tag-series:
    backgroundColor: "{colors.cobalt}"
    textColor: "{colors.bright-panel}"
    rounded: "{rounded.sm}"
    padding: "4px 7px"
  media-tag-anime:
    backgroundColor: "{colors.pink}"
    textColor: "{colors.ink}"
    rounded: "{rounded.sm}"
    padding: "4px 7px"
  panel:
    backgroundColor: "{colors.bright-panel}"
    textColor: "{colors.bright-body}"
    rounded: "{rounded.xl}"
    padding: "16px"
  panel-evening:
    backgroundColor: "{colors.evening-panel}"
    textColor: "{colors.evening-body}"
  input:
    backgroundColor: "{colors.bright-panel}"
    textColor: "{colors.bright-body}"
    rounded: "{rounded.lg}"
    padding: "4px 12px"
    height: "40px"
  poster:
    rounded: "{rounded.lg}"
---

# Design System: Scryer

## Overview

**Creative North Star: "Fun, but clear"**

Those are the owner's words. Scryer is a personal app for one person, on a
desktop and on a phone. It opens on what needs that person, what is
downloading, what arrived and what comes next, in plain words. The fun comes
from the type, a few bold colours and the posters. The clarity comes from a
quiet neutral ground, thin lines and one action colour.

There are two looks and both matter. Bright is the light one: warm off-white,
near-black text, black buttons. Evening is the dark one: warm charcoal,
off-white text, lime buttons. They share the same layout, shapes and type.

Pages for browsing (Home, Library, Calendar, title pages) are calm and led by
pictures. Settings, tables and rules are dense and use standard controls,
because that is where the work happens. The owner rejected two things
outright: a business dashboard of equal boxes and counters, and metaphors in
place of plain words.

**Key Characteristics:**

- Two looks, Bright and Evening, from one set of tokens.
- One action colour: near-black in Bright, lime in Evening.
- One bold colour per media type: tomato, cobalt, pink.
- Space and thin lines divide sections, not boxes.
- Posters are the main pictures. Everything else is flat.

The tokens live in `apps/scryer-web/app/globals.css`: `:root` is Bright,
`.dark` is Evening. `app/palettes.css` holds the seven other palettes the
owner can pick; they change neutrals and the action colour and keep the state
and media colours. Home, Library and Calendar read the same tokens through
`components/views/home/home.css`; the title page adds `app/title-page.css`.
Some token names are older than their values: `--scry-sticker-*` are the solid
state colours and `--font-space-grotesk` holds Bricolage Grotesque. Keep the
names and change only values.

## Colors

Warm neutrals carry the page, and a few saturated colours each have one job.

### Primary

- **Ink** (`--primary` in Bright): the main button, the selected switch and
  checkbox, the focus ring, headings.
- **Lime** (`--primary` in Evening): the same jobs after dark, and also links
  and the icon of the current menu entry (`--scry-accent-text`). Text on lime
  is always ink.

### Secondary

The media colours say what a title is, on poster tags, dots and covers
without artwork.

- **Tomato**: movies.
- **Cobalt**: series. Evening uses the lighter cobalt so it stays readable on
  charcoal, and its text turns dark.
- **Pink**: anime.

### Tertiary

State colours. Each has a solid, a tint for the background of a pill or a
band, and a text colour made for that tint.

- **Problem** (tomato family, `--scry-danger-*`): failed, stuck, not found,
  and actions that delete.
- **Warning** (sun, `--scry-warning-*`): waiting, nearly full, queued.
- **Arrived** (green, `--scry-success-*`): on disk, healthy, on.
- **Info** (cobalt family, `--scry-info-*`): grabbed, an update is available.

### Neutral

- **Ground** (`--background`): the page, the menu and the top bar.
- **Panel** (`--card`): cards, tables, inputs in Bright, the phone's bottom
  bar.
- **Overlay** (`--popover`): dialogs, menus, toasts. White in Bright, one step
  lighter than a panel in Evening.
- **Inset** (`--scry-inset`): the track behind tabs and toggle groups; inputs
  in Evening.
- **Hover** (`--scry-hover`, `--scry-chip`): hover fills and quiet buttons.
- **Line** (`--border-color`) and **strong line** (`--input`): section and row
  lines; the edges of inputs. Outline buttons use `--scry-border2`, one step
  quieter in Evening.
- **Body**, **muted** and **faint** text: reading text, secondary text, hints
  and the edges of controls that are off.

### Named Rules

**The One Action Rule.** Only the action a page wants from you wears the
primary colour. Everything beside it is outline, quiet or a link.

**The Media Colour Rule.** Tomato, cobalt and pink on a tag, a dot or a cover
mean movie, series and anime, never decoration.

**The Tint Rule.** A state is a tint with dark text of the same hue in Bright,
and a deep tint with light text in Evening. Solid state colours are for bars,
small marks and the button that confirms a delete.

## Typography

**Display Font:** Bricolage Grotesque (with Inter)
**Body Font:** Inter (with the system sans)
**Label/Mono Font:** JetBrains Mono, for paths, release names, sizes and logs

**Character:** Bricolage is friendly and a little uneven, so headings have a
voice. Inter stays out of the way everywhere else.

### Hierarchy

- **Display** (700, fluid from 30px to 46px, 1.08): the page title on Home,
  Library and Calendar, set slightly narrow. A title page uses the same voice
  at 800, from 28px to 42px.
- **Headline** (700, 25px): the page title in Settings and on every working
  page.
- **Section** (700, 22px): sections on Home and Calendar. A row title in them
  is 17px.
- **Title** (600, 15px): the heading of a panel.
- **Body** (400, 15px on browsing pages, 14px in Settings and tables): keep
  prose under 75 characters a line.
- **Label** (600, 12px): table headers, pills, hints. Do not go below 11px.
- **Code** (400, 13px): JetBrains Mono.

### Named Rules

**The Heading Voice Rule.** Bricolage is for headings, titles and covers
without artwork. Buttons, labels and numbers are Inter.

**The Steady Number Rule.** Counts, sizes and times use tabular figures, so
they do not jump when they change.

## Layout

The top bar holds four places (Home, Library, Calendar, Settings), search, the
light and dark switch and Add. Below 1024px the four places move to a bottom
bar with Add in the middle.

Settings and every page reached from it show the full menu on the left from
1280px. Below that the menu is a drawer, and one bar at the top names the
group and the page. The breadcrumb shows only where that bar does not.
Settings keeps every section in its menu; nothing is merged or hidden.

Browsing pages share one left edge: a gutter from 16px to 48px, centred in
1560px on wide screens. Home has two columns and becomes one below 900px, in
the order title, needs you, downloading, arrived, coming up. Posters fill the
width in columns of at least 150px, or 128px on Home.

Spacing steps are 4, 8, 12, 16, 24 and 32px. Rows sit close together; sections
have 32px between them.

A table keeps its columns and scrolls sideways when it runs out of room. Below
1280px its Actions column stays pinned to the right edge with a line beside
it. The filters next to a catalog table start closed when the table does not
fit beside them. A row of tabs that does not fit scrolls, with the open tab in
view.

## Elevation & Depth

Flat. Depth comes from two fills and one line: ground, then panel with a line
around it. Only what floats above the page has a shadow.

### Shadow Vocabulary

- **Overlay, Bright** (`0 16px 40px -12px rgba(20,20,20,0.22), 0 2px 6px rgba(20,20,20,0.06)`):
  dialogs, menus, search results, toasts (`--scry-overlay-shadow`).
- **Overlay, Evening** (`0 16px 40px -8px rgba(0,0,0,0.6), 0 2px 8px rgba(0,0,0,0.35)`):
  the same, after dark.
- **Title page poster** (a 1px ring and `0 18px 40px -18px rgb(0 0 0 / 0.45)`):
  the one picture that lies over another.

### Named Rules

**The Flat Rule.** No gradients, glow or glass on panels and controls. A fade
has one job: it joins a picture or a scrolling row to the page.

## Shapes

Corners are soft and get rounder with size: 8px for small buttons, 10px for
buttons, inputs and posters, 14px for panels, 18px for dialogs. Tags on
posters are 6px. Tabs, filter chips, state pills, switches and progress bars
are fully round. Lines are 1px. Nothing has a thick coloured edge.

## Components

### Buttons

- **Shape:** softly rounded (10px), 36px high; 40px on Home and in the top
  bar.
- **Primary:** ink with white text, or lime with ink text, weight 600.
- **Hover / Focus:** the fill shifts a step; focus is a 2px ring in the action
  colour with a gap of 2px.
- **Outline:** panel fill and a strong line, for the action beside the primary
  one.
- **Secondary and ghost:** a quiet fill, or none until hover.
- **Destructive:** solid tomato with ink text, only to confirm a delete.
- **Row actions:** 36px icon buttons with a quiet fill; colour only where the
  action has a meaning (search, automatic, on). Delete is a red icon without a
  fill until hover or focus.

### Chips

- **Filter chips:** round, panel fill, thin line, 36px high. The chosen one is
  filled with the text colour; a count sits beside the label.
- **State pills:** a tint with text of the same hue, 12px or 13px. Working
  pages may add a thin line of that hue.
- **Media tags:** solid media colour in the top left corner of a poster.

### Cards / Containers

- **Corner Style:** 14px.
- **Background:** panel.
- **Shadow Strategy:** none.
- **Border:** one thin line.
- **Internal Padding:** 16px.

Use a panel in Settings and for tables. Home, Library and Calendar have none;
their sections start with a heading and a line.

### Inputs / Fields

- **Style:** white in Bright, darker than the panel in Evening, a strong line,
  10px corners, 40px high.
- **Focus:** the line and a ring in the action colour.
- **Error / Disabled:** a problem-coloured line and ring; half opacity.

### Switch and checkbox

On is filled with the action colour. Off is an empty shape with a faint edge
and, in the switch, a faint thumb, so on and off differ in fill as well as
position.

### Navigation

- **Top tabs:** 15px, weight 600, muted; the current one is a filled pill in
  the text colour.
- **Menu:** plain rows under group names; the current row has a light fill,
  weight 600 and an icon in the action colour.
- **Page tabs:** pills on an inset track, the open one filled.
- **Phone:** bottom bar with icon and label; the current one is in the text
  colour.

### Poster

Two by three, 10px corners, media tag in the top left corner, name and one
quiet line below. Without artwork the name is set large in Bricolage on the
media colour. A title that is not being watched is grey and faded.

### Rows on Home

A coloured dot, the title in Bricolage, a state pill, one sentence with the
reason, and on the right one button that fixes it. Thin lines separate rows.

### Motion

Colours change in 150 to 200ms, and overlays fade and grow slightly in 200ms.
Loading marks wait 400ms before they appear. Pages do not animate in. Reduced
motion is respected.

## Do's and Don'ts

### Do:

- **Do** check every change in Bright and Evening, on a desktop and at 390px.
- **Do** use the tokens; put a new one next to its family.
- **Do** give a problem one sentence of reason and one button that fixes it.
- **Do** write plain product words: "Not found yet", "Waiting to start".
- **Do** keep row actions reachable on a phone: pin them or stack the row.
- **Do** keep the focus ring visible on every control.

### Don't:

- **Don't** build pages from equal boxes, big counters or a card inside a
  card.
- **Don't** use metaphors for states or places.
- **Don't** put white text on tomato, pink, sun or lime.
- **Don't** use a media colour or a state colour as decoration.
- **Don't** use gradients, glow or glass on panels and controls.
- **Don't** put a small label above a heading.
- **Don't** hide or merge entries of the Settings menu.
