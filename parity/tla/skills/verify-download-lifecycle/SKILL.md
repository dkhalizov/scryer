---
name: verify-download-lifecycle
description: Model-check the tracked-download lifecycle (qBittorrent job, queue poller, import worker, failure handling and the acquisition failure sweep, durable cleanup with the seeding gate and D96, restart) with TLA+/TLC. Use when a change touches any file in this skill's coverage table, when cherry-picking upstream import or failure-handling fixes, or when asked whether a download can be removed too early, imported twice, or retried in a loop.
---

# Verify the download lifecycle

A TLA+ model of one tracked torrent download, checked by TLC over every
order of steps within small bounds. It is a model, not the code: it is only
as true as the "Coverage" table below. Ledger: D99 / P50, synced to the
P51 fixes (D100) and the P49 picks 058bf2c86, 69326fdf3, 60c7b15fb.

## Run it

```sh
bash parity/tla/run.sh                 # all configs, about 4 min; needs java 11+ and bash
bash parity/tla/run.sh MC_upgrade      # one or more configs, prints the trace
TRACE=1 bash parity/tla/run.sh         # also print traces of expected failures
```

The script fetches the pinned `tla2tools.jar` 1.8.0 into `~/.cache/tla/` and
checks its sha256. Exit 0 = everything passed; 1 = only the known findings
below failed (the expected state at the sync commit); 2 = UNEXPECTED: a new
violation, a known finding that stopped failing, or a TLC error. TLC runs
with several workers, so two runs can print different counterexamples for
the same finding.

Expected table at the sync commit (exit 1):

| config | checks | expected | what it is |
|---|---|---|---|
| MC_DownloadLifecycle | TypeOK, NoEarlyRemoval | pass | HEAD, every environment precondition on, 2 restarts |
| MC_removal_fenced | TypeOK, NoEarlyRemoval | pass | HEAD minus the F6 precondition (regression guard) |
| MC_upgrade | NoSelfUpgrade | fail (F2r) | HEAD |
| MC_settles | Settles | fail (F7r) | HEAD |
| MC_research | ReSearched | fail (F5r) | HEAD, 1 restart |
| MC_upgrade_fenced | NoSelfUpgrade | pass | HEAD minus the 058bf2c86 precondition |
| MC_settles_fenced | Settles | pass | HEAD minus the loop preconditions and faults (a payload may still never verify) |
| MC_research_fenced | ReSearched | pass | HEAD, no restart |
| MC_v3d1424feb | Settles | pass | fenced + origin marker without a grab row (guards F1/F1b) |
| MC_v69326fdf3 | Settles | pass | fenced + repeat pass over a partly imported pack (guards the P49 picks) |
| MC_v60c7b15fb | Settles | pass | fenced + a single film that never verifies AND a repeat pass |
| MC_vhistory | Settles | pass | fenced + entry leaves the recent-history lookup (guards F4) |
| MC_vdberror | Settles | fail (F7r) | fenced + one fault |

The `fenced` configs only switch off environment preconditions (constants);
they never change an action. They let a regression in the rest of the model
show while the HEAD findings stay open. Never edit a HEAD config to make it pass.
With `DbCallsCanFail = FALSE`, MC_settles and MC_upgrade pass; with
`ClientCanDropJob = FALSE`, MC_research still fails through F5r's stall route
(checked at the sync commit, scratch configs).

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
  Holds at the sync commit except under one file-read fault (F2r).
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
  only once its window has elapsed, `ngWaited`). Harm: a worker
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
  wanted item that resolves (operator-queued or manual-replacement grabs,
  skip_reacquire and an unresolvable wanted item record without a reopen by
  design; they are outside the modelled population). Harm: the title silently
  stays without a file. Evidence is weaker than for the others: the doc says
  failure handling "optionally triggers a re-search" (`failed_download.rs:62-63`);
  the reopen is `client_snapshot.rs:1521-1541`, and parity c0011 / commit
  52427b594 expect "blocklisted and re-searched". Added beyond D99's three.
- **TypeOK.** Variables stay in their domains (a modelling sanity check).

Fairness assumed for the liveness properties: weak fairness on each Scryer
step per download (poll checks except the stall timeout, dispatch, both
workers, the acquisition sweep, merge, persist, cleanup, the clocks closing
the two backoff windows) and on one environment step: a completed job's entry
eventually appears in the client's history listing. No fairness on the stall
timeout (its outage guard can hold it off for ever,
`tracked_downloads.rs:1288-1300`), client failure, stall, job removal,
`can_remove`, the seed goal or a grab row appearing. Transient errors are
assumed to stop: `DbCallsCanFail` allows ONE fault per behaviour (variable
`fault`), and a transient error before an import pass takes the execution
backoff since P51 F4. Restarts are bounded (`MaxCrashes`), because each
restart resets the in-memory backoffs to 30 s by design.

Settles wording changed at this sync (property edits, old -> new): the stall
clause was "FailedPending while the client is stalled"; it is now "FailedPending
set by the stall timeout until its result is merged, or while stalled" (a
torrent that resumes while its failure pass runs is still paced by the stall
timeout). `NgAtCap` was added for the no-grab ladder P51 F1 introduced (the
"at the cap" rule the 3d1424feb recipe here asked for, extended to the F1b
import-gate cycle); like `AtCap`'s `armed`, its `ngWaited` keeps a turn that
skips the window from counting as settled (see Proven breaks).

## Does my change touch the verified code?

```sh
git diff --stat 2faafd72c..HEAD -- \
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
`failed_without_grab_recheck`, the durable tracked state, the cleanup row,
the blocklist or the wanted scope, or removes a client entry: it needs an
action.

## Coverage (paths: `app/` = `crates/scryer-application/src/`)

| file | functions | model action |
|---|---|---|
| app/integration/workflow/tracked_commands.rs | poller `select!` loop :2053-2274 (one arm at a time) | `PollerFree` guard on every poller action |
| app/integration/tracked_downloads.rs | `build_new_tracked_download` :938 (no no-grab memory :974), `reconstruct_state` :1911 | `TrackNew` |
| app/import/failed_download.rs | `check`/`check_at` :16-58 (no-grab window :48-52, memory dropped :34-42) | `FailedCheck` |
| app/import/completed_download/check.rs | `check_with_lookup` :13-346 (F1b hold :37-42), `mark_waiting_for_completed_history` :409, `missing_completed_history_is_retryable` :431-456 | `CompletedCheck` |
| app/integration/tracked_downloads.rs | `fail_stalled_torrents_for_client` :1241-1312, `torrent_stall_timeout` :505; app/settings/keys.rs :39 | `StallTimeout` (no fairness), Quiet's stall clause (`stallFp`) |
| app/integration/tracked_downloads.rs, tracked_commands.rs | `update_trackable` :1387, `should_preserve_tracked_download` :1365-1384, `record_missing_client_download` :1578 | `MarkMissing` (and which states it leaves alone) |
| app/integration/workflow/tracked_commands.rs | `prepare_tracked_download_background_work_dispatch` :3229-3249, `try_dispatch_next_...` :3565, in-flight insert :3713, AllTrackable :1351-1364, `trackable_ids_excluding_client_types` :3274-3290 | `Dispatch` |
| app/import/completed_download/execute.rs | `mark_importing` :13-20 | `Dispatch` |
| app/integration/tracked_downloads.rs | `import_retry_deferred` :336-344, `schedule_import_execution_retry` :349-371, `import_execution_retry_delay` :208-215 | `Clock`, `Retry`, `defer`/`att`, `Cap` |
| app/import/failed_download.rs | `no_grab_recheck_deferred` :257-265 (same delay ladder) | `NgClock`, `ngDefer`/`ngAtt`, `NgAtCap` |
| app/import/completed_download/execute.rs, app/integration/workflow/download_clients.rs | `import_inner` :87-277 (transient backoffs :124-166), `resolve_completed_download_for_import` :368-428 -> `resolve_manual_import_source` :241-309, `recorded_import_successes` :498, `import_pass_progress` :509 | `WorkerImport` (backoff and lookup-miss branches) |
| app/import/completed_download/result_state.rs | `apply_import_pass_result` :431-746 (new-unit reset :465-472, Rejected+burned :517-609, UnwantedExecutables :611-640, retryable :698-725), `schedule_partial_import_retry` :226-233 | `WorkerImport` branches, `WorkerRejectFinish` |
| app/import/completed_download/verification.rs | `VerificationOutcome::is_success` :172-194 (Proven or Fallback); `imports_largest_video_only` :770 (60c7b15fb) | `Verified`, `fb`, `acc`, `nv` |
| app/import/checks.rs | `check_not_already_imported` :228-262 | `WorkerImport` nothing-new branch |
| app/import/upgrade.rs, wanted.rs :699-731, series_movie.rs :2253-2290, :3107-3142 | `incumbent_holds_identical_source` :145-181 (058bf2c86) | `WorkerImport` nothing-new branch (`RepeatUpgradeCanHappen`), fault branch (F2r) |
| app/import/post_download_gate.rs, series_movie.rs :2040-2070 | `blocklist_release_for_title` :2130-2173, reopen via `reset_scopes_for_retry` :2456-2477 -> :2525 | `WorkerImport` gate-reject branch, `WorkerRejectFinish` |
| app/import/failed_download.rs, app/acquisition/workflow/client_snapshot.rs | `process_failed` :64-206 (no grab :71-91, grab read error :92-104, RecordingFailed :169-174); `handle_download_failure_for_download` :1196-1562 (submission read error :1202-1215, early return :1216-1228, guard lock :1270-1281, is_blocked :1283-1322, F5 still-grabbed check :1324-1337 -> :1564-1625, blocklist :1470-1492 -> :260-382, reopen :1521-1541, `update_tracked_state` :1552-1562) | `WorkerFailStart`, `WorkerFailFinish` |
| app/acquisition/workflow/client_snapshot.rs, task_runner.rs | `check_grabbed_for_failures` :873-1064, called at task_runner.rs:385 | `AcqSweepStart`, `AcqSweepFinish` |
| app/integration/workflow/tracked_commands.rs | worker panic arm :3925-3937 | `WorkerImport` ImportBlocked branch, `WorkerFailStart` panic branch |
| crates/scryer-infrastructure-workflow/src/workflow/stores/download_submission_store.rs | `update_tracked_state` :2554-2600, identity upsert + `enqueue_cleanup_tx` :1467-1567 | `WorkerFailFinish`, `AcqSweepFinish`, `Persist` |
| crates/scryer-infrastructure-workflow/src/workflow/stores/download_cleanup.rs | `enqueue_cleanup_tx` :113-149 | `Persist`, `CleanupRun` park |
| app/integration/workflow/tracked_commands.rs, tracked_downloads.rs | `handle_tracked_download_background_work_result` :3880-3975, `merge_background_work_state_from` :291-313 (no-grab memory :312), `persist_terminal_state_by_download_id` :1700-1758, `persist_tracked_download_state_marker` :3075-3167 | `Merge`, `Persist` |
| app/import/workflow/completed.rs | `run_claimed_download_cleanup` :910-1240 (settled recheck :930-943, state from the row :973), `terminal_failure_origin_for_tracked` :759-806 | `CleanupRun` |
| app/import/workflow/results.rs | `reconcile_terminal_download_cleanup` :556+ (D96 :625-631, seeding gate :634-724, delete :1031-1039) | `CleanupRun` (`d96Holds`, `released`) |
| app/import/seeding_gate.rs | `evaluate_seeding_obligation` :474-569 (goals decide alone :536-548; can_remove without goals :551-569) | `released`, `goals` |
| app/integration/workflow/tracked_commands.rs | `reconcile_terminal_tracked_downloads` :4332-4439 (restore :4391), `apply_terminal_cleanup_outcome` :4093-4179 (every Failed row held as Failed :4101-4120, P51 F6), `park_tracked_download_in_imported_seeding` :4284-4315, `promote_imported_seeding_to_imported` :4317-4331 | `CleanupRun` (park branch) |
| app/integration/workflow/tracked_commands.rs | `TrackedDownloadRuntimeState::new` :131-142, :2035 | `Crash` |

Variable glossary: `st` = `TrackedDownload.state` ("None" = no cache row);
`att`/`defer` = `import_execution_retry` attempts / window open; `ngAtt`/`ngDefer`
= `failed_without_grab_recheck` attempts / window open (runtime-only, P51 F1);
`wait` = `waiting_for_completed_history`; `wk` = `tracked_work_in_flight`
(plus the worker's position: `import_rej` = gate rejected and blocklist step
done, `failed_bl` = failure blocklist step done); `res` = the worker clone
when it finished (`res.ng` = what it did to the no-grab memory); `pend` =
merged, persist not yet run; `sw` = the acquisition sweep is between its
blocklist and reopen; `dur` = `download_identity_states` tracked state;
`legacy` = `download_submissions.tracked_state`; `cleanup` = the
`download_cleanup` row; `lib` = units whose library file is committed; `bl` =
blocklisted; `reopened` = scope reopened (= no longer Grabbed on this
release); `cl`, `canRemove`, `seedMet`, `hist`, `grab`, `nv`, `goals`, `fb` =
qBittorrent state, `seeding.can_remove`, seed goal met, history listing, grab
row exists, payload can never verify, seed goals persisted at grab,
verification may accept the payload as Fallback; `fault` = the one allowed
fault has not happened yet. `armed`, `ngWaited`, `stallFp`, `selfUp`, `badRemoval`,
`rejected`, `acc` (verification accepted a pass) are bookkeeping for the
properties only.

Environment preconditions (constants: what the world may do):
`MayLackGrabRow`, `MayNeverVerify`, `RepeatUpgradeCanHappen`,
`HistoryCanRollOut`, `ClientCanDropJob`, `DbCallsCanFail` (one fault: a DB
call in failure handling, the gate's blocklist write, Persist, a failure
worker panic, or the identical-incumbent file read), `ClientLimitBeforeGoal`
(qBittorrent's own share limit says removable while the profile goal is
unmet). Since P49/P51 the code handles each of them except the faults listed
under F2r and F7r; the variant configs that switch one on are regression
guards.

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

## Fixed (P49 picks and P51, model synced at 2faafd72c)

Each was a known finding at 52427b594; the model now describes the fix, and
the config that showed it passes.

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
  `series_movie.rs:2253-2290, :3107-3142`) and 4e707a0b0 (backoff reset only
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
  returns (`execute.rs:124-166`, `tracked_commands.rs:3770-3786`) take the
  backoff too. MC_vhistory passes; with the fix reverted in a scratch model
  copy it fails Settles again (Dispatch, WorkerImport, Merge every tick).
- **F5**, fixed by c39fe71d7. An already-blocklisted pass whose scope is
  still Grabbed on this release finishes the reopen instead of returning
  AlreadyHandled (`client_snapshot.rs:1324-1337`, `:1564-1625`); the sweep
  takes the same path. "This release" is the grab record's `download_id`
  when it has one (name only as fallback), so a scope re-grabbed on the same
  name from another indexer is not reopened by the old job's pass (P51
  review; the model has one download, so this does not change it). MC_research fails only through F5r.
- **F6**, fixed by 8a09e7ef8. Every Failed row held for seeding stays Failed
  (`tracked_commands.rs:4101-4120`), so D96 keeps gating it. MC_DownloadLifecycle
  passes; with the fix reverted in a scratch model copy it fails
  NoEarlyRemoval again (stall, failure handling, park, goal met, removal).
- **F7 (failure-handling part)**, fixed by 600364772. A blocklist write error
  (`client_snapshot.rs:289-327, :1470-1492`) or a submission read error
  (:1202-1215) returns RecordingFailed: nothing written (the blocklist write
  now runs before the Failed attempt and the DownloadFailed event, so a
  retried pass records each once; P51 review), the row stays
  FailedPending, the sweep leaves the scope Grabbed, and the next pass
  retries. The gate and panic parts remain (F7r).

## Known findings at the sync commit

All three are fault- or crash-conditional; with their precondition off the
configs pass.

- **F2r (fault-conditional; read, not run).** `incumbent_holds_identical_source`
  treats a file it cannot read as "no match" (`upgrade.rs:155-181`). If the
  sampled read of the library file errs on a repeat pass whose other
  destination admission took as an upgrade (the 058bf2c86 precondition), the
  library copy is recycled and written again: NoSelfUpgrade fails
  (MC_upgrade: partial import, Retry, the repeat pass with the fault). No
  loop: the rewrite adds no new source-and-unit pair, so the backoff keeps
  growing (69326fdf3). Harm: one needless recycle and rewrite per read error.
- **F5r (crash window; plausible).** F5's fix needs a later failure pass to
  run. (a) The Failed worker or the sweep writes the blocklist, the user or a
  seed limit removes the job, and the process restarts before the reopen: no
  tracker row is rebuilt for a job the client no longer lists, the sweep
  needs a listed failed job, and `drop_submissions_never_listed_by_client`
  covers only jobs never listed (`tracked_commands.rs:1800-1845`), so the
  scope stays Grabbed on a blocklisted release. (b) A stall-timeout failure
  is cut by the restart while the torrent stays stalled: no later pass runs
  until the stall timeout fires again, which its outage guard can hold off
  (no fairness); if the torrent instead resumes and imports, the missing
  reopen is harmless. Harm in (a): the title is never re-searched.
- **F7r (fault-conditional).** Two paths still end Failed without a
  blocklist entry: the post-download gate's blocklist write error is only
  logged and the scope is reopened anyway (`post_download_gate.rs:2154-2172`;
  P51 F7 left the gate as it was), and a panicked failure worker ends Failed
  without a confirmed write (`tracked_commands.rs:3930-3937`). The download is
  cleaned up and the same release can be grabbed again (MC_settles: panic;
  MC_vdberror: gate write).

Also seen (no property broken): failure handling enqueues durable cleanup
(`update_tracked_state`) before its worker result is merged, and the
acquisition sweep needs no tracker row at all, so cleanup can act on a
client-failed torrent before the tracker shows Failed; D96 still holds there.
While a DB error lasts, RecordingFailed re-runs the failure pass every 10 s
with no backoff (the shape F4 closed for imports); the model bounds faults
to one, so this is not checked.

## Proven breaks

Each Rust break compiled (`cargo check -p scryer-application`, together) and
was reverted at 52427b594; each model mirror alone gave exit 2 on its config,
re-run against the model synced at c39fe71d7. Code lines below are at
2faafd72c.

| property | scratch break in the code | mirror in the model | config | result |
|---|---|---|---|---|
| NoEarlyRemoval | delete the D96 `if` block, `results.rs:625-631` | in `CleanupRun`, `d96Holds == FALSE` | MC_removal_fenced | fail: goal met while downloading, client fails, sweep handles it, cleanup removes the torrent with `can_remove` = none |
| NoEarlyRemoval | an unverified Imported decision settles: `if verified \|\| result.decision == ImportDecision::Imported {` at `result_state.rs:501` | in the new-units branch of `WorkerImport`, `IF Verified(d, lib[d] \cup s) THEN` becomes `IF TRUE THEN` (`acc` still comes from `Verified`) | MC_removal_fenced | fail: partial import, Imported persisted, goal met, torrent removed |
| NoSelfUpgrade | `check_not_already_imported` never rejects: `if false && existing_size == ...` (`checks.rs:248`) | the nothing-new branch's outcome `ELSE R("ImportBlocked", ...), FALSE)` becomes `ELSE Retry(d, 0), TRUE)` | MC_upgrade_fenced | fail: partial import, retry rewrites u1 at the same destination |
| Settles | retryable result without backoff: replace `let attempts = td.schedule_import_execution_retry(...)` at `result_state.rs:713` with `td.state = TrackedDownloadState::ImportPending; let attempts = 0u32;` | the backoff branch `Retry(d, att[d])` becomes `R("ImportPending", att[d], FALSE, burned[d])` | MC_settles_fenced | fail: loop Dispatch, WorkerImport, Merge with no window |
| ReSearched | `if false && matches!(outcome, Reopened)` at `client_snapshot.rs:1521` | `UNCHANGED reopened` in both `WorkerFailFinish` and `AcqSweepFinish` (same function; the post-gate reopen is other code and stays) | MC_research_fenced | fail: sweep blocklists, `can_remove` true, cleanup removes the torrent, never reopened |
| Settles | (model only, not compiled) the failure check ignores the no-grab window: drop the `no_grab_recheck_deferred` return, `failed_download.rs:48-52` | in `FailedCheck`, `cl[d] = "failed" /\ ~ngDefer[d]` becomes `cl[d] = "failed"` | MC_v3d1424feb | fail: FailedCheck, Dispatch, WorkerFailStart, Merge several times per window |
| Settles | (model only, not compiled) the completed check ignores it: drop `check.rs:37-42` | in `CompletedCheck`, drop the `ngDefer` branch and both `~ngDefer[d]` guards | MC_v3d1424feb | fail |
| NoEarlyRemoval | (model only) revert P51 F6: park a non-burned Failed row again | the park branch takes `cleanup[d] = "failed" /\ ~burnedRow` again | MC_DownloadLifecycle | fail: stall, failure handling, park, goal met, removal |
| Settles | (model only) revert P51 F4: a lookup miss returns a bare ImportPending | lookup-miss branch `R("ImportPending", att[d], FALSE, burned[d])`, the pass needs `hist = "visible"` | MC_vhistory | fail: Dispatch, WorkerImport, Merge every tick |

Always revert both the code and the model afterwards and confirm
`git diff --stat -- crates/` is empty and `run.sh` is back to the expected table.

## Bounds and what is not covered

Bounds: one download; `Units = {u1, u2}` (one unit in MC_v60c7b15fb);
`Cap = 4` (the 15 min step); `MaxCrashes` 2 for the safety configs, 1 for
liveness, 0 in MC_research_fenced; at most one fault. The one-fault bound
serves the liveness configs; MC_DownloadLifecycle, MC_removal_fenced and
MC_upgrade_fenced also pass with unbounded faults (checked at the sync commit
with a non-consuming `Fault`). `goals` and `fb` are
chosen per behaviour. The largest config has about 1.5M distinct states; two
downloads would square that, so interactions between downloads (the
failed-worker cap of 4, in-flight ids keyed by string, one download's
persist blocking another's poll) are not checked.

**Operator actions are not modelled.** MarkFailed, Ignore, MarkImported,
RetryImport, Forget and manual import all exist in the code
(`tracked_commands.rs:2524-3192`, `app/import/workflow/manual.rs`).
ManualBlocklist and Ignore remove without D96 or the seeding gate
(`results.rs:576-589`), and queue delete and title deletion remove entries
too; NoEarlyRemoval says nothing about them.

Abstracted: time (a backoff window is a flag closed by `Clock`/`NgClock`; the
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
clients, the 5 min cleanup lease and its expiry, removal liveness (when a
held torrent is finally removed), the two non-transactional writes inside
`persist_tracked_download_state_marker`, and the pipeline internals behind
`execute.rs:192-201` (one pass = one step that commits some units). The
completed check's adoption of a settled durable state (`check.rs:93-108`) is
never taken in the model, because a restart already rebuilds the row from
that state.

## Sync commit

Sync commit: 2faafd72c

The model was last confirmed to describe the code at this commit (lane/c,
own/main 6359441d6 plus the P51 fixes). Move it forward only after re-reading
the changed covered code and getting the expected table from `run.sh`.
