---
name: verify-download-lifecycle
description: Model-check the tracked-download lifecycle (qBittorrent job, queue poller, import worker, failure handling and the acquisition failure sweep, durable cleanup with the seeding gate and D96, restart) with TLA+/TLC. Use when a change touches any file in this skill's coverage table, when cherry-picking upstream fixes 058bf2c86, 69326fdf3, 60c7b15fb or 3d1424feb, or when asked whether a download can be removed too early, imported twice, or retried in a loop.
---

# Verify the download lifecycle

A TLA+ model of one tracked torrent download, checked by TLC over every
order of steps within small bounds. It is a model, not the code: it is only
as true as the "Coverage" table below. Ledger: D99 / P50.

## Run it

```sh
bash parity/tla/run.sh                 # all configs, about 80 s; needs java 11+ and bash
bash parity/tla/run.sh MC_upgrade      # one or more configs, prints the trace
TRACE=1 bash parity/tla/run.sh         # also print traces of expected failures
```

The script fetches the pinned `tla2tools.jar` 1.8.0 into `~/.cache/tla/` and
checks its sha256. Exit 0 = everything passed; 1 = only the known findings
below failed (the expected state at the sync commit); 2 = UNEXPECTED: a new
violation, a known finding that stopped failing, or a TLC error. TLC runs
with several workers, so two runs can print different counterexamples for
the same finding.

Expected table at the sync commit:

| config | checks | expected | what it is |
|---|---|---|---|
| MC_DownloadLifecycle | TypeOK, NoEarlyRemoval | fail (F6) | HEAD, every environment precondition on, 2 restarts |
| MC_removal_fenced | TypeOK, NoEarlyRemoval | pass | HEAD minus the F6 precondition (keeps goals, errors, restarts) |
| MC_upgrade | NoSelfUpgrade | fail (F2) | HEAD |
| MC_settles | Settles | fail (F1/F2/F4/F7) | HEAD |
| MC_research | ReSearched | fail (F5) | HEAD, 1 restart |
| MC_upgrade_fenced | NoSelfUpgrade | pass | HEAD minus the F2 precondition |
| MC_settles_fenced | Settles | pass | HEAD minus the F1, F2, F4, F7 preconditions (a payload may still never verify) |
| MC_research_fenced | ReSearched | pass | HEAD, no restart |
| MC_v3d1424feb | Settles | fail (F1) | fenced + origin marker without a grab row |
| MC_v69326fdf3 | Settles | fail (F2) | fenced + repeat pass over a partly imported pack |
| MC_v60c7b15fb | Settles | fail (F2+F3) | fenced + a single film that never verifies AND a repeat pass; needs both |
| MC_vhistory | Settles | fail (F4) | fenced + entry leaves the recent-history lookup |
| MC_vdberror | Settles | fail (F7) | fenced + one DB call in failure handling or Persist errs |

The `fenced` configs only switch off environment preconditions (constants);
they never change an action. They let a regression in the rest of the model
show while the HEAD findings stay open. Never edit a HEAD config to make it pass.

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
  verification `app/import/completed_download/result_state.rs:465-472`,
  `verification.rs:172-195`; parity checks c0010/c0011
  (`crates/scryer/tests/parity_flow.rs:486-531`); commit 52427b594.
  NOT guaranteed by HEAD (finding F6).
- **NoSelfUpgrade (safety).** No import pass replaces a library file with the
  same payload as an "upgrade" of itself. Harm: the library copy is recycled
  and rewritten on every retry, filling the recycle bin. Evidence: D99 target
  and the promise stated by upstream 058bf2c86; the duplicate check
  `app/import/checks.rs:228-262` already refuses it at the same destination.
  NOT guaranteed by HEAD (finding F2).
- **Settles (liveness).** Every finished download ends imported, failed AND
  blocklisted, blocked for the operator (ImportBlocked, Missing), or keeps
  retrying at the 15 min cap; no loop re-runs work faster than that without
  progress. Also counted as settled (`Quiet`), because no worker runs: no
  cache row while the client no longer lists the job; ImportPending waiting
  for a history entry that left the lookup (the per-tick completed check
  re-reads, `check.rs:23-36, :104-108`); and a stall-timeout FailedPending,
  whose next firing waits a whole stall timeout (default 360 min,
  `settings/keys.rs:39`; the clock restarts when it fires,
  `tracked_downloads.rs:1313`). Harm: a worker plus client/DB reads every
  10 s forever, a download that never finishes, or a failure the next search
  can grab again. The stall clause holds only for a stall timeout of 15 min
  or more; the setting accepts any positive number of minutes
  (`tracked_downloads.rs:496-499`). Evidence: "Only progress resets the execution backoff ...
  or an unverifiable download re-runs its import on every poll forever"
  (`result_state.rs:220-225, :430-433`); unbounded retry by design
  (`app/integration/tracked_downloads.rs:187-192`), hence "at the cap" counts
  as settled; `FailureHandlingOutcome::Reopened`/`RecordedOnly` docs say the
  failed release "is blocklisted" (`client_snapshot.rs:123-133`).
- **ReSearched (liveness).** A blocklisted failed release gets its wanted scope
  reopened so a replacement is searched. Scope: automatic search grabs of a
  wanted item that resolves (operator-queued or manual-replacement grabs,
  skip_reacquire and an unresolvable wanted item record without a reopen by
  design, `client_snapshot.rs:1359-1438`; they are outside the modelled
  population). Harm: the title silently stays without a file. Evidence is
  weaker than for the others: the doc says failure handling "optionally
  triggers a re-search" (`failed_download.rs:44-47`); the reopen is
  `app/acquisition/workflow/client_snapshot.rs:1485-1504`, and parity c0011 /
  commit 52427b594 expect "blocklisted and re-searched". Added beyond D99's three.
- **TypeOK.** Variables stay in their domains (a modelling sanity check).

Fairness assumed for the liveness properties: weak fairness on each Scryer
step per download (poll checks except the stall timeout, dispatch, both
workers, the acquisition sweep, merge, persist, cleanup, the clock closing a
backoff window) and on one environment step: a completed job's entry
eventually appears in the client's history listing. No fairness on the stall
timeout (its outage guard can hold it off for ever,
`tracked_downloads.rs:1278-1290`), client failure, stall, job removal,
`can_remove`, the seed goal or a grab row appearing. Transient errors are
assumed to stop: while one lasts, the no-backoff ImportPending returns
(`execute.rs:124-160`, `tracked_commands.rs:3494-3502, :3772-3778`) behave
like the history-miss branch. Restarts are bounded (`MaxCrashes`), because
each restart resets the in-memory backoff to 30 s by design.

## Does my change touch the verified code?

```sh
git diff --stat 52427b594..HEAD -- \
  crates/scryer-application/src/integration/tracked_downloads.rs \
  crates/scryer-application/src/integration/workflow/tracked_commands.rs \
  crates/scryer-application/src/import/failed_download.rs \
  crates/scryer-application/src/import/completed_download/ \
  crates/scryer-application/src/import/workflow/completed.rs \
  crates/scryer-application/src/import/workflow/results.rs \
  crates/scryer-application/src/import/workflow/wanted.rs \
  crates/scryer-application/src/import/workflow/series_movie.rs \
  crates/scryer-application/src/import/checks.rs \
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
writes `TrackedDownload.state`, `import_execution_retry`, the durable tracked
state, the cleanup row, the blocklist or the wanted scope, or removes a
client entry: it needs an action.

## Coverage (paths: `app/` = `crates/scryer-application/src/`)

| file | functions | model action |
|---|---|---|
| app/integration/workflow/tracked_commands.rs | poller `select!` loop :2053-2274 (one arm at a time) | `PollerFree` guard on every poller action |
| app/integration/tracked_downloads.rs | `build_new_tracked_download` :929, `reconstruct_state` :1901-2053 | `TrackNew` |
| app/import/failed_download.rs | `check` :16-42 | `FailedCheck` |
| app/import/completed_download/check.rs | `check_with_lookup` :13-340, `mark_waiting_for_completed_history` :403, `missing_completed_history_is_retryable` :425-450 | `CompletedCheck` |
| app/integration/tracked_downloads.rs | `fail_stalled_torrents_for_client` :1231-1302, `torrent_stall_timeout` :496; app/settings/keys.rs :39 | `StallTimeout` (no fairness), Quiet's stall clause |
| app/integration/tracked_downloads.rs, tracked_commands.rs | `update_trackable` :1377, `should_preserve_tracked_download` :1355-1374, `record_missing_client_download` :1578 | `MarkMissing` (and which states it leaves alone) |
| app/integration/workflow/tracked_commands.rs | `prepare_tracked_download_background_work_dispatch` :3229-3249, `try_dispatch_next_...` :3565, in-flight insert :3713, AllTrackable :1351-1364, `trackable_ids_excluding_client_types` :3274-3290 | `Dispatch` |
| app/import/completed_download/execute.rs | `mark_importing` :12-19 | `Dispatch` |
| app/integration/tracked_downloads.rs | `import_retry_deferred` :327-335, `schedule_import_execution_retry` :340-362, `import_execution_retry_delay` :201-208 | `Clock`, `Retry`, `defer`/`att`, `Cap` |
| app/import/completed_download/execute.rs | `import_inner` :41-273, `resolve_completed_download_for_import` :364-382, `total_successful_artifacts` :456-466 | `WorkerImport` |
| app/import/completed_download/result_state.rs | `apply_import_result_with_completed` :397-711 (Rejected+burned :481-572, UnwantedExecutables :575-603), `schedule_partial_import_retry` :226-233 | `WorkerImport` branches, `WorkerRejectFinish` |
| app/import/completed_download/verification.rs | `VerificationOutcome::is_success` :172-195 (Proven or Fallback) | `Verified`, `fb`, `acc` |
| app/import/checks.rs | `check_not_already_imported` :228-262 | `WorkerImport` same-destination branch |
| app/import/workflow/wanted.rs :679, series_movie.rs :2265, :3081 | upgrade of a superseded incumbent | `WorkerImport` repeat branch (`RepeatUpgradeCanHappen`) |
| app/import/post_download_gate.rs, series_movie.rs :2040-2070 | `blocklist_release_for_title` :2130-2172, reopen via `reset_scopes_for_retry` :2456-2477 | `WorkerImport` gate-reject branch, `WorkerRejectFinish` |
| app/import/failed_download.rs, app/acquisition/workflow/client_snapshot.rs | `process_failed` :48-160; `process_download_failure_with_cleanup_intent` :1173-1530 (early return :1199-1211, guard lock :1253-1264, is_blocked :1266-1308, blocklist :1440-1459 -> :309-333, reopen :1488-1504, `update_tracked_state` :1515-1527) | `WorkerFailStart`, `WorkerFailFinish` |
| app/acquisition/workflow/client_snapshot.rs, task_runner.rs | `check_grabbed_for_failures` :867-1058, called at task_runner.rs:385 | `AcqSweepStart`, `AcqSweepFinish` |
| app/integration/workflow/tracked_commands.rs | worker panic arm :3916-3928 | `WorkerImport` ImportBlocked branch, `WorkerFailStart` error branch |
| crates/scryer-infrastructure-workflow/src/workflow/stores/download_submission_store.rs | `update_tracked_state` :2554-2600, identity upsert + `enqueue_cleanup_tx` :1467-1567 | `WorkerFailFinish`, `AcqSweepFinish`, `Persist` |
| crates/scryer-infrastructure-workflow/src/workflow/stores/download_cleanup.rs | `enqueue_cleanup_tx` :113-149 | `Persist`, `CleanupRun` park |
| app/integration/workflow/tracked_commands.rs, tracked_downloads.rs | `handle_tracked_download_background_work_result` :3871-3966, `merge_background_work_state_from` :284-305, `persist_terminal_state_by_download_id` :1690-1748, `persist_tracked_download_state_marker` :3065-3157 | `Merge`, `Persist` |
| app/import/workflow/completed.rs | `run_claimed_download_cleanup` :910-1240 (settled recheck :930-943, state from the row :973), `terminal_failure_origin_for_tracked` :759-806 | `CleanupRun` |
| app/import/workflow/results.rs | `reconcile_terminal_download_cleanup` :556+ (D96 :625-631, seeding gate :634-724, delete :1031-1039) | `CleanupRun` (`d96Holds`, `released`) |
| app/import/seeding_gate.rs | `evaluate_seeding_obligation` :475-569 (goals decide alone :536-548; can_remove without goals :551-569) | `released`, `goals` |
| app/integration/workflow/tracked_commands.rs | `reconcile_terminal_tracked_downloads` :4324-4431 (restore :4383), `apply_terminal_cleanup_outcome` :4084-4171, `park_tracked_download_in_imported_seeding` :4276-4307, `promote_imported_seeding_to_imported` :4309-4323 | `CleanupRun` (park branch, `burnedRow`) |
| app/integration/workflow/tracked_commands.rs | `TrackedDownloadRuntimeState::new` :131-142, :2035 | `Crash` |

Variable glossary: `st` = `TrackedDownload.state` ("None" = no cache row);
`att`/`defer` = `import_execution_retry` attempts / window open; `wait` =
`waiting_for_completed_history`; `wk` = `tracked_work_in_flight` (plus the
worker's position: `import_rej` = gate rejected and blocklist step done,
`failed_bl` = failure blocklist step done); `res` = the worker clone when it
finished; `pend` = merged, persist not yet run; `sw` = the acquisition sweep
is between its blocklist and reopen; `dur` = `download_identity_states`
tracked state; `legacy` = `download_submissions.tracked_state`; `cleanup` =
the `download_cleanup` row; `lib` = units whose library file is committed;
`bl` = blocklisted; `reopened` = scope reopened; `cl`, `canRemove`,
`seedMet`, `hist`, `grab`, `nv`, `goals`, `fb` = qBittorrent state,
`seeding.can_remove`, seed goal met, history listing, grab row exists,
payload can never verify, seed goals persisted at grab, verification may
accept the payload as Fallback. `armed`, `selfUp`, `badRemoval`, `rejected`,
`acc` (verification accepted a pass) are bookkeeping for the properties only.

Environment preconditions (constants; the code has no guard against them):
`MayLackGrabRow`, `MayNeverVerify`, `RepeatUpgradeCanHappen`,
`HistoryCanRollOut`, `ClientCanDropJob`, `DbCallsCanFail` (one DB call in
failure handling or Persist errs and is logged and carried on),
`ClientLimitBeforeGoal` (qBittorrent's own share limit says removable while
the profile goal is unmet).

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
  (see "Proven breaks"), compile it (`cargo check -p scryer-application`),
  mirror it, confirm `run.sh` catches it, then drop both
  (`git checkout -- crates/`; never `git stash`).
- When a finding is fixed, its HEAD and variant configs may start passing
  (exit 2, "UNEXPECTED pass"): model the fix in the action it changes, update
  `CONFIGS` in `parity/tla/run.sh` and the tables here. A fix does not flip a
  config by itself when the fixed end state needs new model state; see the
  recipe below.
- Move the sync commit below only after the model again describes the code at
  the new commit and `run.sh` gives the expected table.

Recipe, cherry-picking 3d1424feb (`failed_without_grab_recheck`, a backoff on
the same `import_execution_retry_delay` ladder): add memory variables for its
attempts and open window (reset on `Crash`, closed by a `Clock`-like fair
action); in `WorkerFailStart`'s no-grab branch bump them (merged back if the
patch adds the field to `merge_background_work_state_from`; check it); guard
`FailedCheck` with "no open window" and clear them when `cl` leaves
`failed`; add the Quiet clause `st = "Downloading" /\ cl = "failed" /\`
attempts at `Cap` (the same "at the cap" rule as `AtCap`). MC_v3d1424feb
may keep failing through F1b (below), which that patch does not touch: replay
the trace, and if F1b holds record it, do not fence it away.

## Known findings at the sync commit

None of the four upstream fixes is in this tree. F1-F4 and F7 break Settles;
F2 also breaks NoSelfUpgrade; F5 breaks ReSearched; F6 breaks NoEarlyRemoval.

- **F1 (3d1424feb shape; confirmed by reading).** A qBittorrent job with
  Scryer's origin marker fails, and no `download_submissions` grab row is
  found (missing, or a read error: `failed_download.rs:186` maps it to
  "no grab"). (1) `failed_download_handler::check` sets FailedPending
  (`failed_download.rs:39-41`). (2) Dispatch starts a Failed worker
  (`tracked_commands.rs:3244-3246`). (3) `process_failed` finds no grab row and
  sets Downloading, nothing persisted, no backoff (`failed_download.rs:53-58`).
  (4) The merge applies it; the next 10 s tick repeats step 1, forever.
  Harm: a worker and a DB lookup every 10 s per job; never blocklisted or cleaned up.
  **F1b** (same precondition, completed job; found by TLC, plausible: the
  completed check's admission and title-proof steps, `check.rs:131-327`, may
  stop a no-grab row before any import pass, not checked): an import pass
  returns UnwantedExecutables, so the row goes FailedPending
  (`result_state.rs:575-603`); `process_failed` finds no grab row and sets
  Downloading; the completed check sets ImportPending again (`check.rs:336`)
  and the import pass reruns every tick. Upstream 3d1424feb gates only
  `check` (`failed_download.rs`; its `tracked_downloads.rs` part adds the
  field and its merge), not `check_with_lookup`, so it would not close F1b.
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
  library file is rewritten and the recycle bin grows every 30 s. The
  destination-resolution step (2) is from reading the upstream fix, not
  traced through `wanted.rs`/`series_movie.rs` here.
- **F3 (60c7b15fb).** A series-movie film with extras can never verify
  (`verification.rs:776-793` allows largest-video-only for facet movie only).
  Verification is an environment input here (`nv`), so 60c7b15fb's own harm
  (a film that should end Imported ends ImportBlocked or retrying at the cap)
  is not a property of this model. When its retry pass resolves the same
  destination, the duplicate check refuses it and the download ends
  ImportBlocked (`series_movie.rs:1610-1671`, `result_state.rs:691-709`): no
  loop. With F2's precondition it loops at 30 s (MC_v60c7b15fb, which needs
  both; either fix flips it).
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
  The widened re-read (`tracked_commands.rs:3389-3405`) does not close it. The
  same no-backoff return also follows transient errors (origin resolution
  `execute.rs:124-140`, submission still persisting `:142-160`, a completed
  lookup load error read as an empty lookup `tracked_commands.rs:3494-3502`,
  the in-worker retired read `:3772-3778`); a persistent DB error turns any of
  them into the same 10 s loop.
- **F5 (plausible; crash window).** (1) The Failed worker (or the acquisition
  sweep) writes the blocklist (`client_snapshot.rs:1440-1459`). (2) The process
  restarts before the scope reopen (`:1488-1504`). (3) After restart no
  durable state exists; the next handler run finds `is_blocked` true and
  returns AlreadyHandled (`:1307-1308`) before the reopen, and so does the
  sweep. (4) The row ends Failed and is cleaned up; the title is never
  re-searched. TLC also finds routes through the job being removed from the
  client before the restart, and a stall-timeout failure whose torrent
  resumes after the restart.
- **F6 (new; confirmed by reading, TLC trace, not run against the app).**
  (1) A torrent with persisted seed goals stalls; the stall timeout sets
  FailedPending (`tracked_downloads.rs:1231-1330`, client-failure origin) and
  failure handling blocklists, reopens and writes legacy 'failed', which
  enqueues cleanup (`client_snapshot.rs:1515-1527`). (The same holds for a
  client-reported failure whose torrent the user later resumes.)
  (2) qBittorrent's own share limit says `can_remove` = true before the
  profile goal is met, so D96
  passes (`results.rs:625-631`) and the goal holds (`seeding_gate.rs:536-548`):
  HeldForSeeding. (3) `apply_terminal_cleanup_outcome` keeps only BURNED
  Failed rows as Failed (`tracked_commands.rs:4092-4112`); this one is parked
  as ImportedSeeding and persisted `imported_seeding`
  (`:4276-4307`), which rewrites the cleanup row to `imported_seeding`
  (`download_cleanup.rs:113-143`; nothing refuses failed -> imported_seeding,
  `download_submission_store.rs:1467-1567`). (4) `can_remove` turns false or
  unknown (a client limit raised, a re-check). (5) The stalled torrent keeps
  uploading the pieces it has and its ratio reaches the goal
  (`seeding_gate.rs:585-592`); the row's
  state is now ImportedSeeding, so D96 no longer applies and the torrent is
  removed with its data (`results.rs:756-762`); `promote_imported_seeding_to_imported`
  then records the failed download as imported (`:4309-4323`). Harm: D96
  bypassed, and a failed download reported as imported. Needs both goals and a
  client limit reached before the goal (`ClientLimitBeforeGoal`). Likely fix:
  keep every non-imported Failed row in Failed at `tracked_commands.rs:4093`.
- **F7 (fault-conditional).** One DB error in failure handling ends the
  download Failed with no blocklist entry: `blocklist.block` errs and is only
  logged, the scope is still reopened (`client_snapshot.rs:318-330`; the
  post-download gate the same, `post_download_gate.rs:2154-2172`); or
  `find_failed_submission_for_download` errs, reads as "no submission", and
  the early return writes nothing (`:1060-1078`, `:1199-1211`), then
  `process_failed` sets Failed (`failed_download.rs:159`); a panicked failure
  worker also ends Failed (`tracked_commands.rs:3921-3928`). The acquisition
  sweep rescues the second case only while the job is still listed as failed
  and the scope not reopened. Harm: the same release can be grabbed again.
  The code's "no destructive cleanup may follow an unconfirmed blocklist
  write" (`client_snapshot.rs:136`) is enforced for manual failures only
  (`:1461-1483`).

Also seen (no property broken): failure handling enqueues durable cleanup
(`update_tracked_state`) before its worker result is merged, and the
acquisition sweep needs no tracker row at all, so cleanup can act on a
client-failed torrent before the tracker shows Failed; D96 still holds there.

## Proven breaks (each caught at the sync commit)

Each Rust break compiled (`cargo check -p scryer-application`, together) and
was reverted; each mirror alone gave exit 2 on its config.

| property | scratch break in the code | mirror in the model | config | result |
|---|---|---|---|---|
| NoEarlyRemoval | delete the D96 `if` block, `results.rs:625-631` | in `CleanupRun`, `d96Holds == FALSE` | MC_removal_fenced | fail: goal met while downloading, client fails, sweep handles it, cleanup removes the torrent with `can_remove` = none |
| NoEarlyRemoval | an unverified Imported decision settles: `if verified \|\| result.decision == ImportDecision::Imported {` at `result_state.rs:465` | in the new-units branch of `WorkerImport`, `IF Verified(d, lib[d] \cup s) THEN` becomes `IF TRUE THEN` (`acc` still comes from `Verified`) | MC_removal_fenced | fail: partial import, Imported persisted, goal met, torrent removed |
| NoSelfUpgrade | `check_not_already_imported` never rejects: `if false && existing_size == ...` (`checks.rs:248`) | the same-destination branch's outcome `ELSE R("ImportBlocked", ...), FALSE)` becomes `ELSE Retry(d, 0), TRUE)` | MC_upgrade_fenced | fail: partial import, retry rewrites u1 at the same destination |
| Settles | retryable result without backoff: replace `let attempts = td.schedule_import_execution_retry(...)` at `result_state.rs:677` with `td.state = TrackedDownloadState::ImportPending; let attempts = 0u32;` | retryable branch `Retry(d, att[d])` becomes `R("ImportPending", att[d], FALSE, burned[d])` | MC_settles_fenced | fail: loop Dispatch, WorkerImport, Merge with no window |
| ReSearched | `if false && matches!(outcome, Reopened)` at `client_snapshot.rs:1488` | `UNCHANGED reopened` in both `WorkerFailFinish` and `AcqSweepFinish` (same function; the post-gate reopen is other code and stays) | MC_research_fenced | fail: sweep blocklists, `can_remove` true, cleanup removes the torrent, never reopened |

Always revert both the code and the model afterwards and confirm
`git diff --stat -- crates/` is empty and `run.sh` is back to the expected table.

## Bounds and what is not covered

Bounds: one download; `Units = {u1, u2}` (one unit in MC_v60c7b15fb);
`Cap = 4` (the 15 min step); `MaxCrashes` 2 for the safety configs, 1 for
liveness, 0 in MC_research_fenced. `goals` and `fb` are chosen per behaviour.
The largest config has about 1.5M distinct states; two downloads would square
that, so interactions between downloads (the failed-worker cap of 4, in-flight
ids keyed by string, one download's persist blocking another's poll) are not
checked.

**Operator actions are not modelled.** MarkFailed, Ignore, MarkImported,
RetryImport, Forget and manual import all exist in the code
(`tracked_commands.rs:2524-3192`, `app/import/workflow/manual.rs`).
ManualBlocklist and Ignore remove without D96 or the seeding gate
(`results.rs:576-589`), and queue delete and title deletion remove entries
too; NoEarlyRemoval says nothing about them.

Abstracted: time (a backoff window is a flag closed by `Clock`; the stall
timeout is unpaced in the model, its pacing is the Quiet clause), the seeding
gate (goal decides with goals, `can_remove` without; never_remove, the private
rail and handoff only hold), every download is a Scryer-origin torrent from an
automatic search for a wanted item. Not modelled: the warning timeout (does
not apply to Scryer torrents), password failures (Failed without blocklist by
design, `failed_download.rs:60-82`), MissingBlocklistKey, no-video backoff,
path-missing re-check, the grab-lookup read error as a transient (only as the
constant `MayLackGrabRow`), bridged/external snapshots, title deletion,
dropped results of retired rows, Usenet clients, host payload deletion before
the entry for entry-only clients, the 5 min cleanup lease and its expiry,
removal liveness (when a held torrent is finally removed), the two
non-transactional writes inside `persist_tracked_download_state_marker`, and
the pipeline internals behind `execute.rs:192-201` (one pass = one step that
commits some units). The completed check's adoption of a settled durable
state (`check.rs:87-102`) is never taken in the model, because a restart
already rebuilds the row from that state.

## Sync commit

Sync commit: 52427b594

The model was last confirmed to describe the code at this commit (own/main).
Move it forward only after re-reading the changed covered code and getting the
expected table from `run.sh`.
