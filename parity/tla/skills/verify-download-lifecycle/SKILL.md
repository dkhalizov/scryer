---
name: verify-download-lifecycle
description: Model-check the tracked-download lifecycle (qBittorrent job, queue poller, import worker, failure handling and the acquisition failure sweep, durable cleanup with the seeding gate and D96, restart) with TLA+/TLC. Use when a change touches any file in this skill's coverage table, when cherry-picking upstream import or failure-handling fixes, or when asked whether a download can be removed too early, imported twice, or retried in a loop.
---

# Verify the download lifecycle

A TLA+ model of one tracked torrent download, checked by TLC over every
order of steps within small bounds. It is a model, not the code: it is only
as true as the "Coverage" table below. Ledger: D99 / P50, synced to the
P51 fixes (D100), the P49 picks 058bf2c86, 69326fdf3, 60c7b15fb, the
P56 fixes (D107), the P62 fix and its review (D112), the P66
residuals (D113) and their P70 compare-and-set follow-ups (D116), and the
P71 unconfirmed-grab release (D117, outside the modelled population); P58's operator-grab reopen (and P66's row branch for it) is
outside the modelled population (D112), so a passing table says nothing about
P66's operator-grab change (the row branch, its Failed write and cleanup):
that change is not model-checked, only tested.

## Run it

```sh
bash parity/tla/run.sh                 # all configs, about 10 min; needs java 11+ and bash
bash parity/tla/run.sh MC_upgrade      # one or more configs, prints the trace
TRACE=1 bash parity/tla/run.sh         # also print traces of expected failures
FORCE=1 bash parity/tla/run.sh         # run configs that already passed again
```

A run of all configs prints `pass (cached)` for a config that already passed
with the same `.tla` files, `.cfg` and script. The key does not cover the Rust
code: a cached pass says the model is unchanged, not that the code still
matches it, so sync the model with the code first.

The script fetches the pinned `tla2tools.jar` 1.8.0 into `~/.cache/tla/` and
checks its sha256. Exit 0 = everything passed; 1 = only the known findings
below failed (none at the sync commit); 2 = UNEXPECTED: a new
violation, a known finding that stopped failing, or a TLC error. TLC runs
with several workers, so two runs can print different counterexamples for
the same finding.

Expected table at the sync commit (exit 0):

| config | checks | expected | what it is |
|---|---|---|---|
| MC_DownloadLifecycle | TypeOK, NoEarlyRemoval, ReopenAfterFailure | pass | HEAD, every environment precondition on, 2 restarts |
| MC_removal_fenced | TypeOK, NoEarlyRemoval | pass | HEAD minus the F6 precondition (regression guard) |
| MC_upgrade | NoSelfUpgrade | pass | HEAD (F2r fixed by P56) |
| MC_settles | Settles | pass | HEAD (F7r fixed by P56) |
| MC_research | ReopenAfterFailure, ReSearched, BlockedReleased | pass | HEAD, 1 restart (F5r fixed by P62; the import-blocked release of P112) |
| MC_upgrade_fenced | NoSelfUpgrade | pass | HEAD minus the 058bf2c86 precondition |
| MC_settles_fenced | Settles | pass | HEAD minus the loop preconditions and faults (a payload may still never verify) |
| MC_research_fenced | ReopenAfterFailure, ReSearched, BlockedReleased | pass | HEAD, no restart |
| MC_v3d1424feb | Settles | pass | fenced + origin marker without a grab row (guards F1/F1b) |
| MC_v69326fdf3 | Settles | pass | fenced + repeat pass over a partly imported pack (guards the P49 picks) |
| MC_v60c7b15fb | Settles | pass | fenced + a single film that never verifies AND a repeat pass |
| MC_vhistory | Settles | pass | fenced + entry leaves the recent-history lookup (guards F4) |
| MC_vdberror | Settles | pass | fenced + one fault (guards F7, F7r) |
| MC_vfaults | Settles | pass | fenced + faults that never stop (`FaultsRepeat`; guards the P56 failure-retry ladder) |

The `fenced` configs only switch off environment preconditions (constants);
they never change an action. They let a regression in the rest of the model
show while the HEAD findings stay open. Never edit a HEAD config to make it pass.
Every config sets `FaultsRepeat`; only MC_vfaults sets it TRUE.

## Properties (what the code promises, and the harm if broken)

All in `parity/tla/download_lifecycle/DownloadLifecycle.tla`, bottom. All are
about Scryer's automatic behaviour: operator commands are not modelled.

- **NoEarlyRemoval (safety).** Scryer automatically removes a torrent from
  qBittorrent only when verification accepted its import (Proven or
  Fallback), or the import gate rejected the payload, or the client's
  `can_remove` verdict says it may go (D96). Defined on ground truth only
  (`acc`, `rejected`, `canRemove`), never on the tracker, `dur` or `cleanup`
  state, so a bug that rewrites those cannot hide. `can_remove` is the
  observation the cleanup acted on (it is read several awaits before the
  delete, `completed.rs:1007` -> `results.rs:1031`; no client offers a
  conditional delete). Harm: payload deleted before it reached the library,
  or a failed torrent pulled while the client still owes seeding. Evidence:
  `app/import/workflow/results.rs:542-551, :625-631`; Imported only after
  verification `app/import/completed_download/result_state.rs:501-507`,
  `verification.rs:172-194`; parity checks c0010/c0011
  (`crates/scryer/tests/parity_flow.rs:486-531`); commit 52427b594.
  Holds at the sync commit (F6 fixed).
- **NoSelfUpgrade (safety).** No import pass replaces a library file with the
  same payload as an "upgrade" of itself. Harm: the library copy is recycled
  and rewritten, filling the recycle bin. Evidence: D99 target and upstream
  058bf2c86 (`upgrade.rs:145-181`); the duplicate check
  `app/import/checks.rs:228-262` refuses it at the same destination.
  Holds at the sync commit, also under a file-read fault (F2r fixed by P56).
- **Settles (liveness).** Every finished download ends imported, failed AND
  blocklisted, blocked for the operator (ImportBlocked, Missing), or keeps
  retrying at the 15 min cap; no loop re-runs work faster than that without
  progress. Also counted as settled (`Quiet`), because no worker runs: no
  cache row while the client no longer lists the job; ImportPending waiting
  for a history entry that left the lookup (the per-tick completed check
  re-reads, `check.rs:23-36, :110-119`); and a stall-timeout FailedPending
  until its failure result is merged, whose next firing waits a whole stall
  timeout (default 360 min, `settings/keys.rs:39`; the clock restarts when it
  fires, `tracked_downloads.rs:1323`). "At the cap" covers both ladders: the
  import execution backoff (`AtCap`) and, since P51 F1, the no-grab recheck
  (`NgAtCap`: a no-grab origin-marked job re-asked every 15 min, through
  FailedPending or, for an import-gate row, an import pass; each turn counts
  only once its window has elapsed, `ngWaited`) and, since P56, the
  failure-retry ladder (`FAtCap`: an unconfirmed failure pass re-run every
  15 min, quiet in flight only once its window elapsed, `fWaited`). Harm: a worker
  plus client/DB reads every 10 s forever, a download that never finishes, or
  a failure the next search can grab again. The stall clause holds only for a
  stall timeout of 15 min or more; the setting accepts any positive number of
  minutes (`tracked_downloads.rs:505-508`). Evidence: "Only progress resets
  the execution backoff ... or an unverifiable download re-runs its import on
  every poll forever" (`result_state.rs:220-225, :465-472`); unbounded retry
  by design (`app/integration/tracked_downloads.rs:194-199`), hence "at the
  cap" counts as settled; `FailureHandlingOutcome::Reopened`/`RecordedOnly`
  docs say the failed release "is blocklisted" (`client_snapshot.rs:123-133`).
- **ReSearched (liveness).** A blocklisted failed release gets its wanted scope
  reopened so a replacement is searched. Scope: automatic search grabs of a
  wanted item that resolves (operator-queued and manual-replacement grabs
  reopen on their own Failed state since P58, :1196; skip_reacquire and an unresolvable wanted
  item record without a reopen by design and are outside the modelled
  population). Harm: the title silently
  stays without a file. Evidence is weaker than for the others: the doc says
  failure handling "optionally triggers a re-search" (`failed_download.rs:62-63`);
  the reopen is `client_snapshot.rs:1939-1959`, and parity c0011 / commit
  52427b594 expect "blocklisted and re-searched". Added beyond D99's three.
  Not required once the download no longer needs Scryer: an import landed
  (it completes its scopes, `complete_acquisition_scope_for_title`,
  `app/ports.rs:10087-10113`) or it is held for the operator
  (ImportBlocked); these are the durable states the handled-failure sweep
  leaves alone (`client_snapshot.rs:1196`).
- **ReopenAfterFailure (safety, P66).** A wanted scope is reopened for a
  re-search only once the download's release is blocklisted AND its end is
  recorded: the Failed state (submission or identity), the gate's rejection,
  or the client no longer listing the job. Harm: without the row the search
  can grab the same release again; with the job still listed and not Failed
  it can finish and import beside the replacement. Evidence: P51 F7 ("no
  reopen and no Failed state without the blocklist entry",
  `client_snapshot.rs:1870-1871`), P56 F5r (Failed before the reopen,
  :1922-1938), the P62 review (the sweep writes Failed before its reopen,
  :1300-1332). Since P112 also: or neither the client nor the disk holds the
  job any more. Holds at the sync commit.
- **BlockedReleased (liveness, P112).** A grab held for the operator
  (ImportBlocked, recorded) does not hold its scope for good once its client
  dropped the job and its folder is gone: the scope is reopened. Harm: every
  acquisition walk defers the scope ("client state unknown") and the title
  silently stays without a file. Evidence: upstream e724c5b05 / 5c3f94d95,
  tests `an_import_blocked_job_its_client_and_files_dropped_reopens_its_scope`
  and `a_stored_import_blocked_download_is_released_after_a_restart`. A block
  whose marker was never written (the Persist fault) and one with no recorded
  folder (`dir`) are not promised: the code leaves both alone after a restart
  (see "Also found (P112)").
- **TypeOK.** Variables stay in their domains (a modelling sanity check).

Fairness assumed for the liveness properties: weak fairness on each Scryer
step per download (poll checks except the stall timeout, the import-blocked
release, dispatch, both
workers, the acquisition sweep and its handled-failure reopen, merge,
persist, cleanup, the clocks closing the three backoff windows) and on one
environment step: a completed job's entry eventually appears in the client's
history listing. No fairness on the stall timeout (its outage guard can hold
it off for ever, `tracked_downloads.rs:1342-1354`), client failure, stall, job
or folder removal, `can_remove`, the seed goal or a grab row appearing. Transient errors
stop unless `FaultsRepeat`: without it `DbCallsCanFail` allows ONE fault per
behaviour (variable `fault`); with it (MC_vfaults) every fair step may take
its fault branch every time, and only the backoffs pace the retries (a
transient error before or in an import pass takes the execution backoff since
P51 F4; an unconfirmed failure pass the failure-retry ladder since P56).
Restarts are bounded (`MaxCrashes`), because each restart resets the
in-memory backoffs to 30 s by design.

Settles wording changed at the P51 sync (property edits, old -> new): the stall
clause was "FailedPending while the client is stalled"; it is now "FailedPending
set by the stall timeout until its result is merged, or while stalled" (a
torrent that resumes while its failure pass runs is still paced by the stall
timeout). `NgAtCap` was added for the no-grab ladder P51 F1 introduced (the
"at the cap" rule the 3d1424feb recipe here asked for, extended to the F1b
import-gate cycle); like `AtCap`'s `armed`, its `ngWaited` keeps a turn that
skips the window from counting as settled (see Proven breaks).

At the P56 sync (property edit, old -> new): Quiet had no clause for a
FailedPending row at a cap (an unconfirmed failure pass was not paced, and
only one fault could happen); it now has `FAtCap`: "FailedPending with the
failure retry at the cap, quiet while waiting if the window is open or has
elapsed, in flight only once it elapsed". Evidence: the P56 ladder
(`schedule_failure_retry`, `tracked_downloads.rs:577-590`) and its test
`unconfirmed_failure_pass_stays_pending_and_backs_off_on_the_ladder`
(`integration/workflow/tests.rs`). `fWaited` plays `ngWaited`'s part, because
FailedPending is the state both while waiting and while the pass runs.

At the P62 sync (property edit, old -> new): ReSearched was
`bl[d] ~> reopened[d]`; it is now `bl[d] ~> (reopened[d] \/ dur[d] \in
{"imported", "imported_seeding", "import_blocked"})`. After a restart cuts the
gate's pass between its blocklist row and its reopen, the retried pass may
import or end ImportBlocked before the sweep's turn, and the sweep then leaves
the scope alone on purpose (`client_snapshot.rs:1196`, P56 review 6709e3d08,
whose scratch property already read "reopened, imported or held"). Evidence: a
landed import completes its scopes (`app/ports.rs:10087-10113`); ImportBlocked
is the operator's (Settles counts it settled). With the P62 sweep and the old
wording MC_research fails only that way (TrackNew, CompletedCheck, Dispatch,
WorkerImport to ImportBlocked, Persist, stutter).

At the P112 change (property edit, old -> new): ReopenAfterFailure was
"reopened => blocklisted and its end recorded"; it is now that, or "the client
no longer lists the job and its folder is gone". The release of an
import-blocked download writes no blocklist row on purpose: nothing says the
release is bad, and with the job and its files gone nothing is left that could
import beside the replacement. The scope keeps its grab record with
`missing_download_id`, so automatic admission still refuses an equal or worse
release. BlockedReleased is new. ReSearched keeps `import_blocked` as an end
state: while the client or the disk still holds the job it is the operator's.

## Does my change touch the verified code?

```sh
git diff --stat f8b7424ee..HEAD -- \
  crates/scryer-application/src/integration/tracked_downloads.rs \
  crates/scryer-application/src/integration/workflow/tracked_commands.rs \
  crates/scryer-application/src/integration/workflow/download_clients.rs \
  crates/scryer-application/src/import/failed_download.rs \
  crates/scryer-application/src/import/completed_download/ \
  crates/scryer-application/src/import/workflow/completed.rs \
  crates/scryer-application/src/import/workflow/results.rs \
  crates/scryer-application/src/import/workflow/wanted.rs \
  crates/scryer-application/src/import/workflow/series_movie.rs \
  crates/scryer-application/src/import/checks.rs \
  crates/scryer-application/src/import/upgrade.rs \
  crates/scryer-application/src/import/post_download_gate.rs \
  crates/scryer-application/src/import/seeding_gate.rs \
  crates/scryer-application/src/acquisition/workflow/client_snapshot.rs \
  crates/scryer-application/src/acquisition/workflow/task_runner.rs \
  crates/scryer-application/src/settings/keys.rs \
  crates/scryer-infrastructure-workflow/src/workflow/stores/download_submission_store.rs \
  crates/scryer-infrastructure-workflow/src/workflow/stores/download_cleanup.rs \
  crates/scryer-domain/src/lib.rs
```

If the diff touches a function in the table, read the matching model action
and decide whether it still describes the code. Also look for NEW code that
writes `TrackedDownload.state`, `import_execution_retry`,
`failed_without_grab_recheck`, `TrackedDownloadService.failure_retry`, the
durable or legacy tracked state, the cleanup row,
the blocklist or the wanted scope, or removes a client entry: it needs an
action.

## Coverage (paths: `app/` = `crates/scryer-application/src/`)

| file | functions | model action |
|---|---|---|
| app/integration/workflow/tracked_commands.rs | poller `select!` loop :2053-2274 (one arm at a time) | `PollerFree` guard on every poller action |
| app/integration/tracked_downloads.rs | `build_new_tracked_download` :992 (no no-grab memory :1028), `reconstruct_state` :1966 | `TrackNew` |
| app/import/failed_download.rs | `check`/`check_at` :16-58 (no-grab window :48-52, memory dropped :34-42) | `FailedCheck` |
| app/import/completed_download/check.rs | `check_with_lookup` :13-346 (F1b hold :37-42), `mark_waiting_for_completed_history` :409, `missing_completed_history_is_retryable` :431-456 | `CompletedCheck` |
| app/integration/tracked_downloads.rs | `fail_stalled_torrents_for_client` :1295-1366, `torrent_stall_timeout` :524; app/settings/keys.rs :39 | `StallTimeout` (no fairness), Quiet's stall clause (`stallFp`) |
| app/integration/tracked_downloads.rs, tracked_commands.rs | `update_trackable` :1441, `should_preserve_tracked_download` :1419-1438 (`tracked_download_import_is_under_way` :2312-2320 matters only for foreign rows), `record_missing_client_download` :1578 | `MarkMissing` (and which states it leaves alone) |
| app/integration/workflow/tracked_commands.rs, wf/stores/download_submission_store.rs | `release_import_blocked_downloads_gone_from_client`, `output_dir_is_gone`, `record_missing_client_download` with `blocked_output_gone`; `list_import_blocked_submissions`, `transition_client_presence` with `release_import_blocked` (P112); the recorded folder: `prepare_completed_import_request` (app/import/workflow/poller.rs:606) | `ReleaseBlocked`, `outGone`, `dir` |
| app/integration/workflow/tracked_commands.rs | `prepare_tracked_download_background_work_dispatch` :3253-3280 (failure-retry wait :3269-3275, P56), `try_dispatch_next_...` :3595, in-flight insert :3743, AllTrackable :1351-1364, `trackable_ids_excluding_client_types` :3304-3320 | `Dispatch` |
| app/import/completed_download/execute.rs | `mark_importing` :13-20 | `Dispatch` |
| app/integration/tracked_downloads.rs | `import_retry_deferred` :340-348, `schedule_import_execution_retry` :353-375, `schedule_pre_import_retry` :380-391 (P56), `import_execution_retry_delay` :212-219 | `Clock`, `Retry`, `defer`/`att`, `Cap` |
| app/import/failed_download.rs | `no_grab_recheck_deferred` :258-266 (same delay ladder) | `NgClock`, `ngDefer`/`ngAtt`, `NgAtCap` |
| app/integration/tracked_downloads.rs | `failure_retry` :549-552, `failure_retry_deferred` :566-575, `schedule_failure_retry` :577-590, `clear_failure_retry` :592, dropped by `stop_tracking_download` :1610-1620 (P56) | `FClock`, `fDefer`/`fAtt`, `FAtCap`, `StopTracking` |
| app/import/completed_download/execute.rs, app/integration/workflow/download_clients.rs | `import_inner` :87-277 (transient backoffs :124-166, pipeline Err :258-275), `resolve_completed_download_for_import` :368-455 (NotEligible -> ImportBlocked on both branches :403-410, :439-452) -> `resolve_manual_import_source` :241-309, `recorded_import_successes` :498, `import_pass_progress` :509 | `WorkerImport` (backoff and lookup-miss branches) |
| app/import/completed_download/result_state.rs | `apply_import_pass_result` :431-746 (new-unit reset :465-472, Rejected+burned :517-609, UnwantedExecutables :611-640, retryable :698-725), `schedule_partial_import_retry` :226-233 | `WorkerImport` branches, `WorkerRejectFinish` |
| app/import/completed_download/verification.rs | `VerificationOutcome::is_success` :172-194 (Proven or Fallback); `imports_largest_video_only` :784 (60c7b15fb) | `Verified`, `fb`, `acc`, `nv` |
| app/import/checks.rs | `check_not_already_imported` :228-262 | `WorkerImport` nothing-new branch |
| app/import/upgrade.rs, wanted.rs :699-731, series_movie.rs :2255-2292, :3111-3146 | `incumbent_holds_identical_source` :148-188 (058bf2c86; P56 F2r: a read error is an Err, only a missing incumbent is "no match" :172-184), the `?` at wanted.rs:708, series_movie.rs:2265, :3118 | `WorkerImport` nothing-new branch (`RepeatUpgradeCanHappen`), fault branch |
| app/import/post_download_gate.rs, series_movie.rs :276-291, :2027-2038, :2961-2975, series.rs :521-535 | `finalize_import_rejection` :2467-2582 (blocklist first :2494, `?` since P56 F7r), `blocklist_release_for_download` :2170-2222 (Err on a write error :2219; since the P66 review keyed on the download's own grab-time hash, else its torrent client's, `rejected_download_info_hash` :2772, `completed_download_info_hash` :2796), reopen via `reset_scopes_for_retry` :2543-2556 -> :2605, since P66 under a failure guard keyed on the client's name :2523 and only for a scope the download still holds (`rejected_download_id` :2748, `scope_still_held_by` :2812), since the P66 review a compare-and-set on the scope as read (`reopen_wanted_scope_if_unchanged`, convergence.rs; `WantedStore` one UPDATE) | `WorkerImport` gate-reject branch (and its fault), `WorkerRejectFinish` |
| app/import/failed_download.rs, app/acquisition/workflow/client_snapshot.rs | `process_failed` :64-207 (no grab :71-92, grab read error :93-105, RecordingFailed :170-175); `handle_download_failure_for_download` :1586-1962 (submission read error :1592-1616, guard lock :1660-1671, is_blocked :1673-1713 (an operator grab also needs its own Failed state, :1715-1734, P58 review), early return and F5 still-grabbed check :1737-1749 -> :1967, Failed state :1924-1937 BEFORE the reopen :1939-1959 since P56 F5r; since P70 (D116) the reopen, pack :1992 and single :2007, and the `skip_reacquire` release `release_scope_without_reacquire` :2024-2051 compare and set against the scope as listed or resolved, and a pass that reopened nothing returns RecordedOnly) | `WorkerFailStart`, `WorkerFailRecord`, `WorkerFailFinish` |
| app/acquisition/workflow/client_snapshot.rs, task_runner.rs | `check_grabbed_for_failures` :873-1057 (handler call :1036-1051; every Grabbed scope, `list_grabbed_scopes` :1343-1366 since P62), called at task_runner.rs:385 | `AcqSweepStart`, `AcqSweepRecord`, `AcqSweepFinish` |
| app/acquisition/workflow/client_snapshot.rs | `reopen_scopes_grabbed_on_handled_failures` :1072-1348 (P56 F5r; Failed or, since the P56 review, `gone`, not held or settled :1155-1193 (submission and, since P62, identity state :1100); an operator grab, since the P58 review, not on `gone`, and since P66 on its own Failed state or the row branch, :1191-1204, since the P66 review only a row of its own torrent hash); since P62 also a matching blocklist row older than the process, and since the P62 review no older than the grab and not an accepted import's row, `blocklist_row_cut_by_restart` :1427-1457 (grab time `grabbed_at` :1461) in the branch :1205-1247 after `RESTART_RETRY_GRACE` :1211, which writes Failed (identity and submission state) before the reopen :1301-1328 (since P66 also the cached row, `adopt_failed` :1326 (:1333 at the D116 land), not modelled), reopen :1333 (:1340 at the D116 land) a compare-and-set since the P66 review, no grab row read from the grab record :1111-1141 and, since P66, the binding's torrent hash, since the review also for a grab row without a hash and only from a torrent client (`bound_torrent_info_hash` :1148 -> :1353), no-reacquire release :1285-1295 (:1292-1302 at the D116 land, a compare-and-set since P70)), first at :874; `grabbed_download_id` :1475 | `AcqReopenHandled` |
| app/integration/workflow/tracked_commands.rs | worker panic arm :3950-3967 (a Failed worker stays FailedPending since P56 F7r, :3960-3966) | `WorkerImport` ImportBlocked branch, `WorkerFailStart` panic branch |
| crates/scryer-infrastructure-workflow/src/workflow/stores/download_submission_store.rs | `update_tracked_state` :2554-2604, `get_tracked_state_for_download` :2614-2632 (P56), identity upsert + `enqueue_cleanup_tx` :1467-1567 | `WorkerFailRecord`, `AcqSweepRecord`, `AcqReopenHandled`, `Persist` |
| crates/scryer-infrastructure-workflow/src/workflow/stores/download_cleanup.rs | `enqueue_cleanup_tx` :113-149 | `Persist`, `CleanupRun` park |
| app/integration/workflow/tracked_commands.rs, tracked_downloads.rs | `handle_tracked_download_background_work_result` :3910-4014 (failure retry scheduled or cleared :3972-3980), `merge_background_work_state_from` :295-317 (no-grab memory :316), `persist_terminal_state_by_download_id` :1755-1813, `persist_tracked_download_state_marker` :3150-3242 (legacy projection :3219-3228) | `Merge`, `Persist` |
| app/import/workflow/completed.rs | `run_claimed_download_cleanup` :910-1240 (settled recheck :930-943, state from the row :973), `terminal_failure_origin_for_tracked` :759-806 | `CleanupRun` |
| app/import/workflow/results.rs | `reconcile_terminal_download_cleanup` :556+ (D96 :625-631, seeding gate :634-724, delete :1031-1039) | `CleanupRun` (`d96Holds`, `released`) |
| app/import/seeding_gate.rs | `evaluate_seeding_obligation` :474-569 (goals decide alone :536-548; can_remove without goals :551-569) | `released`, `goals` |
| app/integration/workflow/tracked_commands.rs | `reconcile_terminal_tracked_downloads` :4368-4475 (restore :4427), `apply_terminal_cleanup_outcome` :4129-4215 (every Failed row held as Failed :4137-4156, P51 F6; stop tracking :4211), `park_tracked_download_in_imported_seeding` :4320-4351, `promote_imported_seeding_to_imported` :4353-4367 | `CleanupRun` (park branch, `StopTracking`) |
| app/integration/workflow/tracked_commands.rs | `TrackedDownloadRuntimeState::new` :131-142, :2035 | `Crash` |

Variable glossary: `st` = `TrackedDownload.state` ("None" = no cache row);
`att`/`defer` = `import_execution_retry` attempts / window open; `ngAtt`/`ngDefer`
= `failed_without_grab_recheck` attempts / window open (runtime-only, P51 F1);
`fAtt`/`fDefer` = `TrackedDownloadService.failure_retry` attempts / window
open (runtime-only, P56);
`wait` = `waiting_for_completed_history`; `wk` = `tracked_work_in_flight`
(plus the worker's position: `import_rej` = gate rejected and blocklist step
done, `failed_bl` = failure blocklist step done, `failed_st` = Failed state
written, reopen next); `res` = the worker clone
when it finished (`res.ng` = what it did to the no-grab memory); `pend` =
merged, persist not yet run; `sw` = the acquisition sweep's pass (`bl` =
blocklist step done, `st` = Failed state written); `dur` =
`download_identity_states` tracked state; `legacy` =
`download_submissions.tracked_state` (written by failure handling and, for a
Failed row, by Persist); `cleanup` = the
`download_cleanup` row; `lib` = units whose library file is committed; `bl` =
blocklisted; `reopened` = scope reopened (= no longer Grabbed on this
release); `cl`, `canRemove`, `seedMet`, `hist`, `grab`, `nv`, `goals`, `fb` =
qBittorrent state, `seeding.can_remove`, seed goal met, history listing, grab
row exists, payload can never verify, seed goals persisted at grab,
verification may accept the payload as Fallback; `outGone` = the job's folder is
gone from disk (P112); `dir` = an import request recorded that folder (P112);
`fault` = a fault may still
happen. `armed`, `ngWaited`, `fWaited`, `stallFp`, `selfUp`, `badRemoval`,
`rejected`, `acc` (verification accepted a pass) are bookkeeping for the
properties only.

Environment preconditions (constants: what the world may do):
`MayLackGrabRow`, `MayNeverVerify`, `RepeatUpgradeCanHappen`,
`HistoryCanRollOut`, `ClientCanDropJob`, `DbCallsCanFail` (a fault: a DB
call in failure handling, the gate's blocklist write, Persist, a failure
worker panic, or the identical-incumbent file read), `FaultsRepeat` (faults
never stop instead of one per behaviour), `ClientLimitBeforeGoal`
(qBittorrent's own share limit says removable while the profile goal is
unmet). Since P49/P51/P56/P62 the code handles each of them, the restart
windows of F5r included. The variant configs that switch one on are
regression guards.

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
4. Check pacing: a loop that goes through a step the code paces (a backoff
   window, the stall timeout) is not "faster than the cap"; if Quiet misses
   it, the fix is in Quiet's bookkeeping, recorded as a property edit.
5. If every step holds, it is a bug: report it in the code's words (as in
   "Known findings") with the harm in one sentence. Do not change the
   property or weaken the model; do not change product code unless asked.
6. If a step cannot happen, fix the model to match the code, cite the line,
   and say what was wrong.

## Updating the model for an intended change

- Change the action that cites the changed code; keep one indivisible code
  step as one action and cite the new file:line. New writer of the guarded
  state = new action.
- Change a property only when the promise changed on purpose, with evidence
  (doc comment, test, commit message); record old and new wording in the commit.
- After the edit, break the new code the way the property guards against
  (see "Proven breaks"), compile it (`cargo check -p scryer-application`),
  mirror it, confirm `run.sh` catches it, then drop both
  (`git checkout -- crates/`; never `git stash`).
- When a finding is fixed, its HEAD and variant configs may start passing
  (exit 2, "UNEXPECTED pass"): model the fix in the action it changes, update
  `CONFIGS` in `parity/tla/run.sh` and the tables here. A fix does not flip a
  config by itself when the fixed end state needs new model state.
- Show the fix matters: revert it in a scratch copy of the model and confirm
  the old violation returns.
- Move the sync commit below only after the model again describes the code at
  the new commit and `run.sh` gives the expected table.

## Fixed (P49 picks, P51, P56, P62 and P66, model synced at f8b7424ee; unchanged at the D116 sync 01b1d7d6f and the D117 sync 6df7072e0)

Each was a known finding at 52427b594 (F2r, F7r at 2faafd72c); the model
now describes the fix, and the config that showed it passes. Code lines in the
P49/P51 entries are at 2faafd72c, in the P56 entries at 47b0eed54.

- **F1 / F1b (3d1424feb shape)**, fixed by 36b1d5574 (port of upstream
  3d1424feb plus F1b). A no-grab answer is remembered on the tracked row
  (`failed_without_grab_recheck`, `failed_download.rs:71-91`), merged back
  (`tracked_downloads.rs:312`), and both the failure check (:48-52) and the
  completed check (`check.rs:37-42`) wait for its backoff on the execution
  ladder. A grab-lookup read error keeps the row FailedPending (:92-104)
  instead of reading as "no grab". Model: `ngAtt`/`ngDefer`, `NgClock`,
  `NgAtCap`. MC_v3d1424feb passes.
- **F2 (058bf2c86 + 69326fdf3 shapes)**, fixed by the P49 picks 5895d33db
  (identical-incumbent guard, `upgrade.rs:145-181`, `wanted.rs:699-731`,
  `series_movie.rs:2255-2292, :3110-3145`) and 4e707a0b0 (backoff reset only
  on a new source-and-unit pair, `result_state.rs:465-472`). Model: the repeat
  branch now ends like the same-destination branch. MC_v69326fdf3 and
  MC_upgrade_fenced pass; one fault-conditional residue is F2r.
- **F3 (60c7b15fb)**, fixed by the P49 pick 9ef0d4e40
  (`verification.rs:770-792, :819`). Verification is an input (`nv`), so
  the model does not change; `MayNeverVerify` stays for other causes.
  MC_v60c7b15fb passes (it needed F2's shape too).
- **F4**, fixed by 2509156f9. A lookup miss asks the client for the one job
  (`execute.rs:368-428`): still listed -> import; gone or not admitted ->
  ImportBlocked; no answer -> the execution backoff. The other transient
  returns (`execute.rs:124-166`, `tracked_commands.rs:3794-3810`) take the
  backoff too. MC_vhistory passes; with the fix reverted in a scratch model
  copy it fails Settles again (Dispatch, WorkerImport, Merge every tick).
- **F5**, fixed by c39fe71d7. An already-blocklisted pass whose scope is
  still Grabbed on this release finishes the reopen instead of returning
  AlreadyHandled (`client_snapshot.rs:1348-1361`, `:1588-1649`); the sweep
  takes the same path. "This release" is the grab record's `download_id`
  when it has one (name only as fallback), so a scope re-grabbed on the same
  name from another indexer is not reopened by the old job's pass (P51
  review; the model has one download, so this does not change it). MC_research then failed only through F5r (fixed by P62).
- **F6**, fixed by 8a09e7ef8. Every Failed row held for seeding stays Failed
  (`tracked_commands.rs:4125-4144`), so D96 keeps gating it. MC_DownloadLifecycle
  passes; with the fix reverted in a scratch model copy it fails
  NoEarlyRemoval again (stall, failure handling, park, goal met, removal).
- **F7 (failure-handling part)**, fixed by 600364772. A blocklist write error
  (`client_snapshot.rs:289-327, :1494-1516`) or a submission read error
  (:1221-1234) returns RecordingFailed: nothing written (the blocklist write
  now runs before the Failed attempt and the DownloadFailed event, so a
  retried pass records each once; P51 review), the row stays
  FailedPending, the sweep leaves the scope Grabbed, and the next pass
  retries. The gate and panic parts were F7r, fixed by P56 (below).
- **F2r**, fixed by 6cf4b5e17. `incumbent_holds_identical_source` returns
  an error for an incumbent it cannot read (`upgrade.rs:161-188`); only one
  gone from disk is "no match". The `?` at `wanted.rs:708`,
  `series_movie.rs:2265, :3118` fails the pass into the execution backoff
  (`execute.rs:258-275`; a series episode's Err is one failed file,
  `series.rs:247-256`). Model: the fault branch is a Retry with nothing
  written. MC_upgrade passes; with the old branch (recycle and rewrite) in a
  scratch copy it fails NoSelfUpgrade again.
- **F7r**, fixed by 897acdc05 and 8a277e641. The gate writes the blocklist
  first and returns its error before the attempt, the reopen and the event
  (`post_download_gate.rs:2486`, `:2211-2213`), so the pass errs into the
  execution backoff and the retry rejects again. A panicked failure worker
  leaves the row FailedPending (`tracked_commands.rs:3960-3966`). MC_settles
  and MC_vdberror pass; with either old branch in a scratch copy MC_vdberror
  fails Settles again (gate: Failed persisted without a blocklist row;
  panic: same).
- **RecordingFailed every poll** ("Also seen" at 2faafd72c), fixed by
  8a277e641. A failure pass that leaves the row FailedPending (RecordingFailed
  or a panic) schedules `failure_retry` on the `import_execution_retry_delay`
  ladder (`tracked_commands.rs:3972-3980`, `tracked_downloads.rs:566-594`),
  and the automatic dispatch waits for it (:3269-3275). Model: `fAtt`/`fDefer`,
  `FClock`, `FAtCap`; config MC_vfaults (faults never stop). With the ladder
  removed (Merge schedules nothing) or the dispatch ignoring it, MC_vfaults
  fails Settles (Dispatch, WorkerFailStart, Merge with no window).
- **F5r**, fixed by f0651c40c, 47b0eed54 (test), the P56 review
  9ac36a338 / 6709e3d08, and P62 92ff005de / e442e3a54. A restart that cuts a failure
  or gate pass between its blocklist row and its reopen left the scope
  Grabbed on the burned release. P56 writes the Failed state before the
  reopen and the sweep reopens a scope Grabbed on a Failed download, or on
  one whose client answered without listing it (routes (a), (a2) with a grab
  row). P62 closes the rest: the sweep also reopens when the matching
  blocklist row predates the process and not the grab (`blocklist_row_cut_by_restart`,
  `client_snapshot.rs:1397-1425`, branch :1210-1247), 15 min after the
  restart, whatever the client lists and with or without a grab row (the
  release then comes from the scope's grab record, :1111-1156). That covers
  (b) a stall-timeout pass while the torrent stays stalled, (c) the gate's
  pass with the job listed completed and its history entry rolled out (the
  rebuilt row waits in ImportPending), and (a2') the gate's pass without a
  grab row; there the gate's row carries the client's release name
  (`ReleaseEvidence::release_title`, `import/workflow/paths.rs:231-246`)
  and the sweep reads the grab record's title, so (a2') is closed when the
  two normalise equal. A held download is read from the submission's state
  and, since e442e3a54, the identity state by canonical id (:1098-1109), so
  a held download with no grab row stays alone too. Review nits in 92ff005de: a cut manual no-reacquire
  request releases the scope without a reopen (:1268-1280), and both sweeps
  read every Grabbed scope in pages of 200 (:1343-1366). P62 review
  (de1df988a and d64cd16a6): the row must also be no older than the grab
  (an older row is one the search missed) and not an accepted import's row
  (`IMPORT_AND_BLOCKLIST_REASON`, written before the file lands, no reopen
  follows); a row past the read limit no longer counts; the reopen of a
  still-listed job writes Failed first (identity and submission state), as
  the cut pass would. Synced in the D112 land run: one download has one
  grab, so the grab bound holds for every row; the accept-import writer
  (ImportAndBlocklist) is not modelled, so excluding its row only narrows a
  reopen the model never takes; `AcqReopenHandled` now writes `dur`,
  `cleanup` and (with a grab row) `legacy` Failed when it reopens through
  the row branch alone (neither Failed nor gone), in the same step as the
  reopen; the identity upsert enqueues the cleanup row itself. Model:
  `AcqReopenHandled` takes `crashes > 0` (every pass that writes a row
  reopens later in the same process, so `bl /\ ~reopened` with no failure
  pass in flight is reachable only from Crash), and the ReSearched edit
  above. MC_research passes; with the new disjunct off in a scratch copy it
  fails through each route: (b) TrackNew, ClientStalls, StallTimeout,
  Dispatch, WorkerFailStart, Crash, TrackNew, stutter; with stalls off,
  (a2') the gate rejects, ClientDropsJob, Crash, stutter; with a grab row
  always, (c) the gate rejects after HistoryRollsOut, Crash, TrackNew,
  CompletedCheck, stutter.
  P58 (0296597b5, ad62bd839; the sweep merged with P62 in 92ff005de):
  operator-queued and manual-replacement grabs now reopen on failure like
  automatic ones. They may take a name blocklisted before them, so for those
  the sweep (:1177) and the handler's already-recorded check (:1691-1710)
  need the download's own Failed state; neither `gone` nor an old row
  reopens them, and route (a) stays open for them when the cut lands before
  the Failed write. The model's download is an automatic grab, so it does
  not change.

- **P66 residuals of P62/P58** (lane c, D113). (a2') The gate's row on a
  download without a grab row takes the rejected torrent's own hash
  (`completed_download_info_hash`), and the sweep's no-row arm reads the hash
  of the job the download is bound to (`load_binding`, :1109-1155), so the
  match no longer hangs on the client's name equalling the grab record's;
  usenet jobs carry no hash and stay name-only. The gate's reopen, first pass
  or retry, now reopens only a scope its download still holds, read fresh
  (not Grabbed on another download, not Completed), so a retry that reaches
  its rejection after the sweep's grace cannot reopen a scope re-grabbed
  meanwhile. It takes a failure guard, but keyed on the client's name, so in
  route a2' (the sweep keys its guard on the grab record's name) the two do
  not exclude each other; (P66 review) the gate's and the sweep's reopens are
  therefore a compare-and-set on the scope's status and grab record as read
  (`reopen_wanted_scope_if_unchanged`), and a grab landing between either
  one's read and its write is kept. (P66 review) With the download in hand
  the gate's row takes that download's own grab-time hash (its submission),
  else the torrent's as its client reports it, never another submission's of
  the same name; neither side takes a hash from a usenet job id. An operator
  grab reopens on the row branch too (a row written after its grab and
  before the restart), which closes the cut between its pass's blocklist
  write and its Failed write; (P66 review) only a row keyed on its own
  torrent hash, since a name-only row may be another download's, so a usenet
  operator grab still waits for its own Failed state. The sweep's Failed write also marks the poller's cached row
  Failed (`AdoptFailed`, `tracked_commands.rs:3005-3028`, only a row still
  Downloading, Missing, ImportPending or FailedPending with no work in
  flight). Model: unchanged
  actions (one download, one grab: the guard's other-download case and the
  operator grab are outside it; the cached-row notice is not modelled, see
  below), and the new safety property ReopenAfterFailure, which holds.

## Known findings at the sync commit

None: every HEAD config passes.

Also found (P112, scratch property, in no config): BlockedReleased without its
`dir` guard fails with a restart. The job leaves the client before its first
import pass, so the pass's lookup misses and ends ImportBlocked before any
import request names the folder (`execute.rs`, both NotEligible branches);
while the row is cached the release may still know the folder from the
completed check, but after a restart nothing does, and the scope stays held
until the operator acts. Upstream has the same gap.

Also found (P66, scratch property, in no config): "no unit lands after the
scope was reopened" (`[][reopened[d] => lib'[d] = lib[d]]_vars`) fails with
a restart: the gate rejects (blocklist, reopen), the process restarts before
the Failed result is persisted, the rebuilt row's completed check finds no
settled durable state, and the retried pass imports the payload
(ClientCompletes, HistoryAppears, TrackNew, CompletedCheck, Dispatch,
WorkerImport reject, WorkerRejectFinish, Crash, TrackNew, CompletedCheck,
Dispatch, WorkerImport with u1). In the code the retried gate rejects the
same payload again unless its inputs changed across the restart (rules,
profile, a new version); then the file lands while a replacement may be
searched. It holds without restarts (MC_research_fenced bounds). The gate
writes nothing durable before its reopen; the reopen waits for nothing.

Also seen (no property broken): failure handling enqueues durable cleanup
(`update_tracked_state`) before its worker result is merged, and the
acquisition sweep needs no tracker row at all, so cleanup can act on a
client-failed torrent before the tracker shows Failed; D96 still holds there.
The acquisition sweep's own RecordingFailed retries once per acquisition
cycle, not on the failure-retry ladder (it holds no tracker row); its pacing
is the acquisition cycle, which the model does not time.

## Proven breaks

Each Rust break compiled (`cargo check -p scryer-application`, together) and
was reverted at 52427b594; each model mirror alone gave exit 2 on its config,
re-run against the model synced at c39fe71d7. Code lines below are at
2faafd72c, except the P56 rows: model only, at 47b0eed54 (each mirror alone,
in a scratch copy of `download_lifecycle/`, gave the result shown); the
code-side red proof of the P56 fixes is the lane's Verify stage, not run here.

| property | scratch break in the code | mirror in the model | config | result |
|---|---|---|---|---|
| NoEarlyRemoval | delete the D96 `if` block, `results.rs:625-631` | in `CleanupRun`, `d96Holds == FALSE` | MC_removal_fenced | fail: goal met while downloading, client fails, sweep handles it, cleanup removes the torrent with `can_remove` = none |
| NoEarlyRemoval | an unverified Imported decision settles: `if verified \|\| result.decision == ImportDecision::Imported {` at `result_state.rs:501` | in the new-units branch of `WorkerImport`, `IF Verified(d, lib[d] \cup s) THEN` becomes `IF TRUE THEN` (`acc` still comes from `Verified`) | MC_removal_fenced | fail: partial import, Imported persisted, goal met, torrent removed |
| NoSelfUpgrade | `check_not_already_imported` never rejects: `if false && existing_size == ...` (`checks.rs:248`) | the nothing-new branch's outcome `ELSE R("ImportBlocked", ...), FALSE)` becomes `ELSE Retry(d, 0), TRUE)` | MC_upgrade_fenced | fail: partial import, retry rewrites u1 at the same destination |
| Settles | retryable result without backoff: replace `let attempts = td.schedule_import_execution_retry(...)` at `result_state.rs:713` with `td.state = TrackedDownloadState::ImportPending; let attempts = 0u32;` | the backoff branch `Retry(d, att[d])` becomes `R("ImportPending", att[d], FALSE, burned[d])` | MC_settles_fenced | fail: loop Dispatch, WorkerImport, Merge with no window |
| ReSearched | `if false && matches!(outcome, Reopened)` at `client_snapshot.rs:1943` | `UNCHANGED reopened` in both `WorkerFailFinish` and `AcqSweepFinish` (same function; the post-gate reopen is other code and stays) | MC_research_fenced | fail: sweep blocklists, `can_remove` true, cleanup removes the torrent, never reopened |
| Settles | (model only, not compiled) the failure check ignores the no-grab window: drop the `no_grab_recheck_deferred` return, `failed_download.rs:48-52` | in `FailedCheck`, `cl[d] = "failed" /\ ~ngDefer[d]` becomes `cl[d] = "failed"` | MC_v3d1424feb | fail: FailedCheck, Dispatch, WorkerFailStart, Merge several times per window |
| Settles | (model only, not compiled) the completed check ignores it: drop `check.rs:37-42` | in `CompletedCheck`, drop the `ngDefer` branch and both `~ngDefer[d]` guards | MC_v3d1424feb | fail |
| NoEarlyRemoval | (model only) revert P51 F6: park a non-burned Failed row again | the park branch takes `cleanup[d] = "failed" /\ ~burnedRow` again | MC_DownloadLifecycle | fail: stall, failure handling, park, goal met, removal |
| Settles | (model only) revert P51 F4: a lookup miss returns a bare ImportPending | lookup-miss branch `R("ImportPending", att[d], FALSE, burned[d])`, the pass needs `hist = "visible"` | MC_vhistory | fail: Dispatch, WorkerImport, Merge every tick |
| NoSelfUpgrade | (model only, at 47b0eed54) revert P56 F2r: an unreadable incumbent is "no match" | the fault branch is `Pass(d, lib[d], ..., TRUE)` again (recycle and rewrite) | MC_upgrade | fail: partial import, Retry, the repeat pass with the fault |
| Settles | (model only) revert P56 F7r gate: the write error is only logged | the gate fault branch goes on to `import_rej` with `bl` unchanged | MC_vdberror | fail: gate rejects with the fault, reopen, Failed persisted without a blocklist row, stutter |
| Settles | (model only) revert P56 F7r panic: a panicked failure worker ends Failed | the panic branch's result is `R("Failed", ...)` | MC_vdberror | fail: import, failure pass panics, Failed persisted unblocklisted |
| Settles | (model only) revert the P56 ladder: Merge schedules no failure retry | Merge's FailedPending case sets `fAtt` 0, `fDefer` FALSE | MC_vfaults | fail: loop Dispatch, WorkerFailStart (fault), Merge |
| Settles | (model only) the dispatch ignores the failure retry: drop `tracked_commands.rs:3269-3275` | Dispatch's FailedPending branch without `~fDefer[d]` | MC_vfaults | fail: Merge, Dispatch, WorkerFailStart in flight before FClock |
| ReSearched | (model only, at e442e3a54) drop P62's row-predates branch: `if !blocklist_row_cut_by_restart(` -> `if true \|\|` at `client_snapshot.rs:1216` | the `crashes > 0` disjunct of `AcqReopenHandled` becomes `FALSE /\ ...` | MC_research | fail: (b) stall timeout, failure pass blocklists, Crash, rebuilt Downloading, stutter; (a2') and (c) with stalls off / a grab row always (see Fixed) |
| ReopenAfterFailure | (model only, P66) drop the P62 review's Failed write before the sweep's reopen (d64cd16a6, `client_snapshot.rs:1300-1332`) | in `AcqReopenHandled`, `IF legacy[d] /= "failed" /\ ~(grab[d] /\ cl[d] = "gone")` becomes `IF FALSE` | MC_DownloadLifecycle | fail: client fails, the sweep blocklists, Crash, AcqReopenHandled reopens a listed job that is not Failed |
| ReSearched | (model only) drop P56's handled-failure reopen | `AcqReopenHandled` disabled (`FALSE /\ ...`), in a scratch copy whose Crash cannot land in the F5r windows | MC_research | fail: sweep blocklists, Failed written, restart, cleanup removes the torrent (`can_remove` true), never reopened; with it on, the same scratch copy passes |
| BlockedReleased | (model only, P112) revert the release: no `release_import_blocked_downloads_gone_from_client` call | `ReleaseBlocked` disabled (`FALSE /\ ...`) | MC_research_fenced | fail: import ends ImportBlocked, persisted, ClientDropsJob, FilesRemoved, stutter |
| ReopenAfterFailure | (model only, P112) the release ignores the listing: drop the `listed_jobs` check | `ReleaseBlocked` without `cl[d] = "gone" /\ outGone[d]` | MC_research_fenced | fail: a listed job is released right after its block is persisted |
| BlockedReleased | (model only, P112) the release reads only cached rows, not the stored ones | `st[d] \in {"ImportBlocked", "None"}` becomes `st[d] = "ImportBlocked"` | MC_research | fail: blocked and persisted, job and folder gone, Crash, no cached row, stutter |

Always revert both the code and the model afterwards and confirm
`git diff --stat -- crates/` is empty and `run.sh` is back to the expected table.

## Bounds and what is not covered

Bounds: one download; `Units = {u1, u2}` (one unit in MC_v60c7b15fb);
`Cap = 4` (the 15 min step); `MaxCrashes` 2 for the safety configs, 1 for
liveness, 0 in MC_research_fenced; at most one fault, except MC_vfaults
(`FaultsRepeat`, fenced). The one-fault bound serves the HEAD liveness
configs; MC_DownloadLifecycle, MC_removal_fenced and MC_upgrade_fenced also
passed with unbounded faults (checked at 2faafd72c with a non-consuming
`Fault`). MC_settles with `FaultsRepeat = TRUE` (scratch, at 47b0eed54) fails
Settles on a model limit, not a code loop: with no grab row the torrent
stalls, the stall timeout fires, a faulted failure pass leaves FailedPending
(Merge drops `stallFp`), the torrent resumes inside the 30 s retry window,
the next pass answers "no grab" and the failure check drops that memory, and
the torrent stalls again. Every turn passes StallTimeout, which the code paces
by the stall timeout; Quiet's stall clause does not see a FailedPending kept by
a fault. Without the stall the same faults pass (MC_vfaults). `goals` and `fb` are
chosen per behaviour. The largest config (MC_settles) has about 2.8M distinct states; two
downloads would square that, so interactions between downloads (the
failed-worker cap of 4, in-flight ids keyed by string, one download's
persist blocking another's poll) are not checked.

**Operator actions are not modelled.** MarkFailed, Ignore, MarkImported,
RetryImport, Forget and manual import all exist in the code
(`tracked_commands.rs:2524-3216`, `app/import/workflow/manual.rs`).
ManualBlocklist and Ignore remove without D96 or the seeding gate
(`results.rs:576-589`), and queue delete and title deletion remove entries
too; NoEarlyRemoval says nothing about them.

Abstracted: time (a backoff window is a flag closed by `Clock`/`NgClock`/`FClock`; the
stall timeout is unpaced in the model, its pacing is the Quiet clause), the
seeding gate (goal decides with goals, `can_remove` without; never_remove, the
private rail and handoff only hold), every download is a Scryer-origin torrent
from an automatic search for a wanted item. Not modelled: the warning timeout
(does not apply to Scryer torrents), password failures (Failed without
blocklist by design, `failed_download.rs:106-130`), MissingBlocklistKey,
no-video backoff, path-missing re-check, the `is_blocked` read error (read as
"not blocked", a second write), read errors inside the F5 still-grabbed check
(read as "not grabbed": AlreadyHandled, the F5 crash window again),
bridged/external snapshots, title deletion, dropped results of retired rows,
Usenet clients, host payload deletion before the entry for entry-only
clients, the scope reopen of a plain missing download (`MarkMissing` leaves
`reopened` alone), a folder that cannot be probed or was never recorded (the
P112 release leaves both alone), the six-hour pause between two looks at one
folder, the 5 min cleanup lease and its expiry, removal liveness (when a
held torrent is finally removed), the two non-transactional writes inside
`persist_tracked_download_state_marker`, and the pipeline internals behind
`execute.rs:192-201` (one pass = one step that commits some units: a series
pass whose gate blocklist write errs after some members imported, P56
`series.rs:260-300`, is the fault branch without them; the review fix
still announces those members, which the model does not track). Since P56 also not
modelled: the series import_reason blocklist write, which stays logged and
dropped because every member already imported (`series.rs:538-547`); the
`before_import` flag on a pre-import backoff (read only for foreign rows,
`tracked_downloads.rs:2312-2320`); the grab-time blocklist write failure,
only logged (`task_runner.rs:5943-5969`, no tracked row); the legacy
projection of an Imported row (only `reconstruct_state` reads it, after
`dur`); an error on the failure pass's Failed write itself, which is
ignored (`let _ =`, `client_snapshot.rs:1924-1937`; the pass reopens anyway,
and Persist writes the state again after the merge); read errors inside the handled-failure reopen (the scope is skipped
and the next cycle retries); the 15 min restart grace of the P62 branch
(`RESTART_RETRY_GRACE`, time is untimed here: the gate's retried pass is not
excluded, and a double reopen is one `reopened`; since P66 that pass reopens
only a scope its download still holds, under the failure guard, which with
one download changes nothing here); the sweep's notice to the poller that
marks its cached row Failed (P66 `AdoptFailed`, fire and forget, only for an
idle row still waiting on the client or an import): a cached-row change the
completed check would make from `dur` anyway, so leaving it out keeps more
behaviours; the operator's
mark-failed request, which the failure-retry window never holds
(`tracked_commands.rs:3271`). The
completed check's adoption of a settled durable state (`check.rs:93-108`) is
never taken in the model, because a restart already rebuilds the row from
that state.

## Sync commit

Sync commit: 6df7072e0

(P112, lane a: the import-blocked release was modelled with its change, see
`ReleaseBlocked`; the sync commit does not move, because other covered files
changed since: at least the wait while another import holds the client job and
the second grab's refusal (upstream 9aaa60961, b0b0e007b) are not modelled.
`run.sh` gave the expected table, 14/14, with the P112 model.)

(P156, P154: the slop audit's bug fixes and clean-up change covered files, and
no modelled step. A failed read of the "remove from client" setting, or of the
title that names its library, now keeps the download (`result_state.rs`,
`workflow/completed.rs`, `workflow/results.rs`): that only narrows a removal,
which the model already lets wait without a bound. The changes to
`task_runner.rs` and `client_snapshot.rs` are about releases saved before a
grab, outside the model. The clean-up removes wrappers nothing called and
moves shared code into helpers. The sync commit does not move, for the reason
above. `run.sh` gave the expected table, 14/14, on b3f6bbcfb.)

The model was last confirmed to describe the code at this commit (own/main
after the D117 land: lanes a (P71 lists and requests) and b (P71 items 5
and 6). The only covered-file change since 01b1d7d6f is lane b's
client_snapshot.rs (4868d04a3, 6df7072e0): `release_unconfirmed_grab_intent`
reopens its scopes by compare-and-set and claims only the reopens that
happened, and the pack branch of `unconfirmed_grab_wanted_items` leaves a
scope whose grab record names another download. An unconfirmed grab intent
has no tracked download, so it is outside the modelled population, and both
changes only narrow scope writes; no modelled step changes. `run.sh` gave the
expected table (14/14) at the D117 land (covered-file diff
01b1d7d6f..6df7072e0 lists only client_snapshot.rs). 01b1d7d6f was own/main
after the D116 land: lanes a (P69, P70's P64 tests), b (P70's P66 tests) and
c (P70's P65(5) waiver and image limit). The only covered-file changes since
f8b7424ee are lane b's (8ef3668ae, cbd9e8389): the sweep's no-reacquire
release and the failure pass's reopen and no-reacquire release (single and
pack) became compare-and-set writes against the scope as read, and a failure
pass that reopened nothing returns RecordedOnly. With one download and one
grab nothing re-grabs the scope between the read and the write, so no
modelled step changes; `run.sh` gave the expected table (14/14) at the D116
land (the covered-file diff f8b7424ee..01b1d7d6f lists only client_snapshot.rs
and `crates/scryer-domain/src/lib.rs`; lane b also deleted the unconditional
writer `mark_wanted_item_failed_without_reacquire` from search.rs, which is
not in the table). Lane a's domain additions in `crates/scryer-domain/src/lib.rs`
(request_seasons_cover, monitor_type_asks_for_past_seasons) touch no
modelled state. f8b7424ee was own/main
after the D113 land: lanes a (P64), b (P65), c (P66 and its review) and d
(P67); 512e496f8 is the P66 sync, lane c's dee86fd1e. Between them the
covered changes are the P66 review's 245ff48f2 and 387b7383d: the gate's and
the sweep's reopens became a compare-and-set on the scope as read, gate rows
take the download's own hash, operator rows match by hash only, and the
sweep's row arm falls back to the bound torrent hash; with one download and
one grab none of them changes a modelled step (see the P66 entry under
Fixed). The only other covered-file change in the land is lane a's re-export
of P64's request identity in `crates/scryer-domain/src/lib.rs` (1b1737853,
b7b9626e2), which touches no modelled state. Every config was re-run with
`run.sh` at the D113 land and gave the expected table. 39bcd3691 is own/main after the D112 land:
lanes a (P58), b (P59), c (P60, P62 and its review) and d (P63 upstream
picks); e442e3a54 is the P62 sync on lane c, and 6709e3d08 the P56 sync).
At P66 the covered changes were read from 39bcd3691 (see the P66 entry under
Fixed; MC_DownloadLifecycle, MC_research and MC_research_fenced were re-run).
At the D112 land the covered changes were read from e442e3a54 and dbdd36f7f:
the P62 review's Failed
write is now in `AcqReopenHandled`; P58's operator-grab reopen, its
special-title mapping in verification (an input, `nv`), its no-audio review
hold at the gate (one more cause of the existing ImportBlocked hold), its
always-written upgrade audit event, and P63's multi-episode role handoff in
`execute_upgrade` change no modelled state. Every config was re-run with
`run.sh` and gave the expected table. Move it forward only after re-reading
the changed covered code and getting the expected table from `run.sh`.
