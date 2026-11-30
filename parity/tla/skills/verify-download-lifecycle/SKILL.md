---
name: verify-download-lifecycle
description: Model-check the tracked-download lifecycle (qBittorrent job, queue poller, import worker, failure handling, durable cleanup with the seeding gate and D96, restart) with TLA+/TLC. Use when a change touches any file in this skill's coverage table, when cherry-picking upstream fixes 058bf2c86, 69326fdf3, 60c7b15fb or 3d1424feb, or when asked whether a download can be removed too early, imported twice, or retried in a loop.
---

# Verify the download lifecycle

A TLA+ model of one tracked torrent download, checked by TLC over every
order of steps within small bounds. It is a model, not the code: it is only
as true as the "Coverage" table below. Ledger: D99 / P50.

## Run it

```sh
parity/tla/run.sh                 # all configs, about 30 s; needs java 11+
parity/tla/run.sh MC_upgrade      # one or more configs, prints the trace
TRACE=1 parity/tla/run.sh         # also print traces of expected failures
```

The script fetches the pinned `tla2tools.jar` 1.8.0 into `~/.cache/tla/` and
checks its sha256. Exit 0 = everything passed; 1 = only the known findings
below failed (the expected state at the sync commit); 2 = UNEXPECTED: a new
violation, a known finding that stopped failing, or a TLC error.

Expected table at the sync commit:

| config | checks | expected | what it is |
|---|---|---|---|
| MC_DownloadLifecycle | TypeOK, NoEarlyRemoval | pass | HEAD, every environment precondition on, 2 restarts |
| MC_upgrade | NoSelfUpgrade | fail (F2) | HEAD |
| MC_settles | Settles | fail (F1/F2/F4) | HEAD |
| MC_research | ReSearched | fail (F5) | HEAD, 1 restart |
| MC_upgrade_fenced | NoSelfUpgrade | pass | HEAD minus the F2 precondition |
| MC_settles_fenced | Settles | pass | HEAD minus the F1, F2, F4 preconditions (a payload may still never verify) |
| MC_research_fenced | ReSearched | pass | HEAD, no restart |
| MC_v3d1424feb | Settles | fail (F1) | fenced + origin marker without a grab row |
| MC_v69326fdf3 | Settles | fail (F2) | fenced + repeat pass over a partly imported pack |
| MC_v60c7b15fb | Settles | fail (F2+F3) | fenced + a film that never verifies + repeat pass |
| MC_vhistory | Settles | fail (F4) | fenced + entry leaves the recent-history lookup |

The `fenced` configs only switch off environment preconditions (constants);
they never change an action. They let a regression in the rest of the model
show while the HEAD findings stay open. Never edit a HEAD config to make it pass.

## Properties (what the code promises, and the harm if broken)

All in `parity/tla/download_lifecycle/DownloadLifecycle.tla`, bottom.

- **NoEarlyRemoval (safety).** Scryer removes a torrent from qBittorrent only
  after its import committed every unit, or, for a failed download, when the
  client says it may be removed (D96) or the import gate rejected the payload.
  "Committed" is the library itself (`lib`), not the tracker state, so a
  wrong Imported is caught too.
  Harm: payload deleted before it reached the library, or a failed torrent
  pulled while the client still owes seeding. Evidence:
  `app/import/workflow/results.rs:542-551, :626-632`; Imported only after
  verification `app/import/completed_download/result_state.rs:465-472`;
  parity checks c0010/c0011 (`crates/scryer/tests/parity_flow.rs:486-531`);
  commit 52427b594.
- **NoSelfUpgrade (safety).** No import pass replaces a library file with the
  same payload as an "upgrade" of itself. Harm: the library copy is recycled
  and rewritten on every retry, filling the recycle bin. Evidence: D99 target
  and the promise stated by upstream 058bf2c86; the duplicate check
  `app/import/checks.rs:229-262`. NOT guaranteed by HEAD (finding F2).
- **Settles (liveness).** Every finished download ends imported, failed and
  blocklisted, blocked for the operator (ImportBlocked, Missing), or keeps
  retrying at the 15 min cap; no loop re-runs work faster than that without
  progress. Two quiet non-outcomes also count as settled, because they run no
  work: no cache row while the client no longer lists the job, and
  ImportPending waiting for a history entry that left the lookup
  (`Quiet` in the model). Neither is an import, so they are silent ends. Harm: a worker plus client/DB reads every 10 s forever, and a
  download that never finishes. Evidence: "Only progress resets the execution
  backoff ... or an unverifiable download re-runs its import on every poll
  forever" (`result_state.rs:220-225, :430-433`); unbounded retry by design
  (`app/integration/tracked_downloads.rs:187-192`), hence "at the cap" counts
  as settled.
- **ReSearched (liveness).** A blocklisted failed release gets its wanted scope
  reopened so a replacement is searched. Harm: the title silently stays
  without a file. Evidence is weaker than for the others: the doc says failure
  handling "optionally triggers a re-search" (`failed_download.rs:44-47`);
  the reopen is `app/acquisition/workflow/client_snapshot.rs:1485-1504`, and
  parity c0011 / commit 52427b594 expect "blocklisted and re-searched". This
  property was added beyond the three D99 asked for.
- **TypeOK.** Variables stay in their domains (a modelling sanity check).

Fairness assumed for the liveness properties: weak fairness on each Scryer
step per download (poll checks, dispatch, worker, merge, persist, cleanup,
the clock closing a backoff window) and on one environment step: a completed
job's entry eventually appears in the client's history listing. No fairness
on client failure, stall, job removal, `can_remove`, the seed goal or a grab
row appearing. Restarts are bounded (`MaxCrashes`), because each restart
resets the in-memory backoff to 30 s by design.

## Does my change touch the verified code?

```sh
git diff --stat 52427b594..HEAD -- \
  crates/scryer-application/src/integration/tracked_downloads.rs \
  crates/scryer-application/src/integration/workflow/tracked_commands.rs \
  crates/scryer-application/src/import/failed_download.rs \
  crates/scryer-application/src/import/completed_download/ \
  crates/scryer-application/src/import/workflow/completed.rs \
  crates/scryer-application/src/import/workflow/results.rs \
  crates/scryer-application/src/import/checks.rs \
  crates/scryer-application/src/import/seeding_gate.rs \
  crates/scryer-application/src/acquisition/workflow/client_snapshot.rs \
  crates/scryer-infrastructure-workflow/src/workflow/stores/download_submission_store.rs \
  crates/scryer-infrastructure-workflow/src/workflow/stores/download_cleanup.rs \
  crates/scryer-domain/src/lib.rs
```

If the diff touches a function in the table, read the matching model action
and decide whether it still describes the code. Also look for NEW code that
writes `TrackedDownload.state`, `import_execution_retry`, the durable tracked
state, the blocklist, or removes a client entry: it needs an action.

## Coverage (paths: `app/` = `crates/scryer-application/src/`)

| file | functions | model action |
|---|---|---|
| app/integration/workflow/tracked_commands.rs | poller `select!` loop :2053-2274 (one arm at a time) | `PollerFree` guard on every poller action |
| app/integration/tracked_downloads.rs | `build_new_tracked_download` :929, `reconstruct_state` :1901-2053 | `TrackNew` |
| app/import/failed_download.rs | `check` :16-42 | `FailedCheck` |
| app/import/completed_download/check.rs | `check_with_lookup` :13-340, `mark_waiting_for_completed_history` :403 | `CompletedCheck` |
| app/integration/tracked_downloads.rs | `fail_stalled_torrents_for_client` :1231-1302 | `StallTimeout` |
| app/integration/tracked_downloads.rs, tracked_commands.rs | `update_trackable` :1377, `should_preserve_tracked_download` :1355-1374, `record_missing_client_download` :1578 | `MarkMissing` (and which states it leaves alone) |
| app/integration/workflow/tracked_commands.rs | `prepare_tracked_download_background_work_dispatch` :3229-3249, `try_dispatch_next_...` :3565, in-flight insert :3713, AllTrackable :1351-1364, `trackable_ids_excluding_client_types` :3274-3290 | `Dispatch` |
| app/import/completed_download/execute.rs | `mark_importing` :12-19 | `Dispatch` |
| app/integration/tracked_downloads.rs | `import_retry_deferred` :327-335, `schedule_import_execution_retry` :340-362, `import_execution_retry_delay` :201-208 | `Clock`, `Retry`, `defer`/`att`, `Cap` |
| app/import/completed_download/execute.rs | `import_inner` :41-273, `resolve_completed_download_for_import` :364-382, `total_successful_artifacts` :456-466 | `WorkerImport` |
| app/import/completed_download/result_state.rs | `apply_import_result_with_completed` :397-711, `schedule_partial_import_retry` :226-233 | `WorkerImport` branches |
| app/import/checks.rs | `check_not_already_imported` :229-262 | `WorkerImport` AlreadyImported vs repeat branch |
| app/import/workflow/wanted.rs :679, series_movie.rs :2265, :3081 | upgrade of a superseded incumbent | `WorkerImport` repeat branch (`RepeatUpgradeCanHappen`) |
| app/import/failed_download.rs, app/acquisition/workflow/client_snapshot.rs | `process_failed` :48-160; `process_download_failure_with_cleanup_intent` :1173-1530 (is_blocked :1266-1308, blocklist :1440-1459, reopen :1488-1504, `update_tracked_state` :1515-1527) | `WorkerFailStart`, `WorkerFailFinish` |
| crates/scryer-infrastructure-workflow/src/workflow/stores/download_submission_store.rs | `update_tracked_state` :2554-2600, identity upsert + `enqueue_cleanup_tx` :1467-1567 | `WorkerFailFinish`, `Persist` |
| app/integration/workflow/tracked_commands.rs, tracked_downloads.rs | `handle_tracked_download_background_work_result` :3871-3966, `merge_background_work_state_from` :284-305, `persist_terminal_state_by_download_id` :1690-1748 | `Merge`, `Persist` |
| app/import/workflow/completed.rs | `run_claimed_download_cleanup` :910-1240 (settled recheck :930-943), `terminal_failure_origin_for_tracked` :759-806 | `CleanupRun` |
| app/import/workflow/results.rs | `reconcile_terminal_download_cleanup` :556+ (D96 :626-632, seeding gate :634-724, delete :1031-1039) | `CleanupRun` (`d96Holds`, `seedOK`) |
| app/import/seeding_gate.rs | `evaluate_seeding_gate` :437-609 | `seedOK` (abstracted) |
| app/integration/workflow/tracked_commands.rs | `reconcile_terminal_tracked_downloads` :4324-4431, `apply_terminal_cleanup_outcome` :4084-4171, `park_tracked_download_in_imported_seeding` :4276-4307 | `CleanupRun` |
| app/integration/workflow/tracked_commands.rs | `TrackedDownloadRuntimeState::new` :131-142, :2035 | `Crash` |

Variable glossary: `st` = `TrackedDownload.state` ("None" = no cache row);
`att`/`defer` = `import_execution_retry` attempts / window open; `wait` =
`waiting_for_completed_history`; `wk` = `tracked_work_in_flight`; `res` = the
worker clone when it finished; `pend` = merged, persist not yet run; `dur` =
`download_identity_states` tracked state; `legacy` =
`download_submissions.tracked_state`; `cleanup` = the `download_cleanup` row;
`lib` = units whose library file is committed; `bl` = blocklisted; `reopened`
= scope reopened; `cl`, `canRemove`, `seedMet`, `hist`, `grab`, `nv` =
qBittorrent state, `seeding.can_remove`, seed goal met, history listing, grab
row exists, payload can never verify. `armed`, `selfUp`, `badRemoval`,
`rejected` are bookkeeping for the properties only.

## Reading a result

`run.sh` prints each counterexample condensed: one line per step with the
action name, then only the variables that step changed. State 1 lists every
variable. A liveness trace ends with `Back to state N: <Action>`: from there
the steps repeat forever (a loop), or `Stuttering`: nothing happens any more.
Translate each step with the Coverage table into the code's words.

Real bug or modelling error? Replay the trace against the code step by step:

1. For each step, open the cited file:line and confirm the code can take that
   step from that state (guards, branch order, what is persisted).
2. Check atomicity: two model steps must be two steps in the code (an await,
   a separate task, a separate transaction) and one model step must not hide
   an await where another actor could act.
3. Check the environment steps are physically possible for qBittorrent (for
   example a completed torrent does not fail in this model).
4. If every step holds, it is a bug: report it in the code's words (as in
   "Known findings") with the harm in one sentence. Do not change the
   property or weaken the model; do not change product code unless asked.
5. If a step cannot happen, fix the model to match the code, cite the line,
   and say what was wrong.

## Updating the model for an intended change

- Change the action that cites the changed code; keep one indivisible code
  step as one action and cite the new file:line. New writer of the guarded
  state = new action.
- Change a property only when the promise changed on purpose, with evidence
  (doc comment, test, commit message); record old and new wording in the commit.
- After the edit, break the new code the way the property guards against
  (see "Proven breaks"), mirror it, confirm `run.sh` catches it, then drop both.
- When a finding is fixed (for example by cherry-picking 3d1424feb), its HEAD
  and variant configs start passing (exit 2, "UNEXPECTED pass"): model the fix
  in the action it changes, update `CONFIGS` in `parity/tla/run.sh` and the
  tables here.
- Move the sync commit below only after the model again describes the code at
  the new commit and `run.sh` gives the expected table.

## Known findings at the sync commit

None of the four upstream fixes is in this tree. F1-F4 are loops that break
Settles; F2 also breaks NoSelfUpgrade; F5 breaks ReSearched.

- **F1 (3d1424feb shape; confirmed by reading).** A qBittorrent job with
  Scryer's origin marker fails, and no `download_submissions` grab row is
  found (missing, or a read error: `failed_download.rs:186` maps it to
  "no grab"). (1) `failed_download_handler::check` sets FailedPending
  (`failed_download.rs:39-41`). (2) Dispatch starts a Failed worker
  (`tracked_commands.rs:3244-3246`). (3) `process_failed` finds no grab row and
  sets Downloading, nothing persisted, no backoff (`failed_download.rs:53-58`).
  (4) The merge applies it; the next 10 s tick repeats step 1, forever.
  Harm: a worker and a DB lookup every 10 s per job; never blocklisted or cleaned up.
- **F2 (058bf2c86 + 69326fdf3 shapes).** (1) A completed pack imports episode
  u1 while u2 does not import (or a film never verifies); the decision is
  Imported but unverified, so `schedule_partial_import_retry` waits 30 s
  (`result_state.rs:476`). (2) The retry pass resolves another destination for
  u1, `check_not_already_imported` sees nothing there, admission admits the tie,
  and the library copy is recycled and written again (`wanted.rs:679`,
  `series_movie.rs:2265, :3081`): NoSelfUpgrade fails. (3) That pass added an
  'imported' artifact row, so `files_imported_this_pass` = 1
  (`execute.rs:217`) and `clear_import_execution_retry` runs
  (`result_state.rs:434-435`); verification still fails, so the retry is
  again 30 s. (4) Repeat forever, never reaching the 15 min cap. Harm: the
  library file is rewritten and the recycle bin grows every 30 s.
- **F3 (60c7b15fb).** A series-movie film with extras can never verify
  (`verification.rs:776-793` allows largest-video-only for facet movie only).
  When its retry pass resolves the same destination, the duplicate check
  refuses it, records `already_present` and returns Skipped
  (`series_movie.rs:1610-1671`; "All three leave the download in
  ImportBlocked", :240-241), so the download ends ImportBlocked
  (`result_state.rs:691-709`) instead of Imported: wrong, but no loop
  (MC_settles_fenced passes with it). When the retry pass resolves another
  destination (F2's precondition), it loops at 30 s (MC_v60c7b15fb), which is
  the "retried without end" in the upstream message.
- **F4 (plausible; read, not run against the app).** (1) The completed check
  sets ImportPending (`check.rs:336`). (2) The entry leaves the recent-history
  lookup (more than `DOWNLOAD_QUEUE_RECENT_COMPLETED_LIMIT` newer completions,
  or the user or a seed limit removes the job). (3) AllTrackable dispatch needs
  no lookup match (`tracked_commands.rs:1351-1364`) and starts the import.
  (4) `resolve_completed_download_for_import` finds nothing and returns
  ImportPending with no backoff and without the waiting flag
  (`execute.rs:369-382`). (5) The row is preserved even when the job is gone
  (`should_preserve_tracked_download`, `tracked_downloads.rs:1355-1374`), so
  steps 3-4 repeat every 10 s forever. Harm: a history read plus a worker every
  10 s per row; the download is never imported or handed to the operator.
  Both triggers are confirmed by reading the dispatch path; the more likely
  one is the job being removed in qBittorrent while the import waits in its
  backoff. The widened re-read (`tracked_commands.rs:3389-3405`) does not
  close it: it serves only excluded client types and rows already waiting for
  history (`:3292-3323`). The recent window is 100 completions
  (`app/lib.rs:42`).
- **F5 (plausible; crash window).** (1) The Failed worker writes the
  blocklist (`client_snapshot.rs:1440-1459`). (2) The process restarts before
  the scope reopen (`:1488-1504`). (3) After restart no durable state exists,
  the row is rebuilt as Downloading, the client still reports failure, so a
  new Failed worker runs; `is_blocked` is true, so it returns AlreadyHandled
  (`:1307-1308`) before the reopen. (4) The row ends Failed and is cleaned up;
  the title is never re-searched. TLC also finds two other routes: the job is
  removed from the client before the restart (never tracked again), and a
  stall-timeout failure whose torrent resumes after the restart (the stall
  FailedPending is memory only), which stays blocklisted without a re-search
  but may still import. Not checked: whether another sweep reopens the scope.

Also seen (no property broken): the Failed worker enqueues durable cleanup
(`update_tracked_state`) before its result is merged, so cleanup can remove a
client-failed torrent before the tracker shows Failed; D96 still holds there.

## Proven breaks (each caught at the sync commit)

| property | scratch break in the code | mirror in the model | config | result |
|---|---|---|---|---|
| NoEarlyRemoval | delete the D96 `if` block, `results.rs:626-632` | in `CleanupRun`, `d96Holds == FALSE` | MC_DownloadLifecycle | fail: stall timeout, failure handled, seed goal met, cleanup removes the torrent with `can_remove` = none |
| NoEarlyRemoval | an unverified Imported decision settles: `if verified \|\| result.decision == ImportDecision::Imported {` at `result_state.rs:465` | in the new-units branch of `WorkerImport`, `IF Verified(d, lib[d] \cup s)` becomes `IF TRUE` | MC_DownloadLifecycle | fail: u1 of u1,u2 imported, Imported persisted, seed goal met, torrent removed |
| NoSelfUpgrade | `check_not_already_imported` never rejects: `if false && existing_size == ...` (`checks.rs:248`) | repeat branch guard `RepeatUpgradeCanHappen /\ lib[d] /= {}` becomes `lib[d] /= {}` | MC_upgrade_fenced | fail: partial import, retry rewrites u1 |
| Settles | retryable result without backoff: replace `td.schedule_import_execution_retry(...)` at `result_state.rs:677` with `td.state = ImportPending` | retryable branch `Retry(d, att[d])` becomes `R("ImportPending", att[d], FALSE, burned[d])` | MC_settles_fenced | fail: loop Dispatch, WorkerImport, Merge with no window |
| ReSearched | `if false && matches!(outcome, Reopened)` at `client_snapshot.rs:1488` | in `WorkerFailFinish`, `UNCHANGED reopened` | MC_research_fenced | fail: blocklisted, Failed, cleaned up, never reopened |

Always revert both the code and the model afterwards and confirm
`git diff --stat -- crates/` is empty and `run.sh` is back to the expected table.

## Bounds and what is not covered

Bounds: one download; `Units = {u1, u2}` (one unit in MC_v60c7b15fb);
`Cap = 4` (the 15 min step); `MaxCrashes` 2 for the safety configs, 1 for
liveness, 0 in MC_research_fenced. Two downloads did not finish within 2
minutes (the state space is roughly the square of one download's 180k
states), so interactions between downloads (the failed-worker cap of 4,
in-flight ids keyed by string, one download's persist blocking another's
poll) are not checked.

**Operator actions are not modelled.** MarkFailed, Ignore, MarkImported,
RetryImport, Forget and manual import all exist in the code
(`tracked_commands.rs:2524-3192`, `app/import/workflow/manual.rs`).
MarkFailed and Ignore reach client removal without `can_remove` (an operator
override), so NoEarlyRemoval says nothing about them.

Abstracted: time (a backoff window is a flag closed by `Clock`), the seeding
gate (goal met or `can_remove` true), every download is a Scryer-origin
torrent. Not modelled: operator commands (MarkFailed, MarkImported, Ignore,
RetryImport, Forget), manual import, warning timeout (does not apply to
Scryer torrents), password failures, no-video backoff, path-missing re-check,
bridged/external snapshots, title deletion, Usenet clients, payload/host
deletion details, the 5 min cleanup lease and its expiry, removal liveness
(when a held torrent is finally removed), and the pipeline internals behind
`execute.rs:192-201` (one pass = one step that commits some units). The
completed check's adoption of a settled durable state (`check.rs:87-102`) is
never taken in the model, because a restart already rebuilds the row from
that state; it matters only for writers the model leaves out (operator
commands, manual import).

## Sync commit

Sync commit: 52427b594

The model was last confirmed to describe the code at this commit (own/main).
Move it forward only after re-reading the changed covered code and getting the
expected table from `run.sh`.
