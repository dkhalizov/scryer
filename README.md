# Scryer, personal fork

This is an independent fork of [Scryer](https://github.com/scryer-media/scryer),
kept to replace an *arr stack: Sonarr, Radarr, Prowlarr, Bazarr, Seerr and
Maintainerr. qBittorrent stays as the download client. It runs in a home
media stack on Kubernetes.

This is not the upstream project. It is for personal use. Upstream is a source of
fixes; a change goes back only now and then, as a separate PR. For the original README, docs, releases and community,
see [scryer-media/scryer](https://github.com/scryer-media/scryer).

All credit for Scryer goes to its upstream authors. This fork adds patches and
a test net on top of their code.

## What differs from upstream

- Patches for gaps that block replacing the *arr tools. Examples: scanned files
  get a quality, torrent stall recovery, subtitle matching like Bazarr, and
  release-name parser fixes.
- A parity net: tests that compare our behaviour with the apps we replace.
- Working notes and a decision log, kept local (gitignored).
- No schema migrations of our own, so upstream migrations keep applying.

## Parity net

Each behaviour of the replaced apps is a catalogue entry with an expected
answer. A test runs it against our code. A green case that fails breaks the
run, and a red case that starts passing must be marked green. This keeps
regressions out while we fix gaps. See [`parity/README.md`](parity/README.md).

```sh
parity/run.sh
```

Status at the last baseline (2026-12-08, `parity/report/baseline.md`).
Counts include cases captured from our own instances, which stay private.
Green: matches the reference app. Red: differs today. Waived: difference
kept on purpose, with a recorded reason. No test yet: in scope, catalogued,
not yet mapped to a test. Out of scope: catalogued but not something we
replace (anime, features we do not use). Passing is green out of green + red.

| Area | Covers | Green | Red | Waived | No test yet | Out of scope | Passing |
|---|---|---|---|---|---|---|---|
| parse | release-name parsing | 3238 | 0 | 586 | 49 | 72 | 100% |
| decision | which release to grab or reject | 762 | 0 | 216 | 45 | 33 | 100% |
| quality | quality ranking, profiles, custom formats | 536 | 0 | 224 | 3 | 37 | 100% |
| naming | file and folder names | 497 | 0 | 94 | 5 | 147 | 100% |
| import | importing finished downloads | 254 | 0 | 142 | 109 | 92 | 100% |
| scan | reading an existing library | 87 | 0 | 74 | 2 | 12 | 100% |
| torrent | download client, seeding | 54 | 0 | 137 | 0 | 29 | 100% |
| requests | user requests (Seerr) | 35 | 0 | 275 | 8 | 31 | 100% |
| maintenance | cleanup rules (Maintainerr) | 69 | 0 | 55 | 19 | 271 | 100% |
| subtitles | subtitle matching (Bazarr) | 153 | 0 | 31 | 5 | 27 | 100% |
| indexers | indexer settings and routing (Prowlarr) | 34 | 0 | 28 | 0 | 0 | 100% |
| notify | notifications | 0 | 0 | 2 | 5 | 3 | - |
| flow | end-to-end chain, watchlist to cleanup | 17 | 0 | 0 | 0 | 0 | 100% |
| **all** |  | **5736** | **0** | **1864** | **250** | **754** | **100%** |

By reference app (unmapped here counts in- and out-of-scope cases):

| App | Green | Red | Waived | Unmapped (all) | Passing |
|---|---|---|---|---|---|
| Sonarr | 4060 | 0 | 918 | 310 | 100% |
| Radarr | 1374 | 0 | 533 | 301 | 100% |
| Prowlarr | 28 | 0 | 45 | 1 | 100% |
| Bazarr | 154 | 0 | 39 | 36 | 100% |
| Seerr | 33 | 0 | 268 | 40 | 100% |
| Maintainerr | 67 | 0 | 57 | 290 | 100% |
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
Upstream releases and single fixes are merged in when we want them.
Working notes, data captured from our own instances and the capture tools
are gitignored and stay local.

Contributor and agent rules for this fork are in [`CLAUDE.md`](CLAUDE.md).

## License

GPL-3.0, as upstream. See [`LICENSE`](LICENSE).
