--------------------------- MODULE DownloadLifecycle ---------------------------
(***************************************************************************)
(* The tracked-download lifecycle of a qBittorrent grab (ledger D99, P50): *)
(* the client, the queue poller, the import worker, failure handling, the  *)
(* durable cleanup with the seeding gate and D96, and a process restart.   *)
(*                                                                         *)
(* Paths: app/ = crates/scryer-application/src/,                           *)
(*        wf/  = crates/scryer-infrastructure-workflow/src/workflow/.      *)
(* Every action cites the code it stands for. One action = one step the    *)
(* code takes without another actor running in between (see ATOMICITY).    *)
(*                                                                         *)
(* ATOMICITY. The tracker cache is owned by the single poller task         *)
(* (app/integration/workflow/tracked_commands.rs:2053-2274, one select arm *)
(* at a time), so poller actions never interleave with each other on the   *)
(* live row. A worker runs on a clone (tracked_commands.rs:3745-3800) and  *)
(* only the merge makes its result visible (:3871-3966). Workers, the      *)
(* client, the clock and a crash interleave with everything. Merge,        *)
(* Persist and Finalize run in one poller arm with awaits in between, so   *)
(* `pend` blocks other poller actions until Persist ran, while a crash can *)
(* still land in between.                                                  *)
(*                                                                         *)
(* ABSTRACTIONS. Time is the `defer` flag (a backoff window is open) plus  *)
(* the Clock action that closes it; the delay ladder 30s/2m/5m/15m         *)
(* (app/integration/tracked_downloads.rs:201-208) is the counter `att`,    *)
(* saturated at Cap (= the 15 min step). Every modelled download is a      *)
(* Scryer grab (client_item.is_scryer_origin = TRUE) on a torrent client.  *)
(* The seeding gate (app/import/seeding_gate.rs:437-609) is reduced to  *)
(* "goal met or client says removable".                                    *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Downloads,      \* model values
    Units,          \* the episodes/films one payload holds
    Cap,            \* attempts value whose delay is the 15 min cap
    MaxCrashes,     \* bound on process restarts (each one resets the backoff)
    \* Environment preconditions. The code has no guard against any of them;
    \* each one is how an upstream loop starts (see the verify skill).
    MayLackGrabRow,         \* downloads that may carry the origin marker with no
                            \* download_submissions row (3d1424feb)
    MayNeverVerify,         \* downloads whose verification may never pass, e.g. a
                            \* film linked to a series special with extras (60c7b15fb)
    RepeatUpgradeCanHappen, \* a repeat pass resolves another destination and the tie
                            \* is admitted as an upgrade (058bf2c86)
    HistoryCanRollOut,      \* the completed entry leaves the recent-history lookup
    ClientCanDropJob        \* the user or a seed limit removes the job in qBittorrent

ASSUME Cap \in Nat /\ Cap >= 1 /\ MaxCrashes \in Nat
ASSUME MayLackGrabRow \subseteq Downloads /\ MayNeverVerify \subseteq Downloads

States == {"None", "Downloading", "Missing", "ImportPending", "Importing",
           "Imported", "ImportedSeeding", "ImportBlocked", "FailedPending", "Failed"}
NoRes == [st |-> "none", att |-> 0, defer |-> FALSE, armed |-> FALSE, burned |-> FALSE]
ResType == [st: States \cup {"none"}, att: 0..Cap, defer: BOOLEAN, armed: BOOLEAN, burned: BOOLEAN]

VARIABLES
    \* --- environment: qBittorrent and its history listing ---
    cl,         \* job state in the client; "gone" = not listed any more
    canRemove,  \* the client's removal verdict seeding.can_remove: none/false/true
    seedMet,    \* the persisted seed goal is met
    hist,       \* completed entry in the recent-history lookup: pending/visible/rolled
    grab,       \* a download_submissions grab row exists (failed_download.rs:180-187)
    nv,         \* this payload can never verify (fixed per behaviour)
    \* --- persisted (DB / library), survives Crash ---
    lib,        \* units whose library file is committed (import records + artifacts)
    dur,        \* download_identity_states tracked_state (+ reason import_gate_rejected = "failed_gate")
    legacy,     \* download_submissions.tracked_state written by failure handling
    cleanup,    \* download_cleanup intent: none / its tracked_state while pending / done
    bl,         \* release blocklisted
    reopened,   \* wanted scope reopened for a re-search
    \* --- memory, lost on Crash ---
    st,         \* TrackedDownload.state in the poller cache; "None" = no row
    att,        \* import_execution_retry.attempts (0 = None)
    defer,      \* import_execution_retry.next_retry_at > now
    wait,       \* waiting_for_completed_history
    burned,     \* burned_by_import_gate
    wk,         \* tracked_work_in_flight: none / import / failed / failed_bl (failed, blocklist written)
    res,        \* the worker clone's fields when it finished, NoRes while running
    pend,       \* merged result awaiting its persist in the same poller arm: none/terminal/blocked
    \* --- auxiliary, for the properties only (never read by a code action) ---
    armed,      \* a backoff window was scheduled and no dispatch consumed it yet
    selfUp,     \* a pass rewrote a unit the library already held, as its own upgrade
    badRemoval, \* Scryer removed the client entry when the removal was not allowed
    rejected,   \* the import gate rejected the payload (UnwantedExecutables)
    crashes

env  == <<cl, canRemove, seedMet, hist, grab, nv>>
dbv  == <<lib, dur, legacy, cleanup, bl, reopened>>
mem  == <<st, att, defer, wait, burned, wk, res, pend>>
aux  == <<armed, selfUp, badRemoval, rejected, crashes>>
vars == <<env, dbv, mem, aux>>

TypeOK ==
    /\ cl \in [Downloads -> {"downloading", "stalled", "completed", "failed", "gone"}]
    /\ canRemove \in [Downloads -> {"none", "false", "true"}]
    /\ seedMet \in [Downloads -> BOOLEAN]
    /\ hist \in [Downloads -> {"pending", "visible", "rolled"}]
    /\ grab \in [Downloads -> BOOLEAN]
    /\ nv \in [Downloads -> BOOLEAN]
    /\ lib \in [Downloads -> SUBSET Units]
    /\ dur \in [Downloads -> {"none", "imported", "imported_seeding", "failed", "failed_gate", "import_blocked"}]
    /\ legacy \in [Downloads -> {"none", "failed"}]
    /\ cleanup \in [Downloads -> {"none", "imported", "imported_seeding", "failed", "done"}]
    /\ bl \in [Downloads -> BOOLEAN]
    /\ reopened \in [Downloads -> BOOLEAN]
    /\ st \in [Downloads -> States]
    /\ att \in [Downloads -> 0..Cap]
    /\ defer \in [Downloads -> BOOLEAN]
    /\ wait \in [Downloads -> BOOLEAN]
    /\ burned \in [Downloads -> BOOLEAN]
    /\ wk \in [Downloads -> {"none", "import", "failed", "failed_bl"}]
    /\ res \in [Downloads -> ResType]
    /\ pend \in [Downloads -> {"none", "terminal", "blocked"}]
    /\ armed \in [Downloads -> BOOLEAN]
    /\ selfUp \in [Downloads -> BOOLEAN]
    /\ badRemoval \in [Downloads -> BOOLEAN]
    /\ rejected \in [Downloads -> BOOLEAN]
    /\ crashes \in 0..MaxCrashes

Init ==
    /\ cl = [d \in Downloads |-> "downloading"]
    /\ canRemove = [d \in Downloads |-> "none"]
    /\ seedMet = [d \in Downloads |-> FALSE]
    /\ hist = [d \in Downloads |-> "pending"]
    /\ grab \in [Downloads -> BOOLEAN] /\ \A d \in Downloads \ MayLackGrabRow : grab[d]
    /\ nv \in [Downloads -> BOOLEAN] /\ \A d \in Downloads \ MayNeverVerify : ~nv[d]
    /\ lib = [d \in Downloads |-> {}]
    /\ dur = [d \in Downloads |-> "none"]
    /\ legacy = [d \in Downloads |-> "none"]
    /\ cleanup = [d \in Downloads |-> "none"]
    /\ bl = [d \in Downloads |-> FALSE]
    /\ reopened = [d \in Downloads |-> FALSE]
    /\ st = [d \in Downloads |-> "None"]
    /\ att = [d \in Downloads |-> 0]
    /\ defer = [d \in Downloads |-> FALSE]
    /\ wait = [d \in Downloads |-> FALSE]
    /\ burned = [d \in Downloads |-> FALSE]
    /\ wk = [d \in Downloads |-> "none"]
    /\ res = [d \in Downloads |-> NoRes]
    /\ pend = [d \in Downloads |-> "none"]
    /\ armed = [d \in Downloads |-> FALSE]
    /\ selfUp = [d \in Downloads |-> FALSE]
    /\ badRemoval = [d \in Downloads |-> FALSE]
    /\ rejected = [d \in Downloads |-> FALSE]
    /\ crashes = 0

Min(a, b) == IF a < b THEN a ELSE b

\* No merged result is waiting for its persist: the poller is free to start
\* another select arm (tracked_commands.rs:2053-2274).
PollerFree == \A x \in Downloads : pend[x] = "none"

-----------------------------------------------------------------------------
(* Environment: qBittorrent. No fairness on any of these.                  *)

ClientStalls(d) ==
    /\ cl[d] = "downloading" /\ cl' = [cl EXCEPT ![d] = "stalled"]
    /\ UNCHANGED <<canRemove, seedMet, hist, grab, nv, dbv, mem, aux>>

ClientResumes(d) ==
    /\ cl[d] = "stalled" /\ cl' = [cl EXCEPT ![d] = "downloading"]
    /\ UNCHANGED <<canRemove, seedMet, hist, grab, nv, dbv, mem, aux>>

ClientCompletes(d) ==
    /\ cl[d] \in {"downloading", "stalled"} /\ cl' = [cl EXCEPT ![d] = "completed"]
    /\ UNCHANGED <<canRemove, seedMet, hist, grab, nv, dbv, mem, aux>>

ClientFails(d) ==
    /\ cl[d] \in {"downloading", "stalled"} /\ cl' = [cl EXCEPT ![d] = "failed"]
    /\ UNCHANGED <<canRemove, seedMet, hist, grab, nv, dbv, mem, aux>>

\* The completed entry shows up in the client's completed listing
\* (app/import/completed_download/lookup.rs:217-270). Fair: see Fairness.
HistoryAppears(d) ==
    /\ cl[d] = "completed" /\ hist[d] = "pending"
    /\ hist' = [hist EXCEPT ![d] = "visible"]
    /\ UNCHANGED <<cl, canRemove, seedMet, grab, nv, dbv, mem, aux>>

\* The lookup is Recent, truncated per client (lookup.rs:257, DOWNLOAD_QUEUE_RECENT_COMPLETED_LIMIT).
HistoryRollsOut(d) ==
    /\ HistoryCanRollOut /\ hist[d] = "visible"
    /\ hist' = [hist EXCEPT ![d] = "rolled"]
    /\ UNCHANGED <<cl, canRemove, seedMet, grab, nv, dbv, mem, aux>>

ClientDropsJob(d) ==
    /\ ClientCanDropJob /\ cl[d] \in {"completed", "failed"}
    /\ cl' = [cl EXCEPT ![d] = "gone"] /\ hist' = [hist EXCEPT ![d] = "rolled"]
    /\ UNCHANGED <<canRemove, seedMet, grab, nv, dbv, mem, aux>>

\* seeding.can_remove after the trust floor (crates/scryer-plugins/src/seeding_trust.rs:83-97).
CanRemoveChanges(d) ==
    /\ cl[d] /= "gone"
    /\ \E v \in {"none", "false", "true"} \ {canRemove[d]} : canRemove' = [canRemove EXCEPT ![d] = v]
    /\ UNCHANGED <<cl, seedMet, hist, grab, nv, dbv, mem, aux>>

SeedGoalMet(d) ==
    /\ cl[d] /= "gone" /\ ~seedMet[d]
    /\ seedMet' = [seedMet EXCEPT ![d] = TRUE]
    /\ UNCHANGED <<cl, canRemove, hist, grab, nv, dbv, mem, aux>>

\* A fresh grab writes its row after the client accepted the job.
GrabRowAppears(d) ==
    /\ ~grab[d] /\ grab' = [grab EXCEPT ![d] = TRUE]
    /\ UNCHANGED <<cl, canRemove, seedMet, hist, nv, dbv, mem, aux>>

-----------------------------------------------------------------------------
(* Poller: phase 1 of process_tracked_download_snapshot, one row each.     *)

\* First sighting of a listed job with no cache row: build_new_tracked_download
\* (app/integration/tracked_downloads.rs:929-970) -> reconstruct_state (:1901-2053).
\* Adopted from download_identity_states: settled, FailedPending, ImportBlocked
\* (:1913-1940); else the legacy submission state if settled or ImportBlocked
\* (:2027-2050); else Downloading. Flags from the durable reason (:1942-1979).
TrackNew(d) ==
    /\ PollerFree /\ st[d] = "None" /\ cl[d] /= "gone"
    /\ st' = [st EXCEPT ![d] =
                CASE dur[d] = "imported"         -> "Imported"
                  [] dur[d] = "imported_seeding" -> "ImportedSeeding"
                  [] dur[d] \in {"failed", "failed_gate"} -> "Failed"
                  [] dur[d] = "import_blocked"   -> "ImportBlocked"
                  [] legacy[d] = "failed"        -> "Failed"
                  [] OTHER                       -> "Downloading"]
    /\ burned' = [burned EXCEPT ![d] = (dur[d] = "failed_gate")]
    /\ UNCHANGED <<env, dbv, att, defer, wait, wk, res, pend, aux>>

\* failed_download_handler::check (app/import/failed_download.rs:16-42), run at
\* tracked_commands.rs:1227 before the completed check. It reads only the
\* origin marker, never the grab row.
FailedCheck(d) ==
    /\ PollerFree
    /\ st[d] \in {"Downloading", "ImportPending", "ImportBlocked"}
    /\ cl[d] = "failed"
    /\ st' = [st EXCEPT ![d] = "FailedPending"]
    /\ UNCHANGED <<env, dbv, att, defer, wait, burned, wk, res, pend, aux>>

\* check_with_lookup (app/import/completed_download/check.rs:13-340), run at
\* tracked_commands.rs:1229. A post-import ImportBlocked never re-opens
\* (:41-62; after a restart the AfterImport marker keeps it shut), so the
\* guard leaves ImportBlocked out. Settled durable state is adopted (:87-102);
\* no history entry in the Recent lookup -> waiting (:104-113, :403-422);
\* otherwise ImportPending (:336-339). Memory is poller-owned, so the DB reads
\* in between cannot see a different live row.
CompletedCheck(d) ==
    /\ PollerFree /\ cl[d] = "completed"
    /\ \/ st[d] = "Downloading"
       \/ st[d] = "ImportPending" /\ wait[d] /\ hist[d] = "visible"
    /\ \/ /\ dur[d] \in {"imported", "imported_seeding", "failed", "failed_gate"}
          /\ st' = [st EXCEPT ![d] = CASE dur[d] = "imported" -> "Imported"
                                       [] dur[d] = "imported_seeding" -> "ImportedSeeding"
                                       [] OTHER -> "Failed"]
          /\ wait' = [wait EXCEPT ![d] = FALSE]
       \/ /\ dur[d] \notin {"imported", "imported_seeding", "failed", "failed_gate"}
          /\ st' = [st EXCEPT ![d] = "ImportPending"]
          /\ wait' = [wait EXCEPT ![d] = (hist[d] /= "visible")]
    /\ UNCHANGED <<env, dbv, att, defer, burned, wk, res, pend, aux>>

\* fail_stalled_torrents_for_client (tracked_downloads.rs:1231-1302, fork P3),
\* called at tracked_commands.rs:1271.
StallTimeout(d) ==
    /\ PollerFree /\ st[d] = "Downloading" /\ cl[d] = "stalled"
    /\ st' = [st EXCEPT ![d] = "FailedPending"]
    /\ burned' = [burned EXCEPT ![d] = FALSE]
    /\ UNCHANGED <<env, dbv, att, defer, wait, wk, res, pend, aux>>

\* update_trackable + record_missing_client_download (tracked_downloads.rs:1377,
\* tracked_commands.rs:1578-1788). ImportPending, Importing, ImportBlocked and
\* FailedPending of a Scryer grab are preserved, never pruned
\* (should_preserve_tracked_download, tracked_downloads.rs:1355-1374).
MarkMissing(d) ==
    /\ PollerFree /\ st[d] = "Downloading" /\ cl[d] = "gone"
    /\ st' = [st EXCEPT ![d] = "Missing"]
    /\ UNCHANGED <<env, dbv, att, defer, wait, burned, wk, res, pend, aux>>

\* Phase 2 dispatch, one synchronous step per row:
\* prepare_tracked_download_background_work_dispatch (tracked_commands.rs:3229-3249),
\* in-flight check (:3526-3530), mark_importing (app/import/completed_download/execute.rs:12-19),
\* tracked_work_in_flight.insert (:3713), spawn (:3745). AllTrackable dispatch
\* does not require a history match (tracked_commands.rs:1351-1364, :3274-3290).
Dispatch(d) ==
    /\ PollerFree /\ wk[d] = "none"
    /\ \/ /\ st[d] = "ImportPending" /\ ~wait[d] /\ ~defer[d]
          /\ st' = [st EXCEPT ![d] = "Importing"]
          /\ wk' = [wk EXCEPT ![d] = "import"]
          /\ armed' = [armed EXCEPT ![d] = FALSE]
       \/ /\ st[d] = "FailedPending"
          /\ wk' = [wk EXCEPT ![d] = "failed"]
          /\ UNCHANGED <<st, armed>>
    /\ UNCHANGED <<env, dbv, att, defer, wait, burned, res, pend, selfUp, badRemoval, rejected, crashes>>

\* Wall clock passes next_retry_at (import_retry_deferred, tracked_downloads.rs:327-335).
Clock(d) ==
    /\ defer[d] /\ defer' = [defer EXCEPT ![d] = FALSE]
    /\ UNCHANGED <<env, dbv, st, att, wait, burned, wk, res, pend, aux>>

-----------------------------------------------------------------------------
(* Import worker: one pass on the clone, execute.rs:41-273. The pipeline   *)
(* commits library files and artifact rows in its own transactions while   *)
(* the poller runs on; the live row stays Importing until Merge.           *)

\* The clone's fields after the pass. `a` = attempts, `dfr` = a window is open.
R(s, a, dfr, b) == [st |-> s, att |-> a, defer |-> dfr, armed |-> dfr, burned |-> b]

\* schedule_import_execution_retry (tracked_downloads.rs:340-362): attempts+1
\* (saturating; the delay stops growing at Cap), ImportPending, window open.
Retry(d, a) == R("ImportPending", Min(a + 1, Cap), TRUE, burned[d])

Verified(d, l) == l = Units /\ ~nv[d]   \* app/import/completed_download/verification.rs:91

WorkerImport(d) ==
    /\ wk[d] = "import" /\ res[d].st = "none"
    /\ \/ \* Completed entry not in the drain's lookup: ImportPending with NO
          \* backoff (resolve_completed_download_for_import, execute.rs:364-382).
          /\ hist[d] /= "visible"
          /\ res' = [res EXCEPT ![d] = R("ImportPending", att[d], FALSE, burned[d])]
          /\ UNCHANGED <<lib, selfUp, rejected>>
       \/ /\ hist[d] = "visible"
          /\ \/ \* Imported new units. files_imported_this_pass > 0 clears the
                \* backoff (result_state.rs:434-435). Verified -> Imported
                \* (:465-472); else schedule_partial_import_retry (:476, :226-233).
                \E s \in (SUBSET (Units \ lib[d])) \ {{}} :
                   /\ lib' = [lib EXCEPT ![d] = lib[d] \cup s]
                   /\ res' = [res EXCEPT ![d] =
                         IF Verified(d, lib[d] \cup s) THEN R("Imported", 0, FALSE, burned[d])
                         ELSE Retry(d, 0)]
                   /\ UNCHANGED <<selfUp, rejected>>
             \/ \* 058bf2c86 shape: the pass rewrites a unit the library already
                \* holds (no identical-incumbent guard in this tree: app/import/workflow/wanted.rs:679,
                \* app/import/workflow/series_movie.rs:2265, :3081). The fresh 'imported' row counts as
                \* progress, because progress is counted in ROWS
                \* (execute.rs:175, :204, :217, :456-466), so the backoff is
                \* cleared (result_state.rs:434-435) -- the 69326fdf3 shape.
                /\ RepeatUpgradeCanHappen /\ lib[d] /= {}
                /\ selfUp' = [selfUp EXCEPT ![d] = TRUE]
                /\ res' = [res EXCEPT ![d] =
                      IF Verified(d, lib[d]) THEN R("Imported", 0, FALSE, burned[d])
                      ELSE Retry(d, 0)]
                /\ UNCHANGED <<lib, rejected>>
             \/ \* Skipped AlreadyImported (duplicate check, app/import/checks.rs:229-262):
                \* verified -> Imported; unverified falls through to ImportBlocked,
                \* not retryable (result_state.rs:691-709, results.rs:2983-3014).
                /\ lib[d] = Units
                /\ res' = [res EXCEPT ![d] =
                      IF Verified(d, lib[d]) THEN R("Imported", 0, FALSE, burned[d])
                      ELSE R("ImportBlocked", 0, FALSE, burned[d])]
                /\ UNCHANGED <<lib, selfUp, rejected>>
             \/ \* Retryable failure or pipeline Err: backoff
                \* (result_state.rs:662-689; execute.rs:258-270).
                /\ res' = [res EXCEPT ![d] = Retry(d, att[d])]
                /\ UNCHANGED <<lib, selfUp, rejected>>
             \/ \* Non-retryable Failed/Skipped: ImportBlocked (result_state.rs:691-709).
                /\ res' = [res EXCEPT ![d] = R("ImportBlocked", 0, FALSE, burned[d])]
                /\ UNCHANGED <<lib, selfUp, rejected>>
             \/ \* UnwantedExecutables of a Scryer grab: FailedPending, burned
                \* (result_state.rs:575-603).
                /\ lib[d] = {}
                /\ res' = [res EXCEPT ![d] = R("FailedPending", 0, FALSE, TRUE)]
                /\ rejected' = [rejected EXCEPT ![d] = TRUE]
                /\ UNCHANGED <<lib, selfUp>>
    /\ UNCHANGED <<env, legacy, dur, cleanup, bl, reopened, st, att, defer, wait, burned, wk, pend, armed, badRemoval, crashes>>

-----------------------------------------------------------------------------
(* Failure worker: process_failed (app/import/failed_download.rs:48-160)   *)
(* -> process_download_failure_with_cleanup_intent                        *)
(* (app/acquisition/workflow/client_snapshot.rs:1173-1530).                *)

\* Step 1. No grab row: not-grabbed warning, back to Downloading, nothing
\* persisted, no backoff (failed_download.rs:53-58). Already blocklisted:
\* AlreadyHandled returns before the reopen and before the legacy write
\* (client_snapshot.rs:1266-1308). Otherwise the blocklist write commits
\* (record_failed_release_outcome, :1440-1459).
WorkerFailStart(d) ==
    /\ wk[d] = "failed" /\ res[d].st = "none"
    /\ \/ /\ ~grab[d]
          /\ res' = [res EXCEPT ![d] = R("Downloading", att[d], defer[d], burned[d])]
          /\ UNCHANGED <<bl, wk>>
       \/ /\ grab[d] /\ bl[d]
          /\ res' = [res EXCEPT ![d] = R("Failed", att[d], defer[d], burned[d])]
          /\ UNCHANGED <<bl, wk>>
       \/ /\ grab[d] /\ ~bl[d]
          /\ bl' = [bl EXCEPT ![d] = TRUE]
          /\ wk' = [wk EXCEPT ![d] = "failed_bl"]
          /\ UNCHANGED res
    /\ UNCHANGED <<env, lib, dur, legacy, cleanup, reopened, st, att, defer, wait, burned, pend, aux>>

\* Step 2, a later await: reopen the wanted scope (:1488-1504), then
\* update_tracked_state 'failed' (:1515-1527), whose transaction enqueues the
\* durable cleanup (wf/stores/download_submission_store.rs:2554-2600).
\* All of this commits BEFORE the result reaches the poller.
WorkerFailFinish(d) ==
    /\ wk[d] = "failed_bl"
    /\ reopened' = [reopened EXCEPT ![d] = TRUE]
    /\ legacy' = [legacy EXCEPT ![d] = "failed"]
    /\ cleanup' = [cleanup EXCEPT ![d] = "failed"]
    /\ res' = [res EXCEPT ![d] = R("Failed", att[d], defer[d], burned[d])]
    /\ wk' = [wk EXCEPT ![d] = "failed"]
    /\ UNCHANGED <<env, lib, dur, bl, st, att, defer, wait, burned, pend, aux>>

-----------------------------------------------------------------------------
(* Poller: worker result arm, handle_tracked_download_background_work_result *)
(* (tracked_commands.rs:3871-3966).                                         *)

\* in_flight.remove (:3895) and merge_background_work_state_from
\* (tracked_downloads.rs:284-305). A row stopped meanwhile drops the result
\* (:3896-3903). Terminal -> persist next (:3937-3949); ImportBlocked from an
\* import -> AfterImport marker next (:3950-3962).
Merge(d) ==
    /\ PollerFree /\ wk[d] \in {"import", "failed"} /\ res[d].st /= "none"
    /\ wk' = [wk EXCEPT ![d] = "none"]
    /\ res' = [res EXCEPT ![d] = NoRes]
    /\ IF st[d] = "None"
       THEN UNCHANGED <<st, att, defer, burned, wait, armed, pend>>
       ELSE /\ st' = [st EXCEPT ![d] = res[d].st]
            /\ att' = [att EXCEPT ![d] = res[d].att]
            /\ defer' = [defer EXCEPT ![d] = res[d].defer]
            /\ armed' = [armed EXCEPT ![d] = res[d].armed]
            /\ burned' = [burned EXCEPT ![d] = res[d].burned]
            /\ wait' = [wait EXCEPT ![d] = IF wk[d] = "import" THEN FALSE ELSE wait[d]]
            /\ pend' = [pend EXCEPT ![d] =
                  IF res[d].st \in {"Imported", "Failed"} THEN "terminal"
                  ELSE IF res[d].st = "ImportBlocked" /\ wk[d] = "import" THEN "blocked"
                  ELSE "none"]
    /\ UNCHANGED <<env, dbv, selfUp, badRemoval, rejected, crashes>>

\* persist_terminal_state_by_download_id (tracked_downloads.rs:1690-1748 ->
\* persist_tracked_download_state_marker :3065): the identity row and the
\* cleanup intent in ONE transaction (download_submission_store.rs:1467-1567,
\* enqueue at :1565). The burned flag becomes reason import_gate_rejected.
Persist(d) ==
    /\ pend[d] /= "none"
    /\ IF pend[d] = "terminal"
       THEN /\ dur' = [dur EXCEPT ![d] =
                  IF st[d] = "Imported" THEN "imported"
                  ELSE IF burned[d] THEN "failed_gate" ELSE "failed"]
            /\ cleanup' = [cleanup EXCEPT ![d] = IF st[d] = "Imported" THEN "imported" ELSE "failed"]
       ELSE /\ dur' = [dur EXCEPT ![d] = "import_blocked"]
            /\ UNCHANGED cleanup
    /\ pend' = [pend EXCEPT ![d] = "none"]
    /\ UNCHANGED <<env, lib, legacy, bl, reopened, st, att, defer, wait, burned, wk, res, aux>>

-----------------------------------------------------------------------------
(* Durable cleanup: the claimed attempt (app/import/workflow/completed.rs:910-1240) *)
(* via finalize (tracked_commands.rs:4001-4082) or the per-tick drain          *)
(* (:4324-4431), then apply_terminal_cleanup_outcome (:4084-4171).            *)

\* Removal is allowed: the import committed every unit; or, for a failed
\* download, the client says removable (D96) or the import gate rejected the
\* payload (D96 lets import-gate failures through the seeding gate alone,
\* results.rs:542-551, :612-632).
RemovalAllowed(d) ==
    \/ lib[d] = Units
    \/ cleanup[d] = "failed" /\ (canRemove[d] = "true" \/ rejected[d])

CleanupRun(d) ==
    /\ PollerFree
    /\ cleanup[d] \in {"imported", "imported_seeding", "failed"}
    \* claimed path defers unless the persisted state is settled or absent (completed.rs:930-943)
    /\ dur[d] \in {"none", "imported", "imported_seeding", "failed", "failed_gate"}
    /\ LET \* failure origin from the durable reason (completed.rs:759-806)
           gateOrigin == dur[d] = "failed_gate"
           \* D96 (app/import/workflow/results.rs:626-632)
           d96Holds == cleanup[d] = "failed" /\ ~gateOrigin /\ canRemove[d] /= "true"
           \* seeding gate, results.rs:634-724 -> app/import/seeding_gate.rs:437-609
           seedOK == seedMet[d] \/ canRemove[d] = "true"
       IN \/ \* entry already absent: settles complete, stop tracking (completed.rs:1007-1105, :4167)
             /\ cl[d] = "gone"
             /\ cleanup' = [cleanup EXCEPT ![d] = "done"]
             /\ st' = [st EXCEPT ![d] = "None"]
             /\ UNCHANGED <<cl, hist, dur, badRemoval>>
          \/ \* gate releases: delete_terminal_download_entry (results.rs:1031-1039, :1257)
             /\ cl[d] /= "gone" /\ ~d96Holds /\ seedOK
             /\ cl' = [cl EXCEPT ![d] = "gone"]
             /\ hist' = [hist EXCEPT ![d] = "rolled"]
             /\ cleanup' = [cleanup EXCEPT ![d] = "done"]
             /\ st' = [st EXCEPT ![d] = "None"]
             /\ badRemoval' = [badRemoval EXCEPT ![d] = badRemoval[d] \/ ~RemovalAllowed(d)]
             /\ UNCHANGED dur
          \/ \* HeldForSeeding of an import: park ImportedSeeding, persisted
             \* (park_tracked_download_in_imported_seeding, tracked_commands.rs:4276-4307)
             /\ cl[d] /= "gone" /\ ~seedOK /\ cleanup[d] = "imported"
             /\ st' = [st EXCEPT ![d] = "ImportedSeeding"]
             /\ dur' = [dur EXCEPT ![d] = "imported_seeding"]
             /\ cleanup' = [cleanup EXCEPT ![d] = "imported_seeding"]
             /\ UNCHANGED <<cl, hist, badRemoval>>
       \* D96 RetryableFailure and a held failed torrent change nothing: not a step.
    /\ UNCHANGED <<canRemove, seedMet, grab, nv, lib, legacy, bl, reopened, att, defer, wait, burned, wk, res, pend,
                   armed, selfUp, rejected, crashes>>

-----------------------------------------------------------------------------
(* Process restart: every memory variable back to its initial value,       *)
(* every persisted one kept (TrackedDownloadRuntimeState::new,             *)
(* tracked_commands.rs:131-142, :2035). Spawned workers die with it.       *)

Crash ==
    /\ crashes < MaxCrashes
    /\ crashes' = crashes + 1
    /\ st' = [d \in Downloads |-> "None"]
    /\ att' = [d \in Downloads |-> 0]
    /\ defer' = [d \in Downloads |-> FALSE]
    /\ wait' = [d \in Downloads |-> FALSE]
    /\ burned' = [d \in Downloads |-> FALSE]
    /\ wk' = [d \in Downloads |-> "none"]
    /\ res' = [d \in Downloads |-> NoRes]
    /\ pend' = [d \in Downloads |-> "none"]
    /\ armed' = [d \in Downloads |-> FALSE]
    /\ UNCHANGED <<env, dbv, selfUp, badRemoval, rejected>>

-----------------------------------------------------------------------------

EnvNext(d) ==
    \/ ClientStalls(d) \/ ClientResumes(d) \/ ClientCompletes(d) \/ ClientFails(d)
    \/ HistoryAppears(d) \/ HistoryRollsOut(d) \/ ClientDropsJob(d)
    \/ CanRemoveChanges(d) \/ SeedGoalMet(d) \/ GrabRowAppears(d)

AppNext(d) ==
    \/ TrackNew(d) \/ FailedCheck(d) \/ CompletedCheck(d) \/ StallTimeout(d)
    \/ MarkMissing(d) \/ Dispatch(d) \/ Clock(d)
    \/ WorkerImport(d) \/ WorkerFailStart(d) \/ WorkerFailFinish(d)
    \/ Merge(d) \/ Persist(d) \/ CleanupRun(d)

Next == Crash \/ \E d \in Downloads : EnvNext(d) \/ AppNext(d)

\* Weak fairness on Scryer's own steps, one conjunct per download so one
\* download cannot starve another. On the environment only: the client's
\* completed entry eventually shows up in its history listing. None on any
\* client failure, stall, removal, can_remove or seed goal.
Fairness ==
    \A d \in Downloads :
        /\ WF_vars(TrackNew(d)) /\ WF_vars(FailedCheck(d)) /\ WF_vars(CompletedCheck(d))
        /\ WF_vars(StallTimeout(d)) /\ WF_vars(MarkMissing(d)) /\ WF_vars(Dispatch(d))
        /\ WF_vars(Clock(d)) /\ WF_vars(WorkerImport(d)) /\ WF_vars(WorkerFailStart(d))
        /\ WF_vars(WorkerFailFinish(d)) /\ WF_vars(Merge(d)) /\ WF_vars(Persist(d))
        /\ WF_vars(CleanupRun(d)) /\ WF_vars(HistoryAppears(d))

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(* PROPERTIES                                                               *)

\* (a) Scryer removes a torrent from qBittorrent only after its import
\* committed every unit, or, for a failure, when the client says it may (D96)
\* or the import gate rejected the payload.
NoEarlyRemoval == \A d \in Downloads : ~badRemoval[d]

\* (b) No pass replaces a library file with the same payload as an "upgrade".
NoSelfUpgrade == \A d \in Downloads : ~selfUp[d]

\* (c) Every finished download settles: imported, failed+blocklisted, blocked
\* for the operator, or retrying at the 15 min cap. "Settles" = from some
\* point on, always Quiet: no loop that keeps re-running work faster than
\* the cap without progress.
AtCap(d) ==
    /\ st[d] \in {"ImportPending", "Importing"}
    /\ att[d] = Cap
    /\ (st[d] = "ImportPending" => armed[d])

Quiet(d) ==
    \/ st[d] \in {"Imported", "ImportedSeeding", "ImportBlocked", "Missing"}
    \/ st[d] = "Failed" /\ bl[d]
    \/ st[d] = "None" /\ cl[d] = "gone"
    \/ st[d] \in {"None", "Downloading"} /\ cl[d] \in {"downloading", "stalled"}   \* not finished
    \/ st[d] = "ImportPending" /\ wait[d] /\ hist[d] = "rolled"   \* waits on the client, runs no work
    \/ AtCap(d)

Settles == \A d \in Downloads : <>[]Quiet(d)

\* (d) A blocklisted failure is re-searched (its wanted scope reopened).
ReSearched == \A d \in Downloads : bl[d] ~> reopened[d]
=============================================================================
