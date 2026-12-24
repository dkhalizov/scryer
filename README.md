# Scryer, personal fork

This is an independent fork of [Scryer](https://github.com/scryer-media/scryer),
built to replace an *arr stack: Sonarr, Radarr, Prowlarr, Bazarr, Seerr and
Maintainerr. qBittorrent stays as the download client. It runs in a home
media stack on Kubernetes.

This is not the upstream project. It is for personal use. Upstream is a source of
fixes; a change goes back only now and then, as a separate PR. For the original README, docs, releases and community,
see [scryer-media/scryer](https://github.com/scryer-media/scryer).

All credit for Scryer goes to its upstream authors. This fork adds patches and
a test net on top of their code.

## Screenshots

The app itself, on a demo library of open films and old classics (tiny stand-in
video files, no trackers connected).

![Library](docs/img/ui/library.jpg)

| A movie's page | Quality profiles |
|---|---|
| ![Movie page](docs/img/ui/title.jpg) | ![Quality profiles](docs/img/ui/quality-profiles.jpg) |

<p>
  <img src="docs/img/ui/phone-library.jpg" alt="Library on a phone" width="260">
  <img src="docs/img/ui/phone-title.jpg" alt="Movie page on a phone" width="260">
</p>

## Where it stands

Checked on 2026-12-24 against the Sonarr and Radarr it is to replace, reading a
real library without write access:

- every file they know is found, with the same path and size;
- every file gets the same custom-format score;
- the same files count as upgradable, and the same items as missing;
- the same titles are monitored.

It runs next to the old apps for now. Downloading and importing with it on that
library have not started yet.

## What differs from upstream

**Choosing releases**
- Quality tiers rank by source as well as resolution (Remux, Blu-ray, WEB-DL,
  WEBRip, HDTV), with a cutoff, a minimum score and a score to reach.
- Custom formats taken over from Sonarr and Radarr give the same scores. If the
  rules do not finish in time, nothing is grabbed or replaced on a half score.
- A better release that is still waiting is kept after a lesser one is grabbed.
- A setting keeps searches for better versions of files you already have out of
  the background, so trackers are not flooded.

**Importing**
- Double-length episodes, short season packs, split movies and torrents shared by
  two titles are filed correctly or held for a look, not guessed.
- Of two files for one episode the better one wins, and replaced files are
  cleaned up.

**Moving over from the old apps**
- Titles without files, release names, dates added and naming formats come along,
  and so does Seerr's request history.
- The steps are in [`skills/scryer-migrate-from-arr`](skills/scryer-migrate-from-arr/SKILL.md).

**Metadata and plugins**
- With `SCRYER_METADATA_PROVIDER=direct`, films come from TMDB and series from
  TVDB, asked directly with your own keys.
- The plugins we use ship inside the image; the online plugin catalog is off.

**Subtitles, requests and lists**
- Subtitle matching works like Bazarr's, and media servers are told about a new
  subtitle at once.
- Requests for some seasons, or for future episodes, no longer disturb each other.
- A title you deleted stays deleted when a watchlist still holds it.

**Web app**
- Redesigned Home, Library, Calendar and title pages, usable on a phone, and
  faster to open.

**Under the hood**
- The parity net below, and a TLA+ model of the download lifecycle.
- Postgres is the database we run and test. We add our own migrations when needed,
  so a database from this fork does not move back to upstream.
- Dozens of single upstream fixes, picked by hand.

## Parity net

Each behaviour of the replaced apps is a catalogue entry with an expected
answer. A test runs it against our code. A green case that fails breaks the
run, and a red case that starts passing must be marked green. This keeps
regressions out while we fix gaps. See [`parity/README.md`](parity/README.md).

```sh
parity/run.sh
```

Status at the last baseline (2026-12-24, `parity/report/baseline.md`).
Counts include cases captured from our own instances, which stay private.
Green: matches the reference app. Red: differs today. Waived: difference
kept on purpose, with a recorded reason. No test yet: in scope, catalogued,
not yet mapped to a test. Out of scope: catalogued but not something we
replace (anime, features we do not use). Passing is green out of green + red.

| Area | Covers | Green | Red | Waived | No test yet | Out of scope | Passing |
|---|---|---|---|---|---|---|---|
| parse | release-name parsing | 3274 | 0 | 599 | 0 | 72 | 100% |
| decision | which release to grab or reject | 803 | 0 | 220 | 0 | 33 | 100% |
| quality | quality ranking, profiles, custom formats | 536 | 0 | 227 | 0 | 37 | 100% |
| naming | file and folder names | 502 | 0 | 94 | 0 | 147 | 100% |
| import | importing finished downloads | 335 | 0 | 170 | 0 | 92 | 100% |
| scan | reading an existing library | 89 | 0 | 74 | 0 | 12 | 100% |
| torrent | download client, seeding | 54 | 0 | 137 | 0 | 29 | 100% |
| requests | user requests (Seerr) | 40 | 0 | 278 | 0 | 31 | 100% |
| maintenance | cleanup rules (Maintainerr) | 87 | 0 | 56 | 0 | 271 | 100% |
| subtitles | subtitle matching (Bazarr) | 157 | 0 | 32 | 0 | 27 | 100% |
| indexers | indexer settings and routing (Prowlarr) | 34 | 0 | 28 | 0 | 0 | 100% |
| notify | notifications | 1 | 0 | 6 | 0 | 3 | 100% |
| flow | end-to-end chain, watchlist to cleanup | 17 | 0 | 0 | 0 | 0 | 100% |
| **all** |  | **5929** | **0** | **1921** | **0** | **754** | **100%** |

By reference app (unmapped here counts in- and out-of-scope cases):

| App | Green | Red | Waived | Unmapped (all) | Passing |
|---|---|---|---|---|---|
| Sonarr | 4152 | 0 | 934 | 202 | 100% |
| Radarr | 1447 | 0 | 567 | 194 | 100% |
| Prowlarr | 28 | 0 | 46 | 0 | 100% |
| Bazarr | 159 | 0 | 41 | 29 | 100% |
| Seerr | 38 | 0 | 271 | 32 | 100% |
| Maintainerr | 85 | 0 | 58 | 271 | 100% |
| qBittorrent | 3 | 0 | 4 | 26 | 100% |
| Whole stack | 17 | 0 | 0 | 0 | 100% |

## Build and test

The Rust toolchain is pinned in `rust-toolchain.toml`. Run focused tests per
crate, not the whole workspace:

```sh
cargo fmt --all
cargo nextest run --locked -p <crate> <test-filter>
```

Postgres tests skip unless `SCRYER_TEST_POSTGRES_URL` is set. Never run the
app against a real library without a deliberate decision to do so.

## Branches and upstream sync

`own/main` is the trunk. `main` mirrors the last upstream release we took.
Upstream fixes are cherry-picked one by one; whole releases are not merged.
Working notes, data captured from our own instances and the capture tools
are gitignored and stay local.

Contributor and agent rules for this fork are in [`CLAUDE.md`](CLAUDE.md).

## License

GPL-3.0, as upstream. See [`LICENSE`](LICENSE).
