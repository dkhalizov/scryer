# Product

<!-- impeccable:product-schema 1 -->

Written without an interview: the init round had no answer channel (an
unattended workflow agent wrote it from the repository and the owner's brief).
Facts marked *(inferred)* came from the code or the brief, not from the owner.

## Platform

web

## Users

One technical owner of a home lab. Scryer replaces the *arr stack (series,
movies, indexers, subtitles, requests, cleanup rules); one download client
stays beside it. The owner reads Scryer daily on a desktop browser and on a
phone, usually to answer three questions: did last night's downloads land,
is anything stuck or failing, and what arrives next. Single user: nobody
else uses it (owner, 2026-12-19); the requests and users views stay but are
not a household workflow.

## Product Purpose

A self-hosted media manager: it watches a movie, series and anime library,
searches indexers, sends releases to a download client, imports and renames
finished files, fetches subtitles, and runs cleanup rules. Success is a
library that keeps itself in order, and an owner who can see at a glance
where it is not.

## Positioning

One process and one interface for the whole acquisition chain, from
watchlist to cleanup, instead of five apps with five UIs. The fork adds a
parity net that checks each behaviour against the apps it replaces.

## Operating Context

- Runs in a home media stack on Kubernetes; the web app is served by the
  same binary (`apps/scryer-web`, React + Vite + Tailwind, GraphQL).
- Desktop: long sessions in settings, rules and tables. Phone: quick checks
  of activity, calendar and requests, often in the evening *(inferred)*.
- The library is the owner's real collection; actions that delete or import
  are consequential.

## Capabilities and Constraints

- Areas: dashboard, catalogs (movies, series, anime), title detail pages,
  discovery and requests, wanted, calendar, lists, activity, subtitles,
  rules, post-processing, integrations (indexers, download clients, media
  servers, notifications), settings (quality profiles, naming, users,
  plugins), system.
- Eight colour palettes are user-selectable (`lib/palettes.ts`); Classic is
  the default and follows the light/dark preference.
- Fork constraint: the redesign (P93) replaced the shell, Home, Library,
  Calendar and the title page outright. Beyond those, keep changes at seams
  (tokens, palettes, fonts, `components/ui` and the title-page primitives) so
  upstream fixes still cherry-pick; Settings keeps its full section menu.
- Public repository: no real media titles, release names, or tracker and
  indexer names in code, fixtures, docs or screenshots.

## Brand Commitments

- Name: Scryer. Existing assets: `public/scryer-logo.svg`, wordmark and
  lockup files, the animated loading mark.
- The owner rejected the incumbent look (navy and indigo, glowing outlines,
  gradient logo, every block boxed) as generic, then the rental-shelf reskin
  as still AI slop, and SaaS layouts outright: "i dont need another SaaS, im
  a single user.. so make it fun too" (2026-12-19). The redesign covers
  structure (navigation, home, screens), not only tokens.
- No metaphors (owner, 2026-12-19: "i dont need any methaphors"): no
  shelves, tickets, maps or stamps standing in for states. Plain product
  words; fun comes from type, colour and friendly copy, and the app stays
  simple: "fun, but clear ... not overcomplicated".

## Evidence on Hand

- Real library data from the owner's shadow instance, which must never
  appear in committed files or screenshots.
- No testimonials, metrics or user research exist; do not invent any.

## Product Principles

1. State first: what is broken, stuck or waiting is visible before anything
   decorative.
2. Dense where the owner works (tables, settings), calm where they browse
   (posters, title pages).
3. One vocabulary across every screen: the same control looks and behaves
   the same everywhere.
4. Destructive and library-changing actions are explicit and never styled
   like routine ones.

## Accessibility & Inclusion

No stated requirement *(inferred)*: hold WCAG AA contrast in every palette
and both modes, keyboard focus visible everywhere, reduced motion respected.
