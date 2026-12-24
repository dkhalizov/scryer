# What moves, and how

Tell the operator this table before any change. Fill the counts in from
`summary.json`.

## Moved by Scryer's built-in import

| Item | Notes |
|---|---|
| Titles that have files on disk | The library scan finds them. The import passes arr's monitored state and scan hints so the scan matches them to the right title. |
| Titles with no files | Added after the scan, with arr's ids, its library root and its monitored state (seasons and episodes too). The ones that are monitored are searched like any wanted title. Not added, and logged as a failed monitoring entry: no TMDb/TVDb/IMDb id, a folder outside the library's roots, an absent or empty root, a folder that holds video files, a title arr has a file for (the scan missed it, so check that its disk is mounted and mapped), or a series whose metadata could not be read (added, but left unmonitored). |
| Monitored state | Applied to titles the scan finds and to the ones added without files. |
| Root folders | Each arr root folder (and each folder titles actually live in) is mapped to a Scryer library root. Paths may differ when Scryer runs in a container. |
| Library settings | Rename on or off, NFO and plexmatch writing, Linux permissions (chmod, chown group), specials monitoring, and the default quality profile when it matches one Scryer profile without ambiguity. |
| Naming templates (series, movies) | The episode and movie file formats, title folder format, and Sonarr's season and specials folder formats, rewritten in Scryer's syntax and set on the scope when it has no template of its own. A format with a token Scryer lacks, and every anime format, is not applied. Per-series season folders on or off are not set. |
| Download clients | Created in Scryer for the ones the operator selects. Arr masks secrets as `********`, so a client whose password or API key is needed asks for it again (`requiresPasswordOverride`, `apiKeyPresent: false`). |
| Indexers | Same as download clients. With Prowlarr connected, its indexers are offered instead. Prowlarr indexers that none of the imported arrs use come in disabled; the ones the arrs query through Prowlarr stay enabled. This happens once, on the Prowlarr indexer's first sync, and the operator can turn any of them back on. When no imported arr points at that Prowlarr, every one of its indexers stays enabled. |
| Seerr request history | Optional, after the scan (`built-in-import.md`, step 8): titles Seerr had approved read as requested, with Seerr's requester and dates. |

## Handled by this skill (each step asks first)

| Item | How |
|---|---|
| Custom formats and their scores | Server translator into one rule set per decision (`custom-formats.md`) |
| Titles with no files the import did not add | `AddTitle`, in a confirmed batch (`manual-areas.md`) |
| Quality profiles | Copy a Scryer profile and set tiers, cutoff and score floors (`manual-areas.md`) |
| Delay profiles | `UpsertDelayProfile` |
| Naming templates the import did not apply | `UpdateMediaSettings`, rewritten in Scryer's template syntax |
| Tags | `CreateTitleTagDefinition`, then `UpdateTitleTags` |
| Notifications | `CreateNotificationChannel` plus one subscription per event type |
| Sonarr release profiles | Rewritten as a rule set with `scryer-write-rules` |

## Manual or unsupported

| Item | Why |
|---|---|
| Remote path mappings | No dedicated API. The operator enters them in the download client's settings in the web UI (`manual-areas.md`). |
| Import lists | No arr equivalent to map to automatically. The operator sets up Scryer lists in the web UI. |
| Import list exclusions (Radarr) | No API to import them. For a Maintainerr collection with list exclusions on, the operator sets the `addListExclusion: true` field on the delete-title maintenance step that replaces it: before it deletes a title, Scryer adds an all-lists exclusion for it (none when one already covers the title or it has no external ids; episode deletes add none). The field is off by default. |
| Auto-tagging rules | No equivalent. |
| History and blocklist | Not imported. Arr keeps its own. |
| Quality definitions (size limits per quality) | Series use Sonarr's default per-quality minimum and maximum (MiB per minute), built in, at grab only. Custom values do not migrate. Movies keep Scryer's own plausibility bounds. Use a rule (`scryer-write-rules`) for any other size limit. |
| Arr naming tokens with no Scryer equivalent | Not translated by the import. This skill rewrites them by hand. |

## Running the import after setup

The import API works on an instance that has finished first-run setup. The web
UI offers it only inside the setup wizard. Do not call `completeSetup`: it is
for first run only. Finalize maps arr roots onto libraries that already exist,
so create the libraries or add the roots first (`built-in-import.md`, step 5).
This skill only adds roots. It never removes one.
